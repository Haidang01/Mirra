//! Bounded 50 MB local disk cache + fast square center-crop RGBA decoder for iPhone Grid thumbnails.

use crate::hub::dialogs::decode_preview_rgba;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

/// Maximum on-disk thumbnail cache budget (50 MB). When exceeded, oldest-modified thumbnails
/// are evicted down to `PRUNE_TARGET_BYTES` (45 MB).
pub const MAX_DISK_CACHE_BYTES: u64 = 50 * 1024 * 1024;
const PRUNE_TARGET_BYTES: u64 = 45 * 1024 * 1024;

static WRITES_SINCE_PRUNE: AtomicUsize = AtomicUsize::new(0);

/// Returns `%LOCALAPPDATA%\Mirra\thumb_cache` (or `~/.mirra/thumb_cache`).
pub fn thumb_cache_dir() -> PathBuf {
    mirra_core::platform_paths::app_data_dir().join("thumb_cache")
}

/// Computes a collision-resistant 128-bit FNV-1a cache filename for `(device_key, remote_path)`.
pub fn thumb_cache_filename(device_key: &str, remote_path: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0xaf63dc4c8601ec8c;
    for &b in device_key
        .as_bytes()
        .iter()
        .chain(std::iter::once(&0u8))
        .chain(remote_path.as_bytes())
    {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 = h2.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(b);
    }
    format!("{h1:016x}_{h2:016x}.img")
}

/// Reads cached thumbnail bytes from disk if present.
pub fn read_cached_thumb(device_key: &str, remote_path: &str) -> Option<Vec<u8>> {
    let path = thumb_cache_dir().join(thumb_cache_filename(device_key, remote_path));
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        None
    } else {
        Some(bytes)
    }
}

/// Persists thumbnail bytes into the bounded 50 MB disk cache and periodically evicts oldest files.
pub fn write_cached_thumb(device_key: &str, remote_path: &str, bytes: &[u8]) {
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return;
    }
    let dir = thumb_cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let final_path = dir.join(thumb_cache_filename(device_key, remote_path));
    let tmp_path = dir.join(format!(
        "{}.tmp",
        thumb_cache_filename(device_key, remote_path)
    ));
    if std::fs::write(&tmp_path, bytes).is_ok() {
        let _ = std::fs::rename(&tmp_path, &final_path).or_else(|_| {
            let _ = std::fs::remove_file(&final_path);
            std::fs::rename(&tmp_path, &final_path)
        });
    }
    if WRITES_SINCE_PRUNE.fetch_add(1, Ordering::Relaxed) % 16 == 15 {
        prune_disk_cache_if_needed(&dir, MAX_DISK_CACHE_BYTES, PRUNE_TARGET_BYTES);
    }
}

/// Evicts oldest-modified files in `dir` whenever total size exceeds `max_bytes`.
pub fn prune_disk_cache_if_needed(dir: &Path, max_bytes: u64, target_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        total = total.saturating_add(len);
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((path, len, modified));
    }
    if total <= max_bytes {
        return;
    }
    // Oldest files first
    files.sort_by_key(|(_, _, t)| *t);
    for (path, len, _) in files {
        if total <= target_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Decodes JPEG/PNG bytes and center-crops (`aspect-fill`) into a crisp square `target_px × target_px`
/// RGBA8 buffer ideal for 4-column Apple Photos grid tiles.
pub fn decode_square_thumb_rgba(bytes: &[u8], target_px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (src_w, src_h, src_rgba) = decode_preview_rgba(bytes, target_px.saturating_mul(2))?;
    if src_w == 0 || src_h == 0 || target_px == 0 {
        return None;
    }
    let side = src_w.min(src_h);
    let off_x = (src_w - side) / 2;
    let off_y = (src_h - side) / 2;
    let out_dim = side.min(target_px).max(1);

    let mut dst = vec![0u8; (out_dim * out_dim * 4) as usize];
    for dy in 0..out_dim {
        let sy = (off_y + ((dy as u64 * side as u64) / out_dim as u64) as u32).min(src_h - 1);
        for dx in 0..out_dim {
            let sx = (off_x + ((dx as u64 * side as u64) / out_dim as u64) as u32).min(src_w - 1);
            let si = ((sy * src_w + sx) * 4) as usize;
            let di = ((dy * out_dim + dx) * 4) as usize;
            dst[di..di + 4].copy_from_slice(&src_rgba[si..si + 4]);
        }
    }
    Some((out_dim, out_dim, dst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_cache_key_is_stable_and_distinct() {
        let a = thumb_cache_filename("udid-1", "/DCIM/104APPLE/IMG_0001.HEIC");
        let b = thumb_cache_filename("udid-1", "/DCIM/104APPLE/IMG_0002.HEIC");
        let c = thumb_cache_filename("udid-2", "/DCIM/104APPLE/IMG_0001.HEIC");
        assert_eq!(
            a,
            thumb_cache_filename("udid-1", "/DCIM/104APPLE/IMG_0001.HEIC")
        );
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert!(a.ends_with(".img"));
    }

    #[test]
    fn prune_evicts_oldest_files_down_to_target() {
        let tmp =
            std::env::temp_dir().join(format!("mirra_thumb_prune_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        std::fs::write(tmp.join("a.img"), vec![1u8; 40]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(tmp.join("b.img"), vec![2u8; 40]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(tmp.join("c.img"), vec![3u8; 40]).unwrap();

        prune_disk_cache_if_needed(&tmp, 100, 80);
        assert!(!tmp.join("a.img").exists());
        assert!(tmp.join("b.img").exists());
        assert!(tmp.join("c.img").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
