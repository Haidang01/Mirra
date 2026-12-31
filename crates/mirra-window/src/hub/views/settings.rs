use super::update::draw_about_card;
use crate::hub::model::{HubTab, SpotLesson, UiIntent};
use crate::i18n::strings;
use crate::ios_ui::{
    glass_card_full, ios_button, ios_hairline, ios_segmented_control, ios_switch, IosButtonStyle,
    IosIcon, IosPalette,
};
use crate::phone_window::{MAX_LONG_EDGE, MIN_LONG_EDGE};
use egui::{
    Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Layout, Rect, RichText,
    Sense, Stroke, StrokeKind, Vec2,
};
use mirra_core::config::{NotificationPlace, RightClickAction, UiThemeMode, VietnameseInputMode};
use mirra_core::update::Update;
use mirra_core::{
    AppLanguage, KnownPhones, MirraConfig, NotificationApps, PhoneModel, ResolvedLanguage,
    StreamingProfile,
};
use std::sync::Arc;
use tracing::info;

/// The colors that the user's iPhone was sold in. `true` when the user picked another one.
fn draw_phone_colors(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    phone: &PhoneModel,
    picked: &mut Option<String>,
) -> bool {
    let current = phone.color(picked.as_deref());
    let mut is_changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(lang.pick("Màu viền iPhone", "iPhone frame color"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            let color = lang.pick(current.vi, current.en);
            ui.label(
                RichText::new(format!("{} · {color}", phone.name))
                    .size(11.5)
                    .color(pal.text_secondary),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for color in phone.colors.iter().rev() {
                let is_current = color == current;
                let (rect, dot) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                let name = lang.pick(color.vi, color.en);
                dot.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::RadioButton,
                        true,
                        is_current,
                        name,
                    )
                });
                let [r, g, b] = color.metal;
                let painter = ui.painter();
                painter.circle(
                    rect.center(),
                    8.5,
                    Color32::from_rgb(r, g, b),
                    Stroke::new(1.0_f32, pal.text_tertiary.gamma_multiply(0.6)),
                );
                if is_current || dot.has_focus() {
                    painter.circle_stroke(rect.center(), 11.5, Stroke::new(2.0_f32, pal.accent));
                }
                if dot.on_hover_text(name).clicked() && !is_current {
                    *picked = Some(color.key.into());
                    is_changed = true;
                }
            }
        });
    });
    if phone.back.is_some() {
        let note = lang.pick(
            "Giữ Shift và kéo trên cửa sổ iPhone để xoay xem quanh máy.",
            "Hold Shift and drag on the iPhone window to look at it from all sides.",
        );
        ui.label(RichText::new(note).size(11.4).color(pal.text_tertiary));
    }
    is_changed
}

