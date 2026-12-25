mod audio_sink;
mod bitstream;
mod h264_sps;
mod pairing_store;
mod video_handler;

pub use audio_sink::airplay_aac_eld_asc;
pub use bitstream::{
    avcc_to_annex_b, derive_mirror_aes_key_iv, parse_avcc_sps_pps, parse_hvcc_vps_sps_pps,
};

use audio_sink::{MirraAirPlayAudioHandler, SilentAudioHandler};
use bitstream::parse_mac_bytes;
use mirra_core::{
    AirPlayStatus, AudioControlState, LiveAudioController, MirraError, Result, TelemetryTracker,
    VideoFrame,
};
use pairing_store::FilePairingStore;
use sha2::{Digest, Sha512};
use shairplay::{AudioHandler, RaopServer};
use std::sync::atomic::AtomicU32;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;
use tracing::info;
use video_handler::MirraAirPlayVideoHandler;

#[derive(Debug, Clone)]
pub struct AirPlayConfig {
    pub display_name: String,
    pub device_id: String,
    pub rtsp_port: u16,
    pub mirror_port: u16,
    /// Target mirroring FPS advertised in AirPlay 2 `GET /info` (`maxFPS` & `refreshRate`).
    pub target_fps: u32,
    /// Enables AirPlay PCM audio output via lock-free WASAPI engine (default `true`;
    /// live toggle, mute, volume, and output device switching are driven by `LiveAudioController`).
    pub enable_audio: bool,
}

fn default_host_airplay_mac() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "mirra-host".to_string());
    let mut h = Sha512::new();
    h.update(b"Mirra-AirPlay-Local-MAC-v1:");
    h.update(host.as_bytes());
    let digest = h.finalize();
    // Locally administered unicast MAC (bit 1 = 1, bit 0 = 0)
    let b0 = (digest[0] & 0xFC) | 0x02;
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b0, digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

impl Default for AirPlayConfig {
    fn default() -> Self {
        Self {
            display_name: "Mirra".to_string(),
            device_id: default_host_airplay_mac(),
            rtsp_port: 7000,
            mirror_port: 7100,
            target_fps: 60,
            enable_audio: true,
        }
    }
}

/// Full AirPlay Screen Mirroring Receiver (Zero Developer Mode required).
///
/// Uses pure-Rust `shairplay` (with `video` + `fairplay` + `ap2` features) for:
/// - Complete iOS 17–27+ mDNS `_airplay._tcp` & `_raop._tcp` discovery (`pk`, `pi`, `features`, `flags`, `srcvers`)
/// - Full Ed25519 / X25519 pairing + FairPlay v3 (`/fp-setup`) + AES-128-CTR stream decryption
/// - Hardware-accelerated Windows Media Foundation H.264 / HEVC NV12 decoding onto Mirra's GPU pipeline
pub struct AirPlayReceiver {
    config: AirPlayConfig,
    frame_tx: Option<watch::Sender<Option<VideoFrame>>>,
    telemetry: Option<TelemetryTracker>,
    audio_ctrl: Option<LiveAudioController>,
    status: watch::Sender<AirPlayStatus>,
    lookups: watch::Sender<Option<Instant>>,
}

impl AirPlayReceiver {
    pub fn new(config: AirPlayConfig) -> Self {
        Self {
            config,
            frame_tx: None,
            telemetry: None,
            audio_ctrl: None,
            status: watch::Sender::default(),
            lookups: watch::Sender::default(),
        }
    }

    pub fn with_video_sink(
        mut self,
        frame_tx: watch::Sender<Option<VideoFrame>>,
        telemetry: TelemetryTracker,
    ) -> Self {
        self.frame_tx = Some(frame_tx);
        self.telemetry = Some(telemetry);
        self
    }

    pub fn with_audio_controller(mut self, ctrl: LiveAudioController) -> Self {
        self.audio_ctrl = Some(ctrl);
        self
    }

    /// Follows the connection and the PIN that a new phone has to enter.
    pub fn status(&self) -> watch::Receiver<AirPlayStatus> {
        self.status.subscribe()
    }

    /// Follows when a phone last looked this PC up, as an iPhone does when it opens the Screen
    /// Mirroring list.
    pub fn lookups(&self) -> watch::Receiver<Option<Instant>> {
        self.lookups.subscribe()
    }

    pub async fn run(self, mut shutdown: watch::Receiver<bool>) -> Result<()> {
        let mac = parse_mac_bytes(&self.config.device_id);
        let audio_handler: Arc<dyn AudioHandler> =
            if self.config.enable_audio || self.audio_ctrl.is_some() {
                let ctrl = self.audio_ctrl.unwrap_or_else(|| {
                    LiveAudioController::new(AudioControlState {
                        enabled: self.config.enable_audio,
                        ..Default::default()
                    })
                });
                Arc::new(MirraAirPlayAudioHandler {
                    telemetry: self.telemetry.clone(),
                    audio_ctrl: ctrl,
                    airplay_gain_bits: Arc::new(AtomicU32::new(1.0_f32.to_bits())),
                    lookups: self.lookups,
                })
            } else {
                Arc::new(SilentAudioHandler {
                    lookups: self.lookups,
                })
            };
        if let Some(tel) = &self.telemetry {
            tel.set_requested_fps(self.config.target_fps);
            if self.config.target_fps > 60 {
                tel.set_negotiated_fps(
                    Some(60),
                    Some(format!(
                        "Fallback {} -> 60 FPS: iOS AirPlay Mirroring encoder giới hạn ở 60 FPS",
                        self.config.target_fps
                    )),
                );
            } else {
                tel.set_negotiated_fps(Some(self.config.target_fps), None);
            }
        }
        let video_handler = Arc::new(MirraAirPlayVideoHandler {
            frame_tx: self.frame_tx,
            telemetry: self.telemetry,
            status: self.status.clone(),
            sessions: Arc::default(),
        });
        let status = self.status;

        let mut server = RaopServer::builder()
            .name(&self.config.display_name)
            .hwaddr(mac)
            .port(self.config.rtsp_port)
            .mirroring_fps(self.config.target_fps)
            .video_handler(video_handler)
            .pairing_store(Arc::new(FilePairingStore::open()))
            .screen_pin(move |pin| status.send_modify(|s| s.pin = pin.map(str::to_string)))
            .build(audio_handler)
            .map_err(|e| MirraError::Video(format!("AirPlay server init failed: {e}")))?;

        server
            .start()
            .await
            .map_err(|e| MirraError::Video(format!("AirPlay server start failed: {e}")))?;

        let svc = server.service_info();
        info!(
            "AirPlay receiver '{}' live on port {} (mDNS _airplay._tcp & _raop._tcp: {})",
            svc.airplay_name, svc.port, svc.raop_name
        );

        loop {
            if *shutdown.borrow() {
                break;
            }
            if shutdown.changed().await.is_err() {
                break;
            }
        }

        info!(
            "Stopping AirPlay receiver '{}'...",
            self.config.display_name
        );
        server.stop().await;
        Ok(())
    }
}
