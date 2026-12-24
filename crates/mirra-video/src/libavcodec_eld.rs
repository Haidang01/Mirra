//! Experimental Direct Minimal-LGPL `libavcodec` AAC-ELD Decoder (Phase 4 / Internal Testing).
//!
//! Eliminates both the Matroska (EBML) wrapper and the external `ffmpeg.exe` subprocess by
//! decoding raw CoreDevice PT 101 AAC-ELD Access Units directly to interleaved `f32` PCM
//! in-process via FFmpeg LGPL `libavcodec` (`AV_CODEC_ID_AAC` + `ASC = [0xF8, 0xE6, 0x50, 0x00]`).
//!
//! Supports two modes:
//! 1. **Static embedded single-EXE** (`--features experimental-libavcodec-static` +
//!    `MIRRA_LIBAVCODEC_STATIC_DIR`): links `libmirra_eld_shim.a` + `libavcodec.a` + `libavutil.a`
//!    directly into `mirra.exe` (zero sidecar DLLs, zero `ffmpeg.exe`).
//! 2. **Dynamic LGPL sidecar** (default MIT build): dynamically loads optional
//!    `mirra_eld_libavcodec.dll` (next to `mirra.exe` or in `MIRRA_LIBAVCODEC_DIR`) via
//!    `LoadLibraryExW` with zero direct PE import table dependency.
//!
//! Licensing / Patent Notice:
//! - Mirra's own source code (`libavcodec_eld.rs`, `c/mirra_eld_shim.c`) remains **MIT**.
//! - Public binary redistribution of builds embedding or bundling FFmpeg LGPL `libavcodec`
//!   remains gated by **LGPL v2.1 compliance** (relinking / DLL replaceability + license/source
//!   offer) and **ISO/IEC 14496-3 (Via LA AAC-ELD) patent licensing review**.

use mirra_core::{MirraError, Result};
use std::ffi::c_void;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibavcodecLinkMode {
    StaticEmbedded,
    DynamicSidecar(PathBuf),
}

impl LibavcodecLinkMode {
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::StaticEmbedded => "libavcodec-static",
            Self::DynamicSidecar(_) => "libavcodec-dll",
        }
    }
}

#[allow(dead_code)]
type FnOpen = unsafe extern "C" fn(*const u8, u32, u32, u32) -> *mut c_void;
type FnDecode =
    unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut f32, u32, *mut u32, *mut u32) -> i32;
type FnFlush = unsafe extern "C" fn(*mut c_void);
type FnClose = unsafe extern "C" fn(*mut c_void);

#[cfg(feature = "experimental-libavcodec-static")]
extern "C" {
    fn mirra_eld_open(
        asc: *const u8,
        asc_len: u32,
        sample_rate_hz: u32,
        channels: u32,
    ) -> *mut c_void;
    fn mirra_eld_decode_f32(
        dec: *mut c_void,
        au: *const u8,
        au_len: u32,
        out_pcm: *mut f32,
        out_pcm_cap_samples: u32,
        out_sample_rate_hz: *mut u32,
        out_channels: *mut u32,
    ) -> i32;
    fn mirra_eld_flush(dec: *mut c_void);
    fn mirra_eld_close(dec: *mut c_void);
}

#[cfg(windows)]
fn discover_dynamic_shim_dll() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("MIRRA_LIBAVCODEC_DIR") {
        let p = PathBuf::from(dir.trim()).join("mirra_eld_libavcodec.dll");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("mirra_eld_libavcodec.dll");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    // The bundled HEVC DLL exports the same AAC-ELD functions.
    crate::ffmpeg_hevc::discover_ffmpeg_dll()
}

#[cfg(not(windows))]
fn discover_dynamic_shim_dll() -> Option<PathBuf> {
    None
}

/// Returns `true` if either the statically embedded or dynamic sidecar `libavcodec` AAC-ELD
/// decoder is available in this runtime environment.
pub fn is_experimental_libavcodec_available() -> bool {
    if cfg!(feature = "experimental-libavcodec-static") {
        return true;
    }
    discover_dynamic_shim_dll().is_some()
}

struct DynamicModuleGuard {
    #[cfg(windows)]
    module: windows::Win32::Foundation::HMODULE,
}

#[cfg(windows)]
impl Drop for DynamicModuleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::FreeLibrary(self.module);
        }
    }
}

