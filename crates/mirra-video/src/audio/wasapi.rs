use super::resampler::{AudioDriftController, StatefulCubicResampler};
use super::ring_buffer::{ConsumerSmoothState, SpscAudioRing};
use super::{list_audio_output_devices, AudioOutputConfig, AudioStats};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SupportedStreamConfig};
use mirra_core::{MirraError, Result};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

struct ProducerDspState {
    resampler: StatefulCubicResampler,
    drift: AudioDriftController,
    scratch: Vec<f32>,
    base_target_ms: f32,
    underrun_bonus_ms: f32,
    max_adaptive_target_ms: f32,
    current_target_ms: f32,
    last_seen_underruns: u64,
    last_underrun_at: Option<Instant>,
    last_decay_at: Instant,
    last_push_at: Option<Instant>,
    bt_preroll_applied: bool,
}

impl ProducerDspState {
    fn new(base_target_ms: f32, max_buffer_ms: u32) -> Self {
        let base = base_target_ms.clamp(20.0, (max_buffer_ms as f32 * 0.65).max(25.0));
        let max_adapt = (base + 45.0).min((max_buffer_ms as f32) * 0.72).max(base);
        Self {
            resampler: StatefulCubicResampler::new(),
            drift: AudioDriftController::new(base),
            scratch: Vec::with_capacity(2048),
            base_target_ms: base,
            underrun_bonus_ms: 0.0,
            max_adaptive_target_ms: max_adapt,
            current_target_ms: base,
            last_seen_underruns: 0,
            last_underrun_at: None,
            last_decay_at: Instant::now(),
            last_push_at: None,
            bt_preroll_applied: false,
        }
    }
}

/// Low-latency Windows WASAPI shared audio output engine (lock-free callback + stateful cubic
/// resampler + PI drift controller + self-healing endpoint health signal).
///
/// The underlying `cpal::Stream` is hosted on a dedicated OS owner thread so WASAPI COM affinity
/// is respected and `AudioOutput` is safely `Send + Sync` without any `unsafe` impls.
pub struct AudioOutput {
    ring: Arc<SpscAudioRing>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stream_healthy: Arc<AtomicBool>,
    callback_frames: Arc<AtomicU32>,
    device_name: String,
    sample_rate_hz: u32,
    channels: u16,
    max_occupancy_samples: usize,
    dsp: Mutex<ProducerDspState>,
    stop_tx: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    owner_thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        if let Ok(mut tx_guard) = self.stop_tx.lock() {
            if let Some(tx) = tx_guard.take() {
                let _ = tx.send(());
            }
        }
        if let Ok(mut join_guard) = self.owner_thread.lock() {
            if let Some(handle) = join_guard.take() {
                let _ = handle.join();
            }
        }
    }
}

fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .and_then(|d| d.name().ok())
}

/// The device the sound should move to, if it is not the one that plays now: the chosen device
/// once it is there again, or the default device while the chosen one is missing or none is
/// chosen.
fn better_device(
    active: &str,
    chosen: Option<&str>,
    default: impl FnOnce() -> Option<String>,
    devices: impl FnOnce() -> Vec<String>,
) -> Option<String> {
    if let Some(chosen) = chosen {
        if active.eq_ignore_ascii_case(chosen) {
            return None;
        }
        if let Some(back) = devices()
            .into_iter()
            .find(|name| name.eq_ignore_ascii_case(chosen))
        {
            return Some(back);
        }
    }
    default().filter(|name| name != active)
}

struct OpenedAudioMeta {
    ring: Arc<SpscAudioRing>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stream_healthy: Arc<AtomicBool>,
    callback_frames: Arc<AtomicU32>,
    device_name: String,
    sample_rate_hz: u32,
    channels: u16,
    max_occupancy_samples: usize,
    target_ms: f32,
    max_buffer_ms: u32,
}

impl AudioOutput {
    pub fn open() -> Result<Self> {
        Self::open_with_config(AudioOutputConfig::default())
    }

