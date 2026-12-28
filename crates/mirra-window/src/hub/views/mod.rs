mod devices;
mod doctor;
mod files;
mod home;
mod notification_apps;
mod phone_card;
mod settings;
mod share;
mod update;

use crate::hub::model::{
    FileBridgeUiState, HubDoctorSummary, HubMirrorRequest, HubTab, MergedDevice, SpotLesson,
    UiIntent, WirelessLink,
};
use crate::i18n::strings;
use crate::ios_ui::{
    glass, glass_card_full, ios_button, ios_circle_icon_button, ios_control_tile,
    paint_dynamic_island_centered, paint_floating_tab_bar, paint_icon, IosButtonStyle, IosIcon,
    IosPalette,
};
use devices::draw_ios_devices_tab;
use doctor::draw_ios_doctor_tab;
use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use files::{draw_ios_files_tab, format_active_drop_destination};
use home::draw_home_tab;
use mirra_core::update::Update;
use mirra_core::{AirPlayLink, HardwareButton, MirraConfig, ResolvedLanguage, ShareView};
use notification_apps::draw_notification_apps_tab;
pub(crate) use settings::configure_vietnamese_fonts;
use settings::draw_ios_settings_tab;
use share::draw_share_tab;

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_ios_control_hub(
    ctx: &egui::Context,
    pal: IosPalette,
    tab: &mut HubTab,
    mini_mode: bool,
    devices: &[MergedDevice],
    scanning: bool,
    busy_label: Option<&str>,
    toast: Option<(bool, &str)>,
    link: Option<&WirelessLink>,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    live_snap: Option<&mirra_core::TelemetrySnapshot>,
    recovery_note: Option<&str>,
    connect_error: Option<&mirra_core::LocalizedError>,
    can_retry_wifi: bool,
    doctor: Option<&HubDoctorSummary>,
    doctor_running: bool,
    files_state: &mut FileBridgeUiState,
    share: &ShareView,
    lesson: SpotLesson,
    // And whether Mirra installs it by itself.
    update: (&Update, bool),
    audio_devices: &[String],
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let lang = config.language.resolve();
    let s = strings(lang);
    // Outer transparent frame -> paints the 28px rounded Apple Liquid Glass window shell
    egui::CentralPanel::default()
        .frame(
            Frame::new()
                .fill(Color32::TRANSPARENT)
                // Glass fills the whole window; Windows itself rounds its corners.
                .inner_margin(Margin::same(if pal.is_glass { 0 } else { 5 })),
        )
        .show(ctx, |ui| {
            let (radius, border, margin) = if pal.is_glass {
                (0, Color32::TRANSPARENT, Margin::symmetric(22, 18))
            } else {
                (28, pal.shell_border, Margin::symmetric(18, 14))
            };
            if pal.is_glass {
                glass::paint_backlight(ui.painter(), ui.max_rect(), pal);
            }
            Frame::new()
                .fill(pal.shell_bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(radius))
                .inner_margin(margin)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());

                    // 1. Frameless Apple Top Bar (Left Refresh + Mathematically Centered Dynamic Island + Right Window Circles)
                    let bar_h = 32.0;
                    let (bar_rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), bar_h),
                        Sense::hover(),
                    );

                    // Left: back to the settings, on the pages opened from there
                    let is_subpage = !mini_mode && !matches!(*tab, HubTab::Home | HubTab::Settings);
                    if is_subpage {
                        let back_rect = egui::Rect::from_min_size(
                            egui::Pos2::new(bar_rect.left(), bar_rect.center().y - 14.0),
                            Vec2::splat(28.0),
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(back_rect), |ui| {
                            let (page, back) = if *tab == HubTab::Share {
                                (HubTab::Home, lang.pick("Quay lại", "Back"))
                            } else {
                                let back = lang.pick("Quay lại Cài đặt", "Back to Settings");
                                (HubTab::Settings, back)
                            };
                            if ios_circle_icon_button(
                                ui,
                                IosIcon::ArrowLeft,
                                28.0,
                                pal,
                                false,
                                back,
                            )
                            .clicked()
                            {
                                *tab = page;
                            }
                        });
                    }
                    if is_subpage && *tab == HubTab::Devices {
                        let left_rect = egui::Rect::from_min_size(
                            egui::Pos2::new(bar_rect.left() + 34.0, bar_rect.center().y - 14.0),
                            Vec2::splat(28.0),
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
                            if scanning {
                                ui.centered_and_justified(|ui| {
                                    ui.add(egui::Spinner::new().size(16.0).color(pal.accent_text));
                                });
                            } else if ios_circle_icon_button(
                                ui,
                                IosIcon::Refresh,
                                28.0,
                                pal,
                                false,
                                s.tooltip_refresh_devices,
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::RescanDevices);
                            }
                        });
                    }

                    // Right: 3 circular glass window controls flush-right
                    let right_w = 26.0 * 3.0 + 6.0 * 2.0;
                    let right_rect = egui::Rect::from_min_size(
                        egui::Pos2::new(bar_rect.right() - right_w, bar_rect.center().y - 13.0),
                        Vec2::new(right_w, 26.0),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if ios_circle_icon_button(
                                ui,
                                if mini_mode {
                                    IosIcon::Expand
                                } else {
                                    IosIcon::Collapse
                                },
                                26.0,
                                pal,
                                false,
                                if mini_mode {
                                    s.tooltip_expand_hub
                                } else {
                                    s.tooltip_collapse_mini
                                },
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::ToggleMiniMode);
                            }
                            if ios_circle_icon_button(
                                ui,
                                IosIcon::Minimize,
                                26.0,
                                pal,
                                false,
                                s.tooltip_minimize,
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::MinimizeWindow);
                            }
                            if ios_circle_icon_button(
                                ui,
                                IosIcon::Close,
                                26.0,
                                pal,
                                true,
                                s.tooltip_close_app,
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::CloseApp);
                            }
                        });
                    });

                    // Center: Dynamic Island mathematically dead-centered on bar_rect.center()
                    let is_waiting = link.is_some_and(|l| l.picture != AirPlayLink::Live);
                    let island_live = phone_live
                        .filter(|_| !is_waiting)
                        .map(|(_, fps, _, _, backend, _, _)| (*fps, backend.as_str()));
                    paint_dynamic_island_centered(
                        ui.painter(),
                        bar_rect.center(),
                        busy_label,
                        toast,
                        island_live,
                        pal,
                        ctx.input(|i| i.time),
                    );

                    // Instant native window drag across the top header & Dynamic Island (zero threshold lag!)
                    let drag_zone = egui::Rect::from_min_max(
                        egui::Pos2::new(
                            bar_rect.left() + if is_subpage { 68.0 } else { 0.0 },
                            bar_rect.top() - 4.0,
                        ),
                        egui::Pos2::new(bar_rect.right() - right_w - 6.0, bar_rect.bottom() + 4.0),
                    );
                    let drag_resp =
                        ui.interact(drag_zone, ui.id().with("hub_drag"), Sense::click_and_drag());
                    if drag_resp.is_pointer_button_down_on()
                        && ctx.input(|i| i.pointer.primary_pressed())
                    {
                        intents.push(UiIntent::DragWindow);
                    }

                    ui.add_space(12.0);

                    if mini_mode {
                        draw_ios_mini_bar(ui, pal, lang, phone_live, intents);
                        return;
                    }

                    // 2. Scrollable Body (reserving enough clean room for Floating Tab Bar + Author Footer)
                    let tab_bar_reserve = 86.0;
                    let body_h = (ui.available_height() - tab_bar_reserve).max(120.0);
                    let body_resp = ui.allocate_ui(Vec2::new(ui.available_width(), body_h), |ui| {
                        egui::ScrollArea::vertical()
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .auto_shrink([false, false])
                            .show(ui, |ui| match *tab {
                                HubTab::Home => draw_home_tab(
                                    ui,
                                    pal,
                                    lang,
                                    link,
                                    busy_label.is_some(),
                                    phone_live,
                                    live_snap,
                                    recovery_note,
                                    connect_error,
                                    can_retry_wifi,
                                    update,
                                    config,
                                    intents,
                                ),
                                HubTab::Share => draw_share_tab(
                                    ui,
                                    pal,
                                    lang,
                                    share,
                                    link.is_some_and(WirelessLink::is_complete),
                                    config,
                                    intents,
                                ),
                                HubTab::Devices => draw_ios_devices_tab(
                                    ui,
                                    pal,
                                    lang,
                                    devices,
                                    busy_label.is_some(),
                                    phone_live,
                                    live_snap,
                                    recovery_note,
                                    connect_error,
                                    can_retry_wifi,
                                    config,
                                    intents,
                                ),
                                HubTab::Files => {
                                    draw_ios_files_tab(ui, pal, lang, files_state, config, intents)
                                }
                                HubTab::Doctor => draw_ios_doctor_tab(
                                    ui,
                                    pal,
                                    lang,
                                    doctor,
                                    doctor_running,
                                    busy_label.is_some(),
                                    intents,
                                ),
                                HubTab::NotificationApps => {
                                    draw_notification_apps_tab(ui, pal, lang, config, intents)
                                }
                                HubTab::Settings => draw_ios_settings_tab(
                                    ui,
                                    pal,
                                    lang,
                                    lesson,
                                    update,
                                    audio_devices,
                                    config,
                                    intents,
                                ),
                            });
                    });

                    // Full-width & full-height AirDrop Glass Drop Overlay when dragging files over Mirra
                    // Painted mathematically dead-centered via Painter (zero off-center badge, zero deprecation warning!)
                    if files_state.drag_hovering {
                        let is_cable =
                            *tab == HubTab::Files || phone_live.is_some() && link.is_none();
                        let (drop_dest, drop_hint) = if is_cable {
                            let place = format_active_drop_destination(files_state, config, lang);
                            (place, s.drop_hint)
                        } else {
                            (
                                lang.pick("Qua Wi-Fi", "Over Wi-Fi").to_owned(),
                                lang.pick(
                                    "Thả nhiều file cùng lúc được, thư mục thì chưa",
                                    "Several files at once, but no folders",
                                ),
                            )
                        };
                        let raw_rect = body_resp.response.rect;
                        let overlay_rect = egui::Rect::from_min_max(
                            egui::Pos2::new(raw_rect.min.x, raw_rect.min.y - 3.0),
                            egui::Pos2::new(raw_rect.max.x, raw_rect.max.y + 2.0),
                        );
                        egui::Area::new(egui::Id::new("mirra_airdrop_overlay"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(overlay_rect.min)
                            .interactable(false)
                            .show(ctx, |ui| {
                                ui.set_min_size(overlay_rect.size());
                                ui.set_max_size(overlay_rect.size());
                                let p = ui.painter();
                                let backdrop = if pal.is_dark {
                                    Color32::from_rgba_unmultiplied(15, 17, 25, 246)
                                } else {
                                    Color32::from_rgba_unmultiplied(246, 249, 255, 248)
                                };
                                let tint = Color32::from_rgba_unmultiplied(
                                    pal.accent.r(),
                                    pal.accent.g(),
                                    pal.accent.b(),
                                    if pal.is_dark { 22 } else { 14 },
                                );
                                let r = CornerRadius::same(20);
                                p.rect_filled(overlay_rect, r, backdrop);
                                p.rect(
                                    overlay_rect,
                                    r,
                                    tint,
                                    Stroke::new(2.0_f32, pal.accent),
                                    StrokeKind::Inside,
                                );

                                let cx = overlay_rect.center().x;
                                let cy = overlay_rect.center().y - 10.0;

                                // 1. Centered glowing Upload circle
                                let icon_center = egui::Pos2::new(cx, cy - 52.0);
                                p.circle_filled(
                                    icon_center,
                                    31.0,
                                    Color32::from_rgba_unmultiplied(
                                        pal.accent.r(),
                                        pal.accent.g(),
                                        pal.accent.b(),
                                        if pal.is_dark { 52 } else { 30 },
                                    ),
                                );
                                p.circle_stroke(
                                    icon_center,
                                    31.0,
                                    Stroke::new(1.3_f32, pal.accent),
                                );
                                paint_icon(
                                    p,
                                    egui::Rect::from_center_size(icon_center, Vec2::splat(28.0)),
                                    IosIcon::Upload,
                                    pal.accent,
                                );

                                // 2. Centered bold title
                                p.text(
                                    egui::Pos2::new(cx, cy + 4.0),
                                    egui::Align2::CENTER_CENTER,
                                    s.drop_title,
                                    egui::FontId::proportional(16.8),
                                    pal.text_primary,
                                );

                                // 3. Mathematically dead-centered destination badge pill
                                let badge_galley = p.layout_no_wrap(
                                    drop_dest,
                                    egui::FontId::proportional(12.2),
                                    pal.accent,
                                );
                                let ic_sz = 13.5;
                                let ic_gap = 6.0;
                                let pad_x = 13.0;
                                let pill_w = (ic_sz + ic_gap + badge_galley.size().x + pad_x * 2.0)
                                    .min(overlay_rect.width() - 32.0);
                                let pill_h = 28.0;
                                let pill_center = egui::Pos2::new(cx, cy + 40.0);
                                let pill_rect = egui::Rect::from_center_size(
                                    pill_center,
                                    Vec2::new(pill_w, pill_h),
                                );
                                p.rect(
                                    pill_rect,
                                    CornerRadius::same(14),
                                    Color32::from_rgba_unmultiplied(
                                        pal.accent.r(),
                                        pal.accent.g(),
                                        pal.accent.b(),
                                        if pal.is_dark { 36 } else { 26 },
                                    ),
                                    Stroke::new(
                                        1.0_f32,
                                        Color32::from_rgba_unmultiplied(
                                            pal.accent.r(),
                                            pal.accent.g(),
                                            pal.accent.b(),
                                            115,
                                        ),
                                    ),
                                    StrokeKind::Inside,
                                );
                                let content_w = ic_sz + ic_gap + badge_galley.size().x;
                                let start_x = pill_center.x - content_w * 0.5;
                                paint_icon(
                                    p,
                                    egui::Rect::from_center_size(
                                        egui::Pos2::new(start_x + ic_sz * 0.5, pill_center.y),
                                        Vec2::splat(ic_sz),
                                    ),
                                    if is_cable {
                                        IosIcon::Folder
                                    } else {
                                        IosIcon::Wifi
                                    },
                                    pal.accent,
                                );
                                p.galley(
                                    egui::Pos2::new(
                                        start_x + ic_sz + ic_gap,
                                        pill_center.y - badge_galley.size().y * 0.5,
                                    ),
                                    badge_galley,
                                    pal.accent,
                                );

                                // 4. Centered subtle hint
                                p.text(
                                    egui::Pos2::new(cx, cy + 72.0),
                                    egui::Align2::CENTER_CENTER,
                                    drop_hint,
                                    egui::FontId::proportional(12.0),
                                    pal.text_secondary,
                                );
                            });
                    }

                    // 3. Bottom iOS Floating Liquid Glass Pill Tab Bar + Subtle Author Footer
                    ui.add_space(6.0);
                    let items = [
                        (HubTab::Home, IosIcon::Phone, s.tab_home),
                        (HubTab::Settings, IosIcon::Sliders, s.tab_settings),
                    ];
                    let mut shown = match *tab {
                        HubTab::Home | HubTab::Share => HubTab::Home,
                        _ => HubTab::Settings,
                    };
                    if paint_floating_tab_bar(ui, &mut shown, &items, pal) {
                        *tab = shown;
                    }
                    ui.add_space(4.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(concat!("Mirra v", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(pal.text_tertiary),
                        );
                    });
                });
        });
}

fn draw_ios_mini_bar(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    if let Some((_, _fps, _dec, _kbps, _backend, on_top, is_land)) = phone_live {
        let gap = 6.0;
        let tile_w = ((ui.available_width() - gap * 6.0) / 7.0).max(48.0);
        let tile_h = 62.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Home,
                s.tile_home,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneButton(HardwareButton::Home));
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::AppSwitcher,
                s.tile_apps_mini,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneButton(HardwareButton::AppSwitcher));
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Lock,
                s.tile_lock_mini,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneButton(HardwareButton::Lock));
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Rotate,
                s.tile_rotate_mini,
                *is_land,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneRotate);
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Camera,
                s.tile_shot_mini,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneScreenshot);
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Pin,
                s.tile_pin_mini,
                *on_top,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneToggleTop);
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Disconnect,
                s.btn_disconnect,
                false,
                true,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::StopMirror);
            }
        });
    } else {
        glass_card_full(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(s.mini_not_connected)
                        .color(pal.text_secondary)
                        .size(13.5),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_button(
                        ui,
                        s.btn_connect,
                        None,
                        IosButtonStyle::Primary,
                        Some(92.0),
                        32.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::StartMirror(HubMirrorRequest::AirPlay));
                    }
                });
            });
        });
    }
}
