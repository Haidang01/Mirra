#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
mod after_drop;
mod app_looks;
mod cmd_connect;
mod cmd_probe;
mod cmd_setup;
mod firewall;
mod gui_backend;
mod hotswap;
mod logging;
mod phone_trust;
mod session_plan;
mod session_recovery;
#[cfg(target_os = "windows")]
mod single_instance;
mod toasts;
mod updates;
mod wifi_share;

use crate::cmd_connect::{run_airplay, run_bluetooth_check, run_demo_session, run_device_mirror};
use crate::cmd_probe::{
    run_doctor, run_inspect, run_probe_audio_masks, run_probe_stream, run_probe_video_caps,
    ProbeStreamOptions,
};
use crate::cmd_setup::{run_ddi_mount, run_devices, run_wifi_forget, run_wifi_pair};
use crate::gui_backend::CliHubCallbacks;
use crate::logging::{show_windows_startup_error_dialog, GuiLogMakeWriter};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use mirra_core::{ConnectionType, MirraConfig, VideoBackendPreference};
use mirra_ios::{discover_all_devices, CoreDeviceNegotiatorMode, CoreDeviceNegotiatorPreference};
use mirra_tui::{run_tui_dashboard, TuiAction};
use mirra_window::run_control_hub_app;
use std::sync::Arc;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "mirra",
    version,
    about = "Open-source, local-only, low-latency GUI/CLI/TUI desktop controller for non-jailbroken iPhones."
)]
struct Cli {
    /// Increase log verbosity (`RUST_LOG` also supported)
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Copy, Clone, ValueEnum)]
enum VideoBackendArg {
    Auto,
    Airplay,
    Mjpeg,
    Mock,
}

impl From<VideoBackendArg> for VideoBackendPreference {
    fn from(v: VideoBackendArg) -> Self {
        match v {
            VideoBackendArg::Auto => VideoBackendPreference::Auto,
            VideoBackendArg::Airplay => VideoBackendPreference::Airplay,
            VideoBackendArg::Mjpeg => VideoBackendPreference::Mjpeg,
            VideoBackendArg::Mock => VideoBackendPreference::Mock,
        }
    }
}

#[derive(Debug, Copy, Clone, ValueEnum)]
enum NegotiatorModeArg {
    Auto,
    #[value(name = "2")]
    Mode2,
    #[value(name = "5")]
    Mode5,
    #[value(name = "7")]
    Mode7,
    #[value(name = "9")]
    Mode9,
}