    pub fn open_with_config(cfg: AudioOutputConfig) -> Result<Self> {
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<OpenedAudioMeta>>(1);
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();

        let owner = std::thread::Builder::new()
            .name("mirra-wasapi-owner".to_string())
            .spawn(move || {
                let opened = (|| -> Result<(OpenedAudioMeta, cpal::Stream)> {
                    let host = cpal::default_host();
                    let device = if let Some(ref target_name) = cfg.device_name {
                        host.output_devices()
                            .ok()
                            .and_then(|mut iter| {
                                iter.find(|d| {
                                    d.name()
                                        .map(|n| n.eq_ignore_ascii_case(target_name))
                                        .unwrap_or(false)
                                })
                            })
                            .or_else(|| host.default_output_device())
                    } else {
                        host.default_output_device()
                    }
                    .ok_or_else(|| MirraError::Video("No audio output device available".into()))?;

                    let device_name = device
                        .name()
                        .unwrap_or_else(|_| "Default Output".to_string());
                    let supported: SupportedStreamConfig = device
                        .default_output_config()
                        .map_err(|e| MirraError::Video(format!("audio config error: {e}")))?;

                    let sample_rate_hz = supported.sample_rate().0;
                    let channels = supported.channels();
                    let sample_format = supported.sample_format();
                    let max_ms = cfg.max_buffer_ms.clamp(30, 500);
                    let max_occupancy_samples =
                        ((sample_rate_hz as usize * max_ms as usize) / 1000).max(512)
                            * channels as usize;
                    let preroll_ms = cfg.preroll_ms.min(max_ms / 2);
                    let target_ms = cfg
                        .target_buffer_ms
                        .unwrap_or_else(|| (preroll_ms.max(25)) as f32)
                        .clamp(20.0, (max_ms as f32 * 0.6).max(25.0));
                    let preroll_samples = ((sample_rate_hz as usize * preroll_ms as usize) / 1000)
                        * channels as usize;
                    let ring = Arc::new(SpscAudioRing::with_format(
                        max_occupancy_samples * 2,
                        preroll_samples,
                        sample_rate_hz,
                        channels as usize,
                    ));
                    ring.set_strict_full_reprime(cfg.strict_full_reprime);
                    let volume_bits = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
                    let muted = Arc::new(AtomicBool::new(false));
                    let stream_healthy = Arc::new(AtomicBool::new(true));
                    let callback_frames = Arc::new(AtomicU32::new(0));

                    let stream_config: cpal::StreamConfig = supported.into();
                    let stream = match sample_format {
                        SampleFormat::F32 => build_f32_stream(
                            &device,
                            &stream_config,
                            Arc::clone(&ring),
                            Arc::clone(&volume_bits),
                            Arc::clone(&muted),
                            Arc::clone(&stream_healthy),
                            Arc::clone(&callback_frames),
                        )?,
                        SampleFormat::I16 => build_i16_stream(
                            &device,
                            &stream_config,
                            Arc::clone(&ring),
                            Arc::clone(&volume_bits),
                            Arc::clone(&muted),
                            Arc::clone(&stream_healthy),
                            Arc::clone(&callback_frames),
                        )?,
                        SampleFormat::U16 => build_u16_stream(
                            &device,
                            &stream_config,
                            Arc::clone(&ring),
                            Arc::clone(&volume_bits),
                            Arc::clone(&muted),
                            Arc::clone(&stream_healthy),
                            Arc::clone(&callback_frames),
                        )?,
                        other => {
                            return Err(MirraError::Video(format!(
                                "Unsupported WASAPI sample format: {other:?}"
                            )));
                        }
                    };

                    stream
                        .play()
                        .map_err(|e| MirraError::Video(format!("audio stream play: {e}")))?;
                    info!(
                        "WASAPI lock-free audio output active: '{}' ({}Hz, {}ch, {:?}, target={:.0}ms, cap={}ms)",
                        device_name, sample_rate_hz, channels, sample_format, target_ms, max_ms
                    );

                    Ok((
                        OpenedAudioMeta {
                            ring,
                            volume_bits,
                            muted,
                            stream_healthy,
                            callback_frames,
                            device_name,
                            sample_rate_hz,
                            channels,
                            max_occupancy_samples,
                            target_ms,
                            max_buffer_ms: max_ms,
                        },
                        stream,
                    ))
                })();

                match opened {
                    Ok((meta, stream)) => {
                        let active_device_name = meta.device_name.clone();
                        let health_watch = Arc::clone(&meta.stream_healthy);
                        let _ = init_tx.send(Ok(meta));
                        // Keep `stream` alive on its owning WASAPI thread until `AudioOutput` drops.
                        // Poll every 1.5s so that switching the default output, or the return of
                        // the chosen headphones, moves the sound there without restarting mirror.
                        loop {
                            match stop_rx.recv_timeout(Duration::from_millis(1500)) {
                                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                    break;
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                    if !health_watch.load(Ordering::Acquire) {
                                        continue;
                                    }
                                    if let Some(better) = better_device(
                                        &active_device_name,
                                        cfg.device_name.as_deref(),
                                        default_device_name,
                                        list_audio_output_devices,
                                    ) {
                                        info!(
                                            "The sound moves from '{active_device_name}' to '{better}'"
                                        );
                                        health_watch.store(false, Ordering::Release);
                                    }
                                }
                            }
                        }
                        drop(stream);
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                    }
                }
            })
            .map_err(|e| MirraError::Video(format!("spawn audio owner thread: {e}")))?;

