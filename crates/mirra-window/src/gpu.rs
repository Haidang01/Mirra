use crate::layout::{PhoneFrameLayout, PhoneOrientation};
use crate::notice::Notice;
use crate::scheduler::PresentModePolicy;
use crate::turn::{Pose, Solid};
use bytemuck::{Pod, Zeroable};
use mirra_core::{ColorRange, MirraError, PhoneColor, PhoneModel, PixelFormat, Result, VideoFrame};
use std::sync::Arc;
use wgpu::util::DeviceExt;
use winit::window::Window;

/// Realistic Floating iPhone Pro Chassis + BT.709 Full-Range NV12 / RGBA8 WGSL Shader.
/// Renders:
/// - Transparent outer corners (premultiplied alpha)
/// - Soft ambient drop shadow
/// - Metallic Space-Black Titanium outer rail with subtle specular rim shading
/// - Protruding interactive side buttons (Action, Volume Up, Volume Down, Power/Lock)
/// - Deep OLED black bezel + anti-aliased rounded screen cutout
/// - Subtle top-right close badge on hover
pub(crate) const SHADER_WGSL: &str = include_str!("shaders/chassis.wgsl");
/// The phone seen from all sides. Needs [`SHADER_WGSL`] in front of it.
const TURNED_WGSL: &str = include_str!("shaders/turned.wgsl");

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub(crate) struct Uniforms {
    pub aspect: f32,
    pub is_nv12: f32,
    pub surface_is_srgb: f32,
    pub hover_close: f32,
    pub body_rect: [f32; 4],
    pub screen_rect: [f32; 4],
    pub flags: [f32; 4],
    pub extra: [f32; 4],
    pub metal: [f32; 4],
    pub shape: [f32; 4],
    pub left_top: [f32; 4],
    pub left_right: [f32; 4],
    pub lines: [f32; 4],
    pub turn: [f32; 4],
    pub glass: [f32; 4],
    pub plateau: [f32; 4],
    pub bump: [f32; 4],
    pub lens_a: [f32; 4],
    pub lens_b: [f32; 4],
    pub small: [f32; 4],
}

/// How the phone around the screen looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PhoneFrame {
    pub layout: PhoneFrameLayout,
    pub phone: &'static PhoneModel,
    pub color: &'static PhoneColor,
}

impl PhoneFrame {
    pub fn new(model: Option<&str>, color: Option<&str>) -> Self {
        let phone = PhoneModel::find(model);
        Self {
            layout: PhoneFrameLayout::new(phone),
            phone,
            color: phone.color(color),
        }
    }
}

impl Uniforms {
    /// Everything that depends on the phone; the rest is zero.
    pub fn for_frame(frame: &PhoneFrame) -> Self {
        let l = &frame.layout;
        let [red, green, blue] = frame.color.metal.map(|c| f32::from(c) / 255.0);
        let [mute, up, down] = l.left;
        let (camera_start, camera_end) = l.camera_control.unwrap_or_default();
        Self {
            body_rect: [l.body_x0, l.body_y0, l.body_x1, l.body_y1],
            screen_rect: [l.screen_x0, l.screen_y0, l.screen_x1, l.screen_y1],
            metal: [red, green, blue, frame.phone.finish as u8 as f32],
            shape: [
                l.screen_radius,
                l.per_mm,
                frame.phone.earpiece as u8 as f32,
                if frame.phone.has_mute_switch {
                    1.0
                } else {
                    0.0
                },
            ],
            left_top: [mute.0, mute.1, up.0, up.1],
            left_right: [down.0, down.1, l.side_button.0, l.side_button.1],
            lines: [camera_start, camera_end, l.antennas.0, l.antennas.1],
            ..Self::zeroed()
        }
    }

