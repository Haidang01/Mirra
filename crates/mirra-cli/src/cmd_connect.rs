use crate::after_drop::AfterDrop;
use crate::hotswap::{spawn_hotswap_supervisor, ActiveTransport, SwappableInputBackend};
use crate::session_plan::ensure_host_preflight;
use anyhow::Result;
use mirra_core::{
    ConnectionType, DeviceInfo, InputBackend, KnownPhones, LiveAudioController, MirraConfig, Point,
    ScreenSize, SessionMode, SessionState, TelemetryTracker, VideoBackendPreference, VideoSource,
};
use mirra_diagnostics::CapabilityRegistry;
use mirra_input::{AirPlayBeacon, BluetoothInputBackend, MockInputBackend, WdaInputBackend};
use mirra_ios::{
    inspect_usb_device, launch_wda_session, list_saved_wireless_meta,
    start_coredevice_mirror_session_with_mode, start_wireless_coredevice_mirror_session,
    CoreDeviceMirrorSession, CoreDeviceNegotiatorPreference, LaunchedWdaSession, UsbPortForwarder,
    UsbmuxdClient,
};
use mirra_video::{
    spawn_poc_coredevice_audio_pipeline, AirPlayConfig, AirPlayReceiver, MjpegVideoSource,
    MockVideoSource, PocCoreDeviceAudioConfig,
};
use mirra_window::{run_mirror_window, AirPlayNotices, MirrorWindowOptions};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

pub(crate) fn run_airplay(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    name: String,
    rtsp_port: u16,
    fps: u32,
) -> Result<()> {
    let (_tx, rx) = watch::channel(false);
    let audio_ctrl = LiveAudioController::from_config(&config);
    let telemetry = TelemetryTracker::new();
    let (frame_tx, _frame_rx) = watch::channel(None);
    let receiver = AirPlayReceiver::new(AirPlayConfig {
        display_name: name,
        rtsp_port,
        target_fps: fps,
        enable_audio: config.enable_audio,
        ..Default::default()
    })
    .with_video_sink(frame_tx, telemetry.clone())
    .with_audio_controller(audio_ctrl);
    let mut status = receiver.status();
    rt.spawn(async move {
        while status.changed().await.is_ok() {
            if let Some(pin) = &status.borrow_and_update().pin {
                println!("Enter this code on the iPhone: {pin}");
            }
        }
    });
    rt.spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let snap = telemetry.snapshot();
            if snap.frames_ingressed > 0 {
                info!(
                    "AirPlay live telemetry (req={}fps): source={:.1} fps | recv={:.1} fps | dec={:.1} fps | dec_p95={:.2}ms | {}x{} | {} kbps",
                    fps,
                    snap.source_fps,
                    snap.received_fps,
                    snap.fps,
                    snap.decode_p95_ms,
                    snap.frame_width,
                    snap.frame_height,
                    snap.bitrate_kbps
                );
            }
        }
    });
    rt.block_on(receiver.run(rx))?;
    Ok(())
}