        let meta = match init_rx.recv() {
            Ok(Ok(meta)) => meta,
            Ok(Err(err)) => {
                let _ = owner.join();
                return Err(err);
            }
            Err(_) => {
                let _ = owner.join();
                return Err(MirraError::Video(
                    "Audio owner thread exited unexpectedly during init".into(),
                ));
            }
        };

        let dsp = ProducerDspState::new(meta.target_ms, meta.max_buffer_ms);
        Ok(Self {
            ring: meta.ring,
            volume_bits: meta.volume_bits,
            muted: meta.muted,
            stream_healthy: meta.stream_healthy,
            callback_frames: meta.callback_frames,
            device_name: meta.device_name,
            sample_rate_hz: meta.sample_rate_hz,
            channels: meta.channels,
            max_occupancy_samples: meta.max_occupancy_samples,
            dsp: Mutex::new(dsp),
            stop_tx: std::sync::Mutex::new(Some(stop_tx)),
            owner_thread: std::sync::Mutex::new(Some(owner)),
        })
    }

    /// Returns `false` if the underlying WASAPI stream reported an endpoint error
    /// (e.g. headphones unplugged / device invalidated), allowing callers to reopen automatically.
    #[inline]
    pub fn is_healthy(&self) -> bool {
        self.stream_healthy.load(Ordering::Acquire)
    }

    /// Current adaptive steady-state buffer target in milliseconds.
    pub fn target_occupancy_ms(&self) -> f32 {
        self.dsp.lock().map(|g| g.drift.target_ms()).unwrap_or(35.0)
    }

    /// Dynamically updates the steady-state audio target buffer (ms) driven by the
    /// Adaptive Intelligence Engine. Preserves any active underrun bonus floor so adaptive
    /// updates never clobber recent underrun protection.
    pub fn set_adaptive_target_ms(&self, target_ms: f32) {
        if let Ok(mut dsp) = self.dsp.lock() {
            let cap_ms = (self.max_occupancy_samples as f32 * 1000.0)
                / (self.sample_rate_hz.max(1) as f32 * self.channels.max(1) as f32);
            let clamped = target_ms.clamp(20.0, (cap_ms * 0.65).max(25.0));
            let max_adapt = (clamped + 45.0).min(cap_ms * 0.72).max(clamped);
            let effective = (clamped + dsp.underrun_bonus_ms).min(max_adapt);
            if (clamped - dsp.base_target_ms).abs() < 1.0
                && (effective - dsp.current_target_ms).abs() < 1.0
            {
                return;
            }
            dsp.base_target_ms = clamped;
            dsp.max_adaptive_target_ms = max_adapt;
            dsp.current_target_ms = effective;
            dsp.drift.set_target_ms(effective);
            let new_preroll = ((self.sample_rate_hz as f32 * effective) / 1000.0) as usize
                * self.channels as usize;
            self.ring.set_preroll_samples(new_preroll);
        }
    }

    pub fn reprime_events(&self) -> u64 {
        self.ring.reprime_events()
    }

    /// Current smooth PI drift-compensation rate adjustment in parts-per-million.
    pub fn drift_rate_ppm(&self) -> f32 {
        self.dsp
            .lock()
            .map(|g| g.drift.current_drift_ppm())
            .unwrap_or(0.0)
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Converts AirPlay dB volume (`0.0 = max`, `-144.0 = mute`) into linear gain `0.0..=1.0`.
    pub fn set_volume_db(&self, db: f32) {
        if db <= -140.0 {
            self.set_volume(0.0);
        } else {
            let linear = 10.0_f32.powf(db.clamp(-60.0, 0.0) / 20.0);
            self.set_volume(linear);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn flush(&self) {
        self.ring.request_flush();
        if let Ok(mut dsp) = self.dsp.lock() {
            dsp.resampler.reset();
            dsp.drift.reset();
        }
    }

    /// Pushes interleaved `f32` PCM samples from any source rate/channel layout into the lock-free
    /// ring, applying phase-continuous cubic resampling, smooth PI drift control, and adaptive
    /// jitter-cushion tuning with zero steady-state heap allocations.
    pub fn push_pcm_f32(&self, samples: &[f32], src_rate_hz: u32, src_channels: usize) {
        if samples.is_empty() || src_rate_hz == 0 || src_channels == 0 {
            return;
        }
        let now = Instant::now();
        let occ_ms = self.current_occupancy_ms();
        let underruns_now = self.ring.underruns();

        let mut dsp = match self.dsp.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        // Ensure Bluetooth / large-period WASAPI drivers get at least `2 * period + 10 ms` cushion.
        if !dsp.bt_preroll_applied {
            let cb_frames = self.callback_frames.load(Ordering::Acquire);
            if cb_frames > 0 {
                dsp.bt_preroll_applied = true;
                let cb_period_ms = (cb_frames as f32 * 1000.0) / self.sample_rate_hz.max(1) as f32;
                let min_safe_ms = (cb_period_ms * 2.0 + 10.0).min(dsp.max_adaptive_target_ms);
                if min_safe_ms > dsp.current_target_ms + 2.0 {
                    dsp.base_target_ms = dsp.base_target_ms.max(min_safe_ms);
                    dsp.current_target_ms = dsp.current_target_ms.max(min_safe_ms);
                    let target_now = dsp.current_target_ms;
                    dsp.drift.set_target_ms(target_now);
                    let new_preroll = ((self.sample_rate_hz as f32 * target_now) / 1000.0) as usize
                        * self.channels as usize;
                    self.ring.set_preroll_samples(new_preroll);
                }
            }
        }

        // Adaptive jitter cushion: bump `underrun_bonus_ms` +10 ms on underrun (bounded), and
        // gently relax -5 ms after every 30s of zero-underrun stability.
        if underruns_now > dsp.last_seen_underruns {
            dsp.last_seen_underruns = underruns_now;
            dsp.last_underrun_at = Some(now);
            dsp.last_decay_at = now;
            dsp.underrun_bonus_ms = (dsp.underrun_bonus_ms + 10.0).min(45.0);
            let next_target =
                (dsp.base_target_ms + dsp.underrun_bonus_ms).min(dsp.max_adaptive_target_ms);
            if (next_target - dsp.current_target_ms).abs() > 0.5 {
                dsp.current_target_ms = next_target;
                dsp.drift.set_target_ms(next_target);
                let new_preroll = ((self.sample_rate_hz as f32 * next_target) / 1000.0) as usize
                    * self.channels as usize;
                self.ring.set_preroll_samples(new_preroll);
            }
        } else if dsp.underrun_bonus_ms > 0.0
            && now.saturating_duration_since(dsp.last_decay_at) >= Duration::from_secs(30)
            && dsp
                .last_underrun_at
                .map(|t| now.saturating_duration_since(t) >= Duration::from_secs(30))
                .unwrap_or(true)
        {
            dsp.last_decay_at = now;
            dsp.underrun_bonus_ms = (dsp.underrun_bonus_ms - 5.0).max(0.0);
            let next_target =
                (dsp.base_target_ms + dsp.underrun_bonus_ms).min(dsp.max_adaptive_target_ms);
            dsp.current_target_ms = next_target;
            dsp.drift.set_target_ms(next_target);
            let new_preroll = ((self.sample_rate_hz as f32 * next_target) / 1000.0) as usize
                * self.channels as usize;
            self.ring.set_preroll_samples(new_preroll);
        }

        let dt_secs = dsp
            .last_push_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or_else(|| (samples.len() / src_channels) as f64 / src_rate_hz as f64);
        dsp.last_push_at = Some(now);

        let rate_scale = dsp.drift.update(occ_ms, dt_secs);

        let needs_dsp = src_rate_hz != self.sample_rate_hz
            || src_channels != self.channels as usize
            || (rate_scale - 1.0).abs() >= 1e-6;

        if !needs_dsp {
            // Keep resampler history primed in zero-cost identity mode so engaging smooth drift
            // later has zero phase discontinuity.
            let ProducerDspState {
                ref mut resampler,
                ref mut scratch,
                ..
            } = *dsp;
            resampler.process(
                samples,
                src_rate_hz,
                src_channels,
                self.sample_rate_hz,
                self.channels as usize,
                1.0,
                scratch,
            );
            self.ring.push_slice(scratch, self.max_occupancy_samples);
            return;
        }

        let ProducerDspState {
            ref mut resampler,
            ref mut scratch,
            ..
        } = *dsp;
        resampler.process(
            samples,
            src_rate_hz,
            src_channels,
            self.sample_rate_hz,
            self.channels as usize,
            rate_scale,
            scratch,
        );
        self.ring.push_slice(scratch, self.max_occupancy_samples);
    }

    #[inline]
    fn current_occupancy_ms(&self) -> f32 {
        let frames_buffered = self.ring.len() as f32 / self.channels.max(1) as f32;
        (frames_buffered / self.sample_rate_hz.max(1) as f32) * 1000.0
    }

    /// Backwards-compatible helper: pushes interleaved 16-bit signed PCM stereo 44.1 kHz samples.
    pub fn push_pcm_i16(&self, samples: &[i16]) {
        let converted: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        self.push_pcm_f32(&converted, 44_100, 2);
    }

    pub fn stats(&self) -> AudioStats {
        let frames_buffered = self.ring.len() as f32 / self.channels.max(1) as f32;
        let occupancy_ms = (frames_buffered / self.sample_rate_hz.max(1) as f32) * 1000.0;
        AudioStats {
            backend: "WASAPI Shared (cpal SPSC)".to_string(),
            device_name: self.device_name.clone(),
            sample_rate_hz: self.sample_rate_hz,
            channels: self.channels,
            occupancy_ms,
            underruns: self.ring.underruns(),
            overruns: self.ring.overruns(),
            muted: self.muted.load(Ordering::Relaxed),
            volume: f32::from_bits(self.volume_bits.load(Ordering::Relaxed)),
        }
    }
}

fn target_gain(volume_bits: &AtomicU32, muted: &AtomicBool) -> f32 {
    if muted.load(Ordering::Relaxed) {
        0.0
    } else {
        f32::from_bits(volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }
}

fn build_f32_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<SpscAudioRing>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stream_healthy: Arc<AtomicBool>,
    callback_frames: Arc<AtomicU32>,
) -> Result<cpal::Stream> {
    let ch = (config.channels as usize).max(1);
    let mut smooth = ConsumerSmoothState::with_sample_rate(ch, config.sample_rate.0);
    let mut mmcss: Option<MmcssProAudioGuard> = None;
    device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                if mmcss.is_none() {
                    // Register MMCSS "Pro Audio" on the ACTUAL real-time cpal audio callback thread!
                    mmcss = Some(MmcssProAudioGuard::enter());
                    callback_frames.store((data.len() / ch) as u32, Ordering::Release);
                }
                let g = target_gain(&volume_bits, &muted);
                ring.pop_with_smooth(data, g, &mut smooth);
            },
            move |err| {
                stream_healthy.store(false, Ordering::Release);
                warn!("WASAPI f32 audio stream error: {err}");
            },
            None,
        )
        .map_err(|e| MirraError::Video(format!("build_output_stream(f32): {e}")))
}