/// A small screen with the places where notifications can show up.
fn draw_notification_place(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    use NotificationPlace::*;
    let name = |place| match place {
        TopLeft => lang.pick("Góc trên bên trái", "Top left"),
        TopCenter => lang.pick("Giữa cạnh trên", "Top center"),
        TopRight => lang.pick("Góc trên bên phải", "Top right"),
        BottomLeft => lang.pick("Góc dưới bên trái", "Bottom left"),
        BottomCenter => lang.pick("Giữa cạnh dưới", "Bottom center"),
        BottomRight => lang.pick("Góc dưới bên phải", "Bottom right"),
    };
    ui.horizontal(|ui| {
        let words = ui.available_width() - 162.0;
        ui.vertical(|ui| {
            ui.set_width(words);
            ui.label(
                RichText::new(lang.pick("Vị trí trên màn hình", "Place on the screen"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.label(
                RichText::new(name(config.notification_place))
                    .size(12.6)
                    .color(pal.accent_text),
            );
            let note = lang.pick(
                "Bấm vào một ô để chọn và xem thử.",
                "Click a spot to choose it and see a sample.",
            );
            ui.label(RichText::new(note).size(11.4).color(pal.text_tertiary));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (screen, _) = ui.allocate_exact_size(Vec2::new(150.0, 86.0), Sense::hover());
            let back = if pal.is_dark {
                Color32::from_black_alpha(70)
            } else {
                Color32::from_white_alpha(150)
            };
            let corner = CornerRadius::same(9);
            ui.painter().rect_filled(screen, corner, back);
            let edge = Stroke::new(1.0_f32, pal.text_tertiary);
            ui.painter()
                .rect_stroke(screen, corner, edge, StrokeKind::Inside);
            let places = [
                [TopLeft, TopCenter, TopRight],
                [BottomLeft, BottomCenter, BottomRight],
            ];
            let cell = Vec2::new(screen.width() / 3.0, screen.height() / 2.0);
            for (row, places) in places.into_iter().enumerate() {
                for (column, place) in places.into_iter().enumerate() {
                    let at = screen.min + Vec2::new(column as f32, row as f32) * cell;
                    let area = Rect::from_min_size(at, cell);
                    let response = ui
                        .interact(area, ui.id().with(("place", row, column)), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(name(place));
                    if response.clicked() {
                        config.notification_place = place;
                        intents.push(UiIntent::TryNotificationPlace);
                    }
                    let color = if config.notification_place == place {
                        pal.accent
                    } else if response.hovered() {
                        pal.text_secondary
                    } else {
                        pal.text_tertiary.gamma_multiply(0.55)
                    };
                    let card = Vec2::new(36.0, 15.0);
                    let align = [Align::Min, Align::Center, Align::Max][column];
                    let up = if row == 0 { Align::Min } else { Align::Max };
                    let card =
                        egui::Align2([align, up]).align_size_within_rect(card, area.shrink(7.0));
                    ui.painter().rect_filled(card, CornerRadius::same(4), color);
                }
            }
        });
    });
}

/// The switch for starting the mirroring from this PC, and the lesson that it needs once.
fn draw_automatic_picture(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    lesson: SpotLesson,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(lang.pick("Tự kết nối hình", "Get the picture automatically"))
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ios_switch(ui, &mut config.reconnect_automatically, pal).changed() {
                intents.push(UiIntent::SaveConfig);
                if !config.reconnect_automatically {
                    intents.push(UiIntent::StopLearning);
                }
            }
        });
    });
    ui.add_space(2.0);
    let note = |ui: &mut egui::Ui, text: &str, color| {
        ui.label(RichText::new(text).size(11.4).color(color));
    };
    note(
        ui,
        lang.pick(
            "Khi mở Mirra hoặc mất hình, Mirra tự bấm trên iPhone đang mở khóa.",
            "When it opens or loses the picture, Mirra taps the unlocked iPhone for you.",
        ),
        pal.text_tertiary,
    );
    if !config.reconnect_automatically {
        return;
    }
    let is_learned = config.screen_mirroring_spots.is_some();
    let start = if is_learned {
        lang.pick("Học lại vị trí", "Learn again")
    } else {
        lang.pick("Bắt đầu", "Start")
    };
    let cancel = (lang.pick("Hủy", "Cancel"), UiIntent::StopLearning);
    let (text, buttons) = match lesson {
        SpotLesson::NoPhone if is_learned => return,
        SpotLesson::NoPhone => (
            lang.pick(
                "Cần chỉ cho Mirra một lần. Trước hết hãy kết nối iPhone bằng tay, rồi quay lại đây.",
                "Mirra has to be shown once. First connect the iPhone by hand, then come back here.",
            ),
            vec![],
        ),
        SpotLesson::Ready if is_learned => (
            lang.pick(
                "Đã nhớ vị trí nút. Nếu bạn sắp xếp lại Trung tâm điều khiển thì cho học lại.",
                "Mirra knows the button. Teach it again if you rearrange Control Center.",
            ),
            vec![(start, UiIntent::LearnSpot)],
        ),
        SpotLesson::Ready => (
            lang.pick(
                "Cần chỉ cho Mirra một lần nút Phản chiếu màn hình nằm ở đâu. Bấm Bắt đầu, Mirra sẽ mở Trung tâm điều khiển.",
                "Show Mirra once where Screen Mirroring is. Press Start, and Mirra opens Control Center.",
            ),
            vec![(start, UiIntent::LearnSpot)],
        ),
        SpotLesson::Click => (
            lang.pick(
                "Trong cửa sổ iPhone, bấm nút Phản chiếu màn hình: hình hai khung chữ nhật chồng lên nhau.",
                "In the iPhone window, click Screen Mirroring: two rectangles, one over the other.",
            ),
            vec![cancel],
        ),
        SpotLesson::Check(_) => (
            lang.pick(
                "iPhone có hiện danh sách thiết bị để chiếu không?",
                "Does the iPhone show its list of devices to mirror to?",
            ),
            vec![
                (lang.pick("Có", "Yes"), UiIntent::ConfirmSpot),
                (lang.pick("Không, thử lại", "No, try again"), UiIntent::LearnSpot),
                cancel,
            ],
        ),
    };
    ui.add_space(8.0);
    note(ui, text, pal.text_primary);
    if !buttons.is_empty() {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (i, (label, intent)) in buttons.into_iter().enumerate() {
                let is_cancel = matches!(intent, UiIntent::StopLearning);
                let style = if i == 0 && !is_learned && !is_cancel {
                    IosButtonStyle::Primary
                } else {
                    IosButtonStyle::Subtle
                };
                if ios_button(ui, label, None, style, None, 28.0, pal).clicked() {
                    intents.push(intent);
                }
            }
        });
    }
}

