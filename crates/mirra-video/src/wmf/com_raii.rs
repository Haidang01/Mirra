use crate::decoder::{DecoderError, DecoderStage};
use crate::wmf_platform::WmfPlatform;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, MFT_CATEGORY_VIDEO_DECODER, MFT_REGISTER_TYPE_INFO, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

pub(super) fn hr_hex(e: &windows::core::Error) -> String {
    format!("0x{:08X}", e.code().0 as u32)
}

/// RAII guard for COM + Media Foundation lifetime on the owning thread.
pub(super) struct ComMfSession {
    platform: &'static WmfPlatform,
    pub(super) com_initialized: bool,
    pub(super) mf_started: bool,
}

impl ComMfSession {
    pub(super) fn start(platform: &'static WmfPlatform) -> std::result::Result<Self, DecoderError> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let com_initialized = hr.is_ok();
            if let Err(e) = platform.mf_startup(MF_VERSION, 0) {
                if com_initialized {
                    CoUninitialize();
                }
                return Err(DecoderError::PlatformUnavailable(e));
            }
            Ok(Self {
                platform,
                com_initialized,
                mf_started: true,
            })
        }
    }
}

impl Drop for ComMfSession {
    fn drop(&mut self) {
        unsafe {
            if self.mf_started {
                let _ = self.platform.mf_shutdown();
            }
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

/// RAII guard for the COM `IMFActivate` array allocated by `MFTEnumEx`.
pub(super) struct MftActivateArray {
    ptr: *mut Option<IMFActivate>,
    pub(super) count: u32,
}

impl MftActivateArray {
    pub(super) unsafe fn enumerate(
        platform: &'static WmfPlatform,
        flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
        in_info: &MFT_REGISTER_TYPE_INFO,
        out_info: &MFT_REGISTER_TYPE_INFO,
    ) -> windows::core::Result<Self> {
        let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        platform.mft_enum_ex(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(in_info),
            Some(out_info),
            &mut ptr,
            &mut count,
        )?;
        Ok(Self { ptr, count })
    }

    pub(super) fn as_slice(&self) -> &[Option<IMFActivate>] {
        if self.ptr.is_null() || self.count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.count as usize) }
        }
    }
}

impl Drop for MftActivateArray {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                for slot in std::slice::from_raw_parts_mut(self.ptr, self.count as usize) {
                    let _ = slot.take();
                }
                CoTaskMemFree(Some(self.ptr as *const _));
            }
            self.ptr = std::ptr::null_mut();
            self.count = 0;
        }
    }
}

/// RAII guard for `IMFMediaBuffer::Lock` / `Unlock`.
pub(super) struct MediaBufferLock<'a> {
    buffer: &'a IMFMediaBuffer,
    ptr: *mut u8,
    cur_len: usize,
}

impl<'a> MediaBufferLock<'a> {
    pub(super) unsafe fn lock_mut(
        buffer: &'a IMFMediaBuffer,
        max_needed: usize,
    ) -> std::result::Result<Self, DecoderError> {
        let mut ptr = std::ptr::null_mut();
        let mut max_len = 0u32;
        buffer
            .Lock(&mut ptr, Some(&mut max_len), None)
            .map_err(|e| DecoderError::DecodeFailed {
                stage: DecoderStage::Decode,
                hresult: Some(hr_hex(&e)),
                detail: format!("IMFMediaBuffer::Lock failed: {e}"),
            })?;
        if ptr.is_null() || (max_len as usize) < max_needed {
            let _ = buffer.Unlock();
            return Err(DecoderError::DecodeFailed {
                stage: DecoderStage::Decode,
                hresult: None,
                detail: format!(
                    "Locked input buffer too small: max_len={max_len}, needed={max_needed}"
                ),
            });
        }
        Ok(Self {
            buffer,
            ptr,
            cur_len: max_len as usize,
        })
    }

    pub(super) unsafe fn lock_read(
        buffer: &'a IMFMediaBuffer,
    ) -> std::result::Result<Self, DecoderError> {
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        buffer
            .Lock(&mut ptr, None, Some(&mut cur_len))
            .map_err(|e| DecoderError::DecodeFailed {
                stage: DecoderStage::Decode,
                hresult: Some(hr_hex(&e)),
                detail: format!("output IMFMediaBuffer::Lock failed: {e}"),
            })?;
        if ptr.is_null() {
            let _ = buffer.Unlock();
            return Err(DecoderError::DecodeFailed {
                stage: DecoderStage::Decode,
                hresult: None,
                detail: "output IMFMediaBuffer::Lock returned null pointer".to_string(),
            });
        }
        Ok(Self {
            buffer,
            ptr,
            cur_len: cur_len as usize,
        })
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.cur_len) }
    }

    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr
    }
}

impl Drop for MediaBufferLock<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.buffer.Unlock();
        }
    }
}