fn build_i16_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<SpscAudioRing>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stream_healthy: Arc<AtomicBool>,
    callback_frames: Arc<AtomicU32>,
) -> Result<cpal::Stream> {
    let ch = (config.channels as usize).max(1);
    let mut smooth = ConsumerSmoothState::with_sample_rate(ch, config.sample_rate.0);
    // Align scratch buffer to whole frames so 5.1 (6ch) endpoints never split a frame mid-chunk!
    let scratch_len = ((4096 / ch) * ch).max(ch);
    let mut scratch = vec![0.0_f32; scratch_len];
    let mut mmcss: Option<MmcssProAudioGuard> = None;
    device
        .build_output_stream(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                if mmcss.is_none() {
                    mmcss = Some(MmcssProAudioGuard::enter());
                    callback_frames.store((data.len() / ch) as u32, Ordering::Release);
                }
                let g = target_gain(&volume_bits, &muted);
                let mut offset = 0;
                while offset < data.len() {
                    let chunk = (data.len() - offset).min(scratch.len());
                    ring.pop_with_smooth(&mut scratch[..chunk], g, &mut smooth);
                    for i in 0..chunk {
                        data[offset + i] = (scratch[i] * 32767.0).round() as i16;
                    }
                    offset += chunk;
                }
            },
            move |err| {
                stream_healthy.store(false, Ordering::Release);
                warn!("WASAPI i16 audio stream error: {err}");
            },
            None,
        )
        .map_err(|e| MirraError::Video(format!("build_output_stream(i16): {e}")))
}

