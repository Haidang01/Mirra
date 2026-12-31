use crate::hub::dialogs::{
    decode_preview_rgba, open_file_with_default_app, open_folder_in_explorer, pick_files_dialog,
    pick_folder_dialog,
};
use crate::hub::model::{
    merge_devices_by_udid, DynamicToast, FileBridgeSubTab, FileBridgeUiState, HubBackendCallbacks,
    HubDeviceEntry, HubDoctorSummary, HubEvent, HubMirrorRequest, HubTab, MediaPreviewState,
    MergedDevice, SpotLesson, TouchLink, UiIntent, WirelessLink,
};
use crate::hub::surface::{HubGpuSurface, HUB_SIZE};
use crate::hub::thumb_cache::{decode_square_thumb_rgba, read_cached_thumb, write_cached_thumb};
use crate::hub::tray::{Tray, TrayAction, TrayState};
use crate::hub::views::draw_ios_control_hub;
use crate::i18n::{
    fmt_action_failed, fmt_audio_devices_found, fmt_default_dir_set, fmt_downloaded_toast,
    fmt_file_transport_mode, fmt_fixing_action, fmt_folder_created, fmt_rotated,
    fmt_saved_screenshot, fmt_sending_files, fmt_upload_summary, strings,
};
use crate::ios_ui::{glass, is_transient_backend, IosPalette};
use crate::{pointer, spawn_frame_wakeup, spawn_status_wakeup, wake_proxy, PhoneWindow};
use mirra_core::config::UiThemeMode;
use mirra_core::control_center::FIRST_RECEIVER;
use mirra_core::update::Update;
use mirra_core::{
    MediaItem, MirraConfig, MirraError, NotificationApps, Result, SessionState, TransferDirection,
    WifiShare,
};
use mirra_diagnostics::FixAction;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

/// After the start, which has enough to do.
const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(15);
const UPDATE_CHECKS: Duration = Duration::from_secs(12 * 60 * 60);
/// While the PC is offline.
const UPDATE_RETRY: Duration = Duration::from_secs(60 * 60);

