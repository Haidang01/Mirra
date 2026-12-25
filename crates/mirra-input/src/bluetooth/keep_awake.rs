//! Keeps the iPhone from locking itself while its screen is shown on the PC: a locked iPhone
//! stops mirroring.

use mirra_core::{AirPlayLink, AirPlayStatus};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Shorter than the shortest Auto-Lock setting (30 s), with room for the screen dimming first.
const EVERY: Duration = Duration::from_secs(15);
/// After this long without use from the PC the iPhone may lock, so it is not left open all day.
const LIMIT: Duration = Duration::from_secs(30 * 60);

/// Tells the Bluetooth thread which AirPlay connection to keep alive.
#[derive(Clone, Default)]
pub struct KeepAwake(Arc<OnceLock<watch::Receiver<AirPlayStatus>>>);

impl KeepAwake {
    pub fn follow(&self, status: watch::Receiver<AirPlayStatus>) {
        let _ = self.0.set(status);
    }

    /// Only while mirroring: a key press would light up a locked iPhone.
    pub(super) fn is_mirroring(&self) -> bool {
        self.0.get().is_some_and(|status| {
            let status = status.borrow();
            status.link == AirPlayLink::Live && !status.screen_off
        })
    }
}

pub(super) struct KeepAwakeTimer {
    last_input: Instant,
    last_signal: Instant,
}

impl KeepAwakeTimer {
    pub fn new(now: Instant) -> Self {
        Self {
            last_input: now,
            last_signal: now,
        }
    }

    pub fn input_sent(&mut self, now: Instant) {
        self.last_input = now;
    }

    /// `true` when a signal has to be sent now.
    pub fn is_due(&mut self, now: Instant, mirroring: bool) -> bool {
        if !mirroring {
            // The limit counts from the start of the next picture.
            self.last_input = now;
            return false;
        }
        let due =
            now - self.last_input < LIMIT && now - self.last_input.max(self.last_signal) >= EVERY;
        if due {
            self.last_signal = now;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_secs(3);

    /// Runs the health check's clock and returns when signals were sent, in seconds.
    fn signals(timer: &mut KeepAwakeTimer, start: Instant, secs: u64, mirroring: bool) -> Vec<u64> {
        (1..=secs / STEP.as_secs())
            .map(|i| i * STEP.as_secs())
            .filter(|s| timer.is_due(start + Duration::from_secs(*s), mirroring))
            .collect()
    }

    #[test]
    fn signals_regularly_until_the_limit() {
        let start = Instant::now();
        let mut timer = KeepAwakeTimer::new(start);
        let sent = signals(&mut timer, start, 2 * LIMIT.as_secs(), true);
        assert_eq!(sent[..3], [15, 30, 45]);
        assert!(*sent.last().unwrap() < LIMIT.as_secs());
        assert!(*sent.last().unwrap() >= LIMIT.as_secs() - EVERY.as_secs());
    }

    #[test]
    fn input_postpones_the_signal_and_renews_the_limit() {
        let start = Instant::now();
        let mut timer = KeepAwakeTimer::new(start);
        timer.input_sent(start + Duration::from_secs(10));
        assert_eq!(signals(&mut timer, start, 30, true), [27]);
        let later = start + 2 * LIMIT;
        assert!(!timer.is_due(later, true));
        timer.input_sent(later);
        assert!(timer.is_due(later + EVERY, true));
    }

    #[test]
    fn stays_quiet_without_a_picture() {
        let start = Instant::now();
        let mut timer = KeepAwakeTimer::new(start);
        assert!(signals(&mut timer, start, 600, false).is_empty());

        let keep_awake = KeepAwake::default();
        assert!(!keep_awake.is_mirroring());
        let (status, following) = watch::channel(AirPlayStatus::default());
        keep_awake.follow(following);
        assert!(!keep_awake.is_mirroring());
        status.send_modify(|s| s.link = AirPlayLink::Live);
        assert!(keep_awake.is_mirroring());
        status.send_modify(|s| s.screen_off = true);
        assert!(!keep_awake.is_mirroring());
        status.send_modify(|s| s.link = AirPlayLink::Lost);
        assert!(!keep_awake.is_mirroring());
    }
}
