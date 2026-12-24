use crate::libavcodec_eld::is_experimental_libavcodec_available;
use std::path::PathBuf;

/// Auto-discovers an external `ffmpeg` binary without flashing a console window.
/// Search order:
/// 1. `MIRRA_FFMPEG_PATH` environment variable (if set and existing)
/// 2. `ffmpeg.exe` placed next to `mirra.exe`
/// 3. `PATH` entries (`ffmpeg.exe` on Windows, `ffmpeg` on Unix)
/// 4. Common Windows user package-manager shims (Scoop, WinGet)
pub fn discover_ffmpeg_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("MIRRA_FFMPEG_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    let bin_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let scoop = PathBuf::from(&profile)
                .join("scoop")
                .join("shims")
                .join("ffmpeg.exe");
            if scoop.is_file() {
                return Some(scoop);
            }
        }
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let winget = PathBuf::from(&local_app)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("ffmpeg.exe");
            if winget.is_file() {
                return Some(winget);
            }
        }
    }

    None
}

/// Backend preference for CoreDevice PT 101 AAC-ELD decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioDecoderBackendPreference {
    /// Prefer experimental direct in-process `libavcodec` (zero Matroska, zero subprocess) when
    /// available; automatically fall back to verified external `ffmpeg.exe`.
    #[default]
    Auto,
    /// Require direct in-process `libavcodec` (static embedded or sidecar DLL).
    Libavcodec,
    /// Force verified external `ffmpeg.exe` fallback (Matroska pipe).
    ExternalFfmpeg,
}

impl AudioDecoderBackendPreference {
    pub fn from_env() -> Self {
        match std::env::var("MIRRA_AUDIO_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "ffmpeg" | "external" => Self::ExternalFfmpeg,
            "libavcodec" | "direct" | "embedded" => Self::Libavcodec,
            _ => Self::Auto,
        }
    }
}

/// Returns `true` if an external `ffmpeg` decoder is currently discoverable on this machine.
pub fn is_external_ffmpeg_available() -> bool {
    discover_ffmpeg_binary().is_some()
}

/// Returns `true` if ANY CoreDevice AAC-ELD decoder backend is available (experimental in-process
/// `libavcodec` static/DLL OR external `ffmpeg.exe`).
pub fn is_any_audio_decoder_available() -> bool {
    is_experimental_libavcodec_available() || is_external_ffmpeg_available()
}
