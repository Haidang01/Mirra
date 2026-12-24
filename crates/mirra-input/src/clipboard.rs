use arboard::Clipboard;
use mirra_core::{MirraError, Result};

/// Thin cross-platform wrapper around Windows/OS native clipboard.
pub struct DesktopClipboard;

impl DesktopClipboard {
    pub fn get_text() -> Result<String> {
        let mut cb =
            Clipboard::new().map_err(|e| MirraError::Input(format!("clipboard open: {e}")))?;
        cb.get_text()
            .map_err(|e| MirraError::Input(format!("clipboard read: {e}")))
    }

    pub fn set_text(text: &str) -> Result<()> {
        let mut cb =
            Clipboard::new().map_err(|e| MirraError::Input(format!("clipboard open: {e}")))?;
        cb.set_text(text.to_string())
            .map_err(|e| MirraError::Input(format!("clipboard write: {e}")))
    }
}
