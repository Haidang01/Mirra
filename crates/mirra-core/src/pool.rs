//! Bounded zero-realloc frame buffer pool for NV12 / RGBA8 video frames.
//!
//! Eliminates steady-state per-frame heap allocations (~270 MiB/s at 1184x2576 NV12 60fps)
//! by automatically recycling owned `Vec<u8>` allocations back into a bounded pool when
//! the last `PooledBytes` reference drops.

use std::ops::Deref;
use std::sync::{Arc, Mutex};

const DEFAULT_MAX_POOLED_BUFFERS: usize = 5;

/// Bounded, thread-safe pool of reusable byte buffers.
#[derive(Debug, Clone)]
pub struct FrameBufferPool {
    buffers: Arc<Mutex<Vec<Vec<u8>>>>,
    max_buffers: usize,
}

impl Default for FrameBufferPool {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_POOLED_BUFFERS)
    }
}

impl FrameBufferPool {
    pub fn new(max_buffers: usize) -> Self {
        Self {
            buffers: Arc::new(Mutex::new(Vec::with_capacity(max_buffers))),
            max_buffers: max_buffers.max(1),
        }
    }

    /// Checks out a buffer sized to exactly `len` bytes without redundant zero-filling when
    /// reusing a previously initialized buffer of equal or greater length (eliminates ~274 MiB/s
    /// steady-state `memset(0)` churn on full-resolution NV12 frames).
    pub fn checkout(&self, len: usize) -> Vec<u8> {
        let mut reuse = self
            .buffers
            .lock()
            .ok()
            .and_then(|mut guard| guard.pop())
            .unwrap_or_default();
        if reuse.len() < len {
            reuse.resize(len, 0);
        } else if reuse.len() > len {
            reuse.truncate(len);
        }
        reuse
    }

    /// Wraps a filled `Vec<u8>` into a `PooledBytes` handle that returns the buffer to this pool
    /// when all clones are dropped.
    pub fn wrap(&self, buf: Vec<u8>) -> PooledBytes {
        PooledBytes {
            inner: Arc::new(PooledBufferInner {
                data: buf,
                pool: Some(self.clone()),
            }),
        }
    }

    /// Number of currently idle recycled buffers waiting in the pool.
    pub fn idle_count(&self) -> usize {
        self.buffers.lock().map(|g| g.len()).unwrap_or(0)
    }

    fn recycle(&self, buf: Vec<u8>) {
        // Guard against retaining abnormally huge allocations (>32 MiB).
        // Preserve initialized `len` so the next checkout of the same resolution avoids `memset(0)`.
        if buf.capacity() == 0 || buf.capacity() > 32 * 1024 * 1024 {
            return;
        }
        if let Ok(mut guard) = self.buffers.lock() {
            if guard.len() < self.max_buffers {
                guard.push(buf);
            }
        }
    }
}

#[derive(Debug)]
struct PooledBufferInner {
    data: Vec<u8>,
    pool: Option<FrameBufferPool>,
}

impl Drop for PooledBufferInner {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            let taken = std::mem::take(&mut self.data);
            pool.recycle(taken);
        }
    }
}

/// Cheaply cloneable, immutable byte buffer handle for `VideoFrame::data` that optionally
/// returns its backing `Vec<u8>` allocation to a [`FrameBufferPool`] on final drop.
#[derive(Debug, Clone)]
pub struct PooledBytes {
    inner: Arc<PooledBufferInner>,
}

impl PooledBytes {
    pub fn from_vec(data: Vec<u8>) -> Self {
        Self {
            inner: Arc::new(PooledBufferInner { data, pool: None }),
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.inner.data
    }

    pub fn len(&self) -> usize {
        self.inner.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.data.is_empty()
    }
}

impl Deref for PooledBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.inner.data
    }
}

impl AsRef<[u8]> for PooledBytes {
    fn as_ref(&self) -> &[u8] {
        &self.inner.data
    }
}

impl From<Vec<u8>> for PooledBytes {
    fn from(data: Vec<u8>) -> Self {
        Self::from_vec(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycles_buffers_without_reallocation_and_respects_bound() {
        let pool = FrameBufferPool::new(2);
        assert_eq!(pool.idle_count(), 0);

        let b1 = pool.checkout(4096);
        let ptr1 = b1.as_ptr();
        let handle1 = pool.wrap(b1);
        let clone1 = handle1.clone();
        drop(handle1);
        // Still referenced by clone1 -> not recycled yet
        assert_eq!(pool.idle_count(), 0);
        drop(clone1);
        // Last ref dropped -> recycled cleanly
        assert_eq!(pool.idle_count(), 1);

        // Next checkout reuses the exact same heap allocation (zero realloc!)
        let b2 = pool.checkout(4096);
        assert_eq!(b2.as_ptr(), ptr1);
        assert_eq!(pool.idle_count(), 0);

        // Verify pool cap (max 2 buffers)
        let h1 = pool.wrap(b2);
        let h2 = pool.wrap(pool.checkout(4096));
        let h3 = pool.wrap(pool.checkout(4096));
        drop(h1);
        drop(h2);
        drop(h3);
        assert_eq!(pool.idle_count(), 2);
    }

    #[test]
    fn p11_stress_1000_hd_frames_constant_pool_bound_zero_leak() {
        let pool = FrameBufferPool::new(4);
        let hd_nv12_bytes = 1920 * 1080 * 3 / 2; // 3,110,400 bytes per frame (~3.1 MB)
        let mut first_ptr = None;
        let mut reused_hits = 0usize;

        for i in 0..1000usize {
            let mut buf = pool.checkout(hd_nv12_bytes);
            if let Some(p) = first_ptr {
                if buf.as_ptr() == p {
                    reused_hits += 1;
                }
            } else {
                first_ptr = Some(buf.as_ptr());
            }
            buf[0] = (i & 0xFF) as u8;
            let handle = pool.wrap(buf);
            assert_eq!(handle.len(), hd_nv12_bytes);
            drop(handle);
        }

        assert_eq!(pool.idle_count(), 1);
        assert_eq!(
            reused_hits, 999,
            "all 999 subsequent frames must reuse the same heap allocation"
        );
    }

    #[test]
    fn checkout_handles_resolution_grow_and_shrink_without_realloc_on_shrink() {
        let pool = FrameBufferPool::new(2);
        let mut b1 = pool.checkout(8192);
        let ptr = b1.as_ptr();
        b1.fill(0xAB);
        drop(pool.wrap(b1));

        // Shrinking reuses exact allocation and truncates to requested len
        let b2 = pool.checkout(4096);
        assert_eq!(b2.as_ptr(), ptr);
        assert_eq!(b2.len(), 4096);
        drop(pool.wrap(b2));

        // Growing back within capacity still reuses allocation and extends to requested len
        let b3 = pool.checkout(8192);
        assert_eq!(b3.as_ptr(), ptr);
        assert_eq!(b3.len(), 8192);
    }
}
