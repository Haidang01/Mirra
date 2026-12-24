//! Core application language selection and OS locale detection (zero extra dependencies).

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Persisted user language preference in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppLanguage {
    /// Detect from the Windows user locale (`vi-*` -> Vietnamese, all other locales -> English).
    #[default]
    Auto,
    /// Vietnamese (`Tiếng Việt`).
    Vi,
    /// English.
    En,
}

/// Concrete active UI language after resolving [`AppLanguage::Auto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolvedLanguage {
    Vi,
    En,
}

impl AppLanguage {
    /// Resolves `Auto` against the host OS locale (or `MIRRA_LANG` override if set).
    pub fn resolve(self) -> ResolvedLanguage {
        match self {
            Self::Vi => ResolvedLanguage::Vi,
            Self::En => ResolvedLanguage::En,
            Self::Auto => detect_system_language(),
        }
    }
}

impl ResolvedLanguage {
    /// Short BCP-47 language tag (`"vi"` / `"en"`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::Vi => "vi",
            Self::En => "en",
        }
    }

    /// Convenience helper selecting between Vietnamese and English static strings.
    #[inline]
    pub const fn pick<T: Copy>(self, vi: T, en: T) -> T {
        match self {
            Self::Vi => vi,
            Self::En => en,
        }
    }
}

/// Parses a BCP-47 / POSIX locale tag (e.g. `"vi-VN"`, `"vi_VN.UTF-8"`, `"en-US"`) into a
/// [`ResolvedLanguage`].
pub fn parse_locale_tag(tag: &str) -> ResolvedLanguage {
    let trimmed = tag.trim().to_ascii_lowercase();
    if trimmed == "vi" || trimmed.starts_with("vi-") || trimmed.starts_with("vi_") {
        ResolvedLanguage::Vi
    } else {
        ResolvedLanguage::En
    }
}

static CACHED_SYSTEM_LANG: OnceLock<ResolvedLanguage> = OnceLock::new();

/// Detects the host OS user locale once per process (with optional `MIRRA_LANG=vi|en` override).
pub fn detect_system_language() -> ResolvedLanguage {
    if let Ok(override_val) = std::env::var("MIRRA_LANG") {
        let trimmed = override_val.trim();
        if !trimmed.is_empty() {
            return parse_locale_tag(trimmed);
        }
    }
    *CACHED_SYSTEM_LANG.get_or_init(detect_os_locale_uncached)
}

#[cfg(windows)]
fn detect_os_locale_uncached() -> ResolvedLanguage {
    // Kernel32 export available on all supported Windows 10/11 versions; no extra crate required.
    extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }
    let mut buf = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        let tag = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
        return parse_locale_tag(&tag);
    }
    ResolvedLanguage::En
}

#[cfg(not(windows))]
fn detect_os_locale_uncached() -> ResolvedLanguage {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            if !val.trim().is_empty() {
                return parse_locale_tag(&val);
            }
        }
    }
    ResolvedLanguage::En
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bcp47_and_posix_locale_tags() {
        assert_eq!(parse_locale_tag("vi"), ResolvedLanguage::Vi);
        assert_eq!(parse_locale_tag("vi-VN"), ResolvedLanguage::Vi);
        assert_eq!(parse_locale_tag("VI_vn.UTF-8"), ResolvedLanguage::Vi);
        assert_eq!(parse_locale_tag("en-US"), ResolvedLanguage::En);
        assert_eq!(parse_locale_tag("ja-JP"), ResolvedLanguage::En);
        assert_eq!(parse_locale_tag(""), ResolvedLanguage::En);
    }

    #[test]
    fn explicit_language_preferences_resolve_deterministically() {
        assert_eq!(AppLanguage::Vi.resolve(), ResolvedLanguage::Vi);
        assert_eq!(AppLanguage::En.resolve(), ResolvedLanguage::En);
        assert_eq!(ResolvedLanguage::Vi.pick("A", "B"), "A");
        assert_eq!(ResolvedLanguage::En.pick("A", "B"), "B");
    }
}
