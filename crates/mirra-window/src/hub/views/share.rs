//! Files over Wi-Fi: a web page on this PC that the iPhone opens. Needs no cable.

use super::files::paint_progress_bar;
use crate::hub::model::UiIntent;
use crate::ios_ui::{
    glass_card_full, ios_badge, ios_button, ios_circle_icon_button, ios_hairline, IosButtonStyle,
    IosIcon, IosPalette,
};
use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, Vec2};
use mirra_core::{format_bytes_human, MirraConfig, ResolvedLanguage, ShareView};
use qrcode::{Color, QrCode};
use std::sync::Arc;

const QR_SIZE: f32 = 164.0;
const RECEIVED_SHOWN: usize = 6;

/// `can_open_on_phone`: the iPhone is on the screen and takes touches and keys.
pub(super) fn draw_share_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    share: &ShareView,
    can_open_on_phone: bool,
    config: &MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(lang.pick("Gửi, nhận file", "Send and receive files"))
                .size(19.0)
                .strong()
                .color(pal.text_primary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if share.address.is_some() {
                let off = lang.pick("Tắt", "Turn off");
                if ios_button(ui, off, None, IosButtonStyle::Subtle, None, 26.0, pal).clicked() {
                    intents.push(UiIntent::CloseShare);
                }
            }
            if share.is_page_open {
                let open = lang.pick("iPhone đang mở trang", "Open on the iPhone");
                ios_badge(ui, Some(IosIcon::Check), open, pal.green);
            }
        });
    });
    ui.add_space(8.0);

    glass_card_full(ui, pal, |ui| match &share.address {
        Some(address) => draw_address(ui, pal, lang, address, can_open_on_phone, intents),
        None => {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                let note = lang.pick(
                    "Đang tắt. Bật lên để iPhone gửi và nhận file qua Wi-Fi.",
                    "Off. Turn it on to move files over Wi-Fi.",
                );
                ui.label(RichText::new(note).size(12.8).color(pal.text_secondary));
                ui.add_space(8.0);
                let on = lang.pick("Bật", "Turn on");
                let style = IosButtonStyle::Primary;
                if ios_button(ui, on, Some(IosIcon::Wifi), style, Some(160.0), 36.0, pal).clicked()
                {
                    intents.push(UiIntent::OpenShare);
                }
                ui.add_space(6.0);
            });
        }
    });
    ui.add_space(10.0);

    if !share.transfers.is_empty() {
        glass_card_full(ui, pal, |ui| {
            for (i, transfer) in share.transfers.iter().enumerate() {
                if i > 0 {
                    ui.add_space(8.0);
                }
                let title = if transfer.to_phone {
                    lang.pick("Đang gửi sang iPhone", "Going to the iPhone")
                } else {
                    lang.pick("Đang nhận từ iPhone", "Coming from the iPhone")
                };
                let amount = format!(
                    "{} / {}",
                    format_bytes_human(transfer.done),
                    format_bytes_human(transfer.total)
                );
                line(ui, pal, title, Some(&amount), |_| {});
                ui.label(small(&transfer.name, pal));
                ui.add_space(4.0);
                let part = transfer.done as f32 / transfer.total.max(1) as f32;
                paint_progress_bar(ui, part, pal.accent, pal);
            }
        });
        ui.add_space(10.0);
    }

    glass_card_full(ui, pal, |ui| {
        heading(ui, pal, lang.pick("Sang iPhone", "To the iPhone"), |ui| {
            let choose = lang.pick("Chọn file", "Choose files");
            let icon = Some(IosIcon::Upload);
            if ios_button(ui, choose, icon, IosButtonStyle::Primary, None, 28.0, pal).clicked() {
                intents.push(UiIntent::PickFilesToShare);
            }
        });
        if share.offered.is_empty() {
            let note = lang.pick(
                "Hoặc kéo file thả vào cửa sổ này, hay thả vào cửa sổ iPhone.",
                "Or drag files onto this window or onto the iPhone window.",
            );
            ui.label(RichText::new(note).size(12.4).color(pal.text_secondary));
        }
        for file in share.offered.iter().rev() {
            ios_hairline(ui, pal, 0.0);
            let size = format_bytes_human(file.bytes);
            line(ui, pal, &file.name, Some(&size), |ui| {
                let remove = lang.pick("Bỏ khỏi danh sách", "Take off the list");
                if ios_circle_icon_button(ui, IosIcon::Close, 22.0, pal, true, remove).clicked() {
                    intents.push(UiIntent::WithdrawFile(file.id));
                }
                if file.is_fetched {
                    let done = lang.pick("Đã tải", "Fetched");
                    ios_badge(ui, None, done, pal.green);
                }
            });
        }
    });
    ui.add_space(10.0);

    glass_card_full(ui, pal, |ui| {
        let folder = config.export_dir();
        heading(ui, pal, lang.pick("Từ iPhone", "From the iPhone"), |ui| {
            let open = lang.pick("Mở thư mục", "Open the folder");
            let icon = Some(IosIcon::FolderOpen);
            if ios_button(ui, open, icon, IosButtonStyle::Secondary, None, 28.0, pal).clicked() {
                intents.push(UiIntent::OpenExportFolder(folder.clone()));
            }
        });
        if share.received.is_empty() {
            let place = folder.display();
            let note = match lang {
                ResolvedLanguage::Vi => {
                    format!(
                        "Trên trang ở iPhone, bấm Chọn ảnh hoặc file. File được lưu vào {place}."
                    )
                }
                ResolvedLanguage::En => {
                    format!("On the iPhone's page, tap Choose photos or files. They are saved in {place}.")
                }
            };
            ui.label(RichText::new(note).size(12.4).color(pal.text_secondary));
        }
        for file in share.received.iter().take(RECEIVED_SHOWN) {
            ios_hairline(ui, pal, 0.0);
            line(
                ui,
                pal,
                &file.name,
                Some(&format_bytes_human(file.bytes)),
                |_| {},
            );
        }
        if let Some(more) = share.received.len().checked_sub(RECEIVED_SHOWN + 1) {
            let more = more + 1;
            let note = match lang {
                ResolvedLanguage::Vi => format!("và {more} file nữa trong thư mục"),
                ResolvedLanguage::En => format!("and {more} more in the folder"),
            };
            ui.label(small(&note, pal));
        }
    });
    ui.add_space(8.0);
    ui.vertical_centered(|ui| {
        let note = lang.pick(
            "Chỉ dùng trên Wi-Fi bạn tin cậy: đường truyền không mã hóa. Tự tắt sau 30 phút không dùng.",
            "Use it on Wi-Fi you trust: the connection is not encrypted. Turns off after 30 unused minutes.",
        );
        ui.label(RichText::new(note).size(11.4).color(pal.text_tertiary));
    });
}

