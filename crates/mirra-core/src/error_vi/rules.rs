use super::{ErrorAction, LocalizedError};

pub(super) struct ErrorRule {
    pub(super) any_of: &'static [&'static str],
    pub(super) exclude_any: &'static [&'static str],
    pub(super) extra: Option<fn(trimmed: &str, lower: &str) -> bool>,
    pub(super) code: &'static str,
    pub(super) short_title: &'static str,
    pub(super) short_title_en: &'static str,
    pub(super) message_vi: &'static str,
    pub(super) message_en: &'static str,
    pub(super) action: ErrorAction,
}

impl ErrorRule {
    pub(super) fn matches(&self, trimmed: &str, lower: &str) -> bool {
        if self.exclude_any.iter().any(|needle| lower.contains(needle)) {
            return false;
        }
        self.any_of.iter().any(|needle| lower.contains(needle))
            || self.extra.is_some_and(|pred| pred(trimmed, lower))
    }

    pub(super) fn to_localized(&self) -> LocalizedError {
        LocalizedError {
            code: self.code,
            short_title: self.short_title,
            short_title_en: self.short_title_en,
            message_vi: self.message_vi.to_string(),
            message_en: self.message_en.to_string(),
            action: self.action,
        }
    }
}

fn match_call_in_progress_9022(trimmed: &str, lower: &str) -> bool {
    trimmed.contains("Integer(9022)") || (lower.contains("coredevice") && trimmed.contains("9022"))
}

