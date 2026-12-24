//! Mouse resizing of the floating phone window with a locked aspect ratio.
//!
//! Windows runs the resize itself (`Window::drag_resize_window`). A window subclass corrects
//! each proposed rectangle in `WM_SIZING`, so the phone never looks stretched while dragging.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use winit::window::Window;

/// Smallest and largest phone length (long edge, logical pixels).
pub(crate) const MIN_LONG_EDGE: f64 = 360.0;
pub(crate) const MAX_LONG_EDGE: f64 = 1600.0;

/// Limits read by the window procedure while the user drags an edge.
#[derive(Debug, Default)]
pub(crate) struct ResizeState {
    /// Window `width / height` as `f64` bits.
    aspect: AtomicU64,
    min_long_px: AtomicI32,
    max_long_px: AtomicI32,
    /// Long edge of the last rectangle handed to Windows; `0` when there is nothing new.
    sized_long_px: AtomicI32,
    sizing: AtomicBool,
    finished: AtomicBool,
}

impl ResizeState {
    pub(super) fn set_limits(&self, aspect: f64, min_long_px: f64, max_long_px: f64) {
        self.aspect.store(aspect.to_bits(), Ordering::Relaxed);
        self.min_long_px
            .store(min_long_px.round() as i32, Ordering::Relaxed);
        self.max_long_px
            .store(max_long_px.round() as i32, Ordering::Relaxed);
    }

    pub(super) fn take_sized_long_px(&self) -> Option<i32> {
        match self.sized_long_px.swap(0, Ordering::Relaxed) {
            0 => None,
            px => Some(px),
        }
    }

    pub(super) fn mark_finished(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    /// `true` once after the user finished changing the size.
    pub(super) fn take_finished(&self) -> bool {
        self.finished.swap(false, Ordering::Relaxed)
    }
}

/// Which sides of the window the user is dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sides {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

/// Corrects `[left, top, right, bottom]` to `aspect`, keeping the sides that are not dragged.
fn lock_aspect(
    rect: [i32; 4],
    sides: Sides,
    aspect: f64,
    min_long: i32,
    max_long: i32,
) -> [i32; 4] {
    let [left, top, right, bottom] = rect;
    let (w, h) = ((right - left) as f64, (bottom - top) as f64);
    let horizontal = sides.left || sides.right;
    let vertical = sides.top || sides.bottom;
    let wanted_h = match (horizontal, vertical) {
        (true, false) => w / aspect,
        (true, true) => h.max(w / aspect),
        _ => h,
    };
    // The long edge is the height in portrait and the width in landscape.
    let long_per_h = aspect.max(1.0);
    let long = (wanted_h * long_per_h).clamp(min_long as f64, max_long.max(min_long) as f64);
    let new_h = (long / long_per_h).round() as i32;
    let new_w = (long / long_per_h * aspect).round() as i32;
    let (left, right) = if sides.left {
        (right - new_w, right)
    } else {
        (left, left + new_w)
    };
    let (top, bottom) = if sides.top {
        (bottom - new_h, bottom)
    } else {
        (top, top + new_h)
    };
    [left, top, right, bottom]
}

#[cfg(target_os = "windows")]
mod hook {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP,
        WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_SIZING,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const SUBCLASS_ID: usize = 0x1D0C;

    pub(in super::super) fn install(window: &Window, state: &Arc<ResizeState>) -> bool {
        let Ok(handle) = window.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return false;
        };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        let data = Arc::into_raw(Arc::clone(state));
        // SAFETY: called on the thread that owns `hwnd`. `data` stays alive until `WM_NCDESTROY`.
        let installed =
            unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, data as usize) }
                .as_bool();
        if !installed {
            // SAFETY: Windows did not take the reference created just above.
            unsafe { drop(Arc::from_raw(data)) };
        }
        installed
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        let state = data as *const ResizeState;
        match msg {
            WM_SIZING => {
                DefSubclassProc(hwnd, msg, wparam, lparam);
                // SAFETY: `WM_SIZING` passes a valid, writable RECT; `state` lives until
                // `WM_NCDESTROY`.
                let (rect, state) = (&mut *(lparam.0 as *mut RECT), &*state);
                let edge = wparam.0 as u32;
                let sides = Sides {
                    left: [WMSZ_LEFT, WMSZ_TOPLEFT, WMSZ_BOTTOMLEFT].contains(&edge),
                    right: [WMSZ_RIGHT, WMSZ_TOPRIGHT, WMSZ_BOTTOMRIGHT].contains(&edge),
                    top: [WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT].contains(&edge),
                    bottom: [WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT].contains(&edge),
                };
                let [left, top, right, bottom] = lock_aspect(
                    [rect.left, rect.top, rect.right, rect.bottom],
                    sides,
                    f64::from_bits(state.aspect.load(Ordering::Relaxed)),
                    state.min_long_px.load(Ordering::Relaxed),
                    state.max_long_px.load(Ordering::Relaxed),
                );
                *rect = RECT {
                    left,
                    top,
                    right,
                    bottom,
                };
                state
                    .sized_long_px
                    .store((right - left).max(bottom - top), Ordering::Relaxed);
                state.sizing.store(true, Ordering::Relaxed);
                LRESULT(1)
            }
            WM_EXITSIZEMOVE => {
                // SAFETY: see above.
                let state = &*state;
                if state.sizing.swap(false, Ordering::Relaxed) {
                    state.mark_finished();
                }
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                // SAFETY: takes back the reference handed over in `install`; last message.
                drop(Arc::from_raw(state));
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}

/// Starts keeping the aspect ratio of `window`. Returns `false` if it is not supported.
pub(super) fn install(window: &Window, state: &Arc<ResizeState>) -> bool {
    #[cfg(target_os = "windows")]
    return hook::install(window, state);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, state);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Sides = Sides {
        left: false,
        right: false,
        top: false,
        bottom: false,
    };

    #[test]
    fn right_edge_drives_the_height() {
        let sides = Sides {
            right: true,
            ..NONE
        };
        assert_eq!(
            lock_aspect([100, 50, 400, 850], sides, 0.5, 300, 1000),
            [100, 50, 400, 650]
        );
    }

    #[test]
    fn top_left_corner_keeps_the_bottom_right_corner() {
        let sides = Sides {
            left: true,
            top: true,
            ..NONE
        };
        assert_eq!(
            lock_aspect([200, 250, 500, 850], sides, 0.5, 300, 1000),
            [200, 250, 500, 850]
        );
        assert_eq!(
            lock_aspect([300, 250, 500, 850], sides, 0.5, 300, 1000),
            [200, 250, 500, 850]
        );
    }

    #[test]
    fn size_stays_inside_the_limits() {
        let sides = Sides {
            bottom: true,
            ..NONE
        };
        assert_eq!(
            lock_aspect([0, 0, 400, 5000], sides, 0.5, 300, 1000),
            [0, 0, 500, 1000]
        );
        assert_eq!(
            lock_aspect([0, 0, 400, 10], sides, 0.5, 300, 1000),
            [0, 0, 150, 300]
        );
    }

    #[test]
    fn landscape_limits_apply_to_the_width() {
        let sides = Sides {
            right: true,
            ..NONE
        };
        assert_eq!(
            lock_aspect([0, 0, 3000, 400], sides, 2.0, 300, 1000),
            [0, 0, 1000, 500]
        );
    }
}
