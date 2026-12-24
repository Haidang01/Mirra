//! A second double-click shows the window that is already open.

use windows::core::{w, Owned};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
};

/// Held while the app runs. Empty when Windows refused to tell.
pub struct Claim(#[allow(dead_code)] Option<Owned<HANDLE>>);

/// `None` if Mirra already runs; its window is then in front.
pub fn claim() -> Option<Claim> {
    // SAFETY: plain Win32 calls with constant strings; the handle is owned right away.
    unsafe {
        let Ok(mutex) = CreateMutexW(None, false, w!("Local\\MirraControlHub")) else {
            return Some(Claim(None));
        };
        let already_runs = GetLastError() == ERROR_ALREADY_EXISTS;
        let mutex = Owned::new(mutex);
        if !already_runs {
            return Some(Claim(Some(mutex)));
        }
        if let Ok(window) = FindWindowW(None, w!("Mirra")) {
            let _ = ShowWindow(window, SW_RESTORE);
            let _ = SetForegroundWindow(window);
        }
        None
    }
}
