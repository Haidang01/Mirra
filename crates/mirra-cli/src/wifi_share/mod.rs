//! Web page on this PC through which an iPhone on the same Wi-Fi fetches and sends files.
//!
//! The address holds a random word, new each time; without it the server answers nothing. The
//! connection itself is not encrypted, because an iPhone rejects the certificate of a private PC.

mod http;

use anyhow::{bail, ensure, Context, Result};
use http::{Reply, Request};
use mirra_core::{lan_address, sanitize_remote_name, OfferedFile, ResolvedLanguage, WifiShare};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{debug, info, warn};

/// Tried first, so that the address changes as little as possible.
const PORT: u16 = 47110;
/// The page closes by itself after this long without use.
const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_CONNECTIONS: usize = 24;
/// A connection that stands still this long is given up.
const PATIENCE: Duration = Duration::from_secs(60);
/// Pictures and files are often sent one after the other; they are announced together.
const PAUSE_BETWEEN_FILES: Duration = Duration::from_secs(2);
const PIECE: usize = 256 * 1024;
const PAGE: &str = include_str!("page.html");

/// Called with the number of files that came, and the last one.
type Announce = dyn Fn(usize, &Path) + Send + Sync;

struct Server {
    share: Arc<WifiShare>,
    address: Ipv4Addr,
    /// First part of every path.
    word: String,
    language: ResolvedLanguage,
    folder: PathBuf,
    announce: Box<Announce>,
    unannounced: AtomicUsize,
    last_use: Mutex<Instant>,
}

/// Opens the page and returns at once. It stays until `share` is closed or nobody used it for long.
pub fn start(
    runtime: &tokio::runtime::Handle,
    share: Arc<WifiShare>,
    language: ResolvedLanguage,
    folder: PathBuf,
    announce: impl Fn(usize, &Path) + Send + Sync + 'static,
) -> Result<()> {
    let address = lan_address().context("this PC is not on a network")?;
    start_on(address, runtime, share, language, folder, announce)
}

fn start_on(
    address: Ipv4Addr,
    runtime: &tokio::runtime::Handle,
    share: Arc<WifiShare>,
    language: ResolvedLanguage,
    folder: PathBuf,
    announce: impl Fn(usize, &Path) + Send + Sync + 'static,
) -> Result<()> {
    // Only on this one network, not on a VPN that the PC is in as well.
    let listener =
        TcpListener::bind((address, PORT)).or_else(|_| TcpListener::bind((address, 0)))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let server = Arc::new(Server {
        address,
        word: random_word(),
        language,
        folder,
        announce: Box::new(announce),
        unannounced: AtomicUsize::new(0),
        last_use: Mutex::new(Instant::now()),
        share: Arc::clone(&share),
    });
    let is_open = share.open(format!("http://{address}:{port}/{}", server.word));
    info!("File page open on {address}:{port}");
    runtime.spawn(async move {
        if let Err(e) = server.run(listener, is_open).await {
            warn!("File page failed: {e:#}");
            share.close();
        }
        info!("File page closed");
    });
    Ok(())
}

/// Hard to guess, and made of letters that a Vietnamese keyboard leaves alone.
fn random_word() -> String {
    const LETTERS: &[u8] = b"bcghkmnpqtv23456789";
    uuid::Uuid::new_v4()
        .as_bytes()
        .iter()
        // These two bytes are partly fixed.
        .enumerate()
        .filter(|(i, _)| !matches!(i, 6 | 8))
        .map(|(_, byte)| char::from(LETTERS[usize::from(*byte) % LETTERS.len()]))
        .collect()
}