impl From<NegotiatorModeArg> for CoreDeviceNegotiatorPreference {
    fn from(v: NegotiatorModeArg) -> Self {
        match v {
            NegotiatorModeArg::Auto => CoreDeviceNegotiatorPreference::Auto,
            NegotiatorModeArg::Mode2 => {
                CoreDeviceNegotiatorPreference::Fixed(CoreDeviceNegotiatorMode::Mode2HighBitrate)
            }
            NegotiatorModeArg::Mode5 => {
                CoreDeviceNegotiatorPreference::Fixed(CoreDeviceNegotiatorMode::Mode5Default)
            }
            NegotiatorModeArg::Mode7 => {
                CoreDeviceNegotiatorPreference::Fixed(CoreDeviceNegotiatorMode::Mode7UltraBitrate)
            }
            NegotiatorModeArg::Mode9 => {
                CoreDeviceNegotiatorPreference::Fixed(CoreDeviceNegotiatorMode::Mode9LowLatency)
            }
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Launch the Apple-style Desktop Control Hub GUI (default when double-clicking mirra.exe)
    Gui,

    /// Launch the interactive terminal TUI Dashboard
    Tui,

    /// Discover connected USB & Wi-Fi iOS devices
    Devices {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Run 8-layer connection auto-diagnostics (AMDS, usbmuxd, pairing, WDA, firewall, LAN, GPU/WMF)
    Doctor {
        /// Output machine-readable JSON (UDIDs and LAN IPs redacted by default)
        #[arg(long)]
        json: bool,

        /// Include raw unredacted UDIDs and local IP addresses in JSON output
        #[arg(long)]
        no_redact: bool,

        /// Attempt safe, interactive auto-fixes for fixable issues
        #[arg(long)]
        fix: bool,

        /// Auto-confirm all --fix actions without prompting
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Inspect live iPhone hardware, iOS version, Developer Mode, DDI, CoreDevice RSD & WDA bundles
    Inspect {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Mount your own copy of the Developer Disk Image (set MIRRA_DDI_LOCAL_DIR to its folder)
    DdiMount,

    /// One-time USB-assisted Wireless RemotePairing so you can unplug USB and mirror/control over Wi-Fi (Zero-WDA)
    WifiPair,

    /// Revoke and delete locally stored Wireless RemotePairing keys & metadata for a device UDID
    WifiForget {
        /// Device UDID to remove from local wireless pairing storage
        udid: String,
    },

    /// Verify Zero-WDA CoreDevice HEVC stream + WMF hardware decode live for a few seconds
    ProbeStream {
        /// Seconds to capture & decode frames
        #[arg(long, default_value_t = 5)]
        seconds: u64,

        /// Probe over Wi-Fi Zero-WDA CoreDevice instead of USB
        #[arg(long)]
        wifi: bool,

        /// Enable isolated First-Audible-Sound PoC (PT 101 AAC-ELD -> out-of-process FFmpeg -> WASAPI)
        #[arg(long)]
        poc_audio: bool,

        /// Optional WAV file path to save decoded stereo 48 kHz PCM when --poc-audio is enabled
        #[arg(long)]
        poc_audio_wav: Option<std::path::PathBuf>,

        /// Optional Matroska (.mkv) file path to save raw captured PT 101 AAC-ELD packets when --poc-audio is enabled
        #[arg(long)]
        poc_audio_mkv: Option<std::path::PathBuf>,

        /// Enable Production CoreDevice Native Audio Engine (Phase 3: pre-roll, drift trim, RTCP-SR A/V sync)
        #[arg(long)]
        prod_audio: bool,

        /// Audio volume 0.0..=1.0 for --prod-audio (default 0.85)
        #[arg(long, default_value_t = 0.85)]
        audio_volume: f32,

        /// Start muted for silent long-duration --prod-audio soak benchmarks
        #[arg(long)]
        audio_muted: bool,

        /// Explicit Windows WASAPI output device name for --prod-audio
        #[arg(long)]
        audio_device: Option<String>,

        /// Optional periodic progress report interval in seconds (e.g. 60 for 30-min soak tests)
        #[arg(long, default_value_t = 0)]
        progress_secs: u64,

        /// Requested target FPS (30, 60, or experimental 90 to verify fallback telemetry)
        #[arg(long, default_value_t = 60)]
        fps: u32,

        /// CoreDevice AVCMediaStreamNegotiatorMode override (auto, 2, 5, 7, 9)
        #[arg(long, value_enum, default_value = "auto")]
        negotiator_mode: NegotiatorModeArg,

        /// Output machine-readable Phase 05 TelemetrySnapshot JSON
        #[arg(long)]
        json: bool,
    },

    /// Lab PoC-A02: Probe CoreDevice DisplayService audioPayloads bitmask (0x5E7F) over USB to discover supported codecs
    ProbeAudioMasks,

    /// Phase 02 Lab Probe: Probe CoreDevice DisplayService video FPS negotiation & capabilities over USB
    ProbeVideoCaps {
        /// Capture duration per trial in milliseconds (default 2000ms)
        #[arg(long, default_value_t = 2000)]
        capture_ms: u64,
    },

    /// Connect to an iPhone over USB or Wi-Fi and open the GPU-accelerated control window
    #[command(alias = "mirror")]
    Connect {
        /// Target specific device UDID
        #[arg(long)]
        udid: Option<String>,

        /// Connect over Wi-Fi (omit IP to auto-discover paired Zero-WDA iPhone, or pass IP e.g. --wifi 192.168.1.50)
        #[arg(long, num_args = 0..=1, default_missing_value = "auto")]
        wifi: Option<String>,

        /// Custom WebDriverAgent HTTP URL (overrides auto port-forward)
        #[arg(long)]
        wda_url: Option<String>,

        /// Custom WDA MJPEG stream URL (overrides auto port-forward)
        #[arg(long)]
        mjpeg_url: Option<String>,

        /// Specific installed WDA runner bundle ID to auto-launch via XCUITest
        #[arg(long)]
        wda_bundle: Option<String>,

        /// Skip automatic WDA XCUITest launch (assume WDA is already running)
        #[arg(long)]
        no_auto_wda: bool,

        /// Preferred video backend
        #[arg(long, value_enum, default_value = "auto")]
        backend: VideoBackendArg,

        /// Target FPS for mirror/demo rendering
        #[arg(long, default_value_t = 60)]
        fps: u32,

        /// CoreDevice AVCMediaStreamNegotiatorMode override on USB (auto, 2, 5, 7, 9)
        #[arg(long, value_enum, default_value = "auto")]
        negotiator_mode: NegotiatorModeArg,

        /// Enable isolated First-Audible-Sound PoC (PT 101 AAC-ELD -> out-of-process FFmpeg -> WASAPI)
        #[arg(long)]
        poc_audio: bool,

        /// Control the iPhone over Bluetooth while mirroring with AirPlay (no iOS 27 or app needed).
        /// Pair this PC on the iPhone and turn on Settings > Accessibility > Zoom
        #[arg(long)]
        bluetooth: bool,
    },

    /// Check that this PC can control an iPhone over Bluetooth and measure the delay
    BluetoothCheck {
        /// How long to wait for the iPhone to connect
        #[arg(long, default_value_t = 60)]
        seconds: u64,
    },

    /// Launch an offline 60fps interactive Mock iPhone GPU mirror window (no physical iPhone required)
    Demo {
        /// Target FPS for the mock stream
        #[arg(long, default_value_t = 60)]
        fps: u32,
    },

    /// Run standalone local AirPlay Mirroring receiver (mDNS + RTSP control server)
    Airplay {
        /// Display name shown in iPhone Control Center -> Screen Mirroring
        #[arg(long, default_value = "Mirra")]
        name: String,

        /// RTSP control port
        #[arg(long, default_value_t = 7000)]
        rtsp_port: u16,

        /// Requested maxFPS / refreshRate advertised in AirPlay GET /info (default 60; experimental 90/120)
        #[arg(long, default_value_t = 60)]
        fps: u32,
    },
}

fn main() {
    if let Err(e) = run_app() {
        tracing::error!("Mirra exited with error: {e:#}");
        let loc = mirra_core::localize_error_str(&e.to_string());
        eprintln!("Lỗi {}", loc.cli_text());
        std::process::exit(1);
    }
}

fn run_app() -> Result<()> {
    // On Windows with `windows_subsystem = "windows"`:
    // - Double-clicking mirra.exe (no CLI args) opens the Desktop GUI cleanly with ZERO black CMD window.
    // - Running CLI commands from PowerShell/CMD (args present) attaches to the parent console so stdout/stderr work normally.
    #[cfg(target_os = "windows")]
    if std::env::args_os().len() > 1 {
        unsafe {
            let _ = windows::Win32::System::Console::AttachConsole(
                windows::Win32::System::Console::ATTACH_PARENT_PROCESS,
            );
        }
    }

    let cli = Cli::parse();

    let default_filter = if cli.verbose {
        "debug,wgpu=error,wgpu_hal=error,wgpu_core=error,naga=error"
    } else {
        "info,wgpu=error,wgpu_hal=error,wgpu_core=error,naga=error"
    };
    let log_writer = GuiLogMakeWriter::open_default();
    tracing_subscriber::fmt()
        .with_writer(log_writer)
        .with_ansi(false)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter)),
        )
        .with_target(false)
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to initialize Tokio runtime")?;

    let launched_from_cli = std::env::args_os().len() > 1;
    let config = MirraConfig::load_or_default();

    match cli.command.unwrap_or(Commands::Gui) {
        Commands::Gui => {
            #[cfg(target_os = "windows")]
            let _only_one = match single_instance::claim() {
                Some(claim) => claim,
                None => return Ok(()),
            };
            toasts::list_earlier_apps();
            updates::tidy_up();
            let callbacks = Arc::new(CliHubCallbacks::new(rt.handle().clone()));
            if let Err(e) = run_control_hub_app(config, callbacks.clone(), rt.handle().clone()) {
                let loc = mirra_core::localize_error(&e);
                let sanitized = mirra_diagnostics::redact_sensitive(&loc.cli_text());
                if !launched_from_cli {
                    show_windows_startup_error_dialog(&sanitized);
                }
                return Err(e.into());
            }
            if let Some(setup) = callbacks.chosen_update() {
                // The files of the program are free once it has ended.
                rt.shutdown_timeout(Duration::from_secs(3));
                if let Err(e) = updates::install(&setup) {
                    show_windows_startup_error_dialog(&format!("{e:#}"));
                    return Err(e);
                }
            }
            Ok(())
        }
        Commands::Tui => {
            let action = rt.block_on(run_tui_dashboard(&config))?;
            match action {
                TuiAction::Quit => Ok(()),
                TuiAction::LaunchDemo => run_demo_session(&rt, &config, config.target_fps),
                TuiAction::LaunchMirror(device) => run_device_mirror(
                    &rt,
                    &config,
                    Some(device),
                    None,
                    None,
                    None,
                    None,
                    false,
                    VideoBackendPreference::Auto,
                    CoreDeviceNegotiatorPreference::Auto,
                    false,
                    false,
                ),
            }
        }
        Commands::Devices { json } => run_devices(&rt, &config, json),
        Commands::Doctor {
            json,
            no_redact,
            fix,
            yes,
        } => run_doctor(&rt, &config, json, no_redact, fix, yes),
        Commands::Inspect { json } => run_inspect(&rt, &config, json),
        Commands::DdiMount => run_ddi_mount(&rt, &config),
        Commands::WifiPair => run_wifi_pair(&rt, &config),
        Commands::WifiForget { udid } => run_wifi_forget(&udid),
        Commands::ProbeStream {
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
            fps,
            negotiator_mode,
            json,
        } => run_probe_stream(
            &rt,
            &config,
            ProbeStreamOptions {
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
                requested_fps: fps,
                negotiator_mode: negotiator_mode.into(),
                json,
            },
        ),
        Commands::ProbeAudioMasks => run_probe_audio_masks(&rt, &config),
        Commands::ProbeVideoCaps { capture_ms } => run_probe_video_caps(&rt, &config, capture_ms),
        Commands::Connect {
            udid,
            wifi,
            wda_url,
            mjpeg_url,
            wda_bundle,
            no_auto_wda,
            backend,
            fps,
            negotiator_mode,
            poc_audio,
            bluetooth,
        } => {
            let mut cfg = config;
            cfg.target_fps = fps;
            // Bluetooth carries only the input, so the picture has to come from AirPlay.
            let pref = if bluetooth {
                VideoBackendPreference::Airplay
            } else {
                backend.into()
            };
            if pref == VideoBackendPreference::Mock {
                return run_demo_session(&rt, &cfg, fps);
            }

            let selected_device = if wifi.is_none() && wda_url.is_none() && !bluetooth {
                let devices = rt.block_on(discover_all_devices(
                    &cfg.usbmuxd_addr,
                    Duration::from_millis(900),
                ));
                if let Some(target_udid) = udid {
                    devices.into_iter().find(|d| d.udid == target_udid)
                } else {
                    // Prefer USB if plugged in, otherwise fall back to Ready Wi-Fi device
                    devices
                        .iter()
                        .find(|d| d.connection == ConnectionType::Usb)
                        .or_else(|| devices.first())
                        .cloned()
                }
            } else {
                None
            };

            run_device_mirror(
                &rt,
                &cfg,
                selected_device,
                wifi,
                wda_url,
                mjpeg_url,
                wda_bundle,
                no_auto_wda,
                pref,
                negotiator_mode.into(),
                poc_audio,
                bluetooth,
            )
        }
        Commands::BluetoothCheck { seconds } => run_bluetooth_check(&rt, seconds),
        Commands::Demo { fps } => run_demo_session(&rt, &config, fps),
        Commands::Airplay {
            name,
            rtsp_port,
            fps,
        } => run_airplay(&rt, &config, name, rtsp_port, fps),
    }
}
