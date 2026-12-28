//! Mirra's icon next to the clock. It keeps the main window in reach while that is hidden and
//! only the iPhone is on the screen. A right click on the iPhone opens the same menu.
//!
//! The icon has a thread of its own: Windows holds up the thread that shows a menu until the menu
//! closes, and the iPhone's picture must not wait for that.

use mirra_core::{MirraError, ResolvedLanguage, Result};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use tracing::warn;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    NOTIFYICON_VERSION_4, NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenu, HICON, LR_DEFAULTCOLOR,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WINDOW_EX_STYLE, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION, WM_NULL, WNDCLASSW, WS_POPUP,
};

/// The user did something with the icon.
const ICON_USED: u32 = WM_APP + 1;
const SHOW_HINT: u32 = WM_APP + 2;
const SHOW_MENU_AT_POINTER: u32 = WM_APP + 3;
const SHOW_UPDATE: u32 = WM_APP + 4;
/// `NIN_BALLOONUSERCLICK`: the user clicked the message next to the icon.
const MESSAGE_CLICKED: u32 = NIN_SELECT + 5;
/// `NIN_KEYSELECT`: the icon was chosen with the keyboard.
const CHOSEN_BY_KEY: u32 = NIN_SELECT + 1;
const ICON_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrayAction {
    Open,
    Settings,
    Share,
    ShowPhone,
    /// Keep the iPhone above other windows, or no longer.
    Pin,
    /// Show the newer version of Mirra.
    Update,
    Connect,
    Disconnect,
    Quit,
}

/// What the menu depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TrayState {
    pub(super) language: ResolvedLanguage,
    pub(super) phone_is_open: bool,
    pub(super) phone_is_pinned: bool,
    pub(super) has_update: bool,
}

/// Where the menu opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuPlace {
    Taskbar,
    Phone,
}

pub(super) struct Tray {
    window: isize,
    state: Arc<Mutex<TrayState>>,
    thread: Option<JoinHandle<()>>,
}

impl Tray {
    /// `on_action` is called from the icon's thread.
    pub(super) fn new(
        state: TrayState,
        on_action: impl Fn(TrayAction) + Send + 'static,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(state));
        let shared = Arc::clone(&state);
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("mirra-tray".into())
            .spawn(move || run(shared, Box::new(on_action), &ready))
            .map_err(|e| MirraError::Window(format!("tray icon: {e}")))?;
        let window = started
            .recv()
            .map_err(|_| MirraError::Window("tray icon: the thread ended".into()))?
            .map_err(|e| MirraError::Window(format!("tray icon: {e}")))?;
        Ok(Self {
            window,
            state,
            thread: Some(thread),
        })
    }

    pub(super) fn set_state(&self, state: TrayState) {
        if let Ok(mut current) = self.state.lock() {
            *current = state;
        }
    }

    /// Points out the icon, which Windows may keep behind the small arrow.
    pub(super) fn show_hint(&self) {
        self.post(SHOW_HINT);
    }

    /// Tells that there is a newer version.
    pub(super) fn show_update(&self) {
        self.post(SHOW_UPDATE);
    }

    /// Opens the menu over the iPhone's window.
    pub(super) fn show_menu_at_pointer(&self) {
        self.post(SHOW_MENU_AT_POINTER);
    }

