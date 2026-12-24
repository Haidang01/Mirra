//! Production lock-free SPSC Windows WASAPI (via `cpal`) audio output engine.
//!
//! Real-time callback guarantees:
//! - ZERO mutex locks, ZERO heap allocations, ZERO logging inside the audio device callback.
//! - Wait-free single-producer single-consumer (SPSC) power-of-two ring buffer (`AtomicUsize`).
//! - Producer-side sample-rate conversion (linear interpolation) and channel mapping (1ch/2ch/Nch).
//! - Smooth per-sample gain ramping on volume/mute transitions to eliminate pops/clicks.
//! - Supports `F32`, `I16`, and `U16` WASAPI shared output formats cleanly.
//! - Endpoint failures stay completely isolated from video rendering and HID input.

mod resampler;
mod ring_buffer;
mod wasapi;

pub use ring_buffer::convert_and_resample_f32_interleaved;
pub use wasapi::AudioOutput;

use cpal::traits::{DeviceTrait, HostTrait};

/// Configuration for opening a Windows WASAPI shared audio output endpoint.
#[derive(Debug, Clone)]
pub struct AudioOutputConfig {
    /// Explicit output device name, or `None` to follow the system default output device.
    pub device_name: Option<String>,
    /// Maximum buffered audio cushion in milliseconds before dropping oldest samples.
    pub max_buffer_ms: u32,
    /// Startup / post-underrun pre-roll cushion in milliseconds before releasing decoded PCM to
    /// speakers (prevents startup clicks and cascading underruns). `0` disables pre-roll.
    pub preroll_ms: u32,
    /// Soft steady-state target occupancy (ms) maintained via smooth PI micro-resampling.
    /// When `None`, defaults to `preroll_ms.max(35)`.
    pub target_buffer_ms: Option<f32>,
    /// When `true` (e.g. Wi-Fi CdTunnel), always wait for full `preroll_ms` after any underrun
    /// instead of half-preroll soft recovery, preventing burst-induced crackle oscillation.
    pub strict_full_reprime: bool,
}

impl Default for AudioOutputConfig {
    fn default() -> Self {
        Self {
            device_name: None,
            max_buffer_ms: 180,
            preroll_ms: 35,
            target_buffer_ms: None,
            strict_full_reprime: false,
        }
    }
}

/// Point-in-time audio endpoint diagnostics snapshot.
#[derive(Debug, Clone)]
pub struct AudioStats {
    pub backend: String,
    pub device_name: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub occupancy_ms: f32,
    pub underruns: u64,
    pub overruns: u64,
    pub muted: bool,
    pub volume: f32,
}

/// Enumerates currently available Windows audio output device names without opening any stream.
pub fn list_audio_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices.filter_map(|d| d.name().ok()).collect()
}
