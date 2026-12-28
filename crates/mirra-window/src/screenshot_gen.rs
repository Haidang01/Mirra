use crate::gpu::{phone_pipeline, PhoneFrame, Uniforms};
use crate::hub::{
    configure_vietnamese_fonts, draw_ios_control_hub, FileBridgeSubTab, FileBridgeUiState,
    HubDoctorSummary, HubTab, MergedDevice, SpotLesson, TouchLink, UiIntent, WirelessLink,
};
use crate::ios_ui::{apply_ios_visuals, IosPalette};
use crate::turn::Pose;
use chrono::Utc;
use mirra_core::config::UiThemeMode;
use mirra_core::{MirraConfig, ShareView, WifiShare};
use mirra_diagnostics::{CheckLayer, CheckStatus, DiagnosticCheck, DiagnosticReport, FixAction};
use std::path::Path;
use wgpu::util::DeviceExt;

fn create_headless_gpu() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN | wgpu::Backends::DX12,
        flags: wgpu::InstanceFlags::empty(),
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .expect("GPU adapter");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .expect("GPU device")
}

fn readback_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    width: u32,
    height: u32,
    unpremultiply: bool,
) -> Vec<u8> {
    let bytes_per_row_unpadded = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let bytes_per_row = ((bytes_per_row_unpadded + align - 1) / align) * align;
    let buf_size = (bytes_per_row * height) as u64;

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot_readback"),
        size: buf_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().unwrap().unwrap();

    let data = slice.get_mapped_range();
    let mut out = vec![0u8; (width * height * 4) as usize];
    for y in 0..height as usize {
        let src_row = &data[y * bytes_per_row as usize
            ..y * bytes_per_row as usize + bytes_per_row_unpadded as usize];
        let dst_row = &mut out
            [y * bytes_per_row_unpadded as usize..(y + 1) * bytes_per_row_unpadded as usize];
        dst_row.copy_from_slice(src_row);
    }
    drop(data);
    staging.unmap();

    if unpremultiply {
        for px in out.chunks_exact_mut(4) {
            let a = px[3] as f32 / 255.0;
            if a > 0.004 && a < 0.996 {
                px[0] = ((px[0] as f32 / a).clamp(0.0, 255.0)) as u8;
                px[1] = ((px[1] as f32 / a).clamp(0.0, 255.0)) as u8;
                px[2] = ((px[2] as f32 / a).clamp(0.0, 255.0)) as u8;
            }
        }
    }
    out
}

fn sample_share(name: &str) -> ShareView {
    if !name.contains("share-on") {
        return ShareView::default();
    }
    let share = WifiShare::default();
    let _open = share.open("http://192.168.1.5:47110/bcghkmnpqtv234".into());
    let mut view = share.view();
    if name.contains("busy") {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        share.offer(&[
            folder.join("Cargo.toml"),
            folder.join("src/screenshot_gen.rs"),
        ]);
        share.fetched(share.view().offered[0].id);
        for i in 1..=8 {
            share.received(Path::new(&format!("IMG_{i}.HEIC")), 2_400_000 * i);
        }
        let name = "Video đám cưới dài ơi là dài để xem tên có bị cắt gọn lại không nhé.MOV";
        let coming = share.transfer(name, false, 900_000_000);
        coming.add(320_000_000);
        share.page_seen();
        view = share.view();
    }
    view
}

