//! Compile-time verified bilingual (`vi` / `en`) UI strings for `mirra-window`.
//!
//! Adding a new language later only requires adding a variant to [`ResolvedLanguage`] and a
//! matching `const` table below — the Rust compiler enforces 100% key completeness with zero
//! runtime missing-key panics and zero allocations on the 60 FPS `egui` hot path.

use mirra_core::ResolvedLanguage;

#[derive(Debug, Clone, Copy)]
pub struct Strings {
    // Top bar & window controls
    pub tooltip_refresh_devices: &'static str,
    pub tooltip_expand_hub: &'static str,
    pub tooltip_collapse_mini: &'static str,
    pub tooltip_minimize: &'static str,
    pub tooltip_close_app: &'static str,

    // Bottom navigation tabs
    pub tab_home: &'static str,
    pub tab_settings: &'static str,

    // AirDrop overlay
    pub drop_title: &'static str,
    pub drop_hint: &'static str,

    // Mini bar & quick controls
    pub mini_not_connected: &'static str,
    pub btn_connect: &'static str,
    pub btn_disconnect: &'static str,
    pub btn_close: &'static str,
    pub btn_cancel: &'static str,
    pub btn_refresh: &'static str,
    pub btn_open: &'static str,
    pub btn_change: &'static str,
    pub tile_home: &'static str,
    pub tile_apps_mini: &'static str,
    pub tile_apps: &'static str,
    pub tile_lock_mini: &'static str,
    pub tile_lock: &'static str,
    pub tile_rotate_mini: &'static str,
    pub tile_rotate: &'static str,
    pub tooltip_rotate: &'static str,
    pub tile_shot_mini: &'static str,
    pub tile_shot: &'static str,
    pub tile_pin_mini: &'static str,
    pub tile_pin: &'static str,
    pub tile_zoom_out: &'static str,
    pub tile_zoom_in: &'static str,

    // Devices tab
    pub devices_none_title: &'static str,
    pub devices_none_subtitle: &'static str,
    pub section_quick_start: &'static str,
    pub quick_control_title: &'static str,
    pub quick_control_step1: &'static str,
    pub quick_control_step2: &'static str,
    pub tooltip_connect_usb: &'static str,
    pub tooltip_connect_wifi: &'static str,
    pub recovering_title: &'static str,
    pub btn_retry_wifi: &'static str,
    pub section_quick_controls: &'static str,
    pub status_reconnecting: &'static str,
    pub audio_status_off: &'static str,
    pub audio_status_muted: &'static str,
    pub audio_status_on: &'static str,
    pub btn_unmute: &'static str,
    pub btn_mute: &'static str,
    pub section_setup_required: &'static str,
    pub setup_dev_mode_title: &'static str,
    pub setup_dev_mode_desc: &'static str,
    pub btn_reveal_dev_mode: &'static str,
    pub setup_activate_title: &'static str,
    pub setup_activate_desc: &'static str,
    pub btn_activate: &'static str,
    pub setup_wifi_title: &'static str,
    pub setup_wifi_desc: &'static str,
    pub btn_pair_wifi: &'static str,

    // Doctor tab
    pub section_system_check: &'static str,
    pub btn_rescan: &'static str,
    pub doctor_empty_title: &'static str,
    pub doctor_empty_desc: &'static str,
    pub btn_check_now: &'static str,
    pub doctor_summary_fail: &'static str,
    pub doctor_summary_warn: &'static str,
    pub doctor_summary_ok: &'static str,
    pub doctor_badge_ready: &'static str,
    pub doctor_status_pass: &'static str,
    pub doctor_status_warn: &'static str,
    pub doctor_status_fail: &'static str,
    pub doctor_status_skipped: &'static str,
    pub btn_fix_now: &'static str,
    pub doctor_hint_prefix: &'static str,

    // Settings tab
    pub section_audio: &'static str,
    pub setting_enable_audio: &'static str,
    pub setting_auto_mute_iphone: &'static str,
    pub setting_auto_mute_desc: &'static str,
    pub setting_volume: &'static str,
    pub setting_output_device: &'static str,
    pub setting_system_default: &'static str,
    pub section_appearance: &'static str,
    pub setting_language: &'static str,
    pub lang_auto: &'static str,
    pub lang_vi: &'static str,
    pub lang_en: &'static str,
    pub setting_theme: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub setting_always_on_top: &'static str,
    pub setting_clipboard_sync: &'static str,
    pub setting_default_height: &'static str,
    pub section_controls: &'static str,
    pub setting_vn_input: &'static str,
    pub setting_vn_input_desc: &'static str,
    pub setting_right_click: &'static str,
    pub right_click_back: &'static str,
    pub right_click_home: &'static str,
    pub right_click_off: &'static str,
    pub setting_display_mode: &'static str,
    pub profile_desc_auto: &'static str,
    pub profile_desc_low_latency: &'static str,
    pub profile_desc_balanced: &'static str,
    pub profile_desc_high_quality: &'static str,
    pub setting_reset_defaults: &'static str,
    pub btn_reset: &'static str,
    pub about_subtitle: &'static str,

