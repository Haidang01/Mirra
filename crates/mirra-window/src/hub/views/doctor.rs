use crate::hub::model::{HubDoctorSummary, UiIntent};
use crate::i18n::{fmt_doctor_need_fix, fmt_doctor_warn, strings};
use crate::ios_ui::{
    glass_card_full, ios_badge, ios_button, ios_hairline, ios_split_row, IosButtonStyle, IosIcon,
    IosPalette,
};
use egui::{Align, Layout, RichText};
use mirra_core::ResolvedLanguage;
use mirra_diagnostics::{CheckStatus, DiagnosticCheck};

pub(super) fn draw_ios_doctor_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    doctor: Option<&HubDoctorSummary>,
    doctor_running: bool,
    is_busy: bool,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(s.section_system_check)
                .size(11.2)
                .strong()
                .color(pal.text_tertiary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if doctor_running {
                ui.add(egui::Spinner::new().size(15.0).color(pal.accent_text));
            } else if ios_button(
                ui,
                s.btn_rescan,
                Some(IosIcon::Refresh),
                IosButtonStyle::Secondary,
                None,
                28.0,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::RunDoctor);
            }
        });
    });
    ui.add_space(8.0);

    let Some(doc) = doctor else {
        glass_card_full(ui, pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(s.doctor_empty_title)
                        .size(14.5)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(s.doctor_empty_desc)
                        .color(pal.text_secondary)
                        .size(12.3),
                );
                ui.add_space(12.0);
                if ios_button(
                    ui,
                    s.btn_check_now,
                    Some(IosIcon::ShieldCheck),
                    IosButtonStyle::Primary,
                    None,
                    34.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::RunDoctor);
                }
                ui.add_space(6.0);
            });
        });
        return;
    };

    // Hide optional legacy WDA runner check (E501) in GUI — Mirra connects natively without WDA.
    let visible_checks: Vec<&DiagnosticCheck> = doc
        .report
        .checks
        .iter()
        .filter(|c| c.code != "E501")
        .collect();

    let fail_count = visible_checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .count();
    let warn_count = visible_checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();

    // Clean top summary strip
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            let (badge_txt, badge_col, summary_txt) = if fail_count > 0 {
                (
                    fmt_doctor_need_fix(lang, fail_count),
                    pal.red,
                    s.doctor_summary_fail,
                )
            } else if warn_count > 0 {
                (
                    fmt_doctor_warn(lang, warn_count),
                    pal.amber,
                    s.doctor_summary_warn,
                )
            } else {
                (
                    s.doctor_badge_ready.to_string(),
                    pal.green,
                    s.doctor_summary_ok,
                )
            };
            ios_badge(ui, None, &badge_txt, badge_col);
            ui.add_space(4.0);
            ui.label(
                RichText::new(summary_txt)
                    .size(12.2)
                    .color(pal.text_secondary),
            );
        });
    });
    ui.add_space(10.0);

    glass_card_full(ui, pal, |ui| {
        let total = visible_checks.len();
        for (idx, check) in visible_checks.iter().enumerate() {
            let (lbl, col) = match check.status {
                CheckStatus::Pass => (s.doctor_status_pass, pal.green),
                CheckStatus::Warn => (s.doctor_status_warn, pal.amber),
                CheckStatus::Fail => (s.doctor_status_fail, pal.red),
                CheckStatus::Skipped => (s.doctor_status_skipped, pal.text_tertiary),
            };
            let (title, summary, hint_opt) = friendly_check_copy(check, lang);
            let fix_opt = check
                .fix_action
                .as_ref()
                .filter(|_| check.status != CheckStatus::Pass && !is_busy);

            if let Some(action) = fix_opt {
                ios_split_row(
                    ui,
                    92.0,
                    12.0,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            ios_badge(ui, None, lbl, col);
                            ui.label(
                                RichText::new(title)
                                    .strong()
                                    .size(13.2)
                                    .color(pal.text_primary),
                            );
                        });
                    },
                    |ui| {
                        if ios_button(
                            ui,
                            s.btn_fix_now,
                            None,
                            IosButtonStyle::Primary,
                            Some(88.0),
                            28.0,
                            pal,
                        )
                        .clicked()
                        {
                            intents.push(UiIntent::ApplyDoctorFix(action.clone()));
                        }
                    },
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    ios_badge(ui, None, lbl, col);
                    ui.label(
                        RichText::new(title)
                            .strong()
                            .size(13.2)
                            .color(pal.text_primary),
                    );
                });
            }
            ui.add_space(4.0);
            ui.label(RichText::new(summary).size(12.1).color(pal.text_secondary));
            if let Some(hint) = hint_opt {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("{} {hint}", s.doctor_hint_prefix))
                        .size(11.5)
                        .color(pal.text_tertiary),
                );
            }
            if idx + 1 < total {
                ios_hairline(ui, pal, 0.0);
            }
        }
    });
}

