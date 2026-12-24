//! Pure recovery state machine, exact device identity matching, and bounded retry budgets.

use std::time::Duration;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultClass {
    CapabilityMissing,
    UnsupportedFormat,
    SetupRequired,
    Permission,
    TransportTransient,
    DeviceDisconnected,
    DecoderFailed,
    GraphicsLost,
    Cancelled,
    Internal,
}

impl FaultClass {
    /// Permanent capability/setup/permission faults MUST NOT trigger transport reconnect loops.
    pub fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::TransportTransient | Self::DeviceDisconnected | Self::GraphicsLost
        )
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct SessionFault {
    pub class: FaultClass,
    pub stage: String,
    pub generation: u64,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub enum PumpExit {
    Stopped,
    Fault(SessionFault),
}

/// Classifies an `MirraError` message from the CoreDevice decoder/video pump into a typed `FaultClass`.
pub fn classify_pump_error(message: &str) -> FaultClass {
    if message.contains("[CAPABILITY:")
        || message.contains("[PREFLIGHT:")
        || message.contains("No compatible Windows Media Foundation")
        || message.contains("MFPLAT_NOT_FOUND")
        || message.contains("CODEC_ABSENT")
        || message.contains("ASYNC_ONLY_UNSUPPORTED")
        || message.contains("MFT_CANDIDATE_INIT_FAILED")
    {
        FaultClass::CapabilityMissing
    } else if message.contains("INVALID_NV12_GEOMETRY") {
        FaultClass::UnsupportedFormat
    } else if message.contains("[DEVICE_BUSY:")
        || message.contains("Developer Mode")
        || message.contains("DDI")
    {
        FaultClass::SetupRequired
    } else if message.contains("Access denied") || message.contains("ACCESS_DENIED") {
        FaultClass::Permission
    } else {
        FaultClass::TransportTransient
    }
}

/// Exact-identity USB device selector:
/// Once a session is bound to `bound_udid`, NEVER fall back to an unrelated USB iPhone!
pub fn select_matching_usb_device<'a>(
    usb_devices: &'a [(String, u32)],
    bound_udid: &str,
) -> Option<(&'a str, u32)> {
    if bound_udid.is_empty() {
        return usb_devices.first().map(|(u, id)| (u.as_str(), *id));
    }
    usb_devices
        .iter()
        .find(|(u, _)| u == bound_udid)
        .map(|(u, id)| (u.as_str(), *id))
}

/// Bounded fast-burst exponential retry budget before falling back to low-power standby
/// (6 fast retries over ~15.5s backoff + mDNS windows, enough for iOS USB teardown -> Wi-Fi handoff).
#[derive(Debug, Clone)]
pub struct RecoveryBudget {
    pub max_attempts: u32,
    pub max_elapsed: Duration,
    pub attempts: u32,
    pub elapsed: Duration,
}

impl Default for RecoveryBudget {
    fn default() -> Self {
        Self {
            max_attempts: 6,
            max_elapsed: Duration::from_secs(25),
            attempts: 0,
            elapsed: Duration::ZERO,
        }
    }
}

impl RecoveryBudget {
    pub fn next_delay(&mut self) -> Option<Duration> {
        if self.attempts >= self.max_attempts || self.elapsed >= self.max_elapsed {
            return None;
        }
        let exp_ms = 500u64
            .saturating_mul(1u64 << self.attempts.min(3))
            .min(4000);
        let delay = Duration::from_millis(exp_ms);
        self.attempts += 1;
        self.elapsed = self.elapsed.saturating_add(delay);
        Some(delay)
    }

    pub fn reset(&mut self) {
        self.attempts = 0;
        self.elapsed = Duration::ZERO;
    }

    /// Low-power passive standby poll cadence once fast-burst retries exhaust on a transient
    /// disconnect (cable unplugged / Wi-Fi temporarily sleeping), so the window can still
    /// auto-reattach seamlessly without tight-looping or dying permanently.
    pub fn standby_poll_interval() -> Duration {
        Duration::from_secs(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_identity_guard_never_switches_to_different_usb_device() {
        let devices = vec![
            ("00008110-OTHER-PHONE".to_string(), 2),
            ("00008110-THIRD-PHONE".to_string(), 3),
        ];
        assert_eq!(
            select_matching_usb_device(&devices, "00008110-BOUND-PHONE"),
            None
        );

        let devices_with_bound = vec![
            ("00008110-OTHER-PHONE".to_string(), 2),
            ("00008110-BOUND-PHONE".to_string(), 5),
        ];
        assert_eq!(
            select_matching_usb_device(&devices_with_bound, "00008110-BOUND-PHONE"),
            Some(("00008110-BOUND-PHONE", 5))
        );
    }

    #[test]
    fn permanent_capability_faults_are_not_retryable() {
        let cls = classify_pump_error("[CAPABILITY:CODEC_ABSENT] No compatible WMF HEVC decoder");
        assert_eq!(cls, FaultClass::CapabilityMissing);
        assert!(!cls.is_retryable());

        let trans = classify_pump_error("CoreDevice RTP stalled");
        assert_eq!(trans, FaultClass::TransportTransient);
        assert!(trans.is_retryable());
    }

    #[test]
    fn recovery_budget_terminates_after_max_attempts() {
        let mut budget = RecoveryBudget::default();
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(500)));
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(1000)));
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(2000)));
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(4000)));
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(4000)));
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(4000)));
        assert_eq!(budget.next_delay(), None);

        budget.reset();
        assert_eq!(budget.next_delay(), Some(Duration::from_millis(500)));
        assert!(RecoveryBudget::standby_poll_interval() >= Duration::from_secs(2));
    }
}
