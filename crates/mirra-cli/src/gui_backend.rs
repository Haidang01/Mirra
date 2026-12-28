use crate::after_drop::AfterDrop;
use crate::hotswap::{spawn_hotswap_supervisor, ActiveTransport, SwappableInputBackend};
use crate::session_plan::ensure_host_preflight;
use crate::updates;
use mirra_core::update::Release;
use mirra_core::{
    ConnectionType, FileBridgeOverview, InputBackend, KnownPhones, LiveAudioController, MediaItem,
    MirraConfig, MirraError, Point, RemoteFileEntry, Result, ScreenSize, SessionMode,
    TelemetryTracker, TransferProgress, TransferSummary, WifiShare,
};
use mirra_diagnostics::{apply_fix, run_diagnostics_with_registry, CapabilityRegistry, FixAction};
use mirra_input::{AirPlayBeacon, BluetoothInputBackend, MockInputBackend};
use mirra_ios::{
    create_app_folder, delete_app_entry, discover_wireless_coredevices, download_app_file,
    download_media_to_temp, export_dcim_media, fetch_media_preview_bytes,
    fetch_media_thumbnails_batch, inspect_usb_device, invalidate_file_bridge_cache,
    list_app_documents, list_saved_wireless_meta, load_file_bridge_overview, mount_ddi_auto,
    pair_wireless_over_usb, reveal_developer_mode_ui, start_coredevice_mirror_session_with_mode,
    start_wireless_coredevice_mirror_session, upload_files_to_app,
    verify_wireless_pairing_over_usb, CoreDeviceNegotiatorPreference, UsbmuxdClient,
    WirelessPairingStatus,
};
use mirra_video::{
    is_any_audio_decoder_available, list_audio_output_devices, AirPlayConfig, AirPlayReceiver,
};
use mirra_window::{
    scheduler::PresentModePolicy, AirPlayNotices, HubBackendCallbacks, HubDeviceEntry,
    HubDoctorSummary, HubMirrorLaunch, HubMirrorRequest, MirrorWindowOptions,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{info, warn};

pub struct CliHubCallbacks {
    rt_handle: tokio::runtime::Handle,
    registry: Arc<CapabilityRegistry>,
    /// Installer to start when Mirra has ended.
    update: Mutex<Option<PathBuf>>,
}

impl CliHubCallbacks {
    pub fn new(rt_handle: tokio::runtime::Handle) -> Self {
        Self {
            rt_handle,
            registry: Arc::new(CapabilityRegistry::default()),
            update: Mutex::default(),
        }
    }

    pub fn chosen_update(&self) -> Option<PathBuf> {
        self.update.lock().ok()?.take()
    }
}

impl HubBackendCallbacks for CliHubCallbacks {
    fn scan_devices(&self, config: &MirraConfig) -> Vec<HubDeviceEntry> {
        self.rt_handle.block_on(async {
            let mut entries = Vec::new();
            let saved_wifi = list_saved_wireless_meta();
            let wifi_paired_udids: HashSet<String> =
                saved_wifi.iter().map(|m| m.udid.clone()).collect();

            // 1. USB devices via Apple usbmuxd
            let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
            if let Ok(devs) = mux.list_devices().await {
                for d in devs
                    .into_iter()
                    .filter(|d| d.connection_type == ConnectionType::Usb)
                {
                    let mut wifi_paired = wifi_paired_udids.contains(&d.udid);
                    match inspect_usb_device(&config.usbmuxd_addr, &d.udid, d.device_id).await {
                        Ok(p) => {
                            // Verify saved Wi-Fi pairing over healthy USB link so a pairing revoked
                            // on the iPhone is detected immediately, cleared from disk, and the GUI
                            // switches back to showing the "Ghép đôi" button.
                            if wifi_paired
                                && verify_wireless_pairing_over_usb(
                                    &config.usbmuxd_addr,
                                    &d.udid,
                                    d.device_id,
                                )
                                .await
                                    == WirelessPairingStatus::Revoked
                            {
                                wifi_paired = false;
                            }
                            entries.push(HubDeviceEntry {
                                udid: d.udid.clone(),
                                device_id: Some(d.device_id),
                                name: p.device_name,
                                model: p.marketing_model,
                                ios_version: p.ios_version,
                                battery_percent: p.battery_percent,
                                connection: ConnectionType::Usb,
                                address: "127.0.0.1 (USB)".to_string(),
                                developer_mode: p.developer_mode_enabled,
                                ddi_mounted: p.ddi_mounted,
                                wifi_paired,
                                ready_zero_wda: p.coredevice_has_display_stream
                                    && p.coredevice_has_hid,
                            });
                        }
                        Err(_) => {
                            let lang = config.language.resolve();
                            entries.push(HubDeviceEntry {
                                udid: d.udid.clone(),
                                device_id: Some(d.device_id),
                                name: "iPhone (USB)".to_string(),
                                model: lang
                                    .pick("Chưa mở khóa / chưa Tin cậy", "Locked / Not Trusted")
                                    .to_string(),
                                ios_version: "?".to_string(),
                                battery_percent: None,
                                connection: ConnectionType::Usb,
                                address: "127.0.0.1 (USB)".to_string(),
                                developer_mode: None,
                                ddi_mounted: false,
                                wifi_paired,
                                ready_zero_wda: false,
                            });
                        }
                    }
                }
            }

            // 2. Wireless Zero-WDA CoreDevices via `_remotepairing._tcp.local.`
            let rp_devs = discover_wireless_coredevices(Duration::from_millis(1200)).await;
            for rp in rp_devs {
                if let Some(meta) = rp.matched_meta {
                    entries.push(HubDeviceEntry {
                        udid: meta.udid,
                        device_id: None,
                        name: meta.device_name,
                        model: meta.model,
                        ios_version: meta.ios_version,
                        battery_percent: None,
                        connection: ConnectionType::Wifi,
                        address: rp.ip.to_string(),
                        developer_mode: Some(true),
                        ddi_mounted: true,
                        wifi_paired: true,
                        ready_zero_wda: true,
                    });
                }
            }

            entries
        })
    }

    fn start_mirror(&self, req: HubMirrorRequest, config: &MirraConfig) -> Result<HubMirrorLaunch> {
        match req {
            HubMirrorRequest::AirPlay => self.start_airplay_mirror(config),
            HubMirrorRequest::Device {
                udid,
                connection,
                ip,
            } => match connection {
                ConnectionType::Usb => {
                    let dev = self.rt_handle.block_on(async {
                        let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
                        mux.list_devices().await.ok().and_then(|list| {
                            list.into_iter().find(|d| {
                                d.connection_type == ConnectionType::Usb && d.udid == udid
                            })
                        })
                    });
                    if let Some(d) = dev {
                        self.start_usb_mirror(&d.udid, d.device_id, config)
                    } else {
                        self.start_wifi_mirror(None, Some(&udid), config)
                    }
                }
                ConnectionType::Wifi => self.start_wifi_mirror(ip.as_deref(), Some(&udid), config),
                ConnectionType::Mock => self.start_airplay_mirror(config),
            },
        }
    }

    fn mount_ddi(&self, config: &MirraConfig) -> Result<String> {
        let lang = config.language.resolve();
        self.rt_handle.block_on(async {
            let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
            let devs = mux.list_devices().await?;
            let usb = devs
                .into_iter()
                .find(|d| d.connection_type == ConnectionType::Usb)
                .ok_or_else(|| {
                    MirraError::DeviceNotFound(
                        lang.pick(
                            "Không tìm thấy iPhone qua USB. Hãy cắm cáp USB trước khi Mount DDI.",
                            "No USB iPhone detected. Plug in your USB cable before enabling connection.",
                        )
                        .into(),
                    )
                })?;
            let outcome = mount_ddi_auto(&config.usbmuxd_addr, &usb.udid, usb.device_id).await?;
            Ok(match (lang, outcome.already_mounted) {
                (mirra_core::ResolvedLanguage::Vi, true) => {
                    format!("Developer Disk Image đã được mount sẵn ({}).", outcome.method)
                }
                (mirra_core::ResolvedLanguage::Vi, false) => {
                    format!("Mount Developer Disk Image thành công ({})!", outcome.method)
                }
                (mirra_core::ResolvedLanguage::En, true) => {
                    format!("Developer Disk Image already mounted ({}).", outcome.method)
                }
                (mirra_core::ResolvedLanguage::En, false) => {
                    format!("Mounted Developer Disk Image successfully ({})!", outcome.method)
                }
            })
        })
    }

    fn wifi_pair(&self, config: &MirraConfig) -> Result<String> {
        let lang = config.language.resolve();
        self.rt_handle.block_on(async {
            let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
            let devs = mux.list_devices().await?;
            let usb = devs
                .into_iter()
                .find(|d| d.connection_type == ConnectionType::Usb)
                .ok_or_else(|| {
                    MirraError::DeviceNotFound(
                        lang.pick(
                            "Hãy cắm cáp USB 1 lần duy nhất để ghép đôi Wi-Fi Zero-WDA.",
                            "Plug in your USB cable once to pair Wi-Fi.",
                        )
                        .into(),
                    )
                })?;
            let meta =
                pair_wireless_over_usb(&config.usbmuxd_addr, &usb.udid, usb.device_id).await?;
            Ok(match lang {
                mirra_core::ResolvedLanguage::Vi => format!(
                    "Ghép đôi Wi-Fi thành công cho {} (iOS {})! Bây giờ bạn có thể rút cáp ra và kết nối qua Wi-Fi.",
                    meta.device_name, meta.ios_version
                ),
                mirra_core::ResolvedLanguage::En => format!(
                    "Wi-Fi paired for {} (iOS {})! You can now unplug USB and connect wirelessly.",
                    meta.device_name, meta.ios_version
                ),
            })
        })
    }

    fn reveal_developer_mode(&self, config: &MirraConfig) -> Result<String> {
        let lang = config.language.resolve();
        self.rt_handle.block_on(async {
            let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
            let devs = mux.list_devices().await?;
            let usb = devs
                .into_iter()
                .find(|d| d.connection_type == ConnectionType::Usb)
                .ok_or_else(|| {
                    MirraError::DeviceNotFound(
                        lang.pick(
                            "Hãy cắm cáp USB để hiện mục Chế độ nhà phát triển trên iPhone.",
                            "Plug in your USB cable to reveal Developer Mode on iPhone.",
                        )
                        .into(),
                    )
                })?;
            reveal_developer_mode_ui(&config.usbmuxd_addr, &usb.udid, usb.device_id).await?;
            Ok(lang
                .pick(
                    "Đã hiện mục Chế độ nhà phát triển trong Cài đặt iPhone!",
                    "Developer Mode is now visible in iPhone Settings!",
                )
                .to_string())
        })
    }

    fn find_update(&self) -> Result<Option<Release>> {
        let found = self.rt_handle.block_on(updates::find());
        found.map_err(|e| MirraError::Other(format!("{e:#}")))
    }

    fn load_update(&self, release: &Release, on_progress: &(dyn Fn(u8) + Sync)) -> Result<PathBuf> {
        let setup = self.rt_handle.block_on(updates::load(release, on_progress));
        setup.map_err(|e| MirraError::Other(format!("{e:#}")))
    }

    fn installs_updates(&self) -> bool {
        updates::is_installed()
    }

    fn install_after_quit(&self, setup: PathBuf) {
        if let Ok(mut update) = self.update.lock() {
            *update = Some(setup);
        }
    }

    fn run_doctor(&self, config: &MirraConfig) -> HubDoctorSummary {
        let report =
            self.rt_handle
                .block_on(run_diagnostics_with_registry(config, &self.registry, true));
        HubDoctorSummary { report }
    }

    fn apply_doctor_fix(&self, action: &FixAction) -> Result<String> {
        let res = apply_fix(action);
        if res.succeeded {
            Ok(res.message)
        } else {
            Err(MirraError::Other(res.message))
        }
    }

    fn list_audio_devices(&self) -> Vec<String> {
        list_audio_output_devices()
    }

    fn show_sample_notification(
        &self,
        config: &MirraConfig,
        app: Option<&mirra_core::NotificationApp>,
    ) {
        let app = app.cloned();
        let config = config.clone();
        // Windows can take a moment, which the main window should not wait for.
        std::thread::spawn(move || crate::toasts::show_sample(&config, app.as_ref()));
    }

    fn open_wifi_share(&self, share: Arc<WifiShare>, config: &MirraConfig) -> Result<()> {
        let language = config.language.resolve();
        let folder = config.export_dir();
        crate::wifi_share::start(
            &self.rt_handle,
            share,
            language,
            folder.clone(),
            move |count, last| crate::toasts::files_received(count, last, &folder, language),
        )
        .map_err(|e| {
            warn!("File page not opened: {e:#}");
            MirraError::Other(
                language
                    .pick(
                        "Chưa mở được trang gửi file. Hãy kiểm tra máy tính đã vào mạng Wi-Fi.",
                        "The file page did not open. Check that this PC is on the Wi-Fi network.",
                    )
                    .into(),
            )
        })
    }

    fn ffmpeg_available(&self) -> bool {
        is_any_audio_decoder_available()
    }

    fn invalidate_file_bridge_cache(&self) {
        self.rt_handle.block_on(invalidate_file_bridge_cache());
    }

    fn load_file_bridge_overview(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
    ) -> Result<FileBridgeOverview> {
        self.rt_handle.block_on(load_file_bridge_overview(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
        ))
    }

    fn list_app_documents(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        bundle_id: &str,
        rel_dir: &str,
    ) -> Result<Vec<RemoteFileEntry>> {
        self.rt_handle.block_on(list_app_documents(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            bundle_id,
            rel_dir,
        ))
    }

    fn export_dcim_media(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        items: Vec<MediaItem>,
        dest_dir: std::path::PathBuf,
        skip_existing: bool,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        self.rt_handle.block_on(export_dcim_media(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            &items,
            &dest_dir,
            skip_existing,
            cancel,
            move |p| on_progress(p),
        ))
    }

    fn download_app_file(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        bundle_id: String,
        remote_path: String,
        size_bytes: u64,
        dest_dir: std::path::PathBuf,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        self.rt_handle.block_on(download_app_file(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            &bundle_id,
            &remote_path,
            size_bytes,
            &dest_dir,
            cancel,
            move |p| on_progress(p),
        ))
    }

    fn upload_files_to_app(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        bundle_id: String,
        app_display_name: String,
        remote_dir: String,
        local_paths: Vec<std::path::PathBuf>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        self.rt_handle.block_on(upload_files_to_app(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            &bundle_id,
            &app_display_name,
            &remote_dir,
            &local_paths,
            cancel,
            move |p| on_progress(p),
        ))
    }

    fn create_app_folder(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        bundle_id: &str,
        parent_dir: &str,
        folder_name: &str,
    ) -> Result<String> {
        self.rt_handle.block_on(create_app_folder(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            bundle_id,
            parent_dir,
            folder_name,
        ))
    }

    fn delete_app_entry(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        bundle_id: &str,
        remote_path: &str,
        is_dir: bool,
    ) -> Result<()> {
        self.rt_handle.block_on(delete_app_entry(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            bundle_id,
            remote_path,
            is_dir,
        ))
    }

    fn fetch_media_preview_bytes(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        remote_path: &str,
    ) -> Result<Vec<u8>> {
        self.rt_handle.block_on(fetch_media_preview_bytes(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            remote_path,
        ))
    }

    fn fetch_media_thumbnails_batch(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        remote_paths: Vec<String>,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        on_thumb: Arc<dyn Fn(String, Option<Vec<u8>>) + Send + Sync>,
    ) -> Result<()> {
        self.rt_handle.block_on(fetch_media_thumbnails_batch(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            &remote_paths,
            cancel,
            move |path, bytes| on_thumb(path, bytes),
        ))
    }

    fn download_media_to_temp(
        &self,
        config: &MirraConfig,
        udid: Option<&str>,
        item: &MediaItem,
    ) -> Result<std::path::PathBuf> {
        self.rt_handle.block_on(download_media_to_temp(
            &config.usbmuxd_addr,
            udid,
            config.file_bridge_transport,
            item,
        ))
    }
}

impl CliHubCallbacks {
    fn start_usb_mirror(
        &self,
        udid: &str,
        device_id: u32,
        config: &MirraConfig,
    ) -> Result<HubMirrorLaunch> {
        ensure_host_preflight(&self.registry, SessionMode::CoreDeviceUsb)?;
        let telemetry = TelemetryTracker::new();
        telemetry.set_requested_fps(config.target_fps);
        let profile =
            self.rt_handle
                .block_on(inspect_usb_device(&config.usbmuxd_addr, udid, device_id))?;

        if profile.developer_mode_enabled == Some(false) {
            return Err(MirraError::Protocol {
                stage: "gui::dev_mode".into(),
                message: "Chưa bật Chế độ nhà phát triển (chỉ cần khi điều khiển từ PC). Nếu bị ẩn, bấm 'Hiện trên iPhone' hoặc dùng 'Chỉ xem (AirPlay)'.".into(),
            });
        }

        // Auto-mount DDI seamlessly if not yet mounted!
        if !profile.ddi_mounted {
            info!("DDI not mounted yet; auto-mounting before starting Zero-WDA mirror...");
            let _ =
                self.rt_handle
                    .block_on(mount_ddi_auto(&config.usbmuxd_addr, udid, device_id))?;
        }

        let usb_mode =
            CoreDeviceNegotiatorPreference::Auto.resolve(config.streaming_profile, false);
        let session = self
            .rt_handle
            .block_on(start_coredevice_mirror_session_with_mode(
                &config.usbmuxd_addr,
                udid,
                device_id,
                telemetry.clone(),
                usb_mode,
            ))?;

        let logical_size = session.screen_size;
        let shared_av_sync = session.av_sync.clone();
        let swappable_input = Arc::new(SwappableInputBackend::new(session.input.clone()));
        swappable_input.set_vietnamese_input_mode(config.vietnamese_input_mode);
        let input: Arc<dyn InputBackend> = swappable_input.clone();
        let audio_ctrl = LiveAudioController::from_config(config);

        let (frame_tx, frame_rx) = watch::channel(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let retry_wifi_notify = Arc::new(tokio::sync::Notify::new());

        spawn_hotswap_supervisor(
            &self.rt_handle,
            config.usbmuxd_addr.clone(),
            ActiveTransport::Usb {
                udid: udid.to_string(),
            },
            session,
            swappable_input,
            audio_ctrl.clone(),
            config.streaming_profile,
            frame_tx,
            shutdown_rx,
            Some(Arc::clone(&retry_wifi_notify)),
            telemetry.clone(),
        );

        Ok(HubMirrorLaunch {
            options: MirrorWindowOptions {
                title: format!("Mirra — {} [Auto USB/Wi-Fi]", profile.device_name),
                ios_logical_size: logical_size,
                right_click_action: config.right_click_action,
                enable_clipboard_sync: config.enable_clipboard_sync,
                default_height: config.default_phone_height,
                always_on_top: config.default_always_on_top,
                phone_model: config.phone_model.clone(),
                phone_color: config.phone_color.clone(),
                present_policy: PresentModePolicy::from_profile(config.streaming_profile),
                streaming_profile: config.streaming_profile,
                av_sync: Some(shared_av_sync),
                airplay: None,
            },
            frame_rx,
            shutdown_tx,
            input,
            telemetry,
            retry_wifi_notify: Some(retry_wifi_notify),
            audio_ctrl: Some(audio_ctrl),
        })
    }

    fn start_wifi_mirror(
        &self,
        ip: Option<&str>,
        udid: Option<&str>,
        config: &MirraConfig,
    ) -> Result<HubMirrorLaunch> {
        ensure_host_preflight(&self.registry, SessionMode::CoreDeviceWifi)?;
        let telemetry = TelemetryTracker::new();
        telemetry.set_requested_fps(config.target_fps);
        let w = self
            .rt_handle
            .block_on(start_wireless_coredevice_mirror_session(
                ip,
                udid,
                telemetry.clone(),
            ))?;

        let logical_size = w.session.screen_size;
        let shared_av_sync = w.session.av_sync.clone();
        let swappable_input = Arc::new(SwappableInputBackend::new(w.session.input.clone()));
        swappable_input.set_vietnamese_input_mode(config.vietnamese_input_mode);
        let input: Arc<dyn InputBackend> = swappable_input.clone();
        let audio_ctrl = LiveAudioController::from_config(config);

        let (frame_tx, frame_rx) = watch::channel(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let retry_wifi_notify = Arc::new(tokio::sync::Notify::new());

        spawn_hotswap_supervisor(
            &self.rt_handle,
            config.usbmuxd_addr.clone(),
            ActiveTransport::Wifi { udid: w.udid },
            w.session,
            swappable_input,
            audio_ctrl.clone(),
            config.streaming_profile,
            frame_tx,
            shutdown_rx,
            Some(Arc::clone(&retry_wifi_notify)),
            telemetry.clone(),
        );

        Ok(HubMirrorLaunch {
            options: MirrorWindowOptions {
                title: format!("Mirra — {} [Auto USB/Wi-Fi]", w.device_name),
                ios_logical_size: logical_size,
                right_click_action: config.right_click_action,
                enable_clipboard_sync: config.enable_clipboard_sync,
                default_height: config.default_phone_height,
                always_on_top: config.default_always_on_top,
                phone_model: config.phone_model.clone(),
                phone_color: config.phone_color.clone(),
                present_policy: PresentModePolicy::from_profile(config.streaming_profile),
                streaming_profile: config.streaming_profile,
                av_sync: Some(shared_av_sync),
                airplay: None,
            },
            frame_rx,
            shutdown_tx,
            input,
            telemetry,
            retry_wifi_notify: Some(retry_wifi_notify),
            audio_ctrl: Some(audio_ctrl),
        })
    }

    fn start_airplay_mirror(&self, config: &MirraConfig) -> Result<HubMirrorLaunch> {
        ensure_host_preflight(&self.registry, SessionMode::AirPlayViewOnly)?;
        crate::firewall::wait_for_answer(config.airplay_rtsp_port);
        wait_for_free_port(config.airplay_rtsp_port)?;
        let telemetry = TelemetryTracker::new();
        telemetry.set_requested_fps(config.target_fps);
        let last_touch: Arc<Mutex<Option<Point>>> = Arc::new(Mutex::new(None));
        let logical_size = ScreenSize::new(393, 852);
        let mut keep_awake = None;
        // AirPlay carries no input, so the PC also acts as a Bluetooth touch screen.
        let (input, can_control): (Arc<dyn InputBackend>, bool) =
            match BluetoothInputBackend::start(logical_size, telemetry.clone()) {
                Ok(input) => {
                    let input = Arc::new(input);
                    input.set_vietnamese_input_mode(config.vietnamese_input_mode);
                    keep_awake = Some(input.keep_awake());
                    crate::toasts::show_notifications_of(&input, &self.rt_handle);
                    (input, true)
                }
                Err(e) => {
                    warn!("Bluetooth control unavailable, view only: {e}");
                    let mock = MockInputBackend::new(logical_size, last_touch, telemetry.clone());
                    (Arc::new(mock), false)
                }
            };
        let language = config.language.resolve();
        let (title, video_name) = if can_control {
            ("Mirra — iPhone", "AirPlay")
        } else {
            (
                language.pick("Mirra — iPhone (chỉ xem)", "Mirra — iPhone (view only)"),
                "AirPlay (Chỉ xem)",
            )
        };
        telemetry.set_backends(video_name, input.backend_name());

        let (frame_tx, frame_rx) = watch::channel(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let audio_ctrl = LiveAudioController::from_config(config);
        let airplay_cfg = AirPlayConfig {
            display_name: config.announced_name(),
            rtsp_port: config.airplay_rtsp_port,
            mirror_port: config.airplay_mirror_port,
            target_fps: config.target_fps,
            enable_audio: true,
            ..Default::default()
        };
        let receiver = AirPlayReceiver::new(airplay_cfg)
            .with_video_sink(frame_tx, telemetry.clone())
            .with_audio_controller(audio_ctrl.clone());
        if let Some(keep_awake) = keep_awake {
            keep_awake.follow(receiver.status());
        }
        let reconnect = Arc::new(tokio::sync::Notify::new());
        let known = KnownPhones::shared();
        let airplay = AirPlayNotices {
            trust: crate::phone_trust::follow(
                &self.rt_handle,
                receiver.status(),
                input.clone(),
                known.clone(),
                shutdown_rx.clone(),
            ),
            reconnect: (config.screen_mirroring_spots.is_some() && input.is_connected().is_some())
                .then(|| reconnect.clone()),
            status: receiver.status(),
            receiver_name: config.airplay_name.clone(),
            language,
        };
        self.rt_handle.spawn(
            AfterDrop {
                status: receiver.status(),
                lookups: receiver.lookups(),
                known,
                input: input.clone(),
                wish: reconnect.clone(),
            }
            .run(shutdown_rx.clone()),
        );
        let beacon = AirPlayBeacon::start(config.airplay_rtsp_port)
            .inspect_err(|e| warn!("AirPlay beacon unavailable: {e}"))
            .ok();
        self.rt_handle.spawn(async move {
            let _beacon = beacon;
            if let Err(e) = receiver.run(shutdown_rx).await {
                warn!("AirPlay View-Only receiver stopped: {e}");
            }
        });

        Ok(HubMirrorLaunch {
            options: MirrorWindowOptions {
                title: title.to_string(),
                ios_logical_size: logical_size,
                right_click_action: config.right_click_action,
                enable_clipboard_sync: can_control && config.enable_clipboard_sync,
                default_height: config.default_phone_height,
                always_on_top: config.default_always_on_top,
                phone_model: config.phone_model.clone(),
                phone_color: config.phone_color.clone(),
                present_policy: PresentModePolicy::from_profile(config.streaming_profile),
                streaming_profile: config.streaming_profile,
                av_sync: None,
                airplay: Some(airplay),
            },
            frame_rx,
            shutdown_tx,
            input,
            telemetry,
            retry_wifi_notify: None,
            audio_ctrl: Some(audio_ctrl),
        })
    }
}

/// The port stays busy for a moment after a session ends. The receiver would then quietly take the
/// next one, where the iPhone does not look for it.
fn wait_for_free_port(port: u16) -> Result<()> {
    let give_up = Instant::now() + Duration::from_secs(4);
    loop {
        match std::net::TcpListener::bind(("0.0.0.0", port)) {
            Ok(_) => return Ok(()),
            Err(e) if Instant::now() >= give_up => {
                return Err(MirraError::Other(format!("airplay port {port} busy: {e}")));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