/// Launches the frameless rounded **iOS 26/27 Liquid Glass Control Hub** + on-demand floating
/// transparent iPhone Pro mirror window on a single native multi-window `winit` event loop.
pub fn run_control_hub_app(
    initial_config: MirraConfig,
    callbacks: Arc<dyn HubBackendCallbacks>,
    rt_handle: Handle,
) -> Result<()> {
    let event_loop = EventLoop::<HubEvent>::with_user_event()
        .build()
        .map_err(|e| MirraError::Window(e.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();

    // Adaptive Hub ticker: 16ms (~60 FPS) while egui is actively animating (scroll inertia,
    // sliding switches, spinners, dropdowns), dropping instantly to 450ms idle housekeeping (0% GPU).
    let hub_anim_active = Arc::new(AtomicBool::new(false));
    let hub_anim_notify = Arc::new(tokio::sync::Notify::new());
    let tick_proxy = proxy.clone();
    let tick_anim_active = Arc::clone(&hub_anim_active);
    let tick_anim_notify = Arc::clone(&hub_anim_notify);
    rt_handle.spawn(async move {
        let mut last_housekeep = Instant::now();
        loop {
            if tick_anim_active.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(16)).await;
                if tick_proxy.send_event(HubEvent::HubAnimTick).is_err() {
                    break;
                }
                if last_housekeep.elapsed() >= Duration::from_millis(450) {
                    last_housekeep = Instant::now();
                    if tick_proxy.send_event(HubEvent::HubRepaint).is_err() {
                        break;
                    }
                }
            } else {
                tokio::select! {
                    _ = tick_anim_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(450)) => {
                        last_housekeep = Instant::now();
                        if tick_proxy.send_event(HubEvent::HubRepaint).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    let audio_devices = callbacks.list_audio_devices();
    let installs_updates = callbacks.installs_updates();

    let mut app = ControlHubApp {
        config: initial_config,
        callbacks,
        rt_handle,
        proxy,
        hub: None,
        tray: None,
        phone: None,
        tab: HubTab::Home,
        mini_mode: false,
        lesson: SpotLesson::default(),
        was_complete: false,
        devices: Vec::new(),
        merged_devices: Vec::new(),
        scanning: false,
        busy_label: None,
        toast: None,
        doctor: None,
        doctor_running: false,
        last_live_backend: None,
        last_surfaced_error: None,
        connect_error: None,
        retry_wifi_notify: None,
        audio_ctrl: None,
        audio_devices,
        files_state: FileBridgeUiState::new(),
        share: Arc::default(),
        transfer_cancel: None,
        thumb_cancel: None,
        pending_drops: Vec::new(),
        last_drop_at: None,
        last_drop_from_phone_window: false,
        hub_anim_active,
        hub_anim_notify,
        hub_tick_counter: 0,
        cached_phone_snap: None,
        update: Update::default(),
        next_update_check: Instant::now() + FIRST_UPDATE_CHECK,
        installs_updates,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| MirraError::Window(e.to_string()))?;

    if let Some(phone) = app.phone.take() {
        phone.shutdown();
    }
    Ok(())
}

fn look(config: &MirraConfig) -> (UiThemeMode, bool) {
    (config.ui_theme, config.ui_glass && glass::is_supported())
}

struct ControlHubApp {
    config: MirraConfig,
    callbacks: Arc<dyn HubBackendCallbacks>,
    rt_handle: Handle,
    proxy: EventLoopProxy<HubEvent>,
    hub: Option<HubGpuSurface>,
    /// `None` when Windows refused it. The main window is then never hidden.
    tray: Option<Tray>,
    phone: Option<PhoneWindow>,
    tab: HubTab,
    mini_mode: bool,
    lesson: SpotLesson,
    /// The current wireless session has had picture and touch once.
    was_complete: bool,
    devices: Vec<HubDeviceEntry>,
    merged_devices: Vec<MergedDevice>,
    scanning: bool,
    busy_label: Option<String>,
    toast: Option<DynamicToast>,
    doctor: Option<HubDoctorSummary>,
    doctor_running: bool,
    last_live_backend: Option<String>,
    last_surfaced_error: Option<String>,
    connect_error: Option<mirra_core::LocalizedError>,
    retry_wifi_notify: Option<Arc<tokio::sync::Notify>>,
    audio_ctrl: Option<mirra_core::LiveAudioController>,
    audio_devices: Vec<String>,
    files_state: FileBridgeUiState,
    share: Arc<WifiShare>,
    transfer_cancel: Option<Arc<AtomicBool>>,
    thumb_cancel: Option<Arc<AtomicBool>>,
    pending_drops: Vec<PathBuf>,
    last_drop_at: Option<Instant>,
    last_drop_from_phone_window: bool,
    hub_anim_active: Arc<AtomicBool>,
    hub_anim_notify: Arc<tokio::sync::Notify>,
    hub_tick_counter: u64,
    cached_phone_snap: Option<(Instant, mirra_core::TelemetrySnapshot)>,
    update: Update,
    next_update_check: Instant,
    installs_updates: bool,
}

impl ControlHubApp {
    fn sync_window_size(&self) {
        let Some(hub) = &self.hub else { return };
        // Keep ONE size across all tabs so switching tabs NEVER triggers
        // GPU swapchain recreation (0ms instant switch); only resize when toggling Mini Bar!
        let target = if self.mini_mode {
            LogicalSize::new(446.0, 146.0)
        } else {
            HUB_SIZE
        };
        let _ = hub.window.request_inner_size(target);
    }

    fn show_toast(&mut self, is_error: bool, text: impl Into<String>) {
        self.toast = Some(DynamicToast {
            is_error,
            text: text.into(),
            expires_at: Instant::now() + Duration::from_secs(4),
        });
    }

    /// `None` without a wireless session.
    fn wireless_link(&self) -> Option<WirelessLink> {
        let phone = self.phone.as_ref()?;
        let airplay = phone.options.airplay.as_ref()?;
        let status = airplay.status.borrow().clone();
        Some(WirelessLink {
            picture: status.link,
            pin: status.pin,
            touch: match phone.input.is_connected() {
                None => TouchLink::Unavailable,
                Some(false) => TouchLink::Waiting,
                Some(true) => TouchLink::Ready,
            },
            receiver_name: airplay.receiver_name.clone(),
            model: status.model,
            about: status.about,
            battery: phone.input.phone_battery(),
        })
    }

    /// Follows the phone: a lesson needs its picture, and takes the click on it.
    fn follow_lesson(&mut self) {
        let phone = self.phone.as_mut().filter(|p| p.can_show_spots());
        self.lesson = match (self.lesson, phone) {
            (_, None) => SpotLesson::NoPhone,
            (SpotLesson::NoPhone, Some(_)) => SpotLesson::Ready,
            (SpotLesson::Click, Some(phone)) => phone
                .last_click
                .take()
                .map_or(SpotLesson::Click, SpotLesson::Check),
            (lesson, Some(_)) => lesson,
        };
    }

    /// Gets out of the way the first time a session has both picture and touch.
    fn step_aside_when_complete(&mut self) {
        if self.was_complete || !self.wireless_link().is_some_and(|l| l.is_complete()) {
            return;
        }
        self.was_complete = true;
        let is_first_time = self.config.show_guide;
        if is_first_time {
            self.config.show_guide = false;
            self.save_quietly();
        }
        if self.tab == HubTab::Home {
            self.hide_hub();
            if let Some(tray) = self.tray.as_ref().filter(|_| is_first_time) {
                tray.show_hint();
            }
        }
    }

    fn hide_hub(&self) {
        match (&self.hub, &self.tray) {
            (Some(hub), Some(_)) => hub.hide(),
            (Some(hub), None) => hub.window.set_minimized(true),
            (None, _) => {}
        }
    }

    fn show_hub(&self) {
        if let Some(hub) = &self.hub {
            hub.bring_forward();
        }
    }

    /// Closing the main window leaves the iPhone on the screen. Without one, Mirra ends.
    fn close_hub(&mut self, event_loop: &ActiveEventLoop) {
        if self.phone.is_some() {
            self.hide_hub();
        } else {
            self.quit(event_loop);
        }
    }

    fn quit(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(phone) = self.phone.take() {
            phone.shutdown();
        }
        event_loop.exit();
    }

    fn tray_state(&self) -> TrayState {
        TrayState {
            language: self.config.language.resolve(),
            phone_is_open: self.phone.is_some(),
            phone_is_pinned: self.phone.as_ref().is_some_and(|p| p.always_on_top),
            has_update: self.update.release().is_some(),
        }
    }

    fn use_tray(&mut self, event_loop: &ActiveEventLoop, action: TrayAction) {
        match action {
            TrayAction::Open => {
                // Not the settings, which have an entry of their own. Files may be on their way.
                if !matches!(self.tab, HubTab::Share | HubTab::Files) {
                    self.open_tab(HubTab::Home);
                }
                self.show_hub();
            }
            TrayAction::Update => {
                if self.mini_mode {
                    self.mini_mode = false;
                    self.sync_window_size();
                }
                self.open_tab(HubTab::Home);
                self.show_hub();
            }
            TrayAction::Settings => {
                if self.mini_mode {
                    self.mini_mode = false;
                    self.sync_window_size();
                }
                self.open_tab(HubTab::Settings);
                self.show_hub();
            }
            TrayAction::Share => {
                if self.mini_mode {
                    self.mini_mode = false;
                    self.sync_window_size();
                }
                self.open_tab(HubTab::Share);
                self.show_hub();
            }
            TrayAction::Pin => {
                if let Some(phone) = &mut self.phone {
                    phone.toggle_always_on_top();
                }
                self.remember_pin();
            }
            TrayAction::ShowPhone => {
                if let Some(phone) = &self.phone {
                    phone.bring_forward();
                }
            }
            TrayAction::Connect => {
                self.open_tab(HubTab::Home);
                self.show_hub();
                if self.phone.is_none() && self.busy_label.is_none() {
                    self.trigger_mirror(HubMirrorRequest::AirPlay);
                }
            }
            TrayAction::Disconnect => self.apply_intents(event_loop, vec![UiIntent::StopMirror]),
            TrayAction::Quit => self.quit(event_loop),
        }
    }

    /// The iPhone stays above other windows, or not, the next time as well.
    fn remember_pin(&mut self) {
        let Some(phone) = &self.phone else { return };
        if self.config.default_always_on_top != phone.always_on_top {
            self.config.default_always_on_top = phone.always_on_top;
            self.save_quietly();
        }
    }

    fn save_quietly(&self) {
        if let Err(e) = self.config.save() {
            warn!("Could not save the settings: {e}");
        }
    }

    fn open_tab(&mut self, tab: HubTab) {
        self.tab = tab;
        match tab {
            HubTab::Doctor if self.doctor.is_none() && !self.doctor_running => {
                self.trigger_doctor();
            }
            HubTab::Files if self.files_state.overview.is_none() && !self.files_state.loading => {
                self.trigger_file_overview();
            }
            HubTab::Devices => self.trigger_scan(),
            HubTab::Share => {
                self.open_share();
            }
            _ => {}
        }
    }

    /// Opens the page for files over Wi-Fi, unless it is open already.
    fn open_share(&mut self) -> bool {
        if self.share.is_open() {
            return true;
        }
        let share = Arc::clone(&self.share);
        match self.callbacks.open_wifi_share(share, &self.config) {
            Ok(()) => true,
            Err(e) => {
                self.show_toast(true, e.to_string());
                false
            }
        }
    }

    /// Lets the iPhone fetch `paths`. `from_phone_window`: they were dropped on the iPhone, so the
    /// page opens there if it can.
    fn share_files(&mut self, paths: &[PathBuf], from_phone_window: bool) {
        let lang = self.config.language.resolve();
        if self.share.offer(paths) == 0 {
            let note = lang.pick(
                "Chưa gửi được thư mục, hãy nén lại rồi thả file nén",
                "Folders cannot be sent; zip it first",
            );
            self.show_toast(true, note);
            if from_phone_window {
                self.show_hub();
            }
            return;
        }
        if !self.open_share() {
            self.show_hub();
            return;
        }
        if from_phone_window {
            if self.share.view().is_page_open {
                return;
            }
            if self.wireless_link().is_some_and(|l| l.is_complete()) {
                self.open_share_on_phone();
                return;
            }
        }
        self.tab = HubTab::Share;
        self.show_hub();
    }

    fn open_share_on_phone(&mut self) {
        let (Some(phone), Some(address)) = (&self.phone, self.share.view().address) else {
            return;
        };
        phone.bring_forward();
        let input = Arc::clone(&phone.input);
        self.rt_handle.spawn(async move {
            match input.open_by_search(&address).await {
                Ok(true) => info!("Opened the file page on the iPhone"),
                Ok(false) => info!("The file page was not opened: the iPhone is not on the screen"),
                Err(e) => warn!("The file page was not opened on the iPhone: {e}"),
            }
        });
    }

    fn trigger_scan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let list = cb.scan_devices(&cfg);
            let _ = proxy.send_event(HubEvent::DevicesLoaded(list));
        });
    }

    fn trigger_mirror(&mut self, req: HubMirrorRequest) {
        if self.busy_label.is_some() {
            return;
        }
        if let Some(old) = self.phone.take() {
            old.shutdown();
        }
        let lang = self.config.language.resolve();
        self.busy_label = Some(strings(lang).busy_connecting_iphone.to_string());
        self.toast = None;
        self.connect_error = None;
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let res = cb.start_mirror(req, &cfg).map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::MirrorStarted(res));
        });
    }

    fn trigger_mount_ddi(&mut self) {
        if self.busy_label.is_some() {
            return;
        }
        let lang = self.config.language.resolve();
        self.busy_label = Some(strings(lang).busy_activating_iphone.to_string());
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let (ok, message) = match cb.mount_ddi(&cfg) {
                Ok(msg) => (true, msg),
                Err(e) => (
                    false,
                    fmt_action_failed(
                        lang,
                        "Không thể kích hoạt kết nối",
                        "Could not enable connection",
                        &e.to_string(),
                    ),
                ),
            };
            let _ = proxy.send_event(HubEvent::ActionFinished {
                ok,
                message,
                rescan: true,
            });
        });
    }

    fn trigger_wifi_pair(&mut self) {
        if self.busy_label.is_some() {
            return;
        }
        let lang = self.config.language.resolve();
        self.busy_label = Some(strings(lang).busy_trust_iphone.to_string());
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let (ok, message) = match cb.wifi_pair(&cfg) {
                Ok(msg) => (true, msg),
                Err(e) => (
                    false,
                    fmt_action_failed(
                        lang,
                        "Ghép Wi-Fi lỗi",
                        "Wi-Fi pairing failed",
                        &e.to_string(),
                    ),
                ),
            };
            let _ = proxy.send_event(HubEvent::ActionFinished {
                ok,
                message,
                rescan: true,
            });
        });
    }

    fn trigger_reveal_dev_mode(&mut self) {
        if self.busy_label.is_some() {
            return;
        }
        let lang = self.config.language.resolve();
        self.busy_label = Some(strings(lang).busy_revealing_dev_mode.to_string());
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let (ok, message) = match cb.reveal_developer_mode(&cfg) {
                Ok(msg) => (true, msg),
                Err(e) => (
                    false,
                    fmt_action_failed(
                        lang,
                        "Không hiện được Chế độ nhà phát triển",
                        "Could not reveal Developer Mode",
                        &e.to_string(),
                    ),
                ),
            };
            let _ = proxy.send_event(HubEvent::ActionFinished {
                ok,
                message,
                rescan: true,
            });
        });
    }

    fn check_for_update(&mut self, by_user: bool) {
        if self.update.is_busy() {
            return;
        }
        self.next_update_check = Instant::now() + UPDATE_CHECKS;
        self.update = Update::Checking;
        let cb = Arc::clone(&self.callbacks);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let found = cb.find_update().map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::UpdateChecked { by_user, found });
        });
    }

    fn install_update(&mut self) {
        let Some(release) = self.update.release().filter(|_| !self.update.is_busy()) else {
            return;
        };
        let release = release.clone();
        self.update = Update::Loading(release.clone(), 0);
        let cb = Arc::clone(&self.callbacks);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let events = std::sync::Mutex::new(proxy.clone());
            let on_progress = |percent| {
                if let Ok(events) = events.lock() {
                    let _ = events.send_event(HubEvent::UpdateProgress(percent));
                }
            };
            let loaded = cb.load_update(&release, &on_progress);
            let _ = proxy.send_event(HubEvent::UpdateLoaded(loaded.map_err(|e| e.to_string())));
        });
    }

    fn trigger_doctor(&mut self) {
        if self.doctor_running {
            return;
        }
        self.doctor_running = true;
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let summary = cb.run_doctor(&cfg);
            let _ = proxy.send_event(HubEvent::DoctorFinished(summary));
        });
    }

    fn trigger_doctor_fix(&mut self, action: FixAction) {
        if self.busy_label.is_some() {
            return;
        }
        let lang = self.config.language.resolve();
        self.busy_label = Some(fmt_fixing_action(lang, &action.description));
        let cb = Arc::clone(&self.callbacks);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let (ok, message) = match cb.apply_doctor_fix(&action) {
                Ok(msg) => (true, msg),
                Err(e) => (
                    false,
                    fmt_action_failed(lang, "Sửa lỗi thất bại", "Fix failed", &e.to_string()),
                ),
            };
            let _ = proxy.send_event(HubEvent::ActionFinished {
                ok,
                message,
                rescan: false,
            });
        });
    }

    fn primary_udid(&self) -> Option<String> {
        self.devices.first().map(|d| d.udid.clone())
    }

    fn effective_export_dir(&self) -> PathBuf {
        self.config.export_dir()
    }

    fn cancel_thumb_worker(&mut self) {
        if let Some(cancel) = self.thumb_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.files_state.clear_thumb_session_state();
    }

    fn maybe_spawn_thumb_batch(&mut self) {
        // If the user scrolled completely past the currently downloading batch, cancel the stale
        // off-screen batch immediately so newly visible tiles never wait behind off-screen ones!
        if self.files_state.thumb_viewport_stale && self.files_state.thumb_worker_busy {
            self.files_state.thumb_viewport_stale = false;
            if let Some(cancel) = self.thumb_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            self.files_state.thumb_in_flight.clear();
            self.files_state.thumb_worker_busy = false;
        }

        if self.tab != HubTab::Files
            || self.files_state.sub_tab != FileBridgeSubTab::Media
            || self.config.file_bridge_media_view != mirra_core::MediaViewMode::Grid
            || self.files_state.loading
            || self.files_state.transfer_progress.is_some()
            || self.files_state.thumb_worker_busy
            || self.files_state.thumb_wanted.is_empty()
        {
            return;
        }

        // 100ms scroll-settle debounce: avoids firing iPhone network requests for rows the user
        // flicked past in 30ms when scrubbing through 10,000+ photos.
        if let Some(last_scroll) = self.files_state.thumb_last_scroll_at {
            if last_scroll.elapsed() < Duration::from_millis(100) {
                return;
            }
        }

        let batch: Vec<String> = self
            .files_state
            .thumb_wanted
            .drain(..)
            .filter(|p| {
                !self.files_state.thumb_textures.contains_key(p)
                    && !self.files_state.thumb_in_flight.contains(p)
            })
            .take(16)
            .collect();
        if batch.is_empty() {
            return;
        }
        for p in &batch {
            self.files_state.thumb_in_flight.insert(p.clone());
        }
        self.files_state.thumb_worker_busy = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.thumb_cancel = Some(Arc::clone(&cancel));

        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let cache_dev_key = udid.clone().unwrap_or_else(|| "default".to_string());
        let proxy = self.proxy.clone();

        std::thread::spawn(move || {
            // 1. Instant 0ms hits from the bounded 50 MB local disk cache (zero iPhone RPCs!)
            let mut misses = Vec::new();
            for path in batch {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(cached_bytes) = read_cached_thumb(&cache_dev_key, &path) {
                    let rgba = decode_square_thumb_rgba(&cached_bytes, 200);
                    let _ = proxy.send_event(HubEvent::MediaThumbReady {
                        remote_path: path,
                        rgba,
                    });
                } else {
                    misses.push(path);
                }
            }

            // 2. Fetch remaining visible misses in a single warm AFC batch; offload disk cache
            // writes, pruning, and CPU JPEG decode/resize to a dedicated parallel decode worker
            // so the AFC download loop runs at full network speed without blocking per tile!
            if !misses.is_empty() && !cancel.load(Ordering::Relaxed) {
                let (dec_tx, dec_rx) =
                    std::sync::mpsc::sync_channel::<(String, Option<Vec<u8>>)>(16);
                let emit_proxy = proxy.clone();
                let emit_key = cache_dev_key.clone();
                let dec_cancel = Arc::clone(&cancel);
                let dec_worker = std::thread::Builder::new()
                    .name("mirra-thumb-decode".into())
                    .spawn(move || {
                        while let Ok((remote_path, bytes_opt)) = dec_rx.recv() {
                            if dec_cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            let rgba = bytes_opt.and_then(|bytes| {
                                write_cached_thumb(&emit_key, &remote_path, &bytes);
                                decode_square_thumb_rgba(&bytes, 200)
                            });
                            let _ = emit_proxy
                                .send_event(HubEvent::MediaThumbReady { remote_path, rgba });
                        }
                    })
                    .ok();

                let on_thumb: Arc<dyn Fn(String, Option<Vec<u8>>) + Send + Sync> =
                    Arc::new(move |remote_path, bytes_opt| {
                        let _ = dec_tx.send((remote_path, bytes_opt));
                    });
                let _ = cb.fetch_media_thumbnails_batch(
                    &cfg,
                    udid.as_deref(),
                    misses,
                    Arc::clone(&cancel),
                    on_thumb,
                );
                // `on_thumb` dropped here -> closes `dec_tx` so decode worker drains and exits cleanly
                if let Some(h) = dec_worker {
                    let _ = h.join();
                }
            }

            if !cancel.load(Ordering::Relaxed) {
                let _ = proxy.send_event(HubEvent::MediaThumbBatchFinished);
            }
        });
    }

    fn trigger_file_overview(&mut self) {
        if self.files_state.loading {
            return;
        }
        self.cancel_thumb_worker();
        self.files_state.loading = true;
        self.files_state.error = None;
        self.files_state.app_dir_cache.clear();
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            cb.invalidate_file_bridge_cache();
            let res = cb
                .load_file_bridge_overview(&cfg, udid.as_deref())
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::FileOverviewLoaded(res));
        });
    }

    fn trigger_list_app_dir(&mut self, bundle_id: String, dir: String) {
        self.files_state.selected_app_bundle = Some(bundle_id.clone());
        self.files_state.current_app_dir = dir.clone();
        self.files_state.confirm_delete_path = None;
        if let Some(cached) = self
            .files_state
            .app_dir_cache
            .get(&(bundle_id.clone(), dir.clone()))
            .cloned()
        {
            self.files_state.app_entries = cached;
            self.files_state.app_loading = false;
            self.files_state.error = None;
            return;
        }
        self.files_state.app_loading = true;
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = cb
                .list_app_documents(&cfg, udid.as_deref(), &bundle_id, &dir)
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::AppDirLoaded {
                bundle_id,
                dir,
                result,
            });
        });
    }

    fn trigger_export_media(&mut self, items: Vec<MediaItem>, skip_existing: bool) {
        if self.files_state.transfer_progress.is_some() || items.is_empty() {
            return;
        }
        self.cancel_thumb_worker();
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer_cancel = Some(Arc::clone(&cancel));
        self.files_state.last_summary = None;
        self.files_state.error = None;
        let total = items.len();
        let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();
        self.files_state.transfer_progress = Some(mirra_core::TransferProgress {
            direction: TransferDirection::Download,
            current_file: items.first().map(|i| i.name.clone()).unwrap_or_default(),
            files_done: 0,
            files_total: total,
            files_skipped: 0,
            bytes_done: 0,
            bytes_total: total_bytes,
            speed_mbps: 0.0,
        });

        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let dest = self.effective_export_dir();
        let proxy = self.proxy.clone();
        let progress_proxy = self.proxy.clone();
        let on_progress: Arc<dyn Fn(mirra_core::TransferProgress) + Send + Sync> =
            Arc::new(move |p| {
                let _ = progress_proxy.send_event(HubEvent::TransferProgressUpdate(p));
            });

        std::thread::spawn(move || {
            let res = cb
                .export_dcim_media(
                    &cfg,
                    udid.as_deref(),
                    items,
                    dest,
                    skip_existing,
                    cancel,
                    on_progress,
                )
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::TransferFinished(res));
        });
    }

    fn trigger_download_app_file(&mut self, remote_path: String, size_bytes: u64) {
        if self.files_state.transfer_progress.is_some() {
            return;
        }
        self.cancel_thumb_worker();
        let Some(bundle_id) = self.files_state.selected_app_bundle.clone() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer_cancel = Some(Arc::clone(&cancel));
        self.files_state.last_summary = None;
        self.files_state.error = None;
        let file_name = remote_path
            .rsplit('/')
            .next()
            .unwrap_or(&remote_path)
            .to_string();
        self.files_state.transfer_progress = Some(mirra_core::TransferProgress {
            direction: TransferDirection::Download,
            current_file: file_name,
            files_done: 0,
            files_total: 1,
            files_skipped: 0,
            bytes_done: 0,
            bytes_total: size_bytes,
            speed_mbps: 0.0,
        });

        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let dest = self.effective_export_dir();
        let proxy = self.proxy.clone();
        let progress_proxy = self.proxy.clone();
        let on_progress: Arc<dyn Fn(mirra_core::TransferProgress) + Send + Sync> =
            Arc::new(move |p| {
                let _ = progress_proxy.send_event(HubEvent::TransferProgressUpdate(p));
            });

        std::thread::spawn(move || {
            let res = cb
                .download_app_file(
                    &cfg,
                    udid.as_deref(),
                    bundle_id,
                    remote_path,
                    size_bytes,
                    dest,
                    cancel,
                    on_progress,
                )
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::TransferFinished(res));
        });
    }

    fn trigger_upload_files(&mut self, local_paths: Vec<PathBuf>, use_active_app_dir: bool) {
        if self.files_state.transfer_progress.is_some() || local_paths.is_empty() {
            return;
        }
        self.cancel_thumb_worker();
        let cancel = Arc::new(AtomicBool::new(false));
        self.transfer_cancel = Some(Arc::clone(&cancel));
        self.files_state.last_summary = None;
        self.files_state.error = None;
        let total = local_paths.len();
        self.files_state.transfer_progress = Some(mirra_core::TransferProgress {
            direction: TransferDirection::Upload,
            current_file: local_paths
                .first()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string(),
            files_done: 0,
            files_total: total,
            files_skipped: 0,
            bytes_done: 0,
            bytes_total: 0,
            speed_mbps: 0.0,
        });
        let lang = self.config.language.resolve();
        self.show_toast(false, fmt_sending_files(lang, total));

        // Determine target app & folder (defaults cleanly to `/Documents/Mirra` so files stay tidy)
        let saved_default_dir = self
            .config
            .file_bridge_default_dir
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/Documents/Mirra".to_string());
        let explicit_target = if use_active_app_dir {
            self.files_state.selected_app_bundle.clone().map(|b| {
                let name = self
                    .files_state
                    .selected_app_name()
                    .unwrap_or_else(|| b.clone());
                (b, name, self.files_state.current_app_dir.clone())
            })
        } else {
            self.files_state.overview.as_ref().and_then(|ov| {
                let chosen = self
                    .config
                    .file_bridge_default_app
                    .as_deref()
                    .and_then(|saved| ov.apps.iter().find(|a| a.bundle_id == saved))
                    .or_else(|| ov.apps.first());
                chosen.map(|a| {
                    (
                        a.bundle_id.clone(),
                        a.display_name.clone(),
                        saved_default_dir.clone(),
                    )
                })
            })
        };

        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let proxy = self.proxy.clone();
        let progress_proxy = self.proxy.clone();
        let on_progress: Arc<dyn Fn(mirra_core::TransferProgress) + Send + Sync> =
            Arc::new(move |p| {
                let _ = progress_proxy.send_event(HubEvent::TransferProgressUpdate(p));
            });

        std::thread::spawn(move || {
            let resolved = if let Some(t) = explicit_target {
                Ok(t)
            } else {
                // Auto-discover default shareable app when user drops files onto the floating
                // iPhone window before ever visiting the Files tab!
                match cb.load_file_bridge_overview(&cfg, udid.as_deref()) {
                    Ok(ov) => {
                        let app = cfg
                            .file_bridge_default_app
                            .as_deref()
                            .and_then(|saved| ov.apps.iter().find(|a| a.bundle_id == saved))
                            .or_else(|| ov.apps.first())
                            .cloned();
                        match app {
                            Some(a) => Ok((a.bundle_id, a.display_name, saved_default_dir)),
                            None => Err(strings(lang).toast_no_shareable_app_drop.to_string()),
                        }
                    }
                    Err(e) => Err(e.to_string()),
                }
            };

            let res = match resolved {
                Ok((bundle_id, app_name, remote_dir)) => cb
                    .upload_files_to_app(
                        &cfg,
                        udid.as_deref(),
                        bundle_id,
                        app_name,
                        remote_dir,
                        local_paths,
                        cancel,
                        on_progress,
                    )
                    .map_err(|e| e.to_string()),
                Err(msg) => Err(msg),
            };
            let _ = proxy.send_event(HubEvent::TransferFinished(res));
        });
    }

    fn flush_pending_drops(&mut self) {
        if self.pending_drops.is_empty() {
            return;
        }
        let ready = self
            .last_drop_at
            .map(|t| t.elapsed() >= Duration::from_millis(120))
            .unwrap_or(true);
        if !ready {
            return;
        }
        let paths = std::mem::take(&mut self.pending_drops);
        self.last_drop_at = None;
        self.files_state.drag_hovering = false;
        // If actively viewing `Thư mục Mirra`, drop directly into the currently open folder;
        // otherwise (on `Ảnh & Video`, other tabs, or the floating iPhone window), route directly
        // into the saved default folder (`Mirra`).
        let from_phone = self.last_drop_from_phone_window;
        let is_cable_session = self
            .phone
            .as_ref()
            .is_some_and(|phone| phone.options.airplay.is_none());
        if !is_cable_session && (from_phone || self.tab != HubTab::Files) {
            self.share_files(&paths, from_phone);
            return;
        }
        let use_active_dir = !from_phone
            && self.tab == HubTab::Files
            && self.files_state.sub_tab == FileBridgeSubTab::Apps;
        self.trigger_upload_files(paths, use_active_dir);
    }

    fn trigger_preview_media(&mut self, item: MediaItem) {
        self.cancel_thumb_worker();
        let remote_path = item.remote_path.clone();
        self.files_state.preview = Some(MediaPreviewState {
            item,
            loading: true,
            opening_external: false,
            texture: None,
            pending_rgba: None,
            error: None,
        });
        let lang = self.config.language.resolve();
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = match cb.fetch_media_preview_bytes(&cfg, udid.as_deref(), &remote_path) {
                Ok(bytes) => decode_preview_rgba(&bytes, 440)
                    .ok_or_else(|| strings(lang).toast_preview_decode_failed.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = proxy.send_event(HubEvent::MediaPreviewLoaded {
                remote_path,
                result,
            });
        });
    }

    fn trigger_open_media_external(&mut self, item: MediaItem) {
        self.cancel_thumb_worker();
        if let Some(ref mut prev) = self.files_state.preview {
            prev.opening_external = true;
        }
        let cb = Arc::clone(&self.callbacks);
        let cfg = self.config.clone();
        let udid = self.primary_udid();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let res = cb
                .download_media_to_temp(&cfg, udid.as_deref(), &item)
                .map_err(|e| e.to_string());
            let _ = proxy.send_event(HubEvent::MediaTempReady(res));
        });
    }

    fn apply_intents(&mut self, event_loop: &ActiveEventLoop, intents: Vec<UiIntent>) {
        for intent in intents {
            match intent {
                UiIntent::DragWindow => {
                    if let Some(hub) = &self.hub {
                        let _ = hub.window.drag_window();
                    }
                }
                UiIntent::MinimizeWindow => {
                    if let Some(hub) = &self.hub {
                        hub.window.set_minimized(true);
                    }
                }
                UiIntent::CloseApp => {
                    self.close_hub(event_loop);
                    return;
                }
                UiIntent::RescanDevices => self.trigger_scan(),
                UiIntent::StartMirror(req) => self.trigger_mirror(req),
                UiIntent::StopMirror => {
                    if let Some(phone) = self.phone.take() {
                        phone.shutdown();
                        self.retry_wifi_notify = None;
                        self.audio_ctrl = None;
                        let lang = self.config.language.resolve();
                        self.show_toast(false, strings(lang).toast_disconnected);
                        self.sync_window_size();
                    }
                }
                UiIntent::RetryWifiNow => {
                    if let Some(notify) = &self.retry_wifi_notify {
                        notify.notify_one();
                        let lang = self.config.language.resolve();
                        self.show_toast(false, strings(lang).toast_retrying_wifi);
                    }
                }
                UiIntent::DismissConnectError => {
                    self.connect_error = None;
                }
                UiIntent::OpenDoctorTab => {
                    self.connect_error = None;
                    self.tab = HubTab::Doctor;
                    self.sync_window_size();
                    if !self.doctor_running {
                        self.trigger_doctor();
                    }
                }
                UiIntent::OpenTab(tab) => self.open_tab(tab),
                UiIntent::OpenShare => {
                    self.open_share();
                }
                UiIntent::CloseShare => self.share.close(),
                UiIntent::WithdrawFile(id) => self.share.withdraw(id),
                UiIntent::OpenShareOnPhone => self.open_share_on_phone(),
                UiIntent::PickFilesToShare => {
                    let proxy = self.proxy.clone();
                    let lang = self.config.language.resolve();
                    let title = lang.pick("Chọn file gửi sang iPhone", "Files for the iPhone");
                    std::thread::spawn(move || {
                        let files = pick_files_dialog(title);
                        if !files.is_empty() {
                            let _ = proxy.send_event(HubEvent::ShareFiles(files));
                        }
                    });
                }
                UiIntent::OpenBluetoothSettings => {
                    open_file_with_default_app(Path::new("ms-settings:bluetooth"));
                }
                UiIntent::MountDdi => self.trigger_mount_ddi(),
                UiIntent::WifiPair => self.trigger_wifi_pair(),
                UiIntent::RevealDeveloperMode => self.trigger_reveal_dev_mode(),
                UiIntent::RunDoctor => self.trigger_doctor(),
                UiIntent::ApplyDoctorFix(action) => self.trigger_doctor_fix(action),
                UiIntent::PhoneButton(btn) => {
                    if let Some(phone) = &self.phone {
                        phone.press_hardware_button(btn);
                    }
                }
                UiIntent::PhoneScreenshot => {
                    if let Some(phone) = &self.phone {
                        let lang = self.config.language.resolve();
                        if let Some(file) = phone.save_screenshot() {
                            self.show_toast(false, fmt_saved_screenshot(lang, &file));
                        } else {
                            self.show_toast(true, strings(lang).toast_no_frame_yet);
                        }
                    }
                }
                UiIntent::PhoneToggleTop => {
                    if let Some(phone) = &mut self.phone {
                        let on = phone.toggle_always_on_top();
                        let s = strings(self.config.language.resolve());
                        self.show_toast(false, if on { s.toast_pin_on } else { s.toast_pin_off });
                    }
                    self.remember_pin();
                }
                UiIntent::PhoneRotate => {
                    if let Some(phone) = &mut self.phone {
                        let orient = phone.rotate_next();
                        let lang = self.config.language.resolve();
                        self.show_toast(false, fmt_rotated(lang, orient.label(lang)));
                    }
                }
                UiIntent::PhoneScale(delta) => {
                    if let Some(phone) = &mut self.phone {
                        phone.apply_phone_scale(delta);
                    }
                }
                UiIntent::ToggleMiniMode => {
                    self.mini_mode = !self.mini_mode;
                    self.sync_window_size();
                }
                UiIntent::ListAudioDevices => {
                    self.audio_devices = self.callbacks.list_audio_devices();
                }
                UiIntent::RefreshAudioDevices => {
                    self.audio_devices = self.callbacks.list_audio_devices();
                    let lang = self.config.language.resolve();
                    self.show_toast(
                        false,
                        fmt_audio_devices_found(lang, self.audio_devices.len()),
                    );
                }
                UiIntent::SaveConfig => {
                    if let Some(phone) = &mut self.phone {
                        phone.options.right_click_action = self.config.right_click_action;
                        phone.keep_on_top(self.config.default_always_on_top);
                    }
                    if let Some(ref ctrl) = self.audio_ctrl {
                        ctrl.apply_config(&self.config);
                    }
                    let lang = self.config.language.resolve();
                    match self.config.save() {
                        Ok(()) => self.show_toast(false, strings(lang).toast_settings_saved),
                        Err(e) => {
                            let loc = mirra_core::localize_error_str(&format!("I/O error: {e}"));
                            self.show_toast(true, loc.toast_text_for(lang));
                        }
                    }
                }
                UiIntent::TryNotificationPlace => {
                    self.save_quietly();
                    self.callbacks.show_sample_notification(&self.config, None);
                }
                UiIntent::TryNotificationOf(app) => {
                    self.callbacks
                        .show_sample_notification(&self.config, Some(&app));
                }
                UiIntent::LearnSpot => {
                    let is_open = matches!(self.lesson, SpotLesson::Click | SpotLesson::Check(_));
                    if let Some(phone) = &mut self.phone {
                        phone.last_click = None;
                        phone.open_control_center(is_open);
                        phone.bring_forward();
                        self.lesson = SpotLesson::Click;
                    }
                }
                UiIntent::ConfirmSpot => {
                    if let (SpotLesson::Check(spot), Some(phone)) = (self.lesson, &self.phone) {
                        phone.close_control_center();
                        self.lesson = SpotLesson::Ready;
                        self.config.screen_mirroring_spots = Some([spot, FIRST_RECEIVER]);
                        self.save_quietly();
                        let done = self
                            .config
                            .language
                            .resolve()
                            .pick("Đã nhớ vị trí nút", "Button position saved");
                        self.show_toast(false, done);
                    }
                }
                UiIntent::StopLearning => {
                    if let (SpotLesson::Click | SpotLesson::Check(_), Some(phone)) =
                        (self.lesson, &self.phone)
                    {
                        // The list may not be open, so a touch could reach the app below.
                        phone.press_hardware_button(mirra_core::HardwareButton::Home);
                        self.lesson = SpotLesson::Ready;
                    }
                }
                UiIntent::ResetConfig => {
                    self.config = MirraConfig::default();
                    NotificationApps::shared().reset();
                    if let Some(ref ctrl) = self.audio_ctrl {
                        ctrl.apply_config(&self.config);
                    }
                    let _ = self.config.save();
                    let lang = self.config.language.resolve();
                    self.show_toast(false, strings(lang).toast_defaults_restored);
                }
                UiIntent::CheckForUpdate => self.check_for_update(true),
                UiIntent::InstallUpdate => self.install_update(),
                UiIntent::OpenReleasePage => {
                    if let Some(release) = self.update.release() {
                        open_file_with_default_app(Path::new(&release.page));
                    }
                }
                UiIntent::RefreshFileBridge => self.trigger_file_overview(),
                UiIntent::SetFileBridgeTransport(mode) => {
                    self.cancel_thumb_worker();
                    self.config.file_bridge_transport = mode;
                    let _ = self.config.save();
                    self.files_state.app_dir_cache.clear();
                    self.files_state.preview = None;
                    let lang = self.config.language.resolve();
                    self.show_toast(false, fmt_file_transport_mode(lang, mode.label(lang)));
                    self.trigger_file_overview();
                }
                UiIntent::SetMediaViewMode(view_mode) => {
                    if view_mode != mirra_core::MediaViewMode::Grid {
                        self.cancel_thumb_worker();
                    }
                    self.config.file_bridge_media_view = view_mode;
                    let _ = self.config.save();
                }
                UiIntent::PickExportFolder => {
                    let proxy = self.proxy.clone();
                    let title = strings(self.config.language.resolve()).dialog_pick_export_folder;
                    std::thread::spawn(move || {
                        if let Some(dir) = pick_folder_dialog(title) {
                            let _ = proxy.send_event(HubEvent::ExportFolderPicked(dir));
                        }
                    });
                }
                UiIntent::OpenExportFolder(dir) => open_folder_in_explorer(&dir),
                UiIntent::ExportSelectedMedia {
                    items,
                    skip_existing,
                } => self.trigger_export_media(items, skip_existing),
                UiIntent::SelectShareableApp(bundle_id) => {
                    let target_dir = if self.config.file_bridge_default_app.as_deref()
                        == Some(bundle_id.as_str())
                    {
                        self.config
                            .file_bridge_default_dir
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "/Documents/Mirra".to_string())
                    } else {
                        "/Documents/Mirra".to_string()
                    };
                    self.config.file_bridge_default_app = Some(bundle_id.clone());
                    self.config.file_bridge_default_dir = Some(target_dir.clone());
                    let _ = self.config.save();
                    self.files_state.show_host_app_picker = false;
                    self.trigger_list_app_dir(bundle_id, target_dir);
                }
                UiIntent::SetDefaultDropTarget { bundle_id, dir } => {
                    self.config.file_bridge_default_app = Some(bundle_id);
                    self.config.file_bridge_default_dir = Some(dir.clone());
                    let _ = self.config.save();
                    let short_dir = dir
                        .strip_prefix("/Documents")
                        .unwrap_or("")
                        .trim_start_matches('/');
                    let lang = self.config.language.resolve();
                    let msg = if short_dir.is_empty() {
                        strings(lang).toast_default_root_set.to_string()
                    } else {
                        fmt_default_dir_set(lang, short_dir)
                    };
                    self.show_toast(false, msg);
                }
                UiIntent::PreviewMedia(item) => self.trigger_preview_media(item),
                UiIntent::ClosePreview => {
                    self.files_state.preview = None;
                }
                UiIntent::OpenMediaExternal(item) => self.trigger_open_media_external(item),
                UiIntent::NavigateAppDir(dir) => {
                    if let Some(bundle) = self.files_state.selected_app_bundle.clone() {
                        self.trigger_list_app_dir(bundle, dir);
                    }
                }
                UiIntent::PickAndUploadFiles => {
                    let proxy = self.proxy.clone();
                    let title = strings(self.config.language.resolve()).dialog_pick_upload_files;
                    std::thread::spawn(move || {
                        let files = pick_files_dialog(title);
                        if !files.is_empty() {
                            let _ = proxy.send_event(HubEvent::UploadFilesPicked(files));
                        }
                    });
                }
                UiIntent::DownloadAppFile {
                    remote_path,
                    size_bytes,
                } => self.trigger_download_app_file(remote_path, size_bytes),
                UiIntent::CreateAppFolder(folder_name) => {
                    if let Some(bundle_id) = self.files_state.selected_app_bundle.clone() {
                        let parent_dir = self.files_state.current_app_dir.clone();
                        let cb = Arc::clone(&self.callbacks);
                        let cfg = self.config.clone();
                        let lang = cfg.language.resolve();
                        let udid = self.primary_udid();
                        let proxy = self.proxy.clone();
                        std::thread::spawn(move || {
                            let (ok, message) = match cb.create_app_folder(
                                &cfg,
                                udid.as_deref(),
                                &bundle_id,
                                &parent_dir,
                                &folder_name,
                            ) {
                                Ok(_) => (true, fmt_folder_created(lang, &folder_name)),
                                Err(e) => (false, e.to_string()),
                            };
                            let _ = proxy.send_event(HubEvent::AppMutationFinished { ok, message });
                        });
                    }
                }
                UiIntent::DeleteAppEntry {
                    remote_path,
                    is_dir,
                } => {
                    if let Some(bundle_id) = self.files_state.selected_app_bundle.clone() {
                        let cb = Arc::clone(&self.callbacks);
                        let cfg = self.config.clone();
                        let lang = cfg.language.resolve();
                        let udid = self.primary_udid();
                        let proxy = self.proxy.clone();
                        std::thread::spawn(move || {
                            let (ok, message) = match cb.delete_app_entry(
                                &cfg,
                                udid.as_deref(),
                                &bundle_id,
                                &remote_path,
                                is_dir,
                            ) {
                                Ok(()) => (true, strings(lang).toast_deleted_item.to_string()),
                                Err(e) => (false, e.to_string()),
                            };
                            let _ = proxy.send_event(HubEvent::AppMutationFinished { ok, message });
                        });
                    }
                }
                UiIntent::CancelTransfer => {
                    if let Some(ref cancel) = self.transfer_cancel {
                        cancel.store(true, Ordering::Relaxed);
                        let lang = self.config.language.resolve();
                        self.show_toast(false, strings(lang).toast_cancelling_transfer);
                    }
                }
                UiIntent::DismissTransferSummary => {
                    self.files_state.last_summary = None;
                }
            }
        }
        if let Some(hub) = &self.hub {
            hub.window.request_redraw();
        }
    }
}

