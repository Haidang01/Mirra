mod events;
mod resize;
mod screenshot;

use crate::edge_swipe::{self, EdgePress};
use crate::gpu::{GpuRenderer, PhoneFrame};
use crate::icon::with_app_icon;
use crate::input_dispatch::{InputCommand, OrderedInputDispatcher};
use crate::layout::{ChassisHit, PhoneFrameLayout, PhoneOrientation};
use crate::scheduler::{FramePacer, FrameReadyNotifier};
use crate::turn::{self, Pose, Turn};
use crate::MirrorWindowOptions;
use mirra_core::control_center::{self, Spot};
use mirra_core::{
    AvSyncTracker, HardwareButton, HostAdaptiveController, InputBackend, MediaId, MirraConfig,
    MirraError, Point, Result, RollingPressureSignals, ScreenSize, SessionMode, TelemetryTracker,
    TimestampProvenance, VideoFrame, VietnameseInputMode,
};
use resize::ResizeState;
pub(crate) use resize::{MAX_LONG_EDGE, MIN_LONG_EDGE};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{
    CursorIcon, ResizeDirection, Window, WindowAttributes, WindowButtons, WindowId, WindowLevel,
};

pub(super) struct PressState {
    win_start: (f64, f64),
    ios_start: Point,
    started_at: Instant,
    last_move_sent: Instant,
    ctrl_held: bool,
    pub(super) live_touch_active: bool,
}

/// The iPhone's animation when Control Center, or a part of it, goes away.
const CONTROL_CENTER: Duration = Duration::from_millis(900);

/// Reusable Floating Transparent iPhone Pro Window (shared by standalone CLI mirror and
/// multi-window Mirra Control Hub GUI).
pub(crate) struct PhoneWindow {
    pub(crate) options: MirrorWindowOptions,
    pub(super) frame: PhoneFrame,
    pub(super) frame_rx: watch::Receiver<Option<VideoFrame>>,
    pub(super) frame_notifier: FrameReadyNotifier,
    pub(super) shutdown_tx: watch::Sender<bool>,
    pub(crate) input: Arc<dyn InputBackend>,
    pub(super) input_dispatcher: OrderedInputDispatcher,
    pub(crate) telemetry: TelemetryTracker,
    pub(super) window: Arc<Window>,
    pub(super) gpu: GpuRenderer,
    last_frame: Option<VideoFrame>,
    pub(super) last_uploaded_id: Option<MediaId>,
    pub(super) pending_present_id: Option<MediaId>,
    pub(super) pending_present_ingress: Option<Instant>,
    pub(super) pending_present_ntp_us: Option<i64>,
    pub(super) pending_present_provenance: TimestampProvenance,
    pub(super) pending_present_source_ts: Option<(i64, u32)>,
    pub(super) last_presented_source_ts: Option<(i64, u32)>,
    pub(super) av_sync: Option<AvSyncTracker>,
    pub(super) frame_pacer: FramePacer,
    adaptive_ctrl: HostAdaptiveController,
    last_adaptive_eval: Instant,
    last_perf_log: Instant,
    prev_c_drops: u64,
    prev_d_drops: u64,
    last_title_update: Instant,
    last_title: String,
    pub(super) last_cursor: CursorIcon,
    pub(super) cursor_pos: (f64, f64),
    pub(super) modifiers: ModifiersState,
    left_press: Option<PressState>,
    /// Where the upright phone was last clicked without a drag.
    pub(crate) last_click: Option<Spot>,
    wants_menu: bool,
    /// A press near an edge of the screen, until it is clear what it is.
    pub(super) edge_press: Option<EdgePress>,
    /// The user turns the phone around to look at it. The iPhone is not touched meanwhile.
    pub(super) turn: Option<Turn>,
    rt_handle: Handle,
    pub(crate) always_on_top: bool,
    pub(crate) orientation: PhoneOrientation,
    pub(super) last_frame_landscape: bool,
    /// Side to turn to when the video becomes landscape: the last one the user chose for one.
    landscape_side: PhoneOrientation,
    pub(super) frame_portrait_size: ScreenSize,
    pub(super) long_edge_logical: f64,
    pub(super) resize_state: Arc<ResizeState>,
    pub(super) hover_close: f32,
    pub(super) hover_button: f32,
    pub(super) pressed_button: f32,
    pub(super) hud_overlay_enabled: bool,
    pub(super) hud_lines: Vec<String>,
}

