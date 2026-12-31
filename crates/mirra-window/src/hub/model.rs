use super::tray::TrayAction;
use crate::MirrorWindowOptions;
use mirra_core::control_center::Spot;
use mirra_core::update::Release;
use mirra_core::{
    AirPlayLink, ConnectionType, FileBridgeOverview, HardwareButton, InputBackend, MediaFilter,
    MediaItem, MirraConfig, MirraError, NotificationApp, PhoneFacts, RemoteFileEntry, Result,
    TelemetryTracker, TransferProgress, TransferSummary, VideoFrame, WifiShare,
};
use mirra_diagnostics::{DiagnosticReport, FixAction};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

/// Enriched device card discovered over USB or Wi-Fi.
#[derive(Debug, Clone)]
pub struct HubDeviceEntry {
    pub udid: String,
    pub device_id: Option<u32>,
    pub name: String,
    pub model: String,
    pub ios_version: String,
    pub battery_percent: Option<u8>,
    pub connection: ConnectionType,
    pub address: String,
    pub developer_mode: Option<bool>,
    pub ddi_mounted: bool,
    pub wifi_paired: bool,
    pub ready_zero_wda: bool,
}

/// Deduplicated Hero iPhone combining USB + Wi-Fi links for the same physical UDID.
#[derive(Debug, Clone)]
pub(crate) struct MergedDevice {
    pub(crate) udid: String,
    pub(crate) name: String,
    pub(crate) model: String,
    pub(crate) ios_version: String,
    pub(crate) battery_percent: Option<u8>,
    pub(crate) has_usb: bool,
    pub(crate) has_wifi: bool,
    pub(crate) wifi_ip: Option<String>,
    pub(crate) developer_mode: Option<bool>,
    pub(crate) ddi_mounted: bool,
    pub(crate) wifi_paired: bool,
    pub(crate) ready_zero_wda: bool,
}

pub(super) fn merge_devices_by_udid(raw: &[HubDeviceEntry]) -> Vec<MergedDevice> {
    let mut map: BTreeMap<String, MergedDevice> = BTreeMap::new();
    for d in raw {
        let entry = map.entry(d.udid.clone()).or_insert_with(|| MergedDevice {
            udid: d.udid.clone(),
            name: d.name.clone(),
            model: d.model.clone(),
            ios_version: d.ios_version.clone(),
            battery_percent: d.battery_percent,
            has_usb: false,
            has_wifi: false,
            wifi_ip: None,
            developer_mode: d.developer_mode,
            ddi_mounted: d.ddi_mounted,
            wifi_paired: d.wifi_paired,
            ready_zero_wda: d.ready_zero_wda,
        });
        match d.connection {
            ConnectionType::Usb => {
                entry.has_usb = true;
                entry.name = d.name.clone();
                entry.model = d.model.clone();
                entry.ios_version = d.ios_version.clone();
                if d.battery_percent.is_some() {
                    entry.battery_percent = d.battery_percent;
                }
                if d.developer_mode.is_some() {
                    entry.developer_mode = d.developer_mode;
                }
                entry.ddi_mounted = entry.ddi_mounted || d.ddi_mounted;
            }
            ConnectionType::Wifi => {
                entry.has_wifi = true;
                entry.wifi_ip = Some(d.address.clone());
            }
            ConnectionType::Mock => {}
        }
        entry.wifi_paired = entry.wifi_paired || d.wifi_paired;
        entry.ready_zero_wda = entry.ready_zero_wda || d.ready_zero_wda;
    }
    map.into_values().collect()
}

#[derive(Debug, Clone)]
pub enum HubMirrorRequest {
    Device {
        udid: String,
        connection: ConnectionType,
        ip: Option<String>,
    },
    /// Picture and sound over AirPlay, touch and typing over Bluetooth.
    AirPlay,
}

pub struct HubMirrorLaunch {
    pub options: MirrorWindowOptions,
    pub frame_rx: watch::Receiver<Option<VideoFrame>>,
    pub shutdown_tx: watch::Sender<bool>,
    pub input: Arc<dyn InputBackend>,
    pub telemetry: TelemetryTracker,
    pub retry_wifi_notify: Option<Arc<tokio::sync::Notify>>,
    pub audio_ctrl: Option<mirra_core::LiveAudioController>,
}

#[derive(Debug, Clone)]
pub struct HubDoctorSummary {
    pub report: DiagnosticReport,
}

/// Active sub-view inside the `Tệp tin` (Native File & Media Bridge) tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FileBridgeSubTab {
    #[default]
    Media,
    Apps,
}

