//! HEVC decoding through FFmpeg's LGPL `libavcodec`, loaded at run time from `mirra_ffmpeg.dll`.
//!
//! The DLL sits next to the executable (or in `MIRRA_LIBAVCODEC_DIR`) and only holds the HEVC and
//! AAC decoders, so no paid Windows codec is needed. Users can replace it with their own build.

use crate::decoder::{DecoderError, DecoderStage};
use crate::wmf::{DecodedNv12Frame, MAX_ANNEX_B_INPUT_BYTES};
use mirra_core::{ColorRange, FrameBufferPool};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

pub const FFMPEG_DLL_NAME: &str = "mirra_ffmpeg.dll";
const ABI_VERSION: u32 = 1;
/// Row alignment `wgpu` needs for texture uploads; matching it avoids a repack per frame.
const GPU_ROW_ALIGN: u32 = 256;
const MAX_DIMENSION: u32 = 8192;

#[repr(C)]
#[derive(Default)]
struct FrameInfo {
    width: u32,
    height: u32,
    color_range: u32,
}

#[derive(Clone, Copy)]
struct Api {
    open: unsafe extern "C" fn(u32) -> *mut c_void,
    decode: unsafe extern "C" fn(*mut c_void, *const u8, u32, i64, *mut FrameInfo) -> i32,
    copy_nv12: unsafe extern "C" fn(*mut c_void, *mut u8, u32, usize) -> i32,
    flush: unsafe extern "C" fn(*mut c_void),
    close: unsafe extern "C" fn(*mut c_void),
}

/// Finds the shared FFmpeg DLL: `MIRRA_LIBAVCODEC_DIR` first, then the executable's own folder.
pub(crate) fn discover_ffmpeg_dll() -> Option<PathBuf> {
    let from_env = std::env::var_os("MIRRA_LIBAVCODEC_DIR").map(PathBuf::from);
    let from_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()));
    from_env
        .into_iter()
        .chain(from_exe)
        .map(|dir| dir.join(FFMPEG_DLL_NAME))
        .find(|path| path.is_file())
}

/// Loads the DLL once and keeps it for the life of the process.
fn api() -> Result<Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(load_api).clone()
}

#[cfg(windows)]
fn load_api() -> Result<Api, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH,
    };

    let path = discover_ffmpeg_dll().ok_or_else(|| format!("{FFMPEG_DLL_NAME} not found"))?;
    // LOAD_WITH_ALTERED_SEARCH_PATH is only defined for absolute paths.
    let path = std::path::absolute(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let module =
        unsafe { LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map_err(|e| format!("cannot load {}: {e}", path.display()))?;

    let symbol = |name: &std::ffi::CStr| {
        unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast())) }
            .ok_or_else(|| format!("{} has no export {name:?}", path.display()))
    };

    // SAFETY: the signatures match c/mirra_hevc_shim.c, and the ABI version is checked before
    // any function that depends on them is called.
    unsafe {
        let abi_version: unsafe extern "C" fn() -> u32 =
            std::mem::transmute(symbol(c"mirra_hevc_abi_version")?);
        let found = abi_version();
        if found != ABI_VERSION {
            return Err(format!(
                "{} has ABI version {found}, expected {ABI_VERSION}",
                path.display()
            ));
        }
        Ok(Api {
            open: std::mem::transmute(symbol(c"mirra_hevc_open")?),
            decode: std::mem::transmute(symbol(c"mirra_hevc_decode")?),
            copy_nv12: std::mem::transmute(symbol(c"mirra_hevc_copy_nv12")?),
            flush: std::mem::transmute(symbol(c"mirra_hevc_flush")?),
            close: std::mem::transmute(symbol(c"mirra_hevc_close")?),
        })
    }
}

#[cfg(not(windows))]
fn load_api() -> Result<Api, String> {
    Err("the FFmpeg HEVC decoder is only packaged for Windows".into())
}

/// Software HEVC decoder. Output is NV12 with rows aligned for direct GPU upload.
pub struct FfmpegHevcDecoder {
    api: Api,
    handle: *mut c_void,
    pool: FrameBufferPool,
    /// Pictures before the first random-access point would only show grey garbage.
    waiting_for_irap: bool,
}

// SAFETY: the handle owns its own AVCodecContext and is only used through `&mut self`.
unsafe impl Send for FfmpegHevcDecoder {}

