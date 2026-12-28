use crate::adaptive::StreamingProfile;
use crate::control_center::Spot;
use crate::file_bridge::{FileBridgeTransportMode, MediaViewMode};
use crate::i18n::AppLanguage;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportPreference {
    Auto,
    Usb,
    Wifi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoBackendPreference {
    Auto,
    Airplay,
    Mjpeg,
    Mock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiThemeMode {
    Dark,
    Light,
}

/// Where on the PC's screen the notifications show up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPlace {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    /// The only place where Windows shows its own.
    #[default]
    BottomRight,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MirraConfig {
    pub transport: TransportPreference,
    pub video_backend: VideoBackendPreference,
    pub usbmuxd_addr: String,
    pub wda_device_port: u16,
    pub wda_local_port: u16,
    pub wda_mjpeg_device_port: u16,
    pub wda_mjpeg_local_port: u16,
    pub airplay_name: String,
    pub airplay_rtsp_port: u16,
    pub airplay_mirror_port: u16,
    pub target_fps: u32,
    pub max_width: Option<u32>,
    pub enable_audio: bool,
    pub audio_volume: f32,
    pub audio_muted: bool,
    pub audio_output_device: Option<String>,
    pub auto_mute_iphone_on_connect: bool,
    pub enable_clipboard_sync: bool,
    pub vietnamese_input_mode: VietnameseInputMode,
    /// Saved under a name of its own: version 0.0.1 does not know the menu, and would drop all
    /// settings if it found that under the old name.
    #[serde(rename = "right_click")]
    pub right_click_action: RightClickAction,
    pub default_phone_height: f64,
    pub default_always_on_top: bool,
    pub ui_theme: UiThemeMode,
    /// See-through window with blur, where Windows supports it.
    pub ui_glass: bool,
    /// The user's iPhone, for example `iPhone15,3`. Its window looks like it.
    pub phone_model: Option<String>,
    /// Color of its frame: the key of a `PhoneColor`.
    pub phone_color: Option<String>,
    pub streaming_profile: StreamingProfile,
    pub file_bridge_export_dir: Option<String>,
    pub file_bridge_default_app: Option<String>,
    pub file_bridge_default_dir: Option<String>,
    pub file_bridge_transport: FileBridgeTransportMode,
    /// Preferred display layout (`Grid` or `List`) for the `Ảnh & Video` browser.
    #[serde(default)]
    pub file_bridge_media_view: MediaViewMode,
    /// Preferred UI language (`auto` detects from Windows locale, or explicit `vi` / `en`).
    pub language: AppLanguage,
    /// Start the wireless connection as soon as the app opens.
    pub connect_on_start: bool,
    /// Show the iPhone's notifications on this PC while it is connected over Bluetooth.
    pub show_notifications: bool,
    /// Whether the choices below apply. Otherwise every app notifies, with its text, at the place
    /// where Windows shows its own. Read them through `for_notifications`.
    pub customize_notifications: bool,
    /// Whether an app may show its first notification, before the user has chosen.
    pub notify_of_new_apps: bool,
    pub notification_place: NotificationPlace,
    /// Pause the iPhone's music when mirroring stops, so that it does not go on out loud.
    pub pause_music_on_drop: bool,
    /// Start the mirroring when the app opens and when it stops, by touching Control Center over
    /// Bluetooth.
    pub reconnect_automatically: bool,
    /// Where Control Center shows Screen Mirroring, and the list that opens this PC, as parts of
    /// the upright screen's width and height. Mirra cannot start the mirroring without them; the
    /// user shows the first one once in Settings.
    pub screen_mirroring_spots: Option<[Spot; 2]>,
    /// Show only which app has a notification, not its text.
    pub hide_notification_text: bool,
    /// Show the first-time steps on the start screen. Turned off by the first success.
    pub show_guide: bool,
    /// Ask GitHub now and then whether there is a newer version.
    pub check_for_updates: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VietnameseInputMode {
    /// Transcode Vietnamese Unicode to VNI HID keystrokes (`e61`, `d9`, `uo75`), matching
    /// iOS's default Vietnamese hardware keyboard with zero `dtpasteboardd` prompts.
    #[default]
    Vni,
    /// Transcode Vietnamese Unicode to Telex HID keystrokes (`ees`, `dd`, `uowj`).
    Telex,
    /// Inject Unicode via CoreDevice `PasteboardService` (`dtpasteboardd`) + `Cmd+V`.
    Pasteboard,
}

impl VietnameseInputMode {
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Vni => 0,
            Self::Telex => 1,
            Self::Pasteboard => 2,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Telex,
            2 => Self::Pasteboard,
            _ => Self::Vni,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightClickAction {
    /// Mirra's menu, the same as next to the clock.
    Menu,
    EdgeSwipeBack,
    Home,
    None,
}

impl Default for MirraConfig {
    fn default() -> Self {
        Self {
            transport: TransportPreference::Auto,
            video_backend: VideoBackendPreference::Auto,
            usbmuxd_addr: "127.0.0.1:27015".to_string(),
            wda_device_port: 8100,
            wda_local_port: 8100,
            wda_mjpeg_device_port: 9100,
            wda_mjpeg_local_port: 9100,
            airplay_name: "Mirra".to_string(),
            airplay_rtsp_port: 7000,
            airplay_mirror_port: 7100,
            target_fps: 60,
            max_width: None,
            enable_audio: true,
            audio_volume: 0.90,
            audio_muted: false,
            audio_output_device: None,
            auto_mute_iphone_on_connect: true,
            enable_clipboard_sync: true,
            vietnamese_input_mode: VietnameseInputMode::Telex,
            right_click_action: RightClickAction::Menu,
            default_phone_height: 560.0,
            default_always_on_top: false,
            ui_theme: UiThemeMode::Dark,
            ui_glass: true,
            phone_model: None,
            phone_color: None,
            streaming_profile: StreamingProfile::Auto,
            file_bridge_export_dir: None,
            file_bridge_default_app: None,
            file_bridge_default_dir: None,
            file_bridge_transport: FileBridgeTransportMode::Auto,
            file_bridge_media_view: MediaViewMode::Grid,
            language: AppLanguage::Vi,
            connect_on_start: false,
            show_notifications: true,
            customize_notifications: false,
            notify_of_new_apps: true,
            notification_place: NotificationPlace::default(),
            pause_music_on_drop: true,
            reconnect_automatically: false,
            screen_mirroring_spots: None,
            hide_notification_text: false,
            show_guide: true,
            check_for_updates: true,
        }
    }
}

impl MirraConfig {
    /// Name for the iPhone's Screen Mirroring list. When Mirra touches that list without seeing it,
    /// a space in front keeps this PC above every TV, because iOS sorts by name.
    pub fn announced_name(&self) -> String {
        let first = if self.screen_mirroring_spots.is_some() {
            " "
        } else {
            ""
        };
        format!("{first}{}", self.airplay_name)
    }

    /// The settings with what applies to notifications now.
    pub fn for_notifications(mut self) -> Self {
        if !self.customize_notifications {
            let default = Self::default();
            self.hide_notification_text = default.hide_notification_text;
            self.notification_place = default.notification_place;
        }
        self
    }

    /// Folder for photos and files that come from the iPhone.
    pub fn export_dir(&self) -> PathBuf {
        self.file_bridge_export_dir
            .as_deref()
            .filter(|dir| !dir.trim().is_empty())
            .map_or_else(crate::default_file_bridge_export_dir, PathBuf::from)
    }

    /// Returns `%LOCALAPPDATA%\Mirra\config.json` (or `~/.mirra/config.json`) via CWD-independent policy.
    pub fn config_path() -> PathBuf {
        crate::platform_paths::app_data_dir().join("config.json")
    }

    pub fn load_or_default() -> Self {
        let path = Self::config_path();
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| Self::from_json(&s))
            .unwrap_or_default()
    }

    fn from_json(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        // Settings from before the wireless connection were made for the cable, where the phone
        // expects VNI. Over Bluetooth it offers Telex.
        let is_from_cable_days = value.get("show_guide").is_none();
        let is_from_before_custom = value.get("customize_notifications").is_none();
        let old_right_click = value
            .get("right_click_action")
            .filter(|_| value.get("right_click").is_none())
            .and_then(|old| RightClickAction::deserialize(old).ok());
        let mut config: Self = serde_json::from_value(value).ok()?;
        if is_from_cable_days && config.vietnamese_input_mode == VietnameseInputMode::Vni {
            config.vietnamese_input_mode = VietnameseInputMode::Telex;
        }
        // Going back was the default before the right button could open the menu, which now has it.
        if let Some(old) = old_right_click.filter(|old| *old != RightClickAction::EdgeSwipeBack) {
            config.right_click_action = old;
        }
        // Nobody's hidden texts may show up because of an update.
        let is_default = !config.hide_notification_text
            && config.notify_of_new_apps
            && config.notification_place == NotificationPlace::default();
        if is_from_before_custom && !is_default {
            config.customize_notifications = true;
        }
        // The old default filled a laptop screen from top to bottom.
        if is_from_cable_days && config.default_phone_height == 820.0 {
            config.default_phone_height = Self::default().default_phone_height;
        }
        Some(config)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::platform_paths::atomic_write_file(&path, json.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_config_without_streaming_profile_to_auto_default() {
        let legacy_json = r#"{
            "transport": "auto",
            "video_backend": "auto",
            "target_fps": 60,
            "ui_theme": "dark"
        }"#;
        let cfg: MirraConfig = serde_json::from_str(legacy_json).expect("legacy config must parse");
        assert_eq!(cfg.streaming_profile, StreamingProfile::Auto);
        assert_eq!(cfg.target_fps, 60);
        assert!(cfg.enable_audio);
        assert!((cfg.audio_volume - 0.90).abs() < 1e-6);
        assert!(!cfg.audio_muted);
        assert!(cfg.audio_output_device.is_none());
        assert_eq!(cfg.language, AppLanguage::Vi);
        assert!(cfg.auto_mute_iphone_on_connect);
        assert_eq!(cfg.vietnamese_input_mode, VietnameseInputMode::Telex);
    }

    #[test]
    fn only_settings_from_cable_days_move_to_telex() {
        let old = MirraConfig::from_json(r#"{"vietnamese_input_mode":"vni","language":"en"}"#);
        let old = old.unwrap();
        assert_eq!(old.vietnamese_input_mode, VietnameseInputMode::Telex);
        assert_eq!(old.language, AppLanguage::En);
        let mut chosen = MirraConfig::default();
        chosen.vietnamese_input_mode = VietnameseInputMode::Vni;
        chosen.default_phone_height = 820.0;
        let json = serde_json::to_string(&chosen).unwrap();
        let read = MirraConfig::from_json(&json).unwrap();
        assert_eq!(read.vietnamese_input_mode, VietnameseInputMode::Vni);
        assert_eq!(read.default_phone_height, 820.0);

        let old = MirraConfig::from_json(r#"{"default_phone_height": 820.0}"#).unwrap();
        assert_eq!(old.default_phone_height, 560.0);
    }

    #[test]
    fn notification_choices_only_apply_when_customized() {
        let old = MirraConfig::from_json(r#"{"hide_notification_text": true}"#).unwrap();
        assert!(old.customize_notifications);
        assert!(old.for_notifications().hide_notification_text);
        assert!(
            !MirraConfig::from_json("{}")
                .unwrap()
                .customize_notifications
        );

        let config = MirraConfig {
            hide_notification_text: true,
            notification_place: NotificationPlace::TopLeft,
            ..Default::default()
        };
        // Kept for when the user goes back to them.
        let saved = serde_json::to_string(&config).unwrap();
        let read = MirraConfig::from_json(&saved).unwrap();
        assert!(read.hide_notification_text && !read.customize_notifications);
        let now = read.for_notifications();
        assert!(!now.hide_notification_text);
        assert_eq!(now.notification_place, NotificationPlace::BottomRight);
    }

    #[test]
    fn the_right_button_opens_the_menu_unless_the_user_chose_something_else() {
        let read = |json: &str| MirraConfig::from_json(json).unwrap().right_click_action;
        assert_eq!(read("{}"), RightClickAction::Menu);
        let old = r#"{"right_click_action": "edge_swipe_back"}"#;
        assert_eq!(read(old), RightClickAction::Menu);
        let old = r#"{"right_click_action": "home"}"#;
        assert_eq!(read(old), RightClickAction::Home);
        let chosen = MirraConfig {
            right_click_action: RightClickAction::EdgeSwipeBack,
            ..Default::default()
        };
        let chosen = serde_json::to_string(&chosen).unwrap();
        assert_eq!(read(&chosen), RightClickAction::EdgeSwipeBack);
        // What version 0.0.1 would fail to read.
        let saved = serde_json::to_string(&MirraConfig::default()).unwrap();
        assert!(!saved.contains("right_click_action"));
    }
}
