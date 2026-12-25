//! Remembers which iPhone belongs to this PC.
//!
//! The picture comes over Wi-Fi and the touches go over Bluetooth, so nothing else tells whether
//! both ends are the same iPhone. The first connection, which the user makes by hand, ties them.

use crate::platform_paths::{app_data_dir, atomic_write_file};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tracing::warn;

/// What Mirra may do with the iPhone that is there now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhoneTrust {
    /// Never connected before: the user has to choose this PC on the iPhone.
    #[default]
    New,
    /// Mirra may start the mirroring and control it.
    Known,
    /// Mirra's last choice on the iPhone brought no picture, so it may have hit another device.
    /// The user has to choose once more.
    Missed,
    /// The picture comes from another iPhone than the one that takes the touches.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KnownPhone {
    /// Public key that the phone proves to own each time it mirrors.
    airplay: String,
    /// Its Bluetooth address.
    bluetooth: String,
    may_start: bool,
}

#[derive(Debug)]
pub struct KnownPhones {
    path: PathBuf,
    phones: Mutex<Vec<KnownPhone>>,
}

impl KnownPhones {
    /// The list of this user, read once.
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<KnownPhones>> = OnceLock::new();
        SHARED
            .get_or_init(|| Arc::new(Self::at(app_data_dir().join("known_phones.json"))))
            .clone()
    }

    pub fn at(path: PathBuf) -> Self {
        let phones = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                warn!("The list of known iPhones is damaged and starts anew: {e}");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self {
            path,
            phones: Mutex::new(phones),
        }
    }

    fn phones(&self) -> MutexGuard<'_, Vec<KnownPhone>> {
        self.phones.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, phones: &[KnownPhone]) {
        let saved = serde_json::to_vec(phones)
            .map_err(std::io::Error::from)
            .and_then(|data| atomic_write_file(&self.path, &data));
        if let Err(e) = saved {
            warn!("Could not save the list of known iPhones: {e}");
        }
    }

    /// Judges a phone that mirrors while one is connected over Bluetooth, and remembers the two as
    /// one iPhone if neither was seen before.
    pub fn meet(&self, airplay: &str, bluetooth: &str) -> PhoneTrust {
        let mut phones = self.phones();
        if let Some(phone) = phones
            .iter_mut()
            .find(|p| p.airplay == airplay && p.bluetooth == bluetooth)
        {
            if !phone.may_start {
                phone.may_start = true;
                self.save(&phones);
            }
            return PhoneTrust::Known;
        }
        if phones
            .iter()
            .any(|p| p.airplay == airplay || p.bluetooth == bluetooth)
        {
            return PhoneTrust::Other;
        }
        phones.push(KnownPhone {
            airplay: airplay.into(),
            bluetooth: bluetooth.into(),
            may_start: true,
        });
        self.save(&phones);
        PhoneTrust::Known
    }

    /// Judges a phone that is connected over Bluetooth, but does not mirror.
    pub fn expect(&self, bluetooth: &str) -> PhoneTrust {
        match self.phones().iter().find(|p| p.bluetooth == bluetooth) {
            Some(phone) if phone.may_start => PhoneTrust::Known,
            Some(_) => PhoneTrust::Missed,
            None => PhoneTrust::New,
        }
    }

    pub fn is_pair(&self, airplay: &str, bluetooth: &str) -> bool {
        self.phones()
            .iter()
            .any(|p| p.airplay == airplay && p.bluetooth == bluetooth)
    }

    /// Mirra may not choose on this phone again until the user did.
    pub fn missed(&self, bluetooth: &str) {
        let mut phones = self.phones();
        for phone in phones.iter_mut().filter(|p| p.bluetooth == bluetooth) {
            phone.may_start = false;
        }
        self.save(&phones);
    }

    pub fn forget_all(&self) {
        let mut phones = self.phones();
        phones.clear();
        self.save(&phones);
    }

    pub fn is_empty(&self) -> bool {
        self.phones().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_iphone_of_the_first_connection_is_trusted() {
        let path = std::env::temp_dir().join(format!("mirra-known-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let known = KnownPhones::at(path.clone());
        assert_eq!(known.expect("mine"), PhoneTrust::New);
        assert_eq!(known.meet("key", "mine"), PhoneTrust::Known);
        assert_eq!(known.meet("stranger", "mine"), PhoneTrust::Other);
        assert_eq!(known.meet("key", "stranger"), PhoneTrust::Other);
        // Being refused does not make the stranger known.
        assert_eq!(known.meet("stranger", "mine"), PhoneTrust::Other);
        assert_eq!(known.expect("stranger"), PhoneTrust::New);

        known.missed("mine");
        let known = KnownPhones::at(path.clone());
        assert_eq!(known.expect("mine"), PhoneTrust::Missed);
        assert_eq!(known.meet("key", "mine"), PhoneTrust::Known);
        assert_eq!(known.expect("mine"), PhoneTrust::Known);

        known.forget_all();
        let known = KnownPhones::at(path.clone());
        assert!(known.is_empty());
        assert_eq!(known.meet("stranger", "mine"), PhoneTrust::Known);
        let _ = std::fs::remove_file(path);
    }
}