/// Active inline preview state for a clicked `/DCIM` photo or video.
pub(crate) struct MediaPreviewState {
    pub(crate) item: MediaItem,
    pub(crate) loading: bool,
    pub(crate) opening_external: bool,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) pending_rgba: Option<(u32, u32, Vec<u8>)>,
    pub(crate) error: Option<String>,
}

/// Persistent UI state for the `Tệp tin` tab.
#[derive(Default)]
pub(crate) struct FileBridgeUiState {
    pub(crate) sub_tab: FileBridgeSubTab,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    /// Shared immutable snapshot — cloning the `Arc` per frame is O(1) (~2 ns) even with 5,000+ photos.
    pub(crate) overview: Option<Arc<FileBridgeOverview>>,
    pub(crate) media_filter: MediaFilter,
    /// Cached indices into `overview.media` matching `filtered_media_filter` (avoids re-filtering every frame).
    pub(crate) filtered_media_indices: Vec<usize>,
    pub(crate) filtered_media_filter: MediaFilter,
    /// In-memory snapshot of `export_dir` (`filename -> size_bytes`) so render never performs disk I/O.
    pub(crate) local_exported_files: HashMap<String, u64>,
    pub(crate) selected_media: HashSet<String>,
    /// Cached count of selected items inside `filtered_media_indices` (`O(1)` per frame even at 50k+ photos).
    pub(crate) selected_filtered_count: usize,
    pub(crate) selected_count_dirty: bool,
    pub(crate) preview: Option<MediaPreviewState>,
    pub(crate) selected_app_bundle: Option<String>,
    pub(crate) current_app_dir: String,
    pub(crate) app_entries: Vec<RemoteFileEntry>,
    /// In-memory cache of visited `(bundle_id, dir)` listings for instant app switching.
    pub(crate) app_dir_cache: HashMap<(String, String), Vec<RemoteFileEntry>>,
    pub(crate) app_loading: bool,
    pub(crate) show_host_app_picker: bool,
    pub(crate) show_new_folder_input: bool,
    pub(crate) new_folder_name: String,
    pub(crate) confirm_delete_path: Option<String>,
    pub(crate) transfer_progress: Option<TransferProgress>,
    pub(crate) last_summary: Option<TransferSummary>,
    pub(crate) drag_hovering: bool,
    // --- Lazy 4-column Grid Thumbnail Cache (true LRU in GPU RAM + 50 MB disk cache) ---
    pub(crate) thumb_textures: HashMap<String, Option<egui::TextureHandle>>,
    pub(crate) thumb_last_access: HashMap<String, u64>,
    pub(crate) thumb_access_clock: u64,
    pub(crate) thumb_pending_rgba: HashMap<String, Option<(u32, u32, Vec<u8>)>>,
    pub(crate) thumb_in_flight: HashSet<String>,
    pub(crate) thumb_wanted: Vec<String>,
    pub(crate) thumb_visible_range: (usize, usize),
    pub(crate) thumb_last_scroll_at: Option<Instant>,
    pub(crate) thumb_viewport_stale: bool,
    pub(crate) thumb_worker_busy: bool,
}

impl FileBridgeUiState {
    pub(crate) fn new() -> Self {
        Self {
            current_app_dir: "/Documents/Mirra".to_string(),
            ..Default::default()
        }
    }

    pub(crate) fn set_overview(&mut self, ov: FileBridgeOverview) {
        self.overview = Some(Arc::new(ov));
        self.rebuild_filtered_media();
    }

    pub(crate) fn select_media_path(&mut self, remote_path: String) {
        if self.selected_media.insert(remote_path) {
            self.selected_count_dirty = true;
        }
    }

    pub(crate) fn deselect_media_path(&mut self, remote_path: &str) {
        if self.selected_media.remove(remote_path) {
            self.selected_count_dirty = true;
        }
    }

    pub(crate) fn toggle_select_all_filtered(&mut self, all_media: &[MediaItem], select_all: bool) {
        if select_all {
            for &i in &self.filtered_media_indices {
                if let Some(m) = all_media.get(i) {
                    self.selected_media.insert(m.remote_path.clone());
                }
            }
            self.selected_filtered_count = self.filtered_media_indices.len();
        } else {
            for &i in &self.filtered_media_indices {
                if let Some(m) = all_media.get(i) {
                    self.selected_media.remove(&m.remote_path);
                }
            }
            self.selected_filtered_count = 0;
        }
        self.selected_count_dirty = false;
    }

