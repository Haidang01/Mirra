//! Zero-copy, sliding-window pipelined AFC transfer engine with overlapped disk I/O.
//!
//! Uses `idevice 0.1.68`'s public `AfcClient::idevice` + `Idevice::get_socket()` / `Idevice::new()`
//! so we eliminate all three `idevice::afc::FileDescriptor` bottlenecks WITHOUT forking `idevice`:
//! 1. **Zero 64 KiB write slicing** and **zero 3× 1 MiB copies per chunk** (reads/writes directly
//!    into pre-allocated recycled buffers on `Box<dyn ReadWrite>`).
//! 2. **True AFC Sliding-Window Pipelining** (`depth = 3` download / `depth = 2` upload via
//!    deadlock-free `tokio::io::split` + `try_join!` + `unsplit`).
//! 3. **Overlapped Disk I/O** via bounded producer/consumer channels + `BufReader`/`BufWriter`
//!    + NTFS `set_len` pre-allocation on downloads.
//! 4. **1-RTT Small File Read** (`read_afc_file_bounded_fast`) that detects EOF on short reads
//!    instead of burning an extra EOF round-trip on every 15 KB thumbnail.

use idevice::services::afc::opcode::{AfcFopenMode, AfcOpcode};
use idevice::services::afc::packet::AfcPacketHeader;
use idevice::services::afc::{AfcClient, MAGIC};
use idevice::{Idevice, ReadWrite};
use mirra_core::{MirraError, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::sync::mpsc;

static NEXT_FAST_PKT_NUM: AtomicU64 = AtomicU64::new(10_000_000);

#[inline]
fn next_pkt_num() -> u64 {
    NEXT_FAST_PKT_NUM.fetch_add(1, Ordering::Relaxed)
}

#[inline]
fn encode_header(
    buf: &mut [u8],
    entire_len: u64,
    header_payload_len: u64,
    pkt_num: u64,
    op: AfcOpcode,
) {
    buf[0..8].copy_from_slice(&MAGIC.to_le_bytes());
    buf[8..16].copy_from_slice(&entire_len.to_le_bytes());
    buf[16..24].copy_from_slice(&header_payload_len.to_le_bytes());
    buf[24..32].copy_from_slice(&pkt_num.to_le_bytes());
    buf[32..40].copy_from_slice(&(op as u64).to_le_bytes());
}

struct ParsedHeader {
    entire_len: u64,
    header_payload_len: u64,
    op_raw: u64,
}

async fn read_afc_header<R: tokio::io::AsyncRead + Unpin>(rd: &mut R) -> Result<ParsedHeader> {
    let mut raw = [0u8; 40];
    rd.read_exact(&mut raw)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "afc_fast::read_header".into(),
            message: format!("Lỗi đọc gói dữ liệu AFC: {e}"),
        })?;
    let magic = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    if magic != MAGIC {
        return Err(MirraError::Protocol {
            stage: "afc_fast::bad_magic".into(),
            message: format!("Invalid AFC magic: 0x{magic:016X}"),
        });
    }
    let entire_len = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    let header_payload_len = u64::from_le_bytes(raw[16..24].try_into().unwrap());
    let op_raw = u64::from_le_bytes(raw[32..40].try_into().unwrap());
    if header_payload_len < AfcPacketHeader::LEN || entire_len < header_payload_len {
        return Err(MirraError::Protocol {
            stage: "afc_fast::bad_lengths".into(),
            message: format!(
                "Malformed AFC header lengths: entire={entire_len}, hdr={header_payload_len}"
            ),
        });
    }
    Ok(ParsedHeader {
        entire_len,
        header_payload_len,
        op_raw,
    })
}

async fn discard_exact<R: tokio::io::AsyncRead + Unpin>(
    rd: &mut R,
    mut remaining: usize,
) -> Result<()> {
    let mut sink = [0u8; 4096];
    while remaining > 0 {
        let n = remaining.min(sink.len());
        rd.read_exact(&mut sink[..n])
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "afc_fast::discard".into(),
                message: e.to_string(),
            })?;
        remaining -= n;
    }
    Ok(())
}

