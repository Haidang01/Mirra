//! Live audio control channel bridging Control Hub / CLI settings with the real-time
//! CoreDevice Native Audio pipeline without blocking video rendering or HID input.

use crate::config::MirraConfig;
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioControlState {
    /// Master toggle for CoreDevice System Audio (iPhone -> PC).
    pub enabled: bool,
    /// Output volume `0.0..=1.0`.
    pub volume: f32,
    /// Instant click-free mute toggle.
    pub muted: bool,
    /// Explicit Windows WASAPI output device name, or `None` for the system default output device.
    pub device_name: Option<String>,
    /// Automatically lower iPhone physical speaker volume to 0% (via HID `VolumeDown`)
    /// when CoreDevice PC audio is active, avoiding dual-speaker echo.
    pub auto_mute_iphone_on_connect: bool,
}

impl Default for AudioControlState {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: 0.90,
            muted: false,
            device_name: None,
            auto_mute_iphone_on_connect: true,
        }
    }
}

impl AudioControlState {
    pub fn from_config(cfg: &MirraConfig) -> Self {
        Self {
            enabled: cfg.enable_audio,
            volume: cfg.audio_volume.clamp(0.0, 1.0),
            muted: cfg.audio_muted,
            device_name: cfg.audio_output_device.clone(),
            auto_mute_iphone_on_connect: cfg.auto_mute_iphone_on_connect,
        }
    }
}

/// Cloneable, lock-free live handle for adjusting system audio settings while mirroring.
#[derive(Clone, Debug)]
pub struct LiveAudioController {
    tx: watch::Sender<AudioControlState>,
}

impl LiveAudioController {
    pub fn new(initial: AudioControlState) -> Self {
        let (tx, _rx) = watch::channel(initial);
        Self { tx }
    }

    pub fn from_config(cfg: &MirraConfig) -> Self {
        Self::new(AudioControlState::from_config(cfg))
    }

    pub fn snapshot(&self) -> AudioControlState {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<AudioControlState> {
        self.tx.subscribe()
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.tx.send_modify(|s| s.enabled = enabled);
    }

    pub fn set_volume(&self, volume: f32) {
        let clamped = volume.clamp(0.0, 1.0);
        self.tx.send_modify(|s| s.volume = clamped);
    }

    pub fn set_muted(&self, muted: bool) {
        self.tx.send_modify(|s| s.muted = muted);
    }

    pub fn set_device(&self, device_name: Option<String>) {
        self.tx.send_modify(|s| s.device_name = device_name);
    }

    pub fn set_auto_mute_iphone_on_connect(&self, auto_mute: bool) {
        self.tx
            .send_modify(|s| s.auto_mute_iphone_on_connect = auto_mute);
    }

    pub fn apply_config(&self, cfg: &MirraConfig) {
        let next = AudioControlState::from_config(cfg);
        self.tx.send_if_modified(|s| {
            if *s != next {
                *s = next;
                true
            } else {
                false
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_audio_controller_notifies_subscribers_and_clamps_volume() {
        let ctrl = LiveAudioController::new(AudioControlState::default());
        let mut rx = ctrl.subscribe();

        ctrl.set_volume(1.75);
        assert!(rx.has_changed().unwrap());
        assert!((rx.borrow_and_update().volume - 1.0).abs() < 1e-6);

        ctrl.set_muted(true);
        assert!(rx.borrow_and_update().muted);

        ctrl.set_device(Some("Headphones (USB)".into()));
        assert_eq!(
            rx.borrow_and_update().device_name.as_deref(),
            Some("Headphones (USB)")
        );

        ctrl.set_enabled(false);
        assert!(!rx.borrow_and_update().enabled);

        ctrl.set_auto_mute_iphone_on_connect(false);
        assert!(!rx.borrow_and_update().auto_mute_iphone_on_connect);
    }
}