    pub(crate) fn ensure_selected_filtered_count(&mut self, all_media: &[MediaItem]) -> usize {
        if !self.selected_count_dirty {
            return self.selected_filtered_count;
        }
        self.selected_filtered_count = if self.selected_media.is_empty() {
            0
        } else {
            self.filtered_media_indices
                .iter()
                .filter(|&&i| {
                    all_media
                        .get(i)
                        .map(|m| self.selected_media.contains(&m.remote_path))
                        .unwrap_or(false)
                })
                .count()
        };
        self.selected_count_dirty = false;
        self.selected_filtered_count
    }

    pub(crate) fn touch_thumb_lru(&mut self, remote_path: &str) {
        self.thumb_access_clock = self.thumb_access_clock.wrapping_add(1);
        if let Some(slot) = self.thumb_last_access.get_mut(remote_path) {
            *slot = self.thumb_access_clock;
        }
    }

    pub(crate) fn upload_pending_thumbs(&mut self, ctx: &egui::Context) {
        const MAX_GPU_THUMB_TEXTURES: usize = 180;
        if self.thumb_pending_rgba.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.thumb_pending_rgba);
        for (remote_path, rgba_opt) in pending {
            let tex_opt = rgba_opt.map(|(w, h, rgba)| {
                let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                ctx.load_texture(
                    format!("mirra_thumb_{remote_path}"),
                    img,
                    egui::TextureOptions::LINEAR,
                )
            });
            self.thumb_access_clock = self.thumb_access_clock.wrapping_add(1);
            self.thumb_last_access
                .insert(remote_path.clone(), self.thumb_access_clock);
            self.thumb_textures.insert(remote_path, tex_opt);
        }
        if self.thumb_textures.len() > MAX_GPU_THUMB_TEXTURES {
            let excess = self.thumb_textures.len() - MAX_GPU_THUMB_TEXTURES;
            let mut entries: Vec<(String, u64)> = self
                .thumb_textures
                .keys()
                .map(|k| {
                    let ts = self.thumb_last_access.get(k).copied().unwrap_or(0);
                    (k.clone(), ts)
                })
                .collect();
            entries.sort_by_key(|(_, ts)| *ts);
            for (oldest_key, _) in entries.into_iter().take(excess) {
                self.thumb_textures.remove(&oldest_key);
                self.thumb_last_access.remove(&oldest_key);
            }
        }
    }

    pub(crate) fn clear_thumb_session_state(&mut self) {
        self.thumb_in_flight.clear();
        self.thumb_wanted.clear();
        self.thumb_viewport_stale = false;
        self.thumb_worker_busy = false;
    }

    pub(crate) fn rebuild_filtered_media(&mut self) {
        self.filtered_media_filter = self.media_filter;
        self.filtered_media_indices.clear();
        let Some(ref ov) = self.overview else {
            self.selected_filtered_count = 0;
            self.selected_count_dirty = false;
            return;
        };
        for (idx, item) in ov.media.iter().enumerate() {
            let matches = match self.media_filter {
                MediaFilter::All => true,
                MediaFilter::Photos => item.kind == mirra_core::MediaKind::Photo,
                MediaFilter::Videos => item.kind == mirra_core::MediaKind::Video,
            };
            if matches {
                self.filtered_media_indices.push(idx);
            }
        }
        self.selected_count_dirty = true;
    }

    pub(crate) fn refresh_local_export_cache(&mut self, dir: &Path) {
        self.local_exported_files.clear();
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        self.local_exported_files
                            .insert(name.to_string(), meta.len());
                    }
                }
            }
        }
    }

    pub(crate) fn selected_app_name(&self) -> Option<String> {
        let bundle = self.selected_app_bundle.as_deref()?;
        self.overview
            .as_ref()?
            .apps
            .iter()
            .find(|a| a.bundle_id == bundle)
            .map(|a| a.display_name.clone())
    }
}

