//! Shows the iPhone's notifications as Windows notifications.

use crate::app_looks::{AppLook, AppLooks};
use anyhow::Result;
use mirra_core::MirraConfig;
use mirra_input::{BluetoothInputBackend, NotificationSink, PhoneNotification};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};
use windows::core::{w, IInspectable, HSTRING, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, SW_RESTORE,
};
use windows::UI::Notifications::{
    ToastFailedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
};

/// Name under which Windows keeps Mirra's notifications and the user's choices about them.
const APP_ID: &str = "Mirra.App";

/// Shows the notifications of the iPhone that `input` controls.
pub fn show_notifications_of(input: &BluetoothInputBackend) {
    match Toasts::new() {
        Ok(toasts) => input.notifications().deliver_to(Arc::new(toasts)),
        Err(e) => warn!("Windows notifications unavailable: {e}"),
    }
}

struct Toasts {
    looks: AppLooks,
    notifier: ToastNotifier,
    /// Numbers from the iPhone start over with each connection, so each run has its own group.
    group: HSTRING,
    /// A click only reaches notifications that are kept.
    shown: Mutex<HashMap<u32, ToastNotification>>,
}

impl Toasts {
    fn new() -> Result<Self> {
        register_app()?;
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let icons = mirra_core::platform_paths::app_data_dir().join("app-icons");
        Ok(Self {
            looks: AppLooks::new(icons),
            notifier: ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into())?,
            group: format!("{started:x}").into(),
            shown: Mutex::default(),
        })
    }

    /// `hidden` is shown in place of the text.
    fn toast(&self, notification: &PhoneNotification, hidden: Option<&str>) -> Result<()> {
        let look = self.looks.of(&notification.app_id, &notification.app);
        let document = XmlDocument::new()?;
        document.LoadXml(&content(notification, &look, hidden).into())?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        toast.SetTag(&notification.id.to_string().into())?;
        toast.SetGroup(&self.group)?;
        toast.SetExpiresOnReboot(true)?;
        toast.Activated(&TypedEventHandler::<_, IInspectable>::new(|_, _| {
            bring_phone_forward();
            Ok(())
        }))?;
        toast.Failed(&TypedEventHandler::new(
            |_, args: &Option<ToastFailedEventArgs>| {
                if let Some(args) = args {
                    warn!("Windows refused a notification: {}", args.ErrorCode()?);
                }
                Ok(())
            },
        ))?;
        self.notifier.Show(&toast)?;
        if let Ok(mut shown) = self.shown.lock() {
            shown.insert(notification.id, toast);
        }
        Ok(())
    }
}

impl NotificationSink for Toasts {
    // The settings are read each time, so that a switch works at once.
    fn is_wanted(&self) -> bool {
        MirraConfig::load_or_default().show_notifications
    }

    fn show(&self, notification: &PhoneNotification) {
        let config = MirraConfig::load_or_default();
        if !config.show_notifications {
            return;
        }
        let language = config.language.resolve();
        let hidden = config
            .hide_notification_text
            .then(|| language.pick("Có thông báo mới", "New notification"));
        match self.toast(notification, hidden) {
            Ok(()) => debug!("iPhone notification shown"),
            Err(e) => warn!("Windows did not show a notification: {e}"),
        }
    }

    fn remove(&self, id: u32) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.remove(&id);
        }
        let removed = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(&id.to_string().into(), &self.group, &APP_ID.into())
        });
        if let Err(e) = removed {
            debug!("Windows notification not removed: {e}");
        }
    }
}

/// The notification in the form Windows wants. `hidden` replaces the text.
fn content(notification: &PhoneNotification, look: &AppLook, hidden: Option<&str>) -> String {
    let app = look.name.as_str();
    let title = notification.title.trim();
    // Windows shows the first line in bold: it has to tell which app this is.
    let first = if hidden.is_some() || title.is_empty() || title == app {
        app.to_owned()
    } else {
        format!("{app} · {title}")
    };
    let mut lines = vec![first.as_str()];
    match hidden {
        Some(text) => lines.push(text),
        None => lines.extend([
            notification.subtitle.as_str(),
            notification.message.as_str(),
        ]),
    }
    lines.retain(|line| !line.trim().is_empty());
    let texts: String = lines
        .iter()
        .map(|line| format!("<text>{}</text>", escape(line)))
        .collect();
    let icon = look
        .icon
        .as_ref()
        .and_then(|path| reqwest::Url::from_file_path(path).ok())
        .map(|address| {
            format!(
                "<image placement=\"appLogoOverride\" src=\"{}\"/>",
                escape(address.as_str())
            )
        })
        .unwrap_or_default();
    let sound = if notification.is_silent {
        "<audio silent=\"true\"/>"
    } else {
        ""
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\">{icon}{texts}</binding></visual>{sound}</toast>"
    )
}

/// Text for XML. Leaves out the control characters that XML cannot hold.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\n' | '\t' => escaped.push(c),
            '\u{FFFE}' | '\u{FFFF}' => {}
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped
}

