use crate::hub::model::{HubMirrorRequest, MergedDevice, UiIntent};
use crate::i18n::strings;
use crate::ios_ui::{
    glass_card_full, ios_badge, ios_button, ios_control_tile, ios_hairline, ios_split_row,
    ios_switch, is_transient_backend, paint_icon, paint_ios_battery, paint_ios_settings_icon,
    paint_iphone_hero_widget, IosButtonStyle, IosIcon, IosPalette,
};
use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Vec2};
use mirra_core::{ConnectionType, HardwareButton, MirraConfig, ResolvedLanguage};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_ios_devices_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    devices: &[MergedDevice],
    is_busy: bool,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    live_snap: Option<&mirra_core::TelemetrySnapshot>,
    recovery_note: Option<&str>,
    connect_error: Option<&mirra_core::LocalizedError>,
    can_retry_wifi: bool,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    let is_live = phone_live.is_some();
    let live_backend = phone_live
        .map(|(_, _, _, _, backend, _, _)| backend.as_str())
        .unwrap_or("");
    let live_transient = is_transient_backend(live_backend);
    let live_is_usb = is_live && !live_transient && live_backend.contains("USB");
    let live_is_wifi = is_live && !live_transient && live_backend.contains("Wi-Fi");
    let live_is_airplay = is_live && !live_transient && live_backend.contains("AirPlay");

    // 1. Hero Device Card(s)
    if devices.is_empty() {
        glass_card_full(ui, pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                paint_iphone_hero_widget(ui, Vec2::new(44.0, 80.0), false);
                ui.add_space(10.0);
                ui.label(
                    RichText::new(s.devices_none_title)
                        .size(16.0)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.add_space(3.0);
                ui.label(
                    RichText::new(s.devices_none_subtitle)
                        .size(12.4)
                        .color(pal.text_secondary),
                );
                ui.add_space(12.0);
                ui.add_space(4.0);
            });
        });
        ui.add_space(12.0);
        ui.label(
            RichText::new(s.section_quick_start)
                .size(11.2)
                .strong()
                .color(pal.text_tertiary),
        );
        ui.add_space(6.0);
        glass_card_full(ui, pal, |ui| {
            ui.label(
                RichText::new(s.quick_control_title)
                    .size(12.8)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(s.quick_control_step1)
                    .size(12.1)
                    .color(pal.text_secondary),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(s.quick_control_step2)
                    .size(12.1)
                    .color(pal.text_secondary),
            );
        });
    } else {
        for dev in devices {
            let full_w = ui.available_width();
            Frame::new()
                .fill(pal.card_bg)
                .stroke(Stroke::new(1.0_f32, pal.card_border))
                .corner_radius(CornerRadius::same(20))
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_min_width((full_w - 30.0).max(100.0));
                    let card_w = ui.available_width();
                    let hero_w = 34.0;
                    let card_h = 58.0;
                    let right_w = 96.0;
                    let gap = 12.0;
                    let mid_w = (card_w - hero_w - right_w - gap * 2.0).max(120.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;

                        paint_iphone_hero_widget(ui, Vec2::new(hero_w, card_h), is_live);

                        ui.allocate_ui(Vec2::new(mid_w, card_h), |ui| {
                            ui.set_min_width(mid_w);
                            ui.vertical(|ui| {
                                ui.add_space(5.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        RichText::new(&dev.name)
                                            .size(16.5)
                                            .strong()
                                            .color(pal.text_primary),
                                    );
                                    if let Some(bat) = dev.battery_percent {
                                        paint_ios_battery(ui, bat, pal);
                                    }
                                    if is_live {
                                        if live_is_usb {
                                            ios_badge(ui, Some(IosIcon::Usb), "USB", pal.accent);
                                        } else if live_is_wifi {
                                            ios_badge(ui, Some(IosIcon::Wifi), "Wi-Fi", pal.green);
                                        } else if live_is_airplay {
                                            ios_badge(
                                                ui,
                                                Some(IosIcon::AirPlay),
                                                "AirPlay",
                                                pal.accent,
                                            );
                                        }
                                    } else {
                                        if dev.has_usb {
                                            ios_badge(ui, Some(IosIcon::Usb), "USB", pal.accent);
                                        }
                                        if dev.has_wifi {
                                            ios_badge(ui, Some(IosIcon::Wifi), "Wi-Fi", pal.green);
                                        }
                                    }
                                });
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{} · iOS {}",
                                        dev.model, dev.ios_version
                                    ))
                                    .size(12.2)
                                    .color(pal.text_secondary),
                                );
                            });
                        });

                        // Single clean primary CTA (auto USB when plugged, else Wi-Fi)
                        ui.allocate_ui(Vec2::new(right_w, card_h), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(12.0);
                                ui.add_enabled_ui(!is_busy, |ui| {
                                    if is_live {
                                        if ios_button(
                                            ui,
                                            s.btn_disconnect,
                                            None,
                                            IosButtonStyle::Destructive,
                                            Some(right_w),
                                            34.0,
                                            pal,
                                        )
                                        .clicked()
                                        {
                                            intents.push(UiIntent::StopMirror);
                                        }
                                    } else if ios_button(
                                        ui,
                                        s.btn_connect,
                                        None,
                                        IosButtonStyle::Primary,
                                        Some(right_w),
                                        34.0,
                                        pal,
                                    )
                                    .on_hover_text(if dev.has_usb {
                                        s.tooltip_connect_usb
                                    } else {
                                        s.tooltip_connect_wifi
                                    })
                                    .clicked()
                                    {
                                        let pref_conn = if dev.has_usb {
                                            ConnectionType::Usb
                                        } else {
                                            ConnectionType::Wifi
                                        };
                                        intents.push(UiIntent::StartMirror(
                                            HubMirrorRequest::Device {
                                                udid: dev.udid.clone(),
                                                connection: pref_conn,
                                                ip: dev.wifi_ip.clone(),
                                            },
                                        ));
                                    }
                                });
                            });
                        });
                    });
                });
            ui.add_space(10.0);
        }
    }

    if phone_live.is_some() {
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
        return;
    }

    if let Some(error) = connect_error {
        draw_connect_error(ui, pal, lang, error, intents);
    }

    // 4. Contextual Setup — ONLY shown for steps that are NOT done yet!
    if let Some(primary) = devices.first() {
        let need_dev_mode = primary.developer_mode == Some(false);
        let need_activate = primary.has_usb && !primary.ddi_mounted;
        let need_wifi_pair = primary.has_usb && !primary.wifi_paired;

        if need_dev_mode || need_activate || need_wifi_pair {
            ui.label(
                RichText::new(s.section_setup_required)
                    .size(11.2)
                    .strong()
                    .color(pal.text_tertiary),
            );
            ui.add_space(6.0);

            glass_card_full(ui, pal, |ui| {
                ui.add_enabled_ui(!is_busy, |ui| {
                    let mut drew_any = false;

                    if need_dev_mode {
                        drew_any = true;
                        ios_split_row(
                            ui,
                            116.0,
                            12.0,
                            |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    ui.vertical(|ui| {
                                        ui.add_space(2.0);
                                        paint_ios_settings_icon(
                                            ui,
                                            IosIcon::DeveloperMode,
                                            Color32::from_rgb(94, 92, 230),
                                        );
                                    });
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(s.setup_dev_mode_title)
                                                .size(13.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(s.setup_dev_mode_desc)
                                                .size(11.6)
                                                .color(pal.text_secondary),
                                        );
                                    });
                                });
                            },
                            |ui| {
                                ui.add_space(4.0);
                                if ios_button(
                                    ui,
                                    s.btn_reveal_dev_mode,
                                    None,
                                    IosButtonStyle::Secondary,
                                    Some(114.0),
                                    30.0,
                                    pal,
                                )
                                .clicked()
                                {
                                    intents.push(UiIntent::RevealDeveloperMode);
                                }
                            },
                        );
                    }

                    if need_activate {
                        if drew_any {
                            ios_hairline(ui, pal, 38.0);
                        }
                        drew_any = true;
                        ios_split_row(
                            ui,
                            104.0,
                            12.0,
                            |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    ui.vertical(|ui| {
                                        ui.add_space(2.0);
                                        paint_ios_settings_icon(
                                            ui,
                                            IosIcon::DiskImage,
                                            Color32::from_rgb(255, 159, 10),
                                        );
                                    });
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(s.setup_activate_title)
                                                .size(13.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(s.setup_activate_desc)
                                                .size(11.6)
                                                .color(pal.text_secondary),
                                        );
                                    });
                                });
                            },
                            |ui| {
                                ui.add_space(4.0);
                                if ios_button(
                                    ui,
                                    s.btn_activate,
                                    None,
                                    IosButtonStyle::Secondary,
                                    Some(100.0),
                                    30.0,
                                    pal,
                                )
                                .clicked()
                                {
                                    intents.push(UiIntent::MountDdi);
                                }
                            },
                        );
                    }

                    if need_wifi_pair {
                        if drew_any {
                            ios_hairline(ui, pal, 38.0);
                        }
                        ios_split_row(
                            ui,
                            104.0,
                            12.0,
                            |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    ui.vertical(|ui| {
                                        ui.add_space(2.0);
                                        paint_ios_settings_icon(
                                            ui,
                                            IosIcon::Wifi,
                                            Color32::from_rgb(48, 209, 88),
                                        );
                                    });
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(s.setup_wifi_title)
                                                .size(13.5)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(s.setup_wifi_desc)
                                                .size(11.6)
                                                .color(pal.text_secondary),
                                        );
                                    });
                                });
                            },
                            |ui| {
                                ui.add_space(4.0);
                                if ios_button(
                                    ui,
                                    s.btn_pair_wifi,
                                    None,
                                    IosButtonStyle::Secondary,
                                    Some(100.0),
                                    30.0,
                                    pal,
                                )
                                .clicked()
                                {
                                    intents.push(UiIntent::WifiPair);
                                }
                            },
                        );
                    }
                });
            });
            ui.add_space(10.0);
        }
    }
}