#[allow(clippy::too_many_arguments)]
fn render_hub_shot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    logical_w: f32,
    logical_h: f32,
    scale: f32,
    theme: UiThemeMode,
    mut tab: HubTab,
    devices: &[MergedDevice],
    link: Option<&WirelessLink>,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    doctor: Option<&HubDoctorSummary>,
    mut files_state: FileBridgeUiState,
    out_path: &Path,
) {
    let px_w = (logical_w * scale).round() as u32;
    let px_h = (logical_h * scale).round() as u32;
    let format = wgpu::TextureFormat::Rgba8Unorm;

    let ctx = egui::Context::default();
    configure_vietnamese_fonts(&ctx);
    // Only the start-screen pictures are glass; the README ones stay on a clear background.
    let is_glass = out_path.to_string_lossy().contains("home-screens");
    let pal = IosPalette::new(theme, is_glass);
    apply_ios_visuals(&ctx, pal);

    let mut cfg = MirraConfig {
        phone_model: Some("iPhone15,3".into()),
        ..Default::default()
    };
    if std::env::var_os("MIRRA_LANG").is_some() {
        cfg.language = mirra_core::AppLanguage::Auto;
    }
    cfg.ui_theme = theme;
    cfg.default_always_on_top = true;

    let raw_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(logical_w, logical_h),
        )),
        time: Some(1.0),
        ..Default::default()
    };

    let mut snapshot = mirra_core::TelemetryTracker::new().snapshot();
    (snapshot.frame_width, snapshot.frame_height) = (1170, 2532);
    snapshot.bitrate_kbps = 4120;
    snapshot.decode_ms = 3.5;
    snapshot.input_rtt_ms = 12.0;

    let mut renderer = egui_wgpu::Renderer::new(device, format, None, 1, false);

    let share = sample_share(&out_path.to_string_lossy());
    let lesson = match out_path.to_string_lossy() {
        p if p.contains("learn-start") => SpotLesson::Ready,
        p if p.contains("learn-click") => SpotLesson::Click,
        p if p.contains("learn-check") => SpotLesson::Check((0.4, 0.4)),
        _ => SpotLesson::NoPhone,
    };
    let update = match out_path.to_string_lossy() {
        p if p.contains("update") => {
            let release = mirra_core::update::Release {
                version: mirra_core::update::Version::parse("0.0.3").unwrap(),
                page: String::new(),
                setup_url: String::new(),
                setup_size: 1,
                setup_sha256: String::new(),
            };
            if p.contains("loading") {
                mirra_core::update::Update::Loading(release, 45)
            } else {
                mirra_core::update::Update::Available(release)
            }
        }
        _ => mirra_core::update::Update::Latest,
    };
    cfg.customize_notifications = out_path.to_string_lossy().contains("custom");
    cfg.reconnect_automatically = out_path.to_string_lossy().contains("learn");

    // Run 3 layout passes so egui settles widths & uploads its font atlas on pass #1
    let mut full_output = egui::FullOutput::default();
    for _ in 0..3 {
        let mut intents: Vec<UiIntent> = Vec::new();
        full_output = ctx.run(raw_input.clone(), |ctx| {
            ctx.set_pixels_per_point(scale);
            if is_glass {
                let backdrop = if pal.is_dark {
                    egui::Color32::from_rgb(58, 62, 74)
                } else {
                    egui::Color32::from_rgb(214, 220, 232)
                };
                ctx.layer_painter(egui::LayerId::background()).rect_filled(
                    ctx.screen_rect(),
                    0.0,
                    backdrop,
                );
            }
            draw_ios_control_hub(
                ctx,
                pal,
                &mut tab,
                false,
                devices,
                false,
                None,
                None,
                link,
                phone_live,
                link.is_some().then_some(&snapshot),
                None,
                None,
                false,
                doctor,
                false,
                &mut files_state,
                &share,
                lesson,
                (&update, true),
                &["Speakers (Realtek(R) Audio)".to_string()],
                &mut cfg,
                &mut intents,
            );
        });
        for (id, delta) in &full_output.textures_delta.set {
            renderer.update_texture(device, queue, *id, delta);
        }
    }

    let tris = ctx.tessellate(full_output.shapes, scale);

    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hub_shot_tex"),
        size: wgpu::Extent3d {
            width: px_w,
            height: px_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let screen_desc = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [px_w, px_h],
        pixels_per_point: scale,
    };

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let extra_cmds = renderer.update_buffers(device, queue, &mut encoder, &tris, &screen_desc);
    {
        let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hub_shot_rpass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let mut rpass = rpass.forget_lifetime();
        renderer.render(&mut rpass, &tris, &screen_desc);
    }
    queue.submit(
        extra_cmds
            .into_iter()
            .chain(std::iter::once(encoder.finish())),
    );

    let rgba = readback_rgba_texture(device, queue, &target_tex, px_w, px_h, true);
    image::save_buffer(out_path, &rgba, px_w, px_h, image::ColorType::Rgba8).expect("save hub png");
    println!(
        "Rendered clean HiDPI screenshot: {} ({}x{})",
        out_path.display(),
        px_w,
        px_h
    );
}

fn render_iphone_chassis_shot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src_screen_png: &Path,
    out_path: &Path,
) {
    let img = image::open(src_screen_png)
        .expect("open source screen png")
        .to_rgba8();
    let (sw, sh) = img.dimensions();
    // Crop the crisp inner OLED screen from the previous floating screenshot (old layout 0.062..0.938, 0.029..0.971)
    let x0 = (sw as f32 * 0.064).round() as u32;
    let x1 = (sw as f32 * 0.936).round() as u32;
    let y0 = (sh as f32 * 0.031).round() as u32;
    let y1 = (sh as f32 * 0.969).round() as u32;
    let (cw, ch) = ((x1 - x0).max(2), (y1 - y0).max(2));
    let screen = image::imageops::crop_imm(&img, x0, y0, cw, ch).to_image();
    render_phone(
        device,
        queue,
        &screen,
        1120,
        &PhoneFrame::new(None, None),
        0.0,
        None,
    )
    .save(out_path)
    .expect("save chassis png");
    println!(
        "Rendered clean HiDPI iPhone Pro chassis: {}",
        out_path.display()
    );
}

