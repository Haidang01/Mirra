//! Where a click or a wheel turn happened, straight from Windows.

use winit::event::WindowEvent;
use winit::window::Window;

/// Position inside the window of a click or wheel event, while it is being handled.
///
/// winit reports these without a position. Remote control programs and touch screens jump to a
/// spot and click at once, and the click then landed on the spot the pointer came from.
pub(crate) fn event_position(window: &Window, event: &WindowEvent) -> Option<(f64, f64)> {
    match event {
        WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => message_position(window),
        _ => None,
    }
}

#[cfg(windows)]
fn message_position(window: &Window) -> Option<(f64, f64)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::GetMessagePos;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: takes nothing; reads what Windows stored with this thread's current message.
    let mut point = unpack(unsafe { GetMessagePos() });
    // SAFETY: the window is alive and `point` outlives the call.
    unsafe { ScreenToClient(HWND(handle.hwnd.get() as *mut _), &mut point) }
        .as_bool()
        .then_some((point.x as f64, point.y as f64))
}

#[cfg(not(windows))]
fn message_position(_window: &Window) -> Option<(f64, f64)> {
    None
}

/// Two signed 16-bit numbers: screens left of or above the main one are negative.
#[cfg(windows)]
fn unpack(packed: u32) -> windows::Win32::Foundation::POINT {
    windows::Win32::Foundation::POINT {
        x: i32::from(packed as i16),
        y: i32::from((packed >> 16) as i16),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::unpack;

    #[test]
    fn screen_position_keeps_its_sign() {
        let at = |x: i16, y: i16| {
            let point = unpack(u32::from(x as u16) | u32::from(y as u16) << 16);
            (point.x, point.y)
        };
        assert_eq!(at(1300, 720), (1300, 720));
        assert_eq!(at(-40, -7), (-40, -7));
    }
}