    // Files tab
    pub section_files_media: &'static str,
    pub transfer_downloading: &'static str,
    pub transfer_uploading: &'static str,
    pub transfer_preparing: &'static str,
    pub transfer_cancelled_badge: &'static str,
    pub transfer_done_badge: &'static str,
    pub btn_open_folder: &'static str,
    pub files_loading: &'static str,
    pub files_empty_title: &'static str,
    pub files_empty_desc: &'static str,
    pub btn_load_list: &'static str,
    pub files_save_to: &'static str,
    pub files_subtab_mirra_dir: &'static str,
    pub btn_deselect_all: &'static str,
    pub btn_select_all: &'static str,
    pub btn_backup_new_photos: &'static str,
    pub tooltip_backup_new_photos: &'static str,
    pub files_no_media_in_filter: &'static str,
    pub files_saved_badge: &'static str,
    pub files_grid_tip_hint: &'static str,
    pub files_click_to_preview: &'static str,
    pub preview_open_with_windows: &'static str,
    pub preview_video_note: &'static str,
    pub preview_photo_note: &'static str,
    pub btn_download: &'static str,
    pub preview_opening: &'static str,
    pub btn_open_external: &'static str,
    pub tooltip_open_external: &'static str,
    pub files_no_shareable_apps_title: &'static str,
    pub files_no_shareable_apps_desc: &'static str,
    pub files_mirra_folder_title: &'static str,
    pub files_mirra_folder_desc: &'static str,
    pub btn_hide_options: &'static str,
    pub btn_change_location: &'static str,
    pub tooltip_change_location: &'static str,
    pub files_open_on_iphone: &'static str,
    pub files_located_in: &'static str,
    pub btn_view_root: &'static str,
    pub btn_go_mirra: &'static str,
    pub btn_set_default: &'static str,
    pub btn_back: &'static str,
    pub btn_send_files: &'static str,
    pub btn_new_folder: &'static str,
    pub files_folder_name_label: &'static str,
    pub files_folder_name_hint: &'static str,
    pub btn_create: &'static str,
    pub files_loading_dir: &'static str,
    pub files_dir_empty_hint: &'static str,
    pub badge_default: &'static str,
    pub btn_confirm_delete: &'static str,
    pub btn_delete: &'static str,
    pub tooltip_set_default_dir: &'static str,
    pub btn_download_short: &'static str,
    pub ios_files_root_prefix: &'static str,

    // Hub runtime busy labels, toasts & native dialogs
    pub busy_connecting_iphone: &'static str,
    pub busy_activating_iphone: &'static str,
    pub busy_trust_iphone: &'static str,
    pub busy_revealing_dev_mode: &'static str,
    pub toast_no_shareable_app_drop: &'static str,
    pub toast_preview_decode_failed: &'static str,
    pub toast_disconnected: &'static str,
    pub toast_retrying_wifi: &'static str,
    pub toast_no_frame_yet: &'static str,
    pub toast_pin_on: &'static str,
    pub toast_pin_off: &'static str,
    pub toast_settings_saved: &'static str,
    pub toast_defaults_restored: &'static str,
    pub dialog_pick_export_folder: &'static str,
    pub dialog_pick_upload_files: &'static str,
    pub toast_default_root_set: &'static str,
    pub toast_deleted_item: &'static str,
    pub toast_cancelling_transfer: &'static str,
    pub toast_auto_reconnected: &'static str,
    pub toast_waiting_airplay: &'static str,
    pub toast_connected_iphone: &'static str,
    pub toast_files_load_failed: &'static str,
    pub toast_transfer_cancelled: &'static str,
    pub toast_export_folder_changed: &'static str,
    pub error_file_bridge_disabled: &'static str,
    pub error_preview_disabled: &'static str,
    pub error_open_external_disabled: &'static str,
}