fn draw_address(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    address: &str,
    can_open_on_phone: bool,
    intents: &mut Vec<UiIntent>,
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        paint_qr(ui, address);
        ui.vertical(|ui| {
            let title = lang.pick("Mở trang này trên iPhone", "Open this page on the iPhone");
            ui.label(RichText::new(title).size(14.0).strong().color(pal.text_primary));
            ui.add_space(4.0);
            if can_open_on_phone {
                let open = lang.pick("Mở trên iPhone", "Open on the iPhone");
                let style = IosButtonStyle::Primary;
                if ios_button(ui, open, Some(IosIcon::Phone), style, None, 34.0, pal).clicked() {
                    intents.push(UiIntent::OpenShareOnPhone);
                }
                ui.add_space(6.0);
            }
            let note = if can_open_on_phone {
                lang.pick(
                    "Hoặc quét mã bằng app Camera, hay gõ địa chỉ này vào Safari:",
                    "Or scan the code with the Camera app, or type this address in Safari:",
                )
            } else {
                lang.pick(
                    "Quét mã bằng app Camera, hoặc gõ địa chỉ này vào Safari. iPhone phải cùng Wi-Fi.",
                    "Scan the code with the Camera app, or type this address in Safari. The iPhone must be on the same Wi-Fi.",
                )
            };
            ui.label(RichText::new(note).size(12.4).color(pal.text_secondary));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(address).size(12.6).color(pal.accent_text))
                    .selectable(true)
                    .wrap(),
            );
        });
    });
}

/// Dark on white in every theme, with the empty edge that cameras need.
fn paint_qr(ui: &mut egui::Ui, address: &str) {
    let id = egui::Id::new(("share_qr", address));
    let known = ui.data(|data| data.get_temp::<Arc<QrCode>>(id));
    let code = known.or_else(|| {
        let code = Arc::new(QrCode::new(address).ok()?);
        ui.data_mut(|data| data.insert_temp(id, Arc::clone(&code)));
        Some(code)
    });
    let Some(code) = code else { return };
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(QR_SIZE), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), Color32::WHITE);
    const EDGE: usize = 4;
    let width = code.width();
    // Whole screen pixels, or thin lines would show between the squares.
    let scale = ui.ctx().pixels_per_point();
    let cell = (QR_SIZE * scale / (width + 2 * EDGE) as f32).floor() / scale;
    let start = rect.center() - Vec2::splat(cell * width as f32 / 2.0);
    let start = (start.to_vec2() * scale).round() / scale;
    for (i, _) in code
        .to_colors()
        .iter()
        .enumerate()
        .filter(|(_, color)| **color == Color::Dark)
    {
        let at = start + Vec2::new((i % width) as f32, (i / width) as f32) * cell;
        let square = Rect::from_min_size(at.to_pos2(), Vec2::splat(cell));
        painter.rect_filled(square, CornerRadius::ZERO, Color32::BLACK);
    }
}

fn heading(ui: &mut egui::Ui, pal: IosPalette, title: &str, right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .size(14.0)
                .strong()
                .color(pal.text_primary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
    ui.add_space(4.0);
}

/// One row: a name that is cut when it is too long, its size, and what `right` adds.
fn line(
    ui: &mut egui::Ui,
    pal: IosPalette,
    name: &str,
    size: Option<&str>,
    right: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            right(ui);
            if let Some(size) = size {
                ui.label(small(size, pal));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let name = RichText::new(name).size(12.8).color(pal.text_primary);
                ui.add(egui::Label::new(name).truncate());
            });
        });
    });
}

fn small(text: &str, pal: IosPalette) -> RichText {
    RichText::new(text).size(11.4).color(pal.text_tertiary)
}