impl ApplicationHandler<HubEvent> for ControlHubApp {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: HubEvent) {
        match event {
            HubEvent::PhoneFrameReady => {
                if let Some(phone) = &self.phone {
                    phone.request_redraw();
                }
            }
            HubEvent::Tray(action) => self.use_tray(event_loop, action),
            HubEvent::ShareFiles(files) => {
                self.share_files(&files, false);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::UpdateChecked { by_user, found } => {
                self.update = match found {
                    Ok(Some(release)) => Update::Available(release),
                    Ok(None) => Update::Latest,
                    Err(e) => {
                        info!("No answer about a newer version: {e}");
                        self.next_update_check = Instant::now() + UPDATE_RETRY;
                        if by_user {
                            Update::Unreachable
                        } else {
                            Update::Unknown
                        }
                    }
                };
                if let Some(tray) = &self.tray {
                    tray.set_state(self.tray_state());
                    let is_hidden = self
                        .hub
                        .as_ref()
                        .is_some_and(|hub| hub.window.is_visible() == Some(false));
                    if is_hidden && self.update.release().is_some() {
                        tray.show_update();
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::UpdateProgress(percent) => {
                if let Update::Loading(_, shown) = &mut self.update {
                    *shown = percent;
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::UpdateLoaded(Ok(setup)) => {
                self.callbacks.install_after_quit(setup);
                self.quit(event_loop);
            }
            HubEvent::UpdateLoaded(Err(e)) => {
                warn!("The update did not work: {e}");
                if let Some(release) = self.update.release().cloned() {
                    self.update = Update::Failed(release);
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::HubRepaint => {
                if let Some(tray) = &self.tray {
                    tray.set_state(self.tray_state());
                }
                if self.config.check_for_updates
                    && self.update.release().is_none()
                    && Instant::now() >= self.next_update_check
                {
                    self.check_for_update(false);
                }
                // Auto-rescan device list once a settled transport switch completes (e.g. USB <-> Wi-Fi).
                // Skip scanning during transient Reconnecting/Switching states so Control Hub does not
                // open a competing mDNS ServiceDaemon on UDP 5353 while hotswap is discovering Wi-Fi.
                let phone_snap = self.phone.as_ref().map(|p| p.telemetry.snapshot());
                let cur_backend = phone_snap.as_ref().map(|s| s.active_video_backend.clone());
                if cur_backend != self.last_live_backend {
                    let is_transient = cur_backend
                        .as_deref()
                        .map(is_transient_backend)
                        .unwrap_or(false);
                    self.last_live_backend = cur_backend;
                    if !is_transient && self.tab == HubTab::Devices {
                        self.trigger_scan();
                    }
                }

                // Surface hotswap / decoder recovery errors in the Dynamic Island toast so signal loss is never silent
                let lang = self.config.language.resolve();
                match phone_snap {
                    Some(snap) => match snap.state {
                        SessionState::Error | SessionState::Recovering => {
                            if let Some(err) = snap.last_error {
                                if self.last_surfaced_error.as_deref() != Some(err.as_str()) {
                                    self.last_surfaced_error = Some(err.clone());
                                    let loc = mirra_core::localize_error_str(&err);
                                    self.show_toast(true, loc.toast_text_for(lang));
                                }
                            }
                        }
                        SessionState::Streaming => {
                            if self.last_surfaced_error.take().is_some() {
                                self.show_toast(false, strings(lang).toast_auto_reconnected);
                            }
                        }
                        _ => {}
                    },
                    None => {
                        self.last_surfaced_error = None;
                    }
                }

                self.step_aside_when_complete();

                // Flush any batched drag-and-drop file paths after 120ms settle window
                self.flush_pending_drops();

                // Auto-expire Dynamic Island toast cleanly
                let mut expired = false;
                if let Some(t) = &self.toast {
                    if Instant::now() >= t.expires_at {
                        expired = true;
                    }
                }
                if expired {
                    self.toast = None;
                }
                self.hub_tick_counter = self.hub_tick_counter.wrapping_add(1);
                if let Some(hub) = &self.hub {
                    // Skip Hub redraws completely while minimized so hidden UI never steals GPU/CPU
                    // cycles from the floating PhoneWindow; when steady streaming with no spinner or
                    // toast transition, refresh Dynamic Island at ~900ms cadence instead of 450ms.
                    let minimized = !hub.is_showing();
                    let high_priority_ui = expired
                        || self.scanning
                        || self.tab == HubTab::Share && self.share.is_open()
                        // An app can appear while the user looks at the list.
                        || self.tab == HubTab::NotificationApps
                        || self.busy_label.is_some()
                        || self.doctor_running
                        || self.files_state.loading
                        || self.files_state.app_loading
                        || self.files_state.transfer_progress.is_some()
                        || self
                            .files_state
                            .preview
                            .as_ref()
                            .is_some_and(|p| p.loading || p.opening_external)
                        || !self.pending_drops.is_empty();
                    let periodic_phone_refresh =
                        self.phone.is_some() && self.hub_tick_counter.is_multiple_of(2);
                    if !minimized && (high_priority_ui || periodic_phone_refresh) {
                        hub.window.request_redraw();
                    }
                }
            }
            HubEvent::HubAnimTick => {
                if let Some(hub) = &self.hub {
                    if hub.is_showing() {
                        hub.window.request_redraw();
                    }
                }
            }
            HubEvent::DevicesLoaded(list) => {
                self.scanning = false;
                self.merged_devices = merge_devices_by_udid(&list);
                self.devices = list;
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::MirrorStarted(res) => {
                self.busy_label = None;
                match res {
                    Ok(launch) => {
                        let proxy = self.proxy.clone();
                        let frame_notifier = crate::scheduler::FrameReadyNotifier::new();
                        spawn_frame_wakeup(
                            &self.rt_handle,
                            launch.frame_rx.clone(),
                            launch.shutdown_tx.subscribe(),
                            frame_notifier.clone(),
                            move || wake_proxy(&proxy, HubEvent::PhoneFrameReady),
                        );
                        if let Some(airplay) = &launch.options.airplay {
                            let proxy = self.proxy.clone();
                            spawn_status_wakeup(
                                &self.rt_handle,
                                airplay.status.clone(),
                                launch.shutdown_tx.subscribe(),
                                move || wake_proxy(&proxy, HubEvent::PhoneFrameReady),
                            );
                        }
                        let retry_notify = launch.retry_wifi_notify.clone();
                        let audio_ctrl = launch.audio_ctrl.clone();
                        match PhoneWindow::create(
                            event_loop,
                            launch.options,
                            launch.frame_rx,
                            launch.shutdown_tx,
                            launch.input,
                            launch.telemetry,
                            self.rt_handle.clone(),
                            frame_notifier,
                        ) {
                            Ok(phone) => {
                                info!("Floating iPhone Pro launched from Control Hub");
                                let is_airplay = phone.options.airplay.is_some();
                                self.was_complete = false;
                                if let Some(hub) = &self.hub {
                                    phone.place_beside(&hub.window);
                                }
                                self.phone = Some(phone);
                                self.connect_error = None;
                                self.retry_wifi_notify = retry_notify;
                                self.audio_ctrl = audio_ctrl;
                                let lang = self.config.language.resolve();
                                let s = strings(lang);
                                self.show_toast(
                                    false,
                                    if is_airplay {
                                        s.toast_waiting_airplay
                                    } else {
                                        s.toast_connected_iphone
                                    },
                                );
                                self.sync_window_size();
                            }
                            Err(e) => {
                                let lang = self.config.language.resolve();
                                let loc = mirra_core::localize_error(&e);
                                self.show_toast(true, loc.toast_text_for(lang));
                                self.connect_error = Some(loc);
                            }
                        }
                    }
                    Err(err) => {
                        let lang = self.config.language.resolve();
                        let loc = mirra_core::localize_error_str(&err);
                        self.show_toast(true, loc.toast_text_for(lang));
                        self.connect_error = Some(loc);
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::ActionFinished {
                ok,
                message,
                rescan,
            } => {
                self.busy_label = None;
                if ok {
                    self.connect_error = None;
                    self.show_toast(false, message);
                } else {
                    let lang = self.config.language.resolve();
                    let loc = mirra_core::localize_error_str(&message);
                    self.show_toast(true, loc.toast_text_for(lang));
                    self.connect_error = Some(loc);
                }
                if rescan {
                    self.trigger_scan();
                }
                if self.tab == HubTab::Doctor {
                    self.trigger_doctor();
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::DoctorFinished(summary) => {
                self.doctor_running = false;
                self.doctor = Some(summary);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::FileOverviewLoaded(res) => {
                self.files_state.loading = false;
                match res {
                    Ok(ov) => {
                        self.files_state.error = None;
                        let need_load_app = self.files_state.sub_tab == FileBridgeSubTab::Apps
                            || self.files_state.selected_app_bundle.is_some();
                        let initial_bundle = self
                            .files_state
                            .selected_app_bundle
                            .clone()
                            .filter(|b| ov.apps.iter().any(|a| &a.bundle_id == b))
                            .or_else(|| {
                                self.config
                                    .file_bridge_default_app
                                    .clone()
                                    .filter(|b| ov.apps.iter().any(|a| &a.bundle_id == b))
                            })
                            .or_else(|| ov.apps.first().map(|a| a.bundle_id.clone()));
                        self.files_state.set_overview(ov);
                        let export_dir = self.effective_export_dir();
                        self.files_state.refresh_local_export_cache(&export_dir);
                        if need_load_app {
                            if let Some(bundle) = initial_bundle {
                                let dir = self.files_state.current_app_dir.clone();
                                self.trigger_list_app_dir(bundle, dir);
                            }
                        }
                    }
                    Err(err) => {
                        let lang = self.config.language.resolve();
                        self.files_state.error = Some(err.clone());
                        self.show_toast(true, strings(lang).toast_files_load_failed);
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::AppDirLoaded {
                bundle_id,
                dir,
                result,
            } => {
                self.files_state.app_loading = false;
                if self.files_state.selected_app_bundle.as_deref() == Some(bundle_id.as_str())
                    && self.files_state.current_app_dir == dir
                {
                    match result {
                        Ok(entries) => {
                            self.files_state
                                .app_dir_cache
                                .insert((bundle_id, dir), entries.clone());
                            self.files_state.app_entries = entries;
                            self.files_state.error = None;
                        }
                        Err(err) => {
                            self.files_state.app_entries.clear();
                            self.files_state.error = Some(err);
                        }
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::TransferProgressUpdate(prog) => {
                self.files_state.transfer_progress = Some(prog);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::TransferFinished(res) => {
                self.files_state.transfer_progress = None;
                self.transfer_cancel = None;
                match res {
                    Ok(summary) => {
                        let lang = self.config.language.resolve();
                        let toast_msg = if summary.cancelled {
                            strings(lang).toast_transfer_cancelled.to_string()
                        } else {
                            match summary.direction {
                                TransferDirection::Download => {
                                    fmt_downloaded_toast(lang, summary.files_transferred)
                                }
                                TransferDirection::Upload => fmt_upload_summary(
                                    lang,
                                    summary.files_transferred,
                                    &summary.destination_label,
                                ),
                            }
                        };
                        let was_upload = summary.direction == TransferDirection::Upload;
                        self.files_state.last_summary = Some(summary);
                        self.show_toast(false, toast_msg);
                        if was_upload {
                            self.files_state.app_dir_cache.clear();
                            if let Some(bundle) = self.files_state.selected_app_bundle.clone() {
                                let dir = self.files_state.current_app_dir.clone();
                                self.trigger_list_app_dir(bundle, dir);
                            }
                        } else {
                            let export_dir = self.effective_export_dir();
                            self.files_state.refresh_local_export_cache(&export_dir);
                        }
                    }
                    Err(err) => {
                        self.files_state.error = Some(err.clone());
                        self.show_toast(true, err);
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::AppMutationFinished { ok, message } => {
                self.show_toast(!ok, message);
                if ok {
                    if let Some(bundle) = self.files_state.selected_app_bundle.clone() {
                        let dir = self.files_state.current_app_dir.clone();
                        self.files_state
                            .app_dir_cache
                            .remove(&(bundle.clone(), dir.clone()));
                        self.trigger_list_app_dir(bundle, dir);
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::ExportFolderPicked(dir) => {
                self.files_state.refresh_local_export_cache(&dir);
                self.config.file_bridge_export_dir = Some(dir.display().to_string());
                let _ = self.config.save();
                let lang = self.config.language.resolve();
                self.show_toast(false, strings(lang).toast_export_folder_changed);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::UploadFilesPicked(files) => {
                self.trigger_upload_files(files, true);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::MediaPreviewLoaded {
                remote_path,
                result,
            } => {
                if let Some(ref mut prev) = self.files_state.preview {
                    if prev.item.remote_path == remote_path {
                        prev.loading = false;
                        match result {
                            Ok(rgba) => {
                                prev.pending_rgba = Some(rgba);
                                prev.error = None;
                            }
                            Err(err) => {
                                prev.error = Some(err);
                            }
                        }
                    }
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::MediaThumbReady { remote_path, rgba } => {
                self.files_state.thumb_in_flight.remove(&remote_path);
                self.files_state
                    .thumb_pending_rgba
                    .insert(remote_path, rgba);
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::MediaThumbBatchFinished => {
                self.files_state.thumb_worker_busy = false;
                self.files_state.thumb_in_flight.clear();
                self.thumb_cancel = None;
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
            HubEvent::MediaTempReady(res) => {
                if let Some(ref mut prev) = self.files_state.preview {
                    prev.opening_external = false;
                }
                match res {
                    Ok(path) => open_file_with_default_app(&path),
                    Err(err) => self.show_toast(true, err),
                }
                if let Some(hub) = &self.hub {
                    hub.window.request_redraw();
                }
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.hub.is_some() {
            return;
        }
        match HubGpuSurface::create(event_loop, look(&self.config)) {
            Ok(hub) => {
                self.hub = Some(hub);
                let proxy = self.proxy.clone();
                self.tray = Tray::new(self.tray_state(), move |action| {
                    let _ = proxy.send_event(HubEvent::Tray(action));
                })
                .inspect_err(|e| warn!("{e}"))
                .ok();
                if self.config.connect_on_start {
                    self.trigger_mirror(HubMirrorRequest::AirPlay);
                }
            }
            Err(e) => {
                warn!("Failed creating Mirra Control Hub window: {e}");
                event_loop.exit();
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
                // Support AirDrop-style drag-and-drop directly onto the floating iPhone window!
                match &event {
                    WindowEvent::HoveredFile(_) => {
                        self.files_state.drag_hovering = true;
                        if let Some(hub) = &self.hub {
                            hub.window.request_redraw();
                        }
                        return;
                    }
                    WindowEvent::HoveredFileCancelled => {
                        self.files_state.drag_hovering = false;
                        if let Some(hub) = &self.hub {
                            hub.window.request_redraw();
                        }
                        return;
                    }
                    WindowEvent::DroppedFile(path) => {
                        self.files_state.drag_hovering = false;
                        self.pending_drops.push(path.clone());
                        self.last_drop_at = Some(Instant::now());
                        self.last_drop_from_phone_window = true;
                        if let Some(hub) = &self.hub {
                            hub.window.request_redraw();
                        }
                        return;
                    }
                    _ => {}
                }
                let close = phone.handle_event(event);
                if phone.take_menu_request() {
                    match &self.tray {
                        Some(tray) => tray.show_menu_at_pointer(),
                        None => phone.swipe_back(),
                    }
                }
                if let Some(height) = phone.take_changed_height() {
                    self.config.default_phone_height = height;
                    self.save_quietly();
                }
                // After Ctrl+Shift+T.
                self.remember_pin();
                if let Some(model) = self.phone.as_ref().and_then(PhoneWindow::own_model) {
                    if self.config.phone_model.as_ref() != Some(&model) {
                        self.config.phone_model = Some(model);
                        self.save_quietly();
                    }
                }
                if self.lesson == SpotLesson::Click {
                    self.follow_lesson();
                    if let Some(hub) = self
                        .hub
                        .as_ref()
                        .filter(|_| self.lesson != SpotLesson::Click)
                    {
                        hub.window.request_redraw();
                    }
                }
                if close {
                    self.phone = None;
                    self.retry_wifi_notify = None;
                    self.audio_ctrl = None;
                    if self.mini_mode {
                        self.mini_mode = false;
                    }
                    self.sync_window_size();
                    self.show_hub();
                }
                return;
            }
        }

        self.follow_lesson();
        let lesson = self.lesson;
        let link = self.wireless_link();
        let Some(hub) = &mut self.hub else { return };
        if hub.window.id() != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                self.close_hub(event_loop);
                return;
            }
            WindowEvent::Resized(new_size) => {
                hub.resize(new_size.width, new_size.height);
                return;
            }
            WindowEvent::HoveredFile(_) => {
                self.files_state.drag_hovering = true;
                hub.window.request_redraw();
                return;
            }
            WindowEvent::HoveredFileCancelled => {
                self.files_state.drag_hovering = false;
                hub.window.request_redraw();
                return;
            }
            WindowEvent::DroppedFile(path) => {
                self.files_state.drag_hovering = false;
                self.pending_drops.push(path);
                self.last_drop_at = Some(Instant::now());
                self.last_drop_from_phone_window = false;
                hub.window.request_redraw();
                return;
            }
            WindowEvent::RedrawRequested => {
                let mut intents = Vec::new();
                // Throttle full telemetry snapshots to <= 4 Hz so 60 Hz Hub animations/scrolls
                // never contend on the TelemetryTracker Mutex during live mirroring.
                let phone_live_snap = if let Some(ref p) = self.phone {
                    let stale = self
                        .cached_phone_snap
                        .as_ref()
                        .map(|(t, _)| t.elapsed() >= Duration::from_millis(250))
                        .unwrap_or(true);
                    if stale {
                        let fresh = p.telemetry.snapshot();
                        self.cached_phone_snap = Some((Instant::now(), fresh.clone()));
                        Some(fresh)
                    } else {
                        self.cached_phone_snap.as_ref().map(|(_, s)| s.clone())
                    }
                } else {
                    self.cached_phone_snap = None;
                    None
                };
                let phone_live =
                    self.phone
                        .as_ref()
                        .zip(phone_live_snap.as_ref())
                        .map(|(p, snap)| {
                            (
                                p.options.title.clone(),
                                if snap.unique_presented_fps > 0.0 {
                                    snap.unique_presented_fps
                                } else {
                                    snap.fps
                                },
                                snap.decode_ms,
                                snap.bitrate_kbps,
                                snap.active_video_backend.clone(),
                                p.always_on_top,
                                p.orientation.is_landscape(),
                            )
                        });
                let recovery_note = phone_live_snap.as_ref().and_then(|snap| {
                    if is_transient_backend(&snap.active_video_backend)
                        || snap.state == SessionState::Recovering
                        || snap.state == SessionState::Error
                    {
                        snap.last_error
                            .as_deref()
                            .map(|e| mirra_core::localize_error_str(e).message_vi)
                    } else {
                        None
                    }
                });
                let can_retry_wifi = self.retry_wifi_notify.is_some();
                let connect_error = self.connect_error.as_ref();
                let merged = &self.merged_devices;
                let scanning = self.scanning;
                let busy_label = self.busy_label.as_deref();
                let toast = self
                    .toast
                    .as_ref()
                    .filter(|t| Instant::now() < t.expires_at)
                    .map(|t| (t.is_error, t.text.as_str()));
                let doctor = self.doctor.as_ref();
                let doctor_running = self.doctor_running;
                let mut tab = self.tab;
                let mini_mode = self.mini_mode;
                let mut config = self.config.clone();
                let audio_devices = &self.audio_devices;
                let update = (&self.update, self.installs_updates);

                let files_state = &mut self.files_state;
                let share = self.share.view();
                hub.ensure_look(look(&config));
                if let Some(phone) = &mut self.phone {
                    phone.set_frame_color(config.phone_color.as_deref());
                }
                let repaint_after = hub.render(|ctx| {
                    let (theme, is_glass) = look(&config);
                    let pal = IosPalette::new(theme, is_glass);
                    draw_ios_control_hub(
                        ctx,
                        pal,
                        &mut tab,
                        mini_mode,
                        merged,
                        scanning,
                        busy_label,
                        toast,
                        link.as_ref(),
                        phone_live.as_ref(),
                        phone_live_snap.as_ref(),
                        recovery_note.as_deref(),
                        connect_error,
                        can_retry_wifi,
                        doctor,
                        doctor_running,
                        files_state,
                        &share,
                        lesson,
                        update,
                        audio_devices,
                        &mut config,
                        &mut intents,
                    );
                });

                // Drive 60 FPS animation pacing ONLY while egui actively requests fast repaints
                // (scroll momentum, sliding switches, dropdowns, spinners); 0% GPU when settled!
                if repaint_after <= Duration::from_millis(25) {
                    if !self.hub_anim_active.swap(true, Ordering::Relaxed) {
                        self.hub_anim_notify.notify_one();
                    }
                } else {
                    self.hub_anim_active.store(false, Ordering::Relaxed);
                }

                let audio_changed = config.enable_audio != self.config.enable_audio
                    || (config.audio_volume - self.config.audio_volume).abs() > 0.001
                    || config.audio_muted != self.config.audio_muted
                    || config.audio_output_device != self.config.audio_output_device
                    || config.auto_mute_iphone_on_connect
                        != self.config.auto_mute_iphone_on_connect;
                let vn_mode_changed =
                    config.vietnamese_input_mode != self.config.vietnamese_input_mode;
                let guide_changed = config.show_guide != self.config.show_guide;
                self.tab = tab;
                self.config = config;
                if guide_changed {
                    self.save_quietly();
                }
                if audio_changed {
                    if let Some(ref ctrl) = self.audio_ctrl {
                        ctrl.apply_config(&self.config);
                    }
                }
                if vn_mode_changed {
                    if let Some(ref phone) = self.phone {
                        phone.set_vietnamese_input_mode(self.config.vietnamese_input_mode);
                    }
                }
                if !intents.is_empty() {
                    self.apply_intents(event_loop, intents);
                }
                self.maybe_spawn_thumb_batch();
                return;
            }
            other => {
                if let (
                    Some(position),
                    WindowEvent::MouseInput { device_id, .. }
                    | WindowEvent::MouseWheel { device_id, .. },
                ) = (pointer::event_position(&hub.window, &other), &other)
                {
                    let moved = WindowEvent::CursorMoved {
                        device_id: *device_id,
                        position: position.into(),
                    };
                    let _ = hub.egui_state.on_window_event(hub.window.as_ref(), &moved);
                }
                let resp = hub.egui_state.on_window_event(hub.window.as_ref(), &other);
                if resp.repaint {
                    hub.window.request_redraw();
                }
            }
        }
    }
}
