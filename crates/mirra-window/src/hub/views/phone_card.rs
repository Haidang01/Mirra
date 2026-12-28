//! What is known about the connected iPhone.

use crate::hub::model::{HubTab, UiIntent, WirelessLink};
use crate::ios_ui::{
    glass_card_full, ios_button, ios_hairline, paint_ios_battery, paint_iphone_hero_widget,
    IosButtonStyle, IosIcon, IosPalette,
};
use egui::{Align, Layout, RichText, Vec2};
use mirra_core::{PhoneModel, ResolvedLanguage, TelemetrySnapshot};

const COLUMNS: usize = 3;

pub(super) fn draw_phone_card(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    link: &WirelessLink,
    snapshot: Option<&TelemetrySnapshot>,
    is_busy: bool,
    intents: &mut Vec<UiIntent>,
) {
    let model = link.model.as_deref().and_then(PhoneModel::known);
    let kind = model.map_or("iPhone", |model| model.name);
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            paint_iphone_hero_widget(ui, Vec2::new(31.0, 62.0), true);
            ui.vertical(|ui| {
                let name = link.about.name.as_deref().unwrap_or(kind);
                let title = RichText::new(name)
                    .size(18.0)
                    .strong()
                    .color(pal.text_primary);
                ui.add(egui::Label::new(title).truncate());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let state = lang.pick("Đã kết nối", "Connected");
                    ui.label(RichText::new(state).size(12.6).color(pal.green));
                    if link.about.name.is_some() {
                        ui.label(
                            RichText::new(format!("·  {kind}"))
                                .size(12.6)
                                .color(pal.text_secondary),
                        );
                    }
                });
                if let Some(percent) = link.battery {
                    ui.add_space(3.0);
                    paint_ios_battery(ui, percent, pal);
                }
            });
        });
        let facts = facts(lang, link, model, snapshot);
        if !facts.is_empty() {
            ios_hairline(ui, pal, 0.0);
        }
        let width = ui.available_width() / COLUMNS as f32;
        for (i, row) in facts.chunks(COLUMNS).enumerate() {
            if i > 0 {
                ui.add_space(4.0);
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (label, value) in row {
                    let size = Vec2::new(width, 32.0);
                    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                        ui.set_min_width(width);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(*label).size(11.0).color(pal.text_tertiary));
                        let value = RichText::new(value).size(12.8).color(pal.text_primary);
                        ui.add(egui::Label::new(value).truncate());
                    });
                }
            });
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let gap = 8.0;
        ui.spacing_mut().item_spacing.x = gap;
        let width = Some((ui.available_width() - gap) / 2.0);
        let share = lang.pick("Gửi, nhận file", "Send and receive files");
        let icon = Some(IosIcon::Upload);
        if ios_button(ui, share, icon, IosButtonStyle::Secondary, width, 34.0, pal).clicked() {
            intents.push(UiIntent::OpenTab(HubTab::Share));
        }
        ui.add_enabled_ui(!is_busy, |ui| {
            let stop = lang.pick("Ngắt kết nối", "Disconnect");
            let icon = Some(IosIcon::Disconnect);
            let style = IosButtonStyle::Destructive;
            if ios_button(ui, stop, icon, style, width, 34.0, pal).clicked() {
                intents.push(UiIntent::StopMirror);
            }
        });
    });
    ui.add_space(8.0);
}

/// Leaves out what the phone did not tell.
fn facts(
    lang: ResolvedLanguage,
    link: &WirelessLink,
    model: Option<&PhoneModel>,
    snapshot: Option<&TelemetrySnapshot>,
) -> Vec<(&'static str, String)> {
    let number = |value: f32, digits: usize| {
        let text = format!("{value:.digits$}");
        match lang {
            ResolvedLanguage::Vi => text.replace('.', ","),
            ResolvedLanguage::En => text,
        }
    };
    let mut facts = Vec::new();
    let mut add = |vi, en, value: Option<String>| {
        if let Some(value) = value {
            facts.push((lang.pick(vi, en), value));
        }
    };
    let about = &link.about;
    let ios = about.ios.as_ref().map(|ios| match &about.ios_build {
        Some(build) => format!("{ios} ({build})"),
        None => ios.clone(),
    });
    add("Phiên bản iOS", "iOS version", ios);
    add("Mã máy", "Model identifier", link.model.clone());
    add("Địa chỉ Wi-Fi", "Wi-Fi address", about.address.clone());
    add(
        "Màn hình",
        "Display",
        model.map(|model| {
            let (width, height) = model.screen;
            format!("{} inch", number(width.hypot(height) / 25.4, 1))
        }),
    );
    add(
        "Kích thước máy",
        "Size",
        model.map(|model| {
            let (width, height) = model.body;
            format!("{} × {} mm", number(width, 1), number(height, 1))
        }),
    );
    let Some(now) = snapshot else { return facts };
    add(
        "Hình đang nhận",
        "Picture",
        (now.frame_width > 0).then(|| format!("{} × {}", now.frame_width, now.frame_height)),
    );
    add(
        "Tốc độ dữ liệu",
        "Data rate",
        (now.bitrate_kbps > 0)
            .then(|| format!("{} Mbps", number(now.bitrate_kbps as f32 / 1000.0, 1))),
    );
    add(
        "Giải mã hình",
        "Decoding",
        (now.decode_ms > 0.0).then(|| format!("{} ms", number(now.decode_ms, 1))),
    );
    add(
        "Gửi thao tác chạm",
        "Sending touches",
        (now.input_rtt_ms > 0.0).then(|| format!("{} ms", number(now.input_rtt_ms, 0))),
    );
    facts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::model::TouchLink;
    use mirra_core::{AirPlayLink, PhoneFacts, TelemetryTracker};

    #[test]
    fn shows_only_what_the_phone_told() {
        let mut link = WirelessLink {
            picture: AirPlayLink::Live,
            pin: None,
            touch: TouchLink::Ready,
            receiver_name: "Mirra".into(),
            model: None,
            about: PhoneFacts::default(),
            battery: None,
        };
        let nothing_yet = TelemetryTracker::new().snapshot();
        let vi = ResolvedLanguage::Vi;
        assert!(facts(vi, &link, None, Some(&nothing_yet)).is_empty());

        link.model = Some("iPhone15,3".into());
        link.about.ios = Some("26.2".into());
        link.about.ios_build = Some("23C55".into());
        let model = PhoneModel::known("iPhone15,3");
        let values: Vec<_> = facts(vi, &link, model, None)
            .into_iter()
            .map(|(_, value)| value)
            .collect();
        assert_eq!(
            values,
            ["26.2 (23C55)", "iPhone15,3", "6,7 inch", "77,6 × 160,7 mm"]
        );
    }
}
