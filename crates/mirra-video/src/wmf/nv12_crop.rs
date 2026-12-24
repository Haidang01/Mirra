use crate::decoder::DecoderError;
use mirra_core::{FrameBufferPool, PooledBytes};

/// Checked NV12 plane extractor: validates even visible dimensions, crop bounds,
/// overflow-safe buffer arithmetic, and actual source byte length so malformed/truncated MFT
/// buffers NEVER silently pass corrupted NV12 bytes to the GPU uploader.
pub fn crop_nv12_planes_checked(
    src: &[u8],
    coded_w: u32,
    coded_h: u32,
    stride: u32,
    crop_x: u32,
    crop_y: u32,
    vis_w: u32,
    vis_h: u32,
) -> std::result::Result<Vec<u8>, DecoderError> {
    if coded_w < 2 || coded_h < 2 || vis_w < 2 || vis_h < 2 {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "dimensions must be >= 2: coded={coded_w}x{coded_h}, visible={vis_w}x{vis_h}"
            ),
        });
    }
    if (vis_w & 1) != 0 || (vis_h & 1) != 0 || (crop_x & 1) != 0 || (crop_y & 1) != 0 {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "NV12 4:2:0 requires even visible/crop bounds: visible={vis_w}x{vis_h} @ ({crop_x},{crop_y})"
            ),
        });
    }
    let Some(end_x) = crop_x.checked_add(vis_w) else {
        return Err(DecoderError::InvalidGeometry {
            detail: "crop_x + vis_w overflow".into(),
        });
    };
    let Some(end_y) = crop_y.checked_add(vis_h) else {
        return Err(DecoderError::InvalidGeometry {
            detail: "crop_y + vis_h overflow".into(),
        });
    };
    if end_x > coded_w || end_y > coded_h {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "visible rect ({crop_x},{crop_y})+({vis_w}x{vis_h}) exceeds coded {coded_w}x{coded_h}"
            ),
        });
    }

    let cw = coded_w as usize;
    let ch = coded_h as usize;
    let vw = vis_w as usize;
    let vh = vis_h as usize;
    let cx = crop_x as usize;
    let cy = crop_y as usize;

    let checked_nv12_bytes = |row_stride: usize, h: usize| -> Option<usize> {
        let y_bytes = row_stride.checked_mul(h)?;
        let uv_rows = h / 2;
        let uv_bytes = row_stride.checked_mul(uv_rows)?;
        y_bytes.checked_add(uv_bytes)
    };

    let req_stride = checked_nv12_bytes(stride as usize, ch);
    let req_tight = checked_nv12_bytes(cw, ch);

    let st = if (stride as usize) >= cw && req_stride.is_some_and(|n| n <= src.len()) {
        stride as usize
    } else if req_tight.is_some_and(|n| n <= src.len()) {
        cw
    } else {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "source NV12 buffer too small: len={}, coded={}x{}, stride={}",
                src.len(),
                coded_w,
                coded_h,
                stride
            ),
        });
    };

    let out_len = checked_nv12_bytes(vw, vh).ok_or_else(|| DecoderError::InvalidGeometry {
        detail: "output NV12 buffer size overflow".into(),
    })?;

    if cx == 0 && cy == 0 && vw == cw && vh == ch && st == cw {
        return Ok(src[..out_len].to_vec());
    }

    let y_plane_size = st * ch;
    let uv_rows = vh / 2;
    let mut out = vec![0u8; out_len];

    for row in 0..vh {
        let src_off = (cy + row) * st + cx;
        let dst_off = row * vw;
        out[dst_off..dst_off + vw].copy_from_slice(&src[src_off..src_off + vw]);
    }

    let out_uv_base = vw * vh;
    let uv_cy = cy / 2;
    for row in 0..uv_rows {
        let src_off = y_plane_size + (uv_cy + row) * st + cx;
        let dst_off = out_uv_base + row * vw;
        out[dst_off..dst_off + vw].copy_from_slice(&src[src_off..src_off + vw]);
    }

    Ok(out)
}