fn build_u16_stream(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<SpscAudioRing>,
    volume_bits: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stream_healthy: Arc<AtomicBool>,
    callback_frames: Arc<AtomicU32>,
) -> Result<cpal::Stream> {
    let ch = (config.channels as usize).max(1);
    let mut smooth = ConsumerSmoothState::with_sample_rate(ch, config.sample_rate.0);
    let scratch_len = ((4096 / ch) * ch).max(ch);
    let mut scratch = vec![0.0_f32; scratch_len];
    let mut mmcss: Option<MmcssProAudioGuard> = None;
    device
        .build_output_stream(
            config,
            move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                if mmcss.is_none() {
                    mmcss = Some(MmcssProAudioGuard::enter());
                    callback_frames.store((data.len() / ch) as u32, Ordering::Release);
                }
                let g = target_gain(&volume_bits, &muted);
                let mut offset = 0;
                while offset < data.len() {
                    let chunk = (data.len() - offset).min(scratch.len());
                    ring.pop_with_smooth(&mut scratch[..chunk], g, &mut smooth);
                    for i in 0..chunk {
                        data[offset + i] = ((scratch[i] * 0.5 + 0.5) * 65535.0).round() as u16;
                    }
                    offset += chunk;
                }
            },
            move |err| {
                stream_healthy.store(false, Ordering::Release);
                warn!("WASAPI u16 audio stream error: {err}");
            },
            None,
        )
        .map_err(|e| MirraError::Video(format!("build_output_stream(u16): {e}")))
}

