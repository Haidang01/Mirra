//! RFC 3550 real-time RTP network quality tracker (packet loss, inter-arrival jitter, DLSR).
//!
//! Feeds both:
//! 1. Genuine RFC 3550 `ReportBlock` values back to iOS `AVConference` so its internal bitrate
//!    controller adapts natively within Mode 5 (`0.3..6 Mbps`) with zero stream interruption.
//! 2. The host `AdaptiveStreamingEngine` for dynamic audio/video jitter cushion sizing and
//!    network health classification.

use crate::i18n::ResolvedLanguage;
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// High-level network quality classification derived from jitter, packet loss, and discontinuities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkHealthClass {
    #[default]
    Good,
    Fair,
    Weak,
    Critical,
}

impl NetworkHealthClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Fair => "fair",
            Self::Weak => "weak",
            Self::Critical => "critical",
        }
    }

    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Good, ResolvedLanguage::Vi) => "Mạng tốt",
            (Self::Good, ResolvedLanguage::En) => "Good network",
            (Self::Fair, ResolvedLanguage::Vi) => "Mạng trung bình",
            (Self::Fair, ResolvedLanguage::En) => "Fair network",
            (Self::Weak, ResolvedLanguage::Vi) => "Mạng yếu",
            (Self::Weak, ResolvedLanguage::En) => "Weak network",
            (Self::Critical, ResolvedLanguage::Vi) => "Mạng rất yếu",
            (Self::Critical, ResolvedLanguage::En) => "Poor network",
        }
    }

    pub const fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Snapshot produced for an outgoing RTCP Receiver Report block and host telemetry.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RtcpReportMetrics {
    pub fraction_lost: u8,
    pub cumulative_lost: i32,
    pub extended_highest_seq: u32,
    pub jitter_ticks: u32,
    pub jitter_ms: f32,
    pub packet_loss_pct: f32,
    pub lsr: u32,
    pub dlsr: u32,
    pub total_received: u64,
}

/// Deterministic RFC 3550 RTP arrival statistics tracker (Appendix A.1 & A.8).
#[derive(Debug, Clone)]
pub struct RtpNetworkStats {
    clock_hz: u32,
    initialized: bool,
    base_seq: u16,
    max_seq: u16,
    cycles: u32,
    received: u64,
    expected_prior: u64,
    received_prior: u64,
    last_transit: Option<i64>,
    jitter_q4: f64,
    last_sr_ntp_middle: u32,
    last_sr_at: Option<Instant>,
    origin: Instant,
    last_fraction_lost: u8,
    last_packet_loss_pct: f32,
}

impl RtpNetworkStats {
    pub fn new(clock_hz: u32) -> Self {
        Self {
            clock_hz: clock_hz.max(1),
            initialized: false,
            base_seq: 0,
            max_seq: 0,
            cycles: 0,
            received: 0,
            expected_prior: 0,
            received_prior: 0,
            last_transit: None,
            jitter_q4: 0.0,
            last_sr_ntp_middle: 0,
            last_sr_at: None,
            origin: Instant::now(),
            last_fraction_lost: 0,
            last_packet_loss_pct: 0.0,
        }
    }

    /// Records arrival of a remote RTCP Sender Report for LSR/DLSR round-trip calculation.
    pub fn on_sender_report(&mut self, ntp_middle: u32, now: Instant) {
        self.last_sr_ntp_middle = ntp_middle;
        self.last_sr_at = Some(now);
    }