impl FfmpegHevcDecoder {
    pub fn open() -> Result<Self, DecoderError> {
        let init_error = |detail: String| DecoderError::DecodeFailed {
            stage: DecoderStage::PlatformLoad,
            hresult: None,
            detail,
        };
        let api = api().map_err(init_error)?;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 4));
        let handle = unsafe { (api.open)(threads as u32) };
        if handle.is_null() {
            return Err(init_error("FFmpeg could not open its HEVC decoder".into()));
        }
        Ok(Self {
            api,
            handle,
            pool: FrameBufferPool::default(),
            waiting_for_irap: true,
        })
    }

    /// Decodes one Annex-B access unit and returns the newest finished picture, if any.
    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        pts_100ns: i64,
    ) -> Result<Option<DecodedNv12Frame>, DecoderError> {
        if annex_b.is_empty() {
            return Ok(None);
        }
        let failed = |detail: String| DecoderError::DecodeFailed {
            stage: DecoderStage::Decode,
            hresult: None,
            detail,
        };
        if annex_b.len() > MAX_ANNEX_B_INPUT_BYTES {
            return Err(failed(format!(
                "access unit of {} bytes exceeds the {MAX_ANNEX_B_INPUT_BYTES} byte limit",
                annex_b.len()
            )));
        }
        if self.waiting_for_irap {
            match picture_kind(annex_b) {
                PictureKind::RandomAccess => self.waiting_for_irap = false,
                PictureKind::Dependent => return Ok(None),
                PictureKind::None => {}
            }
        }

        let mut info = FrameInfo::default();
        let status = unsafe {
            (self.api.decode)(
                self.handle,
                annex_b.as_ptr(),
                annex_b.len() as u32,
                pts_100ns,
                &mut info,
            )
        };
        match status {
            0 => return Ok(None),
            1 => {}
            code => return Err(failed(format!("FFmpeg HEVC decode error {code}"))),
        }
        if info.width > MAX_DIMENSION || info.height > MAX_DIMENSION {
            return Err(DecoderError::InvalidGeometry {
                detail: format!("{}x{} is too large", info.width, info.height),
            });
        }

        let stride = info.width.next_multiple_of(GPU_ROW_ALIGN);
        let len = stride as usize * (info.height as usize + info.height as usize / 2);
        let mut buffer = self.pool.checkout(len);
        let status =
            unsafe { (self.api.copy_nv12)(self.handle, buffer.as_mut_ptr(), stride, buffer.len()) };
        if status != 1 {
            return Err(failed(format!("FFmpeg NV12 copy error {status}")));
        }
        Ok(Some(DecodedNv12Frame {
            width: info.width,
            height: info.height,
            stride,
            nv12_data: self.pool.wrap(buffer),
            from_gpu_surface: false,
            // Same mapping as the Windows decoder: only an explicit "limited" is limited.
            color_range: if info.color_range == 1 {
                ColorRange::Limited
            } else {
                ColorRange::Full
            },
        }))
    }

    pub fn flush(&mut self) {
        unsafe { (self.api.flush)(self.handle) };
        self.waiting_for_irap = true;
    }
}

impl Drop for FfmpegHevcDecoder {
    fn drop(&mut self) {
        unsafe { (self.api.close)(self.handle) };
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PictureKind {
    /// Parameter sets or SEI only.
    None,
    RandomAccess,
    Dependent,
}

/// Looks at the first slice NAL unit of an Annex-B access unit.
fn picture_kind(annex_b: &[u8]) -> PictureKind {
    let mut i = 0;
    while i + 3 < annex_b.len() {
        if annex_b[i..i + 3] == [0, 0, 1] {
            match (annex_b[i + 3] >> 1) & 0x3F {
                16..=23 => return PictureKind::RandomAccess,
                0..=31 => return PictureKind::Dependent,
                _ => i += 3,
            }
        } else {
            i += 1;
        }
    }
    PictureKind::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_kind_reads_the_first_slice_after_parameter_sets() {
        let vps = [0, 0, 0, 1, 0x40, 0x01, 0xAA];
        let idr = [0, 0, 1, 0x26, 0x01, 0xBB];
        let trail = [0, 0, 0, 1, 0x02, 0x01, 0xCC];
        assert_eq!(picture_kind(&vps), PictureKind::None);
        assert_eq!(
            picture_kind(&[&vps[..], &idr[..]].concat()),
            PictureKind::RandomAccess
        );
        assert_eq!(picture_kind(&trail), PictureKind::Dependent);
        assert_eq!(picture_kind(&[0, 0, 1]), PictureKind::None);
        assert_eq!(picture_kind(&[]), PictureKind::None);
    }
}
