//! Names and icons of the iPhone's apps, for the notifications.
//!
//! The iPhone sends no icons over Bluetooth, and some apps give it a name that nobody knows. The
//! App Store tells both for an app identifier. It is asked once for each app; the answer stays in
//! Mirra's folder. Nothing else about a notification leaves the PC.

use anyhow::{bail, ensure, Context, Result};
use mirra_window::icon;
use reqwest::{redirect::Policy, Client, Url};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tracing::debug;
use windows::Win32::Globalization::GetUserDefaultGeoName;

/// A notification waits this long for the App Store at most.
const PATIENCE: Duration = Duration::from_secs(3);
/// When to ask again about an app that was not found, or while the PC was offline.
const RETRY: Duration = Duration::from_secs(60 * 60);
const ICON_SIZE: u32 = 192;
const MAX_ANSWER: usize = 2 * 1024 * 1024;

pub struct AppLook {
    pub name: String,
    pub icon: Option<PathBuf>,
}

pub struct AppLooks {
    folder: PathBuf,
    not_found: Mutex<HashMap<String, Instant>>,
}

impl AppLooks {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            not_found: Mutex::default(),
        }
    }

    /// Can take up to `PATIENCE` the first time an app is seen.
    pub fn of(&self, app_id: &str, name_on_phone: &str) -> AppLook {
        if is_app_id(app_id) {
            let icon = self.folder.join(format!("{app_id}.png"));
            let name = self.folder.join(format!("{app_id}.txt"));
            if !icon.exists() && self.may_ask(app_id) {
                debug!("iPhone app {app_id} calls itself {name_on_phone:?}");
                if let Err(e) = self.fetch(app_id, &icon, &name) {
                    debug!("no icon for {app_id}: {e:#}");
                    if let Ok(mut not_found) = self.not_found.lock() {
                        not_found.insert(app_id.to_owned(), Instant::now());
                    }
                }
            }
            if icon.exists() {
                let in_store = std::fs::read_to_string(name).unwrap_or_default();
                return AppLook {
                    name: best_name(name_on_phone, &in_store),
                    icon: Some(icon),
                };
            }
        }
        let name = best_name(name_on_phone, "");
        let icon = self
            .letter_icon(&name)
            .inspect_err(|e| debug!("no letter icon: {e:#}"))
            .ok();
        AppLook { name, icon }
    }

    /// Identifier, name and icon of each app that the App Store has told about.
    pub fn fetched(&self) -> Vec<(String, String, PathBuf)> {
        let files = std::fs::read_dir(&self.folder).into_iter().flatten();
        files
            .flatten()
            .filter_map(|file| {
                let name = file.path();
                let app_id = name.file_name()?.to_str()?.strip_suffix(".txt")?.to_owned();
                let icon = self.folder.join(format!("{app_id}.png"));
                if !is_app_id(&app_id) || !icon.exists() {
                    return None;
                }
                let in_store = std::fs::read_to_string(name).ok()?;
                Some((app_id, best_name("", &in_store), icon))
            })
            .collect()
    }

    fn may_ask(&self, app_id: &str) -> bool {
        self.not_found.lock().is_ok_and(|not_found| {
            not_found
                .get(app_id)
                .is_none_or(|asked| asked.elapsed() >= RETRY)
        })
    }

    fn fetch(&self, app_id: &str, icon: &Path, name: &Path) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (in_store, picture) = runtime
            .block_on(async { tokio::time::timeout(PATIENCE, ask_store(app_id)).await })
            .context("the App Store took too long")??;
        let picture = icon::rounded(&picture)?;
        std::fs::create_dir_all(&self.folder)?;
        mirra_core::platform_paths::atomic_write_file(name, in_store.as_bytes())?;
        // Last, because it marks the app as known.
        mirra_core::platform_paths::atomic_write_file(icon, &picture)?;
        Ok(())
    }

    /// A tile with the first letter of the name, for apps that are not in the store.
    fn letter_icon(&self, name: &str) -> Result<PathBuf> {
        let letter = name
            .chars()
            .find(|c| c.is_alphanumeric())
            .and_then(|c| c.to_uppercase().next())
            .unwrap_or('•');
        let color = name.bytes().fold(0u32, |sum, b| {
            sum.wrapping_mul(31).wrapping_add(u32::from(b))
        }) as usize
            % icon::TILE_COLORS.len();
        let path = self
            .folder
            .join(format!("letter-{:x}-{color}.png", u32::from(letter)));
        if !path.exists() {
            std::fs::create_dir_all(&self.folder)?;
            let picture = icon::letter_tile(letter, icon::TILE_COLORS[color], ICON_SIZE)?;
            mirra_core::platform_paths::atomic_write_file(&path, &picture)?;
        }
        Ok(path)
    }
}

