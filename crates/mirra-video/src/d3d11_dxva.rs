//! Dynamic D3D11 / DXGI Device Manager & GPU NV12 staging readback context.
//!
//! Safety & Production Readiness guarantees:
//! - Loads `d3d11.dll` strictly from `System32` (`LOAD_LIBRARY_SEARCH_SYSTEM32`) at runtime —
//!   ZERO direct PE import on `d3d11.dll` or `mfplat.dll`.
//! - Uses hardware D3D11 video decoding (`D3D11_CREATE_DEVICE_VIDEO_SUPPORT` +
//!   `IMFDXGIDeviceManager`) with a single cached `D3D11_USAGE_STAGING` readback texture and
//!   [`FrameBufferPool`] to eliminate intermediate copies and steady-state 4.5 MiB/frame heap churn.
//! - Reports itself honestly as Reduced-Copy (NEVER falsely claimed as Zero-Copy).
//! - Any D3D11 initialization or device-removal error degrades cleanly to synchronous CPU decode.

#[cfg(target_os = "windows")]
mod imp {
    use crate::decoder::{DecoderError, DecoderStage};
    use crate::wmf::crop_nv12_planes_into;
    use crate::wmf_platform::WmfPlatform;
    use mirra_core::{FrameBufferPool, PooledBytes};
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use tracing::{debug, info, warn};
    use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::Win32::Graphics::Dxgi::{
        IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };
    use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    type FnD3D11CreateDevice = unsafe extern "system" fn(
        *mut c_void,              // pAdapter
        D3D_DRIVER_TYPE,          // DriverType
        *mut c_void,              // Software
        D3D11_CREATE_DEVICE_FLAG, // Flags
        *const D3D_FEATURE_LEVEL, // pFeatureLevels
        u32,                      // FeatureLevels
        u32,                      // SDKVersion
        *mut *mut c_void,         // ppDevice
        *mut D3D_FEATURE_LEVEL,   // pFeatureLevel
        *mut *mut c_void,         // ppImmediateContext
    ) -> HRESULT;

    type FnCreateDxgiFactory1 = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;

    static CACHED_D3D11_CREATE: OnceLock<Option<FnD3D11CreateDevice>> = OnceLock::new();
    static CACHED_CREATE_DXGI_FACTORY1: OnceLock<Option<FnCreateDxgiFactory1>> = OnceLock::new();

    fn load_create_dxgi_factory1() -> Option<FnCreateDxgiFactory1> {
        *CACHED_CREATE_DXGI_FACTORY1.get_or_init(|| {
            let wide: Vec<u16> = "dxgi.dll\0".encode_utf16().collect();
            unsafe {
                let module = LoadLibraryExW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .ok()?;
                let proc = GetProcAddress(
                    module,
                    PCSTR::from_raw(c"CreateDXGIFactory1".as_ptr().cast::<u8>()),
                )?;
                Some(std::mem::transmute_copy(&proc))
            }
        })
    }

