pub mod bluetooth;
pub mod clipboard;
pub mod mapper;
pub mod mock;
pub mod wda;

#[cfg(target_os = "windows")]
pub use bluetooth::{AirPlayBeacon, BluetoothInputBackend, NotificationSink, PhoneNotification};
pub use clipboard::DesktopClipboard;
pub use mapper::{CoordinateMapper, ViewportRect};
pub use mock::{MockInputBackend, MockInputEvent};
pub use wda::WdaInputBackend;
