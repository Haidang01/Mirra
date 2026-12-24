//! CWD-independent platform path policy & atomic file writes.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Resolves the canonical per-user application data directory (`%LOCALAPPDATA%\Mirra` on Windows,
/// `$XDG_DATA_HOME/mirra` or `~/.mirra` on Unix) using `var_os` (Unicode-safe, CWD-independent).
pub fn app_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = non_empty_env("LOCALAPPDATA") {
            return PathBuf::from(local).join("Mirra");
        }
        if let Some(profile) = non_empty_env("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Mirra");
        }
    }

    if let Some(xdg) = non_empty_env("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("mirra");
    }
    if let Some(home) = non_empty_env("HOME") {
        return PathBuf::from(home).join(".mirra");
    }
    std::env::temp_dir().join("Mirra")
}

/// Resolves the user's Pictures/Mirra screenshot output directory (never defaults to CWD / Program Files).
pub fn screenshots_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = non_empty_env("USERPROFILE") {
            let pics = PathBuf::from(&profile).join("Pictures");
            if pics.exists() {
                return pics.join("Mirra");
            }
            return PathBuf::from(profile).join("Mirra-Screenshots");
        }
    }
    if let Some(home) = non_empty_env("HOME") {
        let pics = PathBuf::from(&home).join("Pictures");
        if pics.exists() {
            return pics.join("Mirra");
        }
    }
    app_data_dir().join("screenshots")
}

/// Resolves the OS Fonts directory dynamically (`%SystemRoot%\Fonts` / `%WINDIR%\Fonts` on Windows)
/// instead of hardcoding `C:\Windows\Fonts`.
pub fn system_fonts_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = non_empty_env("SystemRoot").or_else(|| non_empty_env("WINDIR")) {
            return PathBuf::from(root).join("Fonts");
        }
        PathBuf::from(r"C:\Windows\Fonts")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("/usr/share/fonts/truetype/dejavu")
    }
}

/// Atomically writes `data` to `path` by writing & flushing a sibling temporary file in the same
/// directory and renaming it into place, preventing torn/corrupted config or cache files.
pub fn atomic_write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "atomic_write_file requires a path with a parent directory",
        )
    })?;
    std::fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("mirra.dat");
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{nanos}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    // On Windows, std::fs::rename fails if destination exists on older filesystems/shares;
    // handle replace cleanly while keeping temp file intact on failure.
    match std::fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(target_os = "windows")]
            {
                if path.exists() {
                    let backup = parent.join(format!(".{file_name}.bak.{pid}.{nanos}"));
                    if std::fs::rename(path, &backup).is_ok() {
                        match std::fs::rename(&tmp_path, path) {
                            Ok(()) => {
                                let _ = std::fs::remove_file(&backup);
                                return Ok(());
                            }
                            Err(e2) => {
                                let _ = std::fs::rename(&backup, path);
                                let _ = std::fs::remove_file(&tmp_path);
                                return Err(e2);
                            }
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&tmp_path);
            Err(rename_err)
        }
    }
}

fn non_empty_env(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_existing_file_cleanly() {
        let dir = std::env::temp_dir().join(format!("mirra-atomic-test-{}", std::process::id()));
        let target = dir.join("config.json");
        atomic_write_file(&target, br#"{"v":1}"#).expect("first write");
        assert_eq!(std::fs::read(&target).unwrap(), br#"{"v":1}"#);
        atomic_write_file(&target, br#"{"v":2}"#).expect("second overwrite");
        assert_eq!(std::fs::read(&target).unwrap(), br#"{"v":2}"#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolved_paths_are_absolute_and_cwd_independent() {
        let app = app_data_dir();
        assert!(app.is_absolute(), "app_data_dir must be absolute: {app:?}");
        let shots = screenshots_dir();
        assert!(
            shots.is_absolute(),
            "screenshots_dir must be absolute: {shots:?}"
        );
    }
}
