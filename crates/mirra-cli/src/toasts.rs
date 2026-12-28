//! Shows the iPhone's notifications as Windows notifications.

use crate::app_looks::{AppLook, AppLooks};
use anyhow::Result;
use mirra_core::config::{NotificationPlace, UiThemeMode};
use mirra_core::{
    InputBackend, MirraConfig, NotificationApp, NotificationApps, NotificationDetail,
    ResolvedLanguage,
};
use mirra_input::{BluetoothInputBackend, NotificationSink, PhoneNotification};
use mirra_window::{popup, Popup};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tracing::{debug, info, warn};
use windows::core::{w, IInspectable, HSTRING, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, SW_RESTORE,
};
use windows::UI::Notifications::{
    NotificationSetting, ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
    ToastNotificationMode, ToastNotifier,
};

/// Name under which Windows keeps Mirra's notifications and the user's choices about them.
const APP_ID: &str = "Mirra.App";

/// Shows the notifications of the iPhone that `input` controls. A click opens the app.
pub fn show_notifications_of(input: &Arc<BluetoothInputBackend>, runtime: &Handle) {
    let opener = AppOpener {
        // `input` owns the notifications, so owning it back would keep both forever.
        input: Arc::downgrade(input),
        runtime: runtime.clone(),
    };
    match Toasts::new(opener) {
        Ok(toasts) => input.notifications().deliver_to(Arc::new(toasts)),
        Err(e) => warn!("Windows notifications unavailable: {e}"),
    }
}

/// Puts the apps from before there was a list on it, so that the user can choose at once.
pub fn list_earlier_apps() {
    let apps = NotificationApps::shared();
    for (id, name, icon) in AppLooks::new(icon_folder()).fetched() {
        if apps.is_allowed(&id).is_none() {
            apps.meet(&id, &name, Some(&icon), true);
        }
    }
}

fn icon_folder() -> PathBuf {
    mirra_core::platform_paths::app_data_dir().join("app-icons")
}

#[derive(Clone)]
struct AppOpener {
    input: Weak<BluetoothInputBackend>,
    runtime: Handle,
}

impl AppOpener {
    fn open(&self, app: String) {
        let Some(input) = self.input.upgrade() else {
            return;
        };
        self.runtime.spawn(async move {
            match input.open_by_search(&app).await {
                Ok(true) => info!("Opened the app of a notification on the iPhone"),
                Ok(false) => info!("The app was not opened: the iPhone is not on the screen"),
                Err(e) => warn!("The app of a notification was not opened: {e}"),
            }
        });
    }
}

struct Toasts {
    opener: AppOpener,
    looks: AppLooks,
    /// Numbers from the iPhone start over with each connection, so each run has its own group.
    group: HSTRING,
    /// A click only reaches notifications that are kept.
    shown: Mutex<HashMap<u32, ToastNotification>>,
}

impl Toasts {
    fn new(opener: AppOpener) -> Result<Self> {
        register_app()?;
        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        Ok(Self {
            opener,
            looks: AppLooks::new(icon_folder()),
            group: format!("{started:x}").into(),
            shown: Mutex::default(),
        })
    }

    fn toast(
        &self,
        notification: &PhoneNotification,
        look: &AppLook,
        detail: NotificationDetail,
        config: &MirraConfig,
    ) -> Result<()> {
        let opener = self.opener.clone();
        // Leaving a ringing call to look for the app would only be in the way.
        let app = (!notification.is_ringing).then(|| look.name.clone());
        let slot = self.slot(notification.id);
        let news = something_new(config.language.resolve());
        let hidden = config.hide_notification_text.then_some(news);
        let mut message = Message::of(notification, look, hidden);
        if hidden.is_none() {
            message.blur(&look.name, detail, news);
        }
        let toast = deliver(&message, &slot, config, move || {
            bring_phone_forward();
            if let Some(app) = &app {
                opener.open(app.clone());
            }
        })?;
        if let Ok(mut shown) = self.shown.lock() {
            shown.insert(notification.id, toast);
        }
        Ok(())
    }

    fn slot(&self, id: u32) -> Slot {
        Slot {
            tag: id.to_string().into(),
            group: self.group.clone(),
        }
    }
}

/// Which notification it is. A new one in the same slot takes the place of the old one.
#[derive(Clone)]
struct Slot {
    tag: HSTRING,
    group: HSTRING,
}

impl Slot {
    /// For what Mirra itself has to say.
    fn own(tag: &str) -> Self {
        Self {
            tag: tag.into(),
            group: "mirra".into(),
        }
    }

    fn key(&self) -> String {
        format!("{}/{}", self.group, self.tag)
    }