impl Server {
    async fn run(
        self: Arc<Self>,
        listener: TcpListener,
        open: watch::Receiver<bool>,
    ) -> Result<()> {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let mut open = open;
        // Dropped at the end, which ends what is still going on.
        let mut connections = JoinSet::new();
        let mut check = tokio::time::interval(Duration::from_secs(20));
        loop {
            tokio::select! {
                () = closed(&mut open) => return Ok(()),
                _ = check.tick() => {
                    if self.share.is_transferring() {
                        self.used();
                    }
                    if self.idle_time() > IDLE || self.has_moved() {
                        self.share.close();
                        return Ok(());
                    }
                }
                Some(_) = connections.join_next() => {}
                accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    match accepted {
                        Ok((stream, from)) => {
                            let server = Arc::clone(&self);
                            connections.spawn(async move {
                                if let Err(e) = server.serve(stream, from).await {
                                    debug!("File page: {e:#}");
                                }
                            });
                        }
                        Err(e) => {
                            debug!("File page: no connection: {e}");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                }
            }
        }
    }

    /// The PC is on another network now, where the address leads nowhere.
    fn has_moved(&self) -> bool {
        !self.address.is_loopback() && lan_address().is_some_and(|now| now != self.address)
    }

    fn used(&self) {
        if let Ok(mut last_use) = self.last_use.lock() {
            *last_use = Instant::now();
        }
    }

    fn idle_time(&self) -> Duration {
        self.last_use.lock().map_or(IDLE, |at| at.elapsed())
    }

    async fn serve(self: Arc<Self>, mut stream: TcpStream, from: SocketAddr) -> Result<()> {
        let request = Request::read(&mut stream).await?;
        let mut parts = request.parts.iter().map(String::as_str);
        // Typing on the iPhone can start with a capital letter.
        if !parts
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case(&self.word))
        {
            debug!("File page: wrong address from {}", from.ip());
            return Reply::text("404 Not Found", "").send(&mut stream).await;
        }
        self.used();
        let (what, id) = (parts.next(), parts.next());
        match (request.method.as_str(), what) {
            ("GET", None) => self.page().send(&mut stream).await,
            ("GET", Some("list")) => {
                self.share.page_seen();
                self.list().send(&mut stream).await
            }
            ("GET", Some("file" | "picture")) => {
                let found = id.and_then(|id| id.parse().ok());
                match found.and_then(|id| self.share.offered(id)) {
                    Some(file) => {
                        let is_picture = what == Some("picture");
                        self.hand_out(&mut stream, &file, is_picture).await
                    }
                    None => Reply::text("404 Not Found", "").send(&mut stream).await,
                }
            }
            ("POST", Some("send")) => {
                self.share.page_seen();
                match self.take_in(&mut stream, request).await {
                    Ok(()) => Reply::text("200 OK", "ok").send(&mut stream).await,
                    Err(e) => {
                        warn!("A file from the iPhone was not saved: {e:#}");
                        let reply = Reply::text("500 Internal Server Error", "");
                        reply.send(&mut stream).await
                    }
                }
            }
            _ => Reply::text("404 Not Found", "").send(&mut stream).await,
        }
    }

