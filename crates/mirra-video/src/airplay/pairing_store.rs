use mirra_core::platform_paths::{app_data_dir, atomic_write_file};
use serde::{Deserialize, Serialize};
use shairplay::PairingStore;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tracing::warn;

#[derive(Default, Serialize, Deserialize)]
struct Contents {
    /// This PC's own secret key. Phones know its public half, so losing it only means that they
    /// ask for the PIN again.
    identity: Option<[u8; 32]>,
    /// Public keys of the phones that entered the PIN.
    phones: BTreeSet<[u8; 32]>,
}

/// Remembers paired phones in the user's own application data folder.
pub(super) struct FilePairingStore {
    path: PathBuf,
    contents: Mutex<Contents>,
}

impl FilePairingStore {
    pub(super) fn open() -> Self {
        Self::at(app_data_dir().join("airplay_pairing.json"))
    }

    fn at(path: PathBuf) -> Self {
        let contents = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                warn!("AirPlay pairing file is damaged, phones must enter the PIN again: {e}");
                Contents::default()
            }),
            Err(_) => Contents::default(),
        };
        Self {
            path,
            contents: Mutex::new(contents),
        }
    }

    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Contents)) {
        let mut contents = self.contents();
        change(&mut contents);
        let saved = serde_json::to_vec(&*contents)
            .map_err(std::io::Error::from)
            .and_then(|data| atomic_write_file(&self.path, &data));
        if let Err(e) = saved {
            warn!("Could not save the AirPlay pairing: {e}");
        }
    }
}

/// Keys are stored by value; the device id only repeats the key.
impl PairingStore for FilePairingStore {
    fn get(&self, device_id: &str) -> Option<[u8; 32]> {
        let contents = self.contents();
        let mut phones = contents.phones.iter();
        phones.find(|key| name(key) == device_id).copied()
    }

    fn put(&self, _device_id: &str, public_key: [u8; 32]) {
        self.change(|c| {
            c.phones.insert(public_key);
        });
    }

    fn remove(&self, device_id: &str) {
        self.change(|c| c.phones.retain(|key| name(key) != device_id));
    }

    fn has_any_pairing(&self) -> bool {
        !self.contents().phones.is_empty()
    }

    fn load_identity(&self) -> Option<[u8; 32]> {
        self.contents().identity
    }

    fn save_identity(&self, seed: [u8; 32]) {
        self.change(|c| c.identity = Some(seed));
    }
}

fn name(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_phones_and_survives_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("mirra-pairing-test-{}", std::process::id()));
        let path = dir.join("airplay_pairing.json");
        let store = FilePairingStore::at(path.clone());
        assert_eq!(store.load_identity(), None);
        store.save_identity([3; 32]);
        store.put(&name(&[7; 32]), [7; 32]);

        let store = FilePairingStore::at(path.clone());
        assert_eq!(store.load_identity(), Some([3; 32]));
        assert_eq!(store.get(&name(&[7; 32])), Some([7; 32]));
        assert_eq!(store.get(&name(&[8; 32])), None);
        store.remove(&name(&[7; 32]));
        assert!(!FilePairingStore::at(path.clone()).has_any_pairing());

        std::fs::write(&path, b"{oops").unwrap();
        assert_eq!(FilePairingStore::at(path).load_identity(), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
