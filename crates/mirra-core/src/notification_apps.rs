//! Remembers which iPhone apps have sent notifications, and which of them may show them here.
//!
//! The iPhone does not tell which apps it has, so an app is known from its first notification on.

use crate::platform_paths::{app_data_dir, atomic_write_file};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tracing::warn;

/// How much of a notification can be read before the pointer is on it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationDetail {
    #[default]
    Full,
    /// The text is blurred.
    BlurText,
    /// The text and the name of the sender are blurred.
    BlurAll,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationApp {
    /// Such as `com.apple.MobileSMS`.
    pub id: String,
    pub name: String,
    pub icon: Option<PathBuf>,
    pub is_allowed: bool,
    #[serde(default)]
    pub detail: NotificationDetail,
}

#[derive(Debug)]
pub struct NotificationApps {
    path: PathBuf,
    apps: Mutex<Vec<NotificationApp>>,
}

impl NotificationApps {
    /// The list of this user, read once.
    pub fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<NotificationApps>> = OnceLock::new();
        SHARED
            .get_or_init(|| Arc::new(Self::at(app_data_dir().join("notification_apps.json"))))
            .clone()
    }

    pub fn at(path: PathBuf) -> Self {
        let apps = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                warn!("The list of apps with notifications is damaged and starts anew: {e}");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self {
            path,
            apps: Mutex::new(apps),
        }
    }

    fn apps(&self) -> MutexGuard<'_, Vec<NotificationApp>> {
        self.apps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, apps: &[NotificationApp]) {
        let saved = serde_json::to_vec_pretty(apps)
            .map_err(std::io::Error::from)
            .and_then(|data| atomic_write_file(&self.path, &data));
        if let Err(e) = saved {
            warn!("Could not save the list of apps with notifications: {e}");
        }
    }

    /// `None` for an app that is not known yet.
    pub fn is_allowed(&self, id: &str) -> Option<bool> {
        let apps = self.apps();
        apps.iter().find(|app| app.id == id).map(|a| a.is_allowed)
    }

    /// Adds an app, or updates how it looks. The user's choice about a known app stays.
    pub fn meet(&self, id: &str, name: &str, icon: Option<&Path>, is_allowed_if_new: bool) {
        // Nothing would tell such apps apart.
        if id.is_empty() {
            return;
        }
        let mut apps = self.apps();
        match apps.iter_mut().find(|app| app.id == id) {
            Some(app) if app.name == name && app.icon.as_deref() == icon => return,
            Some(app) => {
                app.name = name.into();
                app.icon = icon.map(Into::into);
            }
            None => apps.push(NotificationApp {
                id: id.into(),
                name: name.into(),
                icon: icon.map(Into::into),
                is_allowed: is_allowed_if_new,
                detail: NotificationDetail::default(),
            }),
        }
        self.save(&apps);
    }

    pub fn allow(&self, id: &str, is_allowed: bool) {
        let mut apps = self.apps();
        for app in apps.iter_mut().filter(|app| app.id == id) {
            app.is_allowed = is_allowed;
        }
        self.save(&apps);
    }

    pub fn detail(&self, id: &str) -> NotificationDetail {
        let apps = self.apps();
        let known = apps.iter().find(|app| app.id == id);
        known.map(|app| app.detail).unwrap_or_default()
    }

    /// Also allows the app.
    pub fn show_with(&self, id: &str, detail: NotificationDetail) {
        let mut apps = self.apps();
        for app in apps.iter_mut().filter(|app| app.id == id) {
            app.is_allowed = true;
            app.detail = detail;
        }
        self.save(&apps);
    }

    pub fn is_any_blurred(&self) -> bool {
        let is_blurred =
            |app: &NotificationApp| app.is_allowed && app.detail != NotificationDetail::Full;
        self.apps().iter().any(is_blurred)
    }

    /// Every app notifies in full again.
    pub fn reset(&self) {
        let mut apps = self.apps();
        for app in apps.iter_mut() {
            app.is_allowed = true;
            app.detail = NotificationDetail::Full;
        }
        self.save(&apps);
    }

    pub fn allow_all(&self, is_allowed: bool) {
        let mut apps = self.apps();
        for app in apps.iter_mut() {
            app.is_allowed = is_allowed;
        }
        self.save(&apps);
    }

    /// Every known app, by name.
    pub fn list(&self) -> Vec<NotificationApp> {
        let mut apps = self.apps().clone();
        apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
        apps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_about_an_app_stays() {
        let path = std::env::temp_dir().join(format!("mirra-apps-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let apps = NotificationApps::at(path.clone());
        assert_eq!(apps.is_allowed("a.zalo"), None);
        apps.meet("a.zalo", "Zalo", None, true);
        apps.meet("a.shop", "Mua sắm", None, false);
        apps.meet("", "Không rõ", None, true);
        assert_eq!(apps.is_allowed("a.zalo"), Some(true));
        assert_eq!(apps.is_allowed("a.shop"), Some(false));

        apps.allow("a.zalo", false);
        // The icon arrives later than the app.
        apps.meet("a.zalo", "Zalo", Some(Path::new("zalo.png")), true);
        let apps = NotificationApps::at(path.clone());
        let names: Vec<_> = apps.list().into_iter().map(|app| app.name).collect();
        assert_eq!(names, ["Mua sắm", "Zalo"]);
        assert_eq!(apps.is_allowed("a.zalo"), Some(false));
        assert!(apps.list()[1].icon.is_some());

        apps.allow_all(true);
        assert!(apps.list().iter().all(|app| app.is_allowed));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn each_app_has_its_own_detail() {
        use NotificationDetail::*;
        let path = std::env::temp_dir().join(format!("mirra-detail-{}.json", std::process::id()));
        // A list from before there was this choice.
        let old = r#"[{"id":"a.zalo","name":"Zalo","icon":null,"is_allowed":false}]"#;
        std::fs::write(&path, old).unwrap();
        let apps = NotificationApps::at(path.clone());
        assert_eq!(apps.detail("a.zalo"), Full);
        apps.meet("a.mail", "Mail", None, true);
        assert!(!apps.is_any_blurred());

        apps.show_with("a.zalo", BlurAll);
        let apps = NotificationApps::at(path.clone());
        assert_eq!(apps.is_allowed("a.zalo"), Some(true));
        assert_eq!(
            (apps.detail("a.zalo"), apps.detail("a.mail")),
            (BlurAll, Full)
        );
        assert!(apps.is_any_blurred());

        // Kept for when the app is allowed again.
        apps.allow("a.zalo", false);
        assert!(!apps.is_any_blurred());
        assert_eq!(apps.detail("a.zalo"), BlurAll);
        apps.reset();
        assert_eq!(apps.detail("a.zalo"), Full);
        let _ = std::fs::remove_file(path);
    }
}