    /// Shows the phone turned. `None` for one whose back is not known.
    pub fn turned(self, frame: &PhoneFrame, pose: Pose) -> Option<Self> {
        let back = frame.phone.back?;
        let [red, green, blue] = frame
            .phone
            .back_color(frame.color)?
            .map(|c| f32::from(c) / 255.0);
        let (width, height) = frame.phone.body;
        // From the top left corner behind to the middle in front.
        let at = |(x, y): (f32, f32)| [width / 2.0 - x, y - height / 2.0];
        let pair = |a, b| {
            let ([ax, ay], [bx, by]) = (at(a), at(b));
            [ax, ay, bx, by]
        };
        let long = 0.5 / frame.layout.per_mm - 0.6;
        let is_upright = self.extra[0] < 0.5;
        // The long side of the window is 1, the short side follows from its shape.
        let short = long * self.aspect.min(1.0 / self.aspect.max(0.01));
        let solid = Solid {
            half: if is_upright {
                (width / 2.0, height / 2.0)
            } else {
                (height / 2.0, width / 2.0)
            },
            radius: frame.phone.screen_radius + (width - frame.phone.screen.0) / 2.0,
            thickness: back.thickness,
            bump: back.lens_height,
            window: if is_upright {
                (short, long)
            } else {
                (long, short)
            },
        };
        let (middle, size) = back.plateau;
        let [middle_x, middle_y] = at(middle);
        Some(Self {
            turn: [pose.yaw, pose.pitch, pose.depth(), pose.zoom(&solid)],
            glass: [red, green, blue, back.thickness],
            plateau: [middle_x, middle_y, size.0 / 2.0, size.1 / 2.0],
            bump: [
                back.plateau_radius,
                back.plateau_height,
                back.lens_radius,
                back.lens_height,
            ],
            lens_a: pair(back.lenses[0], back.lenses[1]),
            lens_b: pair(back.lenses[2], back.flash),
            small: pair(back.lidar, back.microphone),
            ..self
        })
    }
}

struct HudOverlayState {
    ctx: egui::Context,
    renderer: egui_wgpu::Renderer,
    cached_lines: Vec<String>,
    cached_notice: Option<Notice>,
    cached_size: (u32, u32),
    cached_ppp_bits: u32,
    cached_orientation: PhoneOrientation,
    cached_tris: Vec<egui::ClippedPrimitive>,
    cached_screen_desc: egui_wgpu::ScreenDescriptor,
}

pub struct GpuRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    /// Only there while the phone is turned.
    turned_pipeline: Option<wgpu::RenderPipeline>,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,
    rgba_texture: wgpu::Texture,
    y_texture: wgpu::Texture,
    uv_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    tex_size: (u32, u32),
    allocated_format: PixelFormat,
    active_format: PixelFormat,
    active_color_range: ColorRange,
    premultiplied: bool,
    /// See [`lcd_stripes`].
    lcd_stripes: f32,
    adapter_name: String,
    hud_overlay: Option<HudOverlayState>,
}

