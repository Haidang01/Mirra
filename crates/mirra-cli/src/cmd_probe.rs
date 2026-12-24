use crate::session_plan::ensure_host_preflight;
use anyhow::Result;
use mirra_core::{
    AudioControlState, ConnectionType, InputBackend, LiveAudioController, MirraConfig, SessionMode,
    TelemetryTracker, VideoSource,
};
use mirra_diagnostics::{
    apply_fix, run_diagnostics, CapabilityRegistry, CheckStatus, DiagnosticReport,
};
use mirra_ios::{
    inspect_usb_device, probe_coredevice_audio_bitmasks_usb, probe_coredevice_video_fps_usb,
    start_coredevice_mirror_session_with_mode, start_wireless_coredevice_mirror_session,
    CoreDeviceNegotiatorPreference, UsbmuxdClient,
};
use mirra_video::{
    spawn_coredevice_audio_engine_for_transport, spawn_poc_coredevice_audio_pipeline,
    CoreDeviceHevcVideoSource, PocCoreDeviceAudioConfig,
};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::watch;
use tracing::warn;

pub(crate) struct ProbeStreamOptions {
    pub seconds: u64,
    pub wifi: bool,
    pub poc_audio: bool,
    pub poc_audio_wav: Option<PathBuf>,
    pub poc_audio_mkv: Option<PathBuf>,
    pub prod_audio: bool,
    pub audio_volume: f32,
    pub audio_muted: bool,
    pub audio_device: Option<String>,
    pub progress_secs: u64,
    pub requested_fps: u32,
    pub negotiator_mode: CoreDeviceNegotiatorPreference,
    pub json: bool,
}