pub const VI: Strings = Strings {
    tooltip_refresh_devices: "Làm mới danh sách thiết bị",
    tooltip_expand_hub: "Mở rộng Control Hub",
    tooltip_collapse_mini: "Thu gọn thành thanh Mini",
    tooltip_minimize: "Thu nhỏ xuống Taskbar",
    tooltip_close_app: "Đóng Mirra",

    tab_home: "iPhone",
    tab_settings: "Cài đặt",

    drop_title: "Thả tệp để gửi sang iPhone",
    drop_hint: "Hỗ trợ thả nhiều tệp hoặc cả thư mục cùng lúc",

    mini_not_connected: "Chưa kết nối iPhone",
    btn_connect: "Kết nối",
    btn_disconnect: "Ngắt",
    btn_close: "Đóng",
    btn_cancel: "Hủy",
    btn_refresh: "Làm mới",
    btn_open: "Mở",
    btn_change: "Đổi",
    tile_home: "Home",
    tile_apps_mini: "Đa nhiệm",
    tile_apps: "Đa nhiệm",
    tile_lock_mini: "Khóa",
    tile_lock: "Khóa máy",
    tile_rotate_mini: "Xoay",
    tile_rotate: "Xoay 90°",
    tooltip_rotate: "Xoay ngang / dọc. Khi hình ngang mà chạm bị ngược đầu, bấm để đổi chiều (Ctrl+Shift+R)",
    tile_shot_mini: "Chụp",
    tile_shot: "Chụp màn hình",
    tile_pin_mini: "Ghim",
    tile_pin: "Ghim nổi",
    tile_zoom_out: "Thu nhỏ",
    tile_zoom_in: "Phóng to",

    devices_none_title: "Chưa tìm thấy iPhone",
    devices_none_subtitle: "Cắm cáp USB hoặc kết nối chung Wi-Fi để bắt đầu",
    section_quick_start: "BẮT ĐẦU NHANH",
    quick_control_title: "Điều khiển bằng chuột & bàn phím",
    quick_control_step1:
        "1. Cài Apple Devices từ Microsoft Store, cắm cáp USB và bấm Tin cậy trên iPhone.",
    quick_control_step2:
        "2. Bật Chế độ nhà phát triển trong Cài đặt → Quyền riêng tư & Bảo mật trên iPhone (chỉ làm 1 lần).",
    tooltip_connect_usb: "Kết nối nhanh qua cáp USB",
    tooltip_connect_wifi: "Kết nối không dây qua Wi-Fi",
    recovering_title: "Đang khôi phục kết nối...",
    btn_retry_wifi: "Thử lại Wi-Fi",
    section_quick_controls: "ĐIỀU KHIỂN NHANH",
    status_reconnecting: "Đang kết nối lại...",
    audio_status_off: "Âm thanh: Đang tắt",
    audio_status_muted: "Âm thanh: Đã tắt tiếng",
    audio_status_on: "Âm thanh iPhone",
    btn_unmute: "Bật tiếng",
    btn_mute: "Tắt tiếng",
    section_setup_required: "CẦN HOÀN TẤT",
    setup_dev_mode_title: "Chế độ nhà phát triển",
    setup_dev_mode_desc: "Bật 1 lần trên iPhone để điều khiển bằng chuột & phím",
    btn_reveal_dev_mode: "Hiện trên iPhone",
    setup_activate_title: "Kích hoạt điều khiển",
    setup_activate_desc: "Cần kích hoạt lại sau khi khởi động lại iPhone",
    btn_activate: "Kích hoạt",
    setup_wifi_title: "Dùng không dây qua Wi-Fi",
    setup_wifi_desc: "Ghép 1 lần qua cáp để lần sau không cần dây",
    btn_pair_wifi: "Ghép Wi-Fi",

    section_system_check: "KIỂM TRA HỆ THỐNG",
    btn_rescan: "Quét lại",
    doctor_empty_title: "Kiểm tra nhanh kết nối & máy tính",
    doctor_empty_desc:
        "Tự kiểm tra kết nối cáp USB, Wi-Fi, tường lửa và khả năng hiển thị trên máy tính của bạn.",
    btn_check_now: "Kiểm tra ngay",
    doctor_summary_fail: "Một vài mục cần hoàn tất để kết nối mượt mà nhất.",
    doctor_summary_warn: "Hệ thống cơ bản sẵn sàng, có vài điểm nhỏ nên kiểm tra.",
    doctor_summary_ok: "Máy tính và iPhone đều đã sẵn sàng kết nối.",
    doctor_badge_ready: "Sẵn sàng",
    doctor_status_pass: "Tốt",
    doctor_status_warn: "Lưu ý",
    doctor_status_fail: "Cần sửa",
    doctor_status_skipped: "Chưa cần",
    btn_fix_now: "Sửa ngay",
    doctor_hint_prefix: "Cách xử lý:",

    section_audio: "ÂM THANH",
    setting_enable_audio: "Phát âm thanh iPhone ra loa máy tính",
    setting_auto_mute_iphone: "Tự tắt loa iPhone khi kết nối",
    setting_auto_mute_desc: "Tránh vọng tiếng khi nghe âm thanh qua loa máy tính.",
    setting_volume: "Âm lượng",
    setting_output_device: "Loa đầu ra",
    setting_system_default: "Mặc định hệ thống",
    section_appearance: "GIAO DIỆN & CỬA SỔ",
    setting_language: "Ngôn ngữ",
    lang_auto: "Tự động",
    lang_vi: "Tiếng Việt",
    lang_en: "English",
    setting_theme: "Giao diện",
    theme_dark: "Tối",
    theme_light: "Sáng",
    setting_always_on_top: "Ghim iPhone luôn nổi trên cùng",
    setting_clipboard_sync: "Sao chép & dán hai chiều (Ctrl+C / V)",
    setting_default_height: "Kích thước cửa sổ mặc định",
    section_controls: "ĐIỀU KHIỂN & HIỂN THỊ",
    setting_vn_input: "Kiểu gõ tiếng Việt",
    setting_vn_input_desc: "Chọn khớp với kiểu gõ tiếng Việt đang bật trên iPhone.",
    setting_right_click: "Khi bấm chuột phải",
    right_click_back: "Quay lại",
    right_click_home: "Home",
    right_click_off: "Tắt",
    setting_display_mode: "Chế độ hiển thị",
    profile_desc_auto:
        "Tự nhận diện Chơi game, Xem phim hay Nhập chữ và tự thích nghi khi mạng yếu.",
    profile_desc_low_latency: "Ưu tiên phản hồi nhanh nhất khi thao tác chuột và bàn phím.",
    profile_desc_balanced: "Cân bằng giữa hình ảnh mượt mà và độ nhạy thao tác.",
    profile_desc_high_quality:
        "Ưu tiên hình ảnh và âm thanh êm ổn định khi xem phim hoặc nghe nhạc.",
    setting_reset_defaults: "Khôi phục cài đặt mặc định",
    btn_reset: "Đặt lại",
    about_subtitle: "Điều khiển iPhone từ máy tính",

    section_files_media: "TỆP TIN & ẢNH",
    transfer_downloading: "Đang tải về máy tính...",
    transfer_uploading: "Đang gửi sang iPhone...",
    transfer_preparing: "Đang chuẩn bị...",
    transfer_cancelled_badge: "Đã hủy",
    transfer_done_badge: "Hoàn tất",
    btn_open_folder: "Mở thư mục",
    files_loading: "Đang đọc thư viện ảnh và tệp trên iPhone...",
    files_empty_title: "Truyền Ảnh & Tệp trực tiếp với iPhone",
    files_empty_desc: "Xuất ảnh/video gốc không nén và gửi tệp hai chiều qua cáp USB hoặc Wi-Fi.",
    btn_load_list: "Tải danh sách",
    files_save_to: "Lưu về:",
    files_subtab_mirra_dir: "Thư mục Mirra",
    btn_deselect_all: "Bỏ chọn",
    btn_select_all: "Chọn tất cả",
    btn_backup_new_photos: "Sao lưu ảnh mới",
    tooltip_backup_new_photos:
        "Xuất tất cả ảnh/video gốc mới nhất và tự bỏ qua tệp đã có trên máy tính",
    files_no_media_in_filter: "Không có ảnh hoặc video nào trong mục này",
    files_saved_badge: "Đã lưu",
    files_grid_tip_hint: "\nBấm để xem trước · Bấm góc trái để chọn",
    files_click_to_preview: "Bấm để xem trước",
    preview_open_with_windows: "Xem bằng app Windows",
    preview_video_note:
        "Ảnh thu nhỏ từ video gốc. Bấm Mở ngoài để phát video đầy đủ trên Windows.",
    preview_photo_note:
        "Bản xem trước nhanh từ iPhone. Bấm Tải về để lưu ảnh gốc 100% không nén.",
    btn_download: "Tải về",
    preview_opening: "Đang mở...",
    btn_open_external: "Mở ngoài",
    tooltip_open_external: "Mở tệp gốc bằng Windows Photos / Media Player",
    files_no_shareable_apps_title: "Chưa có ứng dụng chia sẻ tệp trên iPhone",
    files_no_shareable_apps_desc:
        "Hãy cài một ứng dụng miễn phí hỗ trợ chia sẻ tệp như VLC hoặc Documents từ App Store để gửi và nhận tệp hai chiều ngay trong ứng dụng Tệp trên iPhone.",
    files_mirra_folder_title: "Thư mục Mirra trên iPhone",
    files_mirra_folder_desc:
        "iOS chỉ cho máy tính lưu tệp vào thư mục nằm trong một ứng dụng có sẵn để bạn mở xem trực tiếp ngay trong ứng dụng Tệp trên iPhone.",
    btn_hide_options: "Ẩn tùy chọn",
    btn_change_location: "Đổi nơi chứa",
    tooltip_change_location: "Đổi ứng dụng chứa thư mục Mirra hoặc xem thư mục gốc",
    files_open_on_iphone: "Mở trên iPhone:",
    files_located_in: "Đặt trong:",
    btn_view_root: "Xem gốc",
    btn_go_mirra: "Về Mirra",
    btn_set_default: "Đặt mặc định",
    btn_back: "Quay lại",
    btn_send_files: "Gửi tệp",
    btn_new_folder: "Thư mục mới",
    files_folder_name_label: "Tên thư mục:",
    files_folder_name_hint: "Ví dụ: Mirra",
    btn_create: "Tạo",
    files_loading_dir: "Đang tải thư mục...",
    files_dir_empty_hint: "Thư mục đang trống — bấm Gửi tệp hoặc kéo thả tệp từ Windows vào đây",
    badge_default: "Mặc định",
    btn_confirm_delete: "Xác nhận xóa",
    btn_delete: "Xóa",
    tooltip_set_default_dir: "Đặt thư mục này làm nơi nhận mặc định khi kéo thả tệp từ Desktop",
    btn_download_short: "Tải",
    ios_files_root_prefix: "Tệp › Trên iPhone",

    busy_connecting_iphone: "Đang kết nối iPhone...",
    busy_activating_iphone: "Đang kích hoạt kết nối iPhone...",
    busy_trust_iphone: "Bấm Tin cậy trên iPhone...",
    busy_revealing_dev_mode: "Đang hiện Chế độ nhà phát triển...",
    toast_no_shareable_app_drop:
        "Chưa có ứng dụng chia sẻ tệp trên iPhone (cài VLC hoặc Documents từ App Store để nhận tệp kéo thả).",
    toast_preview_decode_failed:
        "Không giải mã được bản xem trước — bấm \"Mở ngoài\" để xem bằng Windows.",
    toast_disconnected: "Đã ngắt kết nối iPhone",
    toast_retrying_wifi: "Đang thử kết nối Wi-Fi ngay...",
    toast_no_frame_yet: "Chưa có khung hình",
    toast_pin_on: "Đã bật Ghim nổi",
    toast_pin_off: "Đã tắt Ghim nổi",
    toast_settings_saved: "Đã lưu cài đặt",
    toast_defaults_restored: "Đã đặt lại mặc định",
    dialog_pick_export_folder: "Chọn thư mục lưu ảnh & tệp từ iPhone",
    dialog_pick_upload_files: "Chọn tệp gửi sang iPhone",
    toast_default_root_set: "Đã đặt thư mục gốc làm nơi nhận mặc định",
    toast_deleted_item: "Đã xóa mục đã chọn",
    toast_cancelling_transfer: "Đang hủy truyền tệp...",
    toast_auto_reconnected: "Đã tự động kết nối lại iPhone",
    toast_waiting_airplay: "Đang chờ AirPlay — Chọn 'Mirra' trên iPhone",
    toast_connected_iphone: "Đã kết nối iPhone",
    toast_files_load_failed: "Chưa tải được danh sách tệp",
    toast_transfer_cancelled: "Đã hủy truyền tệp",
    toast_export_folder_changed: "Đã đổi thư mục lưu tệp",
    error_file_bridge_disabled: "Tính năng truyền tệp chưa được bật trong bản build này.",
    error_preview_disabled: "Tính năng xem trước chưa được bật trong bản build này.",
    error_open_external_disabled: "Tính năng mở tệp ngoài chưa được bật trong bản build này.",
};

