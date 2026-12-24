//! Lightweight 0ms-fast-path RTP audio jitter/reorder buffer for CoreDevice AAC-ELD (PT 101).
//!
//! - In-order packets (`seq == next_expected_seq`) bypass buffering with **0 ms added latency**.
//! - Out-of-order Wi-Fi packets (`1..=4` ahead) are briefly held (up to `max_reorder_wait`,
//!   default `20 ms`) so late packets arrive in sequence instead of corrupting decoder state.
//! - Duplicate or stale packets behind `next_expected_seq` are dropped cleanly.
//! - Genuine packet loss emits `AudioJitterEvent::MissingFrame` so the pipeline can perform
//!   smooth concealment instead of starving the WASAPI ring buffer.

use mirra_core::CoreDeviceAudioPacket;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const MAX_REORDER_WINDOW: usize = 12;
const DEFAULT_MAX_REORDER_WAIT: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub(crate) enum AudioJitterEvent {
    /// Ready in-order RTP packet for immediate decoding.
    Packet(CoreDeviceAudioPacket),
    /// Confirmed missing RTP sequence slot (caller may conceal/fill 10ms frame).
    MissingFrame { expected_seq: u16 },
    /// Large sequence jump (`delta > 32`); caller should flush AAC-ELD decoder & ring cleanly.
    ResetDiscontinuity,
}

struct QueuedPacket {
    pkt: CoreDeviceAudioPacket,
    queued_at: Instant,
}

pub(crate) struct AudioRtpJitterBuffer {
    next_expected: Option<u16>,
    /// Keyed by signed forward distance from `next_expected`? We store by actual `u16` seq and
    /// resolve ordering via 16-bit wraparound arithmetic around `next_expected`.
    queue: BTreeMap<i32, QueuedPacket>,
    base_unwrapped: i32,
    max_reorder_wait: Duration,
    reordered_count: u64,
    duplicates_dropped: u64,
    missing_emitted: u64,
}

impl Default for AudioRtpJitterBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_REORDER_WAIT)
    }
}