async fn afc_open_raw<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    sock: &mut S,
    remote_path: &str,
    mode: AfcFopenMode,
) -> Result<u64> {
    let path_bytes = remote_path.as_bytes();
    // AFC FileOpen header payload: [u64_le mode][path bytes][optional NUL]
    let hdr_len = AfcPacketHeader::LEN + 8 + path_bytes.len() as u64 + 1;
    let mut pkt = Vec::with_capacity(hdr_len as usize);
    pkt.resize(40, 0);
    encode_header(
        &mut pkt,
        hdr_len,
        hdr_len,
        next_pkt_num(),
        AfcOpcode::FileOpen,
    );
    pkt.extend_from_slice(&(mode as u64).to_le_bytes());
    pkt.extend_from_slice(path_bytes);
    pkt.push(0);

    sock.write_all(&pkt)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "afc_fast::open_write".into(),
            message: format!("Không gửi được lệnh mở tệp ({remote_path}): {e}"),
        })?;
    sock.flush().await.map_err(|e| MirraError::Protocol {
        stage: "afc_fast::open_flush".into(),
        message: e.to_string(),
    })?;

    let resp = read_afc_header(sock).await?;
    let extra_hdr = (resp.header_payload_len - AfcPacketHeader::LEN) as usize;
    let body_len = (resp.entire_len - resp.header_payload_len) as usize;
    if resp.op_raw == AfcOpcode::FileOpenRes as u64 && extra_hdr >= 8 {
        let mut fd_bytes = [0u8; 8];
        sock.read_exact(&mut fd_bytes)
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "afc_fast::open_fd".into(),
                message: e.to_string(),
            })?;
        if extra_hdr > 8 {
            discard_exact(sock, extra_hdr - 8).await?;
        }
        if body_len > 0 {
            discard_exact(sock, body_len).await?;
        }
        return Ok(u64::from_le_bytes(fd_bytes));
    }

    // Error status response
    let mut status_code = u64::MAX;
    if extra_hdr >= 8 {
        let mut sb = [0u8; 8];
        sock.read_exact(&mut sb)
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "afc_fast::open_status".into(),
                message: e.to_string(),
            })?;
        status_code = u64::from_le_bytes(sb);
        if extra_hdr > 8 {
            discard_exact(sock, extra_hdr - 8).await?;
        }
    } else if extra_hdr > 0 {
        discard_exact(sock, extra_hdr).await?;
    }
    if body_len > 0 {
        discard_exact(sock, body_len).await?;
    }
    Err(MirraError::Protocol {
        stage: "afc_fast::open_rejected".into(),
        message: format!("Không mở được tệp trên iPhone ({remote_path}): AFC status {status_code}"),
    })
}

async fn afc_close_raw<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    sock: &mut S,
    fd: u64,
) -> Result<()> {
    let mut pkt = [0u8; 48];
    encode_header(&mut pkt, 48, 48, next_pkt_num(), AfcOpcode::FileClose);
    pkt[40..48].copy_from_slice(&fd.to_le_bytes());
    sock.write_all(&pkt)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "afc_fast::close_write".into(),
            message: e.to_string(),
        })?;
    sock.flush().await.map_err(|e| MirraError::Protocol {
        stage: "afc_fast::close_flush".into(),
        message: e.to_string(),
    })?;
    let resp = read_afc_header(sock).await?;
    let rem = (resp.entire_len - AfcPacketHeader::LEN) as usize;
    if rem > 0 {
        discard_exact(sock, rem).await?;
    }
    Ok(())
}

