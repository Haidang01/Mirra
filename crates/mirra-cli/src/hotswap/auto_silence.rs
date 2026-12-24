use mirra_core::{HardwareButton, InputBackend, LiveAudioController};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

// CoreDevice `audioSystemOutput` is pre-fader with respect to iOS media volume:
// lowering iPhone speaker volume via 16 HID VolumeDown notches silences the physical speaker
// while Windows PC audio continues playing at full level. NEVER send HID Mute (0x0C/0xE2),
// which silences BOTH the iPhone speaker and the PC CoreDevice audio stream.
pub(super) const IPHONE_AUTO_SILENCE_INITIAL_DELAY: Duration = Duration::from_millis(350);
pub(super) const IPHONE_AUTO_SILENCE_STEP_GAP: Duration = Duration::from_millis(15);
pub(super) const IPHONE_SILENCE_VOL_DOWN_STEPS: usize = 16;
pub(super) const IPHONE_RESTORE_VOL_UP_STEPS: usize = 6;

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow_and_update() {
            return;
        }
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

async fn ramp_iphone_volume(
    input: &Arc<dyn InputBackend>,
    button: HardwareButton,
    steps: usize,
    step_gap: Duration,
    window_shutdown: &mut watch::Receiver<bool>,
) -> usize {
    debug_assert!(
        matches!(
            button,
            HardwareButton::VolumeDown | HardwareButton::VolumeUp
        ),
        "CoreDevice auto-silence must never send HardwareButton::Mute"
    );
    let mut sent = 0usize;
    for i in 0..steps {
        if *window_shutdown.borrow() {
            break;
        }
        let press_res = tokio::select! {
            biased;
            _ = wait_for_shutdown(window_shutdown) => {
                break;
            }
            res = input.press_button(button) => res,
        };
        match press_res {
            Ok(()) => {
                sent += 1;
            }
            Err(e) => {
                warn!(
                    "CoreDevice auto-silence {:?} stopped at step {}/{}: {}",
                    button,
                    i + 1,
                    steps,
                    e
                );
                break;
            }
        }
        if i + 1 < steps && !step_gap.is_zero() {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(window_shutdown) => {
                    break;
                }
                _ = tokio::time::sleep(step_gap) => {}
            }
        }
    }
    sent
}