/// Backend hooks implemented by `mirra-cli` so `mirra-window` stays decoupled from iOS/video crates.
pub trait HubBackendCallbacks: Send + Sync + 'static {
    fn scan_devices(&self, config: &MirraConfig) -> Vec<HubDeviceEntry>;
    fn start_mirror(&self, req: HubMirrorRequest, config: &MirraConfig) -> Result<HubMirrorLaunch>;
    fn mount_ddi(&self, config: &MirraConfig) -> Result<String>;
    fn wifi_pair(&self, config: &MirraConfig) -> Result<String>;
    fn reveal_developer_mode(&self, config: &MirraConfig) -> Result<String>;
    fn run_doctor(&self, config: &MirraConfig) -> HubDoctorSummary;
    fn apply_doctor_fix(&self, action: &FixAction) -> Result<String>;
    /// Shows how a notification looks at the chosen place.
    fn show_sample_notification(&self, _config: &MirraConfig, _app: Option<&NotificationApp>) {}
    /// Opens the web page through which an iPhone on the same Wi-Fi fetches and sends files.
    fn open_wifi_share(&self, share: Arc<WifiShare>, config: &MirraConfig) -> Result<()>;
    /// A version newer than this one.
    fn find_update(&self) -> Result<Option<Release>> {
        Ok(None)
    }
    /// Downloads the installer and tells the percentage on the way.
    fn load_update(
        &self,
        _release: &Release,
        _on_progress: &(dyn Fn(u8) + Sync),
    ) -> Result<PathBuf> {
        Err(MirraError::Other("updates are not supported".into()))
    }
    /// `false` for a portable copy, which the user replaces.
    fn installs_updates(&self) -> bool {
        false
    }
    fn install_after_quit(&self, _setup: PathBuf) {}
    fn list_audio_devices(&self) -> Vec<String> {
        Vec::new()
    }
    fn ffmpeg_available(&self) -> bool {
        false
    }

    // --- Native File & Media Bridge ---
    fn invalidate_file_bridge_cache(&self) {}

    fn load_file_bridge_overview(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
    ) -> Result<FileBridgeOverview> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    fn list_app_documents(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _bundle_id: &str,
        _rel_dir: &str,
    ) -> Result<Vec<RemoteFileEntry>> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn export_dcim_media(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _items: Vec<MediaItem>,
        _dest_dir: PathBuf,
        _skip_existing: bool,
        _cancel: Arc<AtomicBool>,
        _on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn download_app_file(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _bundle_id: String,
        _remote_path: String,
        _size_bytes: u64,
        _dest_dir: PathBuf,
        _cancel: Arc<AtomicBool>,
        _on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_files_to_app(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _bundle_id: String,
        _app_display_name: String,
        _remote_dir: String,
        _local_paths: Vec<PathBuf>,
        _cancel: Arc<AtomicBool>,
        _on_progress: Arc<dyn Fn(TransferProgress) + Send + Sync>,
    ) -> Result<TransferSummary> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    fn create_app_folder(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _bundle_id: &str,
        _parent_dir: &str,
        _folder_name: &str,
    ) -> Result<String> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    fn delete_app_entry(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _bundle_id: &str,
        _remote_path: &str,
        _is_dir: bool,
    ) -> Result<()> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_file_bridge_disabled
                .into(),
        ))
    }

    fn fetch_media_preview_bytes(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _remote_path: &str,
    ) -> Result<Vec<u8>> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_preview_disabled
                .into(),
        ))
    }

    fn fetch_media_thumbnails_batch(
        &self,
        _config: &MirraConfig,
        _udid: Option<&str>,
        _remote_paths: Vec<String>,
        _cancel: Arc<AtomicBool>,
        _on_thumb: Arc<dyn Fn(String, Option<Vec<u8>>) + Send + Sync>,
    ) -> Result<()> {
        Ok(())
    }

    fn download_media_to_temp(
        &self,
        config: &MirraConfig,
        _udid: Option<&str>,
        _item: &MediaItem,
    ) -> Result<PathBuf> {
        Err(MirraError::Other(
            crate::i18n::strings(config.language.resolve())
                .error_open_external_disabled
                .into(),
        ))
    }
}