/// Waits for the iPhone, then times touches on the status bar.
pub(crate) fn run_bluetooth_check(rt: &tokio::runtime::Runtime, seconds: u64) -> Result<()> {
    let size = ScreenSize::new(430, 932);
    let input = BluetoothInputBackend::start(size, TelemetryTracker::new())?;
    println!("Bluetooth OK: this PC can act as a touch screen and keyboard.");
    println!(
        "On the iPhone: Settings > Bluetooth, choose this PC, then turn on Accessibility > Zoom."
    );
    rt.block_on(async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        while input.is_connected() != Some(true) {
            if tokio::time::Instant::now() >= deadline {
                println!("No iPhone connected within {seconds} s.");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        println!("iPhone connected. Touching the status bar 10 times...");
        let point = Point::new(size.width as f64 / 2.0, 5.0);
        let mut times = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            input.touch_down(point).await?;
            times.push(start.elapsed().as_secs_f32() * 1000.0);
            tokio::time::sleep(Duration::from_millis(40)).await;
            input.touch_up(point).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        times.sort_by(f32::total_cmp);
        println!(
            "Touch sent in {:.0} ms (median), {:.0} ms (slowest).",
            times[times.len() / 2],
            times[times.len() - 1]
        );
        Ok(())
    })
}

pub(crate) fn run_demo_session(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    fps: u32,
) -> Result<()> {
    let telemetry = TelemetryTracker::new();
    telemetry.set_requested_fps(fps);
    telemetry.set_negotiated_fps(Some(fps.clamp(15, 120)), None);
    let last_touch: Arc<Mutex<Option<Point>>> = Arc::new(Mutex::new(None));
    let logical_size = ScreenSize::new(390, 844);

    let input: Arc<dyn InputBackend> = Arc::new(MockInputBackend::new(
        logical_size,
        Arc::clone(&last_touch),
        telemetry.clone(),
    ));
    let video: Box<dyn VideoSource> = Box::new(MockVideoSource::new(
        390,
        844,
        fps,
        Arc::clone(&last_touch),
        telemetry.clone(),
    ));

    telemetry.set_backends(video.backend_name(), input.backend_name());

    let (frame_tx, frame_rx) = watch::channel(None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    rt.spawn(async move {
        if let Err(e) = video.run(frame_tx, shutdown_rx).await {
            warn!("Mock video source stopped: {e}");
        }
    });

    info!("Launching Mirra 60fps Demo GPU Window (click/drag/scroll/Ctrl+drag/type to test)");
    run_mirror_window(
        MirrorWindowOptions {
            title: "Mirra Demo Simulator".to_string(),
            ios_logical_size: logical_size,
            right_click_action: config.right_click_action,
            enable_clipboard_sync: config.enable_clipboard_sync,
            default_height: config.default_phone_height,
            always_on_top: config.default_always_on_top,
            phone_model: config.phone_model.clone(),
            phone_color: config.phone_color.clone(),
            present_policy: mirra_window::scheduler::PresentModePolicy::from_profile(
                config.streaming_profile,
            ),
            streaming_profile: config.streaming_profile,
            av_sync: None,
            airplay: None,
        },
        frame_rx,
        shutdown_tx,
        input,
        telemetry,
        rt.handle().clone(),
    )?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_device_mirror(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    device: Option<DeviceInfo>,
    wifi_ip: Option<String>,
    wda_url_override: Option<String>,
    mjpeg_url_override: Option<String>,
    wda_bundle: Option<String>,
    no_auto_wda: bool,
    video_pref: VideoBackendPreference,
    negotiator_mode: CoreDeviceNegotiatorPreference,
    poc_audio: bool,
    bluetooth: bool,
) -> Result<()> {
    let telemetry = TelemetryTracker::new();
    telemetry.set_requested_fps(config.target_fps);
    let registry = CapabilityRegistry::default();
    telemetry.set_state(SessionState::Probing);

    // Dedicated single-producer AirPlay View-Only route (never co-produce with MJPEG)
    if matches!(video_pref, VideoBackendPreference::Airplay) {
        ensure_host_preflight(&registry, SessionMode::AirPlayViewOnly)?;
        let last_touch: Arc<Mutex<Option<Point>>> = Arc::new(Mutex::new(None));
        let logical_size = ScreenSize::new(393, 852);
        let mut keep_awake = None;
        let input: Arc<dyn InputBackend> = if bluetooth {
            let input = Arc::new(BluetoothInputBackend::start(
                logical_size,
                telemetry.clone(),
            )?);
            input.set_vietnamese_input_mode(config.vietnamese_input_mode);
            keep_awake = Some(input.keep_awake());
            crate::toasts::show_notifications_of(&input, rt.handle());
            input
        } else if let Some(ref wda_url) = wda_url_override {
            let wda = Arc::new(WdaInputBackend::new(wda_url, telemetry.clone())?);
            let _ = rt.block_on(wda.connect());
            wda
        } else {
            Arc::new(MockInputBackend::new(
                logical_size,
                Arc::clone(&last_touch),
                telemetry.clone(),
            ))
        };
        telemetry.set_backends(
            if bluetooth {
                "AirPlay"
            } else {
                "AirPlay (View-Only)"
            },
            input.backend_name(),
        );

        let (frame_tx, frame_rx) = watch::channel(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let audio_ctrl = LiveAudioController::from_config(config);
        let airplay_cfg = AirPlayConfig {
            display_name: config.announced_name(),
            rtsp_port: config.airplay_rtsp_port,
            mirror_port: config.airplay_mirror_port,
            target_fps: config.target_fps,
            enable_audio: config.enable_audio,
            ..Default::default()
        };
        let airplay_tel = telemetry.clone();
        crate::firewall::wait_for_answer(config.airplay_rtsp_port);
        let receiver = AirPlayReceiver::new(airplay_cfg)
            .with_video_sink(frame_tx, airplay_tel)
            .with_audio_controller(audio_ctrl);
        // Kept until the window closes.
        let _beacon = AirPlayBeacon::start(config.airplay_rtsp_port)
            .inspect_err(|e| warn!("AirPlay beacon unavailable: {e}"))
            .ok();
        if let Some(keep_awake) = keep_awake {
            keep_awake.follow(receiver.status());
        }
        let reconnect = Arc::new(tokio::sync::Notify::new());
        let known = KnownPhones::shared();
        let airplay = AirPlayNotices {
            trust: crate::phone_trust::follow(
                rt.handle(),
                receiver.status(),
                input.clone(),
                known.clone(),
                shutdown_rx.clone(),
            ),
            reconnect: (config.screen_mirroring_spots.is_some() && input.is_connected().is_some())
                .then(|| reconnect.clone()),
            status: receiver.status(),
            receiver_name: config.airplay_name.clone(),
            language: config.language.resolve(),
        };
        rt.spawn(
            AfterDrop {
                status: receiver.status(),
                lookups: receiver.lookups(),
                known,
                input: input.clone(),
                wish: reconnect.clone(),
            }
            .run(shutdown_rx.clone()),
        );
        rt.spawn(async move {
            if let Err(e) = receiver.run(shutdown_rx).await {
                warn!("AirPlay receiver exited: {e}");
            }
        });
        run_mirror_window(
            MirrorWindowOptions {
                title: format!("Mirra — AirPlay ({})", config.airplay_name),
                ios_logical_size: logical_size,
                right_click_action: config.right_click_action,
                // Over Bluetooth, Ctrl+V types the PC clipboard.
                enable_clipboard_sync: bluetooth && config.enable_clipboard_sync,
                default_height: config.default_phone_height,
                always_on_top: config.default_always_on_top,
                phone_model: config.phone_model.clone(),
                phone_color: config.phone_color.clone(),
                present_policy: mirra_window::scheduler::PresentModePolicy::from_profile(
                    config.streaming_profile,
                ),
                streaming_profile: config.streaming_profile,
                av_sync: None,
                airplay: Some(airplay),
            },
            frame_rx,
            shutdown_tx,
            input,
            telemetry,
            rt.handle().clone(),
        )?;
        return Ok(());
    }

    // Keep USB port forwarders / auto-launched WDA XCUITest handle alive for the session
    let mut _forwarders: Vec<UsbPortForwarder> = Vec::new();
    let mut _launched_wda: Option<LaunchedWdaSession> = None;

    let zero_wda_allowed = wda_url_override.is_none()
        && mjpeg_url_override.is_none()
        && wda_bundle.is_none()
        && matches!(video_pref, VideoBackendPreference::Auto);

    // Explicit `--wifi` (either `--wifi` auto or `--wifi <IP>`)
    if let Some(ref wifi_arg) = wifi_ip {
        let explicit_ip = if wifi_arg == "auto" {
            None
        } else {
            Some(wifi_arg.as_str())
        };
        if zero_wda_allowed && (explicit_ip.is_none() || !list_saved_wireless_meta().is_empty()) {
            ensure_host_preflight(&registry, SessionMode::CoreDeviceWifi)?;
            match rt.block_on(start_wireless_coredevice_mirror_session(
                explicit_ip,
                None,
                telemetry.clone(),
            )) {
                Ok(w) => {
                    info!(
                        "Wi-Fi Zero-WDA CoreDevice active for {} ({})",
                        w.device_name, w.ip
                    );
                    return launch_coredevice_window(
                        rt,
                        config,
                        w.session,
                        ActiveTransport::Wifi { udid: w.udid },
                        format!("Mirra — {} [Auto USB/Wi-Fi]", w.device_name),
                        telemetry,
                        poc_audio,
                    );
                }
                Err(e) => {
                    if explicit_ip.is_none() {
                        anyhow::bail!("{e}");
                    }
                    warn!(
                        "Wi-Fi Zero-WDA CoreDevice at {} unavailable ({e}); falling back to WDA HTTP",
                        wifi_arg
                    );
                }
            }
        } else if explicit_ip.is_none() {
            anyhow::bail!(
                "Chưa có khóa ghép đôi Wi-Fi. Hãy cắm cáp USB 1 lần và chạy `mirra wifi-pair`, hoặc truyền `--wifi <IP>` nếu dùng WDA."
            );
        }
    }

    let (wda_url, mjpeg_url, display_label) = if let Some(ip) = wifi_ip {
        (
            wda_url_override.unwrap_or_else(|| format!("http://{ip}:{}", config.wda_device_port)),
            mjpeg_url_override
                .unwrap_or_else(|| format!("http://{ip}:{}", config.wda_mjpeg_device_port)),
            format!("iPhone Wi-Fi ({ip})"),
        )
    } else if let Some(dev) = device {
        match (dev.connection, dev.device_id, dev.ip_address.clone()) {
            (ConnectionType::Usb, Some(dev_id), _) => {
                // Tier 0 (Zero-WDA USB): If DDI is mounted and CoreDevice Display + HID are available,
                // launch Native CoreDevice HEVC + dtuhidd HID immediately (no WDA/sideloading needed!)
                if zero_wda_allowed {
                    if let Ok(profile) =
                        rt.block_on(inspect_usb_device(&config.usbmuxd_addr, &dev.udid, dev_id))
                    {
                        if profile.coredevice_has_display_stream && profile.coredevice_has_hid {
                            if let Err(preflight_err) =
                                ensure_host_preflight(&registry, SessionMode::CoreDeviceUsb)
                            {
                                warn!(
                                    "Zero-WDA CoreDevice preflight blocked ({preflight_err}); checking WDA fallback only if configured"
                                );
                                if profile.installed_wda_bundles.is_empty() {
                                    return Err(preflight_err.into());
                                }
                            } else {
                                let usb_mode =
                                    negotiator_mode.resolve(config.streaming_profile, false);
                                info!(
                                    "Zero-WDA Native CoreDevice Display + HID detected on {} (iOS {})! Launching native HEVC + HID mirror [{}]...",
                                    profile.device_name,
                                    profile.ios_version,
                                    usb_mode.label()
                                );
                                match rt.block_on(start_coredevice_mirror_session_with_mode(
                                    &config.usbmuxd_addr,
                                    &dev.udid,
                                    dev_id,
                                    telemetry.clone(),
                                    usb_mode,
                                )) {
                                    Ok(session) => {
                                        return launch_coredevice_window(
                                            rt,
                                            config,
                                            session,
                                            ActiveTransport::Usb {
                                                udid: dev.udid.clone(),
                                            },
                                            format!(
                                                "Mirra — {} [Auto USB/Wi-Fi]",
                                                profile.device_name
                                            ),
                                            telemetry,
                                            poc_audio,
                                        );
                                    }
                                    Err(e) => {
                                        warn!("Zero-WDA CoreDevice startup failed ({e}); falling back to WDA");
                                    }
                                }
                            }
                        }
                    }
                }

                // Tier 1 (WDA): Try automatic XCUITest WDA launch + bridge unless disabled
                let auto_launched = if !no_auto_wda && wda_url_override.is_none() {
                    match rt.block_on(launch_wda_session(
                        &config.usbmuxd_addr,
                        &dev.udid,
                        dev_id,
                        wda_bundle.as_deref(),
                        Duration::from_secs(30),
                    )) {
                        Ok(session) => Some(session),
                        Err(e) => {
                            warn!("Auto WDA launch skipped/failed ({e}); falling back to direct USB port-forward");
                            None
                        }
                    }
                } else {
                    None
                };

                if let Some(session) = auto_launched {
                    let w_url = session.wda_url.clone();
                    let m_url = session.mjpeg_url.clone();
                    _launched_wda = Some(session);
                    (
                        wda_url_override.unwrap_or(w_url),
                        mjpeg_url_override.unwrap_or(m_url),
                        format!("{} [USB/Auto-WDA]", dev.name),
                    )
                } else {
                    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
                    let wda_fwd = rt.block_on(UsbPortForwarder::start(
                        mux.clone(),
                        dev_id,
                        config.wda_device_port,
                        config.wda_local_port,
                    ))?;
                    let mjpeg_fwd = rt.block_on(UsbPortForwarder::start(
                        mux,
                        dev_id,
                        config.wda_mjpeg_device_port,
                        config.wda_mjpeg_local_port,
                    ))?;
                    let wda_addr = format!("http://{}", wda_fwd.local_addr());
                    let mjpeg_addr = format!("http://{}/", mjpeg_fwd.local_addr());
                    info!("USB port-forward active: WDA={wda_addr}, MJPEG={mjpeg_addr}");
                    _forwarders.push(wda_fwd);
                    _forwarders.push(mjpeg_fwd);
                    (
                        wda_url_override.unwrap_or(wda_addr),
                        mjpeg_url_override.unwrap_or(mjpeg_addr),
                        format!("{} [USB]", dev.name),
                    )
                }
            }
            (ConnectionType::Wifi, _, Some(ip)) => {
                // Tier 0 (Zero-WDA Wi-Fi): automatically use Wireless CoreDevice when paired
                if zero_wda_allowed && !list_saved_wireless_meta().is_empty() {
                    match rt.block_on(start_wireless_coredevice_mirror_session(
                        Some(&ip),
                        Some(&dev.udid),
                        telemetry.clone(),
                    )) {
                        Ok(w) => {
                            info!(
                                "Wi-Fi Zero-WDA CoreDevice active for {} ({})",
                                w.device_name, w.ip
                            );
                            return launch_coredevice_window(
                                rt,
                                config,
                                w.session,
                                ActiveTransport::Wifi { udid: w.udid },
                                format!("Mirra — {} [Auto USB/Wi-Fi]", w.device_name),
                                telemetry,
                                poc_audio,
                            );
                        }
                        Err(e) => {
                            warn!("Wi-Fi Zero-WDA CoreDevice for {ip} failed ({e}); falling back to WDA");
                        }
                    }
                }
                (
                    wda_url_override
                        .unwrap_or_else(|| format!("http://{ip}:{}", config.wda_device_port)),
                    mjpeg_url_override
                        .unwrap_or_else(|| format!("http://{ip}:{}", config.wda_mjpeg_device_port)),
                    format!("{} [Wi-Fi]", dev.name),
                )
            }
            _ => (
                wda_url_override
                    .unwrap_or_else(|| format!("http://127.0.0.1:{}", config.wda_local_port)),
                mjpeg_url_override.unwrap_or_else(|| {
                    format!("http://127.0.0.1:{}/", config.wda_mjpeg_local_port)
                }),
                dev.name,
            ),
        }
    } else if wda_url_override.is_some() || mjpeg_url_override.is_some() {
        (
            wda_url_override
                .unwrap_or_else(|| format!("http://127.0.0.1:{}", config.wda_local_port)),
            mjpeg_url_override
                .unwrap_or_else(|| format!("http://127.0.0.1:{}/", config.wda_mjpeg_local_port)),
            "iPhone (Custom Endpoint)".to_string(),
        )
    } else {
        anyhow::bail!(
            "No iPhone detected over USB or Wi-Fi. Run `mirra doctor` to diagnose connection issues, pass `--wifi <IP>`, or run `mirra demo` to test offline."
        );
    };

    let wda = Arc::new(WdaInputBackend::new(&wda_url, telemetry.clone())?);
    let logical_size = match rt.block_on(wda.connect()) {
        Ok(()) => rt
            .block_on(wda.screen_size())
            .unwrap_or(ScreenSize::new(390, 844)),
        Err(e) => {
            warn!("WDA not ready yet at {wda_url}: {e} (continuing with default 390x844 logical grid)");
            ScreenSize::new(390, 844)
        }
    };

    let (frame_tx, frame_rx) = watch::channel(None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Single frame producer invariant: this WDA route runs ONLY MjpegVideoSource.
    let video: Box<dyn VideoSource> = Box::new(MjpegVideoSource::new(mjpeg_url, telemetry.clone()));
    telemetry.set_backends(video.backend_name(), wda.backend_name());

    let video_shutdown = shutdown_rx.clone();
    rt.spawn(async move {
        if let Err(e) = video.run(frame_tx, video_shutdown).await {
            warn!("Video stream exited: {e}");
        }
    });

    run_mirror_window(
        MirrorWindowOptions {
            title: format!("Mirra — {display_label}"),
            ios_logical_size: logical_size,
            right_click_action: config.right_click_action,
            enable_clipboard_sync: config.enable_clipboard_sync,
            default_height: config.default_phone_height,
            always_on_top: config.default_always_on_top,
            phone_model: config.phone_model.clone(),
            phone_color: config.phone_color.clone(),
            present_policy: mirra_window::scheduler::PresentModePolicy::from_profile(
                config.streaming_profile,
            ),
            streaming_profile: config.streaming_profile,
            av_sync: None,
            airplay: None,
        },
        frame_rx,
        shutdown_tx,
        wda,
        telemetry,
        rt.handle().clone(),
    )?;

    Ok(())
}

pub(crate) fn launch_coredevice_window(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    mut session: CoreDeviceMirrorSession,
    initial_transport: ActiveTransport,
    title: String,
    telemetry: TelemetryTracker,
    poc_audio: bool,
) -> Result<()> {
    let logical_size = session.screen_size;
    let swappable_input = Arc::new(SwappableInputBackend::new(session.input.clone()));
    swappable_input.set_vietnamese_input_mode(config.vietnamese_input_mode);
    let input: Arc<dyn InputBackend> = swappable_input.clone();

    let (frame_tx, frame_rx) = watch::channel(None);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let poc_audio_handle = if poc_audio {
        if let Some(audio_rx) = session.audio_rx.take() {
            match rt.block_on(async {
                spawn_poc_coredevice_audio_pipeline(
                    audio_rx,
                    shutdown_rx.clone(),
                    telemetry.clone(),
                    PocCoreDeviceAudioConfig::default(),
                )
            }) {
                Ok(h) => {
                    info!("Isolated CoreDevice AAC-ELD PoC audio active (FFmpeg -> WASAPI Shared)");
                    Some(h)
                }
                Err(e) => {
                    warn!("Isolated CoreDevice PoC audio unavailable ({e}); continuing video+HID only");
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let shared_av_sync = session.av_sync.clone();
    let audio_ctrl = LiveAudioController::from_config(config);
    spawn_hotswap_supervisor(
        rt.handle(),
        config.usbmuxd_addr.clone(),
        initial_transport,
        session,
        swappable_input,
        audio_ctrl,
        config.streaming_profile,
        frame_tx,
        shutdown_rx,
        None,
        telemetry.clone(),
    );

    run_mirror_window(
        MirrorWindowOptions {
            title,
            ios_logical_size: logical_size,
            right_click_action: config.right_click_action,
            enable_clipboard_sync: config.enable_clipboard_sync,
            default_height: config.default_phone_height,
            always_on_top: config.default_always_on_top,
            phone_model: config.phone_model.clone(),
            phone_color: config.phone_color.clone(),
            present_policy: mirra_window::scheduler::PresentModePolicy::from_profile(
                config.streaming_profile,
            ),
            streaming_profile: config.streaming_profile,
            av_sync: Some(shared_av_sync),
            airplay: None,
        },
        frame_rx,
        shutdown_tx.clone(),
        input,
        telemetry,
        rt.handle().clone(),
    )?;

    let _ = shutdown_tx.send(true);
    if let Some(handle) = poc_audio_handle {
        let _ = rt.block_on(handle.finish());
    }
    // Brief grace period so DisplayService::stop_media_stream() flushes cleanly on exit
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(120)).await;
    });
    Ok(())
}