    fn page(&self) -> Reply {
        let language = self.language.pick("vi", "en");
        Reply::new("200 OK", "text/html; charset=utf-8")
            .with(
                "Content-Security-Policy",
                "default-src 'none'; img-src 'self'; connect-src 'self'; \
                 style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            )
            .body(PAGE.replace("{{language}}", language))
    }

    fn list(&self) -> Reply {
        let files: Vec<_> = self
            .share
            .view()
            .offered
            .iter()
            .map(|file| {
                serde_json::json!({
                    "id": file.id,
                    "name": file.name,
                    "bytes": file.bytes,
                    "picture": picture_type(&file.name).is_some(),
                })
            })
            .collect();
        Reply::new("200 OK", "application/json").body(serde_json::json!(files).to_string())
    }

    async fn hand_out(
        &self,
        stream: &mut TcpStream,
        file: &OfferedFile,
        is_picture: bool,
    ) -> Result<()> {
        let picture = picture_type(&file.name).filter(|_| is_picture);
        let mut source = match File::open(&file.path).await {
            Ok(source) => source,
            Err(e) => {
                warn!("A shared file is gone: {e}");
                return Reply::text("404 Not Found", "").send(stream).await;
            }
        };
        let total = source.metadata().await?.len();
        let reply = match picture {
            Some(kind) => Reply::new("200 OK", kind),
            None => Reply::new("200 OK", "application/octet-stream").with(
                "Content-Disposition",
                &format!("attachment; filename*=UTF-8''{}", http::escape(&file.name)),
            ),
        };
        reply.send_head(stream, total).await?;
        // A picture is only looked at; it is too quick to be worth a progress bar.
        let progress = picture
            .is_none()
            .then(|| self.share.transfer(&file.name, true, total));
        let mut piece = vec![0; PIECE];
        let mut left = total;
        while left > 0 {
            let room = piece.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let read = source.read(&mut piece[..room]).await?;
            ensure!(read > 0, "the file became shorter");
            timeout(PATIENCE, stream.write_all(&piece[..read])).await??;
            left -= read as u64;
            if let Some(progress) = &progress {
                progress.add(read);
            }
        }
        stream.shutdown().await?;
        self.share.fetched(file.id);
        Ok(())
    }

    async fn take_in(self: &Arc<Self>, stream: &mut TcpStream, request: Request) -> Result<()> {
        let total = request.length.context("the size is missing")?;
        let name = request
            .query
            .iter()
            .find(|(key, _)| key == "name")
            .map_or("", |(_, name)| name.as_str());
        let name = file_name(name);
        tokio::fs::create_dir_all(&self.folder)
            .await
            .with_context(|| format!("creating {}", self.folder.display()))?;
        let progress = self.share.transfer(&name, false, total);
        let unfinished = Unfinished::new(&self.folder);
        let mut target = File::create_new(&unfinished.0).await?;
        let mut body = request.rest.as_slice().chain(stream).take(total);
        copy(&mut body, &mut target, |bytes| progress.add(bytes)).await?;
        target.flush().await?;
        let saved = target.metadata().await?.len();
        ensure!(saved == total, "only {saved} of {total} bytes arrived");
        // Windows does not rename a file that is still open.
        drop(target.into_std().await);
        let path = keep(&unfinished.0, &self.folder, &name).await?;
        drop(progress);
        info!("Received a file from the iPhone ({total} bytes)");
        self.share.received(&path, total);
        self.unannounced.fetch_add(1, Ordering::Relaxed);
        let server = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(PAUSE_BETWEEN_FILES).await;
            if !server.share.is_receiving() {
                let count = server.unannounced.swap(0, Ordering::Relaxed);
                if count > 0 {
                    (server.announce)(count, &path);
                }
            }
        });
        Ok(())
    }
}

/// Waits until the page is closed.
async fn closed(open: &mut watch::Receiver<bool>) {
    // It only fails when the sender is gone, which ends the page as well.
    let _ = open.wait_for(|open| !open).await;
}

async fn copy(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut File,
    progress: impl Fn(usize),
) -> Result<()> {
    let mut piece = vec![0; PIECE];
    loop {
        let read = timeout(PATIENCE, from.read(&mut piece)).await??;
        if read == 0 {
            return Ok(());
        }
        to.write_all(&piece[..read]).await?;
        progress(read);
    }
}

/// A file that is not complete yet. Removed unless it was renamed.
struct Unfinished(PathBuf);

impl Unfinished {
    fn new(folder: &Path) -> Self {
        Self(folder.join(format!("mirra-{}.part", uuid::Uuid::new_v4().simple())))
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Gives a finished file its name, or "name (2)" if there is one already.
async fn keep(unfinished: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    for number in 1..10_000 {
        let path = folder.join(match number {
            1 => name.to_owned(),
            _ => format!("{stem} ({number}){extension}"),
        });
        // Takes the name first, so that two files at once cannot end up with the same one.
        match File::create_new(&path).await {
            Ok(_) => {
                tokio::fs::rename(unfinished, &path).await?;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    bail!("too many files with the same name")
}

/// A name Windows accepts, made of what the iPhone sent.
fn file_name(sent: &str) -> String {
    const LONGEST: usize = 120;
    /// Windows takes these for devices, whatever comes after a dot.
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let clean: String = sent.chars().filter(|c| !c.is_control()).collect();
    let Some(clean) = sanitize_remote_name(&clean) else {
        return "iPhone".into();
    };
    let (stem, extension) = match clean.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 10 => (stem, format!(".{extension}")),
        _ => (clean.as_str(), String::new()),
    };
    let short: String = stem.chars().take(LONGEST).collect();
    let device = short
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let is_port = device.len() == 4 && (device.starts_with("com") || device.starts_with("lpt"));
    let mark = if is_port || DEVICES.contains(&device.as_str()) {
        "_"
    } else {
        ""
    };
    format!("{mark}{}{extension}", short.trim_end())
}

/// Pictures that Safari shows, so that they can be saved to Photos.
fn picture_type(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
