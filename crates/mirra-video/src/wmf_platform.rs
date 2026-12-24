//! Lazy, System32-restricted dynamic loader for Windows Media Foundation (`mfplat.dll`).
//!
//! Implements T04 / F03 / ADR-07:
//! - Removes direct PE import dependency on `mfplat.dll` so `mirra.exe` can launch Control Hub,
//!   Doctor, CLI, TUI, Demo, and WDA/MJPEG modes even on Windows N/KN editions lacking the
//!   Media Feature Pack.
//! - Uses `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` to prevent DLL search-order
//!   hijacking from the application directory or user PATH.
//! - Returns typed `WmfPlatformError` distinguishing `LibraryNotFound`, `AccessDenied`,
//!   `ExportMissing`, `StartupFailed`, and `UnsupportedPlatform`.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WmfPlatformError {
    UnsupportedPlatform,
    LibraryNotFound {
        library: String,
        win32_error: u32,
    },
    AccessDenied {
        library: String,
        win32_error: u32,
    },
    LibraryLoadFailed {
        library: String,
        win32_error: u32,
        detail: String,
    },
    ExportMissing {
        library: String,
        symbol: String,
    },
    StartupFailed {
        hresult: u32,
        detail: String,
    },
}

impl WmfPlatformError {
    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::UnsupportedPlatform => "UNSUPPORTED_PLATFORM",
            Self::LibraryNotFound { .. } => "MFPLAT_NOT_FOUND",
            Self::AccessDenied { .. } => "MFPLAT_ACCESS_DENIED",
            Self::LibraryLoadFailed { .. } => "MFPLAT_LOAD_FAILED",
            Self::ExportMissing { .. } => "MFPLAT_EXPORT_MISSING",
            Self::StartupFailed { .. } => "MF_STARTUP_FAILED",
        }
    }

    pub fn hresult_hex(&self) -> Option<String> {
        match self {
            Self::StartupFailed { hresult, .. } => Some(format!("0x{hresult:08X}")),
            Self::LibraryNotFound { win32_error, .. }
            | Self::AccessDenied { win32_error, .. }
            | Self::LibraryLoadFailed { win32_error, .. } => {
                Some(format!("WIN32:0x{win32_error:08X}"))
            }
            _ => None,
        }
    }
}

impl fmt::Display for WmfPlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                write!(f, "Windows Media Foundation is only available on Windows")
            }
            Self::LibraryNotFound {
                library,
                win32_error,
            } => write!(
                f,
                "Media Foundation library '{library}' not found in System32 (Win32 error {win32_error}); install Windows Media Feature Pack if on Windows N"
            ),
            Self::AccessDenied {
                library,
                win32_error,
            } => write!(
                f,
                "Access denied loading '{library}' from System32 (Win32 error {win32_error})"
            ),
            Self::LibraryLoadFailed {
                library,
                win32_error,
                detail,
            } => write!(
                f,
                "Failed to load '{library}' from System32 (Win32 error {win32_error}): {detail}"
            ),
            Self::ExportMissing { library, symbol } => write!(
                f,
                "Media Foundation library '{library}' is missing required export '{symbol}'"
            ),
            Self::StartupFailed { hresult, detail } => {
                write!(f, "MFStartup failed (HRESULT 0x{hresult:08X}): {detail}")
            }
        }
    }
}

impl std::error::Error for WmfPlatformError {}