/// Dynamically registers the actual real-time WASAPI audio render thread with Windows MMCSS
/// `"Pro Audio"` via `avrt.dll` loaded strictly from `System32` (ZERO direct PE DLL import),
/// and releases both the MMCSS handle and the `HMODULE` refcount cleanly on Drop.
struct MmcssProAudioGuard {
    #[cfg(target_os = "windows")]
    module: windows::Win32::Foundation::HMODULE,
    #[cfg(target_os = "windows")]
    handle: *mut std::ffi::c_void,
    #[cfg(target_os = "windows")]
    revert_fn: Option<unsafe extern "system" fn(*mut std::ffi::c_void) -> i32>,
}

// SAFETY: `MmcssProAudioGuard` is constructed lazily on the audio callback thread and dropped
// once when the stream closes; both `AvRevertMmThreadCharacteristics` and `FreeLibrary` are safe.
unsafe impl Send for MmcssProAudioGuard {}

impl MmcssProAudioGuard {
    fn enter() -> Self {
        #[cfg(target_os = "windows")]
        {
            use std::ffi::c_void;
            use windows::core::{PCSTR, PCWSTR};
            use windows::Win32::Foundation::{FreeLibrary, HMODULE};
            use windows::Win32::System::LibraryLoader::{
                GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
            };
            type FnAvSetMmThreadCharacteristicsW =
                unsafe extern "system" fn(*const u16, *mut u32) -> *mut c_void;
            type FnAvRevertMmThreadCharacteristics = unsafe extern "system" fn(*mut c_void) -> i32;

            let dll_wide: Vec<u16> = "avrt.dll\0".encode_utf16().collect();
            let task_wide: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
            unsafe {
                if let Ok(module) = LoadLibraryExW(
                    PCWSTR::from_raw(dll_wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                ) {
                    if let (Some(p_set), Some(p_rev)) = (
                        GetProcAddress(
                            module,
                            PCSTR::from_raw(c"AvSetMmThreadCharacteristicsW".as_ptr().cast::<u8>()),
                        ),
                        GetProcAddress(
                            module,
                            PCSTR::from_raw(
                                c"AvRevertMmThreadCharacteristics".as_ptr().cast::<u8>(),
                            ),
                        ),
                    ) {
                        let set_fn: FnAvSetMmThreadCharacteristicsW =
                            std::mem::transmute_copy(&p_set);
                        let rev_fn: FnAvRevertMmThreadCharacteristics =
                            std::mem::transmute_copy(&p_rev);
                        let mut task_idx = 0u32;
                        let handle = set_fn(task_wide.as_ptr(), &mut task_idx);
                        if !handle.is_null() {
                            return Self {
                                module,
                                handle,
                                revert_fn: Some(rev_fn),
                            };
                        }
                    }
                    let _ = FreeLibrary(module);
                }
            }
            Self {
                module: HMODULE(std::ptr::null_mut()),
                handle: std::ptr::null_mut(),
                revert_fn: None,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self {}
        }
    }
}

impl Drop for MmcssProAudioGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            if !self.handle.is_null() {
                if let Some(rev) = self.revert_fn {
                    unsafe {
                        let _ = rev(self.handle);
                    }
                }
                self.handle = std::ptr::null_mut();
            }
            if !self.module.is_invalid() {
                unsafe {
                    let _ = windows::Win32::Foundation::FreeLibrary(self.module);
                }
                self.module = windows::Win32::Foundation::HMODULE(std::ptr::null_mut());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEAKERS: &str = "Speakers";
    const HEADPHONES: &str = "Headphones";

    fn better(active: &str, chosen: Option<&str>, default: &str, there: &[&str]) -> Option<String> {
        better_device(
            active,
            chosen,
            || Some(default.to_string()),
            || there.iter().map(|name| name.to_string()).collect(),
        )
    }

    #[test]
    fn sound_follows_the_default_device_when_none_is_chosen() {
        let there = [SPEAKERS, HEADPHONES];
        assert_eq!(better(SPEAKERS, None, SPEAKERS, &there), None);
        assert_eq!(
            better(SPEAKERS, None, HEADPHONES, &there).as_deref(),
            Some(HEADPHONES)
        );
    }

    #[test]
    fn sound_returns_to_the_chosen_headphones() {
        let chosen = Some(HEADPHONES);
        assert_eq!(better(SPEAKERS, chosen, SPEAKERS, &[SPEAKERS]), None);
        assert_eq!(
            better(SPEAKERS, chosen, SPEAKERS, &[SPEAKERS, HEADPHONES]).as_deref(),
            Some(HEADPHONES)
        );
        assert_eq!(
            better(HEADPHONES, chosen, SPEAKERS, &[SPEAKERS, HEADPHONES]),
            None
        );
    }

    #[test]
    #[ignore = "native Windows WASAPI endpoint test"]
    fn native_wasapi_shared_endpoint_opens_plays_silence_and_closes_cleanly() {
        let devices = list_audio_output_devices();
        println!("WASAPI output devices ({}): {:?}", devices.len(), devices);
        let output = AudioOutput::open().expect("default WASAPI output endpoint should open");
        output.set_muted(true);
        output.set_volume(0.0);
        output.push_pcm_f32(&vec![0.0_f32; 4410 * 2], 44_100, 2);
        std::thread::sleep(std::time::Duration::from_millis(80));
        let st = output.stats();
        println!("P09 WASAPI stats: {st:?}");
        assert!(st.sample_rate_hz >= 8_000);
        assert!(st.channels >= 1);
        output.flush();
    }
}
