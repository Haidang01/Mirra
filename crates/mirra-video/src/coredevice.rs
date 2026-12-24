use crate::hevc::HevcDecoder;
use async_trait::async_trait;
use mirra_core::{
    CompressedAccessUnit, FrameMeta, MediaId, MirraError, PixelFormat, Result, SessionState,
    TelemetryTracker, TimestampProvenance, VideoFrame, VideoSource,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

/// Apple CoreDevice AVConference HEVC (`pt=100`) uses a 24 kHz RTP timestamp clock
/// (`400` ticks per frame at 60 FPS, empirically verified on iPhone 14 Pro iOS 27.3).
pub const COREDEVICE_VIDEO_RTP_CLOCK_HZ: u32 = 24_000;

/// Codec-safe HEVC discontinuity recovery gate.
///
/// After RTP sequence loss or bounded compressed-queue overflow (`discontinuity = true`),
/// feeding arbitrary inter-predicted P-slices into WMF corrupts the DPB and causes macroblock
/// artifacts. This gate forces a clean decoder flush and drops non-IRAP slices until a clean
/// IRAP/IDR random-access keyframe arrives.
#[derive(Debug, Default)]
pub(crate) struct HevcRecoveryGate {
    awaiting_keyframe: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryDecision {
    /// Proceed to decode this AU immediately.
    Decode { flush_first: bool },
    /// Drop this non-keyframe AU while awaiting a clean IRAP/IDR boundary.
    DropUntilKeyframe { flush_first: bool },
}

impl HevcRecoveryGate {
    pub fn is_awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }

    pub fn require_keyframe(&mut self) {
        self.awaiting_keyframe = true;
    }

    pub fn on_access_unit(&mut self, au: &CompressedAccessUnit) -> RecoveryDecision {
        let mut flush_first = false;
        if au.discontinuity {
            self.awaiting_keyframe = true;
            flush_first = true;
        }
        if self.awaiting_keyframe {
            if au.is_keyframe {
                self.awaiting_keyframe = false;
                RecoveryDecision::Decode { flush_first }
            } else {
                RecoveryDecision::DropUntilKeyframe { flush_first }
            }
        } else {
            RecoveryDecision::Decode { flush_first }
        }
    }
}

/// If multiple compressed access units are already buffered (e.g. after a transient CPU stall)
/// and a newer self-contained IRAP/IDR keyframe with parameter sets is present, skips obsolete
/// earlier frames to recover low latency immediately without corrupting the HEVC DPB.
pub(crate) fn skip_stale_to_latest_idr(
    pending: &mut VecDeque<CompressedAccessUnit>,
) -> (usize, usize) {
    if pending.len() <= 1 {
        return (0, 0);
    }
    let Some(latest_idr_idx) = pending
        .iter()
        .rposition(|au| au.is_keyframe && au.has_param_sets)
    else {
        return (0, 0);
    };
    if latest_idr_idx == 0 {
        return (0, 0);
    }
    let mut dropped_count = 0usize;
    let mut dropped_bytes = 0usize;
    for _ in 0..latest_idr_idx {
        if let Some(old) = pending.pop_front() {
            dropped_count += 1;
            dropped_bytes = dropped_bytes.saturating_add(old.data.len());
        }
    }
    (dropped_count, dropped_bytes)
}

#[cfg(target_os = "windows")]
pub(crate) fn boost_decode_thread_priority() {
    use std::ffi::c_void;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    type FnGetCurrentThread = unsafe extern "system" fn() -> *mut c_void;
    type FnSetThreadPriority = unsafe extern "system" fn(*mut c_void, i32) -> i32;
    const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;

    let wide: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    unsafe {
        let Ok(module) = LoadLibraryExW(
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) else {
            return;
        };
        let (Some(p_cur), Some(p_set)) = (
            GetProcAddress(
                module,
                PCSTR::from_raw(c"GetCurrentThread".as_ptr().cast::<u8>()),
            ),
            GetProcAddress(
                module,
                PCSTR::from_raw(c"SetThreadPriority".as_ptr().cast::<u8>()),
            ),
        ) else {
            return;
        };
        let get_cur: FnGetCurrentThread = std::mem::transmute_copy(&p_cur);
        let set_prio: FnSetThreadPriority = std::mem::transmute_copy(&p_set);
        let _ = set_prio(get_cur(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn boost_decode_thread_priority() {}

/// Decodes Zero-WDA CoreDevice Annex-B HEVC NAL bursts (FFmpeg, or Windows Media Foundation as
/// fallback) directly into GPU-ready NV12 `VideoFrame`s on a dedicated OS thread so synchronous
/// decoding never stalls Tokio's async Wi-Fi TLS-PSK / TCP / HID threads.
pub struct CoreDeviceHevcVideoSource {
    hevc_rx: mpsc::Receiver<CompressedAccessUnit>,
    queued_bytes: Option<Arc<AtomicUsize>>,
    awaiting_keyframe: Option<Arc<AtomicBool>>,
    force_decoder_reset: Option<Arc<AtomicBool>>,
    prefer_software_decode: Option<Arc<AtomicBool>>,
    telemetry: TelemetryTracker,
    seq_counter: Arc<AtomicU64>,
    session_epoch: u64,
}

impl CoreDeviceHevcVideoSource {
    pub fn new(hevc_rx: mpsc::Receiver<CompressedAccessUnit>, telemetry: TelemetryTracker) -> Self {
        Self {
            hevc_rx,
            queued_bytes: None,
            awaiting_keyframe: None,
            force_decoder_reset: None,
            prefer_software_decode: None,
            telemetry,
            seq_counter: Arc::new(AtomicU64::new(0)),
            session_epoch: 0,
        }
    }

    /// Attaches the shared compressed-queue byte accounting counter.
    pub fn with_queued_bytes(mut self, queued_bytes: Arc<AtomicUsize>) -> Self {
        self.queued_bytes = Some(queued_bytes);
        self
    }

    /// Shares recovery-gate state back to the RTP pump so it retries `FIR` and pauses
    /// P-frame ACKs while the decoder is waiting for a clean IDR keyframe.
    pub fn with_keyframe_wait_flag(mut self, awaiting_keyframe: Arc<AtomicBool>) -> Self {
        self.awaiting_keyframe = Some(awaiting_keyframe);
        self
    }

    /// Shares Level-2 freeze-recovery trigger so the supervisor can flush & recreate the
    /// local HEVC decoder in-place without closing the mirror window.
    pub fn with_decoder_reset_flag(mut self, force_decoder_reset: Arc<AtomicBool>) -> Self {
        self.force_decoder_reset = Some(force_decoder_reset);
        self
    }

    /// Shares Adaptive Intelligence GPU->CPU fallback signal when DXVA decode stalls persistently.
    pub fn with_prefer_software_decode_flag(
        mut self,
        prefer_software_decode: Arc<AtomicBool>,
    ) -> Self {
        self.prefer_software_decode = Some(prefer_software_decode);
        self
    }

    /// Shares a monotonic frame sequence counter across hot-swapped USB/Wi-Fi sessions.
    pub fn with_seq_counter(mut self, seq_counter: Arc<AtomicU64>) -> Self {
        self.seq_counter = seq_counter;
        self
    }

    /// Associates emitted frames with the owning hot-swap session epoch.
    pub fn with_session_epoch(mut self, session_epoch: u64) -> Self {
        self.session_epoch = session_epoch;
        self
    }
}

#[async_trait]
impl VideoSource for CoreDeviceHevcVideoSource {
    fn backend_name(&self) -> &'static str {
        "CoreDevice Native HEVC (NV12)"
    }

    async fn run(
        self: Box<Self>,
        tx: watch::Sender<Option<VideoFrame>>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<()> {
        let mut hevc_rx = self.hevc_rx;
        let queued_bytes = self.queued_bytes;
        let awaiting_keyframe_flag = self.awaiting_keyframe;
        let force_decoder_reset_flag = self.force_decoder_reset;
        let prefer_software_decode_flag = self.prefer_software_decode;
        let telemetry = self.telemetry;
        let seq_counter = self.seq_counter;
        let session_epoch = self.session_epoch;
        telemetry.set_session_epoch(session_epoch);
        telemetry.set_timestamp_provenance(TimestampProvenance::SourceTicks {
            clock_hz: COREDEVICE_VIDEO_RTP_CLOCK_HZ,
        });

        tokio::task::spawn_blocking(move || -> Result<()> {
            boost_decode_thread_priority();
            let (mut decoder, init_info) = HevcDecoder::open(1179, 2556, true).map_err(|e| {
                    let msg = format!("[CAPABILITY:{}] {e}", e.reason_code());
                    telemetry.record_error(msg.clone());
                    if e.is_permanent_capability_error() {
                        telemetry.set_state(SessionState::Error);
                    }
                    MirraError::Video(msg)
                })?;
            let started = Instant::now();
            let mut got_first_frame = false;
            let mut recovery_gate = HevcRecoveryGate::default();
            let mut dxva_active = init_info.dxva_manager_bound;
            let mut consecutive_decode_errors: u32 = 0;

            if let Some(ref adapter) = init_info.adapter_name {
                telemetry.set_gpu_adapter(adapter.clone());
            }
            telemetry.set_pipeline_transfer_mode(init_info.transfer_mode.as_str());
            telemetry.set_acceleration_mode(if init_info.dxva_manager_bound {
                "WMF D3D11 DXVA (Pending GPU surface proof)"
            } else {
                decoder.acceleration_label(false)
            });

            info!(
                "CoreDevice HEVC -> NV12 dedicated decoder thread started (epoch={}, candidate #{}/{}, dxva={}, mode={:?})",
                session_epoch,
                init_info.selected_index,
                init_info.candidate_count,
                init_info.dxva_manager_bound,
                init_info.transfer_mode
            );

            let mut pending_aus: VecDeque<CompressedAccessUnit> = VecDeque::with_capacity(8);

            loop {
                if pending_aus.is_empty() {
                    let Some(first) = hevc_rx.blocking_recv() else {
                        break;
                    };
                    pending_aus.push_back(first);
                }
                // Drain any additional AUs already waiting so we can catch up cleanly if a
                // newer self-contained IDR keyframe is already in the queue.
                while pending_aus.len() < 8 {
                    match hevc_rx.try_recv() {
                        Ok(next) => pending_aus.push_back(next),
                        Err(_) => break,
                    }
                }
                let (skipped, skipped_bytes) = skip_stale_to_latest_idr(&mut pending_aus);
                if skipped > 0 {
                    if let Some(qb) = &queued_bytes {
                        qb.fetch_sub(skipped_bytes.min(qb.load(Ordering::Acquire)), Ordering::AcqRel);
                    }
                    for _ in 0..skipped {
                        telemetry.record_compressed_drop();
                    }
                    decoder.flush();
                }

                let Some(au) = pending_aus.pop_front() else {
                    continue;
                };
                let raw_len = au.data.len();
                if let Some(qb) = &queued_bytes {
                    qb.fetch_sub(raw_len.min(qb.load(Ordering::Acquire)), Ordering::AcqRel);
                }
                if *shutdown.borrow() {
                    break;
                }

                // Level-2 proactive freeze recovery OR runtime GPU -> CPU decoder self-healing
                let want_sw_fallback = dxva_active
                    && (prefer_software_decode_flag
                        .as_ref()
                        .is_some_and(|f| f.load(Ordering::Acquire))
                        || consecutive_decode_errors >= 5
                        || decoder.is_device_lost());
                let want_reset = force_decoder_reset_flag
                    .as_ref()
                    .is_some_and(|f| f.swap(false, Ordering::AcqRel));

                if want_sw_fallback || want_reset {
                    let next_dxva = if want_sw_fallback { false } else { dxva_active };
                    warn!(
                        "Adaptive HEVC decoder self-healing triggered (epoch={}, reset={}, dxva_fallback={})",
                        session_epoch, want_reset, want_sw_fallback
                    );
                    match HevcDecoder::open(1179, 2556, next_dxva) {
                        Ok((new_dec, new_info)) => {
                            decoder = new_dec;
                            dxva_active = new_info.dxva_manager_bound;
                            consecutive_decode_errors = 0;
                            recovery_gate.require_keyframe();
                            if let Some(flag) = &awaiting_keyframe_flag {
                                flag.store(true, Ordering::Release);
                            }
                            telemetry.set_pipeline_transfer_mode(new_info.transfer_mode.as_str());
                            if want_sw_fallback {
                                telemetry.record_decoder_fallback();
                                telemetry.set_acceleration_mode("WMF Sync NV12 (Auto CPU Fallback)");
                            } else {
                                telemetry.record_freeze_recovery();
                            }
                        }
                        Err(err) => {
                            warn!("In-place HEVC decoder recreate failed (flushing existing): {err}");
                            decoder.flush();
                            recovery_gate.require_keyframe();
                            if let Some(flag) = &awaiting_keyframe_flag {
                                flag.store(true, Ordering::Release);
                            }
                        }
                    }
                }
                telemetry.record_ingress();
                if let Some(rtp_ts) = au.rtp_timestamp {
                    telemetry.record_source_timestamp(rtp_ts, COREDEVICE_VIDEO_RTP_CLOCK_HZ);
                }

                let decision = recovery_gate.on_access_unit(&au);
                if let Some(flag) = &awaiting_keyframe_flag {
                    flag.store(recovery_gate.is_awaiting_keyframe(), Ordering::Release);
                }
                match decision {
                    RecoveryDecision::DropUntilKeyframe { flush_first } => {
                        if flush_first {
                            decoder.flush();
                        }
                        telemetry.record_compressed_drop();
                        continue;
                    }
                    RecoveryDecision::Decode { flush_first } => {
                        if flush_first {
                            decoder.flush();
                        }
                    }
                }

                let t0 = Instant::now();
                let pts_100ns = (started.elapsed().as_nanos() / 100) as i64;
                match decoder.decode_annex_b(&au.data, pts_100ns) {
                    Ok(Some(decoded)) => {
                        consecutive_decode_errors = 0;
                        if !got_first_frame {
                            got_first_frame = true;
                            telemetry.set_state(SessionState::Streaming);
                            telemetry.set_pipeline_transfer_mode(decoder.transfer_mode().as_str());
                            telemetry.set_acceleration_mode(
                                decoder.acceleration_label(decoded.from_gpu_surface),
                            );
                        }
                        let decoded_at = Instant::now();
                        let dec_ms = decoded_at.duration_since(t0).as_secs_f32() * 1000.0;
                        let seq = seq_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        telemetry.record_frame(decoded.width, decoded.height, raw_len, dec_ms);
                        let provenance = if au.rtp_timestamp.is_some() {
                            TimestampProvenance::SourceTicks {
                                clock_hz: COREDEVICE_VIDEO_RTP_CLOCK_HZ,
                            }
                        } else {
                            TimestampProvenance::HostMonotonic
                        };
                        let frame = VideoFrame {
                            width: decoded.width,
                            height: decoded.height,
                            stride: decoded.stride,
                            format: PixelFormat::Nv12,
                            pts_us: started.elapsed().as_micros() as u64,
                            frame_seq: seq,
                            meta: FrameMeta {
                                id: MediaId::new(session_epoch, seq),
                                pts_provenance: provenance,
                                source_timestamp: au.rtp_timestamp.map(|t| t as i64),
                                ntp_media_time_us: au.ntp_media_time_us,
                                ingress_at: Some(au.ingress_at),
                                decoded_at: Some(decoded_at),
                                is_keyframe: au.is_keyframe,
                                color_range: decoded.color_range,
                            },
                            data: decoded.nv12_data,
                        };
                        let _ = tx.send(Some(frame));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        consecutive_decode_errors = consecutive_decode_errors.saturating_add(1);
                        if au.is_keyframe {
                            recovery_gate.require_keyframe();
                            if let Some(flag) = &awaiting_keyframe_flag {
                                flag.store(true, Ordering::Release);
                            }
                        }
                        debug!("HEVC decode waiting for IDR/VPS/SPS/PPS: {e}");
                    }
                }
            }
            warn!("CoreDevice HEVC decoder thread stopped (epoch={session_epoch})");
            Ok(())
        })
        .await
        .map_err(|e| MirraError::Video(format!("HEVC decoder thread join error: {e}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_au(is_keyframe: bool, discontinuity: bool) -> CompressedAccessUnit {
        CompressedAccessUnit {
            data: vec![0, 0, 0, 1, if is_keyframe { 0x26 } else { 0x02 }, 0x01],
            rtp_timestamp: Some(90_000),
            ntp_media_time_us: None,
            ingress_at: Instant::now(),
            is_keyframe,
            has_param_sets: is_keyframe,
            discontinuity,
        }
    }

    #[test]
    fn recovery_gate_flushes_on_discontinuity_and_drops_p_frames_until_idr() {
        let mut gate = HevcRecoveryGate::default();
        // Normal operation: decodes both keyframes and P-frames without flushing
        assert_eq!(
            gate.on_access_unit(&mk_au(true, false)),
            RecoveryDecision::Decode { flush_first: false }
        );
        assert_eq!(
            gate.on_access_unit(&mk_au(false, false)),
            RecoveryDecision::Decode { flush_first: false }
        );

        // Discontinuity arrives on a P-frame -> flush and drop until clean IDR
        assert_eq!(
            gate.on_access_unit(&mk_au(false, true)),
            RecoveryDecision::DropUntilKeyframe { flush_first: true }
        );
        // Subsequent P-frames are dropped cleanly without re-flushing
        assert_eq!(
            gate.on_access_unit(&mk_au(false, false)),
            RecoveryDecision::DropUntilKeyframe { flush_first: false }
        );
        // Clean IDR arrives -> resumes decoding immediately
        assert_eq!(
            gate.on_access_unit(&mk_au(true, false)),
            RecoveryDecision::Decode { flush_first: false }
        );
        // Following P-frames decode normally again
        assert_eq!(
            gate.on_access_unit(&mk_au(false, false)),
            RecoveryDecision::Decode { flush_first: false }
        );
    }

    #[test]
    fn recovery_gate_decodes_immediately_when_discontinuity_lands_on_idr() {
        let mut gate = HevcRecoveryGate::default();
        assert_eq!(
            gate.on_access_unit(&mk_au(true, true)),
            RecoveryDecision::Decode { flush_first: true }
        );
    }

    #[test]
    fn skip_stale_to_latest_idr_drops_only_obsolete_prefix_before_self_contained_idr() {
        let mut q = VecDeque::new();
        q.push_back(mk_au(false, false));
        q.push_back(mk_au(false, false));
        q.push_back(mk_au(true, false));
        q.push_back(mk_au(false, false));

        let (dropped, dropped_bytes) = skip_stale_to_latest_idr(&mut q);
        assert_eq!(dropped, 2);
        assert_eq!(dropped_bytes, 12);
        assert_eq!(q.len(), 2);
        assert!(q.front().unwrap().is_keyframe);
    }

    #[test]
    fn recovery_gate_tracks_awaiting_keyframe_and_recovers_on_idr() {
        let mut gate = HevcRecoveryGate::default();
        assert!(!gate.is_awaiting_keyframe());
        let _ = gate.on_access_unit(&mk_au(false, true));
        assert!(gate.is_awaiting_keyframe());
        let _ = gate.on_access_unit(&mk_au(false, false));
        assert!(gate.is_awaiting_keyframe());
        let _ = gate.on_access_unit(&mk_au(true, false));
        assert!(!gate.is_awaiting_keyframe());
        gate.require_keyframe();
        assert!(gate.is_awaiting_keyframe());
    }
}
