//! Tells about a newer version of Mirra and starts the update.

use crate::hub::model::UiIntent;
use crate::ios_ui::{
    glass_card_full, ios_button, ios_hairline, ios_switch, IosButtonStyle, IosIcon, IosPalette,
};
use egui::{Align, Layout, RichText};
use mirra_core::update::Update;
use mirra_core::{MirraConfig, ResolvedLanguage};

/// On the start screen, only when there is a newer version.
pub(super) fn draw_update_card(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    update: &Update,
    installs_itself: bool,
    intents: &mut Vec<UiIntent>,
) {
    let Some(release) = update.release() else {
        return;
    };
    glass_card_full(ui, pal, |ui| {
        let title = match lang {
            ResolvedLanguage::Vi => format!("Đã có Mirra {}", release.version),
            ResolvedLanguage::En => format!("Mirra {} is available", release.version),
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(title)
                    .size(14.0)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                draw_button(ui, pal, lang, update, installs_itself, intents);
                let news = lang.pick("Có gì mới", "What's new");
                if ios_button(ui, news, None, IosButtonStyle::Subtle, None, 28.0, pal).clicked() {
                    intents.push(UiIntent::OpenReleasePage);
                }
            });
        });
        draw_status(ui, pal, lang, update, installs_itself);
    });
    ui.add_space(12.0);
}

/// At the end of the settings: this version, and whether there is a newer one.
pub(super) fn draw_about_card(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    update: &Update,
    installs_itself: bool,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(concat!("Mirra v", env!("CARGO_PKG_VERSION")))
                    .size(13.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if update.release().is_some() {
                    draw_button(ui, pal, lang, update, installs_itself, intents);
                    return;
                }
                let check = lang.pick("Kiểm tra bản mới", "Check for updates");
                ui.add_enabled_ui(!update.is_busy(), |ui| {
                    if ios_button(ui, check, None, IosButtonStyle::Subtle, None, 28.0, pal)
                        .clicked()
                    {
                        intents.push(UiIntent::CheckForUpdate);
                    }
                });
            });
        });
        draw_status(ui, pal, lang, update, installs_itself);
        ios_hairline(ui, pal, 0.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick("Tự báo khi có bản mới", "Tell me about new versions"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.check_for_updates, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
    });
}

fn draw_button(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    update: &Update,
    installs_itself: bool,
    intents: &mut Vec<UiIntent>,
) {
    let (text, intent) = match update {
        _ if !installs_itself => (lang.pick("Tải về", "Download"), UiIntent::OpenReleasePage),
        Update::Failed(_) => (lang.pick("Thử lại", "Try again"), UiIntent::InstallUpdate),
        _ => (lang.pick("Cập nhật", "Update"), UiIntent::InstallUpdate),
    };
    let icon = Some(IosIcon::Download);
    ui.add_enabled_ui(!update.is_busy(), |ui| {
        if ios_button(ui, text, icon, IosButtonStyle::Primary, None, 28.0, pal).clicked() {
            intents.push(intent);
        }
    });
}

fn draw_status(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    update: &Update,
    installs_itself: bool,
) {
    let text = match update {
        Update::Unknown => lang.pick(
            "Điều khiển iPhone từ máy tính",
            "Control your iPhone from your PC",
        ),
        Update::Checking => lang.pick("Đang kiểm tra…", "Checking…"),
        Update::Latest => lang.pick("Đây là bản mới nhất", "This is the newest version"),
        Update::Unreachable => lang.pick(
            "Chưa kiểm tra được. Xem lại mạng rồi thử lại",
            "Could not check. Look at your connection and try again",
        ),
        Update::Available(_) if installs_itself => lang.pick(
            "Mirra tự đóng rồi mở lại. Cài đặt và iPhone đã ghép vẫn giữ nguyên",
            "Mirra closes and opens again. Settings and paired iPhones stay",
        ),
        Update::Available(_) => lang.pick(
            "Bạn đang dùng bản không cần cài. Tải bản mới rồi chép đè lên bản này",
            "This is the portable version. Download the new one and copy it over this one",
        ),
        Update::Loading(..) => lang.pick(
            "Đang tải. Tải xong Mirra sẽ tự mở lại",
            "Downloading. Mirra opens again when it is done",
        ),
        Update::Failed(_) => lang.pick(
            "Chưa cập nhật được. Xem lại mạng rồi thử lại",
            "The update did not work. Look at your connection and try again",
        ),
    };
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(11.8).color(pal.text_secondary));
    if let Update::Loading(_, percent) = update {
        ui.add_space(6.0);
        ui.add(
            egui::ProgressBar::new(f32::from(*percent) / 100.0)
                .desired_height(6.0)
                .fill(pal.accent),
        );
    }
}
