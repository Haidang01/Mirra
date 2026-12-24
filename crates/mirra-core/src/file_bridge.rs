//! Shared types and pure formatting/classification helpers for the Native File & Media Bridge.

use crate::i18n::ResolvedLanguage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// User-selectable transport mode for the Native File & Media Bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileBridgeTransportMode {
    /// Prefer USB when plugged in; automatically switch to Direct Wi-Fi TCP / Wi-Fi RSD when unplugged.
    #[default]
    Auto,
    /// Require USB cable (`usbmuxd`).
    Usb,
    /// Force Wi-Fi (Direct TCP 62078 fast-path -> encrypted RSD fallback) even when a USB cable is connected.
    Wifi,
}

impl FileBridgeTransportMode {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Auto, ResolvedLanguage::Vi) => "Tự động",
            (Self::Auto, ResolvedLanguage::En) => "Auto",
            (Self::Usb, _) => "USB",
            (Self::Wifi, _) => "Wi-Fi",
        }
    }

    pub const fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Transport used by the File & Media Bridge session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileBridgeTransport {
    Usb,
    Wifi,
}

impl FileBridgeTransport {
    pub const fn label_vi(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Wifi => "Wi-Fi",
        }
    }
}

/// iPhone filesystem capacity snapshot reported by AFC (`GetDevInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStorageInfo {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub transport: FileBridgeTransport,
    #[serde(default)]
    pub transport_detail_vi: String,
    pub device_name: String,
}

impl DeviceStorageInfo {
    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }

    pub fn used_ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes() as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// Media item kind discovered inside iPhone `/DCIM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Photo,
    Video,
}

impl MediaKind {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Photo, ResolvedLanguage::Vi) => "Ảnh",
            (Self::Photo, ResolvedLanguage::En) => "Photo",
            (Self::Video, _) => "Video",
        }
    }

    pub const fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Display layout mode for the `Ảnh & Video` sub-view in `Tệp tin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaViewMode {
    /// 4-column Apple Photos-style square thumbnail grid (lazy-loaded per visible viewport).
    #[default]
    Grid,
    /// Compact text list with full filename, date, and file size.
    List,
}

impl MediaViewMode {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Grid, ResolvedLanguage::Vi) => "Lưới",
            (Self::Grid, ResolvedLanguage::En) => "Grid",
            (Self::List, ResolvedLanguage::Vi) => "Danh sách",
            (Self::List, ResolvedLanguage::En) => "List",
        }
    }

    pub const fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Filter pill for the Photos & Videos view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaFilter {
    #[default]
    All,
    Photos,
    Videos,
}

impl MediaFilter {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::All, ResolvedLanguage::Vi) => "Tất cả",
            (Self::All, ResolvedLanguage::En) => "All",
            (Self::Photos, ResolvedLanguage::Vi) => "Ảnh",
            (Self::Photos, ResolvedLanguage::En) => "Photos",
            (Self::Videos, ResolvedLanguage::Vi) => "Video",
            (Self::Videos, ResolvedLanguage::En) => "Videos",
        }
    }
}

/// A single photo or video discovered in iPhone `/DCIM` (flattened across `100APPLE`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub remote_path: String,
    pub name: String,
    pub size_bytes: u64,
    pub modified_unix: i64,
    pub modified_label: String,
    pub kind: MediaKind,
}

/// An installed iOS app that exposes `UIFileSharingEnabled` (Finder / Files sharing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareableApp {
    pub bundle_id: String,
    pub display_name: String,
}

/// Entry inside an app's `/Documents` container (`House Arrest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFileEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix: i64,
    pub modified_label: String,
}

/// Snapshot loaded when refreshing the File Bridge tab (storage + media + shareable apps).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileBridgeOverview {
    pub storage: DeviceStorageInfo,
    pub media: Vec<MediaItem>,
    pub apps: Vec<ShareableApp>,
}

/// Direction of an active or completed file transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Download,
    Upload,
}