pub const EN: Strings = Strings {
    tooltip_refresh_devices: "Refresh device list",
    tooltip_expand_hub: "Expand Control Hub",
    tooltip_collapse_mini: "Collapse to Mini Bar",
    tooltip_minimize: "Minimize to Taskbar",
    tooltip_close_app: "Close Mirra",

    tab_home: "iPhone",
    tab_settings: "Settings",

    drop_title: "Drop files to send to iPhone",
    drop_hint: "Supports dropping multiple files or folders at once",

    mini_not_connected: "No iPhone connected",
    btn_connect: "Connect",
    btn_disconnect: "Disconnect",
    btn_close: "Close",
    btn_cancel: "Cancel",
    btn_refresh: "Refresh",
    btn_open: "Open",
    btn_change: "Change",
    tile_home: "Home",
    tile_apps_mini: "Apps",
    tile_apps: "Switcher",
    tile_lock_mini: "Lock",
    tile_lock: "Lock",
    tile_rotate_mini: "Rotate",
    tile_rotate: "Rotate 90°",
    tooltip_rotate: "Rotate portrait / landscape. If touches land on the opposite side in landscape, click to switch sides (Ctrl+Shift+R)",
    tile_shot_mini: "Shot",
    tile_shot: "Screenshot",
    tile_pin_mini: "Pin",
    tile_pin: "Pin Top",
    tile_zoom_out: "Smaller",
    tile_zoom_in: "Larger",

    devices_none_title: "No iPhone Found",
    devices_none_subtitle: "Plug in a USB cable or join the same Wi-Fi network to start",
    section_quick_start: "QUICK START",
    quick_control_title: "Mouse & Keyboard Control",
    quick_control_step1:
        "1. Install Apple Devices from Microsoft Store, plug in USB, and tap Trust on iPhone.",
    quick_control_step2:
        "2. Enable Developer Mode in Settings → Privacy & Security on iPhone (one-time setup).",
    tooltip_connect_usb: "Fast connection over USB cable",
    tooltip_connect_wifi: "Wireless connection over Wi-Fi",
    recovering_title: "Recovering connection...",
    btn_retry_wifi: "Retry Wi-Fi",
    section_quick_controls: "QUICK CONTROLS",
    status_reconnecting: "Reconnecting...",
    audio_status_off: "Audio: Off",
    audio_status_muted: "Audio: Muted",
    audio_status_on: "iPhone Audio",
    btn_unmute: "Unmute",
    btn_mute: "Mute",
    section_setup_required: "SETUP REQUIRED",
    setup_dev_mode_title: "Developer Mode",
    setup_dev_mode_desc: "Enable once on iPhone to unlock mouse & keyboard control",
    btn_reveal_dev_mode: "Show on iPhone",
    setup_activate_title: "Enable Control",
    setup_activate_desc: "Needs reactivation after restarting your iPhone",
    btn_activate: "Enable",
    setup_wifi_title: "Wireless via Wi-Fi",
    setup_wifi_desc: "Pair once over USB to go cable-free next time",
    btn_pair_wifi: "Pair Wi-Fi",

    section_system_check: "SYSTEM CHECK",
    btn_rescan: "Rescan",
    doctor_empty_title: "Quick Connection & PC Check",
    doctor_empty_desc:
        "Checks USB cable services, Wi-Fi, Windows Firewall, and video decoding on your PC.",
    btn_check_now: "Check Now",
    doctor_summary_fail: "A few items need attention for the smoothest connection.",
    doctor_summary_warn: "Your system is mostly ready with a few minor items to review.",
    doctor_summary_ok: "Your PC and iPhone are ready to connect.",
    doctor_badge_ready: "Ready",
    doctor_status_pass: "Good",
    doctor_status_warn: "Notice",
    doctor_status_fail: "Action",
    doctor_status_skipped: "Optional",
    btn_fix_now: "Fix Now",
    doctor_hint_prefix: "How to fix:",

    section_audio: "AUDIO",
    setting_enable_audio: "Play iPhone audio on PC speakers",
    setting_auto_mute_iphone: "Auto-mute iPhone speaker when connected",
    setting_auto_mute_desc: "Prevents echo while listening through your PC speakers.",
    setting_volume: "Volume",
    setting_output_device: "Output device",
    setting_system_default: "System Default",
    section_appearance: "APPEARANCE & WINDOW",
    setting_language: "Language",
    lang_auto: "Auto",
    lang_vi: "Tiếng Việt",
    lang_en: "English",
    setting_theme: "Theme",
    theme_dark: "Dark",
    theme_light: "Light",
    setting_always_on_top: "Keep iPhone window always on top",
    setting_clipboard_sync: "Two-way clipboard sync (Ctrl+C / V)",
    setting_default_height: "Default window height",
    section_controls: "CONTROLS & DISPLAY",
    setting_vn_input: "Vietnamese typing mode",
    setting_vn_input_desc: "Match the Vietnamese keyboard layout active on your iPhone.",
    setting_right_click: "Right-click action",
    right_click_back: "Back",
    right_click_home: "Home",
    right_click_off: "Off",
    setting_display_mode: "Display mode",
    profile_desc_auto:
        "Auto-detects Gaming, Video, or Typing and adapts smoothly on weak Wi-Fi.",
    profile_desc_low_latency: "Prioritizes fastest mouse & keyboard response.",
    profile_desc_balanced: "Balances smooth visuals with responsive input.",
    profile_desc_high_quality: "Prioritizes steady video and audio for movies or music.",
    setting_reset_defaults: "Restore default settings",
    btn_reset: "Reset",
    about_subtitle: "Control your iPhone from your PC",

    section_files_media: "FILES & PHOTOS",
    transfer_downloading: "Downloading to PC...",
    transfer_uploading: "Sending to iPhone...",
    transfer_preparing: "Preparing...",
    transfer_cancelled_badge: "Cancelled",
    transfer_done_badge: "Done",
    btn_open_folder: "Open Folder",
    files_loading: "Loading photos and files from iPhone...",
    files_empty_title: "Transfer Photos & Files Directly",
    files_empty_desc: "Export original uncompressed photos/videos and share files over USB or Wi-Fi.",
    btn_load_list: "Load Files",
    files_save_to: "Save to:",
    files_subtab_mirra_dir: "Mirra Folder",
    btn_deselect_all: "Clear",
    btn_select_all: "Select All",
    btn_backup_new_photos: "Backup New Photos",
    tooltip_backup_new_photos:
        "Export all new original photos & videos while automatically skipping duplicates",
    files_no_media_in_filter: "No photos or videos in this view",
    files_saved_badge: "Saved",
    files_grid_tip_hint: "\nClick to preview · Click top-left to select",
    files_click_to_preview: "Click to preview",
    preview_open_with_windows: "Open with Windows app",
    preview_video_note:
        "Thumbnail preview from the original video. Click Open External to play full video on Windows.",
    preview_photo_note:
        "Quick preview from iPhone. Click Download to save the 100% uncompressed original.",
    btn_download: "Download",
    preview_opening: "Opening...",
    btn_open_external: "Open External",
    tooltip_open_external: "Open the original file with Windows Photos / Media Player",
    files_no_shareable_apps_title: "No file-sharing app found on iPhone",
    files_no_shareable_apps_desc:
        "Install a free file-sharing app such as VLC or Documents from the App Store to transfer files both ways right inside the iPhone Files app.",
    files_mirra_folder_title: "Mirra Folder on iPhone",
    files_mirra_folder_desc:
        "iOS requires computers to store files inside an app folder so you can browse them directly in the iPhone Files app.",
    btn_hide_options: "Hide options",
    btn_change_location: "Change location",
    tooltip_change_location: "Switch the host app for the Mirra folder or view its root",
    files_open_on_iphone: "Open on iPhone:",
    files_located_in: "Stored in:",
    btn_view_root: "View Root",
    btn_go_mirra: "Go to Mirra",
    btn_set_default: "Set Default",
    btn_back: "Back",
    btn_send_files: "Send Files",
    btn_new_folder: "New Folder",
    files_folder_name_label: "Folder name:",
    files_folder_name_hint: "Example: Mirra",
    btn_create: "Create",
    files_loading_dir: "Loading folder...",
    files_dir_empty_hint: "Folder is empty — click Send Files or drag & drop files from Windows here",
    badge_default: "Default",
    btn_confirm_delete: "Confirm Delete",
    btn_delete: "Delete",
    tooltip_set_default_dir: "Set this folder as the default destination for drag & drop from PC",
    btn_download_short: "Save",
    ios_files_root_prefix: "Files › On My iPhone",

    busy_connecting_iphone: "Connecting to iPhone...",
    busy_activating_iphone: "Enabling iPhone connection...",
    busy_trust_iphone: "Tap Trust on your iPhone...",
    busy_revealing_dev_mode: "Showing Developer Mode...",
    toast_no_shareable_app_drop:
        "No file-sharing app found on iPhone (install VLC or Documents from the App Store to receive dropped files).",
    toast_preview_decode_failed:
        "Could not decode preview — click \"Open External\" to view in Windows.",
    toast_disconnected: "Disconnected from iPhone",
    toast_retrying_wifi: "Retrying Wi-Fi connection...",
    toast_no_frame_yet: "No video frame yet",
    toast_pin_on: "Always on top enabled",
    toast_pin_off: "Always on top disabled",
    toast_settings_saved: "Settings saved",
    toast_defaults_restored: "Default settings restored",
    dialog_pick_export_folder: "Choose folder to save iPhone photos & files",
    dialog_pick_upload_files: "Choose files to send to iPhone",
    toast_default_root_set: "Root folder set as default drop destination",
    toast_deleted_item: "Deleted selected item",
    toast_cancelling_transfer: "Cancelling transfer...",
    toast_auto_reconnected: "Automatically reconnected to iPhone",
    toast_waiting_airplay: "Waiting for AirPlay — choose 'Mirra' on iPhone",
    toast_connected_iphone: "Connected to iPhone",
    toast_files_load_failed: "Could not load file list",
    toast_transfer_cancelled: "Transfer cancelled",
    toast_export_folder_changed: "Export folder updated",
    error_file_bridge_disabled: "File transfer is not enabled in this build.",
    error_preview_disabled: "File preview is not enabled in this build.",
    error_open_external_disabled: "External file open is not enabled in this build.",
};