/// Draws the phone window with straight alpha. `orientation` is the shader's encoding.
fn render_phone(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    screen: &image::RgbaImage,
    long_edge: u32,
    frame: &PhoneFrame,
    orientation: f32,
    pose: Option<Pose>,
) -> image::RgbaImage {
    let (cw, ch) = screen.dimensions();
    let screen_rgba = screen.as_raw();
    let aspect = frame.layout.ideal_portrait_aspect(cw, ch);
    let short_edge = (long_edge as f64 * aspect).round() as u32;
    let (out_w, out_h) = if orientation > 0.5 {
        (long_edge, short_edge)
    } else {
        (short_edge, long_edge)
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;

    let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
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

    let pipeline = phone_pipeline(device, &bgl, format, pose.is_some());

    let make_tex = |w, h, fmt| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    };

    let rgba_tex = make_tex(cw, ch, wgpu::TextureFormat::Rgba8UnormSrgb);
    let y_tex = make_tex(2, 2, wgpu::TextureFormat::R8Unorm);
    let uv_tex = make_tex(2, 2, wgpu::TextureFormat::Rg8Unorm);

    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &rgba_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        screen_rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(cw * 4),
            rows_per_image: Some(ch),
        },
        wgpu::Extent3d {
            width: cw,
            height: ch,
            depth_or_array_layers: 1,
        },
    );

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    // Straight alpha for the PNG, and no close badge.
    let uniforms = Uniforms {
        aspect: out_w as f32 / out_h as f32,
        surface_is_srgb: 1.0,
        extra: [orientation, if cw > ch { 1.0 } else { 0.0 }, 0.0, 0.0],
        ..Uniforms::for_frame(frame)
    };
    let uniforms = match pose {
        Some(pose) => uniforms.turned(frame, pose).expect("back is known"),
        None => uniforms,
    };
    let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&uniforms),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let rgba_v = rgba_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let y_v = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_v = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&rgba_v),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&y_v),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&uv_v),
            },
        ],
    });

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("chassis_out"),
        size: wgpu::Extent3d {
            width: out_w,
            height: out_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_v = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_v,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        rpass.set_pipeline(&pipeline);
        rpass.set_bind_group(0, &bg, &[]);
        rpass.draw(0..6, 0..1);
    }
    queue.submit(Some(enc.finish()));

    let rgba = readback_rgba_texture(device, queue, &target, out_w, out_h, false);
    image::RgbaImage::from_raw(out_w, out_h, rgba).expect("phone picture size")
}

/// A start screen: colorful wallpaper with rows of icons.
fn home_screen() -> image::RgbaImage {
    image::RgbaImage::from_fn(664, 1440, |x, y| {
        let (u, v) = (x as f32 / 664.0, y as f32 / 1440.0);
        let (col, row) = (x % 160, y % 170);
        if y > 150 && y < 1100 && (32..128).contains(&col) && (30..126).contains(&row) {
            let seed = (x / 160 * 71 + y / 170 * 113) as u8;
            return image::Rgba([seed, 255 - seed / 2, seed.wrapping_mul(3), 255]);
        }
        image::Rgba([
            (230.0 * u) as u8,
            (90.0 + 80.0 * v) as u8,
            (250.0 - 150.0 * v) as u8,
            255,
        ])
    })
}

