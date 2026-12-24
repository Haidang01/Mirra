//! Native Windows Shell file & folder dialogs (`IFileOpenDialog`) using the existing `windows`
//! crate — zero external crates and zero forbidden PE imports (`ole32.dll` / `shell32.dll` only).

use std::path::{Path, PathBuf};

/// Opens a native Windows folder-picker dialog and returns the selected directory.
pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::pick_folder(title)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = title;
        None
    }
}

/// Opens a native Windows multi-file picker dialog and returns all selected file paths.
pub fn pick_files_dialog(title: &str) -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::pick_files(title)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = title;
        Vec::new()
    }
}

/// Opens the given folder in Windows File Explorer.
pub fn open_folder_in_explorer(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dir;
    }
}

/// Opens a downloaded/cached photo or video using the default Windows Photos / Media Player app.
pub fn open_file_with_default_app(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

/// Decodes JPEG or PNG bytes into a compact RGBA8 buffer scaled down to fit within `max_dim`
/// so egui renders crisp previews with minimal GPU texture memory.
pub fn decode_preview_rgba(bytes: &[u8], max_dim: u32) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < 8 {
        return None;
    }
    let (src_w, src_h, src_rgba) = if bytes.starts_with(&[0xFF, 0xD8]) {
        // Fast pure-Rust JPEG decode (covers iOS PhotoData thumbnails & .JPG photos)
        let mut decoder = zune_jpeg::JpegDecoder::new(bytes);
        let pixels = decoder.decode().ok()?;
        let info = decoder.info()?;
        let w = info.width as u32;
        let h = info.height as u32;
        if w == 0 || h == 0 {
            return None;
        }
        let rgba = match info.components {
            3 => {
                let mut out = Vec::with_capacity((w * h * 4) as usize);
                for chunk in pixels.chunks_exact(3) {
                    out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
                out
            }
            1 => {
                let mut out = Vec::with_capacity((w * h * 4) as usize);
                for &g in &pixels {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            4 => pixels,
            _ => return None,
        };
        (w, h, rgba)
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        (w, h, rgba.into_raw())
    } else {
        return None;
    };

    if src_w <= max_dim && src_h <= max_dim {
        return Some((src_w, src_h, src_rgba));
    }

    let scale = (max_dim as f32 / src_w.max(src_h) as f32).min(1.0);
    let dst_w = ((src_w as f32 * scale).round() as u32).max(1);
    let dst_h = ((src_h as f32 * scale).round() as u32).max(1);
    let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];
    for dy in 0..dst_h {
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64).min(src_h as u64 - 1) as usize;
        for dx in 0..dst_w {
            let sx = ((dx as u64 * src_w as u64) / dst_w as u64).min(src_w as u64 - 1) as usize;
            let si = (sy * src_w as usize + sx) * 4;
            let di = (dy as usize * dst_w as usize + dx as usize) * 4;
            dst[di..di + 4].copy_from_slice(&src_rgba[si..si + 4]);
        }
    }
    Some((dst_w, dst_h, dst))
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::path::PathBuf;
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    struct ComGuard(bool);
    impl ComGuard {
        fn init() -> Self {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                Self(hr.is_ok())
            }
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    unsafe fn pwstr_to_path(raw: PWSTR) -> Option<PathBuf> {
        if raw.is_null() {
            return None;
        }
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0 as *const _));
        path
    }

    pub(super) fn pick_folder(title: &str) -> Option<PathBuf> {
        let _com = ComGuard::init();
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
                .ok()?;
            let htitle = HSTRING::from(title);
            let _ = dialog.SetTitle(&htitle);
            dialog.Show(None).ok()?;
            let item = dialog.GetResult().ok()?;
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            pwstr_to_path(raw)
        }
    }

    pub(super) fn pick_files(title: &str) -> Vec<PathBuf> {
        let _com = ComGuard::init();
        unsafe {
            let Ok(dialog): windows::core::Result<IFileOpenDialog> =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            else {
                return Vec::new();
            };
            let Ok(opts) = dialog.GetOptions() else {
                return Vec::new();
            };
            let _ = dialog
                .SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
            let htitle = HSTRING::from(title);
            let _ = dialog.SetTitle(&htitle);
            if dialog.Show(None).is_err() {
                return Vec::new();
            }
            let Ok(items) = dialog.GetResults() else {
                return Vec::new();
            };
            let count = items.GetCount().unwrap_or(0);
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                if let Ok(item) = items.GetItemAt(i) {
                    if let Ok(raw) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                        if let Some(p) = pwstr_to_path(raw) {
                            out.push(p);
                        }
                    }
                }
            }
            out
        }
    }
}