impl GpuRenderer {
    pub async fn new(window: Arc<Window>, present_policy: PresentModePolicy) -> Result<Self> {
        let size = window.inner_size();

        // On Windows, prefer Vulkan first so winit's `with_transparent(true)` (DWM alpha)
        // composites truly transparent corners & soft drop shadow; fall back to DX12 if needed.
        #[cfg(target_os = "windows")]
        let backend_attempts: &[wgpu::Backends] = &[wgpu::Backends::VULKAN, wgpu::Backends::DX12];
        #[cfg(not(target_os = "windows"))]
        let backend_attempts: &[wgpu::Backends] = &[wgpu::Backends::all()];

        let mut selected = None;
        let mut last_gpu_err: Option<String> = None;
        for &backends in backend_attempts {
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends,
                flags: wgpu::InstanceFlags::empty(),
                ..Default::default()
            });
            let Ok(surface) = instance.create_surface(Arc::clone(&window)) else {
                last_gpu_err = Some(format!("create_surface failed on {backends:?}"));
                continue;
            };
            let power_preference = if std::env::var("MIRRA_GPU_PREFERENCE")
                .map(|v| v.trim().eq_ignore_ascii_case("dgpu"))
                .unwrap_or(false)
            {
                wgpu::PowerPreference::HighPerformance
            } else {
                wgpu::PowerPreference::LowPower
            };
            let Some(adapter) = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                })
                .await
            else {
                last_gpu_err = Some(format!("no compatible adapter on {backends:?}"));
                continue;
            };
            let caps = surface.get_capabilities(&adapter);
            if caps.formats.is_empty() || caps.alpha_modes.is_empty() {
                last_gpu_err = Some(format!("empty surface capabilities on {backends:?}"));
                continue;
            }
            match adapter
                .request_device(&wgpu::DeviceDescriptor::default(), None)
                .await
            {
                Ok((device, queue)) => {
                    selected = Some((surface, adapter, device, queue, caps));
                    break;
                }
                Err(e) => {
                    tracing::warn!(
                        "GPU request_device failed on {backends:?}: {e}; trying next backend"
                    );
                    last_gpu_err = Some(format!("request_device on {backends:?}: {e}"));
                }
            }
        }
        let (surface, adapter, device, queue, caps) = selected.ok_or_else(|| {
            MirraError::Window(format!(
                "No suitable GPU adapter/device available ({})",
                last_gpu_err.unwrap_or_else(|| "all backends failed".into())
            ))
        })?;
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        tracing::info!("GPU adapter: {}", adapter_name);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);

        let present_mode = present_policy.select_present_mode(&caps.present_modes);

        let alpha_mode = if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
        {
            wgpu::CompositeAlphaMode::PostMultiplied
        } else {
            caps.alpha_modes[0]
        };
        tracing::info!(
            "GPU surface present_modes: {:?} -> selected {:?} (alpha={:?}, DWM transparent compositing)",
            caps.present_modes,
            present_mode,
            alpha_mode
        );
        // On Windows with winit `with_transparent(true)`, DWM always composites premultiplied alpha
        // even when Vulkan reports `Opaque` in `VK_KHR_win32_surface`.
        let premultiplied =
            cfg!(target_os = "windows") || alpha_mode == wgpu::CompositeAlphaMode::PreMultiplied;

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: present_policy.desired_maximum_frame_latency(),
        };
        surface.configure(&device, &config);

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mirra_bind_group_layout"),
            entries: &[
                tex_entry(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(3),
                tex_entry(4),
            ],
        });

        let pipeline = phone_pipeline(&device, &bind_group_layout, config.format, false);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("mirra_linear_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let uniforms = Uniforms {
            aspect: config.width as f32 / config.height.max(1) as f32,
            surface_is_srgb: if config.format.is_srgb() { 1.0 } else { 0.0 },
            flags: [if premultiplied { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
            ..Uniforms::for_frame(&PhoneFrame::new(None, None))
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mirra_uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let (rgba_texture, y_texture, uv_texture, bind_group) = create_frame_textures(
            &device,
            &bind_group_layout,
            &sampler,
            &uniform_buf,
            2,
            2,
            PixelFormat::Rgba8,
        );

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            turned_pipeline: None,
            bind_group_layout,
            sampler,
            uniform_buf,
            rgba_texture,
            y_texture,
            uv_texture,
            bind_group,
            tex_size: (2, 2),
            allocated_format: PixelFormat::Rgba8,
            active_format: PixelFormat::Rgba8,
            active_color_range: ColorRange::Full,
            premultiplied,
            lcd_stripes: lcd_stripes(),
            adapter_name,
            hud_overlay: None,
        })
    }

    pub fn active_color_range(&self) -> ColorRange {
        self.active_color_range
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn upload_frame(&mut self, frame: &VideoFrame) {
        if frame.width < 2 || frame.height < 2 {
            return;
        }
        if self.tex_size != (frame.width, frame.height) || self.allocated_format != frame.format {
            let (rgba, y, uv, bg) = create_frame_textures(
                &self.device,
                &self.bind_group_layout,
                &self.sampler,
                &self.uniform_buf,
                frame.width,
                frame.height,
                frame.format,
            );
            self.rgba_texture = rgba;
            self.y_texture = y;
            self.uv_texture = uv;
            self.bind_group = bg;
            self.tex_size = (frame.width, frame.height);
            self.allocated_format = frame.format;
        }

        self.active_format = frame.format;
        self.active_color_range = frame.meta.color_range;

        match frame.format {
            PixelFormat::Rgba8 => {
                let expected_len = (frame.width * frame.height * 4) as usize;
                if frame.data.len() < expected_len {
                    return;
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.rgba_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &frame.data[..expected_len],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * frame.width),
                        rows_per_image: Some(frame.height),
                    },
                    wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            PixelFormat::Nv12 => {
                // Preserve GPU-aligned row stride (e.g. 256-byte aligned D3D11 staging pitch)
                // directly into `wgpu::Queue::write_texture` so `wgpu` takes its zero-repack fast path.
                let row_stride = frame.nv12_row_stride();
                let y_len = (row_stride * frame.height) as usize;
                let uv_w = (frame.width / 2).max(1);
                let uv_h = (frame.height / 2).max(1);
                let uv_len = (row_stride * uv_h) as usize;
                if frame.data.len() < y_len + uv_len {
                    return;
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.y_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &frame.data[..y_len],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row_stride),
                        rows_per_image: Some(frame.height),
                    },
                    wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                );
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.uv_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &frame.data[y_len..y_len + uv_len],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row_stride),
                        rows_per_image: Some(uv_h),
                    },
                    wgpu::Extent3d {
                        width: uv_w,
                        height: uv_h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        frame: &PhoneFrame,
        pose: Option<Pose>,
        orientation: PhoneOrientation,
        hover_close: f32,
        hover_button: f32,
        pressed_button: f32,
        pending_frame_id: Option<mirra_core::MediaId>,
        has_uploaded_frame: bool,
        hud_lines: Option<&[String]>,
        notice: Option<&Notice>,
        scale_factor: f32,
    ) -> Result<mirra_core::RenderOutcome> {
        let video_is_landscape = if self.tex_size.0 > self.tex_size.1 {
            1.0
        } else {
            0.0
        };
        let uniforms = Uniforms {
            aspect: self.config.width as f32 / self.config.height.max(1) as f32,
            is_nv12: if self.active_format == PixelFormat::Nv12 {
                1.0
            } else {
                0.0
            },
            surface_is_srgb: if self.config.format.is_srgb() {
                1.0
            } else {
                0.0
            },
            hover_close,
            flags: [
                if self.premultiplied { 1.0 } else { 0.0 },
                0.0,
                hover_button,
                pressed_button,
            ],
            extra: [
                orientation.as_shader_f32(),
                video_is_landscape,
                if self.active_color_range == ColorRange::Limited {
                    1.0
                } else {
                    0.0
                },
                self.lcd_stripes,
            ],
            ..Uniforms::for_frame(frame)
        };
        let turned = pose.and_then(|pose| uniforms.turned(frame, pose));
        if turned.is_none() {
            self.turned_pipeline = None;
        } else if self.turned_pipeline.is_none() {
            let start = std::time::Instant::now();
            self.turned_pipeline = Some(phone_pipeline(
                &self.device,
                &self.bind_group_layout,
                self.config.format,
                true,
            ));
            tracing::debug!("Ready to turn the phone after {:?}", start.elapsed());
        }
        // They would stay in front of the phone and not turn with it.
        let (hud_lines, notice) = match turned {
            Some(_) => (None, None),
            None => (hud_lines, notice),
        };
        let uniforms = turned.unwrap_or(uniforms);
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let output = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(mirra_core::RenderOutcome::SurfaceReconfigured);
            }
            Err(e) => return Err(MirraError::Window(format!("surface error: {e}"))),
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mirra_render_encoder"),
            });

        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mirra_render_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(self.turned_pipeline.as_ref().unwrap_or(&self.pipeline));
            rpass.set_bind_group(0, &self.bind_group, &[]);
            rpass.draw(0..6, 0..1);
        }

        // Optional translucent on-screen FPS/Bitrate/Latency HUD (lazy-initialized; cached at 2Hz
        // so 58/60 frames per second skip egui layout, tessellation, and vertex buffer uploads!)
        let mut freed_hud_textures: Vec<egui::TextureId> = Vec::new();
        let lines = hud_lines.unwrap_or_default();
        if !lines.is_empty() || notice.is_some() {
            let ppp = scale_factor.clamp(1.0, 4.0);
            let ppp_bits = ppp.to_bits();
            let cur_size = (self.config.width, self.config.height);
            let hud = self.hud_overlay.get_or_insert_with(|| HudOverlayState {
                ctx: {
                    let ctx = egui::Context::default();
                    crate::hub::configure_vietnamese_fonts(&ctx);
                    ctx
                },
                renderer: egui_wgpu::Renderer::new(
                    &self.device,
                    self.config.format,
                    None,
                    1,
                    false,
                ),
                cached_lines: Vec::new(),
                cached_notice: None,
                cached_size: (0, 0),
                cached_ppp_bits: 0,
                cached_orientation: orientation,
                cached_tris: Vec::new(),
                cached_screen_desc: egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [cur_size.0.max(1), cur_size.1.max(1)],
                    pixels_per_point: ppp,
                },
            });
            let needs_rebuild = hud.cached_tris.is_empty()
                || hud.cached_size != cur_size
                || hud.cached_ppp_bits != ppp_bits
                || hud.cached_orientation != orientation
                || hud.cached_lines.as_slice() != lines
                || hud.cached_notice.as_ref() != notice;

            if needs_rebuild {
                let logical_w = self.config.width as f32 / ppp;
                let logical_h = self.config.height as f32 / ppp;
                let (x0, y0, x1, y1) = match orientation {
                    PhoneOrientation::Portrait => (
                        frame.layout.screen_x0,
                        frame.layout.screen_y0,
                        frame.layout.screen_x1,
                        frame.layout.screen_y1,
                    ),
                    PhoneOrientation::LandscapeLeft | PhoneOrientation::LandscapeRight => (
                        frame.layout.screen_y0,
                        frame.layout.screen_x0,
                        frame.layout.screen_y1,
                        frame.layout.screen_x1,
                    ),
                };
                let phone_screen = egui::Rect::from_min_max(
                    egui::pos2(x0 * logical_w, y0 * logical_h),
                    egui::pos2(x1 * logical_w, y1 * logical_h),
                );
                let hud_pos = phone_screen.min
                    + match orientation {
                        PhoneOrientation::Portrait => egui::vec2(10.0, 48.0),
                        _ => egui::vec2(14.0, 14.0),
                    };
                let raw_input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(logical_w, logical_h),
                    )),
                    ..Default::default()
                };
                hud.ctx.set_pixels_per_point(ppp);
                let draw = |ctx: &egui::Context| {
                    if let Some(notice) = notice {
                        crate::notice::paint(ctx, phone_screen, notice);
                    }
                    if lines.is_empty() {
                        return;
                    }
                    egui::Area::new(egui::Id::new("mirra_live_fps_hud"))
                        .fixed_pos(hud_pos)
                        .interactable(false)
                        .show(ctx, |ui| {
                            egui::Frame::NONE
                                .fill(egui::Color32::from_rgba_unmultiplied(10, 12, 16, 212))
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    egui::Color32::from_rgba_unmultiplied(120, 210, 255, 85),
                                ))
                                .corner_radius(egui::CornerRadius::same(10))
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for (idx, line) in lines.iter().enumerate() {
                                        let color = match idx {
                                            0 => egui::Color32::from_rgb(108, 240, 180),
                                            1 => egui::Color32::from_rgb(138, 206, 255),
                                            _ => egui::Color32::from_rgb(232, 236, 242),
                                        };
                                        ui.label(
                                            egui::RichText::new(line)
                                                .monospace()
                                                .size(10.5)
                                                .color(color),
                                        );
                                    }
                                });
                        });
                };
                // egui only measures a new card in its first pass and centres it in the second.
                let measured = hud.ctx.run(raw_input.clone(), draw);
                let mut full_output = hud.ctx.run(raw_input, draw);
                let mut textures = measured.textures_delta;
                textures.append(full_output.textures_delta);
                full_output.textures_delta = textures;
                let tris = hud
                    .ctx
                    .tessellate(full_output.shapes, full_output.pixels_per_point);
                for (id, delta) in &full_output.textures_delta.set {
                    hud.renderer
                        .update_texture(&self.device, &self.queue, *id, delta);
                }
                let screen_desc = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [self.config.width, self.config.height],
                    pixels_per_point: full_output.pixels_per_point,
                };
                hud.renderer.update_buffers(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &tris,
                    &screen_desc,
                );
                hud.cached_lines.clear();
                hud.cached_lines.extend(lines.iter().cloned());
                hud.cached_notice = notice.cloned();
                hud.cached_size = cur_size;
                hud.cached_ppp_bits = ppp_bits;
                hud.cached_orientation = orientation;
                hud.cached_tris = tris;
                hud.cached_screen_desc = screen_desc;
                freed_hud_textures = full_output.textures_delta.free;
            }
            {
                let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mirra_hud_overlay_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                let mut rpass = rpass.forget_lifetime();
                hud.renderer
                    .render(&mut rpass, &hud.cached_tris, &hud.cached_screen_desc);
            }
        }

        self.queue.submit(Some(encoder.finish()));
        output.present();
        if let Some(ref mut hud) = self.hud_overlay {
            for id in freed_hud_textures {
                hud.renderer.free_texture(&id);
            }
        }
        if let Some(id) = pending_frame_id {
            Ok(mirra_core::RenderOutcome::NewFrameSubmitted(id))
        } else if has_uploaded_frame {
            Ok(mirra_core::RenderOutcome::RepeatedRedraw)
        } else {
            Ok(mirra_core::RenderOutcome::NoFrame)
        }
    }
}