#[cfg(target_os = "windows")]
mod imp {
    use super::WmfPlatformError;
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{
        FreeLibrary, GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MOD_NOT_FOUND,
        ERROR_PATH_NOT_FOUND, HMODULE,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, MFT_ENUM_FLAG,
        MFT_REGISTER_TYPE_INFO,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    type FnMFStartup = unsafe extern "system" fn(u32, u32) -> HRESULT;
    type FnMFShutdown = unsafe extern "system" fn() -> HRESULT;
    type FnMFTEnumEx = unsafe extern "system" fn(
        GUID,
        u32,
        *const MFT_REGISTER_TYPE_INFO,
        *const MFT_REGISTER_TYPE_INFO,
        *mut *mut *mut c_void,
        *mut u32,
    ) -> HRESULT;
    type FnMFCreateMediaType = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    type FnMFCreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
    type FnMFCreateSample = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
    type FnMFCreateDXGIDeviceManager =
        unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT;

    /// Dynamically resolved function table for `mfplat.dll` loaded strictly from `System32`.
    #[derive(Debug, Clone, Copy)]
    pub struct WmfPlatform {
        mf_startup: FnMFStartup,
        mf_shutdown: FnMFShutdown,
        mft_enum_ex: FnMFTEnumEx,
        mf_create_media_type: FnMFCreateMediaType,
        mf_create_memory_buffer: FnMFCreateMemoryBuffer,
        mf_create_sample: FnMFCreateSample,
        mf_create_dxgi_device_manager: Option<FnMFCreateDXGIDeviceManager>,
    }

    // SAFETY: Function pointers loaded from a process-lifetime pinned system DLL are immutable and thread-safe.
    unsafe impl Send for WmfPlatform {}
    unsafe impl Sync for WmfPlatform {}

    static CACHED_PLATFORM: OnceLock<WmfPlatform> = OnceLock::new();

    unsafe fn resolve_symbol<T: Copy>(
        module: HMODULE,
        library: &str,
        symbol_nul: &'static [u8],
    ) -> Result<T, WmfPlatformError> {
        let sym_name = std::str::from_utf8(&symbol_nul[..symbol_nul.len() - 1]).unwrap_or("?");
        let proc =
            GetProcAddress(module, PCSTR::from_raw(symbol_nul.as_ptr())).ok_or_else(|| {
                WmfPlatformError::ExportMissing {
                    library: library.to_string(),
                    symbol: sym_name.to_string(),
                }
            })?;
        Ok(std::mem::transmute_copy(&proc))
    }

    impl WmfPlatform {
        /// Lazily loads `mfplat.dll` strictly from `System32` (`LOAD_LIBRARY_SEARCH_SYSTEM32`)
        /// and resolves the 6 Media Foundation exports required by Mirra.
        /// Note: Failures are NOT cached so installing Media Feature Pack + rechecking can succeed.
        pub fn try_load() -> Result<&'static Self, WmfPlatformError> {
            if let Some(cached) = CACHED_PLATFORM.get() {
                return Ok(cached);
            }
            let loaded = Self::load_library_for_platform("mfplat.dll", true)?;
            Ok(CACHED_PLATFORM.get_or_init(|| loaded))
        }

        /// Loads an explicit system DLL name strictly from `System32`. Used by `try_load()` and
        /// by fault-injection tests to verify `LibraryNotFound` and `ExportMissing`
        /// without modifying system directories.
        pub fn try_load_system32_library(library: &str) -> Result<Self, WmfPlatformError> {
            Self::load_library_for_platform(library, false)
        }

        fn load_library_for_platform(
            library: &str,
            keep_pinned: bool,
        ) -> Result<Self, WmfPlatformError> {
            let mut wide: Vec<u16> = library.encode_utf16().collect();
            wide.push(0);

            unsafe {
                let module = match LoadLibraryExW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        let code = GetLastError().0;
                        return Err(
                            if code == ERROR_MOD_NOT_FOUND.0
                                || code == ERROR_FILE_NOT_FOUND.0
                                || code == ERROR_PATH_NOT_FOUND.0
                            {
                                WmfPlatformError::LibraryNotFound {
                                    library: library.to_string(),
                                    win32_error: code,
                                }
                            } else if code == ERROR_ACCESS_DENIED.0 {
                                WmfPlatformError::AccessDenied {
                                    library: library.to_string(),
                                    win32_error: code,
                                }
                            } else {
                                WmfPlatformError::LibraryLoadFailed {
                                    library: library.to_string(),
                                    win32_error: code,
                                    detail: e.to_string(),
                                }
                            },
                        );
                    }
                };

                let resolved = (|| -> Result<Self, WmfPlatformError> {
                    Ok(Self {
                        mf_startup: resolve_symbol(module, library, b"MFStartup\0")?,
                        mf_shutdown: resolve_symbol(module, library, b"MFShutdown\0")?,
                        mft_enum_ex: resolve_symbol(module, library, b"MFTEnumEx\0")?,
                        mf_create_media_type: resolve_symbol(
                            module,
                            library,
                            b"MFCreateMediaType\0",
                        )?,
                        mf_create_memory_buffer: resolve_symbol(
                            module,
                            library,
                            b"MFCreateMemoryBuffer\0",
                        )?,
                        mf_create_sample: resolve_symbol(module, library, b"MFCreateSample\0")?,
                        mf_create_dxgi_device_manager: resolve_symbol(
                            module,
                            library,
                            b"MFCreateDXGIDeviceManager\0",
                        )
                        .ok(),
                    })
                })();

                if resolved.is_err() || !keep_pinned {
                    let _ = FreeLibrary(module);
                }
                resolved
            }
        }

        pub unsafe fn mf_startup(&self, version: u32, flags: u32) -> Result<(), WmfPlatformError> {
            let hr = (self.mf_startup)(version, flags);
            if hr.is_ok() {
                Ok(())
            } else {
                Err(WmfPlatformError::StartupFailed {
                    hresult: hr.0 as u32,
                    detail: windows::core::Error::from(hr).to_string(),
                })
            }
        }

        pub unsafe fn mf_shutdown(&self) -> windows::core::Result<()> {
            (self.mf_shutdown)().ok()
        }

        pub unsafe fn mft_enum_ex(
            &self,
            category: GUID,
            flags: MFT_ENUM_FLAG,
            input_type: Option<&MFT_REGISTER_TYPE_INFO>,
            output_type: Option<&MFT_REGISTER_TYPE_INFO>,
            activates: *mut *mut Option<IMFActivate>,
            num_activates: *mut u32,
        ) -> windows::core::Result<()> {
            let in_ptr = input_type
                .map(|r| r as *const MFT_REGISTER_TYPE_INFO)
                .unwrap_or(std::ptr::null());
            let out_ptr = output_type
                .map(|r| r as *const MFT_REGISTER_TYPE_INFO)
                .unwrap_or(std::ptr::null());
            (self.mft_enum_ex)(
                category,
                flags.0 as u32,
                in_ptr,
                out_ptr,
                activates as *mut *mut *mut c_void,
                num_activates,
            )
            .ok()
        }

        pub unsafe fn mf_create_media_type(&self) -> windows::core::Result<IMFMediaType> {
            let mut raw: *mut c_void = std::ptr::null_mut();
            (self.mf_create_media_type)(&mut raw).ok()?;
            Ok(IMFMediaType::from_raw(raw))
        }

        pub unsafe fn mf_create_memory_buffer(
            &self,
            max_len: u32,
        ) -> windows::core::Result<IMFMediaBuffer> {
            let mut raw: *mut c_void = std::ptr::null_mut();
            (self.mf_create_memory_buffer)(max_len, &mut raw).ok()?;
            Ok(IMFMediaBuffer::from_raw(raw))
        }

        pub unsafe fn mf_create_sample(&self) -> windows::core::Result<IMFSample> {
            let mut raw: *mut c_void = std::ptr::null_mut();
            (self.mf_create_sample)(&mut raw).ok()?;
            Ok(IMFSample::from_raw(raw))
        }

        /// Dynamically calls `MFCreateDXGIDeviceManager` from `mfplat.dll` (zero static PE import)
        /// for D3D11 hardware-accelerated DXVA video decoding.
        ///
        /// # Safety
        /// Media Foundation must be initialized before invoking this function.
        pub unsafe fn mf_create_dxgi_device_manager(
            &self,
        ) -> Option<windows::core::Result<(u32, IMFDXGIDeviceManager)>> {
            let func = self.mf_create_dxgi_device_manager?;
            let mut reset_token = 0u32;
            let mut raw: *mut c_void = std::ptr::null_mut();
            let hr = func(&mut reset_token, &mut raw);
            if hr.is_ok() && !raw.is_null() {
                Some(Ok((reset_token, IMFDXGIDeviceManager::from_raw(raw))))
            } else {
                Some(Err(windows::core::Error::from(hr)))
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::WmfPlatformError;

    #[derive(Debug, Clone, Copy)]
    pub struct WmfPlatform;

    impl WmfPlatform {
        pub fn try_load() -> Result<&'static Self, WmfPlatformError> {
            Err(WmfPlatformError::UnsupportedPlatform)
        }

        pub fn try_load_system32_library(_library: &str) -> Result<Self, WmfPlatformError> {
            Err(WmfPlatformError::UnsupportedPlatform)
        }
    }
}

pub use imp::WmfPlatform;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn system32_loader_distinguishes_missing_library_and_missing_export() {
        let missing = WmfPlatform::try_load_system32_library("mirra_nonexistent_mfplat_9999.dll");
        assert!(
            matches!(missing, Err(WmfPlatformError::LibraryNotFound { .. })),
            "expected LibraryNotFound, got {missing:?}"
        );

        // kernel32.dll exists in System32 on every Windows host but does not export MFStartup
        let missing_export = WmfPlatform::try_load_system32_library("kernel32.dll");
        assert!(
            matches!(
                missing_export,
                Err(WmfPlatformError::ExportMissing { ref symbol, .. }) if symbol == "MFStartup"
            ),
            "expected ExportMissing(MFStartup), got {missing_export:?}"
        );
    }
}