pub(super) async fn run_iphone_speaker_auto_silence(
    input: Arc<dyn InputBackend>,
    audio_ctrl: LiveAudioController,
    mut window_shutdown: watch::Receiver<bool>,
    decoder_available: bool,
    initial_delay: Duration,
    step_gap: Duration,
) {
    if !decoder_available {
        return;
    }

    if !initial_delay.is_zero() {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut window_shutdown) => return,
            _ = tokio::time::sleep(initial_delay) => {}
        }
    }
    if *window_shutdown.borrow() {
        return;
    }

    let mut ctrl_rx = audio_ctrl.subscribe();
    let mut silenced = false;

    loop {
        let state = ctrl_rx.borrow_and_update().clone();
        let want_silenced = state.enabled && state.auto_mute_iphone_on_connect;

        if want_silenced && !silenced {
            let sent = ramp_iphone_volume(
                &input,
                HardwareButton::VolumeDown,
                IPHONE_SILENCE_VOL_DOWN_STEPS,
                step_gap,
                &mut window_shutdown,
            )
            .await;
            if *window_shutdown.borrow() {
                return;
            }
            if sent > 0 {
                silenced = true;
                info!(
                    "CoreDevice auto-silence: lowered iPhone speaker volume to 0% ({} VolumeDown steps; PC audio remains active)",
                    sent
                );
            }
            if ctrl_rx.has_changed().unwrap_or(false) {
                continue;
            }
        } else if !want_silenced && silenced {
            let sent = ramp_iphone_volume(
                &input,
                HardwareButton::VolumeUp,
                IPHONE_RESTORE_VOL_UP_STEPS,
                step_gap,
                &mut window_shutdown,
            )
            .await;
            silenced = false;
            if sent > 0 {
                info!(
                    "CoreDevice auto-silence: restored iPhone speaker volume ({} VolumeUp steps)",
                    sent
                );
            }
            if *window_shutdown.borrow() {
                return;
            }
            if ctrl_rx.has_changed().unwrap_or(false) {
                continue;
            }
        }

        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut window_shutdown) => break,
            res = ctrl_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use mirra_core::{Point, Result, ScreenSize};
    use std::sync::Mutex;

    struct RecordingButtonBackend {
        buttons: Arc<Mutex<Vec<HardwareButton>>>,
    }

    #[async_trait]
    impl InputBackend for RecordingButtonBackend {
        fn backend_name(&self) -> &'static str {
            "RecordingButtonBackend"
        }
        async fn connect(&self) -> Result<()> {
            Ok(())
        }
        async fn health_check(&self) -> Result<bool> {
            Ok(true)
        }
        async fn screen_size(&self) -> Result<ScreenSize> {
            Ok(ScreenSize::new(393, 852))
        }
        async fn tap(&self, _point: Point) -> Result<()> {
            Ok(())
        }
        async fn drag(&self, _from: Point, _to: Point, _duration_ms: u64) -> Result<()> {
            Ok(())
        }
        async fn pinch(&self, _center: Point, _scale: f64, _velocity: f64) -> Result<()> {
            Ok(())
        }
        async fn type_text(&self, _text: &str) -> Result<()> {
            Ok(())
        }
        async fn press_button(&self, button: HardwareButton) -> Result<()> {
            self.buttons.lock().unwrap().push(button);
            Ok(())
        }
        async fn get_clipboard(&self) -> Result<String> {
            Ok(String::new())
        }
        async fn set_clipboard(&self, _text: &str) -> Result<()> {
            Ok(())
        }
    }

    async fn wait_until_len(buttons: &Arc<Mutex<Vec<HardwareButton>>>, expected: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if buttons.lock().unwrap().len() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn auto_silence_lowers_volume_on_connect_restores_on_pc_audio_off_and_stays_quiet_on_disconnect(
    ) {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let input: Arc<dyn InputBackend> = Arc::new(RecordingButtonBackend {
            buttons: Arc::clone(&recorded),
        });
        let ctrl = LiveAudioController::new(mirra_core::AudioControlState::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let handle = tokio::spawn(run_iphone_speaker_auto_silence(
            input,
            ctrl.clone(),
            shutdown_rx,
            true,
            Duration::from_millis(1),
            Duration::from_millis(0),
        ));

        wait_until_len(&recorded, IPHONE_SILENCE_VOL_DOWN_STEPS).await;
        {
            let btns = recorded.lock().unwrap();
            assert_eq!(btns.len(), IPHONE_SILENCE_VOL_DOWN_STEPS);
            assert!(btns.iter().all(|b| *b == HardwareButton::VolumeDown));
            assert!(!btns.contains(&HardwareButton::Mute));
        }

        // Changing PC volume/mute must NOT re-trigger iPhone volume changes
        ctrl.set_volume(0.5);
        ctrl.set_muted(true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            recorded.lock().unwrap().len(),
            IPHONE_SILENCE_VOL_DOWN_STEPS
        );

        // Turning PC audio OFF mid-session restores iPhone speaker (~6 VolumeUp steps)
        ctrl.set_enabled(false);
        wait_until_len(
            &recorded,
            IPHONE_SILENCE_VOL_DOWN_STEPS + IPHONE_RESTORE_VOL_UP_STEPS,
        )
        .await;
        {
            let btns = recorded.lock().unwrap();
            assert_eq!(
                btns.len(),
                IPHONE_SILENCE_VOL_DOWN_STEPS + IPHONE_RESTORE_VOL_UP_STEPS
            );
            assert!(btns[IPHONE_SILENCE_VOL_DOWN_STEPS..]
                .iter()
                .all(|b| *b == HardwareButton::VolumeUp));
        }

        // Re-enabling PC audio silences iPhone speaker again
        ctrl.set_enabled(true);
        let expected_after_reenable =
            IPHONE_SILENCE_VOL_DOWN_STEPS * 2 + IPHONE_RESTORE_VOL_UP_STEPS;
        wait_until_len(&recorded, expected_after_reenable).await;
        assert_eq!(recorded.lock().unwrap().len(), expected_after_reenable);

        // Closing mirror window keeps iPhone safely quiet (no VolumeUp on disconnect)
        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("auto-silence task must exit promptly on shutdown")
            .unwrap();
        assert_eq!(recorded.lock().unwrap().len(), expected_after_reenable);
    }

    #[tokio::test]
    async fn auto_silence_skips_when_decoder_missing_or_setting_disabled() {
        // 1. Missing decoder -> never silences iPhone
        let recorded_no_dec = Arc::new(Mutex::new(Vec::new()));
        let input_no_dec: Arc<dyn InputBackend> = Arc::new(RecordingButtonBackend {
            buttons: Arc::clone(&recorded_no_dec),
        });
        let ctrl1 = LiveAudioController::new(mirra_core::AudioControlState::default());
        let (_stx1, srx1) = watch::channel(false);
        run_iphone_speaker_auto_silence(
            input_no_dec,
            ctrl1,
            srx1,
            false,
            Duration::from_millis(1),
            Duration::from_millis(0),
        )
        .await;
        assert!(recorded_no_dec.lock().unwrap().is_empty());

        // 2. Setting disabled -> never silences until enabled; toggling off restores
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let input: Arc<dyn InputBackend> = Arc::new(RecordingButtonBackend {
            buttons: Arc::clone(&recorded),
        });
        let ctrl2 = LiveAudioController::new(mirra_core::AudioControlState {
            auto_mute_iphone_on_connect: false,
            ..Default::default()
        });
        let (stx2, srx2) = watch::channel(false);
        let handle = tokio::spawn(run_iphone_speaker_auto_silence(
            input,
            ctrl2.clone(),
            srx2,
            true,
            Duration::from_millis(1),
            Duration::from_millis(0),
        ));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(recorded.lock().unwrap().is_empty());

        // Turning auto_mute ON mid-session silences iPhone
        ctrl2.set_auto_mute_iphone_on_connect(true);
        wait_until_len(&recorded, IPHONE_SILENCE_VOL_DOWN_STEPS).await;
        assert_eq!(
            recorded.lock().unwrap().len(),
            IPHONE_SILENCE_VOL_DOWN_STEPS
        );

        // Turning auto_mute OFF mid-session restores iPhone
        ctrl2.set_auto_mute_iphone_on_connect(false);
        wait_until_len(
            &recorded,
            IPHONE_SILENCE_VOL_DOWN_STEPS + IPHONE_RESTORE_VOL_UP_STEPS,
        )
        .await;
        assert_eq!(
            recorded.lock().unwrap().len(),
            IPHONE_SILENCE_VOL_DOWN_STEPS + IPHONE_RESTORE_VOL_UP_STEPS
        );

        let _ = stx2.send(true);
        handle.await.unwrap();
    }
}