    unsafe fn enumerate_scored_adapters() -> Vec<(i32, IDXGIAdapter1, String)> {
        let Some(create_factory) = load_create_dxgi_factory1() else {
            return Vec::new();
        };
        let mut raw_factory: *mut c_void = std::ptr::null_mut();
        let iid = IDXGIFactory1::IID;
        let hr = create_factory(&iid, &mut raw_factory);
        if hr.is_err() || raw_factory.is_null() {
            return Vec::new();
        }
        let factory = IDXGIFactory1::from_raw(raw_factory);
        let pref = super::GpuAdapterPreference::from_env();
        let mut ranked: Vec<(i32, IDXGIAdapter1, String)> = Vec::new();
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            let is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
            let vram_mb = (desc.DedicatedVideoMemory as u64) / (1024 * 1024);
            let nul = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..nul])
                .trim()
                .to_string();
            if let Some(score) = super::score_gpu_adapter(desc.VendorId, vram_mb, is_software, pref)
            {
                ranked.push((score, adapter, name));
            }
        }
        ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
        ranked
    }

    fn load_d3d11_create_device() -> Option<FnD3D11CreateDevice> {
        *CACHED_D3D11_CREATE.get_or_init(|| {
            let wide: Vec<u16> = "d3d11.dll\0".encode_utf16().collect();
            unsafe {
                let module = LoadLibraryExW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .ok()?;
                let proc = GetProcAddress(
                    module,
                    PCSTR::from_raw(c"D3D11CreateDevice".as_ptr().cast::<u8>()),
                )?;
                Some(std::mem::transmute_copy(&proc))
            }
        })
    }

    /// RAII guard guaranteeing `ID3D11DeviceContext::Unmap` even on early return / error.
    struct StagingMapGuard<'a> {
        ctx: &'a ID3D11DeviceContext,
        resource: &'a ID3D11Resource,
        mapped: D3D11_MAPPED_SUBRESOURCE,
    }

    impl<'a> StagingMapGuard<'a> {
        unsafe fn map_read(
            ctx: &'a ID3D11DeviceContext,
            resource: &'a ID3D11Resource,
        ) -> std::result::Result<Self, DecoderError> {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| DecoderError::DecodeFailed {
                    stage: DecoderStage::Decode,
                    hresult: Some(format!("0x{:08X}", e.code().0 as u32)),
                    detail: format!("ID3D11DeviceContext::Map(staging) failed: {e}"),
                })?;
            if mapped.pData.is_null() {
                ctx.Unmap(resource, 0);
                return Err(DecoderError::DecodeFailed {
                    stage: DecoderStage::Decode,
                    hresult: None,
                    detail: "ID3D11DeviceContext::Map returned null pData".into(),
                });
            }
            Ok(Self {
                ctx,
                resource,
                mapped,
            })
        }

        fn row_pitch(&self) -> u32 {
            self.mapped.RowPitch
        }

        unsafe fn as_slice(&self, total_bytes: usize) -> &[u8] {
            std::slice::from_raw_parts(self.mapped.pData as *const u8, total_bytes)
        }
    }

    impl Drop for StagingMapGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                self.ctx.Unmap(self.resource, 0);
            }
        }
    }

    struct CachedStagingTex {
        tex: ID3D11Texture2D,
        res: ID3D11Resource,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    }

    /// Owns a thread-safe D3D11 video device + `IMFDXGIDeviceManager` + reusable staging texture.
    pub struct D3d11DxvaContext {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        manager: IMFDXGIDeviceManager,
        adapter_name: String,
        staging: Option<CachedStagingTex>,
    }

    impl D3d11DxvaContext {
        /// Attempts to initialize a hardware D3D11 video device and DXGI Device Manager.
        /// Returns `None` cleanly if `d3d11.dll`, `MFCreateDXGIDeviceManager`, or hardware video
        /// support is unavailable on this machine.
        pub fn try_create(platform: &'static WmfPlatform) -> Option<Self> {
            let create_fn = load_d3d11_create_device()?;
            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;

            unsafe {
                let mut dev_raw: *mut c_void = std::ptr::null_mut();
                let mut ctx_raw: *mut c_void = std::ptr::null_mut();
                let mut chosen_fl = D3D_FEATURE_LEVEL_11_0;
                let mut created = false;

                // Smart GPU adapter selection: skip Microsoft Basic Render Driver / software
                // adapters and try hardware adapters in preference order (iGPU first on laptops
                // for thermals/battery, falling back to dGPU if iGPU lacks HW video support).
                let candidates = enumerate_scored_adapters();
                for (score, adapter, cand_name) in &candidates {
                    dev_raw = std::ptr::null_mut();
                    ctx_raw = std::ptr::null_mut();
                    let hr = create_fn(
                        adapter.as_raw(),
                        D3D_DRIVER_TYPE_UNKNOWN,
                        std::ptr::null_mut(),
                        flags,
                        feature_levels.as_ptr(),
                        feature_levels.len() as u32,
                        D3D11_SDK_VERSION,
                        &mut dev_raw,
                        &mut chosen_fl,
                        &mut ctx_raw,
                    );
                    if hr.is_ok() && !dev_raw.is_null() && !ctx_raw.is_null() {
                        debug!(
                            "Selected scored DXGI video adapter '{}' (score={}, FL=0x{:X})",
                            cand_name, score, chosen_fl.0
                        );
                        created = true;
                        break;
                    }
                    debug!(
                        "DXGI adapter '{}' rejected for D3D11 video decode (hr=0x{:08X}); trying next",
                        cand_name, hr.0 as u32
                    );
                }

                // Fallback to default Windows hardware adapter if DXGI enumeration yielded none
                if !created {
                    let hr = create_fn(
                        std::ptr::null_mut(),
                        D3D_DRIVER_TYPE_HARDWARE,
                        std::ptr::null_mut(),
                        flags,
                        feature_levels.as_ptr(),
                        feature_levels.len() as u32,
                        D3D11_SDK_VERSION,
                        &mut dev_raw,
                        &mut chosen_fl,
                        &mut ctx_raw,
                    );
                    if hr.is_err() || dev_raw.is_null() || ctx_raw.is_null() {
                        debug!(
                            "D3D11 hardware video device creation unavailable (hr=0x{:08X}); using CPU WMF path",
                            hr.0 as u32
                        );
                        return None;
                    }
                }
                let device = ID3D11Device::from_raw(dev_raw);
                let context = ID3D11DeviceContext::from_raw(ctx_raw);

                // Mandatory for Media Foundation DXGI Device Manager multi-threaded MFT access
                if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }

                let adapter_name = query_adapter_name(&device);

                let (reset_token, manager) = match platform.mf_create_dxgi_device_manager() {
                    Some(Ok(pair)) => pair,
                    Some(Err(e)) => {
                        debug!("MFCreateDXGIDeviceManager failed ({e}); using CPU WMF path");
                        return None;
                    }
                    None => {
                        debug!("MFCreateDXGIDeviceManager export absent; using CPU WMF path");
                        return None;
                    }
                };

                let dev_unknown: windows::core::IUnknown = match device.cast() {
                    Ok(u) => u,
                    Err(_) => return None,
                };
                if let Err(e) = manager.ResetDevice(&dev_unknown, reset_token) {
                    warn!("IMFDXGIDeviceManager::ResetDevice failed ({e}); using CPU WMF path");
                    return None;
                }

                info!(
                    "D3D11 DXVA Device Manager ready on GPU adapter '{}' (FL=0x{:X})",
                    adapter_name, chosen_fl.0
                );
                Some(Self {
                    device,
                    context,
                    manager,
                    adapter_name,
                    staging: None,
                })
            }
        }

        pub fn adapter_name(&self) -> &str {
            &self.adapter_name
        }

        /// Raw `IUnknown*` pointer passed as `ulParam` to `IMFTransform::ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, ptr)`.
        pub fn manager_unknown_ptr(&self) -> usize {
            self.manager.as_raw() as usize
        }

        /// Returns `true` if the D3D11 device has been removed/reset by driver TDR.
        pub fn is_device_lost(&self) -> bool {
            unsafe { self.device.GetDeviceRemovedReason().is_err() }
        }

        /// Copies a GPU-resident NV12 `ID3D11Texture2D` subresource from WMF DXVA decode into
        /// a cached staging texture and extracts into a recycled [`PooledBytes`] buffer.
        /// Returns `(nv12_bytes, effective_row_stride)`.
        ///
        /// When `preserve_gpu_stride` is `true` and there is no crop offset/trim, copies the
        /// entire strided NV12 buffer in ONE contiguous `memcpy` (AVX2/ERMS) and returns the
        /// 256-byte aligned `RowPitch` directly so `wgpu::Queue::write_texture` hits its
        /// zero-repack fast path as well.
        ///
        /// # Safety
        /// `src_tex` must belong to this context's D3D11 device (or a compatible device on the
        /// same adapter) and `subresource` must be a valid array slice index for `src_tex`.
        #[allow(clippy::too_many_arguments)]
        pub unsafe fn readback_nv12_texture_into(
            &mut self,
            src_tex: &ID3D11Texture2D,
            subresource: u32,
            crop_x: u32,
            crop_y: u32,
            vis_w: u32,
            vis_h: u32,
            preserve_gpu_stride: bool,
            pool: &FrameBufferPool,
        ) -> std::result::Result<(PooledBytes, u32), DecoderError> {
            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            src_tex.GetDesc(&mut src_desc);

            let needs_new_staging = match &self.staging {
                Some(s) => {
                    s.width != src_desc.Width
                        || s.height != src_desc.Height
                        || s.format != src_desc.Format
                }
                None => true,
            };

            if needs_new_staging {
                let mut st_desc = src_desc;
                st_desc.MipLevels = 1;
                st_desc.ArraySize = 1;
                st_desc.SampleDesc.Count = 1;
                st_desc.SampleDesc.Quality = 0;
                st_desc.Usage = D3D11_USAGE_STAGING;
                st_desc.BindFlags = 0;
                st_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                st_desc.MiscFlags = 0;

                let mut staging_opt: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&st_desc, None, Some(&mut staging_opt))
                    .map_err(|e| DecoderError::DecodeFailed {
                        stage: DecoderStage::Decode,
                        hresult: Some(format!("0x{:08X}", e.code().0 as u32)),
                        detail: format!("CreateTexture2D(NV12 staging) failed: {e}"),
                    })?;
                let tex = staging_opt.ok_or_else(|| DecoderError::DecodeFailed {
                    stage: DecoderStage::Decode,
                    hresult: None,
                    detail: "CreateTexture2D returned None".into(),
                })?;
                let res: ID3D11Resource = tex.cast().map_err(|e| DecoderError::DecodeFailed {
                    stage: DecoderStage::Decode,
                    hresult: Some(format!("0x{:08X}", e.code().0 as u32)),
                    detail: format!("staging cast to ID3D11Resource failed: {e}"),
                })?;
                self.staging = Some(CachedStagingTex {
                    tex,
                    res,
                    width: src_desc.Width,
                    height: src_desc.Height,
                    format: src_desc.Format,
                });
            }

            let staging = self.staging.as_ref().expect("staging texture initialized");
            let src_res: ID3D11Resource =
                src_tex.cast().map_err(|e| DecoderError::DecodeFailed {
                    stage: DecoderStage::Decode,
                    hresult: Some(format!("0x{:08X}", e.code().0 as u32)),
                    detail: format!("src_tex cast to ID3D11Resource failed: {e}"),
                })?;

            self.context.CopySubresourceRegion(
                &staging.res,
                0,
                0,
                0,
                0,
                &src_res,
                subresource,
                None,
            );

            let mapped = StagingMapGuard::map_read(&self.context, &staging.res)?;
            let row_pitch = mapped.row_pitch();
            let total_rows = (src_desc.Height as usize).saturating_mul(3) / 2;
            let mapped_bytes = (row_pitch as usize)
                .checked_mul(total_rows)
                .ok_or_else(|| DecoderError::InvalidGeometry {
                    detail: format!(
                        "D3D11 NV12 staging size overflow: pitch={} height={}",
                        row_pitch, src_desc.Height
                    ),
                })?;

            let slice = mapped.as_slice(mapped_bytes);
            if preserve_gpu_stride
                && crop_x == 0
                && crop_y == 0
                && vis_w <= src_desc.Width
                && vis_h <= src_desc.Height
                && row_pitch >= vis_w
            {
                if vis_h == src_desc.Height {
                    // Single contiguous memcpy preserving GPU 256B-aligned row pitch (0 row loops!)
                    let mut out = pool.checkout(mapped_bytes);
                    out[..mapped_bytes].copy_from_slice(slice);
                    drop(mapped);
                    let _ = &staging.tex;
                    return Ok((pool.wrap(out), row_pitch));
                }
                // Conformance-cropped height (e.g. Mode 2/9: 1178x2556 inside 1184x2560):
                // 2 contiguous plane memcpys (Y + UV) preserving GPU row pitch (0 per-row loops!).
                let pitch = row_pitch as usize;
                let y_bytes = pitch.saturating_mul(vis_h as usize);
                let uv_rows = (vis_h as usize) / 2;
                let uv_bytes = pitch.saturating_mul(uv_rows);
                let src_uv_base = pitch.saturating_mul(src_desc.Height as usize);
                if src_uv_base.saturating_add(uv_bytes) <= slice.len() {
                    let out_len = y_bytes.saturating_add(uv_bytes);
                    let mut out = pool.checkout(out_len);
                    out[..y_bytes].copy_from_slice(&slice[..y_bytes]);
                    out[y_bytes..out_len]
                        .copy_from_slice(&slice[src_uv_base..src_uv_base + uv_bytes]);
                    drop(mapped);
                    let _ = &staging.tex;
                    return Ok((pool.wrap(out), row_pitch));
                }
            }

            let out = crop_nv12_planes_into(
                slice,
                src_desc.Width,
                src_desc.Height,
                row_pitch,
                crop_x,
                crop_y,
                vis_w,
                vis_h,
                pool,
            )?;
            drop(mapped);
            let _ = &staging.tex;
            Ok((out, vis_w))
        }
    }

    unsafe fn query_adapter_name(device: &ID3D11Device) -> String {
        let Ok(dxgi_dev) = device.cast::<IDXGIDevice>() else {
            return "Direct3D 11 GPU".to_string();
        };
        let Ok(adapter) = dxgi_dev.GetAdapter() else {
            return "Direct3D 11 GPU".to_string();
        };
        let adapter: IDXGIAdapter = adapter;
        let Ok(desc) = adapter.GetDesc() else {
            return "Direct3D 11 GPU".to_string();
        };
        let nul = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..nul])
            .trim()
            .to_string();
        if name.is_empty() {
            "Direct3D 11 GPU".to_string()
        } else {
            name
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use crate::wmf_platform::WmfPlatform;

    pub struct D3d11DxvaContext;

    impl D3d11DxvaContext {
        pub fn try_create(_platform: &'static WmfPlatform) -> Option<Self> {
            None
        }

        pub fn adapter_name(&self) -> &str {
            "unsupported"
        }
    }
}