/// Tells Windows the name and icon to show. Without this it shows no notifications of a program
/// that has no Start menu entry of its own.
fn register_app() -> Result<()> {
    let key = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
    set_text(&key, w!("DisplayName"), "Mirra")?;
    let icon = mirra_core::platform_paths::app_data_dir().join("notification-icon.png");
    match save_icon(&icon) {
        Ok(()) => set_text(&key, w!("IconUri"), &icon.display().to_string())?,
        Err(e) => info!("Notifications have no icon: {e}"),
    }
    Ok(())
}

fn save_icon(path: &Path) -> Result<()> {
    if !path.exists() {
        mirra_core::platform_paths::atomic_write_file(path, &mirra_window::icon::png(128)?)?;
    }
    Ok(())
}

fn set_text(key: &HSTRING, name: PCWSTR, text: &str) -> Result<()> {
    let value = HSTRING::from(text);
    // The size counts the closing zero, which `HSTRING` keeps after its text.
    let bytes = (value.len() + 1) * 2;
    // SAFETY: the pointers stay valid during the call, and `bytes` is the size of `value`.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            REG_SZ.0,
            Some(PCWSTR(value.as_ptr()).0.cast::<c_void>()),
            bytes as u32,
        )
    }
    .ok()?;
    Ok(())
}

/// Shows the window with the iPhone's screen, which can be minimized or covered.
fn bring_phone_forward() {
    unsafe extern "system" fn visit(window: HWND, found: LPARAM) -> BOOL {
        let mut process = 0;
        let mut title = [0u16; 64];
        // SAFETY: Windows passes a valid window; `found` is the pointer given to `EnumWindows`.
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            if process != std::process::id() || !IsWindowVisible(window).as_bool() {
                return TRUE;
            }
            let length = GetWindowTextW(window, &mut title) as usize;
            // The main window is just called "Mirra".
            if String::from_utf16_lossy(&title[..length]).starts_with("Mirra — ") {
                *(found.0 as *mut Option<HWND>) = Some(window);
                return BOOL(0);
            }
        }
        TRUE
    }
    let mut found: Option<HWND> = None;
    // SAFETY: `found` outlives the call, which runs `visit` on this thread only.
    unsafe {
        // Stopping early counts as an error.
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut found as isize));
        if let Some(window) = found {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> PhoneNotification {
        PhoneNotification {
            id: 5,
            app_id: "vn.com.vng.zingalo".into(),
            app: "Zalo".into(),
            title: "Mẹ & <con>".into(),
            subtitle: String::new(),
            message: "Ăn cơm\u{0} chưa?".into(),
            is_silent: false,
        }
    }

    fn zalo() -> AppLook {
        AppLook {
            name: "Zalo".into(),
            icon: Some(r"C:\Người dùng\a & b\zalo.png".into()),
        }
    }

    #[test]
    fn text_from_the_phone_cannot_break_the_notification() {
        let xml = content(&message(), &zalo(), None);
        assert!(xml.contains("<text>Zalo · Mẹ &amp; &lt;con&gt;</text><text>Ăn cơm chưa?</text>"));
        assert!(xml.contains("a%20&amp;%20b/zalo.png"));
        XmlDocument::new().unwrap().LoadXml(&xml.into()).unwrap();
    }

    #[test]
    fn hidden_text_does_not_reach_windows() {
        let xml = content(&message(), &zalo(), Some("Có thông báo mới"));
        assert!(xml.contains("<text>Zalo</text><text>Có thông báo mới</text>"));
        assert!(!xml.contains("cơm") && !xml.contains("Mẹ"));
    }

    #[test]
    fn a_notification_always_has_some_text() {
        let empty = PhoneNotification {
            app: String::new(),
            title: " ".into(),
            message: String::new(),
            is_silent: true,
            ..message()
        };
        let xml = content(&empty, &zalo(), None);
        assert!(xml.contains("<text>Zalo</text>"));
        assert!(xml.contains("silent"));
    }

    /// Shows three real notifications and takes one back.
    #[test]
    #[ignore = "shows notifications on this PC"]
    fn shows_real_notifications() {
        let toasts = Toasts::new().unwrap();
        let sample = |id| PhoneNotification {
            id,
            app_id: ["com.beeasy.shopee.vn", "com.apple.MobileSMS", ""][id as usize - 1].into(),
            app: ["Noti", "Tin nhắn", "Ngân hàng"][id as usize - 1].into(),
            title: "Thông báo mẫu".into(),
            message: format!("Mirra đang thử kiểu hiển thị mới, mẫu số {id}, bỏ qua được"),
            ..message()
        };
        toasts.toast(&sample(1), None).unwrap();
        toasts.toast(&sample(2), None).unwrap();
        toasts.toast(&sample(3), Some("Có thông báo mới")).unwrap();
        let count = || {
            let history = ToastNotificationManager::History().unwrap();
            let kept = history.GetHistoryWithId(&APP_ID.into()).unwrap();
            let ours = kept
                .into_iter()
                .filter(|toast| toast.Group().unwrap() == toasts.group);
            ours.count()
        };
        std::thread::sleep(std::time::Duration::from_secs(4));
        // Windows only knows the setting once the app has shown something.
        println!("setting: {:?}", toasts.notifier.Setting());
        println!("in the notification centre: {}", count());
        toasts.remove(1);
        std::thread::sleep(std::time::Duration::from_secs(1));
        println!("after removing one: {}", count());
        toasts.remove(2);
    }
}