pub(super) fn draw_ios_settings_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    lesson: SpotLesson,
    (update, installs_itself): (&Update, bool),
    audio_devices: &[String],
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick("Tự kết nối khi mở Mirra", "Connect when Mirra opens"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.connect_on_start, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
        ios_hairline(ui, pal, 0.0);
        draw_automatic_picture(ui, pal, lang, lesson, config, intents);
        let known = KnownPhones::shared();
        if !known.is_empty() {
            ios_hairline(ui, pal, 0.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(lang.pick("iPhone đã kết nối", "Known iPhone"))
                            .size(13.5)
                            .color(pal.text_primary),
                    );
                    ui.label(
                        RichText::new(lang.pick(
                            "Mirra chỉ điều khiển máy này",
                            "Mirra controls only this phone",
                        ))
                        .size(11.4)
                        .color(pal.text_tertiary),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = lang.pick("Quên iPhone", "Forget iPhone");
                    if ios_button(ui, label, None, IosButtonStyle::Subtle, None, 28.0, pal)
                        .clicked()
                    {
                        known.forget_all();
                        // Another iPhone may have it elsewhere.
                        config.screen_mirroring_spots = None;
                        intents.push(UiIntent::SaveConfig);
                    }
                });
            });
        }
    });
    ui.add_space(14.0);

    ui.label(
        RichText::new(lang.pick("THÔNG BÁO", "NOTIFICATIONS"))
            .size(11.2)
            .strong()
            .color(pal.text_tertiary),
    );
    ui.add_space(6.0);
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick(
                    "Hiện thông báo iPhone trên máy tính",
                    "Show iPhone notifications on this PC",
                ))
                .size(13.5)
                .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.show_notifications, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(lang.pick(
                "Có khi iPhone đang nối với Mirra. Trên iPhone: Cài đặt > Bluetooth > (i) cạnh tên máy tính, bật Chia sẻ thông báo hệ thống.",
                "While the iPhone is connected to Mirra. On the iPhone: Settings > Bluetooth > (i) next to this PC, turn on Share System Notifications.",
            ))
            .size(11.4)
            .color(pal.text_tertiary),
        );

        if !config.show_notifications {
            return;
        }
        ios_hairline(ui, pal, 0.0);

        ui.label(
            RichText::new(lang.pick("Kiểu thông báo", "Notification settings"))
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        if ios_segmented_control(
            ui,
            "seg_notifications",
            &mut config.customize_notifications,
            &[
                (false, lang.pick("Mặc định", "Default")),
                (true, lang.pick("Tùy chỉnh", "Custom")),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }
        if !config.customize_notifications {
            ui.add_space(4.0);
            ui.label(
                RichText::new(lang.pick(
                    "Mọi app đều báo, đủ nội dung, ở góc dưới bên phải.",
                    "Every app notifies, with its text, at the bottom right.",
                ))
                .size(11.4)
                .color(pal.text_tertiary),
            );
            return;
        }

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick(
                    "Ẩn nội dung, chỉ hiện tên app",
                    "Hide the text, show only the app",
                ))
                .size(13.5)
                .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.hide_notification_text, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });

        ios_hairline(ui, pal, 0.0);
        draw_notification_place(ui, pal, lang, config, intents);
        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            let apps = NotificationApps::shared().list();
            let allowed = apps.iter().filter(|app| app.is_allowed).count();
            let count = match lang {
                _ if apps.is_empty() => lang
                    .pick("Chưa có app nào gửi thông báo", "No app has notified yet")
                    .into(),
                ResolvedLanguage::Vi => format!("Đang bật {allowed} trong {} app", apps.len()),
                ResolvedLanguage::En => format!("{allowed} of {} apps are on", apps.len()),
            };
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(lang.pick("App được báo", "Apps that may notify"))
                        .size(13.5)
                        .color(pal.text_primary),
                );
                ui.label(RichText::new(count).size(11.4).color(pal.text_tertiary));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let choose = lang.pick("Chọn app", "Choose");
                if ios_button(ui, choose, None, IosButtonStyle::Subtle, None, 28.0, pal).clicked() {
                    intents.push(UiIntent::OpenTab(HubTab::NotificationApps));
                }
            });
        });
    });
    ui.add_space(14.0);

    // 1. AUDIO
    ui.label(
        RichText::new(s.section_audio)
            .size(11.2)
            .strong()
            .color(pal.text_tertiary),
    );
    ui.add_space(6.0);

    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_enable_audio)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.enable_audio, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            let label_color = if config.enable_audio {
                pal.text_primary
            } else {
                pal.text_secondary
            };
            ui.label(
                RichText::new(s.setting_auto_mute_iphone)
                    .size(13.5)
                    .color(label_color),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.auto_mute_iphone_on_connect, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(s.setting_auto_mute_desc)
                .size(11.4)
                .color(pal.text_tertiary),
        );

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick(
                    "Dừng nhạc khi mất kết nối",
                    "Pause music when the connection is lost",
                ))
                .size(13.5)
                .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.pause_music_on_drop, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(lang.pick(
                "Để nhạc không phát ra loa iPhone khi hình bị ngắt.",
                "Keeps music from playing out loud on the iPhone when the picture stops.",
            ))
            .size(11.4)
            .color(pal.text_tertiary),
        );

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_volume)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mute_style = if config.audio_muted {
                    IosButtonStyle::Destructive
                } else {
                    IosButtonStyle::Subtle
                };
                if ios_button(
                    ui,
                    if config.audio_muted {
                        s.btn_unmute
                    } else {
                        s.btn_mute
                    },
                    Some(if config.audio_muted {
                        IosIcon::VolumeOff
                    } else {
                        IosIcon::VolumeOn
                    }),
                    mute_style,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                {
                    config.audio_muted = !config.audio_muted;
                    intents.push(UiIntent::SaveConfig);
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{}%", (config.audio_volume * 100.0).round() as u32))
                        .size(12.6)
                        .color(pal.accent_text)
                        .strong(),
                );
            });
        });
        ui.add_space(6.0);
        let mut vol_pct = (config.audio_volume * 100.0).round() as u32;
        let vol_track_w = (ui.available_width() - 8.0).max(140.0);
        let vol_resp = ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = vol_track_w;
                ui.add(
                    egui::Slider::new(&mut vol_pct, 0..=100)
                        .show_value(false)
                        .trailing_fill(true),
                )
            })
            .inner;
        if vol_resp.changed() {
            config.audio_volume = (vol_pct as f32 / 100.0).clamp(0.0, 1.0);
            if config.audio_volume > 0.0 && config.audio_muted {
                config.audio_muted = false;
            }
        }
        if vol_resp.drag_stopped() {
            intents.push(UiIntent::SaveConfig);
        }

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_output_device)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_button(
                    ui,
                    s.btn_refresh,
                    Some(IosIcon::Refresh),
                    IosButtonStyle::Subtle,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::RefreshAudioDevices);
                }
            });
        });
        ui.add_space(6.0);
        let current_dev_label = config
            .audio_output_device
            .as_deref()
            .unwrap_or(s.setting_system_default);
        let device_list = egui::ComboBox::from_id_salt("mirra_audio_output_device")
            .width(ui.available_width())
            .selected_text(current_dev_label)
            .show_ui(ui, |ui| {
                let is_def = config.audio_output_device.is_none();
                if ui
                    .selectable_label(is_def, s.setting_system_default)
                    .clicked()
                {
                    config.audio_output_device = None;
                    intents.push(UiIntent::SaveConfig);
                }
                for dev in audio_devices {
                    let selected = config.audio_output_device.as_deref() == Some(dev.as_str());
                    if ui.selectable_label(selected, dev).clicked() {
                        config.audio_output_device = Some(dev.clone());
                        intents.push(UiIntent::SaveConfig);
                    }
                }
            });
        if device_list.response.clicked() {
            intents.push(UiIntent::ListAudioDevices);
            ui.ctx().request_repaint();
        }
    });

    // 2. APPEARANCE & WINDOW
    ui.add_space(14.0);
    ui.label(
        RichText::new(s.section_appearance)
            .size(11.2)
            .strong()
            .color(pal.text_tertiary),
    );
    ui.add_space(6.0);

    glass_card_full(ui, pal, |ui| {
        ui.label(
            RichText::new(s.setting_language)
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        if ios_segmented_control(
            ui,
            "seg_language",
            &mut config.language,
            &[
                (AppLanguage::Auto, s.lang_auto),
                (AppLanguage::Vi, s.lang_vi),
                (AppLanguage::En, s.lang_en),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }

        ios_hairline(ui, pal, 0.0);

        ui.label(
            RichText::new(s.setting_theme)
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        if ios_segmented_control(
            ui,
            "seg_theme",
            &mut config.ui_theme,
            &[
                (UiThemeMode::Dark, s.theme_dark),
                (UiThemeMode::Light, s.theme_light),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(lang.pick("Giao diện kính", "Glass look"))
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.ui_glass, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });

        // Known after the first connection.
        let phone = config.phone_model.as_deref().and_then(PhoneModel::known);
        if let Some(phone) = phone {
            ios_hairline(ui, pal, 0.0);
            if draw_phone_colors(ui, pal, lang, phone, &mut config.phone_color) {
                intents.push(UiIntent::SaveConfig);
            }
        }

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_always_on_top)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.default_always_on_top, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_clipboard_sync)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_switch(ui, &mut config.enable_clipboard_sync, pal).changed() {
                    intents.push(UiIntent::SaveConfig);
                }
            });
        });

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_default_height)
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{} px", config.default_phone_height as u32))
                        .size(12.6)
                        .color(pal.accent_text)
                        .strong(),
                );
            });
        });
        ui.add_space(6.0);
        let height_track_w = (ui.available_width() - 8.0).max(140.0);
        if ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = height_track_w;
                ui.add(
                    egui::Slider::new(
                        &mut config.default_phone_height,
                        MIN_LONG_EDGE..=MAX_LONG_EDGE,
                    )
                    .step_by(10.0)
                    .show_value(false)
                    .trailing_fill(true),
                )
            })
            .inner
            .drag_stopped()
        {
            intents.push(UiIntent::SaveConfig);
        }
    });

    // 3. CONTROLS & DISPLAY MODE
    ui.add_space(14.0);
    ui.label(
        RichText::new(s.section_controls)
            .size(11.2)
            .strong()
            .color(pal.text_tertiary),
    );
    ui.add_space(6.0);

    glass_card_full(ui, pal, |ui| {
        ui.label(
            RichText::new(s.setting_vn_input)
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        // Normalize legacy Pasteboard setting visually to VNI/Telex choices while keeping saved value if untouched
        if ios_segmented_control(
            ui,
            "seg_vn_input",
            &mut config.vietnamese_input_mode,
            &[
                (VietnameseInputMode::Vni, "VNI"),
                (VietnameseInputMode::Telex, "Telex"),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(s.setting_vn_input_desc)
                .size(11.4)
                .color(pal.text_tertiary),
        );

        ios_hairline(ui, pal, 0.0);

        ui.label(
            RichText::new(s.setting_right_click)
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        if ios_segmented_control(
            ui,
            "seg_right_click",
            &mut config.right_click_action,
            &[
                (RightClickAction::Menu, s.right_click_menu),
                (RightClickAction::EdgeSwipeBack, s.right_click_back),
                (RightClickAction::Home, s.right_click_home),
                (RightClickAction::None, s.right_click_off),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }

        ios_hairline(ui, pal, 0.0);

        ui.label(
            RichText::new(s.setting_display_mode)
                .size(13.5)
                .color(pal.text_primary),
        );
        ui.add_space(6.0);
        if ios_segmented_control(
            ui,
            "seg_profile",
            &mut config.streaming_profile,
            &[
                (StreamingProfile::Auto, StreamingProfile::Auto.label(lang)),
                (
                    StreamingProfile::LowLatency,
                    StreamingProfile::LowLatency.label(lang),
                ),
                (
                    StreamingProfile::Balanced,
                    StreamingProfile::Balanced.label(lang),
                ),
                (
                    StreamingProfile::HighQuality,
                    StreamingProfile::HighQuality.label(lang),
                ),
            ],
            32.0,
            pal,
        ) {
            intents.push(UiIntent::SaveConfig);
        }
        ui.add_space(4.0);
        let profile_desc = match config.streaming_profile {
            StreamingProfile::Auto => s.profile_desc_auto,
            StreamingProfile::LowLatency => s.profile_desc_low_latency,
            StreamingProfile::Balanced => s.profile_desc_balanced,
            StreamingProfile::HighQuality => s.profile_desc_high_quality,
        };
        ui.label(
            RichText::new(profile_desc)
                .size(11.4)
                .color(pal.text_tertiary),
        );

        ios_hairline(ui, pal, 0.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.setting_reset_defaults)
                    .size(13.2)
                    .color(pal.text_secondary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_button(
                    ui,
                    s.btn_reset,
                    Some(IosIcon::RotateReset),
                    IosButtonStyle::Destructive,
                    None,
                    28.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::ResetConfig);
                }
            });
        });
    });

    // Things the wireless connection does not need
    ui.add_space(14.0);
    ui.label(
        RichText::new(lang.pick("NÂNG CAO", "ADVANCED"))
            .size(11.2)
            .strong()
            .color(pal.text_tertiary),
    );
    ui.add_space(6.0);
    glass_card_full(ui, pal, |ui| {
        let pages = [
            (
                HubTab::Doctor,
                lang.pick("Kiểm tra máy tính", "Check this PC"),
                lang.pick(
                    "Tìm lỗi mạng, tường lửa, bộ giải mã",
                    "Network, firewall and decoder",
                ),
            ),
            (
                HubTab::Files,
                lang.pick("Ảnh và tệp", "Photos and files"),
                lang.pick("Cần cắm cáp", "Needs a cable"),
            ),
            (
                HubTab::Devices,
                lang.pick("Điều khiển qua cáp", "Control over a cable"),
                lang.pick("Cần iOS 27 trở lên", "Needs iOS 27 or later"),
            ),
        ];
        for (i, (page, title, note)) in pages.into_iter().enumerate() {
            if i > 0 {
                ios_hairline(ui, pal, 0.0);
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(13.5).color(pal.text_primary));
                    ui.label(RichText::new(note).size(11.4).color(pal.text_tertiary));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_button(
                        ui,
                        s.btn_open,
                        None,
                        IosButtonStyle::Subtle,
                        None,
                        28.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::OpenTab(page));
                    }
                });
            });
        }
    });

    ui.add_space(12.0);
    draw_about_card(ui, pal, lang, update, installs_itself, config, intents);
}

/// Loads native Windows Segoe UI font (for Vietnamese glyphs) AND the bundled official
/// Lucide Icons v1.89 TTF font into a dedicated `"lucide"` FontFamily.
pub(crate) fn configure_vietnamese_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Register official Lucide Icons font family (always embedded — zero external files)
    fonts.font_data.insert(
        "lucide_icons".to_owned(),
        Arc::new(FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES)),
    );
    fonts
        .families
        .entry(FontFamily::Name("lucide".into()))
        .or_default()
        .insert(0, "lucide_icons".to_owned());

    let fonts_dir = mirra_core::platform_paths::system_fonts_dir();
    let candidates = [
        fonts_dir.join("segoeui.ttf"),
        fonts_dir.join("arial.ttf"),
        fonts_dir.join("tahoma.ttf"),
        fonts_dir.join("DejaVuSans.ttf"),
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            fonts.font_data.insert(
                "vietnamese_ui".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "vietnamese_ui".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("vietnamese_ui".to_owned());
            info!(
                "Loaded native Vietnamese UI font from {} + bundled Lucide Icons TTF",
                path.display()
            );
            break;
        }
    }
    ctx.set_fonts(fonts);
}