pub(super) enum HubEvent {
    PhoneFrameReady,
    Tray(TrayAction),
    HubRepaint,
    ShareFiles(Vec<PathBuf>),
    HubAnimTick,
    DevicesLoaded(Vec<HubDeviceEntry>),
    MirrorStarted(std::result::Result<HubMirrorLaunch, String>),
    ActionFinished {
        ok: bool,
        message: String,
        rescan: bool,
    },
    DoctorFinished(HubDoctorSummary),
    FileOverviewLoaded(std::result::Result<FileBridgeOverview, String>),
    AppDirLoaded {
        bundle_id: String,
        dir: String,
        result: std::result::Result<Vec<RemoteFileEntry>, String>,
    },
    TransferProgressUpdate(TransferProgress),
    TransferFinished(std::result::Result<TransferSummary, String>),
    AppMutationFinished {
        ok: bool,
        message: String,
    },
    ExportFolderPicked(PathBuf),
    UploadFilesPicked(Vec<PathBuf>),
    MediaPreviewLoaded {
        remote_path: String,
        result: std::result::Result<(u32, u32, Vec<u8>), String>,
    },
    MediaThumbReady {
        remote_path: String,
        rgba: Option<(u32, u32, Vec<u8>)>,
    },
    MediaThumbBatchFinished,
    MediaTempReady(std::result::Result<PathBuf, String>),
    UpdateChecked {
        by_user: bool,
        found: std::result::Result<Option<Release>, String>,
    },
    UpdateProgress(u8),
    UpdateLoaded(std::result::Result<PathBuf, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HubTab {
    Home,
    /// USB cable and iOS 27, opened from the settings.
    /// Files over Wi-Fi.
    Share,
    Devices,
    Files,
    Doctor,
    Settings,
    /// Which iPhone apps may notify, opened from the settings.
    NotificationApps,
}

/// How far the wireless connection has come.
#[derive(Debug, Clone)]
pub(crate) struct WirelessLink {
    pub(crate) picture: AirPlayLink,
    pub(crate) pin: Option<String>,
    pub(crate) touch: TouchLink,
    /// Name to pick on the iPhone.
    pub(crate) receiver_name: String,
    /// What the phone calls itself, for example `iPhone15,3`.
    pub(crate) model: Option<String>,
    pub(crate) about: PhoneFacts,
    pub(crate) battery: Option<u8>,
}

impl WirelessLink {
    pub(crate) fn is_complete(&self) -> bool {
        self.picture == AirPlayLink::Live && self.touch == TouchLink::Ready
    }
}

/// Learning where the iPhone's Control Center has Screen Mirroring.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum SpotLesson {
    /// The phone has to be connected first.
    #[default]
    NoPhone,
    Ready,
    /// Control Center is open, and the user clicks Screen Mirroring in the phone window.
    Click,
    /// The user tells whether the click there opened the list of receivers.
    Check(Spot),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TouchLink {
    /// This PC cannot act as a Bluetooth touch screen now.
    Unavailable,
    Waiting,
    Ready,
}

#[derive(Debug, Clone)]
pub(super) struct DynamicToast {
    pub(super) is_error: bool,
    pub(super) text: String,
    pub(super) expires_at: Instant,
}

pub(crate) enum UiIntent {
    DragWindow,
    MinimizeWindow,
    CloseApp,
    RescanDevices,
    StartMirror(HubMirrorRequest),
    StopMirror,
    RetryWifiNow,
    DismissConnectError,
    OpenDoctorTab,
    OpenTab(HubTab),
    OpenShare,
    CloseShare,
    PickFilesToShare,
    WithdrawFile(u64),
    OpenShareOnPhone,
    OpenBluetoothSettings,
    MountDdi,
    WifiPair,
    RevealDeveloperMode,
    RunDoctor,
    ApplyDoctorFix(FixAction),
    PhoneButton(HardwareButton),
    PhoneScreenshot,
    PhoneToggleTop,
    PhoneRotate,
    PhoneScale(f64),
    ToggleMiniMode,
    RefreshAudioDevices,
    /// The list of output devices was opened.
    ListAudioDevices,
    SaveConfig,
    /// The user chose a place for the notifications.
    TryNotificationPlace,
    /// Shows how notifications of this app look.
    TryNotificationOf(NotificationApp),
    /// Starts to learn where Screen Mirroring is, or starts over.
    LearnSpot,
    ConfirmSpot,
    StopLearning,
    ResetConfig,
    CheckForUpdate,
    InstallUpdate,
    OpenReleasePage,
    // --- Native File & Media Bridge ---
    RefreshFileBridge,
    SetFileBridgeTransport(mirra_core::FileBridgeTransportMode),
    SetMediaViewMode(mirra_core::MediaViewMode),
    PickExportFolder,
    OpenExportFolder(PathBuf),
    ExportSelectedMedia {
        items: Vec<MediaItem>,
        skip_existing: bool,
    },
    SelectShareableApp(String),
    SetDefaultDropTarget {
        bundle_id: String,
        dir: String,
    },
    PreviewMedia(MediaItem),
    ClosePreview,
    OpenMediaExternal(MediaItem),
    NavigateAppDir(String),
    PickAndUploadFiles,
    DownloadAppFile {
        remote_path: String,
        size_bytes: u64,
    },
    CreateAppFolder(String),
    DeleteAppEntry {
        remote_path: String,
        is_dir: bool,
    },
    CancelTransfer,
    DismissTransferSummary,
}