fn match_hevc_codec_issue(_trimmed: &str, lower: &str) -> bool {
    lower.contains("hevc")
        && [
            "codec_absent",
            "capability:",
            "preflight:",
            "no compatible",
            "mft",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Ordered priority table for bilingual error localization (first match wins).
pub(super) const ERROR_RULES: &[ErrorRule] = &[
    ErrorRule {
        any_of: &["airplay port"],
        exclude_any: &[],
        extra: None,
        code: "AIRPLAY-PORT",
        short_title: "Một chương trình khác đang nhận AirPlay",
        short_title_en: "Another program receives AirPlay",
        message_vi: "Có một cửa sổ Mirra hoặc chương trình AirPlay khác đang chạy. Hãy đóng nó rồi bấm Kết nối lại.",
        message_en: "Another Mirra window or AirPlay program is running. Close it, then connect again.",
        action: ErrorAction::None,
    },
    // 1. iPhone busy: active phone / VoIP call (CoreDeviceError 9022)
    ErrorRule {
        any_of: &["call_in_progress", "phone or voip call", "cuộc gọi"],
        exclude_any: &[],
        extra: Some(match_call_in_progress_9022),
        code: "CD-9022",
        short_title: "iPhone đang có cuộc gọi / VoIP",
        short_title_en: "iPhone has an active call / VoIP",
        message_vi: "iOS chặn chiếu CoreDevice khi đang có cuộc gọi hoặc app VoIP (Zalo, Messenger, Discord, FaceTime...) giữ micro/CallKit. Hãy kết thúc cuộc gọi rồi bấm Kết nối lại, hoặc dùng Chỉ xem (AirPlay).",
        message_en: "iOS blocks CoreDevice mirroring while a phone or VoIP call (FaceTime, Messenger, Discord, Zalo...) holds CallKit/mic. End the call and reconnect, or use View Only (AirPlay).",
        action: ErrorAction::OpenAirPlay,
    },
    // 2. iPhone locked / passcode required
    ErrorRule {
        any_of: &[
            "device_busy:locked",
            "device is locked",
            "unlock the device",
            "passwordprotected",
            "passcode",
            "màn hình iphone đang khóa",
        ],
        exclude_any: &[],
        extra: None,
        code: "CD-LOCK",
        short_title: "Màn hình iPhone đang khóa",
        short_title_en: "iPhone screen is locked",
        message_vi: "Hãy mở khóa màn hình iPhone (nhập mật mã/Face ID) rồi bấm Kết nối lại.",
        message_en: "Unlock your iPhone (passcode or Face ID) and click Reconnect.",
        action: ErrorAction::None,
    },
    // 3. USB Trust / Pairing dialog pending or rejected
    ErrorRule {
        any_of: &[
            "pairingdialogresponsepending",
            "userdeniedpairing",
            "invalidhostid",
            "not paired",
            "untrusted",
            "trust this computer",
        ],
        exclude_any: &[],
        extra: None,
        code: "PAIR-01",
        short_title: "Chưa bấm Tin cậy trên iPhone",
        short_title_en: "Trust This Computer not accepted",
        message_vi: "Hãy mở khóa iPhone, chọn 'Tin cậy máy tính này' khi hộp thoại xuất hiện (hoặc rút cắm lại cáp USB) rồi quét lại.",
        message_en: "Unlock your iPhone, tap 'Trust This Computer' when prompted (or replug the USB cable), then rescan.",
        action: ErrorAction::RescanDevices,
    },
    // 4. Developer Mode disabled (AMFI)
    ErrorRule {
        any_of: &[
            "developer mode",
            "chế độ nhà phát triển",
            "gui::dev_mode",
            "devmode",
        ],
        exclude_any: &[],
        extra: None,
        code: "DEV-01",
        short_title: "Chưa bật Chế độ nhà phát triển",
        short_title_en: "Developer Mode is disabled",
        message_vi: "Điều khiển chuột/phím cần bật Chế độ nhà phát triển trên iPhone (Cài đặt → Quyền riêng tư & Bảo mật → Chế độ nhà phát triển). Nếu bị ẩn hãy bấm 'Hiện trên iPhone', hoặc dùng Chỉ xem (AirPlay).",
        message_en: "Mouse & keyboard control requires Developer Mode on iPhone (Settings → Privacy & Security → Developer Mode). Click 'Show on iPhone' if hidden, or use View Only (AirPlay).",
        action: ErrorAction::RevealDeveloperMode,
    },
    // 5. Developer Disk Image (DDI) missing / mount failure
    ErrorRule {
        any_of: &[
            "ddi",
            "developer disk image",
            "personalizedimage",
            "imagemounter",
            "cryptex",
        ],
        exclude_any: &[],
        extra: None,
        code: "DDI-01",
        short_title: "Lỗi Developer Disk Image (DDI)",
        short_title_en: "Developer Disk Image (DDI) error",
        message_vi: "Chưa mount được Developer Disk Image cho phiên bản iOS này. Hãy đặt biến MIRRA_DDI_LOCAL_DIR tới thư mục chứa bản của bạn, mở khóa iPhone qua cáp USB rồi thử lại.",
        message_en: "Failed to mount the Developer Disk Image for this iOS version. Set MIRRA_DDI_LOCAL_DIR to the folder with your own copy, unlock your iPhone over USB, and try again.",
        action: ErrorAction::MountDdi,
    },
    // 6. Media Foundation missing (Windows N / mfplat.dll)
    ErrorRule {
        any_of: &[
            "mfplat",
            "mediafoundationplatform",
            "media foundation",
            "media feature pack",
            "mfstartup",
        ],
        exclude_any: &[],
        extra: None,
        code: "WMF-01",
        short_title: "Windows thiếu Media Foundation",
        short_title_en: "Windows Media Foundation missing",
        message_vi: "Máy Windows này chưa có Windows Media Foundation (mfplat.dll). Trên Windows N, hãy cài 'Media Feature Pack' trong Optional Features rồi khởi động lại máy.",
        message_en: "Windows Media Foundation (mfplat.dll) is unavailable. On Windows N editions, install 'Media Feature Pack' in Optional Features and restart your PC.",
        action: ErrorAction::OpenDoctor,
    },
    // 7. HEVC codec missing / init failed
    ErrorRule {
        any_of: &["decoderhevc", "hevc video extensions", "codec_absent"],
        exclude_any: &[],
        extra: Some(match_hevc_codec_issue),
        code: "HEVC-01",
        short_title: "Thiếu bộ giải mã HEVC",
        short_title_en: "HEVC decoder missing",
        message_vi: "Không tải được bộ giải mã HEVC. Hãy kiểm tra tệp mirra_ffmpeg.dll nằm cạnh chương trình (cài lại nếu mất), hoặc dùng tạm Chỉ xem (AirPlay).",
        message_en: "The HEVC decoder could not be loaded. Check that mirra_ffmpeg.dll is next to the app (reinstall if it is missing), or use View Only (AirPlay).",
        action: ErrorAction::OpenAirPlay,
    },
    // 8. H.264 / WMF MFT initialization or decode failure
    ErrorRule {
        any_of: &[
            "decoderh264",
            "async_only_unsupported",
            "mft_candidate_init_failed",
            "mft_enum_failed",
            "wmf_decode_failed",
            "mft processinput",
        ],
        exclude_any: &[],
        extra: None,
        code: "WMF-02",
        short_title: "Lỗi bộ giải mã video Windows",
        short_title_en: "Windows video decoder error",
        message_vi: "Khởi tạo hoặc giải mã video qua Windows Media Foundation thất bại. Hãy mở Chẩn đoán (Doctor) để kiểm tra driver GPU và bộ giải mã H.264/HEVC.",
        message_en: "Video decoding via Windows Media Foundation failed. Open Diagnostics to verify your GPU driver and H.264/HEVC decoders.",
        action: ErrorAction::OpenDoctor,
    },
    // 9. Invalid NV12 frame geometry
    ErrorRule {
        any_of: &["invalid_nv12_geometry", "annex-b input buffer"],
        exclude_any: &[],
        extra: None,
        code: "VID-01",
        short_title: "Dữ liệu khung hình NV12 không hợp lệ",
        short_title_en: "Invalid NV12 video frame geometry",
        message_vi: "Bộ giải mã trả về kích thước khung hình NV12 bất thường. Hãy ngắt và kết nối lại phiên chiếu.",
        message_en: "The decoder returned unexpected NV12 frame dimensions. Disconnect and reconnect your mirroring session.",
        action: ErrorAction::OpenDoctor,
    },
    // 10. GPU / wgpu / window creation failure
    ErrorRule {
        any_of: &[
            "gpurenderer",
            "no suitable gpu",
            "surface error",
            "create phone window",
            "lỗi cửa sổ gpu",
            "window/gpu error",
            "wgpu",
        ],
        exclude_any: &[],
        extra: None,
        code: "GPU-01",
        short_title: "Không khởi tạo được GPU hiển thị",
        short_title_en: "Unable to initialize display GPU",
        message_vi: "Không mở được bộ kết xuất đồ họa DX12/Vulkan. Hãy cập nhật driver card màn hình rồi kiểm tra lại trong tab Chẩn đoán.",
        message_en: "Failed to initialize the DX12/Vulkan renderer. Update your graphics driver and check Diagnostics.",
        action: ErrorAction::OpenDoctor,
    },
    // 10b. Device not found (check BEFORE generic usbmuxd rule, while letting Wi-Fi mDNS errors map to WIFI-02)
    ErrorRule {
        any_of: &[
            "no usb iphone",
            "no iphone detected",
            "ios device not found",
            "không tìm thấy iphone",
            "no ios devices",
        ],
        exclude_any: &["_remotepairing", "trên wi-fi"],
        extra: None,
        code: "DEV-02",
        short_title: "Không tìm thấy iPhone",
        short_title_en: "No iPhone detected",
        message_vi: "Chưa phát hiện iPhone qua cáp USB hoặc Wi-Fi. Hãy cắm cáp USB (bấm Tin cậy) hoặc đảm bảo iPhone mở sáng trên cùng mạng Wi-Fi rồi bấm Quét lại.",
        message_en: "No iPhone was detected over USB or Wi-Fi. Plug in your USB cable (tap Trust) or wake your iPhone on the same Wi-Fi network, then click Rescan.",
        action: ErrorAction::RescanDevices,
    },
    // 11. usbmuxd / Apple Mobile Device Service unreachable
    ErrorRule {
        any_of: &["usbmuxd", "127.0.0.1:27015", "applemobiledevice"],
        exclude_any: &[],
        extra: None,
        code: "USB-01",
        short_title: "Dịch vụ USB Apple chưa chạy",
        short_title_en: "Apple USB service not running",
        message_vi: "Không kết nối được usbmuxd (Apple Devices / iTunes). Hãy mở Apple Devices trên Windows hoặc kiểm tra trong tab Chẩn đoán.",
        message_en: "Cannot reach usbmuxd (Apple Devices / iTunes). Open the Apple Devices app on Windows or check Diagnostics.",
        action: ErrorAction::OpenDoctor,
    },
    // 12. Wi-Fi pairing missing
    ErrorRule {
        any_of: &[
            "chưa có khóa ghép đôi wi-fi",
            "chưa ghép đôi wi-fi",
            "no saved wireless",
            "wifi-pair",
        ],
        exclude_any: &[],
        extra: None,
        code: "WIFI-01",
        short_title: "Chưa ghép đôi Wi-Fi không dây",
        short_title_en: "Wi-Fi pairing not set up",
        message_vi: "Cắm cáp USB 1 lần duy nhất rồi bấm 'Ghép Wi-Fi' để lưu khóa kết nối không dây cho iPhone này.",
        message_en: "Connect via USB once and click 'Pair Wi-Fi' to save wireless pairing credentials for this iPhone.",
        action: ErrorAction::WifiPair,
    },
    // 13. Wi-Fi pairing revoked / expired / rejected / TLS-PSK auth failure
    ErrorRule {
        any_of: &[
            "wifi_pairing_revoked",
            "pairverifyfailed",
            "pairingrejected",
            "pair verification rejected",
            "validate_pairing",
            "khóa ghép wi-fi hết hạn",
            "hủy ghép đôi wi-fi",
            "tls-psk",
            "authentication failed",
            "handshake failed",
        ],
        exclude_any: &[],
        extra: None,
        code: "WIFI-03",
        short_title: "iPhone đã hủy ghép đôi Wi-Fi",
        short_title_en: "Wi-Fi pairing revoked on iPhone",
        message_vi: "Khóa ghép đôi Wi-Fi đã bị hủy hoặc hết hạn trên iPhone. Hãy cắm cáp USB, mở khóa iPhone rồi bấm 'Ghép Wi-Fi' lại 1 lần.",
        message_en: "Your saved Wi-Fi pairing expired or was revoked on iPhone. Reconnect over USB, unlock your iPhone, and click 'Pair Wi-Fi' once.",
        action: ErrorAction::WifiPair,
    },
    // 14. Wi-Fi iPhone not found on mDNS / LAN or asleep during unicast pair-verify
    ErrorRule {
        any_of: &[
            "_remotepairing",
            "không tìm thấy iphone trên wi-fi",
            "chưa thấy iphone phát wi-fi",
            "mdns",
            "wireless::",
            "device socket io failed",
        ],
        exclude_any: &[],
        extra: None,
        code: "WIFI-02",
        short_title: "Chưa thấy iPhone trên Wi-Fi",
        short_title_en: "iPhone not found on Wi-Fi",
        message_vi: "Chưa kết nối được iPhone qua Wi-Fi (màn hình iPhone có thể đang tắt/ngủ hoặc khác mạng Wi-Fi). Hãy mở sáng màn hình iPhone, đảm bảo chung mạng Wi-Fi rồi bấm Quét lại.",
        message_en: "Could not reach your iPhone over Wi-Fi (it may be asleep or on a different network). Wake your iPhone on the same Wi-Fi network and click Rescan.",
        action: ErrorAction::RescanDevices,
    },
    // 15. AirPlay receiver / port conflict
    ErrorRule {
        any_of: &["airplay", "shairplay", "rtsp"],
        exclude_any: &[],
        extra: None,
        code: "AP-01",
        short_title: "Lỗi máy chủ nhận AirPlay",
        short_title_en: "AirPlay receiver error",
        message_vi: "Không khởi chạy được dịch vụ AirPlay (cổng 7000/7100 có thể đang bị ứng dụng khác chiếm hoặc tường lửa chặn). Hãy kiểm tra trong Chẩn đoán.",
        message_en: "Failed to start the AirPlay receiver (ports 7000/7100 may be in use or blocked by Windows Firewall). Check Diagnostics.",
        action: ErrorAction::OpenDoctor,
    },
    // 16. CoreDevice RSD / Tunnel / Proxy errors
    ErrorRule {
        any_of: &["coredevice::", "rsd", "cdtunnel", "coredeviceproxy"],
        exclude_any: &[],
        extra: None,
        code: "CD-01",
        short_title: "Không mở được đường hầm CoreDevice",
        short_title_en: "Failed to open CoreDevice tunnel",
        message_vi: "Thiết lập đường hầm CoreDevice/RSD tới iPhone thất bại. Hãy mở khóa iPhone, kiểm tra cáp USB hoặc cùng mạng Wi-Fi rồi thử lại.",
        message_en: "Establishing the CoreDevice/RSD tunnel to your iPhone failed. Unlock your iPhone, verify USB or Wi-Fi connectivity, and try again.",
        action: ErrorAction::OpenDoctor,
    },
    // 17. CoreDevice DisplayService start/stream errors
    ErrorRule {
        any_of: &[
            "displayservice",
            "start_media_stream",
            "video offer",
            "audio offer",
            "bind video udp",
            "bind audio udp",
            "probestream decoded 0",
        ],
        exclude_any: &[],
        extra: None,
        code: "CD-02",
        short_title: "iPhone chưa mở luồng hiển thị",
        short_title_en: "iPhone display stream unavailable",
        message_vi: "Dịch vụ hiển thị CoreDevice trên iPhone không khởi chạy được (phiên cũ đang đóng hoặc iPhone đang bận). Hãy chờ vài giây, mở sáng màn hình iPhone rồi bấm Kết nối lại.",
        message_en: "iPhone display streaming could not start (a previous session may still be closing or the device is busy). Wait a few seconds, wake your iPhone, and reconnect.",
        action: ErrorAction::OpenAirPlay,
    },
    // 18. HID input errors
    ErrorRule {
        any_of: &[
            "universalhid",
            "indigohid",
            "coredevice hid",
            "live touch worker",
            "hid button",
        ],
        exclude_any: &[],
        extra: None,
        code: "HID-01",
        short_title: "Mất kênh điều khiển chuột/phím",
        short_title_en: "Mouse & keyboard channel lost",
        message_vi: "Không gửi được tín hiệu điều khiển HID tới iPhone. Hãy kiểm tra kết nối USB/Wi-Fi và kết nối lại phiên chiếu.",
        message_en: "Failed to send mouse/keyboard input to your iPhone. Check your USB/Wi-Fi connection and reconnect.",
        action: ErrorAction::RescanDevices,
    },
    // 19. WDA / MJPEG errors
    ErrorRule {
        any_of: &["webdriveragent", "wda", "mjpeg", "jpeg decode"],
        exclude_any: &[],
        extra: None,
        code: "WDA-01",
        short_title: "Lỗi luồng tương thích WDA/MJPEG",
        short_title_en: "WDA/MJPEG compatibility stream error",
        message_vi: "Không kết nối hoặc giải mã được từ WebDriverAgent/MJPEG. Hãy đảm bảo WDA đang chạy trên iPhone hoặc chuyển sang chế độ CoreDevice Zero-WDA.",
        message_en: "Could not connect to or decode WebDriverAgent/MJPEG. Ensure WDA is running on iPhone or switch to native CoreDevice mode.",
        action: ErrorAction::OpenDoctor,
    },
    // 20. Audio errors
    ErrorRule {
        any_of: &["cpal", "wasapi", "audio output"],
        exclude_any: &[],
        extra: None,
        code: "AUD-01",
        short_title: "Lỗi thiết bị âm thanh Windows",
        short_title_en: "Windows audio output error",
        message_vi: "Không mở được đầu ra âm thanh mặc định của Windows. Hãy kiểm tra loa/tai nghe trong cài đặt âm thanh hệ thống.",
        message_en: "Could not open the Windows audio output device. Check your speakers or headphones in Windows Sound settings.",
        action: ErrorAction::OpenDoctor,
    },
    // 21. Clipboard errors
    ErrorRule {
        any_of: &["clipboard"],
        exclude_any: &[],
        extra: None,
        code: "CLIP-01",
        short_title: "Lỗi đồng bộ Clipboard",
        short_title_en: "Clipboard sync error",
        message_vi: "Không đọc hoặc ghi được bộ nhớ tạm (Clipboard) của Windows. Hãy thử sao chép lại.",
        message_en: "Could not read from or write to the Windows clipboard. Try copying again.",
        action: ErrorAction::None,
    },
    // 22. Permission denied / admin required
    ErrorRule {
        any_of: &[
            "access is denied",
            "access_denied",
            "permissiondenied",
            "permission denied",
        ],
        exclude_any: &[],
        extra: None,
        code: "PERM-01",
        short_title: "Thiếu quyền truy cập hệ thống",
        short_title_en: "Administrator permission required",
        message_vi: "Windows từ chối quyền thực thi thao tác này. Hãy chạy Mirra với quyền Administrator hoặc xác nhận hộp thoại UAC.",
        message_en: "Windows denied permission for this action. Run Mirra as Administrator or approve the UAC prompt.",
        action: ErrorAction::OpenDoctor,
    },
    // 23. Network / Timeout / Connection reset
    ErrorRule {
        any_of: &[
            "timed out",
            "timeout",
            "hết thời gian",
            "connection refused",
            "forcibly closed",
            "reset by peer",
            "broken pipe",
            "network unreachable",
            "host unreachable",
            "address already in use",
            "os error 100",
        ],
        exclude_any: &[],
        extra: None,
        code: "NET-01",
        short_title: "Hết thời gian hoặc đứt kết nối",
        short_title_en: "Connection timed out or dropped",
        message_vi: "Kết nối tới iPhone bị gián đoạn hoặc quá thời gian chờ. Hãy kiểm tra màn hình iPhone đang sáng, cùng Wi-Fi hoặc cáp USB ổn định rồi thử lại.",
        message_en: "Connection to your iPhone timed out or dropped. Make sure your iPhone is awake on the same Wi-Fi or connected via USB, then retry.",
        action: ErrorAction::OpenDoctor,
    },
    // 24. File / Disk I/O errors
    ErrorRule {
        any_of: &[
            "i/o error",
            "no such file",
            "cannot find the file",
            "disk full",
            "config.json",
        ],
        exclude_any: &[],
        extra: None,
        code: "IO-01",
        short_title: "Lỗi đọc/ghi tệp trên máy tính",
        short_title_en: "PC file read/write error",
        message_vi: "Không thể đọc hoặc lưu tệp cấu hình/dữ liệu của Mirra trên ổ đĩa. Hãy kiểm tra dung lượng ổ C và quyền thư mục AppData.",
        message_en: "Could not read or write Mirra data/config on disk. Check free disk space and AppData folder permissions.",
        action: ErrorAction::None,
    },
];