impl PhoneWindow {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create(
        event_loop: &ActiveEventLoop,
        options: MirrorWindowOptions,
        frame_rx: watch::Receiver<Option<VideoFrame>>,
        shutdown_tx: watch::Sender<bool>,
        input: Arc<dyn InputBackend>,
        telemetry: TelemetryTracker,
        rt_handle: Handle,
        frame_notifier: FrameReadyNotifier,
    ) -> Result<Self> {
        let init_long = options.default_height.clamp(MIN_LONG_EDGE, MAX_LONG_EDGE);
        let orientation = PhoneOrientation::Portrait;
        let frame = PhoneFrame::new(
            options.phone_model.as_deref(),
            options.phone_color.as_deref(),
        );
        let (init_w, init_h) = frame.layout.window_size_for_orientation(
            options.ios_logical_size,
            init_long,
            orientation,
        );

        let mut attrs = WindowAttributes::default()
            .with_title(&options.title)
            .with_inner_size(LogicalSize::new(init_w, init_h))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(true)
            // Maximizing or snapping to half the screen would stretch the phone.
            .with_enabled_buttons(WindowButtons::CLOSE | WindowButtons::MINIMIZE)
            .with_window_level(if options.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        attrs = with_app_icon(attrs);

        let win = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| MirraError::Window(format!("create phone window: {e}")))?,
        );
        // Windows' own Vietnamese keyboard holds a word back until it is finished, so it is only
        // used when the phone cannot compose the letters itself.
        win.set_ime_allowed(!input.phone_composes_text());
        let resize_state = Arc::new(ResizeState::default());
        if !resize::install(&win, &resize_state) {
            warn!("Could not lock the phone window's aspect ratio while resizing");
        }
        let gpu = pollster::block_on(GpuRenderer::new(Arc::clone(&win), options.present_policy))?;
        telemetry.set_gpu_adapter(gpu.adapter_name());
        let refresh_hz = win
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|mh| mh as f32 / 1000.0);
        telemetry.set_monitor_refresh_hz(refresh_hz);
        let av_sync = options.av_sync.clone();
        if let Some(ref sync) = av_sync {
            sync.set_present_video_clock_active(true);
        }
        let frame_pacer = FramePacer::new(options.streaming_profile, refresh_hz);
        let adaptive_ctrl =
            HostAdaptiveController::new(SessionMode::CoreDeviceUsb, telemetry.session_epoch());
        let input_dispatcher = OrderedInputDispatcher::spawn(
            &rt_handle,
            Arc::clone(&input),
            telemetry.clone(),
            shutdown_tx.subscribe(),
            options.airplay.clone(),
        );
        win.request_redraw();
        info!("Floating iPhone Pro chassis ready (drag bezel or Alt+drag to move, drag a corner or the outer edge to resize, Ctrl+Shift+R rotate, Ctrl+Shift+F FPS HUD, Ctrl+ +/- resize, Ctrl+Shift+T always-on-top, Ctrl+Q close)");

        let init_title = options.title.clone();
        let mut phone = Self {
            always_on_top: options.always_on_top,
            orientation,
            last_frame_landscape: false,
            // The side seen on a real iPhone. The video does not tell it; Ctrl+Shift+R switches.
            landscape_side: PhoneOrientation::LandscapeRight,
            frame_portrait_size: ScreenSize::new(
                options
                    .ios_logical_size
                    .width
                    .min(options.ios_logical_size.height),
                options
                    .ios_logical_size
                    .width
                    .max(options.ios_logical_size.height),
            ),
            long_edge_logical: init_long,
            resize_state,
            options,
            frame,
            frame_rx,
            frame_notifier,
            shutdown_tx,
            input,
            input_dispatcher,
            telemetry,
            window: win,
            gpu,
            last_frame: None,
            last_uploaded_id: None,
            pending_present_id: None,
            pending_present_ingress: None,
            pending_present_ntp_us: None,
            pending_present_provenance: TimestampProvenance::Unavailable,
            pending_present_source_ts: None,
            last_presented_source_ts: None,
            av_sync,
            frame_pacer,
            adaptive_ctrl,
            last_adaptive_eval: Instant::now(),
            last_perf_log: Instant::now(),
            prev_c_drops: 0,
            prev_d_drops: 0,
            last_title_update: Instant::now(),
            last_title: init_title,
            last_cursor: CursorIcon::Default,
            cursor_pos: (0.0, 0.0),
            modifiers: ModifiersState::empty(),
            left_press: None,
            last_click: None,
            wants_menu: false,
            edge_press: None,
            turn: None,
            rt_handle: rt_handle.clone(),
            hover_close: 0.0,
            hover_button: 0.0,
            pressed_button: 0.0,
            hud_overlay_enabled: false,
            hud_lines: Vec::new(),
        };
        // A size saved on a larger monitor must still fit on this one.
        phone.sync_resize_limits();
        if phone.max_long_edge() < phone.long_edge_logical {
            phone.set_long_edge(phone.max_long_edge());
        }
        Ok(phone)
    }

    pub(crate) fn id(&self) -> WindowId {
        self.window.id()
    }

    pub(crate) fn request_redraw(&self) {
        self.window.request_redraw();
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub(crate) fn press_hardware_button(&self, button: HardwareButton) {
        self.input_dispatcher
            .send(InputCommand::PressButton(button));
    }

    /// The user can show on the picture where something is in Control Center.
    pub(crate) fn can_show_spots(&self) -> bool {
        self.options
            .airplay
            .as_ref()
            .is_some_and(|a| a.has_picture() && a.is_known_phone())
            && self.input.is_connected() == Some(true)
            && !self.last_frame_landscape
    }

    /// Opens Control Center, after closing it if it `is_open`.
    pub(crate) fn open_control_center(&self, is_open: bool) {
        let input = Arc::clone(&self.input);
        self.rt_handle.spawn(async move {
            let opened = async {
                if is_open {
                    input.press_button(HardwareButton::Home).await?;
                    tokio::time::sleep(CONTROL_CENTER).await;
                }
                control_center::open(&*input).await
            };
            if let Err(e) = opened.await {
                warn!("Control Center was not opened: {e}");
            }
        });
    }

    /// Closes the list of receivers and Control Center.
    pub(crate) fn close_control_center(&self) {
        let input = Arc::clone(&self.input);
        self.rt_handle.spawn(async move {
            for _ in 0..2 {
                if let Err(e) = control_center::touch(&*input, control_center::OUTSIDE).await {
                    warn!("Control Center was not closed: {e}");
                    return;
                }
                tokio::time::sleep(CONTROL_CENTER).await;
            }
        });
    }

    pub(crate) fn set_vietnamese_input_mode(&self, mode: VietnameseInputMode) {
        self.input.set_vietnamese_input_mode(mode);
    }

    pub(crate) fn toggle_hud_overlay(&mut self) -> bool {
        self.hud_overlay_enabled = !self.hud_overlay_enabled;
        info!(
            "Advanced FPS HUD overlay: {}",
            if self.hud_overlay_enabled {
                "ON"
            } else {
                "OFF"
            }
        );
        self.last_title_update = Instant::now() - Duration::from_secs(2);
        self.refresh_title();
        self.window.request_redraw();
        self.hud_overlay_enabled
    }

    pub(super) fn refresh_monitor_refresh_rate(&self) {
        let refresh_hz = self
            .window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|mh| mh as f32 / 1000.0);
        self.telemetry.set_monitor_refresh_hz(refresh_hz);
    }

    pub(crate) fn bring_forward(&self) {
        self.window.set_minimized(false);
        self.window.focus_window();
        self.window.request_redraw();
    }

    /// Moves the phone next to `other`, whose instructions it would otherwise cover.
    pub(crate) fn place_beside(&self, other: &Window) {
        if other.is_minimized() == Some(true) || other.is_visible() == Some(false) {
            return;
        }
        let (Ok(at), Some(monitor)) = (other.outer_position(), other.current_monitor()) else {
            return;
        };
        let (size, phone) = (other.outer_size(), self.window.outer_size());
        let (screen_at, screen) = (monitor.position(), monitor.size());
        let gap = (12.0 * other.scale_factor()) as i32;
        let x = beside(
            (at.x, size.width as i32),
            phone.width as i32,
            (screen_at.x, screen.width as i32),
            gap,
        );
        let lowest = screen_at.y + screen.height as i32 - phone.height as i32;
        let y = at.y.min(lowest).max(screen_at.y);
        self.window.set_outer_position(PhysicalPosition::new(x, y));
    }

    pub(crate) fn set_frame_color(&mut self, color: Option<&str>) {
        if self.options.phone_color.as_deref() != color {
            self.options.phone_color = color.map(Into::into);
            self.update_frame();
        }
    }

    /// What the user's own iPhone is, once it told.
    pub(crate) fn own_model(&self) -> Option<String> {
        let airplay = self.options.airplay.as_ref()?;
        airplay.is_known_phone().then(|| airplay.phone_model())?
    }

    /// Makes the window look like the iPhone that mirrors, as soon as that is known.
    pub(super) fn update_frame(&mut self) {
        let model = self.options.airplay.as_ref().and_then(|a| a.phone_model());
        if model.is_some() {
            self.options.phone_model = model;
        }
        let frame = PhoneFrame::new(
            self.options.phone_model.as_deref(),
            self.options.phone_color.as_deref(),
        );
        if self.frame == frame {
            return;
        }
        let has_new_shape = self.frame.layout != frame.layout;
        self.frame = frame;
        if has_new_shape {
            info!("The window looks like an {}", frame.phone.name);
            // The same mouse position may mean another spot on the phone.
            self.release_touch();
            self.sync_resize_limits();
            self.set_long_edge(self.long_edge_logical);
        }
        self.window.request_redraw();
    }

    pub(crate) fn toggle_always_on_top(&mut self) -> bool {
        self.keep_on_top(!self.always_on_top);
        self.always_on_top
    }

    pub(crate) fn keep_on_top(&mut self, is_on: bool) {
        if self.always_on_top == is_on {
            return;
        }
        self.always_on_top = is_on;
        self.window.set_window_level(if self.always_on_top {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        });
        info!("Always-on-top: {}", self.always_on_top);
    }

    pub(crate) fn set_orientation(&mut self, new_orient: PhoneOrientation) {
        if self.orientation == new_orient {
            return;
        }
        // The same mouse position means another spot on the phone once it is turned.
        self.release_touch();
        self.orientation = new_orient;
        self.sync_resize_limits();
        // A wide landscape phone can be longer than the monitor is high.
        self.long_edge_logical = self.long_edge_logical.min(self.max_long_edge());
        let (w, h) = self.frame.layout.window_size_for_orientation(
            self.frame_portrait_size,
            self.long_edge_logical,
            new_orient,
        );
        info!(
            "Phone orientation -> {} ({}x{})",
            new_orient.label_vi(),
            w,
            h
        );
        let size = LogicalSize::new(w, h);
        let origin = self.turned_origin(size.to_physical(self.window.scale_factor()));
        let _ = self.window.request_inner_size(size);
        if let Some(origin) = origin {
            self.window.set_outer_position(origin);
        }
        self.window.request_redraw();
    }

    /// Where to put the window when it changes to `size`, or `None` to leave it.
    fn turned_origin(&self, size: PhysicalSize<u32>) -> Option<PhysicalPosition<i32>> {
        if self.window.is_minimized() == Some(true) {
            return None;
        }
        let at = self.window.outer_position().ok()?;
        let old = self.window.outer_size();
        let monitor = self.window.current_monitor()?;
        let (screen_at, screen) = (monitor.position(), monitor.size());
        Some(PhysicalPosition::new(
            recentered(
                (at.x, old.width as i32),
                size.width as i32,
                (screen_at.x, screen.width as i32),
            ),
            recentered(
                (at.y, old.height as i32),
                size.height as i32,
                (screen_at.y, screen.height as i32),
            ),
        ))
    }

    /// Lifts the finger if the mouse is holding one down on the phone.
    pub(super) fn release_touch(&mut self) {
        if self.edge_press.take().is_some_and(|p| p.is_swiping()) {
            let pt = self.window_to_ios_clamped(self.cursor_pos.0, self.cursor_pos.1);
            self.input_dispatcher.send(InputCommand::TouchUp(pt));
        }
        if let Some(press) = self.left_press.take() {
            if press.live_touch_active {
                let pt = self.window_to_ios_clamped(self.cursor_pos.0, self.cursor_pos.1);
                self.input_dispatcher.send(InputCommand::TouchUp(pt));
            }
        }
    }

    /// Starts to turn the phone around. `false` when it is not known from behind.
    pub(super) fn begin_turn(&mut self) -> bool {
        if self.frame.phone.back.is_none() {
            return false;
        }
        self.release_touch();
        let turn = Turn::grab(self.turn.as_ref(), self.cursor_pos, Instant::now());
        self.turn = Some(turn);
        self.set_cursor(CursorIcon::Grabbing);
        self.window.request_redraw();
        true
    }

    pub(super) fn move_turn(&mut self) {
        let size = self.window.inner_size();
        if let Some(turn) = &mut self.turn {
            turn.drag(self.cursor_pos, f64::from(size.width.min(size.height)));
            self.window.request_redraw();
        }
    }

    pub(super) fn end_turn(&mut self) {
        if let Some(turn) = &mut self.turn {
            turn.release(Instant::now());
            self.set_cursor(CursorIcon::Default);
            self.window.request_redraw();
        }
    }

    /// How to draw the phone now, or `None` for the front. Asks for the next picture by itself
    /// while the phone swings back.
    pub(super) fn turned_pose(&mut self) -> Option<Pose> {
        let turn = self.turn.as_ref()?;
        let pose = turn.pose(Instant::now());
        if pose.is_none() {
            self.turn = None;
        } else if !turn.is_held() {
            let window = Arc::clone(&self.window);
            self.rt_handle.spawn(async move {
                tokio::time::sleep(turn::STEP).await;
                window.request_redraw();
            });
        }
        pose
    }

    pub(super) fn set_cursor(&mut self, cursor: CursorIcon) {
        if cursor != self.last_cursor {
            self.last_cursor = cursor;
            self.window.set_cursor(cursor);
        }
    }

    /// Takes a press that may become a swipe from an edge. `false` when it cannot.
    pub(super) fn begin_edge_press(&mut self) -> bool {
        let is_turned_by_hand = self.orientation.is_landscape() != self.last_frame_landscape;
        if is_turned_by_hand || self.modifiers.control_key() || !self.input.supports_live_touch() {
            return false;
        }
        let ios = self.options.ios_logical_size;
        let size = PhoneFrameLayout::view_size(ios, self.orientation);
        let per_pixel = size.0 / f64::from(self.window.inner_size().width.max(1));
        self.edge_press = EdgePress::new(
            self.cursor_pos,
            self.cursor_view(),
            size,
            per_pixel,
            Instant::now(),
        );
        if self.edge_press.is_none() {
            return false;
        }
        // Without a new picture nothing else would notice that the press is held.
        let window = Arc::clone(&self.window);
        self.rt_handle.spawn(async move {
            tokio::time::sleep(edge_swipe::HOLD + Duration::from_millis(5)).await;
            window.request_redraw();
        });
        true
    }

    pub(super) fn cursor_view(&self) -> Point {
        let window = self.window.inner_size();
        self.frame.layout.window_to_view(
            self.cursor_pos,
            (window.width, window.height),
            self.options.ios_logical_size,
            self.orientation,
        )
    }

    pub(crate) fn rotate_next(&mut self) -> PhoneOrientation {
        let next = self.orientation.next_manual(self.last_frame_landscape);
        if self.last_frame_landscape {
            self.landscape_side = next;
        }
        self.set_orientation(next);
        next
    }

    pub(crate) fn apply_phone_scale(&mut self, delta_long: f64) {
        self.set_long_edge(
            (self.long_edge_logical + delta_long).clamp(MIN_LONG_EDGE, self.max_long_edge()),
        );
        self.resize_state.mark_finished();
    }

    fn set_long_edge(&mut self, long_edge: f64) {
        self.long_edge_logical = long_edge;
        let (w, h) = self.frame.layout.window_size_for_orientation(
            self.frame_portrait_size,
            self.long_edge_logical,
            self.orientation,
        );
        let _ = self.window.request_inner_size(LogicalSize::new(w, h));
    }

    /// Current window `width / height`.
    fn window_aspect(&self) -> f64 {
        let (w, h) = self.frame.layout.window_size_for_orientation(
            self.frame_portrait_size,
            10_000.0,
            self.orientation,
        );
        w / h
    }

    /// Longest phone (logical pixels) that still fits on the current monitor.
    fn max_long_edge(&self) -> f64 {
        let Some(monitor) = self.window.current_monitor() else {
            return MAX_LONG_EDGE;
        };
        let size = monitor.size().to_logical::<f64>(self.window.scale_factor());
        let aspect = self.window_aspect();
        let long_per_h = aspect.max(1.0);
        let fit_h = size.height.min(size.width / aspect);
        (fit_h * long_per_h).clamp(MIN_LONG_EDGE, MAX_LONG_EDGE)
    }

    /// Tells the resize hook the current aspect ratio, monitor and scale.
    pub(super) fn sync_resize_limits(&self) {
        let scale = self.window.scale_factor();
        self.resize_state.set_limits(
            self.window_aspect(),
            MIN_LONG_EDGE * scale,
            self.max_long_edge() * scale,
        );
    }

    /// Whether the user asked for Mirra's menu, once after each time.
    pub(crate) fn take_menu_request(&mut self) -> bool {
        std::mem::take(&mut self.wants_menu)
    }

    /// Phone length to remember, once after each time the user changed the size.
    pub(crate) fn take_changed_height(&self) -> Option<f64> {
        self.resize_state
            .take_finished()
            .then(|| self.long_edge_logical.round())
    }

    pub(super) fn window_to_ios(&self, wx: f64, wy: f64) -> Option<Point> {
        let sz = self.window.inner_size();
        self.frame.layout.window_to_ios(
            wx,
            wy,
            sz.width,
            sz.height,
            self.options.ios_logical_size,
            self.orientation,
        )
    }

    pub(super) fn window_to_ios_clamped(&self, wx: f64, wy: f64) -> Point {
        let sz = self.window.inner_size();
        self.frame.layout.window_to_ios_clamped(
            wx,
            wy,
            sz.width,
            sz.height,
            self.options.ios_logical_size,
            self.orientation,
        )
    }

    pub(super) fn hit_test(&self, wx: f64, wy: f64) -> ChassisHit {
        let sz = self.window.inner_size();
        self.frame
            .layout
            .hit_test(wx, wy, sz.width, sz.height, self.orientation)
    }

    pub(super) fn resize_direction(&self, wx: f64, wy: f64) -> Option<ResizeDirection> {
        let sz = self.window.inner_size();
        self.frame
            .layout
            .resize_direction(wx, wy, sz.width, sz.height, self.orientation)
    }

    pub(super) fn refresh_title(&mut self) {
        if self.last_title_update.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_title_update = Instant::now();
        let snap = self.telemetry.snapshot();
        // Evaluate receiver-side adaptive pressure at ~1Hz (off the 60fps hot path)
        if self.last_adaptive_eval.elapsed() >= Duration::from_secs(1) {
            let dt = self.last_adaptive_eval.elapsed();
            self.last_adaptive_eval = Instant::now();
            let signals =
                RollingPressureSignals::from_snapshot(&snap, self.prev_c_drops, self.prev_d_drops);
            self.prev_c_drops = snap.compressed_drops;
            self.prev_d_drops = snap.decoded_drops;
            let _ = self.adaptive_ctrl.evaluate(signals, dt);
        }
        if self.last_perf_log.elapsed()
            >= Duration::from_secs(if self.hud_overlay_enabled { 2 } else { 5 })
            && snap.unique_frames_presented > 0
        {
            self.last_perf_log = Instant::now();
            info!(
                "PhoneWindow perf: req={} neg={:?} src={:.1} recv={:.1} dec={:.1} uniq_pres={:.1} gpu={:.1} hz={:?} (1%low={:.1} raw={:.1}) | ft_act(p50/p95/p99)={:.1}/{:.1}/{:.1}ms | ft_raw(p50/p95/p99)={:.1}/{:.1}/{:.1}ms | dec_p95={:.1}ms | pres_p95={:.1}ms | dup={} drops(c/d)={}/{} | cpu={:?}% | aud(u/o)={}/{} occ={:.1}ms | av={}({:?}ms, {:?}ppm) | mode={:?}",
                snap.requested_fps,
                snap.negotiated_fps,
                snap.source_fps,
                snap.received_fps,
                snap.fps,
                snap.unique_presented_fps,
                snap.gpu_render_fps,
                snap.monitor_refresh_hz,
                snap.fps_1pct_low,
                snap.raw_fps_1pct_low,
                snap.frame_time_p50_ms,
                snap.frame_time_p95_ms,
                snap.frame_time_p99_ms,
                snap.raw_frame_time_p50_ms,
                snap.raw_frame_time_p95_ms,
                snap.raw_frame_time_p99_ms,
                snap.decode_p95_ms,
                snap.present_p95_ms,
                snap.duplicate_presents,
                snap.compressed_drops,
                snap.decoded_drops,
                snap.cpu_usage_pct.map(|v| (v * 10.0).round() / 10.0),
                snap.audio_underruns,
                snap.audio_overruns,
                snap.audio_buffer_ms,
                snap.av_sync_state,
                snap.av_offset_ms.map(|v| (v * 10.0).round() / 10.0),
                snap.av_drift_ppm.map(|v| (v * 10.0).round() / 10.0),
                self.gpu.present_mode(),
            );
        }
        let next_title = if self.hud_overlay_enabled {
            let hz_s = snap
                .monitor_refresh_hz
                .map(|h| format!("{h:.0}Hz"))
                .unwrap_or_else(|| "?Hz".into());
            let cpu_s = snap
                .cpu_usage_pct
                .map(|c| format!("{c:.1}%"))
                .unwrap_or_else(|| "n/a".into());
            let drift_s = snap
                .av_offset_ms
                .map(|o| format!("{o:+.1}ms"))
                .unwrap_or_else(|| "n/a".into());
            let ppm_s = snap
                .av_drift_ppm
                .map(|p| format!("{p:+.0}ppm"))
                .unwrap_or_else(|| "n/a".into());
            let range_s = match self.gpu.active_color_range() {
                mirra_core::ColorRange::Limited => "420v Ltd",
                mirra_core::ColorRange::Full => "420f Full",
            };
            let mbps = snap.bitrate_kbps as f32 / 1000.0;
            self.hud_lines = vec![
                format!(
                    "FPS  src {:.1} | dec {:.1} | pres {:.1} | 1%L {:.1}/{:.1} ({})",
                    snap.source_fps,
                    snap.fps,
                    snap.unique_presented_fps,
                    snap.fps_1pct_low,
                    snap.raw_fps_1pct_low,
                    hz_s
                ),
                format!(
                    "VID  {}x{} | {:.1} Mbps | {} | {:?}",
                    snap.frame_width,
                    snap.frame_height,
                    mbps,
                    range_s,
                    self.gpu.present_mode()
                ),
                format!(
                    "LAT  dec {:.1}/{:.1}/{:.1}ms | ft95 {:.1}/{:.1}ms | pr {:.1}ms",
                    snap.decode_p50_ms,
                    snap.decode_p95_ms,
                    snap.decode_p99_ms,
                    snap.frame_time_p95_ms,
                    snap.raw_frame_time_p95_ms,
                    snap.present_p95_ms
                ),
                format!(
                    "SYS  drop {}/{} | dup {} | CPU {} | aud {}/{}",
                    snap.compressed_drops,
                    snap.decoded_drops,
                    snap.duplicate_presents,
                    cpu_s,
                    snap.audio_underruns,
                    snap.audio_overruns
                ),
                format!(
                    "AV   {} ({}, {})  [Ctrl+Shift+F]",
                    snap.av_sync_state, drift_s, ppm_s
                ),
            ];
            if !snap.adaptive_hud_summary.is_empty() {
                self.hud_lines.push(snap.adaptive_hud_summary.clone());
            } else {
                self.hud_lines.push(format!(
                    "ADP  {} | net {:.1}ms {:.1}% ({}) | abuf {:.0}ms | rec {}",
                    snap.adaptive_workload,
                    snap.network_jitter_ms,
                    snap.packet_loss_pct,
                    snap.network_health,
                    snap.adaptive_audio_target_ms,
                    snap.freeze_recoveries,
                ));
            }
            format!(
                "{} [HUD] req:{} neg:{} src:{:.1} dec:{:.1} pres:{:.1} 1%low:{:.1} {} | ft95:{:.1}ms dec95:{:.1}ms | drop:{} dup:{} | cpu:{} | av:{}",
                self.options.title,
                snap.requested_fps,
                snap.negotiated_fps.map(|n| n.to_string()).unwrap_or_else(|| "?".into()),
                snap.source_fps,
                snap.fps,
                snap.unique_presented_fps,
                snap.fps_1pct_low,
                hz_s,
                snap.frame_time_p95_ms,
                snap.decode_p95_ms,
                snap.frames_dropped,
                snap.duplicate_presents,
                cpu_s,
                drift_s,
            )
        } else {
            self.hud_lines.clear();
            format!(
                "{} — {:.1} FPS | dec {:.1}ms | {}",
                self.options.title, snap.fps, snap.decode_ms, snap.active_video_backend
            )
        };
        if next_title != self.last_title {
            self.last_title = next_title;
            self.window.set_title(&self.last_title);
        }
    }

    pub(super) fn poll_latest_frame(&mut self) {
        // Clear pending wake bit BEFORE sampling the latest watch slot so concurrent
        // frame arrivals always re-arm a fresh wakeup (T05 zero-missed-wake invariant).
        self.frame_notifier.acknowledge_wake();
        let maybe_new = {
            let borrowed = self.frame_rx.borrow();
            borrowed.as_ref().and_then(|f| {
                let candidate_id = if f.meta.id.sequence != 0 {
                    f.meta.id
                } else {
                    MediaId::new(f.meta.id.epoch, f.frame_seq)
                };
                match self.last_uploaded_id {
                    // Reject stale epoch frames or already-uploaded frames
                    Some(prev) if candidate_id.epoch < prev.epoch => None,
                    Some(prev) if candidate_id == prev => None,
                    _ => Some((f.clone(), candidate_id)),
                }
            })
        };

        if let Some((frame, candidate_id)) = maybe_new {
            if let Some(prev) = self.last_uploaded_id {
                if candidate_id.epoch == prev.epoch && candidate_id.sequence > prev.sequence + 1 {
                    self.telemetry
                        .record_decoded_drop(candidate_id.sequence - prev.sequence - 1);
                }
            }
            self.last_uploaded_id = Some(candidate_id);
            self.update_frame();
            let now = Instant::now();
            if let Some(decoded_at) = frame.meta.decoded_at {
                self.telemetry.record_queue_wait(
                    now.saturating_duration_since(decoded_at).as_secs_f32() * 1000.0,
                );
            }
            let frame_is_landscape = frame.width > frame.height;

            // Keep chassis aspect ratio locked 1:1 to exact cropped incoming video proportions
            // so AirPlay / CoreDevice frames fill the OLED cutout with zero stretching or margins.
            let short_px = frame.width.min(frame.height).max(2);
            let long_px = frame.width.max(frame.height).max(2);
            let cur_aspect = self.frame_portrait_size.width as f64
                / self.frame_portrait_size.height.max(1) as f64;
            let new_aspect = short_px as f64 / long_px as f64;
            let aspect_changed = (new_aspect - cur_aspect).abs() > 0.005;
            if aspect_changed {
                self.frame_portrait_size = ScreenSize::new(short_px, long_px);
                self.sync_resize_limits();
            }

            let mut resized_for_orient = false;
            if frame_is_landscape != self.last_frame_landscape {
                self.last_frame_landscape = frame_is_landscape;
                self.telemetry.set_landscape(frame_is_landscape);
                let turned = self
                    .orientation
                    .for_video(frame_is_landscape, self.landscape_side);
                resized_for_orient = turned != self.orientation;
                self.set_orientation(turned);
            }
            if aspect_changed && !resized_for_orient {
                let (w, h) = self.frame.layout.window_size_for_orientation(
                    self.frame_portrait_size,
                    self.long_edge_logical,
                    self.orientation,
                );
                info!(
                    "Auto-fitted floating iPhone chassis to video {}x{} -> window {}x{}",
                    frame.width, frame.height, w, h
                );
                let _ = self.window.request_inner_size(LogicalSize::new(w, h));
            }
            let upload_t0 = Instant::now();
            self.gpu.upload_frame(&frame);
            self.telemetry
                .record_gpu_upload(upload_t0.elapsed().as_secs_f32() * 1000.0);
            if let (Some(src_ts), TimestampProvenance::SourceTicks { clock_hz }) =
                (frame.meta.source_timestamp, frame.meta.pts_provenance)
            {
                self.frame_pacer.observe_source_timestamp(src_ts, clock_hz);
                self.pending_present_source_ts = Some((src_ts, clock_hz));
            } else {
                self.pending_present_source_ts = None;
            }
            self.pending_present_id = Some(candidate_id);
            self.pending_present_ingress = frame.meta.ingress_at.or(frame.meta.decoded_at);
            self.pending_present_ntp_us = frame.meta.ntp_media_time_us;
            self.pending_present_provenance = frame.meta.pts_provenance;
            self.last_frame = Some(frame);
        }
    }
}

