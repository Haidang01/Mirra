use crate::hub::views::configure_vietnamese_fonts;
use crate::icon::with_app_icon;
use crate::ios_ui::{apply_ios_visuals, IosPalette};
use mirra_core::config::UiThemeMode;
use mirra_core::{MirraError, Result};
use std::sync::Arc;
use tracing::warn;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SHOW_WINDOW_CMD, SW_HIDE, SW_RESTORE};
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes};

pub(super) const HUB_SIZE: LogicalSize<f64> = LogicalSize::new(480.0, 680.0);

pub(super) struct HubGpuSurface {
    pub(super) window: Arc<Window>,
    pub(super) surface: wgpu::Surface<'static>,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) config: wgpu::SurfaceConfiguration,
    pub(super) egui_ctx: egui::Context,
    pub(super) egui_state: egui_winit::State,
    pub(super) egui_renderer: egui_wgpu::Renderer,
    /// Theme and whether the window is glass.
    pub(super) applied_look: (UiThemeMode, bool),
}

impl HubGpuSurface {
    /// `false` while the window is minimized or hidden.
    pub(super) fn is_showing(&self) -> bool {
        self.window.is_visible() != Some(false) && self.window.is_minimized() != Some(true)
    }

    /// Takes the window off the screen and the taskbar.
    pub(super) fn hide(&self) {
        self.show_command(SW_HIDE);
    }

    /// Shows the window in front, whether it was hidden, minimized or covered.
    pub(super) fn bring_forward(&self) {
        self.show_command(SW_RESTORE);
        self.window.focus_window();
        self.window.request_redraw();
    }

    // Not with winit's `set_visible`: a second start of Mirra shows this window from outside, and
    // winit would then still take it for hidden.
    fn show_command(&self, command: SHOW_WINDOW_CMD) {
        if let Ok(RawWindowHandle::Win32(handle)) = self.window.window_handle().map(|h| h.as_raw())
        {
            // SAFETY: the handle belongs to `self.window`.
            let _ = unsafe { ShowWindow(HWND(handle.hwnd.get() as *mut _), command) };
        }
    }