// SAFETY: `HMODULE` is an OS process-wide DLL handle safely freed from any thread on Drop.
unsafe impl Send for DynamicModuleGuard {}

/// Direct in-process FFmpeg LGPL `libavcodec` AAC-ELD decoder (zero Matroska, zero subprocess).
pub struct LibavcodecEldDecoder {
    handle: *mut c_void,
    fn_decode: FnDecode,
    fn_flush: Option<FnFlush>,
    fn_close: FnClose,
    mode: LibavcodecLinkMode,
    _module_guard: Option<DynamicModuleGuard>,
}

// SAFETY: `MirraEldDecoder` owns an isolated `AVCodecContext` accessed exclusively via `&mut self`.
unsafe impl Send for LibavcodecEldDecoder {}

impl Drop for LibavcodecEldDecoder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.fn_close)(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl LibavcodecEldDecoder {
    /// Opens an in-process AAC-ELD decoder configured with MPEG-4 `AudioSpecificConfig` (`asc`).
    /// Prefers statically embedded `libavcodec` when compiled with `experimental-libavcodec-static`,
    /// otherwise dynamically loads optional `mirra_eld_libavcodec.dll`.
    pub fn open(asc: &[u8], sample_rate_hz: u32, channels: u16) -> Result<Self> {
        #[cfg(feature = "experimental-libavcodec-static")]
        {
            let handle = unsafe {
                mirra_eld_open(
                    asc.as_ptr(),
                    asc.len() as u32,
                    sample_rate_hz,
                    channels as u32,
                )
            };
            if handle.is_null() {
                return Err(MirraError::Video(
                    "Static libavcodec failed to open AAC-ELD decoder".into(),
                ));
            }
            return Ok(Self {
                handle,
                fn_decode: mirra_eld_decode_f32,
                fn_flush: Some(mirra_eld_flush),
                fn_close: mirra_eld_close,
                mode: LibavcodecLinkMode::StaticEmbedded,
                _module_guard: None,
            });
        }

        #[cfg(all(windows, not(feature = "experimental-libavcodec-static")))]
        {
            let Some(dll_path) = discover_dynamic_shim_dll() else {
                return Err(MirraError::Video(
                    "Dynamic libavcodec shim DLL (`mirra_eld_libavcodec.dll`) not found".into(),
                ));
            };
            Self::open_dynamic_windows(dll_path, asc, sample_rate_hz, channels)
        }

        #[cfg(all(not(windows), not(feature = "experimental-libavcodec-static")))]
        {
            let _ = (asc, sample_rate_hz, channels);
            Err(MirraError::Video(
                "Experimental libavcodec backend not enabled on this platform".into(),
            ))
        }
    }

    #[cfg(all(windows, not(feature = "experimental-libavcodec-static")))]
    fn open_dynamic_windows(
        dll_path: PathBuf,
        asc: &[u8],
        sample_rate_hz: u32,
        channels: u16,
    ) -> Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::{PCSTR, PCWSTR};
        use windows::Win32::System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH,
        };

        let wide: Vec<u16> = dll_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let module =
            unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
                .map_err(|e| {
                MirraError::Video(format!(
                    "LoadLibraryExW('{}') failed: {e}",
                    dll_path.display()
                ))
            })?;

        let guard = DynamicModuleGuard { module };
        let sym_open = unsafe { GetProcAddress(module, PCSTR(c"mirra_eld_open".as_ptr().cast())) }
            .ok_or_else(|| MirraError::Video("Missing export `mirra_eld_open`".into()))?;
        let sym_decode =
            unsafe { GetProcAddress(module, PCSTR(c"mirra_eld_decode_f32".as_ptr().cast())) }
                .ok_or_else(|| MirraError::Video("Missing export `mirra_eld_decode_f32`".into()))?;
        let sym_flush =
            unsafe { GetProcAddress(module, PCSTR(c"mirra_eld_flush".as_ptr().cast())) };
        let sym_close =
            unsafe { GetProcAddress(module, PCSTR(c"mirra_eld_close".as_ptr().cast())) }
                .ok_or_else(|| MirraError::Video("Missing export `mirra_eld_close`".into()))?;

        let fn_open: FnOpen = unsafe { std::mem::transmute(sym_open) };
        let fn_decode: FnDecode = unsafe { std::mem::transmute(sym_decode) };
        let fn_flush: Option<FnFlush> = sym_flush.map(|sym| unsafe { std::mem::transmute(sym) });
        let fn_close: FnClose = unsafe { std::mem::transmute(sym_close) };

        let handle = unsafe {
            fn_open(
                asc.as_ptr(),
                asc.len() as u32,
                sample_rate_hz,
                channels as u32,
            )
        };
        if handle.is_null() {
            return Err(MirraError::Video(format!(
                "Dynamic libavcodec ('{}') failed to open AAC-ELD decoder",
                dll_path.display()
            )));
        }

        Ok(Self {
            handle,
            fn_decode,
            fn_flush,
            fn_close,
            mode: LibavcodecLinkMode::DynamicSidecar(dll_path),
            _module_guard: Some(guard),
        })
    }

    pub fn mode(&self) -> &LibavcodecLinkMode {
        &self.mode
    }

    /// Flushes internal `AVCodecContext` MDCT / overlap state after large RTP discontinuities
    /// or consecutive decode errors.
    pub fn flush(&mut self) {
        if let (false, Some(f)) = (self.handle.is_null(), self.fn_flush) {
            unsafe {
                f(self.handle);
            }
        }
    }

    /// Decodes one raw AAC-ELD Access Unit directly into interleaved `f32` PCM in `out_pcm`.
    /// Returns `(sample_rate_hz, channels)` of the decoded frame.
    pub fn decode_au_f32(&mut self, au: &[u8], out_pcm: &mut Vec<f32>) -> Result<(u32, u16)> {
        // Reserve capacity for up to 2048 frames x 2ch (CoreDevice ELD uses 480 frames x 2ch = 960)
        const MAX_OUT_SAMPLES: usize = 4096;
        out_pcm.resize(MAX_OUT_SAMPLES, 0.0);

        let mut sr: u32 = 48_000;
        let mut ch: u32 = 2;
        let n = unsafe {
            (self.fn_decode)(
                self.handle,
                au.as_ptr(),
                au.len() as u32,
                out_pcm.as_mut_ptr(),
                MAX_OUT_SAMPLES as u32,
                &mut sr,
                &mut ch,
            )
        };
        if n < 0 {
            out_pcm.clear();
            return Err(MirraError::Video(format!(
                "libavcodec AAC-ELD decode error code {n}"
            )));
        }
        out_pcm.truncate(n as usize);
        // Sanitize non-finite samples so NaN/Inf can never poison downstream resampler/ring state.
        for s in out_pcm.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        Ok((sr, ch as u16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_mode_labels_are_stable() {
        assert_eq!(
            LibavcodecLinkMode::StaticEmbedded.short_label(),
            "libavcodec-static"
        );
        assert_eq!(
            LibavcodecLinkMode::DynamicSidecar(PathBuf::from("test.dll")).short_label(),
            "libavcodec-dll"
        );
    }

    #[cfg(feature = "experimental-libavcodec-static")]
    #[test]
    fn static_libavcodec_decodes_real_coredevice_eld_silence_au_to_480_stereo_frames() {
        let asc = [0xF8u8, 0xE6, 0x50, 0x00];
        let silence_au = [0x00u8, 0x68, 0x34, 0x00];
        let mut dec = LibavcodecEldDecoder::open(&asc, 48_000, 2)
            .expect("static libavcodec AAC-ELD decoder must open");
        assert_eq!(*dec.mode(), LibavcodecLinkMode::StaticEmbedded);

        let mut pcm = Vec::new();
        let (sr, ch) = dec
            .decode_au_f32(&silence_au, &mut pcm)
            .expect("must decode real 4-byte CoreDevice ELD silence AU");
        assert_eq!(sr, 48_000);
        assert_eq!(ch, 2);
        assert_eq!(pcm.len(), 480 * 2);
        assert!(pcm.iter().all(|s| s.is_finite()));

        // Verify padded input handles truncated/corrupt AU safely and flush resets cleanly
        let corrupt = [0xFFu8, 0xF1];
        let _ = dec.decode_au_f32(&corrupt, &mut pcm);
        dec.flush();
        let (sr2, ch2) = dec
            .decode_au_f32(&silence_au, &mut pcm)
            .expect("decoder must recover cleanly after flush");
        assert_eq!(sr2, 48_000);
        assert_eq!(ch2, 2);
        assert_eq!(pcm.len(), 480 * 2);
    }
}