impl Drop for PhoneWindow {
    fn drop(&mut self) {
        if let Some(ref sync) = self.av_sync {
            sync.set_present_video_clock_active(false);
        }
    }
}

pub(crate) struct StandaloneMirrorPending {
    pub(crate) options: MirrorWindowOptions,
    pub(crate) frame_rx: watch::Receiver<Option<VideoFrame>>,
    pub(crate) shutdown_tx: watch::Sender<bool>,
    pub(crate) input: Arc<dyn InputBackend>,
    pub(crate) telemetry: TelemetryTracker,
    pub(crate) rt_handle: Handle,
    pub(crate) frame_notifier: FrameReadyNotifier,
}

pub(crate) struct StandaloneMirrorApp {
    pub(crate) pending: Option<StandaloneMirrorPending>,
    pub(crate) phone: Option<PhoneWindow>,
}

impl ApplicationHandler<()> for StandaloneMirrorApp {
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        if let Some(phone) = &self.phone {
            phone.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.phone.is_some() {
            return;
        }
        if let Some(p) = self.pending.take() {
            match PhoneWindow::create(
                event_loop,
                p.options,
                p.frame_rx,
                p.shutdown_tx,
                p.input,
                p.telemetry,
                p.rt_handle,
                p.frame_notifier,
            ) {
                Ok(phone) => self.phone = Some(phone),
                Err(e) => {
                    warn!("Failed creating floating iPhone window: {e}");
                    event_loop.exit();
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(phone) = &mut self.phone {
            if phone.id() == window_id {
                let close = phone.handle_event(event);
                if phone.take_menu_request() {
                    // The menu belongs to the main app, which is not there.
                    phone.swipe_back();
                }
                if let Some(height) = phone.take_changed_height() {
                    let mut config = MirraConfig::load_or_default();
                    config.default_phone_height = height;
                    if let Err(e) = config.save() {
                        warn!("Could not save the phone window size: {e}");
                    }
                }
                if close {
                    event_loop.exit();
                }
            }
        }
    }
}

/// Left edge for a window of `width` next to `other`: on its right, else on its left, else as far
/// right as the screen allows. Pairs are (left edge, width).
fn beside(other: (i32, i32), width: i32, screen: (i32, i32), gap: i32) -> i32 {
    let screen_end = screen.0 + screen.1;
    let right = other.0 + other.1 + gap;
    let left = other.0 - gap - width;
    if right + width <= screen_end {
        right
    } else if left >= screen.0 {
        left
    } else {
        (screen_end - width).max(screen.0)
    }
}

/// Start of a window edge of length `new` that keeps the middle of `old`, moved onto the screen.
/// Pairs are (start, length).
fn recentered(old: (i32, i32), new: i32, screen: (i32, i32)) -> i32 {
    let start = old.0 + (old.1 - new) / 2;
    start.min(screen.0 + screen.1 - new).max(screen.0)
}

#[cfg(test)]
mod placement_tests {
    use super::{beside, recentered};

    #[test]
    fn a_turned_phone_keeps_its_middle_and_stays_on_screen() {
        assert_eq!(recentered((800, 270), 560, (0, 1920)), 655);
        // Near the right edge, near the left edge, and longer than the screen.
        assert_eq!(recentered((1640, 270), 560, (0, 1920)), 1360);
        assert_eq!(recentered((-1920, 270), 560, (-1920, 1920)), -1920);
        assert_eq!(recentered((100, 270), 1200, (0, 1080)), 0);
    }

    #[test]
    fn the_phone_opens_next_to_the_hub_and_on_screen() {
        assert_eq!(beside((100, 600), 350, (0, 1920), 16), 716);
        assert_eq!(beside((1200, 600), 350, (0, 1920), 16), 834);
        assert_eq!(beside((200, 600), 350, (0, 1000), 16), 650);
        // A second monitor on the left has negative coordinates.
        assert_eq!(beside((-700, 600), 350, (-1920, 1920), 16), -1066);
    }
}