    fn clear(&self) {
        popup::remove(&self.key());
        let removed = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(&self.tag, &self.group, &APP_ID.into())
        });
        if let Err(e) = removed {
            debug!("Windows notification not removed: {e}");
        }
    }
}

/// Windows shows its own notifications in one corner only, and cannot blur them. Otherwise it just
/// keeps them in its list, and Mirra shows cards. They are for all apps then, so that both kinds
/// do not lie on top of each other.
fn uses_cards(config: &MirraConfig) -> bool {
    config.notification_place != NotificationPlace::BottomRight
        || config.customize_notifications
            && !config.hide_notification_text
            && NotificationApps::shared().is_any_blurred()
}

/// Stands for a text that is not shown.
fn something_new(language: ResolvedLanguage) -> &'static str {
    language.pick("Có thông báo mới", "New notification")
}

/// Shows `message` where the user wants it. A click only reaches what this returns while it is
/// kept.
fn deliver(
    message: &Message,
    slot: &Slot,
    config: &MirraConfig,
    on_click: impl Fn() + Send + Sync + 'static,
) -> Result<ToastNotification> {
    let is_card = uses_cards(config);
    let document = XmlDocument::new()?;
    document.LoadXml(&message.xml(is_card || message.is_silent).into())?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    toast.SetTag(&slot.tag)?;
    toast.SetGroup(&slot.group)?;
    toast.SetExpiresOnReboot(true)?;
    toast.SetSuppressPopup(is_card)?;
    let on_click = Arc::new(on_click);
    let on_toast_click = Arc::clone(&on_click);
    toast.Activated(&TypedEventHandler::<_, IInspectable>::new(move |_, _| {
        on_toast_click();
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
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into())?;
    notifier.Show(&toast)?;
    if is_card && may_interrupt(&notifier) {
        let done = slot.clone();
        show_card(message, slot, config, move || {
            done.clear();
            on_click();
        });
    }
    Ok(toast)
}

fn show_card(
    message: &Message,
    slot: &Slot,
    config: &MirraConfig,
    on_click: impl FnOnce() + Send + 'static,
) {
    let card = Popup {
        key: slot.key(),
        title: message.title.clone(),
        text: message.lines.join("\n"),
        blurred_from: message.blurred.as_ref().map(|blurred| blurred.title_from),
        // Windows would name Mirra as the sender.
        icon: message.icon.clone().or_else(|| Some(mirra_icon())),
        is_dark: config.ui_theme == UiThemeMode::Dark,
        on_click: Box::new(on_click),
    };
    popup::show(card, config.notification_place);
    if !message.is_silent {
        // SAFETY: plays the sound that the user has set for notifications, without waiting.
        let _ = unsafe {
            PlaySoundW(
                w!("Notification.Default"),
                None,
                SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
            )
        };
    }
}

/// Mirra's cards keep quiet when those of Windows would.
fn may_interrupt(notifier: &ToastNotifier) -> bool {
    let is_turned_off = notifier
        .Setting()
        .is_ok_and(|setting| setting != NotificationSetting::Enabled);
    let is_do_not_disturb = ToastNotificationManager::GetDefault()
        .and_then(|manager| manager.NotificationMode())
        .is_ok_and(|mode| mode != ToastNotificationMode::Unrestricted);
    // SAFETY: a plain question to Windows.
    let is_full_screen = unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| {
        [
            QUNS_BUSY,
            QUNS_RUNNING_D3D_FULL_SCREEN,
            QUNS_PRESENTATION_MODE,
            QUNS_NOT_PRESENT,
        ]
        .contains(&state)
    });
    !(is_turned_off || is_do_not_disturb || is_full_screen)
}

/// Shows how notifications look, or those of `app`, after the user has just chosen that.
pub fn show_sample(config: &MirraConfig, app: Option<&NotificationApp>) {
    static SHOWN: Mutex<Option<ToastNotification>> = Mutex::new(None);
    let language = config.language.resolve();
    let mut message = Message {
        title: "Mirra".into(),
        lines: vec![language
            .pick(
                "Thông báo từ iPhone sẽ hiện ở đây.",
                "iPhone notifications will show up here.",
            )
            .into()],
        icon: Some(mirra_icon()),
        is_silent: false,
        blurred: None,
    };
    if let Some(app) = app {
        let sender = language.pick("Tên người gửi", "Name of the sender");
        let text = language.pick(
            "Nội dung tin nhắn mẫu do Mirra tạo ra.",
            "The text of a sample message by Mirra.",
        );
        message.title = format!("{}{SEPARATOR}{sender}", app.name);
        message.lines = vec![text.into()];
        message.icon = app.icon.clone();
        message.blur(&app.name, app.detail, something_new(language));
    }
    let slot = Slot::own("sample");
    // Leaves nothing behind from the place before.
    slot.clear();
    if let Err(e) = register_app() {
        warn!("no sample notification: {e}");
        return;
    }
    if uses_cards(config) {
        show_card(&message, &slot, config, || {});
        return;
    }
    match deliver(&message, &slot, config, || {}) {
        Ok(toast) => {
            if let Ok(mut shown) = SHOWN.lock() {
                *shown = Some(toast);
            }
        }
        Err(e) => warn!("no sample notification: {e}"),
    }
}

/// Tells that files from the iPhone are on this PC. A click opens their folder.
pub fn files_received(count: usize, last: &Path, folder: &Path, language: ResolvedLanguage) {
    /// A click only reaches a notification that is kept.
    static SHOWN: Mutex<Option<ToastNotification>> = Mutex::new(None);
    let show = || -> Result<ToastNotification> {
        register_app()?;
        let name = last.file_name().unwrap_or_default().to_string_lossy();
        let (title, text) = match (language, count) {
            (ResolvedLanguage::Vi, 1) => ("Đã nhận file từ iPhone", name.into_owned()),
            (ResolvedLanguage::En, 1) => ("File received from the iPhone", name.into_owned()),
            (ResolvedLanguage::Vi, _) => ("Đã nhận file từ iPhone", format!("{count} file")),
            (ResolvedLanguage::En, _) => {
                ("Files received from the iPhone", format!("{count} files"))
            }
        };
        let message = Message {
            title: title.into(),
            lines: vec![text],
            icon: None,
            is_silent: false,
            blurred: None,
        };
        let folder: PathBuf = folder.into();
        let config = MirraConfig::load_or_default().for_notifications();
        deliver(&message, &Slot::own("files"), &config, move || {
            let _ = std::process::Command::new("explorer.exe")
                .arg(&folder)
                .spawn();
        })
    };
    match show() {
        Ok(toast) => {
            if let Ok(mut shown) = SHOWN.lock() {
                *shown = Some(toast);
            }
        }
        Err(e) => warn!("Windows did not show that files came: {e}"),
    }
}

impl NotificationSink for Toasts {
    // The settings are read each time, so that a switch works at once.
    fn is_wanted(&self) -> bool {
        MirraConfig::load_or_default().show_notifications
    }

    fn show(&self, notification: &PhoneNotification) {
        let config = MirraConfig::load_or_default().for_notifications();
        if !config.show_notifications {
            return;
        }
        let apps = NotificationApps::shared();
        let Some((look, detail)) = look_if_allowed(&apps, &self.looks, notification, &config)
        else {
            debug!("iPhone notification left out: its app may not notify");
            return;
        };
        match self.toast(notification, &look, detail, &config) {
            Ok(()) => debug!("iPhone notification shown"),
            Err(e) => warn!("Windows did not show a notification: {e}"),
        }
    }

    fn remove(&self, id: u32) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.remove(&id);
        }
        self.slot(id).clear();
    }
}