/// The identifier becomes a file name and part of a web address.
fn is_app_id(id: &str) -> bool {
    id.contains('.')
        && !id.starts_with('.')
        && !id.contains("..")
        && id.len() <= 155
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// The name under the icon on the iPhone is short and in the user's language, so it wins, unless
/// the store calls the app something else entirely.
fn best_name(on_phone: &str, in_store: &str) -> String {
    let on_phone = on_phone.trim();
    let is_known = in_store.to_lowercase().contains(&on_phone.to_lowercase());
    let short = short_store_name(in_store);
    match (on_phone.is_empty(), short.is_empty()) {
        (true, true) => "iPhone".into(),
        (true, false) => short.into(),
        (false, true) => on_phone.into(),
        (false, false) if is_known => on_phone.into(),
        (false, false) => short.into(),
    }
}

/// "Shopee: Mua Sắm Online" is known as "Shopee".
fn short_store_name(name: &str) -> &str {
    [": ", " - ", " – ", " — ", " | "]
        .iter()
        .filter_map(|mark| name.find(mark))
        .min()
        .map_or(name, |end| &name[..end])
        .trim()
}

/// Stores to look in: the one of the PC's region first.
fn stores() -> Vec<String> {
    let mut region = [0u16; 8];
    // SAFETY: the call writes at most the length of the slice.
    let length = unsafe { GetUserDefaultGeoName(&mut region) };
    let region = String::from_utf16_lossy(&region[..(length.max(1) - 1) as usize]).to_lowercase();
    let mut stores = Vec::new();
    for store in [region.as_str(), "vn", "us"] {
        let is_country = store.len() == 2 && store.bytes().all(|b| b.is_ascii_lowercase());
        if is_country && !stores.iter().any(|s| s == store) {
            stores.push(store.to_owned());
        }
    }
    stores
}

/// Name and icon of an app.
async fn ask_store(app_id: &str) -> Result<(String, Vec<u8>)> {
    let client = Client::builder().redirect(Policy::none()).build()?;
    for store in stores() {
        let question = Url::parse_with_params(
            "https://itunes.apple.com/lookup",
            [("bundleId", app_id), ("country", &store)],
        )?;
        let answer = get(&client, question).await?;
        if let Some((name, picture)) = parse_answer(&answer, app_id)? {
            return Ok((name, get(&client, picture).await?));
        }
    }
    bail!("not in the App Store")
}

async fn get(client: &Client, address: Url) -> Result<Vec<u8>> {
    let mut response = client.get(address).send().await?.error_for_status()?;
    ensure!(response.status().is_success(), "unexpected redirect");
    let mut answer = Vec::new();
    while let Some(piece) = response.chunk().await? {
        answer.extend_from_slice(&piece);
        ensure!(answer.len() <= MAX_ANSWER, "the answer is too long");
    }
    Ok(answer)
}

/// Name and icon address. `None` when this store does not have the app.
fn parse_answer(answer: &[u8], app_id: &str) -> Result<Option<(String, Url)>> {
    let answer: serde_json::Value = serde_json::from_slice(answer)?;
    let apps = answer["results"].as_array().context("no results")?;
    let Some(app) = apps.iter().find(|app| app["bundleId"] == app_id) else {
        return Ok(None);
    };
    let name = app["trackName"].as_str().context("no name")?;
    let small = app["artworkUrl100"].as_str().context("no icon")?;
    // The last part of the address says size and format.
    let (picture, _) = small.rsplit_once('/').context("no icon size")?;
    let address = Url::parse(&format!("{picture}/{ICON_SIZE}x{ICON_SIZE}bb.png"))?;
    let is_apple = address.scheme() == "https"
        && address
            .host_str()
            .is_some_and(|host| host.ends_with(".mzstatic.com"));
    ensure!(is_apple, "the icon is not on Apple's servers");
    Ok(Some((name.to_owned(), address)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_people_know_wins() {
        for (on_phone, in_store, expected) in [
            ("Noti", "Shopee: Mua Sắm Online", "Shopee"),
            ("Zalo", "Zalo - Nhắn Gửi Yêu Thương", "Zalo"),
            ("", "Zalo - Nhắn Gửi Yêu Thương", "Zalo"),
            ("Nhà", "", "Nhà"),
            ("", "", "iPhone"),
        ] {
            assert_eq!(best_name(on_phone, in_store), expected);
        }
    }

    #[test]
    fn only_real_app_ids_reach_files_and_the_web() {
        assert!(is_app_id("com.beeasy.shopee-2.vn"));
        for bad in ["", "zalo", "../x.y", "a..b", "a/b.c", "a.b&c=d", "a.b:c"] {
            assert!(!is_app_id(bad), "{bad}");
        }
    }

    #[test]
    fn reads_an_answer_and_only_trusts_apples_servers() {
        let answer = |host: &str| {
            format!(
                r#"{{"results":[{{"bundleId":"a.b","trackName":"B",
                "artworkUrl100":"https://{host}/x.png/100x100bb.jpg"}}]}}"#
            )
        };
        let apple = answer("is1-ssl.mzstatic.com");
        let (name, address) = parse_answer(apple.as_bytes(), "a.b").unwrap().unwrap();
        assert_eq!(name, "B");
        assert!(address.as_str().ends_with("/x.png/192x192bb.png"));
        assert!(parse_answer(apple.as_bytes(), "a.c").unwrap().is_none());
        assert!(parse_answer(answer("example.com").as_bytes(), "a.b").is_err());
    }

    #[test]
    fn lists_the_apps_it_knows() {
        let folder = std::env::temp_dir().join(format!("mirra-fetched-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (file, text) in [
            ("a.zalo.txt", "Zalo - Nhắn Gửi Yêu Thương"),
            ("a.zalo.png", ""),
            ("a.half.txt", "Không có hình"),
            ("letter-4e-4.png", ""),
        ] {
            std::fs::write(folder.join(file), text).unwrap();
        }
        let known = AppLooks::new(folder.clone()).fetched();
        let zalo = ("a.zalo".into(), "Zalo".into(), folder.join("a.zalo.png"));
        assert_eq!(known, [zalo]);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn an_unknown_app_gets_a_letter() {
        let folder = std::env::temp_dir().join(format!("mirra-looks-{}", std::process::id()));
        let look = AppLooks::new(folder.clone()).of("", "đồ ăn");
        assert_eq!(look.name, "đồ ăn");
        let icon = std::fs::read(look.icon.unwrap()).unwrap();
        assert!(icon.starts_with(b"\x89PNG"));
        let _ = std::fs::remove_dir_all(folder);
    }
}