/// Order of the colour stripes in each screen pixel, taken from the ClearType settings:
/// `1.0` for RGB, `-1.0` for BGR, `0.0` when ClearType is off.
#[cfg(target_os = "windows")]
fn lcd_stripes() -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, FE_FONTSMOOTHINGCLEARTYPE, FE_FONTSMOOTHINGORIENTATIONBGR,
        SPI_GETFONTSMOOTHING, SPI_GETFONTSMOOTHINGORIENTATION, SPI_GETFONTSMOOTHINGTYPE,
        SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let read = |action: SYSTEM_PARAMETERS_INFO_ACTION| {
        let mut value = 0u32;
        // SAFETY: each of these actions writes one 32-bit value to `value`.
        unsafe {
            SystemParametersInfoW(
                action,
                0,
                Some(&mut value as *mut u32 as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .ok()
        .map(|()| value)
    };
    if read(SPI_GETFONTSMOOTHING).unwrap_or(0) == 0
        || read(SPI_GETFONTSMOOTHINGTYPE) != Some(FE_FONTSMOOTHINGCLEARTYPE)
    {
        0.0
    } else if read(SPI_GETFONTSMOOTHINGORIENTATION) == Some(FE_FONTSMOOTHINGORIENTATIONBGR) {
        -1.0
    } else {
        1.0
    }
}

#[cfg(not(target_os = "windows"))]
fn lcd_stripes() -> f32 {
    0.0
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// Draws the phone over the whole window: flat, or `turned` to any side.
pub(crate) fn phone_pipeline(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    turned: bool,
) -> wgpu::RenderPipeline {
    let (source, entry_point) = if turned {
        ([SHADER_WGSL, TURNED_WGSL].concat().into(), "fs_turned")
    } else {
        (SHADER_WGSL.into(), "fs_main")
    };
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("mirra_phone_shader"),
        source: wgpu::ShaderSource::Wgsl(source),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("mirra_pipeline_layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("mirra_phone_pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(entry_point),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

fn create_frame_textures(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    uniform_buf: &wgpu::Buffer,
    width: u32,
    height: u32,
    format: PixelFormat,
) -> (wgpu::Texture, wgpu::Texture, wgpu::Texture, wgpu::BindGroup) {
    let make_tex = |label, w, h, tex_format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: tex_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    };

    // Only allocate full-resolution GPU textures for the active pixel format; keep the inactive
    // format as a tiny 2x2 placeholder (~12 MiB VRAM saved when streaming full-res NV12).
    let (rgba_w, rgba_h, y_w, y_h) = match format {
        PixelFormat::Rgba8 => (width, height, 2, 2),
        PixelFormat::Nv12 => (2, 2, width, height),
    };

    let rgba_tex = make_tex(
        "mirra_rgba",
        rgba_w,
        rgba_h,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    let y_tex = make_tex("mirra_nv12_y", y_w, y_h, wgpu::TextureFormat::R8Unorm);
    let uv_tex = make_tex(
        "mirra_nv12_uv",
        (y_w / 2).max(1),
        (y_h / 2).max(1),
        wgpu::TextureFormat::Rg8Unorm,
    );

    let rgba_view = rgba_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mirra_bind_group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&rgba_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&y_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&uv_view),
            },
        ],
    });

    (rgba_tex, y_tex, uv_tex, bind_group)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::naga;

    #[test]
    fn phone_shader_is_valid() {
        for source in [SHADER_WGSL.to_string(), [SHADER_WGSL, TURNED_WGSL].concat()] {
            let module = naga::front::wgsl::parse_str(&source).expect("shader parses");
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .expect("shader is valid");
        }
    }
}