impl AudioRtpJitterBuffer {
    pub(crate) fn new(max_reorder_wait: Duration) -> Self {
        Self {
            next_expected: None,
            queue: BTreeMap::new(),
            base_unwrapped: 0,
            max_reorder_wait,
            reordered_count: 0,
            duplicates_dropped: 0,
            missing_emitted: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.next_expected = None;
        self.queue.clear();
        self.base_unwrapped = 0;
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    pub(crate) fn reordered_count(&self) -> u64 {
        self.reordered_count
    }

    pub(crate) fn duplicates_dropped(&self) -> u64 {
        self.duplicates_dropped
    }

    pub(crate) fn missing_emitted(&self) -> u64 {
        self.missing_emitted
    }

    /// Dynamically adjusts the out-of-order RTP reorder wait window (10..50 ms).
    pub(crate) fn set_max_reorder_wait(&mut self, wait: Duration) {
        self.max_reorder_wait = wait.clamp(Duration::from_millis(8), Duration::from_millis(60));
    }

    /// Inserts an arriving RTP packet and appends all ready ordered events to `out`.
    pub(crate) fn push(
        &mut self,
        pkt: CoreDeviceAudioPacket,
        now: Instant,
        out: &mut Vec<AudioJitterEvent>,
    ) {
        let seq = pkt.sequence_number;
        let Some(expected) = self.next_expected else {
            self.next_expected = Some(seq.wrapping_add(1));
            self.base_unwrapped = 1;
            out.push(AudioJitterEvent::Packet(pkt));
            return;
        };

        let delta = seq.wrapping_sub(expected) as i16 as i32;
        if delta < 0 {
            // Duplicate or stale packet behind frontier
            self.duplicates_dropped = self.duplicates_dropped.saturating_add(1);
            return;
        }

        // Large jump (> 32 packets = >320ms gap): reset timeline immediately without inserting
        // hundreds of fake silence frames, and ask pipeline to flush decoder/ring cleanly.
        if delta > 32 {
            self.queue.clear();
            self.next_expected = Some(seq.wrapping_add(1));
            self.base_unwrapped = self.base_unwrapped.wrapping_add(delta + 1);
            out.push(AudioJitterEvent::ResetDiscontinuity);
            out.push(AudioJitterEvent::Packet(pkt));
            return;
        }

        if delta == 0 {
            // Fast-path: 0 ms added latency when packets arrive in order!
            self.next_expected = Some(expected.wrapping_add(1));
            self.base_unwrapped = self.base_unwrapped.wrapping_add(1);
            out.push(AudioJitterEvent::Packet(pkt));
            self.drain_contiguous(out);
            return;
        }

        // Out-of-order future packet (1 <= delta <= 32): store briefly awaiting earlier seq
        let key = self.base_unwrapped.wrapping_add(delta);
        if self.queue.contains_key(&key) {
            self.duplicates_dropped = self.duplicates_dropped.saturating_add(1);
            return;
        }
        self.queue.insert(
            key,
            QueuedPacket {
                pkt,
                queued_at: now,
            },
        );

        // If queue exceeds reorder capacity, advance past missing slots immediately
        while self.queue.len() > MAX_REORDER_WINDOW {
            self.advance_one_missing(out);
            self.drain_contiguous(out);
        }
    }

    /// Flushes any queued out-of-order packets whose reorder deadline has expired.
    pub(crate) fn poll_timeouts(&mut self, now: Instant, out: &mut Vec<AudioJitterEvent>) {
        while let Some((_, oldest)) = self.queue.first_key_value() {
            if now.saturating_duration_since(oldest.queued_at) < self.max_reorder_wait {
                break;
            }
            self.advance_one_missing(out);
            self.drain_contiguous(out);
        }
    }

    fn drain_contiguous(&mut self, out: &mut Vec<AudioJitterEvent>) {
        while let Some(item) = self.queue.remove(&self.base_unwrapped) {
            self.reordered_count = self.reordered_count.saturating_add(1);
            self.next_expected = Some(item.pkt.sequence_number.wrapping_add(1));
            self.base_unwrapped = self.base_unwrapped.wrapping_add(1);
            out.push(AudioJitterEvent::Packet(item.pkt));
        }
    }

    fn advance_one_missing(&mut self, out: &mut Vec<AudioJitterEvent>) {
        if let Some(expected) = self.next_expected {
            self.missing_emitted = self.missing_emitted.saturating_add(1);
            out.push(AudioJitterEvent::MissingFrame {
                expected_seq: expected,
            });
            self.next_expected = Some(expected.wrapping_add(1));
            self.base_unwrapped = self.base_unwrapped.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_pkt(seq: u16, now: Instant) -> CoreDeviceAudioPacket {
        CoreDeviceAudioPacket {
            payload_type: 101,
            sequence_number: seq,
            timestamp: (seq as u32) * 480,
            received_at: now,
            ntp_media_time_us: None,
            payload: vec![0x89, 0x01, 0x02, 0x03, 0x04, 0x05],
        }
    }

    #[test]
    fn zero_delay_fast_path_and_reorders_swapped_wifi_packets() {
        let mut jb = AudioRtpJitterBuffer::new(Duration::from_millis(20));
        let t0 = Instant::now();
        let mut out = Vec::new();

        // In-order packet 100 -> emitted immediately
        jb.push(mk_pkt(100, t0), t0, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], AudioJitterEvent::Packet(ref p) if p.sequence_number == 100));
        assert!(!jb.has_pending());
        out.clear();

        // Out-of-order: 102 arrives before 101 -> buffered cleanly
        jb.push(mk_pkt(102, t0), t0, &mut out);
        assert!(out.is_empty());
        assert!(jb.has_pending());

        // Duplicate 100 ignored
        jb.push(mk_pkt(100, t0), t0, &mut out);
        assert!(out.is_empty());

        // 101 arrives -> both 101 and 102 emitted in exact order!
        jb.push(mk_pkt(101, t0), t0, &mut out);
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], AudioJitterEvent::Packet(ref p) if p.sequence_number == 101));
        assert!(matches!(out[1], AudioJitterEvent::Packet(ref p) if p.sequence_number == 102));
        assert!(!jb.has_pending());
    }

    #[test]
    fn emits_missing_frame_on_timeout_and_handles_u16_wraparound() {
        let mut jb = AudioRtpJitterBuffer::new(Duration::from_millis(20));
        let t0 = Instant::now();
        let mut out = Vec::new();

        jb.push(mk_pkt(65_535, t0), t0, &mut out);
        out.clear();

        // Seq 0 is lost; seq 1 arrives across u16 wraparound
        jb.push(mk_pkt(1, t0), t0, &mut out);
        assert!(out.is_empty());

        // Before deadline: still waiting
        jb.poll_timeouts(t0 + Duration::from_millis(10), &mut out);
        assert!(out.is_empty());

        // After 20ms deadline: emits MissingFrame(0) followed by Packet(1)
        jb.poll_timeouts(t0 + Duration::from_millis(25), &mut out);
        assert_eq!(out.len(), 2);
        assert!(matches!(
            out[0],
            AudioJitterEvent::MissingFrame { expected_seq: 0 }
        ));
        assert!(matches!(out[1], AudioJitterEvent::Packet(ref p) if p.sequence_number == 1));
    }
}