/// Buttons and volume for a running session.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_live_controls(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    phone_live: Option<&(String, f32, f32, u32, String, bool, bool)>,
    live_snap: Option<&mirra_core::TelemetrySnapshot>,
    recovery_note: Option<&str>,
    can_retry_wifi: bool,
    config: &mut MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    if let Some((_, _fps, _dec_ms, _kbps, backend, on_top, is_land)) = phone_live {
        let is_recovering = is_transient_backend(backend);
        if is_recovering || recovery_note.is_some() {
            glass_card_full(ui, pal, |ui| {
                ios_split_row(
                    ui,
                    118.0,
                    12.0,
                    |ui| {
                        ui.label(
                            RichText::new(s.recovering_title)
                                .size(13.0)
                                .strong()
                                .color(pal.amber),
                        );
                        if let Some(note) = recovery_note {
                            ui.add_space(2.0);
                            ui.label(RichText::new(note).size(11.6).color(pal.text_secondary));
                        }
                    },
                    |ui| {
                        if can_retry_wifi {
                            if ios_button(
                                ui,
                                s.btn_retry_wifi,
                                None,
                                IosButtonStyle::Primary,
                                Some(116.0),
                                30.0,
                                pal,
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::RetryWifiNow);
                            }
                        }
                    },
                );
            });
            ui.add_space(10.0);
        }

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(s.section_quick_controls)
                    .size(11.2)
                    .strong()
                    .color(pal.text_tertiary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let adaptive_badge = live_snap
                    .map(|snap| snap.adaptive_status(lang))
                    .filter(|txt| !txt.is_empty());
                if is_recovering {
                    ui.label(
                        RichText::new(s.status_reconnecting)
                            .size(11.5)
                            .color(pal.amber),
                    );
                } else if let Some(adp) = adaptive_badge {
                    let is_warn = adp.contains("Mạng yếu")
                        || adp.contains("khôi phục")
                        || adp.contains("Weak network")
                        || adp.contains("Recovering");
                    ui.label(RichText::new(adp).size(11.5).color(if is_warn {
                        pal.amber
                    } else {
                        pal.text_secondary
                    }));
                }
            });
        });
        ui.add_space(6.0);

        let gap = 8.0;
        let tile_w = ((ui.available_width() - gap * 3.0) / 4.0).max(74.0);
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
                s.tile_apps,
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
                s.tile_lock,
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
                IosIcon::Camera,
                s.tile_shot,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneScreenshot);
            }
        });
        ui.add_space(gap);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Pin,
                s.tile_pin,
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
                IosIcon::ZoomOut,
                s.tile_zoom_out,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneScale(-65.0));
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::ZoomIn,
                s.tile_zoom_in,
                false,
                false,
                pal,
            )
            .clicked()
            {
                intents.push(UiIntent::PhoneScale(65.0));
            }
            if ios_control_tile(
                ui,
                tile_w,
                tile_h,
                IosIcon::Rotate,
                s.tile_rotate,
                *is_land,
                false,
                pal,
            )
            .on_hover_text(s.tooltip_rotate)
            .clicked()
            {
                intents.push(UiIntent::PhoneRotate);
            }
        });
        ui.add_space(10.0);

        // Live Audio Card (clean, zero technical jargon)
        glass_card_full(ui, pal, |ui| {
            ui.horizontal(|ui| {
                let vol_icon = if !config.enable_audio || config.audio_muted {
                    IosIcon::VolumeOff
                } else {
                    IosIcon::VolumeOn
                };
                let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    ic_rect,
                    vol_icon,
                    if config.enable_audio && !config.audio_muted {
                        pal.accent
                    } else {
                        pal.text_tertiary
                    },
                );
                ui.add_space(2.0);
                let status_lbl = if !config.enable_audio {
                    s.audio_status_off
                } else if config.audio_muted {
                    s.audio_status_muted
                } else {
                    s.audio_status_on
                };
                ui.label(
                    RichText::new(status_lbl)
                        .size(13.0)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_switch(ui, &mut config.enable_audio, pal).changed() {
                        intents.push(UiIntent::SaveConfig);
                    }
                    if config.enable_audio {
                        ui.add_space(4.0);
                        let style = if config.audio_muted {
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
                            None,
                            style,
                            None,
                            26.0,
                            pal,
                        )
                        .clicked()
                        {
                            config.audio_muted = !config.audio_muted;
                            intents.push(UiIntent::SaveConfig);
                        }
                    }
                });
            });
            if config.enable_audio {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let mut pct = (config.audio_volume * 100.0).round() as u32;
                    let track_w = (ui.available_width() - 46.0).max(120.0);
                    let resp = ui
                        .scope(|ui| {
                            ui.spacing_mut().slider_width = track_w;
                            ui.add(
                                egui::Slider::new(&mut pct, 0..=100)
                                    .show_value(false)
                                    .trailing_fill(true),
                            )
                        })
                        .inner;
                    if resp.changed() {
                        config.audio_volume = (pct as f32 / 100.0).clamp(0.0, 1.0);
                        if config.audio_volume > 0.0 && config.audio_muted {
                            config.audio_muted = false;
                        }
                    }
                    if resp.drag_stopped() {
                        intents.push(UiIntent::SaveConfig);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{pct}%"))
                                .size(12.2)
                                .strong()
                                .color(pal.accent_text),
                        );
                    });
                });
            }
        });
    }
}