#[inline]
pub const fn strings(lang: ResolvedLanguage) -> &'static Strings {
    match lang {
        ResolvedLanguage::Vi => &VI,
        ResolvedLanguage::En => &EN,
    }
}

pub fn fmt_doctor_need_fix(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Cần sửa ({count})"),
        ResolvedLanguage::En => format!("Action ({count})"),
    }
}

pub fn fmt_doctor_warn(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Lưu ý ({count})"),
        ResolvedLanguage::En => format!("Notice ({count})"),
    }
}

pub fn fmt_transfer_progress(
    lang: ResolvedLanguage,
    done: usize,
    total: usize,
    speed: &str,
) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("{done}/{total} tệp · {speed}"),
        ResolvedLanguage::En => format!("{done}/{total} files · {speed}"),
    }
}

pub fn fmt_download_summary(
    lang: ResolvedLanguage,
    transferred: usize,
    size: &str,
    skipped: usize,
) -> String {
    match (lang, skipped > 0) {
        (ResolvedLanguage::Vi, true) => {
            format!("Đã tải {transferred} tệp ({size}) · bỏ qua {skipped} trùng")
        }
        (ResolvedLanguage::Vi, false) => format!("Đã tải {transferred} tệp ({size})"),
        (ResolvedLanguage::En, true) => {
            format!("Downloaded {transferred} files ({size}) · skipped {skipped} existing")
        }
        (ResolvedLanguage::En, false) => format!("Downloaded {transferred} files ({size})"),
    }
}