pub(crate) fn run_doctor(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    json: bool,
    no_redact: bool,
    fix: bool,
    yes: bool,
) -> Result<()> {
    let report = rt.block_on(run_diagnostics(&config));
    if json {
        let output_report = if no_redact { report } else { report.redacted() };
        println!("{}", serde_json::to_string_pretty(&output_report)?);
        return Ok(());
    }

    print_diagnostic_report(&report);

    if fix {
        let actions = report.fixable_actions();
        if actions.is_empty() {
            println!("\nNo automated --fix actions available for the remaining items.");
        } else {
            println!("\nAvailable safe auto-fix actions ({}):", actions.len());
            for action in actions {
                let proceed = if yes {
                    true
                } else {
                    print!(
                        "Apply [{}] {} ({})? [y/N]: ",
                        action.id, action.description, action.command_preview
                    );
                    io::stdout().flush()?;
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
                };

                if proceed {
                    let res = apply_fix(action);
                    println!(
                        "  -> [{}] {}: {}",
                        if res.succeeded { "OK" } else { "FAILED" },
                        res.action_id,
                        res.message
                    );
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn run_inspect(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    json: bool,
) -> Result<()> {
    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
    let devs = rt.block_on(mux.list_devices())?;
    let usb_dev = devs
        .into_iter()
        .find(|d| d.connection_type == ConnectionType::Usb)
        .ok_or_else(|| {
            anyhow::anyhow!("No USB iPhone detected via usbmuxd. Connect via USB cable first.")
        })?;

    let profile = rt.block_on(inspect_usb_device(
        &config.usbmuxd_addr,
        &usb_dev.udid,
        usb_dev.device_id,
    ))?;

    if json {
        println!("{}", serde_json::to_string_pretty(&profile)?);
    } else {
        println!("Mirra Live iPhone Profile");
        println!("{}", "=".repeat(72));
        println!("Device Name          : {}", profile.device_name);
        println!(
            "Model                : {} ({})",
            profile.marketing_model, profile.product_type
        );
        println!(
            "iOS Version          : {} (Build {})",
            profile.ios_version,
            profile.build_version.as_deref().unwrap_or("?")
        );
        println!(
            "Battery              : {}",
            profile
                .battery_percent
                .map(|b| format!("{b}%"))
                .unwrap_or_else(|| "Unknown".into())
        );
        println!("UDID                 : {}", profile.udid);
        println!(
            "Developer Mode (AMFI): {}",
            match profile.developer_mode_enabled {
                Some(true) => "ENABLED",
                Some(false) =>
                    "DISABLED (Turn ON in Settings -> Privacy & Security -> Developer Mode)",
                None => "Unknown (unlock iPhone screen)",
            }
        );
        println!(
            "Developer Disk Image : {} ({} mounted image(s))",
            if profile.ddi_mounted {
                "MOUNTED"
            } else {
                "NOT MOUNTED"
            },
            profile.mounted_images_count
        );
        println!(
            "CoreDevice RSD Tunnel: {} ({} RSD services)",
            if profile.coredevice_tunnel_ok {
                "ONLINE"
            } else {
                "Unavailable"
            },
            profile.rsd_service_count
        );
        println!(
            "  -> Native Display  : {}",
            if profile.coredevice_has_display_stream {
                "AVAILABLE (com.apple.coredevice.displayservice)"
            } else {
                "Not advertised"
            }
        );
        println!(
            "  -> Native HID      : {}",
            if profile.coredevice_has_hid {
                "AVAILABLE (dtuhidd)"
            } else {
                "Not advertised"
            }
        );
        println!("Installed User Apps  : {}", profile.user_apps_count);
        println!(
            "Installed WDA Runners: {}",
            if profile.installed_wda_bundles.is_empty() {
                "NONE (sideload WebDriverAgent.ipa via Sideloadly/AltStore/SideStore)".into()
            } else {
                profile.installed_wda_bundles.join(", ")
            }
        );
        println!("{}", "=".repeat(72));
    }
    Ok(())
}

pub(crate) fn run_probe_stream(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    opts: ProbeStreamOptions,
) -> Result<()> {
    let ProbeStreamOptions {
        seconds,
        wifi,
        poc_audio,
        poc_audio_wav,
        poc_audio_mkv,
        prod_audio,
        audio_volume,
        audio_muted,
        audio_device,
        progress_secs,
        requested_fps,
        negotiator_mode,
        json,
    } = opts;
    let resolved_mode = negotiator_mode.resolve(config.streaming_profile, wifi);
    let registry = CapabilityRegistry::default();
    ensure_host_preflight(
        &registry,
        if wifi {
            SessionMode::CoreDeviceWifi
        } else {
            SessionMode::CoreDeviceUsb
        },
    )?;
    let telemetry = TelemetryTracker::new();
    telemetry.set_requested_fps(requested_fps);
    let (mut session, transport_desc) = if wifi {
        let w = rt.block_on(start_wireless_coredevice_mirror_session(
            None,
            None,
            telemetry.clone(),
        ))?;
        let desc = format!("Wi-Fi Zero-WDA ({} @ {})", w.device_name, w.ip);
        (w.session, desc)
    } else {
        let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
        let devs = rt.block_on(mux.list_devices())?;
        let usb_dev = devs
            .into_iter()
            .find(|d| d.connection_type == ConnectionType::Usb)
            .ok_or_else(|| anyhow::anyhow!("No USB iPhone detected via usbmuxd."))?;
        let s = rt.block_on(start_coredevice_mirror_session_with_mode(
            &config.usbmuxd_addr,
            &usb_dev.udid,
            usb_dev.device_id,
            telemetry.clone(),
            resolved_mode,
        ))?;
        (s, format!("USB Zero-WDA [{}]", resolved_mode.label()))
    };

    let (frame_tx, mut frame_rx) = watch::channel(None);
    let (stop_tx, stop_rx) = watch::channel(false);
    let poc_audio_handle = if poc_audio {
        if let Some(audio_rx) = session.audio_rx.take() {
            let audio_shutdown = stop_rx.clone();
            let audio_tel = telemetry.clone();
            let audio_cfg = PocCoreDeviceAudioConfig {
                dump_wav_path: poc_audio_wav,
                dump_mkv_path: poc_audio_mkv,
                ..Default::default()
            };
            Some(rt.block_on(async {
                spawn_poc_coredevice_audio_pipeline(audio_rx, audio_shutdown, audio_tel, audio_cfg)
            })?)
        } else {
            None
        }
    } else {
        None
    };

    let prod_audio_handle = if prod_audio && !poc_audio {
        if let Some(audio_rx) = session.audio_rx.take() {
            let ctrl = LiveAudioController::new(AudioControlState {
                enabled: true,
                volume: audio_volume.clamp(0.0, 1.0),
                muted: audio_muted,
                device_name: audio_device,
                auto_mute_iphone_on_connect: config.auto_mute_iphone_on_connect,
            });
            let handle = rt.block_on(async {
                spawn_coredevice_audio_engine_for_transport(
                    audio_rx,
                    stop_rx.clone(),
                    ctrl,
                    session.av_sync.clone(),
                    1,
                    config.streaming_profile,
                    opts.wifi,
                    telemetry.clone(),
                )
            });
            Some(handle)
        } else {
            None
        }
    } else {
        None
    };

    let source: Box<dyn VideoSource> = Box::new(
        CoreDeviceHevcVideoSource::new(session.hevc_rx, telemetry.clone())
            .with_queued_bytes(session.hevc_queued_bytes)
            .with_keyframe_wait_flag(session.awaiting_keyframe)
            .with_session_epoch(1),
    );

    rt.spawn(async move {
        if let Err(e) = source.run(frame_tx, stop_rx).await {
            warn!("CoreDevice HEVC video source stopped: {e}");
        }
    });

    session.av_sync.set_present_video_clock_active(true);
    let decoded_frames = rt.block_on(async {
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_secs(seconds);
        let mut next_progress = if progress_secs > 0 {
            Some(start + Duration::from_secs(progress_secs))
        } else {
            None
        };
        let mut decoded_frames = 0u64;
        let mut last_dims = (0u32, 0u32);
        let mut last_stride = 0u32;
        let mut last_color_range = mirra_core::ColorRange::Full;
        let mut y_hist = [0u64; 256];
        while tokio::time::Instant::now() < deadline {
            let now = tokio::time::Instant::now();
            let rem = deadline.saturating_duration_since(now);
            let wait = next_progress
                .map(|p| p.saturating_duration_since(now).min(rem))
                .unwrap_or(rem);
            match tokio::time::timeout(wait, frame_rx.changed()).await {
                Ok(Ok(())) => {
                    if let Some(f) = frame_rx.borrow().as_ref() {
                        decoded_frames += 1;
                        last_dims = (f.width, f.height);
                        last_stride = f.nv12_row_stride();
                        last_color_range = f.meta.color_range;
                        if let Some(ntp_us) = f.meta.ntp_media_time_us {
                            let dec = session.av_sync.update_video(mirra_core::ClockAnchor {
                                epoch: f.meta.id.epoch.max(1),
                                provenance: f.meta.pts_provenance,
                                media_time_us: ntp_us,
                                host_time_us: session.av_sync.now_host_time_us(),
                            });
                            telemetry.set_av_sync_full(
                                dec.state.as_str(),
                                dec.offset_ms,
                                Some(dec.drift_ppm),
                            );
                        }
                        // Sample NV12 luma plane sparsely (every 32nd pixel on every 15th frame)
                        // to empirically verify 420f (0..255) vs 420v (16..235) range.
                        if decoded_frames % 15 == 1 {
                            let st = f.nv12_row_stride() as usize;
                            let w = f.width as usize;
                            let h = f.height as usize;
                            if f.data.len() >= st * h {
                                for row in (0..h).step_by(8) {
                                    let base = row * st;
                                    for col in (0..w).step_by(8) {
                                        y_hist[f.data[base + col] as usize] += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    if let Some(p) = next_progress {
                        if tokio::time::Instant::now() >= p {
                            let elapsed_s = start.elapsed().as_secs();
                            let snap = telemetry.snapshot();
                            if let Some(ref ah) = prod_audio_handle {
                                let am = ah.metrics.snapshot();
                                println!(
                                    "[SOAK +{elapsed_s:4}s] vid_frames={decoded_frames} fps={:.1} dec_p95={:.2}ms | aud_pkts={} pcm_s={:.1}s occ={:.1}ms underrun={} overrun={} trim={} lat_p95={:.1}ms sync={}({:?}ms, {:.1}ppm)",
                                    snap.fps,
                                    snap.decode_p95_ms,
                                    am.rtp_pt101_packets,
                                    am.pcm_frames_decoded as f64 / 48_000.0,
                                    am.occupancy_ms,
                                    am.underruns,
                                    am.overruns,
                                    am.drift_trims,
                                    am.pipeline_latency_ms_p95,
                                    am.av_sync_state,
                                    am.av_sync_offset_ms,
                                    am.av_sync_drift_ppm,
                                );
                            } else {
                                println!(
                                    "[SOAK +{elapsed_s:4}s] vid_frames={decoded_frames} fps={:.1} dec_p95={:.2}ms drops={}/{}",
                                    snap.fps, snap.decode_p95_ms, snap.compressed_drops, snap.decoded_drops
                                );
                            }
                            let _ = io::stdout().flush();
                            next_progress = Some(p + Duration::from_secs(progress_secs));
                        }
                    }
                }
                Ok(Err(_)) => break,
            }
        }
        session.av_sync.set_present_video_clock_active(false);
        let _ = stop_tx.send(true);
        let _ = session.stop_tx.send(true);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let poc_stats = if let Some(handle) = poc_audio_handle {
            Some(handle.finish().await)
        } else {
            None
        };
        let prod_stats = prod_audio_handle.map(|h| h.metrics.snapshot());
        let snap = telemetry.snapshot();
        if json {
            if let Ok(text) = serde_json::to_string_pretty(&snap) {
                println!("{text}");
            }
            return decoded_frames;
        }
        println!("Zero-WDA CoreDevice Stream Probe ({seconds}s, {transport_desc}):");
        let neg = &session.negotiated_stream;
        println!(
            "  Negotiator     : req={} -> eff={} (fallback={}, stream_mode={:?}, jbm={:?}, pixfmt={}, bitrate={:.1}..{:.1} Mbps, custom={}x{})",
            neg.requested_mode,
            neg.effective_mode,
            neg.fell_back_to_mode5,
            neg.video_stream_mode,
            neg.jitter_buffer_mode,
            neg.pixel_format_str().as_deref().unwrap_or("?"),
            neg.tx_min_bitrate_bps.unwrap_or(0) as f64 / 1_000_000.0,
            neg.tx_max_bitrate_bps.unwrap_or(0) as f64 / 1_000_000.0,
            neg.custom_width.unwrap_or(0),
            neg.custom_height.unwrap_or(0),
        );
        if let Some(ref reason) = neg.fallback_reason {
            println!("  Mode Fallback  : {reason}");
        }
        println!(
            "  Logical Screen : {}x{}",
            session.screen_size.width, session.screen_size.height
        );
        let y_total: u64 = y_hist.iter().sum();
        let (y_min, y_p01, y_p99, y_max, y_lt16_pct, y_gt235_pct) = if y_total > 0 {
            let min_v = y_hist.iter().position(|&c| c > 0).unwrap_or(0);
            let max_v = y_hist.iter().rposition(|&c| c > 0).unwrap_or(0);
            let p01_target = (y_total / 100).max(1);
            let p99_target = (y_total * 99 / 100).max(1);
            let mut acc = 0u64;
            let mut p01 = min_v;
            let mut p99 = max_v;
            let mut got_p01 = false;
            for (v, &c) in y_hist.iter().enumerate() {
                acc += c;
                if !got_p01 && acc >= p01_target {
                    p01 = v;
                    got_p01 = true;
                }
                if acc >= p99_target {
                    p99 = v;
                    break;
                }
            }
            let lt16: u64 = y_hist[..16].iter().sum();
            let gt235: u64 = y_hist[236..].iter().sum();
            (
                min_v,
                p01,
                p99,
                max_v,
                lt16 as f64 * 100.0 / y_total as f64,
                gt235 as f64 * 100.0 / y_total as f64,
            )
        } else {
            (0, 0, 0, 0, 0.0, 0.0)
        };
        println!(
            "  Decoded Frames : {decoded_frames} (NV12 {}x{}, stride={last_stride}, range={last_color_range:?}) | Y luma: min={y_min} p1={y_p01} p99={y_p99} max={y_max} (<16:{y_lt16_pct:.2}% >235:{y_gt235_pct:.2}%)",
            last_dims.0, last_dims.1
        );
        println!(
            "  FPS Pipeline   : requested={} | negotiated={:?} | source={:.1} | received={:.1} | decoded={:.1} | unique_pres={:.1} | gpu_render={:.1} | 1%_low={:.1} (raw {:.1})",
            snap.requested_fps,
            snap.negotiated_fps,
            snap.source_fps,
            snap.received_fps,
            snap.fps,
            snap.unique_presented_fps,
            snap.gpu_render_fps,
            snap.fps_1pct_low,
            snap.raw_fps_1pct_low
        );
        if let Some(ref reason) = snap.fps_fallback_reason {
            println!("  FPS Fallback   : {reason}");
        }
        println!(
            "  Frame Time     : act p50/95/99 {:.2}/{:.2}/{:.2} ms | raw {:.2}/{:.2}/{:.2} ms | dup_presents={} | cpu={:?}%",
            snap.frame_time_p50_ms,
            snap.frame_time_p95_ms,
            snap.frame_time_p99_ms,
            snap.raw_frame_time_p50_ms,
            snap.raw_frame_time_p95_ms,
            snap.raw_frame_time_p99_ms,
            snap.duplicate_presents,
            snap.cpu_usage_pct.map(|v| (v * 10.0).round() / 10.0)
        );
        println!(
            "  Decode Latency : avg {:.2} ms | p50 {:.2} ms | p95 {:.2} ms | p99 {:.2} ms | max {:.2} ms",
            snap.decode_ms,
            snap.decode_p50_ms,
            snap.decode_p95_ms,
            snap.decode_p99_ms,
            snap.decode_max_ms
        );
        println!(
            "  Drops / Disc.  : compressed={} | decoded={} | discontinuities={}",
            snap.compressed_drops, snap.decoded_drops, snap.discontinuities
        );
        println!("  Timestamp Prov.: {:?}", snap.timestamp_provenance);
        println!("  Bitrate        : {} kbps", snap.bitrate_kbps);
        println!(
            "  Acceleration   : {} (transfer={}, gpu={})",
            snap.acceleration_mode,
            snap.pipeline_transfer_mode,
            if snap.gpu_adapter.is_empty() {
                "unknown"
            } else {
                snap.gpu_adapter.as_str()
            }
        );
        println!(
            "  Audio RTP: packets={} | payload_type={:?} | backend={} | underrun={} | overrun={}",
            snap.audio_rtp_packets,
            snap.audio_rtp_payload_type,
            snap.audio_backend,
            snap.audio_underruns,
            snap.audio_overruns
        );
        if let Some(st) = poc_stats {
            println!(
                "  PoC Audio RTP  : total={} | pt101={} | active(>4B)={} | idle(<=4B)={} | seq_gaps={}",
                st.rtp_packets_in,
                st.rtp_pt101_packets,
                st.rtp_active_packets,
                st.rtp_silence_4b_packets,
                st.rtp_seq_gaps
            );
            println!(
                "  PoC Audio PCM  : frames={} ({:.2}s @ 48kHz) | non_silent_chunks={} | peak={:.4} | rms={:.1} dBFS | clipped={}",
                st.pcm_frames_decoded,
                st.pcm_frames_decoded as f64 / 48_000.0,
                st.non_silent_chunks,
                st.peak_abs,
                st.rms_dbfs,
                st.clipping_samples
            );
            println!(
                "  PoC WASAPI Out : '{}' ({}Hz/{}ch) | underruns={} | overruns={}",
                st.wasapi_device,
                st.wasapi_sample_rate_hz,
                st.wasapi_channels,
                st.wasapi_underruns,
                st.wasapi_overruns
            );
            if !st.ffmpeg_stderr.trim().is_empty() {
                println!("  PoC FFmpeg Log : {}", st.ffmpeg_stderr.trim());
            }
            if let Some(err) = st.error {
                println!("  PoC Audio Err  : {err}");
            }
        }
        if let Some(st) = prod_stats {
            println!(
                "  Prod Audio RTP : total={} | pt101={} | active(>4B)={} | idle(<=4B)={} | seq_gaps={}",
                st.rtp_packets_in,
                st.rtp_pt101_packets,
                st.rtp_active_packets,
                st.rtp_silence_4b_packets,
                st.rtp_seq_gaps
            );
            println!(
                "  Prod Audio PCM : frames={} ({:.2}s @ 48kHz) | peak={:.4} | rms={:.1} dBFS | clipped={} | drift_trims={}",
                st.pcm_frames_decoded,
                st.pcm_frames_decoded as f64 / 48_000.0,
                st.peak_abs,
                st.rms_dbfs,
                st.clipping_samples,
                st.drift_trims
            );
            println!(
                "  Prod WASAPI    : '{}' ({}Hz/{}ch) | occ={:.1}ms | underruns={} | overruns={} | restarts={}",
                st.device_name,
                st.sample_rate_hz,
                st.channels,
                st.occupancy_ms,
                st.underruns,
                st.overruns,
                st.restarts
            );
            println!(
                "  Prod Audio Lat : avg={:.2}ms | p95={:.2}ms | A/V sync={} | offset={:?}ms | drift={:.2}ppm",
                st.pipeline_latency_ms_avg,
                st.pipeline_latency_ms_p95,
                st.av_sync_state,
                st.av_sync_offset_ms,
                st.av_sync_drift_ppm
            );
            if let Some(err) = st.last_error {
                println!("  Prod Audio Err : {err}");
            }
        }
        println!("  Input Backend  : {}", session.input.backend_name());
        decoded_frames
    });
    if decoded_frames == 0 {
        anyhow::bail!(
            "ProbeStream decoded 0 valid NV12 frames within {seconds}s (last_error={:?})",
            telemetry.snapshot().last_error
        );
    }
    Ok(())
}

pub(crate) fn run_probe_audio_masks(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
) -> Result<()> {
    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
    let devs = rt.block_on(mux.list_devices())?;
    let usb_dev = devs
        .into_iter()
        .find(|d| d.connection_type == ConnectionType::Usb)
        .ok_or_else(|| anyhow::anyhow!("No USB iPhone detected via usbmuxd."))?;
    let report = rt.block_on(probe_coredevice_audio_bitmasks_usb(
        &config.usbmuxd_addr,
        &usb_dev.udid,
        usb_dev.device_id,
    ))?;
    println!("=== CoreDevice DisplayService get_media_support_info ===");
    println!("{}", report.support_info);
    println!("=== PoC-A02 Audio Bitmask Probe Results ===");
    println!(
        "{:<26} {:<10} {:<5} {:<6} {:<5} {:<5} {:<9} {:<10} {:<10} HEAD/ERR",
        "TRIAL", "MASK", "OK", "TX_PT", "MODE", "SRTP", "RTP/RTCP", "OBS_PT/DT", "LEN"
    );
    for t in &report.trials {
        let pt_dt = format!(
            "{}/{}",
            t.observed_pt
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            t.observed_ts_delta
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into())
        );
        let len_s = if t.packets_captured > 0 {
            format!("{}..{}", t.min_payload_len, t.max_payload_len)
        } else {
            "-".into()
        };
        let tail = if let Some(ref e) = t.start_error {
            format!("ERR: {e}")
        } else {
            t.first_payload_hex.clone()
        };
        println!(
            "{:<26} 0x{:08X} {:<5} {:<6} {:<5} {:<5} {:<9} {:<10} {:<10} {}",
            t.label,
            t.mask,
            t.start_ok,
            t.tx_payload_type
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            t.audio_stream_mode
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            t.srtp_cipher_suite
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            format!("{}/{}", t.packets_captured, t.rtcp_captured),
            pt_dt,
            len_s,
            tail
        );
        if t.start_ok && !t.stream_config_summary.is_empty() {
            println!("    streamConfig: {}", t.stream_config_summary);
        }
        if t.start_ok && !t.answer_summary.is_empty() {
            println!("    startResp:    {}", t.answer_summary);
        }
    }
    Ok(())
}

pub(crate) fn run_probe_video_caps(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    capture_ms: u64,
) -> Result<()> {
    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
    let devs = rt.block_on(mux.list_devices())?;
    let usb_dev = devs
        .into_iter()
        .find(|d| d.connection_type == ConnectionType::Usb)
        .ok_or_else(|| anyhow::anyhow!("No USB iPhone detected via usbmuxd."))?;

    println!("Phase 02 Lab Probe: CoreDevice DisplayService Video FPS & Capability Research");
    println!("{}", "=".repeat(110));
    let report = rt.block_on(probe_coredevice_video_fps_usb(
        &config.usbmuxd_addr,
        &usb_dev.udid,
        usb_dev.device_id,
        Some(capture_ms),
    ))?;
    println!("get_media_support_info():");
    println!("  {}", report.support_info);
    println!("{}", "-".repeat(110));
    println!(
        "{:<24} {:<5} {:<5} {:<11} {:<9} {:<6} {:<8} {:<10} {:<10} Top ts_deltas / Error",
        "Trial", "OK", "NegF", "WxH", "MaxBR", "Frms", "ObsFPS", "MedDT/FPS", "Kbps",
    );
    println!("{}", "-".repeat(110));
    for t in &report.trials {
        let neg_f = t
            .negotiated_framerate
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".into());
        let wxh = match (t.custom_width, t.custom_height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => "-".into(),
        };
        let max_br = t
            .tx_max_bitrate
            .map(|v| format!("{}k", v / 1000))
            .unwrap_or_else(|| "-".into());
        let dt_fps = match (t.median_ts_delta, t.ts_derived_fps) {
            (Some(d), Some(f)) => format!("{d}/{f:.1}"),
            _ => "-".into(),
        };
        let tail = if let Some(ref e) = t.start_error {
            format!("ERR: {e}")
        } else {
            t.top_ts_deltas.clone()
        };
        println!(
            "{:<24} {:<5} {:<5} {:<11} {:<9} {:<6} {:<8.1} {:<10} {:<10} {}",
            t.label,
            t.start_ok,
            neg_f,
            wxh,
            max_br,
            t.video_frames,
            t.observed_frame_fps,
            dt_fps,
            t.bitrate_kbps,
            tail
        );
        if t.start_ok && !t.stream_config_summary.is_empty() {
            println!("    streamConfig: {}", t.stream_config_summary);
        }
        if t.start_ok && !t.answer_summary.is_empty() {
            println!("    answerResp:   {}", t.answer_summary);
        }
        if t.start_ok && !t.answer_blob_hex.is_empty() {
            println!("    answerBlobHex: {}", t.answer_blob_hex);
        }
    }
    Ok(())
}

fn print_diagnostic_report(report: &DiagnosticReport) {
    println!(
        "Mirra Auto-Diagnostics Report ({} / {})",
        report.os, report.arch
    );
    println!("{}", "=".repeat(96));
    for check in &report.checks {
        println!(
            "[{:<4}] {:<5} {:<36} ({:>3}ms)  {}",
            check.status, check.code, check.title, check.duration_ms, check.summary
        );
        if let Some(details) = &check.details {
            println!("             Details: {details}");
        }
        if let Some(rem) = &check.remediation {
            println!("             Fix    : {rem}");
        }
    }
    println!("{}", "=".repeat(96));
    println!(
        "Summary: {} PASS | {} WARN | {} FAIL | {} SKIP",
        report.count_by_status(CheckStatus::Pass),
        report.count_by_status(CheckStatus::Warn),
        report.count_by_status(CheckStatus::Fail),
        report.count_by_status(CheckStatus::Skipped),
    );
}
