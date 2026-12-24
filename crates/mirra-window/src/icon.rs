use crate::icon_art;
use winit::window::{Icon, WindowAttributes};

/// Sets the icon of the title bar and of the taskbar. Without the second one Windows takes the
/// icon it remembers for the exe, which can be an outdated one.
pub fn with_app_icon(attributes: WindowAttributes) -> WindowAttributes {
    let size = 64u32;
    let Ok(icon) = Icon::from_rgba(icon_art::render(size), size, size) else {
        return attributes;
    };
    #[cfg(target_os = "windows")]
    let attributes = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attributes.with_taskbar_icon(Some(icon.clone()))
    };
    attributes.with_window_icon(Some(icon))
}
