//! The start screen: one Connect button, then only what is still missing on the iPhone.

use super::devices::{draw_connect_error, draw_live_controls};
use super::phone_card::draw_phone_card;
use super::update::draw_update_card;
use crate::hub::model::{HubMirrorRequest, HubTab, TouchLink, UiIntent, WirelessLink};
use crate::ios_ui::{
    glass_card_full, ios_button, ios_hairline, paint_icon, paint_iphone_hero_widget,
    IosButtonStyle, IosIcon, IosPalette,
};
use egui::{Color32, RichText, Sense, Vec2};
use mirra_core::update::Update;
use mirra_core::{AirPlayLink, MirraConfig, ResolvedLanguage};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_home_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    link: Option<&WirelessLink>,
    is_busy: bool,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    live_snap: Option<&mirra_core::TelemetrySnapshot>,
    recovery_note: Option<&str>,
    connect_error: Option<&mirra_core::LocalizedError>,
    can_retry_wifi: bool,
    (update, installs_itself): (&Update, bool),
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let is_open = phone_live.is_some();
    // A cable session has no link and only appears once it runs.
    let is_ready = is_open && link.is_none_or(WirelessLink::is_complete);
    let has_picture = is_open && link.is_none_or(|l| l.picture == AirPlayLink::Live);

    draw_update_card(ui, pal, lang, update, installs_itself, intents);
    if let Some(link) = link.filter(|_| is_ready) {
        draw_phone_card(ui, pal, lang, link, live_snap, is_busy, intents);
    } else {
        draw_headline(ui, pal, lang, link, is_open, is_ready, is_busy, intents);
    }

    if let Some(error) = connect_error.filter(|_| !is_open) {
        draw_connect_error(ui, pal, lang, error, intents);
    }

    if let Some(link) = link.filter(|_| !is_ready) {
        draw_steps(ui, pal, lang, link, intents);
        ui.add_space(12.0);
    }
    if has_picture {
        draw_live_controls(
            ui,
            pal,
            lang,
            phone_live,
            live_snap,
            recovery_note,
            can_retry_wifi,
            config,
            intents,
        );
        ui.add_space(8.0);
        hint(
            ui,
            pal,
            lang.pick(
                "Esc: màn hình chính   ·   Ctrl+Space: đổi bàn phím   ·   Ctrl + và Ctrl −: đổi cỡ",
                "Esc: Home   ·   Ctrl+Space: next keyboard   ·   Ctrl + and Ctrl −: resize",
            ),
        );
    }

    if !is_open {
        if config.show_guide {
            draw_guide(ui, pal, lang);
            ui.add_space(8.0);
        }
        ui.vertical_centered(|ui| {
            let text = if config.show_guide {
                lang.pick("Ẩn hướng dẫn", "Hide the guide")
            } else {
                lang.pick("Hướng dẫn lần đầu dùng", "First-time guide")
            };
            if ios_button(ui, text, None, IosButtonStyle::Subtle, None, 26.0, pal).clicked() {
                config.show_guide = !config.show_guide;
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_headline(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    link: Option<&WirelessLink>,
    is_open: bool,
    is_ready: bool,
    is_busy: bool,
    intents: &mut Vec<UiIntent>,
) {
    ui.vertical_centered(|ui| {
        ui.add_space(if is_open { 0.0 } else { 26.0 });
        let height = if is_open { 62.0 } else { 118.0 };
        let has_picture = is_open && link.is_none_or(|l| l.picture == AirPlayLink::Live);
        paint_iphone_hero_widget(ui, Vec2::new(height * 0.5, height), has_picture);
        ui.add_space(if is_open { 6.0 } else { 12.0 });
        let (title, subtitle) = headline(lang, link, is_open, is_ready);
        ui.label(
            RichText::new(title)
                .size(19.0)
                .strong()
                .color(pal.text_primary),
        );
        ui.add_space(2.0);
        ui.label(RichText::new(subtitle).size(12.8).color(pal.text_secondary));
        ui.add_space(if is_open { 10.0 } else { 16.0 });
        ui.add_enabled_ui(!is_busy, |ui| {
            let (text, icon, style, intent) = if is_open {
                (
                    lang.pick("Ngắt kết nối", "Disconnect"),
                    IosIcon::Disconnect,
                    IosButtonStyle::Destructive,
                    UiIntent::StopMirror,
                )
            } else {
                (
                    if is_busy {
                        lang.pick("Đang mở…", "Opening…")
                    } else {
                        lang.pick("Kết nối", "Connect")
                    },
                    IosIcon::Phone,
                    IosButtonStyle::Primary,
                    UiIntent::StartMirror(HubMirrorRequest::AirPlay),
                )
            };
            if ios_button(ui, text, Some(icon), style, Some(240.0), 46.0, pal).clicked() {
                intents.push(intent);
            }
        });
        ui.add_space(6.0);
        let share = lang.pick("Gửi, nhận file", "Send and receive files");
        let icon = Some(IosIcon::Upload);
        if ios_button(ui, share, icon, IosButtonStyle::Subtle, None, 28.0, pal).clicked() {
            intents.push(UiIntent::OpenTab(HubTab::Share));
        }
        ui.add_space(if is_open { 8.0 } else { 12.0 });
    });
}

fn headline(
    lang: ResolvedLanguage,
    link: Option<&WirelessLink>,
    is_open: bool,
    is_ready: bool,
) -> (&'static str, &'static str) {
    if !is_open {
        return (
            lang.pick("Điều khiển iPhone từ máy tính", "Your iPhone on this PC"),
            lang.pick("Không cần cáp", "No cable needed"),
        );
    }
    if is_ready {
        return (
            lang.pick("iPhone đã kết nối", "iPhone connected"),
            lang.pick(
                "Dùng chuột và bàn phím trong cửa sổ iPhone",
                "Use mouse and keyboard in the iPhone window",
            ),
        );
    }
    match link.map(|l| l.picture) {
        Some(AirPlayLink::Lost) => (
            lang.pick("Đã mất hình từ iPhone", "The iPhone stopped mirroring"),
            lang.pick(
                "Chọn lại Mirra trên iPhone",
                "Choose Mirra on the iPhone again",
            ),
        ),
        Some(AirPlayLink::Live) => (
            lang.pick("Đã có hình iPhone", "The picture is here"),
            lang.pick("Chưa chạm và gõ được", "Touch and typing are not ready yet"),
        ),
        _ => (
            lang.pick("Đang chờ iPhone", "Waiting for the iPhone"),
            lang.pick("Làm nốt các bước dưới đây", "Finish the steps below"),
        ),
    }
}

fn draw_steps(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    link: &WirelessLink,
    intents: &mut Vec<UiIntent>,
) {
    glass_card_full(ui, pal, |ui| {
        let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
        let (state, body) = match link.touch {
            TouchLink::Ready => (Step::Done, String::new()),
            TouchLink::Waiting => {
                (
                    Step::Waiting,
                    match lang {
                        ResolvedLanguage::Vi => {
                            format!("Trên iPhone: Cài đặt > Bluetooth > chọn {pc}. Máy đã ghép thì tự nối.")
                        }
                        ResolvedLanguage::En => {
                            format!("On the iPhone: Settings > Bluetooth > {pc}. A paired iPhone connects by itself.")
                        }
                    },
                )
            }
            TouchLink::Unavailable => (
                Step::Failed,
                lang.pick(
                    "Bluetooth của máy tính chưa dùng được. Hãy bật Bluetooth rồi bấm Thử lại.",
                    "Bluetooth on this PC is not available. Turn it on, then try again.",
                )
                .into(),
            ),
        };
        let title = lang.pick("Chạm và gõ phím", "Touch and typing");
        draw_step(ui, pal, state, title, &body);
        if link.touch == TouchLink::Unavailable {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(30.0);
                let retry = lang.pick("Thử lại", "Try again");
                if ios_button(ui, retry, None, IosButtonStyle::Primary, None, 28.0, pal).clicked() {
                    intents.push(UiIntent::StartMirror(HubMirrorRequest::AirPlay));
                }
                let open = lang.pick("Mở cài đặt Bluetooth", "Open Bluetooth settings");
                if ios_button(ui, open, None, IosButtonStyle::Secondary, None, 28.0, pal).clicked()
                {
                    intents.push(UiIntent::OpenBluetoothSettings);
                }
            });
        }
        ios_hairline(ui, pal, 30.0);

        let title = lang.pick("Hình và tiếng", "Picture and sound");
        if link.picture == AirPlayLink::Live {
            draw_step(ui, pal, Step::Done, title, "");
        } else if let Some(pin) = &link.pin {
            let body = lang.pick(
                "Nhập mã này trên iPhone. Mỗi iPhone chỉ nhập một lần.",
                "Enter this code on the iPhone. Only once for each iPhone.",
            );
            draw_step(ui, pal, Step::Waiting, title, body);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(pin)
                        .size(44.0)
                        .strong()
                        .color(pal.accent_text),
                );
            });
        } else {
            let name = &link.receiver_name;
            let body = match lang {
                ResolvedLanguage::Vi => format!(
                    "Trên iPhone: vuốt từ góc trên bên phải xuống, bấm Phản chiếu màn hình, chọn {name}."
                ),
                ResolvedLanguage::En => format!(
                    "On the iPhone: swipe down from the top right corner, tap Screen Mirroring, choose {name}."
                ),
            };
            draw_step(ui, pal, Step::Waiting, title, &body);
        }
    });
}