    fn post(&self, message: u32) {
        // SAFETY: Windows checks the handle; a message to a closed window only fails.
        let _ = unsafe { PostMessageW(HWND(self.window as *mut _), message, WPARAM(0), LPARAM(0)) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.post(WM_CLOSE);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Icon {
    window: HWND,
    picture: HICON,
    /// Sent to all windows when the taskbar starts again and has forgotten its icons.
    taskbar_created: u32,
    state: Arc<Mutex<TrayState>>,
    on_action: Box<dyn Fn(TrayAction)>,
}

thread_local! {
    static ICON: RefCell<Option<Rc<Icon>>> = const { RefCell::new(None) };
}

fn run(
    state: Arc<Mutex<TrayState>>,
    on_action: Box<dyn Fn(TrayAction)>,
    ready: &mpsc::Sender<std::result::Result<isize, String>>,
) {
    let icon = match Icon::new(state, on_action) {
        Ok(icon) => Rc::new(icon),
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    ICON.set(Some(Rc::clone(&icon)));
    let is_shown = icon.add();
    let _ = ready.send(if is_shown {
        Ok(icon.window.0 as isize)
    } else {
        Err("Windows refused the icon".into())
    });
    if is_shown {
        let mut message = MSG::default();
        // SAFETY: a plain message loop for the window of this thread.
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
        }
    }
    ICON.set(None);
    // SAFETY: the picture was made by `Icon::new` and is not used any more.
    let _ = unsafe { DestroyIcon(icon.picture) };
}

impl Icon {
    fn new(
        state: Arc<Mutex<TrayState>>,
        on_action: Box<dyn Fn(TrayAction)>,
    ) -> windows::core::Result<Self> {
        // SAFETY: plain Win32 calls with constant strings.
        unsafe {
            let module = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module.into(),
                lpszClassName: w!("MirraTrayIcon"),
                ..Default::default()
            };
            // Fails harmlessly when the class is there already.
            RegisterClassW(&class);
            // A message-only window would not hear about a new taskbar.
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("Mirra tray icon"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                module,
                None,
            )?;
            Ok(Self {
                window,
                picture: picture(GetSystemMetrics(SM_CXSMICON))?,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                state,
                on_action,
            })
        }
    }

    fn data(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ICON_ID,
            uFlags: flags,
            uCallbackMessage: ICON_USED,
            hIcon: self.picture,
            szTip: fixed("Mirra"),
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        }
    }

    fn add(&self) -> bool {
        let data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        // SAFETY: `data` is complete and outlives the calls.
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                && Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
        }
    }

    fn remove(&self) {
        // SAFETY: as in `add`.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data(NOTIFY_ICON_DATA_FLAGS(0))) };
    }

    fn show_hint(&self) {
        self.show_message(
            ("Mirra đang chạy ở đây", "Mirra is running here"),
            (
                "Bấm biểu tượng Mirra cạnh đồng hồ để mở cài đặt.",
                "Click the Mirra icon next to the clock to open the settings.",
            ),
        );
    }

    fn show_update(&self) {
        self.show_message(
            ("Đã có bản Mirra mới", "A new version of Mirra is available"),
            ("Bấm vào đây để cập nhật.", "Click here to update."),
        );
    }

    /// Each text in Vietnamese and in English.
    fn show_message(&self, title: (&str, &str), text: (&str, &str)) {
        let Some(state) = self.state() else { return };
        let pick = |(vi, en)| match state.language {
            ResolvedLanguage::Vi => vi,
            ResolvedLanguage::En => en,
        };
        let data = NOTIFYICONDATAW {
            szInfoTitle: fixed(pick(title)),
            szInfo: fixed(pick(text)),
            ..self.data(NIF_INFO | NIF_SHOWTIP)
        };
        // SAFETY: as in `add`.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn state(&self) -> Option<TrayState> {
        self.state.lock().ok().map(|state| *state)
    }

    fn show_menu(&self, at: POINT, place: MenuPlace) -> windows::core::Result<()> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        let entries = menu(state, place);
        // SAFETY: the menu lives until `DestroyMenu`; the texts outlive the calls that copy them.
        let chosen = unsafe {
            let popup = CreatePopupMenu()?;
            for (i, entry) in entries.iter().enumerate() {
                let _ = match entry {
                    Some((action, text)) => {
                        let is_on = *action == TrayAction::Pin && state.phone_is_pinned;
                        let mark = if is_on { MF_CHECKED } else { MF_STRING };
                        AppendMenuW(popup, MF_STRING | mark, i + 1, &HSTRING::from(*text))
                    }
                    None => AppendMenuW(popup, MF_SEPARATOR, 0, PCWSTR::null()),
                };
            }
            let phone = (place == MenuPlace::Phone).then(|| GetForegroundWindow());
            // Without this the menu would stay open when the user clicks elsewhere.
            let _ = SetForegroundWindow(self.window);
            let side = match place {
                MenuPlace::Taskbar => TPM_BOTTOMALIGN,
                MenuPlace::Phone => TPM_TOPALIGN,
            };
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | side;
            let chosen = TrackPopupMenu(popup, flags, at.x, at.y, 0, self.window, None).0;
            let _ = PostMessageW(self.window, WM_NULL, WPARAM(0), LPARAM(0));
            DestroyMenu(popup)?;
            // The keys go to the iPhone again, unless the user clicked on another window.
            if let Some(phone) = phone.filter(|_| GetForegroundWindow() == self.window) {
                let _ = SetForegroundWindow(phone);
            }
            chosen
        };
        let chosen = usize::try_from(chosen).unwrap_or(0).checked_sub(1);
        if let Some(Some((action, _))) = chosen.and_then(|i| entries.get(i)) {
            (self.on_action)(*action);
        }
        Ok(())
    }
}