/// Extracts the raw `Box<dyn ReadWrite>` from an `AfcClient`, runs `op`, and restores it cleanly
/// when the protocol stream remains synchronized.
async fn with_raw_socket<T, F, Fut>(afc: &mut AfcClient, op: F) -> Result<T>
where
    F: FnOnce(Box<dyn ReadWrite>) -> Fut,
    Fut: std::future::Future<Output = (Option<Box<dyn ReadWrite>>, Result<T>)>,
{
    let udid = afc.idevice.udid().map(ToOwned::to_owned);
    let dummy = Idevice::new(Box::new(DummyRw), "mirra");
    let owned_idev = std::mem::replace(&mut afc.idevice, dummy);
    let Some(sock) = owned_idev.get_socket() else {
        return Err(MirraError::Protocol {
            stage: "afc_fast::missing_socket".into(),
            message: "AFC connection socket is already closed".into(),
        });
    };
    let (returned_sock, res) = op(sock).await;
    if let Some(s) = returned_sock {
        let mut restored = Idevice::new(s, "mirra");
        if let Some(u) = udid {
            restored.set_udid(u);
        }
        afc.idevice = restored;
    }
    res
}

/// Lightweight dummy `AsyncRead + AsyncWrite` used only during `std::mem::replace` swap.
struct DummyRw;
impl tokio::io::AsyncRead for DummyRw {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "AFC socket checked out",
        )))
    }
}
impl tokio::io::AsyncWrite for DummyRw {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(Err(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "AFC socket checked out",
        )))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
impl std::fmt::Debug for DummyRw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DummyRw")
    }
}

/// Fast 1-RTT small file read (e.g. grid thumbnails & previews) with zero extra EOF round-trip
/// when the returned chunk is shorter than the requested size.
pub(crate) async fn read_afc_file_bounded_fast(
    afc: &mut AfcClient,
    remote_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let remote = remote_path.to_string();
    with_raw_socket(afc, |mut sock| async move {
        let fd = match afc_open_raw(&mut sock, &remote, AfcFopenMode::RdOnly).await {
            Ok(fd) => fd,
            Err(e) => {
                // If open was rejected cleanly by AFC status (file doesn't exist), socket is STILL valid!
                let keep = matches!(&e, MirraError::Protocol { stage, .. } if stage == "afc_fast::open_rejected");
                return (if keep { Some(sock) } else { None }, Err(e));
            }
        };

        let chunk_req = max_bytes.clamp(64 * 1024, 512 * 1024);
        let mut out = Vec::new();
        let mut req = [0u8; 56];
        let mut err_out: Option<MirraError> = None;

        loop {
            encode_header(&mut req, 56, 56, next_pkt_num(), AfcOpcode::Read);
            req[40..48].copy_from_slice(&fd.to_le_bytes());
            req[48..56].copy_from_slice(&(chunk_req as u64).to_le_bytes());
            if let Err(e) = sock.write_all(&req).await {
                err_out = Some(MirraError::Protocol {
                    stage: "afc_fast::small_read_wr".into(),
                    message: e.to_string(),
                });
                return (None, Err(err_out.unwrap()));
            }
            if let Err(e) = sock.flush().await {
                return (
                    None,
                    Err(MirraError::Protocol {
                        stage: "afc_fast::small_read_flush".into(),
                        message: e.to_string(),
                    }),
                );
            }
            let resp = match read_afc_header(&mut sock).await {
                Ok(h) => h,
                Err(e) => return (None, Err(e)),
            };
            let extra_hdr = (resp.header_payload_len - AfcPacketHeader::LEN) as usize;
            let body_len = (resp.entire_len - resp.header_payload_len) as usize;
            if extra_hdr > 0 {
                if let Err(e) = discard_exact(&mut sock, extra_hdr).await {
                    return (None, Err(e));
                }
            }
            if resp.op_raw == AfcOpcode::Status as u64 {
                if body_len > 0 && discard_exact(&mut sock, body_len).await.is_err() {
                    return (None, Err(MirraError::Protocol {
                        stage: "afc_fast::small_read_status".into(),
                        message: "AFC status error".into(),
                    }));
                }
                break;
            }
            if body_len == 0 {
                break;
            }
            if out.len().saturating_add(body_len) > max_bytes {
                if discard_exact(&mut sock, body_len).await.is_err() {
                    return (
                        None,
                        Err(MirraError::Other(
                            "Tệp quá lớn để xem trước nhanh — bấm \"Mở ngoài\" để xem.".into(),
                        )),
                    );
                }
                err_out = Some(MirraError::Other(
                    "Tệp quá lớn để xem trước nhanh — bấm \"Mở ngoài\" để xem.".into(),
                ));
                break;
            }
            let start = out.len();
            out.resize(start + body_len, 0);
            if let Err(e) = sock.read_exact(&mut out[start..]).await {
                return (
                    None,
                    Err(MirraError::Protocol {
                        stage: "afc_fast::small_read_body".into(),
                        message: e.to_string(),
                    }),
                );
            }
            // Short read means EOF immediately — saves an entire RTT on every thumbnail!
            if body_len < chunk_req {
                break;
            }
        }

        if afc_close_raw(&mut sock, fd).await.is_err() {
            return (
                None,
                err_out.map(Err).unwrap_or(Ok(out)),
            );
        }
        match err_out {
            Some(e) => (Some(sock), Err(e)),
            None => (Some(sock), Ok(out)),
        }
    })
    .await
}