#[derive(Clone, Copy)]
enum Step {
    Done,
    Waiting,
    Failed,
}

fn draw_step(ui: &mut egui::Ui, pal: IosPalette, step: Step, title: &str, body: &str) {
    let (icon, color) = match step {
        Step::Done => (Some(IosIcon::Check), pal.green),
        Step::Waiting => (None, pal.amber),
        Step::Failed => (Some(IosIcon::Close), pal.red),
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
        match icon {
            Some(icon) => {
                ui.painter().circle_filled(rect.center(), 10.0, color);
                paint_icon(ui.painter(), rect.shrink(4.0), icon, Color32::WHITE);
            }
            None => {
                ui.painter()
                    .circle_stroke(rect.center(), 8.5, egui::Stroke::new(2.0_f32, color));
            }
        }
        ui.vertical(|ui| {
            ui.label(
                RichText::new(title)
                    .size(14.0)
                    .strong()
                    .color(pal.text_primary),
            );
            if !body.is_empty() {
                ui.label(RichText::new(body).size(12.6).color(pal.text_secondary));
            }
        });
    });
}

fn draw_guide(ui: &mut egui::Ui, pal: IosPalette, lang: ResolvedLanguage) {
    let steps = match lang {
        ResolvedLanguage::Vi => [
            "Cho iPhone và máy tính vào cùng một mạng Wi-Fi, bật Bluetooth trên cả hai.",
            "Trên iPhone: Cài đặt > Trợ năng > Thu phóng, bật lên. Không cần phóng to.",
            "Bấm Kết nối. Mirra sẽ chỉ tiếp các bước còn lại.",
        ],
        ResolvedLanguage::En => [
            "Put the iPhone and this PC on the same Wi-Fi and turn on Bluetooth on both.",
            "On the iPhone: Settings > Accessibility > Zoom, turn it on. No need to zoom in.",
            "Click Connect. Mirra shows the remaining steps.",
        ],
    };
    glass_card_full(ui, pal, |ui| {
        ui.label(
            RichText::new(lang.pick("Lần đầu dùng", "First time"))
                .size(14.0)
                .strong()
                .color(pal.text_primary),
        );
        for (i, step) in steps.iter().enumerate() {
            ui.add_space(7.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(
                    RichText::new(format!("{}", i + 1))
                        .size(12.8)
                        .strong()
                        .color(pal.accent_text),
                );
                ui.vertical(|ui| {
                    ui.label(RichText::new(*step).size(12.8).color(pal.text_secondary));
                });
            });
        }
    });
}

fn hint(ui: &mut egui::Ui, pal: IosPalette, text: &str) {
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).size(11.4).color(pal.text_tertiary));
    });
}
