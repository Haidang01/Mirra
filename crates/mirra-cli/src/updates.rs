//! Fetches a newer version of Mirra from GitHub and starts its installer.
//!
//! The installer replaces the program in place and opens it again. Settings and paired phones are
//! in another folder and stay.

use anyhow::{ensure, Context, Result};
use mirra_core::update::{Release, Version, NEWEST_RELEASE};
use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::info;

const CONNECT: Duration = Duration::from_secs(10);
/// For the answer about the newest version, or between two parts of the installer.
const PATIENCE: Duration = Duration::from_secs(20);
const MAX_ANSWER: usize = 2 * 1024 * 1024;

/// A version newer than this one.
pub async fn find() -> Result<Option<Release>> {
    let current = Version::parse(env!("CARGO_PKG_VERSION")).context("version of this program")?;
    let newest = newest_at(&client(true)?, NEWEST_RELEASE).await?;
    Ok(newest.filter(|release| release.version > current))
}

/// Path of the installer, which is certain to be the published one.
pub async fn load(release: &Release, on_progress: &(dyn Fn(u8) + Sync)) -> Result<PathBuf> {
    let setup = load_into(&client(true)?, release, &folder(), on_progress).await?;
    info!("Mirra {} is downloaded", release.version);
    Ok(setup)
}

/// Whether this copy was put here by the installer. A portable one stays as the user made it.
pub fn is_installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("unins000.exe").exists())
}

/// The installer waits until Mirra has ended, shows only its progress, and opens Mirra again.
pub fn install(setup: &Path) -> Result<()> {
    std::process::Command::new(setup)
        .args(["/SILENT", "/SP-", "/NORESTART", "/UPDATE=1"])
        .spawn()
        .with_context(|| format!("start {}", setup.display()))?;
    Ok(())
}

/// Removes the installer of the last update.
pub fn tidy_up() {
    let _ = std::fs::remove_dir_all(folder());
}

fn folder() -> PathBuf {
    std::env::temp_dir().join("Mirra-update")
}

fn client(only_encrypted: bool) -> Result<Client> {
    // GitHub refuses questions without a name.
    Ok(Client::builder()
        .user_agent("Mirra")
        .https_only(only_encrypted)
        .connect_timeout(CONNECT)
        .read_timeout(PATIENCE)
        .build()?)
}

async fn newest_at(client: &Client, address: &str) -> Result<Option<Release>> {
    let mut answer = client.get(address).timeout(PATIENCE).send().await?;
    if answer.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    answer = answer.error_for_status()?;
    let mut json = Vec::new();
    while let Some(part) = answer.chunk().await? {
        ensure!(json.len() + part.len() <= MAX_ANSWER, "answer too long");
        json.extend_from_slice(&part);
    }
    Ok(Some(Release::from_json(&json)?))
}

async fn load_into(
    client: &Client,
    release: &Release,
    folder: &Path,
    on_progress: &(dyn Fn(u8) + Sync),
) -> Result<PathBuf> {
    let request = client.get(&release.setup_url).send();
    let mut answer = request.await?.error_for_status()?;
    std::fs::create_dir_all(folder)?;
    let unfinished = folder.join("setup.part");
    let mut file = File::create(&unfinished)?;
    let mut hash = Sha256::new();
    let (mut size, mut percent) = (0, 0);
    while let Some(part) = answer.chunk().await? {
        size += part.len() as u64;
        ensure!(size <= release.setup_size, "the installer is too long");
        hash.update(&part);
        file.write_all(&part)?;
        let now = (size * 100 / release.setup_size) as u8;
        if now != percent {
            percent = now;
            on_progress(percent);
        }
    }
    file.sync_all()?;
    drop(file);
    ensure!(size == release.setup_size, "the installer is incomplete");
    ensure!(
        format!("{:x}", hash.finalize()) == release.setup_sha256,
        "the installer is not the published one"
    );
    let setup = folder.join(format!("Mirra-v{}-setup.exe", release.version));
    std::fs::rename(unfinished, &setup)?;
    Ok(setup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Answers one request, and tells its address.
    async fn serve(status: &str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 4096]).await;
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        });
        address
    }

    fn release(setup_url: String, content: &[u8]) -> Release {
        Release {
            version: Version::parse("9.0.0").unwrap(),
            page: String::new(),
            setup_url,
            setup_size: content.len() as u64,
            setup_sha256: format!("{:x}", Sha256::digest(content)),
        }
    }

    #[tokio::test]
    async fn keeps_only_the_published_installer() {
        let client = client(false).unwrap();
        let content = vec![7; 300_000];
        let folder = std::env::temp_dir().join(format!("mirra-{}", uuid::Uuid::new_v4()));

        let good = release(serve("200 OK", content.clone()).await, &content);
        let seen = Mutex::new(Vec::new());
        let on_progress = |percent| seen.lock().unwrap().push(percent);
        let setup = load_into(&client, &good, &folder, &on_progress)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&setup).unwrap(), content);
        assert_eq!(seen.lock().unwrap().last(), Some(&100));
        std::fs::remove_file(setup).unwrap();

        let mut changed = content.clone();
        changed[1000] = 8;
        for other in [changed, content[1..].to_vec(), vec![7; 300_001]] {
            let bad = release(serve("200 OK", other).await, &content);
            assert!(load_into(&client, &bad, &folder, &|_| {}).await.is_err());
        }
        let missing = release(serve("404 Not Found", content.clone()).await, &content);
        assert!(load_into(&client, &missing, &folder, &|_| {})
            .await
            .is_err());
        let left = std::fs::read_dir(&folder).unwrap().flatten();
        let left: Vec<_> = left.map(|file| file.file_name()).collect();
        assert_eq!(left, ["setup.part"]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn no_published_version_is_not_an_error() {
        let client = client(false).unwrap();
        let address = serve("404 Not Found", b"{}".to_vec()).await;
        assert_eq!(newest_at(&client, &address).await.unwrap(), None);
        let address = serve("403 Forbidden", b"{}".to_vec()).await;
        assert!(newest_at(&client, &address).await.is_err());
        let address = serve("200 OK", b"{}".to_vec()).await;
        assert!(newest_at(&client, &address).await.is_err());
    }

    #[tokio::test]
    #[ignore = "asks GitHub"]
    async fn github_tells_the_newest_version() {
        let newest = newest_at(&client(true).unwrap(), NEWEST_RELEASE).await;
        println!("{newest:#?}");
        assert!(newest.unwrap().is_some());
    }
}