/// Renders the phone frame over a stand-in desktop to `target/phone-frames`.
#[test]
#[ignore]
fn capture_phone_frames() {
    let (device, queue) = create_headless_gpu();
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/phone-frames");
    std::fs::create_dir_all(&out_dir).unwrap();

    let home = home_screen();
    let page = image::RgbaImage::from_fn(664, 1440, |_, y| {
        let is_text = y % 44 < 6 && y > 200;
        image::Rgba(if is_text { [60, 60, 64, 255] } else { [255; 4] })
    });
    let black = image::RgbaImage::from_pixel(664, 1440, image::Rgba([0, 0, 0, 255]));
    let desktop = |x: u32, y: u32, is_dark: bool| {
        let stripe = if (x + y) / 60 % 2 == 0 { 40.0 } else { 0.0 };
        let base = if is_dark { 30.0 } else { 190.0 };
        let v = base + stripe;
        [v, v + 8.0, v + 20.0]
    };
    for (name, screen, model, color, orientation, long_edge) in [
        ("home", &home, "iPhone15,3", None, 0.0, 740),
        ("page", &page, "iPhone15,3", Some("silver"), 0.0, 740),
        ("black", &black, "iPhone15,3", Some("deep_purple"), 0.0, 740),
        ("landscape", &home, "iPhone15,3", None, 1.0, 740),
        ("small", &home, "iPhone15,3", None, 0.0, 420),
        ("large", &home, "iPhone15,3", Some("gold"), 0.0, 1400),
        ("iphone-se", &page, "iPhone14,6", None, 0.0, 740),
        ("iphone-11", &home, "iPhone12,1", Some("red"), 0.0, 740),
        (
            "iphone-15-pro",
            &home,
            "iPhone16,1",
            Some("natural"),
            0.0,
            740,
        ),
        ("iphone-17", &page, "iPhone18,3", Some("lavender"), 0.0, 740),
        (
            "iphone-17-pro",
            &home,
            "iPhone18,1",
            Some("cosmic_orange"),
            0.0,
            740,
        ),
    ] {
        let frame = PhoneFrame::new(Some(model), color);
        let phone = render_phone(
            &device,
            &queue,
            screen,
            long_edge,
            &frame,
            orientation,
            None,
        );
        let (w, h) = phone.dimensions();
        // Dark desktop on the left, light desktop on the right.
        let picture = image::RgbImage::from_fn(w * 2, h, |x, y| {
            let p = phone.get_pixel(x % w, y).0;
            let back = desktop(x, y, x < w);
            let a = p[3] as f32 / 255.0;
            image::Rgb(std::array::from_fn(|i| {
                (p[i] as f32 * a + back[i] * (1.0 - a)) as u8
            }))
        });
        picture.save(out_dir.join(format!("{name}.png"))).unwrap();
    }
}

/// Renders the phone from all sides to `target/phone-turned`.
#[test]
#[ignore]
fn capture_turned_phone() {
    let (device, queue) = create_headless_gpu();
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/phone-turned");
    std::fs::create_dir_all(&out_dir).unwrap();
    let home = home_screen();
    let poses = [
        (0.0, 0.0),
        (8.0, 0.0),
        (40.0, -10.0),
        (90.0, 0.0),
        (150.0, -20.0),
        (180.0, 0.0),
        (215.0, 15.0),
        (270.0, 0.0),
        (-35.0, -50.0),
        (20.0, 70.0),
    ];
    for (name, color, orientation) in [
        ("space-black", None, 0.0),
        ("silver", Some("silver"), 0.0),
        ("gold", Some("gold"), 0.0),
        ("deep-purple", Some("deep_purple"), 0.0),
        ("landscape", None, 2.0),
    ] {
        let frame = PhoneFrame::new(Some("iPhone15,3"), color);
        let phones = poses.map(|(yaw, pitch): (f32, f32)| {
            let pose = Pose {
                yaw: yaw.to_radians(),
                pitch: pitch.to_radians(),
            };
            render_phone(&device, &queue, &home, 760, &frame, orientation, Some(pose))
        });
        let (w, h) = phones[0].dimensions();
        let picture = image::RgbImage::from_fn(w * 5, h * 2, |x, y| {
            let p = phones[(x / w + y / h * 5) as usize]
                .get_pixel(x % w, y % h)
                .0;
            let a = f32::from(p[3]) / 255.0;
            image::Rgb(std::array::from_fn(|i| {
                (f32::from(p[i]) * a + 205.0 * (1.0 - a)) as u8
            }))
        });
        picture.save(out_dir.join(format!("{name}.png"))).unwrap();
    }
}