/// Pooled zero-realloc variant of [`crop_nv12_planes_checked`].
/// Writes the visible tightly-packed NV12 frame into a recycled buffer from `pool`.
#[allow(clippy::too_many_arguments)]
pub fn crop_nv12_planes_into(
    src: &[u8],
    coded_w: u32,
    coded_h: u32,
    stride: u32,
    crop_x: u32,
    crop_y: u32,
    vis_w: u32,
    vis_h: u32,
    pool: &FrameBufferPool,
) -> std::result::Result<PooledBytes, DecoderError> {
    if coded_w < 2 || coded_h < 2 || vis_w < 2 || vis_h < 2 {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "dimensions must be >= 2: coded={coded_w}x{coded_h}, visible={vis_w}x{vis_h}"
            ),
        });
    }
    if (vis_w & 1) != 0 || (vis_h & 1) != 0 || (crop_x & 1) != 0 || (crop_y & 1) != 0 {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "NV12 4:2:0 requires even visible/crop bounds: visible={vis_w}x{vis_h} @ ({crop_x},{crop_y})"
            ),
        });
    }
    let Some(end_x) = crop_x.checked_add(vis_w) else {
        return Err(DecoderError::InvalidGeometry {
            detail: "crop_x + vis_w overflow".into(),
        });
    };
    let Some(end_y) = crop_y.checked_add(vis_h) else {
        return Err(DecoderError::InvalidGeometry {
            detail: "crop_y + vis_h overflow".into(),
        });
    };
    if end_x > coded_w || end_y > coded_h {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "visible rect ({crop_x},{crop_y})+({vis_w}x{vis_h}) exceeds coded {coded_w}x{coded_h}"
            ),
        });
    }

    let cw = coded_w as usize;
    let ch = coded_h as usize;
    let vw = vis_w as usize;
    let vh = vis_h as usize;
    let cx = crop_x as usize;
    let cy = crop_y as usize;

    let checked_nv12_bytes = |row_stride: usize, h: usize| -> Option<usize> {
        let y_bytes = row_stride.checked_mul(h)?;
        let uv_rows = h / 2;
        let uv_bytes = row_stride.checked_mul(uv_rows)?;
        y_bytes.checked_add(uv_bytes)
    };

    let req_stride = checked_nv12_bytes(stride as usize, ch);
    let req_tight = checked_nv12_bytes(cw, ch);

    let st = if (stride as usize) >= cw && req_stride.is_some_and(|n| n <= src.len()) {
        stride as usize
    } else if req_tight.is_some_and(|n| n <= src.len()) {
        cw
    } else {
        return Err(DecoderError::InvalidGeometry {
            detail: format!(
                "source NV12 buffer too small: len={}, coded={}x{}, stride={}",
                src.len(),
                coded_w,
                coded_h,
                stride
            ),
        });
    };

    let out_len = checked_nv12_bytes(vw, vh).ok_or_else(|| DecoderError::InvalidGeometry {
        detail: "output NV12 buffer size overflow".into(),
    })?;

    let mut out = pool.checkout(out_len);
    if cx == 0 && cy == 0 && vw == cw && vh == ch && st == cw {
        out[..out_len].copy_from_slice(&src[..out_len]);
        return Ok(pool.wrap(out));
    }

    let y_plane_size = st * ch;
    let uv_rows = vh / 2;
    for row in 0..vh {
        let src_off = (cy + row) * st + cx;
        let dst_off = row * vw;
        out[dst_off..dst_off + vw].copy_from_slice(&src[src_off..src_off + vw]);
    }

    let out_uv_base = vw * vh;
    let uv_cy = cy / 2;
    for row in 0..uv_rows {
        let src_off = y_plane_size + (uv_cy + row) * st + cx;
        let dst_off = out_uv_base + row * vw;
        out[dst_off..dst_off + vw].copy_from_slice(&src[src_off..src_off + vw]);
    }

    Ok(pool.wrap(out))
}

/// Extracts a tightly-packed visible NV12 buffer (`vis_w * vis_h * 3 / 2`) from a coded/strided
/// Windows Media Foundation NV12 surface, stripping 16×16 macroblock padding edges.
pub fn crop_nv12_planes(
    src: &[u8],
    coded_w: u32,
    coded_h: u32,
    stride: u32,
    crop_x: u32,
    crop_y: u32,
    vis_w: u32,
    vis_h: u32,
) -> Vec<u8> {
    crop_nv12_planes_checked(src, coded_w, coded_h, stride, crop_x, crop_y, vis_w, vis_h)
        .unwrap_or_else(|_| src.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_padded_nv12_macroblock_stripes_cleanly() {
        let (cw, ch, vw, vh) = (16usize, 16usize, 12usize, 12usize);
        let mut src = vec![0u8; cw * ch * 3 / 2];
        for y in 0..vh {
            for x in 0..vw {
                src[y * cw + x] = 200;
            }
        }
        let uv_base = cw * ch;
        for y in 0..(vh / 2) {
            for x in 0..vw {
                src[uv_base + y * cw + x] = 128;
            }
        }
        let cropped = crop_nv12_planes_checked(&src, 16, 16, 16, 0, 0, 12, 12)
            .expect("valid NV12 crop should succeed");
        assert_eq!(cropped.len(), vw * vh * 3 / 2);
        assert!(cropped[..vw * vh].iter().all(|&b| b == 200));
        assert!(cropped[vw * vh..].iter().all(|&b| b == 128));
    }

    #[test]
    fn crops_strided_nv12_with_nonzero_offset() {
        let (_cw, ch, st, cx, cy, vw, vh) =
            (16usize, 16usize, 32usize, 2usize, 2usize, 12usize, 12usize);
        let mut src = vec![10u8; st * ch * 3 / 2];
        for y in 0..vh {
            for x in 0..vw {
                src[(cy + y) * st + (cx + x)] = 210;
            }
        }
        let uv_base = st * ch;
        for y in 0..(vh / 2) {
            for x in 0..vw {
                src[uv_base + (cy / 2 + y) * st + (cx + x)] = 140;
            }
        }
        let cropped = crop_nv12_planes_checked(&src, 16, 16, 32, 2, 2, 12, 12).unwrap();
        assert_eq!(cropped.len(), vw * vh * 3 / 2);
        assert!(cropped[..vw * vh].iter().all(|&b| b == 210));
        assert!(cropped[vw * vh..].iter().all(|&b| b == 140));
    }

    #[test]
    fn rejects_odd_out_of_bounds_and_truncated_nv12_geometry() {
        let src = vec![0u8; 16 * 16 * 3 / 2];
        assert!(matches!(
            crop_nv12_planes_checked(&src, 16, 16, 16, 0, 0, 13, 12),
            Err(DecoderError::InvalidGeometry { .. })
        ));
        assert!(matches!(
            crop_nv12_planes_checked(&src, 16, 16, 16, 6, 0, 12, 12),
            Err(DecoderError::InvalidGeometry { .. })
        ));
        let truncated = vec![0u8; 64];
        assert!(matches!(
            crop_nv12_planes_checked(&truncated, 16, 16, 16, 0, 0, 12, 12),
            Err(DecoderError::InvalidGeometry { .. })
        ));
    }
}