/// The last connection error and the button that helps with it.
pub(super) fn draw_connect_error(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    loc_err: &mirra_core::LocalizedError,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(loc_err.title(lang))
                    .size(13.2)
                    .strong()
                    .color(pal.red),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_button(
                    ui,
                    s.btn_close,
                    None,
                    IosButtonStyle::Subtle,
                    None,
                    24.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::DismissConnectError);
                }
            });
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(loc_err.message(lang))
                .size(12.0)
                .color(pal.text_secondary),
        );
        if let Some(btn_label) = loc_err.action.button_label(lang) {
            ui.add_space(9.0);
            ui.horizontal(|ui| {
                if ios_button(
                    ui,
                    btn_label,
                    None,
                    IosButtonStyle::Primary,
                    None,
                    30.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::DismissConnectError);
                    match loc_err.action {
                        mirra_core::ErrorAction::OpenAirPlay => {
                            intents.push(UiIntent::StartMirror(HubMirrorRequest::AirPlay));
                        }
                        mirra_core::ErrorAction::OpenDoctor => {
                            intents.push(UiIntent::OpenDoctorTab);
                        }
                        mirra_core::ErrorAction::RevealDeveloperMode => {
                            intents.push(UiIntent::RevealDeveloperMode);
                        }
                        mirra_core::ErrorAction::MountDdi => {
                            intents.push(UiIntent::MountDdi);
                        }
                        mirra_core::ErrorAction::WifiPair => {
                            intents.push(UiIntent::WifiPair);
                        }
                        mirra_core::ErrorAction::RescanDevices => {
                            intents.push(UiIntent::RescanDevices);
                        }
                        mirra_core::ErrorAction::None => {}
                    }
                }
            });
        }
    });
    ui.add_space(10.0);
}
