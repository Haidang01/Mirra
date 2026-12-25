//! Files that go between this PC and an iPhone through a web page on the PC.
//!
//! This is what the main window and the web server both know. The server is in `mirra-cli`.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The page asks for news about every two seconds while it is on the iPhone's screen.
const PAGE_IS_GONE: Duration = Duration::from_secs(6);
/// Received files to keep in the list.
const MAX_RECEIVED: usize = 50;

/// A file the iPhone may fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedFile {
    pub id: u64,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// The iPhone has fetched all of it at least once.
    pub is_fetched: bool,
}

/// A file that came from the iPhone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFile {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// A file on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareTransfer {
    pub id: u64,
    pub name: String,
    pub to_phone: bool,
    pub done: u64,
    pub total: u64,
}

/// What the main window shows.
#[derive(Debug, Clone, Default)]
pub struct ShareView {
    /// Web address of the page. `None` while nothing is shared.
    pub address: Option<String>,
    /// The page is on the iPhone's screen now.
    pub is_page_open: bool,
    pub offered: Vec<OfferedFile>,
    /// The latest first.
    pub received: Vec<ReceivedFile>,
    pub transfers: Vec<ShareTransfer>,
}

#[derive(Default)]
struct State {
    address: Option<String>,
    page_seen: Option<Instant>,
    offered: Vec<OfferedFile>,
    received: Vec<ReceivedFile>,
    transfers: Vec<ShareTransfer>,
    last_id: u64,
}

pub struct WifiShare {
    state: Mutex<State>,
    is_open: watch::Sender<bool>,
}

impl Default for WifiShare {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            is_open: watch::Sender::new(false),
        }
    }
}

impl WifiShare {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> ShareView {
        let state = self.state();
        ShareView {
            address: state.address.clone(),
            is_page_open: is_recent(state.page_seen),
            offered: state.offered.clone(),
            received: state.received.clone(),
            transfers: state.transfers.clone(),
        }
    }

    pub fn is_open(&self) -> bool {
        *self.is_open.borrow()
    }

    /// The server runs until this changes to `false`.
    pub fn open(&self, address: String) -> watch::Receiver<bool> {
        self.state().address = Some(address);
        self.is_open.send_replace(true);
        self.is_open.subscribe()
    }

    /// The offered files stay in the list for the next time.
    pub fn close(&self) {
        let mut state = self.state();
        state.address = None;
        state.page_seen = None;
        drop(state);
        self.is_open.send_replace(false);
    }

    /// Adds files the iPhone may fetch and returns how many. Folders are left out.
    pub fn offer(&self, paths: &[PathBuf]) -> usize {
        // Asked before the lock is taken, because a network drive can be slow.
        let files: Vec<_> = paths
            .iter()
            .filter_map(|path| {
                let about = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
                let name = path.file_name()?.to_string_lossy().into_owned();
                Some((name, path.clone(), about.len()))
            })
            .collect();
        let mut state = self.state();
        for (name, path, bytes) in &files {
            state.offered.retain(|file| file.path != *path);
            state.last_id += 1;
            let id = state.last_id;
            state.offered.push(OfferedFile {
                id,
                name: name.clone(),
                path: path.clone(),
                bytes: *bytes,
                is_fetched: false,
            });
        }
        files.len()
    }

    pub fn withdraw(&self, id: u64) {
        self.state().offered.retain(|file| file.id != id);
    }

    pub fn offered(&self, id: u64) -> Option<OfferedFile> {
        let state = self.state();
        state.offered.iter().find(|file| file.id == id).cloned()
    }

    pub fn page_seen(&self) {
        self.state().page_seen = Some(Instant::now());
    }

    pub fn fetched(&self, id: u64) {
        for file in &mut self.state().offered {
            file.is_fetched |= file.id == id;
        }
    }

    pub fn received(&self, path: &Path, bytes: u64) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let file = ReceivedFile {
            name: name.into_owned(),
            path: path.to_owned(),
            bytes,
        };
        let mut state = self.state();
        state.received.insert(0, file);
        state.received.truncate(MAX_RECEIVED);
    }

    /// Shows a file as on its way until the result is dropped.
    pub fn transfer(&self, name: &str, to_phone: bool, total: u64) -> TransferInProgress<'_> {
        let mut state = self.state();
        state.last_id += 1;
        let id = state.last_id;
        state.transfers.push(ShareTransfer {
            id,
            name: name.to_owned(),
            to_phone,
            done: 0,
            total,
        });
        TransferInProgress { share: self, id }
    }

    pub fn is_transferring(&self) -> bool {
        !self.state().transfers.is_empty()
    }

    pub fn is_receiving(&self) -> bool {
        self.state().transfers.iter().any(|t| !t.to_phone)
    }
}

fn is_recent(seen: Option<Instant>) -> bool {
    seen.is_some_and(|at| at.elapsed() < PAGE_IS_GONE)
}

pub struct TransferInProgress<'a> {
    share: &'a WifiShare,
    id: u64,
}

impl TransferInProgress<'_> {
    pub fn add(&self, bytes: usize) {
        let mut state = self.share.state();
        if let Some(transfer) = state.transfers.iter_mut().find(|t| t.id == self.id) {
            transfer.done += bytes as u64;
        }
    }
}

impl Drop for TransferInProgress<'_> {
    fn drop(&mut self) {
        self.share.state().transfers.retain(|t| t.id != self.id);
    }
}

/// The PC's address on the network that carries its internet traffic.
pub fn lan_address() -> Option<Ipv4Addr> {
    // Connecting a UDP socket only picks the route, it sends nothing.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_files_once_and_leaves_folders_out() {
        let folder = std::env::temp_dir().join(format!("mirra-offer-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let photo = folder.join("ảnh.jpg");
        std::fs::write(&photo, b"12345").unwrap();
        let share = WifiShare::default();
        let missing = folder.join("missing.txt");
        assert_eq!(share.offer(&[photo.clone(), folder.clone(), missing]), 1);
        share.fetched(share.view().offered[0].id);
        assert!(share.view().offered[0].is_fetched);

        // The same file again is new to the iPhone.
        assert_eq!(share.offer(&[photo]), 1);
        let offered = share.view().offered;
        assert_eq!(offered.len(), 1);
        assert_eq!((offered[0].name.as_str(), offered[0].bytes), ("ảnh.jpg", 5));
        assert!(!offered[0].is_fetched);
        share.withdraw(offered[0].id);
        assert!(share.view().offered.is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_transfer_disappears_when_it_ends_or_fails() {
        let share = WifiShare::default();
        let transfer = share.transfer("a.mov", false, 10);
        transfer.add(4);
        assert_eq!(share.view().transfers[0].done, 4);
        assert!(share.is_receiving());
        drop(transfer);
        assert!(!share.is_transferring());
    }

    #[test]
    fn closing_tells_the_server() {
        let share = WifiShare::default();
        let open = share.open("http://192.168.1.5:1/x".into());
        share.page_seen();
        assert!(*open.borrow() && share.view().is_page_open);
        share.close();
        assert!(!*open.borrow() && !share.is_open());
        let view = share.view();
        assert!(view.address.is_none() && !view.is_page_open);
    }
}