/// Pipelined AFC -> Local File downloader with overlapped async disk writer, recycled buffers,
/// and NTFS `set_len` pre-allocation.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fast_stream_afc_to_local<F>(
    afc: &mut AfcClient,
    remote_path: &str,
    local_path: &Path,
    expected_size: u64,
    chunk_bytes: usize,
    pipeline_depth: usize,
    cancel: &AtomicBool,
    mut on_chunk: F,
) -> Result<bool>
where
    F: FnMut(u64),
{
    let remote = remote_path.to_string();
    let local = local_path.to_path_buf();
    let depth = pipeline_depth.clamp(1, 4);

    // Pre-create & pre-allocate local file before checking out AFC socket
    let file = tokio::fs::File::create(&local)
        .await
        .map_err(MirraError::Io)?;
    if expected_size > 0 {
        let _ = file.set_len(expected_size).await;
    }

    with_raw_socket(afc, |mut sock| async move {
        let fd = match afc_open_raw(&mut sock, &remote, AfcFopenMode::RdOnly).await {
            Ok(fd) => fd,
            Err(e) => {
                let keep = matches!(&e, MirraError::Protocol { stage, .. } if stage == "afc_fast::open_rejected");
                return (if keep { Some(sock) } else { None }, Err(e));
            }
        };

        // Overlapped async disk writer with recycled buffers (0 steady-state allocs)
        let (disk_tx, mut disk_rx) = mpsc::channel::<Vec<u8>>(depth + 1);
        let (recycle_tx, mut recycle_rx) = mpsc::channel::<Vec<u8>>(depth + 2);
        for _ in 0..(depth + 2) {
            let _ = recycle_tx.try_send(vec![0u8; chunk_bytes]);
        }

        let disk_task = tokio::spawn(async move {
            let mut writer = BufWriter::with_capacity(chunk_bytes.min(1024 * 1024), file);
            while let Some(buf) = disk_rx.recv().await {
                if let Err(e) = writer.write_all(&buf).await {
                    return Err(MirraError::Io(e));
                }
                let _ = recycle_tx.try_send(buf);
            }
            writer.flush().await.map_err(MirraError::Io)?;
            Ok::<(), MirraError>(())
        });

        let mut in_flight: usize = 0;
        let mut issued_bytes: u64 = 0;
        let mut eof_reached = false;
        let mut cancelled = false;
        let mut stream_err: Option<MirraError> = None;
        let mut req = [0u8; 56];

        // Prime sliding window with up to `depth` 56-byte Read requests (never fills OS send buf!)
        let issue_one_read = |req_buf: &mut [u8; 56], fd: u64, len: usize| {
            encode_header(req_buf, 56, 56, next_pkt_num(), AfcOpcode::Read);
            req_buf[40..48].copy_from_slice(&fd.to_le_bytes());
            req_buf[48..56].copy_from_slice(&(len as u64).to_le_bytes());
        };

        let can_issue_more = |eof: bool, issued: u64| -> bool {
            if eof {
                return false;
            }
            if expected_size > 0 {
                issued < expected_size
            } else {
                true
            }
        };

        // Initial pipeline fill
        while in_flight < depth && can_issue_more(eof_reached, issued_bytes) {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let req_len = if expected_size > 0 {
                (expected_size - issued_bytes).min(chunk_bytes as u64) as usize
            } else {
                chunk_bytes
            };
            issue_one_read(&mut req, fd, req_len);
            if let Err(e) = sock.write_all(&req).await {
                stream_err = Some(MirraError::Protocol {
                    stage: "afc_fast::dl_req_write".into(),
                    message: e.to_string(),
                });
                break;
            }
            issued_bytes = issued_bytes.saturating_add(req_len as u64);
            in_flight += 1;
        }
        if stream_err.is_none() && in_flight > 0 {
            if let Err(e) = sock.flush().await {
                stream_err = Some(MirraError::Protocol {
                    stage: "afc_fast::dl_req_flush".into(),
                    message: e.to_string(),
                });
            }
        }

        // Main sliding-window pump: drain 1 response -> hand off to disk -> issue next Read
        while stream_err.is_none() && in_flight > 0 {
            let resp = match read_afc_header(&mut sock).await {
                Ok(h) => h,
                Err(e) => {
                    stream_err = Some(e);
                    break;
                }
            };
            in_flight -= 1;

            let extra_hdr = (resp.header_payload_len - AfcPacketHeader::LEN) as usize;
            let body_len = (resp.entire_len - resp.header_payload_len) as usize;
            if extra_hdr > 0 {
                if let Err(e) = discard_exact(&mut sock, extra_hdr).await {
                    stream_err = Some(e);
                    break;
                }
            }

            if resp.op_raw == AfcOpcode::Status as u64 {
                if body_len > 0 {
                    let _ = discard_exact(&mut sock, body_len).await;
                }
                eof_reached = true;
            } else if body_len == 0 {
                eof_reached = true;
            } else {
                let mut buf = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| Vec::with_capacity(body_len));
                buf.resize(body_len, 0);
                if let Err(e) = sock.read_exact(&mut buf).await {
                    stream_err = Some(MirraError::Protocol {
                        stage: "afc_fast::dl_body".into(),
                        message: e.to_string(),
                    });
                    break;
                }
                if body_len < chunk_bytes && expected_size == 0 {
                    eof_reached = true;
                }
                if !cancelled {
                    on_chunk(body_len as u64);
                    if disk_tx.send(buf).await.is_err() {
                        stream_err = Some(MirraError::Other("Disk writer closed early".into()));
                        break;
                    }
                }
            }

            if !cancelled && cancel.load(Ordering::Relaxed) {
                cancelled = true;
            }

            // Refill window up to `depth` while not cancelled and not at EOF
            if !cancelled && can_issue_more(eof_reached, issued_bytes) {
                let mut wrote_any = false;
                while in_flight < depth && can_issue_more(eof_reached, issued_bytes) {
                    let req_len = if expected_size > 0 {
                        (expected_size - issued_bytes).min(chunk_bytes as u64) as usize
                    } else {
                        chunk_bytes
                    };
                    issue_one_read(&mut req, fd, req_len);
                    if let Err(e) = sock.write_all(&req).await {
                        stream_err = Some(MirraError::Protocol {
                            stage: "afc_fast::dl_req_write".into(),
                            message: e.to_string(),
                        });
                        break;
                    }
                    issued_bytes = issued_bytes.saturating_add(req_len as u64);
                    in_flight += 1;
                    wrote_any = true;
                }
                if wrote_any && stream_err.is_none() {
                    if let Err(e) = sock.flush().await {
                        stream_err = Some(MirraError::Protocol {
                            stage: "afc_fast::dl_req_flush".into(),
                            message: e.to_string(),
                        });
                        break;
                    }
                }
            }
        }

        // Signal disk writer to flush and finish
        drop(disk_tx);
        let disk_res = match disk_task.await {
            Ok(r) => r,
            Err(e) => Err(MirraError::Other(format!("Disk writer join error: {e}"))),
        };

        if let Some(err) = stream_err {
            return (None, Err(err));
        }

        // Close remote FD cleanly — keeps warm AFC session alive even after user cancel!
        if let Err(e) = afc_close_raw(&mut sock, fd).await {
            return (None, Err(e));
        }

        if let Err(e) = disk_res {
            return (Some(sock), Err(e));
        }
        (Some(sock), Ok(!cancelled))
    })
    .await
}

