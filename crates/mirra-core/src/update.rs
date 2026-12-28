//! A newer version of Mirra, as GitHub tells about it.

use crate::{MirraError, Result};
use serde_json::Value;
use std::fmt;

/// Only published releases, without drafts and previews.
pub const NEWEST_RELEASE: &str = "https://api.github.com/repos/Haidang01/Mirra/releases/latest";
const WEBSITE: &str = "https://github.com/";
/// Several times the size of today's installer.
const MAX_SETUP_SIZE: u64 = 300 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Reads `0.1.2` or `v0.1.2`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut next = || parts.next()?.parse().ok();
        let version = Self(next()?, next()?, next()?);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Page that tells what is new.
    pub page: String,
    pub setup_url: String,
    pub setup_size: u64,
    /// SHA-256 of the installer in lowercase hex.
    pub setup_sha256: String,
}

impl Release {
    /// Reads GitHub's answer to `NEWEST_RELEASE`.
    pub fn from_json(json: &[u8]) -> Result<Self> {
        let unusable = |what: &str| MirraError::Other(format!("release on GitHub: {what}"));
        let release: Value =
            serde_json::from_slice(json).map_err(|e| unusable(&format!("not readable: {e}")))?;
        let text = |value: &Value, key: &str| value[key].as_str().map(str::to_owned);
        let on_website = |address: &String| address.starts_with(WEBSITE);

        let version = text(&release, "tag_name")
            .and_then(|tag| Version::parse(&tag))
            .ok_or_else(|| unusable("no version"))?;
        let page = text(&release, "html_url")
            .filter(on_website)
            .ok_or_else(|| unusable("no page"))?;
        let name = format!("Mirra-v{version}-windows-x64-setup.exe");
        let setup = release["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|asset| asset["name"] == name.as_str())
            .ok_or_else(|| unusable("no installer"))?;
        let setup_url = text(setup, "browser_download_url")
            .filter(on_website)
            .ok_or_else(|| unusable("no address for the installer"))?;
        let setup_size = setup["size"]
            .as_u64()
            .filter(|size| (1..=MAX_SETUP_SIZE).contains(size))
            .ok_or_else(|| unusable("no sensible size for the installer"))?;
        let setup_sha256 = text(setup, "digest")
            .and_then(|digest| Some(digest.strip_prefix("sha256:")?.to_ascii_lowercase()))
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| unusable("no checksum for the installer"))?;
        Ok(Self {
            version,
            page,
            setup_url,
            setup_size,
            setup_sha256,
        })
    }
}

/// How far Mirra is with a newer version.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Update {
    #[default]
    Unknown,
    Checking,
    /// There is nothing newer.
    Latest,
    /// GitHub did not answer the user's question.
    Unreachable,
    Available(Release),
    /// Percent of the installer that is here.
    Loading(Release, u8),
    Failed(Release),
}

impl Update {
    /// The newer version, if there is one.
    pub fn release(&self) -> Option<&Release> {
        match self {
            Self::Available(release) | Self::Loading(release, _) | Self::Failed(release) => {
                Some(release)
            }
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Loading(..))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(change: impl Fn(&mut Value)) -> Result<Release> {
        let mut json = serde_json::json!({
            "tag_name": "v0.1.0",
            "html_url": "https://github.com/Haidang01/Mirra/releases/tag/v0.1.0",
            "assets": [
                { "name": "SHA256SUMS.txt", "size": 205 },
                {
                    "name": "Mirra-v0.1.0-windows-x64-setup.exe",
                    "size": 11_001_835,
                    "digest": format!("sha256:{}", "Ab".repeat(32)),
                    "browser_download_url": "https://github.com/Haidang01/Mirra/releases/download/v0.1.0/Mirra-v0.1.0-windows-x64-setup.exe"
                }
            ]
        });
        change(&mut json);
        Release::from_json(json.to_string().as_bytes())
    }

    #[test]
    fn versions_are_compared_as_numbers() {
        let version = |text| Version::parse(text).unwrap();
        assert!(version("v0.0.10") > version("0.0.9"));
        assert!(version("0.1.0") > version("0.0.99"));
        assert_eq!(version("v1.2.3").to_string(), "1.2.3");
        for wrong in ["", "1.2", "1.2.3.4", "1.2.3-beta", "vv1.2.3"] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn finds_the_installer_in_the_answer() {
        let release = answer(|_| {}).unwrap();
        assert_eq!(release.version, Version(0, 1, 0));
        assert_eq!(release.setup_size, 11_001_835);
        assert_eq!(release.setup_sha256, "ab".repeat(32));
        assert!(release.setup_url.ends_with("-setup.exe"));
    }

    #[test]
    fn refuses_an_installer_that_cannot_be_checked() {
        assert!(answer(|json| json["assets"][1]["digest"] = Value::Null).is_err());
        assert!(answer(|json| json["assets"][1]["digest"] = "sha256:12".into()).is_err());
        assert!(answer(|json| json["assets"][1]["size"] = u64::MAX.into()).is_err());
        assert!(answer(|json| json["assets"][1]["name"] = "other.exe".into()).is_err());
        let elsewhere = "https://github.com.example.org/setup.exe";
        assert!(
            answer(|json| json["assets"][1]["browser_download_url"] = elsewhere.into()).is_err()
        );
        assert!(answer(|json| json["html_url"] = elsewhere.into()).is_err());
        assert!(answer(|json| json["tag_name"] = "nightly".into()).is_err());
        assert!(Release::from_json(b"<html>").is_err());
    }
}