pub fn fmt_upload_summary(lang: ResolvedLanguage, transferred: usize, dest: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã gửi {transferred} tệp → {dest}"),
        ResolvedLanguage::En => format!("Sent {transferred} files → {dest}"),
    }
}

pub fn fmt_storage_line(lang: ResolvedLanguage, used: &str, total: &str, free: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã dùng {used} / {total} · Trống {free}"),
        ResolvedLanguage::En => format!("Used {used} / {total} · Free {free}"),
    }
}

pub fn fmt_media_subtab(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Ảnh & Video ({count})"),
        ResolvedLanguage::En => format!("Photos & Videos ({count})"),
    }
}

pub fn fmt_download_selected(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Tải đã chọn ({count})"),
        ResolvedLanguage::En => format!("Download ({count})"),
    }
}

pub fn fmt_root_folder(lang: ResolvedLanguage, app_name: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Thư mục gốc ({app_name})"),
        ResolvedLanguage::En => format!("Root folder ({app_name})"),
    }
}

pub fn fmt_sending_files(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đang gửi {count} tệp sang iPhone..."),
        ResolvedLanguage::En => format!("Sending {count} files to iPhone..."),
    }
}

pub fn fmt_saved_screenshot(lang: ResolvedLanguage, file: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã lưu: {file}"),
        ResolvedLanguage::En => format!("Saved: {file}"),
    }
}