pub use imp::D3d11DxvaContext;

/// Optional GPU preference (`MIRRA_GPU_PREFERENCE=igpu|dgpu`), defaulting to laptop-friendly `AutoIgpuFirst`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuAdapterPreference {
    /// Prefers low-power hardware iGPU (Intel / integrated AMD) on hybrid laptops, falling back
    /// cleanly to discrete GPU when iGPU lacks hardware video decode.
    AutoIgpuFirst,
    /// Prefers discrete NVIDIA / AMD GPUs over integrated graphics.
    DiscreteFirst,
}

impl GpuAdapterPreference {
    pub fn from_env() -> Self {
        match std::env::var("MIRRA_GPU_PREFERENCE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "dgpu" | "discrete" | "high" => Self::DiscreteFirst,
            _ => Self::AutoIgpuFirst,
        }
    }
}

/// Deterministic GPU hardware adapter scorer shared across Windows DXGI enumeration & unit tests.
///
/// Rejects software / WARP / Microsoft Basic Render Driver (`vendor_id == 0x1414` or `is_software`).
pub fn score_gpu_adapter(
    vendor_id: u32,
    dedicated_vram_mb: u64,
    is_software: bool,
    pref: GpuAdapterPreference,
) -> Option<i32> {
    const VENDOR_MICROSOFT: u32 = 0x1414;
    const VENDOR_INTEL: u32 = 0x8086;
    const VENDOR_NVIDIA: u32 = 0x10DE;
    const VENDOR_AMD: u32 = 0x1002;

    if is_software || vendor_id == VENDOR_MICROSOFT {
        return None;
    }

    let is_integrated = (vendor_id == VENDOR_INTEL && dedicated_vram_mb < 2048)
        || (vendor_id == VENDOR_AMD && dedicated_vram_mb < 1536);
    let is_discrete = vendor_id == VENDOR_NVIDIA
        || (!is_integrated && matches!(vendor_id, VENDOR_AMD | VENDOR_INTEL));

    let base = match (pref, is_integrated, is_discrete) {
        (GpuAdapterPreference::AutoIgpuFirst, true, _) => 120,
        (GpuAdapterPreference::AutoIgpuFirst, false, true) => 95,
        (GpuAdapterPreference::DiscreteFirst, _, true) => 120,
        (GpuAdapterPreference::DiscreteFirst, true, false) => 95,
        _ => 70,
    };

    // Slight tie-breaker for modern adapters with dedicated video memory
    let bonus = if dedicated_vram_mb >= 4096 {
        8
    } else if dedicated_vram_mb >= 1024 {
        4
    } else {
        0
    };
    Some(base + bonus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_scorer_rejects_software_driver_and_ranks_igpu_first_by_default() {
        assert_eq!(
            score_gpu_adapter(0x1414, 0, true, GpuAdapterPreference::AutoIgpuFirst),
            None
        );
        let intel_igpu =
            score_gpu_adapter(0x8086, 128, false, GpuAdapterPreference::AutoIgpuFirst).unwrap();
        let nvidia_dgpu =
            score_gpu_adapter(0x10DE, 8192, false, GpuAdapterPreference::AutoIgpuFirst).unwrap();
        assert!(intel_igpu > nvidia_dgpu);

        let intel_dgpu_pref =
            score_gpu_adapter(0x8086, 128, false, GpuAdapterPreference::DiscreteFirst).unwrap();
        let nvidia_dgpu_pref =
            score_gpu_adapter(0x10DE, 8192, false, GpuAdapterPreference::DiscreteFirst).unwrap();
        assert!(nvidia_dgpu_pref > intel_dgpu_pref);
    }
}