    /// Records an incoming RTP packet with its 16-bit sequence number, 32-bit media timestamp,
    /// and host arrival instant.
    pub fn on_rtp_packet(&mut self, seq: u16, rtp_timestamp: u32, now: Instant) {
        if !self.initialized {
            self.initialized = true;
            self.base_seq = seq;
            self.max_seq = seq;
            self.cycles = 0;
            self.received = 1;
            self.origin = now;
        } else {
            self.received = self.received.saturating_add(1);
            let udelta = seq.wrapping_sub(self.max_seq);
            // RFC 3550 Appendix A.1: in-order or forward jump within 3000 packets
            if udelta < 3000 {
                if seq < self.max_seq {
                    self.cycles = self.cycles.wrapping_add(1 << 16);
                }
                self.max_seq = seq;
            }
        }

        // RFC 3550 Appendix A.8 inter-arrival jitter estimate:
        // transit = arrival_ticks - rtp_timestamp
        // d = transit - last_transit; J += (|d| - J) / 16
        let elapsed_secs = now.saturating_duration_since(self.origin).as_secs_f64();
        let arrival_ticks = (elapsed_secs * self.clock_hz as f64) as i64;
        let transit = arrival_ticks.wrapping_sub(rtp_timestamp as i64);
        if let Some(prev_transit) = self.last_transit {
            let d = (transit - prev_transit).abs() as f64;
            // Ignore extreme timestamp jumps (> 2 seconds) from iOS VFR/sleep resets
            if d < (self.clock_hz as f64 * 2.0) {
                self.jitter_q4 += (d - self.jitter_q4) / 16.0;
            }
        }
        self.last_transit = Some(transit);
    }

    /// Current smoothed RFC 3550 inter-arrival jitter in milliseconds.
    pub fn jitter_ms(&self) -> f32 {
        ((self.jitter_q4 / self.clock_hz as f64) * 1000.0) as f32
    }

    /// Current extended 32-bit highest sequence number.
    pub fn extended_highest_seq(&self) -> u32 {
        if !self.initialized {
            0
        } else {
            self.cycles | (self.max_seq as u32)
        }
    }

    /// Last interval packet loss percentage (0.0..100.0).
    pub fn last_packet_loss_pct(&self) -> f32 {
        self.last_packet_loss_pct
    }

    /// Computes a full RFC 3550 `ReportBlock` metrics snapshot and advances the interval window.
    pub fn take_report_metrics(&mut self, now: Instant) -> RtcpReportMetrics {
        if !self.initialized {
            return RtcpReportMetrics {
                lsr: self.last_sr_ntp_middle,
                dlsr: self.compute_dlsr(now),
                ..Default::default()
            };
        }

        let ext_max = self.extended_highest_seq();
        let expected = (ext_max.saturating_sub(self.base_seq as u32) as u64).saturating_add(1);
        let cumulative_lost_i64 = (expected as i64) - (self.received as i64);
        // Clamp to RFC 3550 signed 24-bit field range
        let cumulative_lost = cumulative_lost_i64.clamp(-0x80_0000, 0x7F_FFFF) as i32;

        let expected_interval = expected.saturating_sub(self.expected_prior);
        self.expected_prior = expected;
        let received_interval = self.received.saturating_sub(self.received_prior);
        self.received_prior = self.received;

        let lost_interval = expected_interval as i64 - received_interval as i64;
        let (fraction_lost, packet_loss_pct) = if expected_interval == 0 || lost_interval <= 0 {
            (0u8, 0.0f32)
        } else {
            let frac = ((lost_interval as u64).saturating_mul(256) / expected_interval).min(255);
            let pct = ((lost_interval as f64 / expected_interval as f64) * 100.0).clamp(0.0, 100.0);
            (frac as u8, pct as f32)
        };
        self.last_fraction_lost = fraction_lost;
        self.last_packet_loss_pct = packet_loss_pct;

        let jitter_ticks = self.jitter_q4.max(0.0).round() as u32;
        let jitter_ms = self.jitter_ms();

        RtcpReportMetrics {
            fraction_lost,
            cumulative_lost,
            extended_highest_seq: ext_max,
            jitter_ticks,
            jitter_ms,
            packet_loss_pct,
            lsr: self.last_sr_ntp_middle,
            dlsr: self.compute_dlsr(now),
            total_received: self.received,
        }
    }