pub fn fmt_rotated(lang: ResolvedLanguage, orient_label: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã xoay: {orient_label}"),
        ResolvedLanguage::En => format!("Rotated: {orient_label}"),
    }
}

pub fn fmt_audio_devices_found(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Tìm thấy {count} thiết bị phát âm thanh"),
        ResolvedLanguage::En => format!("Found {count} audio output devices"),
    }
}

pub fn fmt_file_transport_mode(lang: ResolvedLanguage, mode_label: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Chế độ kết nối tệp: {mode_label}"),
        ResolvedLanguage::En => format!("File transfer mode: {mode_label}"),
    }
}

pub fn fmt_default_dir_set(lang: ResolvedLanguage, short_dir: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã đặt \"{short_dir}\" làm nơi nhận mặc định"),
        ResolvedLanguage::En => format!("Set \"{short_dir}\" as default drop destination"),
    }
}

pub fn fmt_folder_created(lang: ResolvedLanguage, folder_name: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã tạo thư mục \"{folder_name}\""),
        ResolvedLanguage::En => format!("Created folder \"{folder_name}\""),
    }
}

pub fn fmt_downloaded_toast(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đã tải {count} tệp về máy tính"),
        ResolvedLanguage::En => format!("Downloaded {count} files to PC"),
    }
}

pub fn fmt_fixing_action(lang: ResolvedLanguage, desc: &str) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("Đang sửa: {desc}..."),
        ResolvedLanguage::En => format!("Fixing: {desc}..."),
    }
}

pub fn fmt_action_failed(
    lang: ResolvedLanguage,
    prefix_vi: &str,
    prefix_en: &str,
    err: &str,
) -> String {
    match lang {
        ResolvedLanguage::Vi => format!("{prefix_vi}: {err}"),
        ResolvedLanguage::En => format!("{prefix_en}: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_tables_are_distinct_and_non_empty() {
        let vi = strings(ResolvedLanguage::Vi);
        let en = strings(ResolvedLanguage::En);
        assert_ne!(vi.tab_settings, en.tab_settings);
        assert_ne!(vi.setting_language, en.setting_language);
        assert!(!vi.btn_backup_new_photos.is_empty());
        assert!(!en.btn_backup_new_photos.is_empty());
        assert!(fmt_storage_line(ResolvedLanguage::En, "1 GB", "2 GB", "1 GB").contains("Free"));
        assert!(fmt_storage_line(ResolvedLanguage::Vi, "1 GB", "2 GB", "1 GB").contains("Trống"));
    }
}