/// Translates technical `mirra-diagnostics` check items into plain, friendly bilingual copy
/// for everyday users in the Control Hub GUI (leaving `mirra doctor` CLI untouched).
fn friendly_check_copy(
    check: &DiagnosticCheck,
    lang: ResolvedLanguage,
) -> (&'static str, &'static str, Option<&'static str>) {
    match lang {
        ResolvedLanguage::Vi => friendly_check_copy_vi(check),
        ResolvedLanguage::En => friendly_check_copy_en(check),
    }
}

fn friendly_check_copy_vi(
    check: &DiagnosticCheck,
) -> (&'static str, &'static str, Option<&'static str>) {
    match check.code.as_str() {
        "E101" => (
            "Dịch vụ kết nối Apple",
            match check.status {
                CheckStatus::Pass => "Ứng dụng hỗ trợ kết nối iPhone của Apple đang chạy bình thường.",
                CheckStatus::Warn => "Chưa kiểm tra được trạng thái dịch vụ Apple trên máy.",
                _ => "Chưa bật hoặc chưa cài ứng dụng Apple Devices trên Windows.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Cài và mở ứng dụng Apple Devices từ Microsoft Store rồi cắm lại cáp."),
            },
        ),
        "E102" => (
            "Cổng kết nối cáp USB",
            match check.status {
                CheckStatus::Pass => "Kết nối cáp USB trên máy tính đã sẵn sàng.",
                _ => "Không kết nối được với cổng USB của dịch vụ Apple.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Mở lại Apple Devices hoặc bấm Sửa ngay nếu có."),
            },
        ),
        "E201" | "E202" => (
            "Nhận diện iPhone",
            match check.status {
                CheckStatus::Pass => "Đã tìm thấy iPhone và sẵn sàng kết nối.",
                CheckStatus::Warn => "Tìm thấy iPhone nhưng cần mở khóa hoặc bấm Tin cậy trên máy.",
                _ => "Chưa thấy iPhone qua cáp USB hay Wi-Fi.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Cắm cáp USB, mở khóa màn hình iPhone và chọn Tin cậy máy tính này."),
            },
        ),
        "E301" => (
            "Chế độ nhà phát triển",
            match check.status {
                CheckStatus::Pass => "Đã bật — sẵn sàng điều khiển chuột và bàn phím từ máy tính.",
                CheckStatus::Skipped => "Sẽ tự kiểm tra khi bạn cắm cáp iPhone.",
                _ => "Chưa bật trên iPhone (vẫn có thể xem màn hình qua AirPlay).",
            },
            match check.status {
                CheckStatus::Pass | CheckStatus::Skipped => None,
                _ => Some("Vào Cài đặt → Quyền riêng tư & Bảo mật → Chế độ nhà phát triển trên iPhone để bật."),
            },
        ),
        "E401" => (
            "Quyền điều khiển iPhone",
            match check.status {
                CheckStatus::Pass => "iPhone đã sẵn sàng truyền hình ảnh và nhận thao tác trực tiếp.",
                CheckStatus::Skipped => "Sẽ tự kiểm tra khi kết nối iPhone.",
                _ => "Cần kích hoạt lại quyền kết nối sau khi khởi động lại iPhone.",
            },
            match check.status {
                CheckStatus::Pass | CheckStatus::Skipped => None,
                _ => Some("Cắm cáp USB và bấm nút Kết nối hoặc Kích hoạt ở tab Thiết bị."),
            },
        ),
        "E601" => (
            "Tường lửa & tìm máy không dây",
            match check.status {
                CheckStatus::Pass => "Windows đã cho phép Mirra kết nối không dây trong mạng nội bộ.",
                _ => "Tường lửa Windows có thể đang chặn kết nối Wi-Fi hoặc AirPlay.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Bấm Sửa ngay để tự động mở quyền cho Mirra trong tường lửa Windows."),
            },
        ),
        "E701" => (
            "Mạng Wi-Fi nội bộ",
            match check.status {
                CheckStatus::Pass => "Mạng Wi-Fi nội bộ hoạt động tốt, sẵn sàng kết nối không dây.",
                _ => "Chưa thấy iPhone trong cùng mạng Wi-Fi.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Đảm bảo iPhone và máy tính đang dùng chung một mạng Wi-Fi."),
            },
        ),
        "E801" => (
            "Card đồ họa hiển thị",
            match check.status {
                CheckStatus::Pass => "Card đồ họa hỗ trợ tăng tốc hiển thị mượt mà.",
                _ => "Chưa bật được tăng tốc đồ họa trên máy tính.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Cập nhật driver card đồ họa Windows rồi kiểm tra lại."),
            },
        ),
        "E802" => (
            "Bộ giải mã hình ảnh Windows",
            match check.status {
                CheckStatus::Pass => "Windows đã sẵn sàng giải mã hình ảnh sắc nét từ iPhone.",
                CheckStatus::Warn => "Thiếu bộ giải mã HEVC đi kèm chương trình.",
                _ => "Windows đang thiếu thành phần phát video cần thiết.",
            },
            match check.status {
                CheckStatus::Pass => None,
                CheckStatus::Warn => Some("Kiểm tra tệp mirra_ffmpeg.dll nằm cạnh chương trình, hoặc cài lại chương trình."),
                _ => Some("Cài Media Feature Pack trong Cài đặt Windows rồi khởi động lại máy."),
            },
        ),
        _ => (
            "Kiểm tra hệ thống",
            match check.status {
                CheckStatus::Pass => "Hoạt động bình thường.",
                _ => "Cần kiểm tra thêm.",
            },
            None,
        ),
    }
}

