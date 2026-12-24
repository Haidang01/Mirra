use thiserror::Error;

pub type Result<T> = std::result::Result<T, MirraError>;

#[derive(Debug, Error)]
pub enum MirraError {
    #[error("usbmuxd service unreachable at {endpoint}: {reason}")]
    UsbmuxdUnreachable { endpoint: String, reason: String },

    #[error("iOS device not found: {0}")]
    DeviceNotFound(String),

    #[error("protocol error ({stage}): {message}")]
    Protocol { stage: String, message: String },

    #[error("WebDriverAgent error: {0}")]
    Wda(String),

    #[error("video pipeline error: {0}")]
    Video(String),

    #[error("input backend error: {0}")]
    Input(String),

    #[error("window/GPU error: {0}")]
    Window(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}