/// How the app looks and what to blur, if the user wants its notifications. A new app gets on the list either way.
fn look_if_allowed(
    apps: &NotificationApps,
    looks: &AppLooks,
    notification: &PhoneNotification,
    config: &MirraConfig,
) -> Option<(AppLook, NotificationDetail)> {
    let id = notification.app_id.as_str();
    let choice = apps.is_allowed(id);
    let every_app = !config.customize_notifications;
    if choice == Some(false) && !every_app {
        return None;
    }
    let look = looks.of(id, &notification.app);
    let is_allowed = choice.unwrap_or(config.notify_of_new_apps);
    apps.meet(id, &look.name, look.icon.as_deref(), is_allowed);
    let detail = if every_app {
        NotificationDetail::Full
    } else {
        apps.detail(id)
    };
    (is_allowed || every_app).then_some((look, detail))
}

/// Between the app and the sender.
const SEPARATOR: &str = " · ";

/// What a notification says.
struct Message {
    title: String,
    lines: Vec<String>,
    icon: Option<PathBuf>,
    is_silent: bool,
    blurred: Option<Blurred>,
}

/// The lines cannot be read before the pointer is on the notification.
struct Blurred {
    /// Nor can the title from this byte on.
    title_from: usize,
    /// What the list of Windows, which cannot blur, has in place of the lines.
    instead: String,
}