#[test]
#[ignore]
fn capture_readme_screenshots() {
    let (device, queue) = create_headless_gpu();
    let out_dir = std::env::var_os("MIRRA_SCREENSHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("target")
                .join("screenshots")
        });
    std::fs::create_dir_all(&out_dir).unwrap();

    let demo_device = vec![MergedDevice {
        udid: "00008120-001234567890201E".to_string(),
        name: "iPhone của tôi".to_string(),
        model: "iPhone 14 Pro".to_string(),
        ios_version: "27.3".to_string(),
        battery_percent: Some(96),
        has_usb: true,
        has_wifi: true,
        wifi_ip: Some("192.168.1.88".to_string()),
        developer_mode: Some(true),
        ddi_mounted: true,
        wifi_paired: true,
        ready_zero_wda: true,
    }];

    let live_tuple = (
        "Mirra — iPhone [Auto USB/Wi-Fi]".to_string(),
        60.0_f32,
        5.8_f32,
        4120_u32,
        "Wi-Fi Zero-WDA HEVC".to_string(),
        true,
        false,
    );

    let doctor = HubDoctorSummary {
        report: DiagnosticReport {
            schema_version: mirra_diagnostics::REPORT_SCHEMA_V2.into(),
            generated_at: Utc::now(),
            os: "windows".into(),
            arch: "x86_64".into(),
            capabilities: None,
            redacted: true,
            checks: vec![
                DiagnosticCheck {
                    code: "E101".into(),
                    layer: CheckLayer::L1UsbAndAppleServices,
                    title: "Apple Devices / usbmuxd".into(),
                    status: CheckStatus::Pass,
                    summary: "AppleMobileDeviceProcess.exe & usbmuxd (127.0.0.1:27015) online."
                        .into(),
                    details: None,
                    remediation: None,
                    fix_action: None,
                    duration_ms: 12,
                },
                DiagnosticCheck {
                    code: "E301".into(),
                    layer: CheckLayer::L3DeveloperMode,
                    title: "iOS Developer Mode (AMFI)".into(),
                    status: CheckStatus::Pass,
                    summary: "Developer Mode ENABLED on iPhone (iPhone 14 Pro · iOS 27.3).".into(),
                    details: None,
                    remediation: None,
                    fix_action: None,
                    duration_ms: 48,
                },
                DiagnosticCheck {
                    code: "E401".into(),
                    layer: CheckLayer::L4CoreDeviceTunnel,
                    title: "iOS 17+ CoreDevice / DDI Tunnel".into(),
                    status: CheckStatus::Pass,
                    summary: "Cryptex1 DDI mounted · 85 RSD services · Display + HID ready.".into(),
                    details: None,
                    remediation: None,
                    fix_action: None,
                    duration_ms: 95,
                },
                DiagnosticCheck {
                    code: "E601".into(),
                    layer: CheckLayer::L6FirewallAndMdns,
                    title: "Windows Firewall & mDNS (AirPlay/Wi-Fi)".into(),
                    status: CheckStatus::Warn,
                    summary: "No dedicated Windows Firewall inbound rule found for Mirra ports."
                        .into(),
                    details: None,
                    remediation: Some("Allow Mirra on Private networks or click Sửa ngay.".into()),
                    fix_action: Some(FixAction {
                        id: "add_firewall_rule".into(),
                        description: "Add Windows Firewall rule".into(),
                        requires_admin: true,
                        command_preview: "netsh advfirewall ...".into(),
                    }),
                    duration_ms: 64,
                },
                DiagnosticCheck {
                    code: "E801".into(),
                    layer: CheckLayer::L8GpuAndMediaDecoder,
                    title: "GPU (wgpu) & WMF HEVC Decoder".into(),
                    status: CheckStatus::Pass,
                    summary: "Vulkan GPU + Windows Media Foundation HEVC/H.264 MFT ready.".into(),
                    details: None,
                    remediation: None,
                    fix_action: None,
                    duration_ms: 41,
                },
            ],
        },
    };

    // 1. Control Hub — Dark Liquid Glass (Connected + Control Center 4x2 + Live Audio)
    render_hub_shot(
        &device,
        &queue,
        540.0,
        660.0,
        2.0,
        UiThemeMode::Dark,
        HubTab::Devices,
        &demo_device,
        None,
        Some(&live_tuple),
        None,
        FileBridgeUiState::new(),
        &out_dir.join("control-hub-devices.png"),
    );

    // 2. Control Hub — iOS Light Mode (Plain-Vietnamese System Checks + Sửa ngay)
    render_hub_shot(
        &device,
        &queue,
        540.0,
        680.0,
        2.0,
        UiThemeMode::Light,
        HubTab::Doctor,
        &demo_device,
        None,
        Some(&live_tuple),
        Some(&doctor),
        FileBridgeUiState::new(),
        &out_dir.join("control-hub-diagnostics.png"),
    );

    // 3. Control Hub — Dark Liquid Glass (Settings with Adaptive Engine & Unified Controls)
    render_hub_shot(
        &device,
        &queue,
        540.0,
        740.0,
        2.0,
        UiThemeMode::Dark,
        HubTab::Settings,
        &demo_device,
        None,
        Some(&live_tuple),
        None,
        FileBridgeUiState::new(),
        &out_dir.join("control-hub-settings.png"),
    );

    // 3b. Control Hub — Native File & Media Bridge (4-Column Apple Photos Grid over Wi-Fi)
    let sample_media = vec![
        (
            "IMG_6291.HEIC",
            3_420_160u64,
            "14/12/2026 17:45",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6290.MOV",
            52_953_088u64,
            "14/12/2026 16:20",
            mirra_core::MediaKind::Video,
        ),
        (
            "IMG_6288.HEIC",
            2_890_400u64,
            "14/12/2026 15:10",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6287.HEIC",
            4_110_200u64,
            "14/12/2026 13:05",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6286.JPG",
            1_940_000u64,
            "13/12/2026 19:30",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6285.MP4",
            18_420_000u64,
            "13/12/2026 18:12",
            mirra_core::MediaKind::Video,
        ),
        (
            "IMG_6284.HEIC",
            3_150_800u64,
            "13/12/2026 14:40",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6283.HEIC",
            2_640_120u64,
            "13/12/2026 10:15",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6282.HEIC",
            3_780_500u64,
            "12/12/2026 21:08",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6281.MOV",
            24_600_000u64,
            "12/12/2026 17:50",
            mirra_core::MediaKind::Video,
        ),
        (
            "IMG_6280.JPG",
            2_120_300u64,
            "12/12/2026 11:22",
            mirra_core::MediaKind::Photo,
        ),
        (
            "IMG_6279.HEIC",
            3_010_900u64,
            "11/12/2026 09:44",
            mirra_core::MediaKind::Photo,
        ),
    ];

    let sample_overview = mirra_core::FileBridgeOverview {
        storage: mirra_core::DeviceStorageInfo {
            total_bytes: 256 * 1024 * 1024 * 1024,
            free_bytes: 94 * 1024 * 1024 * 1024,
            transport: mirra_core::FileBridgeTransport::Wifi,
            transport_detail_vi: "Wi-Fi mã hóa tốc độ cao".to_string(),
            device_name: "iPhone của tôi".to_string(),
        },
        media: sample_media
            .iter()
            .enumerate()
            .map(|(idx, (name, sz, lbl, kind))| mirra_core::MediaItem {
                remote_path: format!("/DCIM/104APPLE/{name}"),
                name: (*name).to_string(),
                size_bytes: *sz,
                modified_unix: 1_765_700_000 - (idx as i64) * 3_600,
                modified_label: (*lbl).to_string(),
                kind: *kind,
            })
            .collect(),
        apps: vec![
            mirra_core::ShareableApp {
                bundle_id: "org.videolan.vlc-ios".into(),
                display_name: "VLC".into(),
            },
            mirra_core::ShareableApp {
                bundle_id: "com.readdle.ReaddleDocsIPad".into(),
                display_name: "Documents".into(),
            },
        ],
    };

    let mut files_media_state = FileBridgeUiState::new();
    files_media_state.set_overview(sample_overview.clone());
    files_media_state.select_media_path("/DCIM/104APPLE/IMG_6291.HEIC".to_string());
    files_media_state.select_media_path("/DCIM/104APPLE/IMG_6288.HEIC".to_string());
    files_media_state
        .local_exported_files
        .insert("IMG_6291.HEIC".to_string(), 3_420_160);
    files_media_state
        .local_exported_files
        .insert("IMG_6287.HEIC".to_string(), 4_110_200);
    files_media_state
        .local_exported_files
        .insert("IMG_6284.HEIC".to_string(), 3_150_800);
    for (idx, (name, _, _, _)) in sample_media.iter().enumerate() {
        let rgba = make_scenic_sample_thumb(idx, 180);
        files_media_state
            .thumb_pending_rgba
            .insert(format!("/DCIM/104APPLE/{name}"), Some((180, 180, rgba)));
    }
    render_hub_shot(
        &device,
        &queue,
        540.0,
        700.0,
        2.0,
        UiThemeMode::Light,
        HubTab::Files,
        &demo_device,
        None,
        Some(&live_tuple),
        None,
        files_media_state,
        &out_dir.join("control-hub-files-media.png"),
    );

    // 3c. Control Hub — Dedicated Single-Folder `Thư mục Mirra` (2-Way AirDrop Workflow)
    let mut files_apps_state = FileBridgeUiState::new();
    files_apps_state.set_overview(sample_overview);
    files_apps_state.sub_tab = FileBridgeSubTab::Apps;
    files_apps_state.selected_app_bundle = Some("org.videolan.vlc-ios".to_string());
    files_apps_state.current_app_dir = "/Documents/Mirra".to_string();
    files_apps_state.last_summary = Some(mirra_core::TransferSummary {
        direction: mirra_core::TransferDirection::Upload,
        files_transferred: 1,
        files_skipped: 0,
        bytes_transferred: 4_820_992,
        destination_label: "Tệp › Trên iPhone › VLC › Mirra".to_string(),
        destination_dir: None,
        cancelled: false,
    });
    files_apps_state.app_entries = vec![
        mirra_core::RemoteFileEntry {
            path: "/Documents/Mirra/CongViec".into(),
            name: "CongViec".into(),
            is_dir: true,
            size_bytes: 0,
            modified_unix: 1_765_700_000,
            modified_label: "14/12/2026 14:00".into(),
        },
        mirra_core::RemoteFileEntry {
            path: "/Documents/Mirra/BaoCao_Q4_2026.pdf".into(),
            name: "BaoCao_Q4_2026.pdf".into(),
            is_dir: false,
            size_bytes: 4_820_992,
            modified_unix: 1_765_698_000,
            modified_label: "14/12/2026 13:30".into(),
        },
        mirra_core::RemoteFileEntry {
            path: "/Documents/Mirra/Slide_GioiThieu.pptx".into(),
            name: "Slide_GioiThieu.pptx".into(),
            is_dir: false,
            size_bytes: 12_450_816,
            modified_unix: 1_765_694_000,
            modified_label: "14/12/2026 11:15".into(),
        },
        mirra_core::RemoteFileEntry {
            path: "/Documents/Mirra/GhiChu_Hop.txt".into(),
            name: "GhiChu_Hop.txt".into(),
            is_dir: false,
            size_bytes: 18_432,
            modified_unix: 1_765_690_000,
            modified_label: "13/12/2026 16:45".into(),
        },
    ];
    render_hub_shot(
        &device,
        &queue,
        540.0,
        700.0,
        2.0,
        UiThemeMode::Light,
        HubTab::Files,
        &demo_device,
        None,
        Some(&live_tuple),
        None,
        files_apps_state,
        &out_dir.join("control-hub-files-apps.png"),
    );

    // 4. Floating Transparent iPhone Pro Chassis (preserve existing Retina asset if source missing)
    if let Some(src_screen) = std::env::var_os("MIRRA_SCREENSHOT_SOURCE") {
        render_iphone_chassis_shot(
            &device,
            &queue,
            Path::new(&src_screen),
            &out_dir.join("iphone-pro-floating.png"),
        );
    }
}