/// `None` is a line between entries.
fn menu(state: TrayState, place: MenuPlace) -> Vec<Option<(TrayAction, &'static str)>> {
    let entry = |action, vi, en| Some((action, state.language.pick(vi, en)));
    let mut entries = Vec::new();
    if place == MenuPlace::Phone {
        entries.push(entry(TrayAction::Pin, "Ghim nổi", "Keep on top"));
        entries.push(None);
    }
    if state.has_update {
        entries.push(entry(TrayAction::Update, "Cập nhật Mirra", "Update Mirra"));
    }
    entries.push(entry(TrayAction::Open, "Mở Mirra", "Open Mirra"));
    if state.phone_is_open && place == MenuPlace::Taskbar {
        entries.push(entry(
            TrayAction::ShowPhone,
            "Hiện cửa sổ iPhone",
            "Show the iPhone window",
        ));
    }
    entries.push(entry(
        TrayAction::Share,
        "Gửi, nhận file",
        "Send and receive files",
    ));
    entries.push(entry(TrayAction::Settings, "Cài đặt", "Settings"));
    entries.push(None);
    entries.push(if state.phone_is_open {
        entry(TrayAction::Disconnect, "Ngắt kết nối iPhone", "Disconnect")
    } else {
        entry(TrayAction::Connect, "Kết nối iPhone", "Connect the iPhone")
    });
    entries.push(entry(TrayAction::Quit, "Thoát Mirra", "Quit Mirra"));
    entries
}

fn picture(size: i32) -> windows::core::Result<HICON> {
    /// The only version of icon data there is.
    const ICON_VERSION: u32 = 0x0003_0000;
    let size = size.max(16);
    let png = crate::icon::png(size as u32).map_err(|e| {
        windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string())
    })?;
    // SAFETY: Windows copies the picture out of `png`.
    unsafe { CreateIconFromResourceEx(&png, true, ICON_VERSION, size, size, LR_DEFAULTCOLOR) }
}