impl Message {
    /// `hidden` replaces the text.
    fn of(notification: &PhoneNotification, look: &AppLook, hidden: Option<&str>) -> Self {
        let app = look.name.as_str();
        let title = notification.title.trim();
        // The first line is shown in bold: it has to tell which app this is.
        let first = if hidden.is_some() || title.is_empty() || title == app {
            app.to_owned()
        } else {
            format!("{app}{SEPARATOR}{title}")
        };
        let mut lines = match hidden {
            Some(text) => vec![text.to_owned()],
            None => vec![notification.subtitle.clone(), notification.message.clone()],
        };
        lines.retain(|line| !line.trim().is_empty());
        Self {
            title: first,
            lines,
            icon: look.icon.clone(),
            is_silent: notification.is_silent,
            blurred: None,
        }
    }

    fn blur(&mut self, app: &str, detail: NotificationDetail, instead: &str) {
        let title_from = match detail {
            NotificationDetail::Full => return,
            NotificationDetail::BlurText => self.title.len(),
            NotificationDetail::BlurAll => (app.len() + SEPARATOR.len()).min(self.title.len()),
        };
        self.blurred = Some(Blurred {
            title_from,
            instead: instead.into(),
        });
    }

    /// The form that Windows wants.
    fn xml(&self, is_silent: bool) -> String {
        let lines: Vec<&str> = match &self.blurred {
            Some(blurred) => {
                let open = self.title.get(..blurred.title_from).unwrap_or_default();
                vec![open.trim_end_matches(SEPARATOR), &blurred.instead]
            }
            None => std::iter::once(&self.title)
                .chain(&self.lines)
                .map(String::as_str)
                .collect(),
        };
        let texts: String = lines
            .into_iter()
            .map(|line| format!("<text>{}</text>", escape(line)))
            .collect();
        let icon = self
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
        let sound = if is_silent {
            "<audio silent=\"true\"/>"
        } else {
            ""
        };
        format!(
            "<toast><visual><binding template=\"ToastGeneric\">{icon}{texts}</binding></visual>{sound}</toast>"
        )
    }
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
    let icon = mirra_icon();
    match save_icon(&icon) {
        Ok(()) => set_text(&key, w!("IconUri"), &icon.display().to_string())?,
        Err(e) => info!("Notifications have no icon: {e}"),
    }
    Ok(())
}