/// Generates clean, privacy-safe procedural scenic landscape thumbnails for the README 4-column Grid.
fn make_scenic_sample_thumb(seed: usize, dim: u32) -> Vec<u8> {
    let palettes: [([f32; 3], [f32; 3], [f32; 3], [f32; 3]); 8] = [
        (
            [255.0, 126.0, 95.0],
            [254.0, 180.0, 123.0],
            [65.0, 56.0, 96.0],
            [255.0, 232.0, 175.0],
        ),
        (
            [18.0, 102.0, 184.0],
            [86.0, 204.0, 242.0],
            [16.0, 55.0, 92.0],
            [235.0, 248.0, 255.0],
        ),
        (
            [24.0, 32.0, 72.0],
            [72.0, 198.0, 165.0],
            [15.0, 22.0, 42.0],
            [190.0, 255.0, 235.0],
        ),
        (
            [238.0, 156.0, 167.0],
            [255.0, 221.0, 225.0],
            [116.0, 72.0, 102.0],
            [255.0, 248.0, 240.0],
        ),
        (
            [45.0, 90.0, 76.0],
            [148.0, 200.0, 162.0],
            [24.0, 54.0, 46.0],
            [235.0, 245.0, 220.0],
        ),
        (
            [98.0, 58.0, 162.0],
            [249.0, 119.0, 148.0],
            [32.0, 24.0, 58.0],
            [255.0, 214.0, 165.0],
        ),
        (
            [214.0, 145.0, 82.0],
            [248.0, 212.0, 148.0],
            [84.0, 56.0, 42.0],
            [255.0, 242.0, 206.0],
        ),
        (
            [34.0, 72.0, 118.0],
            [132.0, 176.0, 218.0],
            [22.0, 38.0, 62.0],
            [250.0, 236.0, 210.0],
        ),
    ];
    let (sky_top, sky_bot, hill_col, sun_col) = palettes[seed % palettes.len()];
    let sun_x = 0.25 + ((seed * 37) % 50) as f32 / 100.0;
    let sun_y = 0.26 + ((seed * 19) % 20) as f32 / 100.0;
    let phase = (seed as f32) * 1.1;

    let mut out = vec![0u8; (dim * dim * 4) as usize];
    for y in 0..dim {
        let ny = y as f32 / dim as f32;
        for x in 0..dim {
            let nx = x as f32 / dim as f32;
            let mut r = sky_top[0] * (1.0 - ny) + sky_bot[0] * ny;
            let mut g = sky_top[1] * (1.0 - ny) + sky_bot[1] * ny;
            let mut b = sky_top[2] * (1.0 - ny) + sky_bot[2] * ny;

            // Soft glowing sun / moon disc
            let dx = nx - sun_x;
            let dy = ny - sun_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let glow = (1.0 - (dist / 0.28).min(1.0)).powf(2.2) * 0.75;
            r = r * (1.0 - glow) + sun_col[0] * glow;
            g = g * (1.0 - glow) + sun_col[1] * glow;
            b = b * (1.0 - glow) + sun_col[2] * glow;

            // Distant layered mountain ridge
            let ridge1 = 0.58 + 0.09 * (nx * 5.2 + phase).sin() + 0.04 * (nx * 11.0).cos();
            let ridge2 = 0.72 + 0.07 * (nx * 6.8 + phase + 2.0).cos();
            if ny > ridge1 {
                let mix = 0.58;
                r = r * (1.0 - mix) + hill_col[0] * mix;
                g = g * (1.0 - mix) + hill_col[1] * mix;
                b = b * (1.0 - mix) + hill_col[2] * mix;
            }
            if ny > ridge2 {
                let shade = 0.72 + 0.28 * (1.0 - ny);
                r = hill_col[0] * shade;
                g = hill_col[1] * shade;
                b = hill_col[2] * shade;
            }

            let idx = ((y * dim + x) * 4) as usize;
            out[idx] = r.clamp(0.0, 255.0) as u8;
            out[idx + 1] = g.clamp(0.0, 255.0) as u8;
            out[idx + 2] = b.clamp(0.0, 255.0) as u8;
            out[idx + 3] = 255;
        }
    }
    out
}