    pub(super) fn create(event_loop: &ActiveEventLoop, look: (UiThemeMode, bool)) -> Result<Self> {
        let mut attrs = WindowAttributes::default()
            .with_title("Mirra")
            .with_inner_size(HUB_SIZE)
            .with_min_inner_size(LogicalSize::new(420.0, 142.0))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(true);
        attrs = with_app_icon(attrs);

        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| MirraError::Window(format!("create hub window: {e}")))?,
        );
        let size = window.inner_size();

        // Prefer Vulkan first on Windows so frameless transparent rounded corners composite
        // cleanly via DWM (identical to the floating iPhone Pro window).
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
            let Some(adapter) =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                }))
            else {
                last_gpu_err = Some(format!("no adapter on {backends:?}"));
                continue;
            };
            let caps = surface.get_capabilities(&adapter);
            if caps.formats.is_empty() || caps.alpha_modes.is_empty() {
                last_gpu_err = Some(format!("empty surface capabilities on {backends:?}"));
                continue;
            }
            match pollster::block_on(
                adapter.request_device(&wgpu::DeviceDescriptor::default(), None),
            ) {
                Ok((device, queue)) => {
                    selected = Some((surface, adapter, device, queue, caps));
                    break;
                }
                Err(e) => {
                    warn!("Hub request_device failed on {backends:?}: {e}; trying next backend");
                    last_gpu_err = Some(format!("request_device on {backends:?}: {e}"));
                }
            }
        }
        let (surface, _adapter, device, queue, caps) = selected.ok_or_else(|| {
            MirraError::Window(format!(
                "No GPU adapter/device available for Control Hub ({})",
                last_gpu_err.unwrap_or_else(|| "all backends failed".into())
            ))
        })?;
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);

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

        // Prefer non-blocking present modes (Mailbox -> FifoRelaxed -> Immediate -> Fifo) so
        // Control Hub animations/scrolls NEVER stall the shared `winit` event loop on VSync
        // while the floating PhoneWindow renders 60fps (Intel UHD Vulkan exposes [Immediate, Fifo]).
        let present_mode = select_hub_present_mode(&caps.present_modes);
        let desired_maximum_frame_latency = if matches!(
            present_mode,
            wgpu::PresentMode::Mailbox | wgpu::PresentMode::Immediate
        ) {
            1
        } else {
            2
        };

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency,
        };
        surface.configure(&device, &config);

        let egui_ctx = egui::Context::default();
        configure_vietnamese_fonts(&egui_ctx);
        apply_ios_visuals(&egui_ctx, IosPalette::new(look.0, look.1));
        apply_window_look(&window, look);

        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);

        window.request_redraw();
        Ok(Self {
            window,
            surface,
            device,
            queue,
            config,
            egui_ctx,
            egui_state,
            egui_renderer,
            applied_look: look,
        })
    }

    pub(super) fn ensure_look(&mut self, look: (UiThemeMode, bool)) {
        if self.applied_look != look {
            apply_ios_visuals(&self.egui_ctx, IosPalette::new(look.0, look.1));
            apply_window_look(&self.window, look);
            self.applied_look = look;
        }
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.window.request_redraw();
    }

    pub(super) fn render<F>(&mut self, build_ui: F) -> std::time::Duration
    where
        F: FnMut(&egui::Context),
    {
        let raw_input = self.egui_state.take_egui_input(self.window.as_ref());
        let full_output = self.egui_ctx.run(raw_input, build_ui);
        let repaint_after = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX);
        self.egui_state
            .handle_platform_output(self.window.as_ref(), full_output.platform_output);

        let tris = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);
        for (id, delta) in &full_output.textures_delta.set {
            self.egui_renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }

        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point: full_output.pixels_per_point,
        };

        let output = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return std::time::Duration::ZERO;
            }
            Err(e) => {
                warn!("Hub surface error: {e}");
                return std::time::Duration::MAX;
            }
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mirra_hub_encoder"),
            });

        self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &tris,
            &screen_desc,
        );

        {
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mirra_hub_rpass"),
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
            let mut rpass = rpass.forget_lifetime();
            self.egui_renderer.render(&mut rpass, &tris, &screen_desc);
        }

        self.queue.submit(Some(encoder.finish()));
        output.present();

        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }
        repaint_after
    }
}

/// Asks Windows to blur what is behind the window and to round its corners.
fn apply_window_look(window: &Window, (theme, is_glass): (UiThemeMode, bool)) {
    window.set_theme(Some(match theme {
        UiThemeMode::Dark => winit::window::Theme::Dark,
        UiThemeMode::Light => winit::window::Theme::Light,
    }));
    #[cfg(target_os = "windows")]
    if crate::ios_ui::glass::is_supported() {
        use winit::platform::windows::{BackdropType, CornerPreference, WindowExtWindows};
        let (backdrop, corners) = if is_glass {
            (BackdropType::TransientWindow, CornerPreference::Round)
        } else {
            (BackdropType::None, CornerPreference::DoNotRound)
        };
        window.set_system_backdrop(backdrop);
        window.set_corner_preference(corners);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = is_glass;
}

pub(crate) fn select_hub_present_mode(available: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    if available.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else if available.contains(&wgpu::PresentMode::FifoRelaxed) {
        wgpu::PresentMode::FifoRelaxed
    } else if available.contains(&wgpu::PresentMode::Immediate) {
        wgpu::PresentMode::Immediate
    } else if available.contains(&wgpu::PresentMode::Fifo) {
        wgpu::PresentMode::Fifo
    } else {
        available
            .first()
            .copied()
            .unwrap_or(wgpu::PresentMode::Fifo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_present_mode_prefers_non_blocking_on_intel_vulkan() {
        let intel_vulkan = [wgpu::PresentMode::Immediate, wgpu::PresentMode::Fifo];
        assert_eq!(
            select_hub_present_mode(&intel_vulkan),
            wgpu::PresentMode::Immediate
        );
        let dgpu_vulkan = [
            wgpu::PresentMode::Fifo,
            wgpu::PresentMode::Mailbox,
            wgpu::PresentMode::Immediate,
        ];
        assert_eq!(
            select_hub_present_mode(&dgpu_vulkan),
            wgpu::PresentMode::Mailbox
        );
    }
}