fn mirra_icon() -> PathBuf {
    mirra_core::platform_paths::app_data_dir().join("notification-icon.png")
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
            is_ringing: false,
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
        let xml = Message::of(&message(), &zalo(), None).xml(false);
        assert!(xml.contains("<text>Zalo · Mẹ &amp; &lt;con&gt;</text><text>Ăn cơm chưa?</text>"));
        assert!(xml.contains("a%20&amp;%20b/zalo.png"));
        XmlDocument::new().unwrap().LoadXml(&xml.into()).unwrap();
    }

    #[test]
    fn hidden_text_does_not_reach_windows() {
        let xml = Message::of(&message(), &zalo(), Some("Có thông báo mới")).xml(false);
        assert!(xml.contains("<text>Zalo</text><text>Có thông báo mới</text>"));
        assert!(!xml.contains("cơm") && !xml.contains("Mẹ"));
    }

    #[test]
    fn what_is_blurred_does_not_reach_windows() {
        use NotificationDetail::*;
        let blurred = |detail| {
            let mut message = Message::of(&message(), &zalo(), None);
            message.blur("Zalo", detail, "Có thông báo mới");
            message
        };
        let xml = blurred(BlurText).xml(true);
        assert!(xml.contains("<text>Zalo · Mẹ &amp; &lt;con&gt;</text><text>Có thông báo mới<"));
        assert!(!xml.contains("cơm"));
        let xml = blurred(BlurAll).xml(true);
        assert!(xml.contains("<text>Zalo</text><text>Có thông báo mới</text>"));
        assert!(!xml.contains("cơm") && !xml.contains("Mẹ"));
        assert!(blurred(Full).xml(true).contains("cơm"));

        // An app that sends no title.
        let mut bare = Message::of(&message(), &zalo(), None);
        bare.title = "Zalo".into();
        bare.blur("Zalo", BlurAll, "Có thông báo mới");
        assert!(bare.xml(true).contains("<text>Zalo</text>"));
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
        let message = Message::of(&empty, &zalo(), None);
        assert!(message.is_silent);
        let xml = message.xml(true);
        assert!(xml.contains("<text>Zalo</text>"));
        assert!(xml.contains("silent"));
    }

    #[test]
    fn only_chosen_apps_notify() {
        let folder = std::env::temp_dir().join(format!("mirra-choice-{}", std::process::id()));
        let apps = NotificationApps::at(folder.join("apps.json"));
        let looks = AppLooks::new(folder.join("icons"));
        // Identifiers without a dot are not looked up in the App Store.
        let from = |app: &str| PhoneNotification {
            app_id: app.into(),
            app: app.into(),
            ..message()
        };
        let choice = |notify_of_new_apps| MirraConfig {
            customize_notifications: true,
            notify_of_new_apps,
            ..Default::default()
        };
        let (all, known) = (choice(true), choice(false));
        assert!(look_if_allowed(&apps, &looks, &from("zalo"), &all).is_some());
        // Without "new apps" the app is left out, but can be chosen from now on.
        assert!(look_if_allowed(&apps, &looks, &from("shop"), &known).is_none());
        assert!(look_if_allowed(&apps, &looks, &from("shop"), &all).is_none());
        assert_eq!(apps.list().len(), 2);

        apps.allow("shop", true);
        apps.allow("zalo", false);
        assert!(look_if_allowed(&apps, &looks, &from("shop"), &known).is_some());
        apps.show_with("shop", NotificationDetail::BlurAll);
        let detail = |config| {
            look_if_allowed(&apps, &looks, &from("shop"), config)
                .unwrap()
                .1
        };
        assert_eq!(detail(&known), NotificationDetail::BlurAll);
        assert_eq!(detail(&MirraConfig::default()), NotificationDetail::Full);
        assert!(look_if_allowed(&apps, &looks, &from("zalo"), &all).is_none());
        // The defaults know no choice.
        let default = MirraConfig::default();
        assert!(look_if_allowed(&apps, &looks, &from("zalo"), &default).is_some());
        assert_eq!(apps.is_allowed("zalo"), Some(false));
        let _ = std::fs::remove_dir_all(folder);
    }

    /// Shows a card, which Windows keeps in its list as well.
    #[test]
    #[ignore = "shows a notification on this PC"]
    fn a_card_is_also_in_the_list_of_windows() {
        register_app().unwrap();
        let config = MirraConfig {
            notification_place: NotificationPlace::TopCenter,
            ..Default::default()
        };
        let message = Message {
            title: "Mirra".into(),
            lines: vec!["Đang thử, bỏ qua được".into()],
            icon: None,
            is_silent: true,
            blurred: None,
        };
        let slot = Slot::own("test");
        let _toast = deliver(&message, &slot, &config, || {}).unwrap();
        let count = || {
            let history = ToastNotificationManager::History().unwrap();
            let kept = history.GetHistoryWithId(&APP_ID.into()).unwrap();
            let ours = kept.into_iter().filter(|toast| {
                toast.Group().unwrap() == slot.group && toast.Tag().unwrap() == slot.tag
            });
            ours.count()
        };
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert_eq!(count(), 1);
        slot.clear();
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert_eq!(count(), 0);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into()).unwrap();
        println!("cards may interrupt: {}", may_interrupt(&notifier));
        let manager = ToastNotificationManager::GetDefault().unwrap();
        println!("mode: {:?}", manager.NotificationMode());
    }

    /// Shows three real notifications and takes one back.
    #[test]
    #[ignore = "shows notifications on this PC"]
    fn shows_real_notifications() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let toasts = Toasts::new(AppOpener {
            input: Weak::new(),
            runtime: runtime.handle().clone(),
        })
        .unwrap();
        let sample = |id| PhoneNotification {
            id,
            app_id: ["com.beeasy.shopee.vn", "com.apple.MobileSMS", ""][id as usize - 1].into(),
            app: ["Noti", "Tin nhắn", "Ngân hàng"][id as usize - 1].into(),
            title: "Thông báo mẫu".into(),
            message: format!("Mirra đang thử kiểu hiển thị mới, mẫu số {id}, bỏ qua được"),
            ..message()
        };
        let toast = |id, hide_notification_text| {
            let sample = sample(id);
            let look = toasts.looks.of(&sample.app_id, &sample.app);
            let config = MirraConfig {
                hide_notification_text,
                ..Default::default()
            };
            toasts
                .toast(&sample, &look, NotificationDetail::Full, &config)
                .unwrap();
        };
        toast(1, false);
        toast(2, false);
        toast(3, true);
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
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&APP_ID.into()).unwrap();
        println!("setting: {:?}", notifier.Setting());
        println!("cards may interrupt: {}", may_interrupt(&notifier));
        println!("in the notification centre: {}", count());
        toasts.remove(1);
        std::thread::sleep(std::time::Duration::from_secs(1));
        println!("after removing one: {}", count());
        toasts.remove(2);
    }
}