/// Renders every state of the start screen to `target/home-screens`, without opening a window.
#[test]
#[ignore]
fn capture_home_screens() {
    use mirra_core::AirPlayLink::{Live, Waiting};
    let (device, queue) = create_headless_gpu();
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/home-screens");
    std::fs::create_dir_all(&out_dir).unwrap();
    let live = (
        "Mirra — iPhone".to_string(),
        58.0_f32,
        3.5_f32,
        4120_u32,
        "AirPlay".to_string(),
        false,
        false,
    );
    let link = |picture, touch, pin: Option<&str>| WirelessLink {
        picture,
        touch,
        pin: pin.map(str::to_string),
        receiver_name: "Mirra".into(),
        model: Some("iPhone15,3".into()),
        about: mirra_core::PhoneFacts {
            name: Some("Minh's iPhone".into()),
            ios: Some("26.2".into()),
            ios_build: Some("23C55".into()),
            address: Some("192.168.1.24".into()),
        },
        battery: Some(78),
    };
    let shots = [
        ("1-start", HubTab::Home, None),
        (
            "2-waiting",
            HubTab::Home,
            Some(link(Waiting, TouchLink::Waiting, None)),
        ),
        (
            "3-pin",
            HubTab::Home,
            Some(link(Waiting, TouchLink::Ready, Some("0427"))),
        ),
        (
            "4-no-bluetooth",
            HubTab::Home,
            Some(link(Waiting, TouchLink::Unavailable, None)),
        ),
        (
            "5-live",
            HubTab::Home,
            Some(link(Live, TouchLink::Ready, None)),
        ),
        (
            "6-live-no-touch",
            HubTab::Home,
            Some(link(Live, TouchLink::Unavailable, None)),
        ),
        (
            "5-live-update",
            HubTab::Home,
            Some(link(Live, TouchLink::Ready, None)),
        ),
        ("1-start-update-loading", HubTab::Home, None),
        ("7-settings-update", HubTab::Settings, None),
        ("7-settings", HubTab::Settings, None),
        ("7-learn-connect", HubTab::Settings, None),
        ("7-learn-start", HubTab::Settings, None),
        ("7-learn-click", HubTab::Settings, None),
        ("7-learn-check", HubTab::Settings, None),
        ("7-settings-custom", HubTab::Settings, None),
        ("7-notification-apps", HubTab::NotificationApps, None),
        ("8-cable", HubTab::Devices, None),
        ("9-files", HubTab::Files, None),
        ("10-share-off", HubTab::Share, None),
        ("11-share-on", HubTab::Share, None),
        (
            "12-share-on-busy",
            HubTab::Share,
            Some(link(Live, TouchLink::Ready, None)),
        ),
    ];
    for theme in [UiThemeMode::Dark, UiThemeMode::Light] {
        for (name, tab, link) in &shots {
            render_hub_shot(
                &device,
                &queue,
                480.0,
                if name.ends_with("settings-update") {
                    2100.0
                } else if *tab == HubTab::Settings {
                    1500.0
                } else if name.ends_with("busy") {
                    1000.0
                } else {
                    680.0
                },
                1.5,
                theme,
                *tab,
                &[],
                link.as_ref(),
                link.is_some().then_some(&live),
                None,
                FileBridgeUiState::new(),
                &out_dir.join(format!("{name}-{theme:?}.png")),
            );
        }
    }
}