/// Live progress update emitted during chunked upload/download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferProgress {
    pub direction: TransferDirection,
    pub current_file: String,
    pub files_done: usize,
    pub files_total: usize,
    pub files_skipped: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub speed_mbps: f32,
}

impl TransferProgress {
    pub fn fraction(&self) -> f32 {
        if self.bytes_total > 0 {
            (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0) as f32
        } else if self.files_total > 0 {
            (self.files_done as f64 / self.files_total as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }
}

/// Final outcome reported when a transfer batch finishes or is cancelled.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferSummary {
    pub direction: TransferDirection,
    pub files_transferred: usize,
    pub files_skipped: usize,
    pub bytes_transferred: u64,
    pub destination_label: String,
    pub destination_dir: Option<PathBuf>,
    pub cancelled: bool,
}

/// Classifies an iPhone `/DCIM` filename into `Photo` or `Video`.
/// Returns `None` for sidecar metadata files (`.AAE`, `.plist`, `.thm`, hidden dotfiles).
pub fn classify_media_kind(filename: &str) -> Option<MediaKind> {
    if filename.starts_with('.') {
        return None;
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "heic" | "heif" | "jpg" | "jpeg" | "png" | "dng" | "webp" | "gif" | "tif" | "tiff" => {
            Some(MediaKind::Photo)
        }
        "mov" | "mp4" | "m4v" | "3gp" => Some(MediaKind::Video),
        _ => None,
    }
}

/// Formats a byte count into a human-friendly size string (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Returns the default Windows destination folder for exported iPhone photos & files (`Pictures\Mirra`).
pub fn default_file_bridge_export_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let trimmed = profile.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("Pictures").join("Mirra");
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("Pictures").join("Mirra");
        }
    }
    PathBuf::from("Mirra-Files")
}

/// Sanitizes a single remote filename or new folder name so path traversal (`..`, `/`, `\`) is impossible.
pub fn sanitize_remote_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            other => other,
        })
        .collect();
    let clean = clean.trim().trim_matches('.');
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

/// Checks whether a local file already matches an exported remote file.
/// When `expected_size > 0`, verifies exact byte length; when `expected_size == 0`
/// (lazy-metadata Wi-Fi scan items), treats any existing non-empty file with the same name as exported.
pub fn is_already_exported_locally(dest_path: &Path, expected_size: u64) -> bool {
    std::fs::metadata(dest_path)
        .map(|m| {
            m.is_file()
                && if expected_size > 0 {
                    m.len() == expected_size
                } else {
                    m.len() > 0
                }
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_iphone_dcim_photos_videos_and_ignores_sidecars() {
        assert_eq!(classify_media_kind("IMG_4821.HEIC"), Some(MediaKind::Photo));
        assert_eq!(classify_media_kind("IMG_4821.jpg"), Some(MediaKind::Photo));
        assert_eq!(classify_media_kind("IMG_4821.DNG"), Some(MediaKind::Photo));
        assert_eq!(classify_media_kind("IMG_4822.MOV"), Some(MediaKind::Video));
        assert_eq!(classify_media_kind("clip.mp4"), Some(MediaKind::Video));
        assert_eq!(classify_media_kind("IMG_4821.AAE"), None);
        assert_eq!(classify_media_kind(".DS_Store"), None);
    }

    #[test]
    fn formats_byte_sizes_readably() {
        assert_eq!(format_bytes_human(512), "512 B");
        assert_eq!(format_bytes_human(2048), "2 KB");
        assert_eq!(format_bytes_human(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes_human(128 * 1024 * 1024 * 1024), "128.0 GB");
    }

    #[test]
    fn sanitizes_folder_names_against_path_traversal() {
        assert_eq!(sanitize_remote_name(".."), None);
        assert_eq!(sanitize_remote_name("  "), None);
        assert_eq!(
            sanitize_remote_name("Tài liệu 2026"),
            Some("Tài liệu 2026".to_string())
        );
        assert_eq!(
            sanitize_remote_name("../secret/a:b"),
            Some("_secret_a_b".to_string())
        );
    }
}