/// Text with a closing zero in a field of fixed length.
fn fixed<const N: usize>(text: &str) -> [u16; N] {
    let mut field = [0; N];
    for (to, from) in field.iter_mut().take(N - 1).zip(text.encode_utf16()) {
        *to = from;
    }
    field
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Not borrowed any longer than this: a menu brings further messages.
    let icon = ICON.with_borrow(Clone::clone);
    let Some(icon) = icon else {
        // SAFETY: passes on what Windows gave.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    match message {
        ICON_USED => match lparam.0 as u32 & 0xFFFF {
            NIN_SELECT | CHOSEN_BY_KEY | MESSAGE_CLICKED => (icon.on_action)(TrayAction::Open),
            WM_CONTEXTMENU => {
                let at = POINT {
                    x: i32::from(wparam.0 as i16),
                    y: i32::from((wparam.0 >> 16) as i16),
                };
                if let Err(e) = icon.show_menu(at, MenuPlace::Taskbar) {
                    warn!("tray menu: {e}");
                }
            }
            _ => {}
        },
        SHOW_HINT => icon.show_hint(),
        SHOW_UPDATE => icon.show_update(),
        // An installer needs the files of the program, or Windows shuts down.
        WM_ENDSESSION if wparam.0 != 0 => (icon.on_action)(TrayAction::Quit),
        SHOW_MENU_AT_POINTER => {
            let mut at = POINT::default();
            // SAFETY: `at` outlives the call.
            let shown = unsafe { GetCursorPos(&mut at) }
                .and_then(|()| icon.show_menu(at, MenuPlace::Phone));
            if let Err(e) = shown {
                warn!("menu over the iPhone: {e}");
            }
        }
        WM_CLOSE => {
            icon.remove();
            // SAFETY: the window belongs to this thread.
            let _ = unsafe { DestroyWindow(window) };
        }
        // SAFETY: ends the loop of this thread.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ if message == icon.taskbar_created => {
            icon.add();
        }
        // SAFETY: passes on what Windows gave.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(phone_is_open: bool, place: MenuPlace) -> Vec<TrayAction> {
        let state = TrayState {
            language: ResolvedLanguage::Vi,
            phone_is_open,
            phone_is_pinned: false,
            has_update: false,
        };
        let entries = menu(state, place).into_iter().flatten();
        entries.map(|(action, _)| action).collect()
    }

    #[test]
    fn the_menu_fits_the_connection() {
        use TrayAction::*;
        assert_eq!(
            actions(false, MenuPlace::Taskbar),
            [Open, Share, Settings, Connect, Quit]
        );
        assert_eq!(
            actions(true, MenuPlace::Taskbar),
            [Open, ShowPhone, Share, Settings, Disconnect, Quit]
        );
        assert_eq!(
            actions(true, MenuPlace::Phone),
            [Pin, Open, Share, Settings, Disconnect, Quit]
        );
    }

    #[test]
    fn windows_takes_the_picture_in_every_size() {
        for size in [16, 20, 21, 24, 32] {
            let picture = picture(size).unwrap();
            // SAFETY: made just now and used nowhere else.
            unsafe { DestroyIcon(picture) }.unwrap();
        }
    }

    #[test]
    fn long_texts_keep_a_closing_zero() {
        assert_eq!(fixed::<4>("abcdef"), [97, 98, 99, 0]);
    }

    /// Needs a desktop with a taskbar.
    #[test]
    #[ignore = "opens a menu at the pointer"]
    fn the_menu_over_the_phone_opens_and_answers() {
        const KEY_DOWN: u32 = 0x0100;
        const ARROW_DOWN: usize = 0x28;
        const ENTER: usize = 0x0D;
        let state = TrayState {
            language: ResolvedLanguage::Vi,
            phone_is_open: true,
            phone_is_pinned: true,
            has_update: false,
        };
        let (sender, actions) = mpsc::channel();
        let tray = Tray::new(state, move |action| {
            let _ = sender.send(action);
        })
        .unwrap();
        tray.show_menu_at_pointer();
        for key in [ARROW_DOWN, ENTER] {
            std::thread::sleep(std::time::Duration::from_millis(400));
            // SAFETY: the open menu takes the keys of its thread.
            unsafe {
                PostMessageW(
                    HWND(tray.window as *mut _),
                    KEY_DOWN,
                    WPARAM(key),
                    LPARAM(0),
                )
            }
            .unwrap();
        }
        let wait = std::time::Duration::from_secs(5);
        assert_eq!(actions.recv_timeout(wait), Ok(TrayAction::Pin));
    }

    /// Needs a desktop with a taskbar.
    #[test]
    #[ignore = "shows an icon next to the clock"]
    fn the_icon_comes_and_goes() {
        let state = TrayState {
            language: ResolvedLanguage::Vi,
            phone_is_open: false,
            phone_is_pinned: false,
            has_update: false,
        };
        let (sender, actions) = mpsc::channel();
        let tray = Tray::new(state, move |action| {
            let _ = sender.send(action);
        })
        .unwrap();
        // SAFETY: the same message Windows sends for a click on the icon.
        unsafe {
            PostMessageW(
                HWND(tray.window as *mut _),
                ICON_USED,
                WPARAM(0),
                LPARAM(NIN_SELECT as isize),
            )
            .unwrap();
        }
        let wait = std::time::Duration::from_secs(5);
        assert_eq!(actions.recv_timeout(wait), Ok(TrayAction::Open));
        // What an installer makes Windows send.
        // SAFETY: as above.
        unsafe {
            PostMessageW(
                HWND(tray.window as *mut _),
                WM_ENDSESSION,
                WPARAM(1),
                LPARAM(1),
            )
            .unwrap();
        }
        assert_eq!(actions.recv_timeout(wait), Ok(TrayAction::Quit));
        drop(tray);
        assert!(actions.recv_timeout(wait).is_err(), "the thread has ended");
    }
}
