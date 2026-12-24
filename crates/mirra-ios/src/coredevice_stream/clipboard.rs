use super::hid_input::{send_indigo_key_combo, CoreDeviceInputBackend};
use super::{
    lock_hid, run_hid_op, wait_until_stopped, CLIPBOARD_BACKUP_INLINE_THRESHOLD,
    CLIPBOARD_BACKUP_TIMEOUT, CLIPBOARD_RESTORE_IDLE_DELAY, HID_MOD_LEFT_GUI,
    HID_SINGLE_OP_TIMEOUT, UNICODE_PASTE_SETTLE_DELAY,
};
use idevice::services::core_device::{DataInclusionPolicy, GENERAL_PASTEBOARD};
use mirra_core::{MirraError, Result};
use std::sync::Arc;
use tracing::debug;

#[derive(Debug, Clone)]
pub(super) enum ClipboardBackup {
    Text(String),
    Image { uti: &'static str, bytes: Vec<u8> },
    Empty,
}

#[derive(Debug, Default)]
pub(super) struct SavedClipboardState {
    backup: Option<ClipboardBackup>,
    generation: u64,
}

impl CoreDeviceInputBackend {
    pub(super) fn cancel_pending_clipboard_restore(&self) {
        let mut st = self
            .saved_clipboard
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.generation = st.generation.wrapping_add(1);
        st.backup = None;
    }

    /// Injects a Unicode (e.g. Vietnamese accented) text run by placing it on the iPhone
    /// pasteboard, triggering hardware `Cmd+V`, and scheduling an idle restore of the
    /// user's previous iPhone clipboard after `CLIPBOARD_RESTORE_IDLE_DELAY`.
    pub(super) async fn paste_unicode_run(&self, text: &str) -> Result<()> {
        let mut stop_rx = self.stop_rx.clone();

        let need_snapshot = {
            let st = self
                .saved_clipboard
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.backup.is_none()
        };

        let my_gen = {
            let mut pb_guard = lock_hid(&self.pasteboard, &mut stop_rx, "paste_unicode_pb").await?;
            let Some(pb) = pb_guard.as_mut() else {
                return Err(MirraError::Input(
                    "PasteboardServiceClient not connected".into(),
                ));
            };

            if need_snapshot {
                let backup = match run_hid_op(
                    &mut stop_rx,
                    CLIPBOARD_BACKUP_TIMEOUT,
                    "clipboard_backup",
                    pb.get_with_policy(
                        GENERAL_PASTEBOARD,
                        DataInclusionPolicy::Threshold(CLIPBOARD_BACKUP_INLINE_THRESHOLD),
                    ),
                )
                .await
                {
                    Ok(snap) => {
                        if let Some(orig_text) = snap.text() {
                            ClipboardBackup::Text(orig_text)
                        } else if let Some((uti, bytes)) = snap.image() {
                            ClipboardBackup::Image { uti, bytes }
                        } else {
                            ClipboardBackup::Empty
                        }
                    }
                    Err(e) => {
                        debug!("Could not snapshot iPhone clipboard before Unicode paste: {e}");
                        ClipboardBackup::Empty
                    }
                };
                let mut st = self
                    .saved_clipboard
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if st.backup.is_none() {
                    st.backup = Some(backup);
                }
            }

            let gen_now = {
                let mut st = self
                    .saved_clipboard
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                st.generation = st.generation.wrapping_add(1);
                st.generation
            };

            run_hid_op(
                &mut stop_rx,
                HID_SINGLE_OP_TIMEOUT,
                "paste_unicode_set",
                pb.set_text(text, GENERAL_PASTEBOARD),
            )
            .await?;

            gen_now
        };

        {
            let mut indigo_guard =
                lock_hid(&self.indigo, &mut stop_rx, "paste_unicode_cmd_v").await?;
            let Some(indigo) = indigo_guard.as_mut() else {
                return Err(MirraError::Input("IndigoHidClient not connected".into()));
            };
            send_indigo_key_combo(indigo, &mut stop_rx, &[HID_MOD_LEFT_GUI], 0x19).await?;
        }

        // Let iOS finish reading the pasteboard before subsequent keystrokes or paste runs.
        tokio::select! {
            biased;
            _ = wait_until_stopped(&mut stop_rx) => return Ok(()),
            _ = tokio::time::sleep(UNICODE_PASTE_SETTLE_DELAY) => {}
        }

        // Schedule idle restore of the user's previous iPhone clipboard.
        let pb_restore = Arc::clone(&self.pasteboard);
        let saved_restore = Arc::clone(&self.saved_clipboard);
        let mut restore_stop = self.stop_rx.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = wait_until_stopped(&mut restore_stop) => return,
                _ = tokio::time::sleep(CLIPBOARD_RESTORE_IDLE_DELAY) => {}
            }
            let to_restore = {
                let mut st = saved_restore.lock().unwrap_or_else(|e| e.into_inner());
                if st.generation != my_gen {
                    return;
                }
                st.backup.take()
            };
            let Some(backup) = to_restore else {
                return;
            };
            if *restore_stop.borrow() {
                return;
            }
            let Ok(mut pb_guard) =
                lock_hid(&pb_restore, &mut restore_stop, "clipboard_restore").await
            else {
                return;
            };
            let Some(pb) = pb_guard.as_mut() else {
                return;
            };
            match backup {
                ClipboardBackup::Text(orig) => {
                    let _ = run_hid_op(
                        &mut restore_stop,
                        HID_SINGLE_OP_TIMEOUT,
                        "clipboard_restore_text",
                        pb.set_text(&orig, GENERAL_PASTEBOARD),
                    )
                    .await;
                }
                ClipboardBackup::Image { uti, bytes } => {
                    let _ = run_hid_op(
                        &mut restore_stop,
                        HID_SINGLE_OP_TIMEOUT,
                        "clipboard_restore_image",
                        pb.set_image(&bytes, uti, GENERAL_PASTEBOARD),
                    )
                    .await;
                }
                ClipboardBackup::Empty => {}
            }
        });

        Ok(())
    }
}