/// Pipelined Local File -> AFC uploader with overlapped async disk read-ahead, single-buffer
/// zero-copy framing (no 64 KiB slicing, no 3× copies), and deadlock-free split reader/writer.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fast_stream_local_to_afc<F>(
    afc: &mut AfcClient,
    local_path: &Path,
    remote_path: &str,
    chunk_bytes: usize,
    pipeline_depth: usize,
    cancel: Arc<AtomicBool>,
    mut on_chunk: F,
) -> Result<bool>
where
    F: FnMut(u64) + Send,
{
    let file = tokio::fs::File::open(local_path)
        .await
        .map_err(MirraError::Io)?;
    let remote = remote_path.to_string();
    let depth = pipeline_depth.clamp(1, 3);

    with_raw_socket(afc, |mut sock| async move {
        let fd = match afc_open_raw(&mut sock, &remote, AfcFopenMode::Wr).await {
            Ok(fd) => fd,
            Err(e) => {
                let keep = matches!(&e, MirraError::Protocol { stage, .. } if stage == "afc_fast::open_rejected");
                return (if keep { Some(sock) } else { None }, Err(e));
            }
        };

        // Overlapped async disk reader: reads straight into offset `48..` of pre-allocated
        // AFC Write frame buffers so sender writes `[40B hdr | 8B fd | payload]` with ZERO copy!
        const WRITE_HDR_LEN: usize = 48;
        let (disk_tx, mut disk_rx) = mpsc::channel::<(Vec<u8>, usize)>(depth + 1);
        let (recycle_tx, mut recycle_rx) = mpsc::channel::<Vec<u8>>(depth + 2);
        for _ in 0..(depth + 2) {
            let _ = recycle_tx.try_send(vec![0u8; WRITE_HDR_LEN + chunk_bytes]);
        }

        let cancel_reader = Arc::clone(&cancel);
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(chunk_bytes.min(1024 * 1024), file);
            loop {
                if cancel_reader.load(Ordering::Relaxed) {
                    return Ok::<(), MirraError>(());
                }
                let mut buf = match recycle_rx.recv().await {
                    Some(b) => b,
                    None => vec![0u8; WRITE_HDR_LEN + chunk_bytes],
                };
                if buf.len() < WRITE_HDR_LEN + chunk_bytes {
                    buf.resize(WRITE_HDR_LEN + chunk_bytes, 0);
                }
                // Fill up to `chunk_bytes` per AFC Write packet
                let mut filled = 0usize;
                while filled < chunk_bytes {
                    match reader
                        .read(&mut buf[WRITE_HDR_LEN + filled..WRITE_HDR_LEN + chunk_bytes])
                        .await
                    {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) => return Err(MirraError::Io(e)),
                    }
                }
                if filled == 0 {
                    break;
                }
                if disk_tx.send((buf, filled)).await.is_err() {
                    break;
                }
            }
            Ok::<(), MirraError>(())
        });

        // Deadlock-free concurrent pipeline: split socket so `rd` drains 48B Status ACKs while
        // `wr` streams full Write packets up to `depth` in flight!
        let (mut rd, mut wr) = tokio::io::split(sock);
        let (ack_tx, mut ack_rx) = mpsc::channel::<usize>(depth);
        let cancel_wr = Arc::clone(&cancel);

        let write_fut = async {
            let mut cancelled = false;
            while let Some((mut buf, payload_len)) = disk_rx.recv().await {
                if cancel_wr.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                // Reserve one in-flight pipeline slot BEFORE sending
                if ack_tx.send(payload_len).await.is_err() {
                    return Err(MirraError::Protocol {
                        stage: "afc_fast::ul_ack_closed".into(),
                        message: "AFC upload reader exited early".into(),
                    });
                }
                let entire_len = (WRITE_HDR_LEN + payload_len) as u64;
                encode_header(
                    &mut buf,
                    entire_len,
                    WRITE_HDR_LEN as u64,
                    next_pkt_num(),
                    AfcOpcode::Write,
                );
                buf[40..48].copy_from_slice(&fd.to_le_bytes());
                wr.write_all(&buf[..WRITE_HDR_LEN + payload_len])
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "afc_fast::ul_write".into(),
                        message: format!("Lỗi ghi tệp sang iPhone: {e}"),
                    })?;
                let _ = recycle_tx.try_send(buf);
            }
            wr.flush().await.map_err(|e| MirraError::Protocol {
                stage: "afc_fast::ul_flush".into(),
                message: e.to_string(),
            })?;
            drop(ack_tx);
            Ok::<bool, MirraError>(cancelled)
        };

        let read_fut = async {
            while let Some(chunk_len) = ack_rx.recv().await {
                let resp = read_afc_header(&mut rd).await?;
                let extra_hdr = (resp.header_payload_len - AfcPacketHeader::LEN) as usize;
                let body_len = (resp.entire_len - resp.header_payload_len) as usize;
                let mut status_code = 0u64;
                if extra_hdr >= 8 {
                    let mut sb = [0u8; 8];
                    rd.read_exact(&mut sb)
                        .await
                        .map_err(|e| MirraError::Protocol {
                            stage: "afc_fast::ul_status".into(),
                            message: e.to_string(),
                        })?;
                    status_code = u64::from_le_bytes(sb);
                    if extra_hdr > 8 {
                        discard_exact(&mut rd, extra_hdr - 8).await?;
                    }
                } else if extra_hdr > 0 {
                    discard_exact(&mut rd, extra_hdr).await?;
                }
                if body_len > 0 {
                    discard_exact(&mut rd, body_len).await?;
                }
                if resp.op_raw == AfcOpcode::Status as u64 && status_code != 0 {
                    return Err(MirraError::Protocol {
                        stage: "afc_fast::ul_status_err".into(),
                        message: format!("iPhone từ chối ghi tệp (AFC status {status_code})"),
                    });
                }
                on_chunk(chunk_len as u64);
            }
            Ok::<(), MirraError>(())
        };

        let pipe_res = tokio::try_join!(write_fut, read_fut);
        let reader_res = match reader_task.await {
            Ok(r) => r,
            Err(e) => Err(MirraError::Other(format!("Disk reader join error: {e}"))),
        };

        let mut sock = rd.unsplit(wr);
        match (pipe_res, reader_res) {
            (Ok((cancelled, ())), Ok(())) => {
                if let Err(e) = afc_close_raw(&mut sock, fd).await {
                    return (None, Err(e));
                }
                (Some(sock), Ok(!cancelled))
            }
            (Err(e), _) => (None, Err(e)),
            (_, Err(e)) => {
                let _ = afc_close_raw(&mut sock, fd).await;
                (Some(sock), Err(e))
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Minimal mock `afcd` server over `tokio::io::duplex` supporting FileOpen, Read, Write, FileClose.
    async fn run_mock_afcd(
        mut srv: tokio::io::DuplexStream,
        mut store: Vec<u8>,
        rtt_delay: Duration,
    ) -> Vec<u8> {
        let mut cursor = 0usize;
        while let Ok(hdr) = read_afc_header(&mut srv).await {
            let extra_len = (hdr.header_payload_len - AfcPacketHeader::LEN) as usize;
            let body_len = (hdr.entire_len - hdr.header_payload_len) as usize;
            let mut extra = vec![0u8; extra_len];
            if extra_len > 0 && srv.read_exact(&mut extra).await.is_err() {
                break;
            }
            let mut body = vec![0u8; body_len];
            if body_len > 0 && srv.read_exact(&mut body).await.is_err() {
                break;
            }
            if !rtt_delay.is_zero() {
                tokio::time::sleep(rtt_delay).await;
            }

            if hdr.op_raw == AfcOpcode::FileOpen as u64 {
                let mode = u64::from_le_bytes(extra[0..8].try_into().unwrap());
                if mode == AfcFopenMode::Wr as u64 {
                    store.clear();
                }
                cursor = 0;
                let mut resp = [0u8; 48];
                encode_header(&mut resp, 48, 48, 1, AfcOpcode::FileOpenRes);
                resp[40..48].copy_from_slice(&42u64.to_le_bytes());
                srv.write_all(&resp).await.unwrap();
                srv.flush().await.unwrap();
            } else if hdr.op_raw == AfcOpcode::Read as u64 {
                let req_len = u64::from_le_bytes(extra[8..16].try_into().unwrap()) as usize;
                let avail = store.len().saturating_sub(cursor).min(req_len);
                let slice = &store[cursor..cursor + avail];
                cursor += avail;
                let mut resp = vec![0u8; 40 + avail];
                encode_header(&mut resp, (40 + avail) as u64, 40, 1, AfcOpcode::Data);
                resp[40..].copy_from_slice(slice);
                srv.write_all(&resp).await.unwrap();
                srv.flush().await.unwrap();
            } else if hdr.op_raw == AfcOpcode::Write as u64 {
                store.extend_from_slice(&body);
                let mut resp = [0u8; 48];
                encode_header(&mut resp, 48, 48, 1, AfcOpcode::Status);
                resp[40..48].copy_from_slice(&0u64.to_le_bytes());
                srv.write_all(&resp).await.unwrap();
                srv.flush().await.unwrap();
            } else if hdr.op_raw == AfcOpcode::FileClose as u64 {
                let mut resp = [0u8; 48];
                encode_header(&mut resp, 48, 48, 1, AfcOpcode::Status);
                resp[40..48].copy_from_slice(&0u64.to_le_bytes());
                srv.write_all(&resp).await.unwrap();
                srv.flush().await.unwrap();
            }
        }
        store
    }

    #[tokio::test]
    async fn pipelined_afc_download_upload_and_small_read_preserve_exact_bytes() {
        let payload: Vec<u8> = (0..(1500 * 1024))
            .map(|i| ((i * 31 + 7) & 0xFF) as u8)
            .collect();
        let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
        let server_task = tokio::spawn(run_mock_afcd(
            server_stream,
            payload.clone(),
            Duration::from_millis(2),
        ));

        let mut afc = AfcClient::new(Idevice::new(Box::new(client_stream), "test"));
        let tmp_dir = std::env::temp_dir().join("mirra_afc_fast_test");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let dl_path = tmp_dir.join("downloaded.bin");
        let cancel = Arc::new(AtomicBool::new(false));

        // 1. Pipelined download (depth = 3, chunk = 256 KiB)
        let mut reported = 0u64;
        let finished = fast_stream_afc_to_local(
            &mut afc,
            "/DCIM/test.bin",
            &dl_path,
            payload.len() as u64,
            256 * 1024,
            3,
            &cancel,
            |n| reported += n,
        )
        .await
        .expect("pipelined download must succeed");
        assert!(finished);
        assert_eq!(reported, payload.len() as u64);
        let dl_bytes = std::fs::read(&dl_path).unwrap();
        assert_eq!(dl_bytes, payload);

        // 2. Pipelined upload (depth = 2, chunk = 256 KiB) on the SAME warm AfcClient!
        let mut ul_reported = 0u64;
        let ul_finished = fast_stream_local_to_afc(
            &mut afc,
            &dl_path,
            "/Documents/uploaded.bin",
            256 * 1024,
            2,
            Arc::clone(&cancel),
            |n| ul_reported += n,
        )
        .await
        .expect("pipelined upload must succeed");
        assert!(ul_finished);
        assert_eq!(ul_reported, payload.len() as u64);

        // 3. Fast 1-RTT small read on the SAME warm AfcClient!
        let small =
            read_afc_file_bounded_fast(&mut afc, "/Documents/uploaded.bin", 2 * 1024 * 1024)
                .await
                .expect("small fast read must succeed");
        assert_eq!(small, payload);

        drop(afc);
        let uploaded_store = server_task.await.unwrap();
        assert_eq!(uploaded_store, payload);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