fn friendly_check_copy_en(
    check: &DiagnosticCheck,
) -> (&'static str, &'static str, Option<&'static str>) {
    match check.code.as_str() {
        "E101" => (
            "Apple Connection Service",
            match check.status {
                CheckStatus::Pass => "Apple's iPhone connection service is running normally.",
                CheckStatus::Warn => "Could not verify Apple service status on this PC.",
                _ => "Apple Devices app is not installed or not running on Windows.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => {
                    Some("Install and open Apple Devices from Microsoft Store, then reconnect USB.")
                }
            },
        ),
        "E102" => (
            "USB Cable Bridge",
            match check.status {
                CheckStatus::Pass => "PC USB bridge to Apple services is ready.",
                _ => "Cannot reach Apple's local USB bridge service.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Reopen Apple Devices or click Fix Now if available."),
            },
        ),
        "E201" | "E202" => (
            "iPhone Detection",
            match check.status {
                CheckStatus::Pass => "iPhone detected and ready to connect.",
                CheckStatus::Warn => "iPhone detected, but needs unlocking or Trust confirmation.",
                _ => "No iPhone detected over USB or Wi-Fi.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Plug in USB, unlock your iPhone, and tap Trust This Computer."),
            },
        ),
        "E301" => (
            "Developer Mode",
            match check.status {
                CheckStatus::Pass => "Enabled — ready for mouse and keyboard control from PC.",
                CheckStatus::Skipped => {
                    "Will be checked automatically once iPhone is connected via USB."
                }
                _ => "Not enabled on iPhone (you can still mirror via AirPlay).",
            },
            match check.status {
                CheckStatus::Pass | CheckStatus::Skipped => None,
                _ => Some(
                    "Open Settings → Privacy & Security → Developer Mode on iPhone and turn it on.",
                ),
            },
        ),
        "E401" => (
            "iPhone Control Readiness",
            match check.status {
                CheckStatus::Pass => "iPhone is ready for direct screen streaming and control.",
                CheckStatus::Skipped => "Will be checked automatically when iPhone connects.",
                _ => "Control permission needs reactivation after restarting your iPhone.",
            },
            match check.status {
                CheckStatus::Pass | CheckStatus::Skipped => None,
                _ => Some("Connect via USB and click Connect or Enable in the Devices tab."),
            },
        ),
        "E601" => (
            "Firewall & Wireless Discovery",
            match check.status {
                CheckStatus::Pass => {
                    "Windows allows Mirra wireless connections on your local network."
                }
                _ => "Windows Firewall may be blocking Wi-Fi or AirPlay connections.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Click Fix Now to allow Mirra through Windows Firewall automatically."),
            },
        ),
        "E701" => (
            "Local Wi-Fi Network",
            match check.status {
                CheckStatus::Pass => "Local Wi-Fi is healthy and ready for wireless connections.",
                _ => "iPhone not found on the same Wi-Fi network.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Ensure your iPhone and PC are connected to the same Wi-Fi network."),
            },
        ),
        "E801" => (
            "Display Graphics (GPU)",
            match check.status {
                CheckStatus::Pass => "Hardware-accelerated display rendering is ready.",
                _ => "Hardware graphics acceleration is unavailable on this PC.",
            },
            match check.status {
                CheckStatus::Pass => None,
                _ => Some("Update your Windows graphics driver and rescan."),
            },
        ),
        "E802" => (
            "Windows Video Decoder",
            match check.status {
                CheckStatus::Pass => "Windows is ready to decode sharp video from your iPhone.",
                CheckStatus::Warn => "The bundled HEVC decoder is missing.",
                _ => "Windows is missing required video playback components.",
            },
            match check.status {
                CheckStatus::Pass => None,
                CheckStatus::Warn => {
                    Some("Check that mirra_ffmpeg.dll is next to the app, or reinstall the app.")
                }
                _ => Some("Install Media Feature Pack in Windows Settings and restart your PC."),
            },
        ),
        _ => (
            "System Check",
            match check.status {
                CheckStatus::Pass => "Operating normally.",
                _ => "Needs review.",
            },
            None,
        ),
    }
}