    fn compute_dlsr(&self, now: Instant) -> u32 {
        let Some(sr_at) = self.last_sr_at else {
            return 0;
        };
        let secs = now.saturating_duration_since(sr_at).as_secs_f64();
        (secs * 65536.0).min(u32::MAX as f64) as u32
    }
}

/// Classifies real-time network health from measured jitter (ms), packet loss (%), and
/// recent discontinuity count.
pub fn classify_network_health(
    jitter_ms: f32,
    packet_loss_pct: f32,
    discontinuities_delta: u64,
) -> NetworkHealthClass {
    if packet_loss_pct >= 8.0 || jitter_ms >= 40.0 || discontinuities_delta >= 4 {
        NetworkHealthClass::Critical
    } else if packet_loss_pct >= 2.5 || jitter_ms >= 18.0 || discontinuities_delta >= 2 {
        NetworkHealthClass::Weak
    } else if packet_loss_pct >= 0.5 || jitter_ms >= 8.0 || discontinuities_delta >= 1 {
        NetworkHealthClass::Fair
    } else {
        NetworkHealthClass::Good
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn tracks_sequence_wraparound_loss_and_dlsr_accurately() {
        let mut stats = RtpNetworkStats::new(24_000);
        let t0 = Instant::now();
        stats.on_sender_report(0x1234_5678, t0);

        // Deliver 8 packets across 16-bit wraparound, skipping 2 sequences (65535 and 1)
        let seqs = [65533u16, 65534, 0, 2, 3, 4, 5, 6];
        for (i, seq) in seqs.iter().enumerate() {
            let t = t0 + Duration::from_millis((i as u64) * 16);
            stats.on_rtp_packet(*seq, (i as u32) * 384, t);
        }

        let t_rep = t0 + Duration::from_millis(250);
        let m = stats.take_report_metrics(t_rep);
        // Expected: 65533..=65535 (3) + 0..=6 (7) = 10 packets; received = 8 -> 2 lost (20%)
        assert_eq!(m.extended_highest_seq, (1 << 16) | 6);
        assert_eq!(m.cumulative_lost, 2);
        assert!((m.packet_loss_pct - 20.0).abs() < 0.5);
        assert!(m.fraction_lost >= 50 && m.fraction_lost <= 52);
        assert_eq!(m.lsr, 0x1234_5678);
        // 0.25s * 65536 = 16384
        assert!((m.dlsr as i64 - 16384).abs() < 64);
    }

    #[test]
    fn computes_interarrival_jitter_in_milliseconds() {
        let mut stats = RtpNetworkStats::new(48_000);
        let t0 = Instant::now();
        // Alternating +/- 10ms arrival jitter on 10ms (480-tick) audio packets
        for i in 0..40u64 {
            let offset_ms = if i % 2 == 0 { 0 } else { 10 };
            let t = t0 + Duration::from_millis(i * 10 + offset_ms);
            stats.on_rtp_packet(i as u16, (i as u32) * 480, t);
        }
        let jitter_ms = stats.jitter_ms();
        assert!(
            jitter_ms > 5.0 && jitter_ms < 15.0,
            "expected ~10ms jitter, got {jitter_ms}ms"
        );
        assert_eq!(
            classify_network_health(jitter_ms, 0.0, 0),
            NetworkHealthClass::Fair
        );
    }

    #[test]
    fn classifies_network_health_tiers_monotonically() {
        assert_eq!(
            classify_network_health(1.5, 0.0, 0),
            NetworkHealthClass::Good
        );
        assert_eq!(
            classify_network_health(10.0, 0.0, 0),
            NetworkHealthClass::Fair
        );
        assert_eq!(
            classify_network_health(22.0, 3.0, 0),
            NetworkHealthClass::Weak
        );
        assert_eq!(
            classify_network_health(50.0, 10.0, 5),
            NetworkHealthClass::Critical
        );
    }
}
