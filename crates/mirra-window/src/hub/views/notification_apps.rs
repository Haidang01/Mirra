//! Which iPhone apps may show their notifications on this PC.

use crate::hub::model::UiIntent;
use crate::ios_ui::{
    glass_card_full, ios_button, ios_hairline, ios_switch, IosButtonStyle, IosPalette,
};
use egui::{Align, Color32, CornerRadius, Layout, Rect, RichText, Sense, TextureHandle, Vec2};
use mirra_core::{
    MirraConfig, NotificationApp, NotificationApps, NotificationDetail, ResolvedLanguage,
};
use std::path::Path;

const ICON_SIZE: f32 = 30.0;

pub(super) fn draw_notification_apps_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let store = NotificationApps::shared();
    let apps = store.list();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(lang.pick("App được báo", "Apps that may notify"))
                .size(19.0)
                .strong()
                .color(pal.text_primary),
        );
        if apps.is_empty() {
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut button = |label, is_allowed| {
                let is_useful = apps.iter().any(|app| app.is_allowed != is_allowed);
                ui.add_enabled_ui(is_useful, |ui| {
                    if ios_button(ui, label, None, IosButtonStyle::Subtle, None, 26.0, pal)
                        .clicked()
                    {
                        store.allow_all(is_allowed);
                    }
                });
            };
            button(lang.pick("Tắt hết", "All off"), false);
            button(lang.pick("Bật hết", "All on"), true);
        });
    });
    ui.add_space(8.0);

    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick("Báo cả app mới", "Allow new apps"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.notify_of_new_apps, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
        ui.add_space(2.0);
        note(
            ui,
            pal,
            lang.pick(
                "Khi tắt, app lần đầu gửi thông báo chỉ được thêm vào danh sách dưới đây để bạn chọn.",
                "When off, an app that notifies for the first time is only added to the list below.",
            ),
        );
    });
    ui.add_space(10.0);

    if !apps.is_empty() {
        let about = if config.hide_notification_text {
            lang.pick(
                "Đang bật \"Ẩn nội dung, chỉ hiện tên app\", nên không app nào hiện nội dung.",
                "\"Hide the text, show only the app\" is on, so no app shows its text.",
            )
        } else {
            lang.pick(
                "Phần bị mờ hiện rõ khi đưa chuột vào thông báo.",
                "What is blurred can be read while the pointer is on the notification.",
            )
        };
        note(ui, pal, about);
        ui.add_space(6.0);
    }
    glass_card_full(ui, pal, |ui| {
        if apps.is_empty() {
            note(
                ui,
                pal,
                lang.pick(
                    "Chưa có app nào. App sẽ hiện ở đây sau khi gửi thông báo đầu tiên lúc iPhone đang nối với Mirra.",
                    "No apps yet. An app appears here after its first notification while the iPhone is connected to Mirra.",
                ),
            );
        }
        for (i, app) in apps.iter().enumerate() {
            if i > 0 {
                ios_hairline(ui, pal, ICON_SIZE + 10.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                paint_app_icon(ui, pal, app.icon.as_deref());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(detail) = choose_detail(ui, lang, app) {
                        match detail {
                            Some(detail) => store.show_with(&app.id, detail),
                            None => store.allow(&app.id, false),
                        }
                        // The user sees what the choice means.
                        if let Some(detail) = detail.filter(|_| !config.hide_notification_text) {
                            intents.push(UiIntent::TryNotificationOf(NotificationApp {
                                is_allowed: true,
                                detail,
                                ..app.clone()
                            }));
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let name = RichText::new(&app.name).size(13.5).color(pal.text_primary);
                        ui.add(egui::Label::new(name).truncate());
                    });
                });
            });
        }
    });
    if !apps.is_empty() {
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            note(
                ui,
                pal,
                lang.pick(
                    "iPhone không cho biết có những app nào, nên ở đây chỉ có app đã từng gửi thông báo.",
                    "The iPhone does not tell which apps it has, so only apps that have notified are here.",
                ),
            );
        });
    }
}

/// Returns a new choice. The inner `None` turns the app off.
fn choose_detail(
    ui: &mut egui::Ui,
    lang: ResolvedLanguage,
    app: &NotificationApp,
) -> Option<Option<NotificationDetail>> {
    use NotificationDetail::*;
    let choices = [
        (Some(Full), lang.pick("Hiện đủ", "Show all")),
        (Some(BlurText), lang.pick("Mờ nội dung", "Blur text")),
        (Some(BlurAll), lang.pick("Mờ cả tên", "Blur name too")),
        (None, lang.pick("Tắt", "Off")),
    ];
    let current = app.is_allowed.then_some(app.detail);
    let label = choices.iter().find(|(choice, _)| *choice == current)?.1;
    let mut chosen = None;
    egui::ComboBox::from_id_salt(("notification_detail", &app.id))
        .width(122.0)
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (choice, label) in choices {
                let is_current = choice == current;
                if ui.selectable_label(is_current, label).clicked() && !is_current {
                    chosen = Some(choice);
                }
            }
        });
    chosen
}

fn note(ui: &mut egui::Ui, pal: IosPalette, text: &str) {
    ui.label(RichText::new(text).size(11.4).color(pal.text_tertiary));
}

fn paint_app_icon(ui: &mut egui::Ui, pal: IosPalette, icon: Option<&Path>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(ICON_SIZE), Sense::hover());
    match icon.and_then(|path| icon_texture(ui.ctx(), path)) {
        Some(texture) => {
            let whole = Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
            ui.painter()
                .image(texture.id(), rect, whole, Color32::WHITE);
        }
        None => {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(7), pal.hairline);
        }
    }
}

/// Reads each picture once, also when it cannot be read.
fn icon_texture(ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
    let id = egui::Id::new(("notification_app_icon", path));
    if let Some(known) = ctx.data(|data| data.get_temp::<Option<TextureHandle>>(id)) {
        return known;
    }
    let texture = std::fs::read(path)
        .ok()
        .and_then(|file| crate::icon::small_picture(&file, 96).ok())
        .map(|picture| {
            let size = [picture.width() as usize, picture.height() as usize];
            let pixels = egui::ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            let name = path.display().to_string();
            ctx.load_texture(name, pixels, egui::TextureOptions::LINEAR)
        });
    ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
    texture
}
