use crate::hub::model::{FileBridgeSubTab, FileBridgeUiState, UiIntent};
use crate::i18n::{
    fmt_download_selected, fmt_download_summary, fmt_media_subtab, fmt_root_folder,
    fmt_storage_line, fmt_transfer_progress, fmt_upload_summary, strings,
};
use crate::ios_ui::{
    glass_card_full, ios_badge, ios_button, ios_hairline, ios_segmented_control, paint_icon,
    IosButtonStyle, IosIcon, IosPalette,
};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Vec2,
};
use mirra_core::{
    default_file_bridge_export_dir, format_bytes_human, FileBridgeTransport,
    FileBridgeTransportMode, MediaFilter, MediaItem, MediaKind, MediaViewMode, MirraConfig,
    ResolvedLanguage, TransferDirection,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn draw_ios_files_tab(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    config: &MirraConfig,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    let export_dir = config
        .file_bridge_export_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_file_bridge_export_dir);
    let transferring = state.transfer_progress.is_some();

    // 1. Compact Header Row
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(s.section_files_media)
                .size(11.2)
                .strong()
                .color(pal.text_tertiary),
        );
        if let Some(ref ov) = state.overview {
            let (icon, col) = match ov.storage.transport {
                FileBridgeTransport::Usb => (IosIcon::Usb, pal.accent),
                FileBridgeTransport::Wifi => (IosIcon::Wifi, pal.green),
            };
            let badge = ios_badge(ui, Some(icon), ov.storage.transport.label_vi(), col);
            if !ov.storage.transport_detail_vi.is_empty() {
                badge.on_hover_text(&ov.storage.transport_detail_vi);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if state.loading {
                ui.add(egui::Spinner::new().size(15.0).color(pal.accent_text));
            } else {
                ui.add_enabled_ui(!transferring, |ui| {
                    if ios_button(
                        ui,
                        s.btn_refresh,
                        Some(IosIcon::Refresh),
                        IosButtonStyle::Secondary,
                        None,
                        26.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::RefreshFileBridge);
                    }
                });
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(!transferring && !state.loading, |ui| {
                let mut mode = config.file_bridge_transport;
                ui.allocate_ui(Vec2::new(186.0, 26.0), |ui| {
                    if ios_segmented_control(
                        ui,
                        "seg_files_transport",
                        &mut mode,
                        &[
                            (
                                FileBridgeTransportMode::Auto,
                                FileBridgeTransportMode::Auto.label(lang),
                            ),
                            (FileBridgeTransportMode::Usb, "USB"),
                            (FileBridgeTransportMode::Wifi, "Wi-Fi"),
                        ],
                        26.0,
                        pal,
                    ) {
                        intents.push(UiIntent::SetFileBridgeTransport(mode));
                    }
                });
            });
        });
    });
    ui.add_space(6.0);

    // 2. Active Transfer Progress Card (drag-and-drop is now rendered as a full-window AirDrop overlay!)
    if let Some(ref prog) = state.transfer_progress {
        glass_card_full(ui, pal, |ui| {
            ui.horizontal(|ui| {
                let title = match prog.direction {
                    TransferDirection::Download => s.transfer_downloading,
                    TransferDirection::Upload => s.transfer_uploading,
                };
                ui.label(
                    RichText::new(title)
                        .size(12.6)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_button(
                        ui,
                        s.btn_cancel,
                        None,
                        IosButtonStyle::Destructive,
                        None,
                        24.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::CancelTransfer);
                    }
                    ui.add_space(6.0);
                    let speed_s = if prog.speed_mbps >= 0.1 {
                        format!("{:.1} MB/s", prog.speed_mbps)
                    } else {
                        s.transfer_preparing.to_string()
                    };
                    ui.label(
                        RichText::new(fmt_transfer_progress(
                            lang,
                            prog.files_done,
                            prog.files_total,
                            &speed_s,
                        ))
                        .size(11.5)
                        .color(pal.accent_text),
                    );
                });
            });
            ui.add_space(5.0);
            paint_progress_bar(ui, prog.fraction(), pal.accent, pal);
            if !prog.current_file.is_empty() {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(&prog.current_file)
                        .size(11.2)
                        .color(pal.text_tertiary),
                );
            }
        });
        ui.add_space(6.0);
    } else if let Some(ref sum) = state.last_summary.clone() {
        // 4. Completed Transfer Summary Banner
        glass_card_full(ui, pal, |ui| {
            ui.horizontal(|ui| {
                let (badge_txt, badge_col) = if sum.cancelled {
                    (s.transfer_cancelled_badge, pal.amber)
                } else {
                    (s.transfer_done_badge, pal.green)
                };
                ios_badge(ui, None, badge_txt, badge_col);
                ui.add_space(4.0);
                let msg = match sum.direction {
                    TransferDirection::Download => fmt_download_summary(
                        lang,
                        sum.files_transferred,
                        &format_bytes_human(sum.bytes_transferred),
                        sum.files_skipped,
                    ),
                    TransferDirection::Upload => {
                        fmt_upload_summary(lang, sum.files_transferred, &sum.destination_label)
                    }
                };
                ui.label(RichText::new(msg).size(12.0).color(pal.text_primary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_button(
                        ui,
                        s.btn_close,
                        None,
                        IosButtonStyle::Subtle,
                        None,
                        22.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::DismissTransferSummary);
                    }
                    if let Some(ref dir) = sum.destination_dir {
                        ui.add_space(4.0);
                        if ios_button(
                            ui,
                            s.btn_open_folder,
                            Some(IosIcon::FolderOpen),
                            IosButtonStyle::Secondary,
                            None,
                            22.0,
                            pal,
                        )
                        .clicked()
                        {
                            intents.push(UiIntent::OpenExportFolder(dir.clone()));
                        }
                    }
                });
            });
        });
        ui.add_space(6.0);
    }

    // 5. Empty / Loading / Error states when overview isn't loaded yet
    let Some(overview) = state.overview.as_ref().map(Arc::clone) else {
        glass_card_full(ui, pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(18.0);
                if state.loading {
                    ui.add(egui::Spinner::new().size(24.0).color(pal.accent_text));
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(s.files_loading)
                            .size(13.4)
                            .color(pal.text_secondary),
                    );
                } else {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    paint_icon(ui.painter(), r, IosIcon::Folder, pal.accent);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(s.files_empty_title)
                            .size(14.8)
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.add_space(4.0);
                    let desc = state.error.as_deref().unwrap_or(s.files_empty_desc);
                    ui.label(
                        RichText::new(desc)
                            .size(12.2)
                            .color(if state.error.is_some() {
                                pal.amber
                            } else {
                                pal.text_secondary
                            }),
                    );
                    ui.add_space(12.0);
                    if ios_button(
                        ui,
                        s.btn_load_list,
                        Some(IosIcon::Refresh),
                        IosButtonStyle::Primary,
                        None,
                        34.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::RefreshFileBridge);
                    }
                }
                ui.add_space(14.0);
            });
        });
        return;
    };

    if let Some(ref err) = state.error {
        glass_card_full(ui, pal, |ui| {
            ui.label(RichText::new(err).size(11.8).color(pal.amber));
        });
        ui.add_space(6.0);
    }

    // 6. Compact Storage + Save Destination Card (leaves maximum height for the file list!)
    let full_w = ui.available_width();
    Frame::new()
        .fill(pal.card_bg)
        .stroke(Stroke::new(1.0_f32, pal.card_border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_min_width((full_w - 28.0).max(100.0));
            if overview.storage.total_bytes > 0 {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&overview.storage.device_name)
                            .size(12.8)
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(fmt_storage_line(
                                lang,
                                &format_bytes_human(overview.storage.used_bytes()),
                                &format_bytes_human(overview.storage.total_bytes),
                                &format_bytes_human(overview.storage.free_bytes),
                            ))
                            .size(11.3)
                            .color(pal.text_secondary),
                        );
                    });
                });
                ui.add_space(4.0);
                let ratio = overview.storage.used_ratio();
                let bar_col = if ratio >= 0.94 {
                    pal.red
                } else if ratio >= 0.84 {
                    pal.amber
                } else {
                    pal.accent
                };
                paint_progress_bar(ui, ratio, bar_col, pal);
                ui.add_space(6.0);
            }

            ui.horizontal(|ui| {
                let short_dest = compact_path_display(&export_dir);
                ui.label(
                    RichText::new(s.files_save_to)
                        .size(11.8)
                        .color(pal.text_tertiary),
                );
                ui.label(RichText::new(short_dest).size(11.8).color(pal.text_primary))
                    .on_hover_text(export_dir.display().to_string());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ios_button(
                        ui,
                        s.btn_change,
                        None,
                        IosButtonStyle::Subtle,
                        None,
                        22.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::PickExportFolder);
                    }
                    ui.add_space(4.0);
                    if ios_button(
                        ui,
                        s.btn_open,
                        Some(IosIcon::FolderOpen),
                        IosButtonStyle::Subtle,
                        None,
                        22.0,
                        pal,
                    )
                    .clicked()
                    {
                        intents.push(UiIntent::OpenExportFolder(export_dir.clone()));
                    }
                });
            });
        });
    ui.add_space(8.0);

    // 7. Mode Switcher (Photos & Videos vs Dedicated Mirra Folder)
    let media_lbl = fmt_media_subtab(lang, overview.media.len());
    let prev_sub = state.sub_tab;
    ios_segmented_control(
        ui,
        "seg_files_subtab",
        &mut state.sub_tab,
        &[
            (FileBridgeSubTab::Media, media_lbl.as_str()),
            (FileBridgeSubTab::Apps, s.files_subtab_mirra_dir),
        ],
        32.0,
        pal,
    );
    if state.sub_tab != prev_sub
        && state.sub_tab == FileBridgeSubTab::Apps
        && state.selected_app_bundle.is_none()
    {
        if let Some(preferred) = pick_initial_app(&overview.apps, config) {
            state.selected_app_bundle = Some(preferred.clone());
            let initial_dir = config
                .file_bridge_default_dir
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "/Documents/Mirra".to_string());
            state.current_app_dir = initial_dir;
            intents.push(UiIntent::SelectShareableApp(preferred));
        }
    }
    ui.add_space(8.0);

    match state.sub_tab {
        FileBridgeSubTab::Media => draw_media_subview(
            ui,
            pal,
            lang,
            state,
            &overview.media,
            config.file_bridge_media_view,
            transferring,
            intents,
        ),
        FileBridgeSubTab::Apps => draw_apps_subview(
            ui,
            pal,
            lang,
            state,
            &overview.apps,
            config,
            transferring,
            intents,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_media_subview(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    all_media: &[MediaItem],
    view_mode: MediaViewMode,
    transferring: bool,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    // Inline Preview Panel (shown when user clicks any photo or video row)
    if state.preview.is_some() {
        draw_media_preview_card(ui, pal, lang, state, transferring, intents);
        ui.add_space(8.0);
    }

    // Filter Segmented Control
    if ios_segmented_control(
        ui,
        "seg_media_filter",
        &mut state.media_filter,
        &[
            (MediaFilter::All, MediaFilter::All.label(lang)),
            (MediaFilter::Photos, MediaFilter::Photos.label(lang)),
            (MediaFilter::Videos, MediaFilter::Videos.label(lang)),
        ],
        28.0,
        pal,
    ) || state.filtered_media_filter != state.media_filter
        || (state.filtered_media_indices.is_empty()
            && !all_media.is_empty()
            && state.media_filter == MediaFilter::All)
    {
        state.rebuild_filtered_media();
    }
    ui.add_space(6.0);

    let filtered_len = state.filtered_media_indices.len();
    let selected_count = state.ensure_selected_filtered_count(all_media);

    // Action Toolbar — only display Download Selected (N) when 1+ items are checked
    ui.horizontal(|ui| {
        let all_selected = filtered_len > 0 && selected_count == filtered_len;
        if ios_button(
            ui,
            if all_selected {
                s.btn_deselect_all
            } else {
                s.btn_select_all
            },
            None,
            IosButtonStyle::Subtle,
            None,
            26.0,
            pal,
        )
        .clicked()
        {
            state.toggle_select_all_filtered(all_media, !all_selected);
        }

        ui.add_space(6.0);
        let mut cur_view = view_mode;
        ui.allocate_ui(Vec2::new(124.0, 26.0), |ui| {
            if ios_segmented_control(
                ui,
                "seg_media_view_mode",
                &mut cur_view,
                &[
                    (MediaViewMode::Grid, MediaViewMode::Grid.label(lang)),
                    (MediaViewMode::List, MediaViewMode::List.label(lang)),
                ],
                26.0,
                pal,
            ) {
                intents.push(UiIntent::SetMediaViewMode(cur_view));
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(!transferring && filtered_len > 0, |ui| {
                if ios_button(
                    ui,
                    s.btn_backup_new_photos,
                    Some(IosIcon::Download),
                    IosButtonStyle::Primary,
                    None,
                    26.0,
                    pal,
                )
                .on_hover_text(s.tooltip_backup_new_photos)
                .clicked()
                {
                    let items: Vec<MediaItem> = state
                        .filtered_media_indices
                        .iter()
                        .filter_map(|&i| all_media.get(i).cloned())
                        .collect();
                    intents.push(UiIntent::ExportSelectedMedia {
                        items,
                        skip_existing: true,
                    });
                }
            });
            if selected_count > 0 {
                ui.add_space(6.0);
                ui.add_enabled_ui(!transferring, |ui| {
                    let lbl = fmt_download_selected(lang, selected_count);
                    if ios_button(ui, &lbl, None, IosButtonStyle::Secondary, None, 26.0, pal)
                        .clicked()
                    {
                        let chosen: Vec<MediaItem> = state
                            .filtered_media_indices
                            .iter()
                            .filter_map(|&i| all_media.get(i))
                            .filter(|m| state.selected_media.contains(&m.remote_path))
                            .cloned()
                            .collect();
                        intents.push(UiIntent::ExportSelectedMedia {
                            items: chosen,
                            skip_existing: false,
                        });
                    }
                });
            }
        });
    });
    ui.add_space(6.0);

    // Tall Virtualized Media List Card (~9-11 rows visible when preview closed; ~5-6 when preview open)
    let full_w = ui.available_width();
    Frame::new()
        .fill(pal.card_bg)
        .stroke(Stroke::new(1.0_f32, pal.card_border))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width((full_w - 28.0).max(100.0));
            if filtered_len == 0 {
                ui.vertical_centered(|ui| {
                    ui.add_space(22.0);
                    ui.label(
                        RichText::new(s.files_no_media_in_filter)
                            .size(12.6)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(22.0);
                });
                return;
            }

            let list_h = if state.preview.is_some() {
                (ui.available_height() - 10.0).clamp(150.0, 220.0)
            } else {
                (ui.available_height() - 10.0).clamp(240.0, 410.0)
            };
            let active_preview_path = state.preview.as_ref().map(|p| p.item.remote_path.clone());

            match view_mode {
                MediaViewMode::Grid => draw_media_grid(
                    ui,
                    pal,
                    lang,
                    state,
                    all_media,
                    filtered_len,
                    list_h,
                    active_preview_path.as_deref(),
                    intents,
                ),
                MediaViewMode::List => draw_media_list(
                    ui,
                    pal,
                    lang,
                    state,
                    all_media,
                    filtered_len,
                    list_h,
                    active_preview_path.as_deref(),
                    intents,
                ),
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_media_grid(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    all_media: &[MediaItem],
    filtered_len: usize,
    list_h: f32,
    active_preview_path: Option<&str>,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    state.upload_pending_thumbs(ui.ctx());
    state.thumb_wanted.clear();

    const COLS: usize = 4;
    const GAP: f32 = 8.0;
    let avail_w = (ui.available_width() - 10.0).max(200.0);
    let tile_size = ((avail_w - GAP * (COLS as f32 - 1.0)) / COLS as f32)
        .floor()
        .clamp(84.0, 124.0);
    let row_h = tile_size + GAP;
    let total_rows = filtered_len.div_ceil(COLS);
    let any_selected = !state.selected_media.is_empty();

    let mut any_in_flight_visible = false;
    let mut visible_range = state.thumb_visible_range;

    egui::ScrollArea::vertical()
        .id_salt("media_grid_scroll")
        .max_height(list_h)
        .auto_shrink([false, false])
        .show_rows(ui, row_h, total_rows, |ui, row_range| {
            visible_range = (row_range.start, row_range.end);
            for grid_row in row_range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    for col in 0..COLS {
                        let flat_idx = grid_row * COLS + col;
                        let Some(&media_idx) = state.filtered_media_indices.get(flat_idx) else {
                            break;
                        };
                        let Some(item) = all_media.get(media_idx) else {
                            continue;
                        };

                        if state.thumb_in_flight.contains(&item.remote_path) {
                            any_in_flight_visible = true;
                        } else if !state.thumb_textures.contains_key(&item.remote_path)
                            && state.thumb_wanted.len() < 20
                        {
                            // Queue visible uncached tiles for lazy background loading
                            state.thumb_wanted.push(item.remote_path.clone());
                        }

                        let checked = state.selected_media.contains(&item.remote_path);
                        let already_local = state
                            .local_exported_files
                            .get(&item.name)
                            .map(|&sz| {
                                if item.size_bytes > 0 {
                                    sz == item.size_bytes
                                } else {
                                    sz > 0
                                }
                            })
                            .unwrap_or(false);
                        let is_previewing = active_preview_path == Some(item.remote_path.as_str());

                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::splat(tile_size), Sense::click());
                        let hovered = resp.hovered();
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }

                        let tile_r = CornerRadius::same(12);
                        let tile_bg = if pal.is_dark {
                            Color32::from_rgb(24, 27, 36)
                        } else {
                            Color32::from_rgb(236, 239, 246)
                        };
                        ui.painter().rect_filled(rect, tile_r, tile_bg);

                        // Paint decoded square thumbnail (touching LRU recency) OR clean placeholder/fallback
                        let tex_state = state
                            .thumb_textures
                            .get(&item.remote_path)
                            .map(|opt| opt.as_ref().map(|t| t.id()));
                        match tex_state {
                            Some(Some(tid)) => {
                                state.touch_thumb_lru(&item.remote_path);
                                egui::Image::new(egui::load::SizedTexture::new(
                                    tid,
                                    Vec2::splat(tile_size),
                                ))
                                .corner_radius(tile_r)
                                .paint_at(ui, rect);
                            }
                            Some(None) => {
                                // Confirmed no pre-generated thumbnail on iPhone -> clean icon + short name
                                let (ic, ic_col) = match item.kind {
                                    MediaKind::Photo => (IosIcon::Image, pal.accent),
                                    MediaKind::Video => {
                                        (IosIcon::Film, Color32::from_rgb(191, 90, 242))
                                    }
                                };
                                let ic_rect = Rect::from_center_size(
                                    Pos2::new(rect.center().x, rect.center().y - 10.0),
                                    Vec2::splat(24.0),
                                );
                                paint_icon(ui.painter(), ic_rect, ic, ic_col);
                                let short = compact_tile_name(&item.name);
                                ui.painter().text(
                                    Pos2::new(rect.center().x, rect.center().y + 14.0),
                                    Align2::CENTER_CENTER,
                                    short,
                                    FontId::proportional(10.0),
                                    pal.text_secondary,
                                );
                            }
                            None => {
                                // Loading shimmer placeholder
                                let ic = match item.kind {
                                    MediaKind::Photo => IosIcon::Image,
                                    MediaKind::Video => IosIcon::Film,
                                };
                                let ic_rect =
                                    Rect::from_center_size(rect.center(), Vec2::splat(22.0));
                                paint_icon(
                                    ui.painter(),
                                    ic_rect,
                                    ic,
                                    Color32::from_rgba_unmultiplied(
                                        pal.text_tertiary.r(),
                                        pal.text_tertiary.g(),
                                        pal.text_tertiary.b(),
                                        120,
                                    ),
                                );
                            }
                        }

                        // Subtle bottom metadata pill (Video icon + file size)
                        if item.kind == MediaKind::Video || item.size_bytes > 0 {
                            let strip = Rect::from_min_max(
                                Pos2::new(rect.left() + 4.0, rect.bottom() - 21.0),
                                Pos2::new(rect.right() - 4.0, rect.bottom() - 4.0),
                            );
                            ui.painter().rect_filled(
                                strip,
                                CornerRadius::same(7),
                                Color32::from_rgba_unmultiplied(10, 12, 18, 155),
                            );
                            if item.kind == MediaKind::Video {
                                let v_rect = Rect::from_center_size(
                                    Pos2::new(strip.left() + 10.0, strip.center().y),
                                    Vec2::splat(11.0),
                                );
                                paint_icon(ui.painter(), v_rect, IosIcon::Film, Color32::WHITE);
                            }
                            if item.size_bytes > 0 {
                                ui.painter().text(
                                    Pos2::new(strip.right() - 5.0, strip.center().y),
                                    Align2::RIGHT_CENTER,
                                    format_bytes_human(item.size_bytes),
                                    FontId::proportional(9.8),
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 235),
                                );
                            }
                        }

                        // Top-right green dot when already exported locally
                        if already_local {
                            let dot_center = Pos2::new(rect.right() - 10.0, rect.top() + 10.0);
                            ui.painter().circle_filled(dot_center, 5.2, Color32::WHITE);
                            ui.painter().circle_filled(dot_center, 3.8, pal.green);
                        }

                        // Top-left Apple Photos selection ring / checkmark
                        let check_hit = Rect::from_min_size(rect.left_top(), Vec2::splat(28.0));
                        let check_center = Pos2::new(rect.left() + 13.0, rect.top() + 13.0);
                        if checked {
                            ui.painter().circle_filled(check_center, 9.0, pal.accent);
                            ui.painter().circle_stroke(
                                check_center,
                                9.0,
                                Stroke::new(1.2_f32, Color32::WHITE),
                            );
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(check_center, Vec2::splat(11.0)),
                                IosIcon::Check,
                                Color32::WHITE,
                            );
                        } else if hovered || any_selected {
                            ui.painter().circle_filled(
                                check_center,
                                8.5,
                                Color32::from_rgba_unmultiplied(15, 18, 26, 110),
                            );
                            ui.painter().circle_stroke(
                                check_center,
                                8.5,
                                Stroke::new(
                                    1.2_f32,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                                ),
                            );
                        }

                        // Border stroke (vivid blue when selected/previewing)
                        let (stroke_w, stroke_col) = if checked || is_previewing {
                            (2.2_f32, pal.accent)
                        } else if hovered {
                            (1.2_f32, pal.shell_border)
                        } else {
                            (0.8_f32, pal.card_border)
                        };
                        ui.painter().rect_stroke(
                            rect,
                            tile_r,
                            Stroke::new(stroke_w, stroke_col),
                            StrokeKind::Inside,
                        );

                        // Click handling: top-left circle toggles multi-select; center opens preview
                        if resp.clicked() {
                            let clicked_check = resp
                                .interact_pointer_pos()
                                .map(|pos| check_hit.contains(pos))
                                .unwrap_or(false);
                            if clicked_check {
                                if checked {
                                    state.deselect_media_path(&item.remote_path);
                                } else {
                                    state.select_media_path(item.remote_path.clone());
                                }
                            } else {
                                intents.push(UiIntent::PreviewMedia(item.clone()));
                            }
                        }

                        let mut tip = item.name.clone();
                        if !item.modified_label.is_empty() {
                            tip.push_str(" · ");
                            tip.push_str(&item.modified_label);
                        }
                        if item.size_bytes > 0 {
                            tip.push_str(" · ");
                            tip.push_str(&format_bytes_human(item.size_bytes));
                        }
                        if already_local {
                            tip.push_str(&format!(" ({})", s.files_saved_badge));
                        }
                        tip.push_str(s.files_grid_tip_hint);
                        resp.on_hover_text(tip);
                    }
                });
                ui.add_space(GAP * 0.5);
            }
        });

    if visible_range != state.thumb_visible_range {
        state.thumb_visible_range = visible_range;
        state.thumb_last_scroll_at = Some(Instant::now());
    }
    if state.thumb_worker_busy && !any_in_flight_visible && !state.thumb_wanted.is_empty() {
        state.thumb_viewport_stale = true;
    }
    if !state.thumb_wanted.is_empty() {
        if let Some(last_scroll) = state.thumb_last_scroll_at {
            if last_scroll.elapsed() < Duration::from_millis(100) {
                ui.ctx().request_repaint_after(Duration::from_millis(20));
            }
        }
    }
}

fn compact_tile_name(name: &str) -> String {
    if name.chars().count() <= 13 {
        name.to_string()
    } else {
        let mut s: String = name.chars().take(10).collect();
        s.push('…');
        s
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_media_list(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    all_media: &[MediaItem],
    filtered_len: usize,
    list_h: f32,
    active_preview_path: Option<&str>,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    let row_h = 32.0;
    egui::ScrollArea::vertical()
        .id_salt("media_list_scroll")
        .max_height(list_h)
        .auto_shrink([false, false])
        .show_rows(ui, row_h, filtered_len, |ui, row_range| {
            for row_idx in row_range {
                let Some(&media_idx) = state.filtered_media_indices.get(row_idx) else {
                    continue;
                };
                let Some(item) = all_media.get(media_idx) else {
                    continue;
                };
                let mut checked = state.selected_media.contains(&item.remote_path);
                let already_local = state
                    .local_exported_files
                    .get(&item.name)
                    .map(|&sz| {
                        if item.size_bytes > 0 {
                            sz == item.size_bytes
                        } else {
                            sz > 0
                        }
                    })
                    .unwrap_or(false);
                let is_previewing = active_preview_path == Some(item.remote_path.as_str());

                ui.horizontal(|ui| {
                    ui.set_height(row_h - 4.0);
                    if ui.checkbox(&mut checked, "").changed() {
                        if checked {
                            state.select_media_path(item.remote_path.clone());
                        } else {
                            state.deselect_media_path(&item.remote_path);
                        }
                    }
                    let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    let (ic, ic_col) = match item.kind {
                        MediaKind::Photo => (IosIcon::Image, pal.accent),
                        MediaKind::Video => (IosIcon::Film, Color32::from_rgb(191, 90, 242)),
                    };
                    paint_icon(ui.painter(), ic_rect, ic, ic_col);

                    let name_col = if is_previewing {
                        pal.accent
                    } else {
                        pal.text_primary
                    };
                    let name_resp = ui
                        .add(
                            egui::Label::new(RichText::new(&item.name).size(12.5).color(name_col))
                                .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.files_click_to_preview);
                    if name_resp.clicked() {
                        intents.push(UiIntent::PreviewMedia(item.clone()));
                    }
                    if already_local {
                        ios_badge(ui, None, s.files_saved_badge, pal.green);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if item.size_bytes > 0 {
                            ui.label(
                                RichText::new(format_bytes_human(item.size_bytes))
                                    .size(11.4)
                                    .strong()
                                    .color(pal.text_secondary),
                            );
                        } else {
                            ui.label(RichText::new("—").size(11.4).color(pal.text_tertiary));
                        }
                        if !item.modified_label.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(&item.modified_label)
                                    .size(11.1)
                                    .color(pal.text_tertiary),
                            );
                        }
                    });
                });
            }
        });
}

fn draw_media_preview_card(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    transferring: bool,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    let Some(preview) = state.preview.as_mut() else {
        return;
    };

    // Upload freshly decoded RGBA bytes into an egui GPU texture once
    if let Some((w, h, rgba)) = preview.pending_rgba.take() {
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        let tex = ui.ctx().load_texture(
            format!("mirra_preview_{}", preview.item.remote_path),
            img,
            egui::TextureOptions::LINEAR,
        );
        preview.texture = Some(tex);
    }

    let item = preview.item.clone();
    let loading = preview.loading;
    let opening_ext = preview.opening_external;
    let err_text = preview.error.clone();
    let tex_info = preview.texture.as_ref().map(|t| (t.id(), t.size_vec2()));

    glass_card_full(ui, pal, |ui| {
        ui.horizontal(|ui| {
            let (ic, col) = match item.kind {
                MediaKind::Photo => (IosIcon::Image, pal.accent),
                MediaKind::Video => (IosIcon::Film, Color32::from_rgb(191, 90, 242)),
            };
            ios_badge(ui, Some(ic), item.kind.label(lang), col);
            ui.label(
                RichText::new(&item.name)
                    .size(12.6)
                    .strong()
                    .color(pal.text_primary),
            );
            let meta_line = if item.size_bytes > 0 && !item.modified_label.is_empty() {
                format!(
                    "{} · {}",
                    format_bytes_human(item.size_bytes),
                    item.modified_label
                )
            } else if item.size_bytes > 0 {
                format_bytes_human(item.size_bytes)
            } else {
                String::new()
            };
            if !meta_line.is_empty() {
                ui.label(RichText::new(meta_line).size(11.2).color(pal.text_tertiary));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ios_button(
                    ui,
                    s.btn_close,
                    None,
                    IosButtonStyle::Subtle,
                    None,
                    22.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::ClosePreview);
                }
            });
        });
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            // Left: Preview Thumbnail Box
            let box_size = Vec2::new(176.0, 128.0);
            Frame::new()
                .fill(if pal.is_dark {
                    Color32::from_rgb(14, 16, 22)
                } else {
                    Color32::from_rgb(236, 239, 246)
                })
                .stroke(Stroke::new(1.0_f32, pal.card_border))
                .corner_radius(CornerRadius::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(box_size);
                    ui.set_max_size(box_size);
                    ui.centered_and_justified(|ui| {
                        if loading {
                            ui.add(egui::Spinner::new().size(20.0).color(pal.accent_text));
                        } else if let Some((tid, orig_sz)) = tex_info {
                            let scale = (box_size.x / orig_sz.x)
                                .min(box_size.y / orig_sz.y)
                                .min(1.0);
                            let draw_sz = orig_sz * scale;
                            ui.add(
                                egui::Image::new(egui::load::SizedTexture::new(tid, draw_sz))
                                    .corner_radius(CornerRadius::same(10)),
                            );
                        } else {
                            ui.label(
                                RichText::new(s.preview_open_with_windows)
                                    .size(11.2)
                                    .color(pal.text_tertiary),
                            );
                        }
                    });
                });

            ui.add_space(10.0);

            // Right: Info & Actions
            ui.vertical(|ui| {
                if let Some(ref err) = err_text {
                    ui.label(RichText::new(err).size(11.4).color(pal.amber));
                    ui.add_space(6.0);
                } else if item.kind == MediaKind::Video {
                    ui.label(
                        RichText::new(s.preview_video_note)
                            .size(11.4)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(6.0);
                } else {
                    ui.label(
                        RichText::new(s.preview_photo_note)
                            .size(11.4)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(6.0);
                }

                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!transferring, |ui| {
                        if ios_button(
                            ui,
                            s.btn_download,
                            Some(IosIcon::Download),
                            IosButtonStyle::Primary,
                            None,
                            28.0,
                            pal,
                        )
                        .clicked()
                        {
                            intents.push(UiIntent::ExportSelectedMedia {
                                items: vec![item.clone()],
                                skip_existing: false,
                            });
                        }
                    });
                    ui.add_space(6.0);
                    if opening_ext {
                        ui.add(egui::Spinner::new().size(15.0).color(pal.accent_text));
                        ui.label(
                            RichText::new(s.preview_opening)
                                .size(11.5)
                                .color(pal.text_secondary),
                        );
                    } else if ios_button(
                        ui,
                        s.btn_open_external,
                        Some(IosIcon::ExternalLink),
                        IosButtonStyle::Secondary,
                        None,
                        28.0,
                        pal,
                    )
                    .on_hover_text(s.tooltip_open_external)
                    .clicked()
                    {
                        intents.push(UiIntent::OpenMediaExternal(item));
                    }
                });
            });
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_apps_subview(
    ui: &mut egui::Ui,
    pal: IosPalette,
    lang: ResolvedLanguage,
    state: &mut FileBridgeUiState,
    apps: &[mirra_core::ShareableApp],
    config: &MirraConfig,
    transferring: bool,
    intents: &mut Vec<UiIntent>,
) {
    let s = strings(lang);
    if apps.is_empty() {
        glass_card_full(ui, pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                paint_icon(ui.painter(), r, IosIcon::Folder, pal.amber);
                ui.add_space(8.0);
                ui.label(
                    RichText::new(s.files_no_shareable_apps_title)
                        .size(13.8)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(s.files_no_shareable_apps_desc)
                        .size(12.0)
                        .color(pal.text_secondary),
                );
                ui.add_space(12.0);
            });
        });
        return;
    }

    let current_bundle = state
        .selected_app_bundle
        .clone()
        .or_else(|| pick_initial_app(apps, config))
        .unwrap_or_else(|| apps[0].bundle_id.clone());
    let current_app_name = apps
        .iter()
        .find(|a| a.bundle_id == current_bundle)
        .map(|a| a.display_name.clone())
        .unwrap_or_else(|| current_bundle.clone());

    let default_bundle = config
        .file_bridge_default_app
        .as_deref()
        .unwrap_or_else(|| apps[0].bundle_id.as_str());
    let default_dir = config
        .file_bridge_default_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("/Documents/Mirra");
    let is_current_dir_default =
        default_bundle == current_bundle && default_dir == state.current_app_dir;

    let current_path_label =
        format_iphone_files_path(&current_app_name, &state.current_app_dir, lang);

    // Clean Single-Folder Mirra Header Card
    let full_w = ui.available_width();
    Frame::new()
        .fill(pal.card_bg)
        .stroke(Stroke::new(1.0_f32, pal.card_border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_min_width((full_w - 28.0).max(100.0));
            ui.horizontal(|ui| {
                let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui.painter(), ic_rect, IosIcon::Folder, pal.amber);
                ui.label(
                    RichText::new(s.files_mirra_folder_title)
                        .size(12.8)
                        .strong()
                        .color(pal.text_primary),
                )
                .on_hover_text(s.files_mirra_folder_desc);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let toggle_lbl = if state.show_host_app_picker {
                        s.btn_hide_options
                    } else {
                        s.btn_change_location
                    };
                    if ios_button(
                        ui,
                        toggle_lbl,
                        None,
                        IosButtonStyle::Subtle,
                        None,
                        24.0,
                        pal,
                    )
                    .on_hover_text(s.tooltip_change_location)
                    .clicked()
                    {
                        state.show_host_app_picker = !state.show_host_app_picker;
                    }
                });
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(format!("{} {current_path_label}", s.files_open_on_iphone))
                    .size(11.3)
                    .color(pal.text_tertiary),
            );

            if state.show_host_app_picker {
                ui.add_space(6.0);
                ios_hairline(ui, pal, 0.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(s.files_located_in)
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    egui::ComboBox::from_id_salt("mirra_file_bridge_app")
                        .width(155.0)
                        .selected_text(&current_app_name)
                        .show_ui(ui, |ui| {
                            for app in apps {
                                let sel = app.bundle_id == current_bundle;
                                if ui.selectable_label(sel, &app.display_name).clicked() {
                                    state.selected_app_bundle = Some(app.bundle_id.clone());
                                    state.current_app_dir = "/Documents/Mirra".to_string();
                                    state.confirm_delete_path = None;
                                    intents
                                        .push(UiIntent::SelectShareableApp(app.bundle_id.clone()));
                                }
                            }
                        });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let in_mirra_dir = state.current_app_dir.starts_with("/Documents/Mirra");
                        let root_lbl = if in_mirra_dir {
                            s.btn_view_root
                        } else {
                            s.btn_go_mirra
                        };
                        if ios_button(ui, root_lbl, None, IosButtonStyle::Subtle, None, 24.0, pal)
                            .clicked()
                        {
                            let target = if in_mirra_dir {
                                "/Documents".to_string()
                            } else {
                                "/Documents/Mirra".to_string()
                            };
                            intents.push(UiIntent::NavigateAppDir(target));
                        }
                        if !is_current_dir_default {
                            ui.add_space(4.0);
                            if ios_button(
                                ui,
                                s.btn_set_default,
                                Some(IosIcon::Star),
                                IosButtonStyle::Secondary,
                                None,
                                24.0,
                                pal,
                            )
                            .clicked()
                            {
                                intents.push(UiIntent::SetDefaultDropTarget {
                                    bundle_id: current_bundle.clone(),
                                    dir: state.current_app_dir.clone(),
                                });
                            }
                        }
                    });
                });
            }
        });
    ui.add_space(6.0);

    // Breadcrumb + Upload / New Folder Toolbar
    ui.horizontal(|ui| {
        let can_go_back =
            state.current_app_dir != "/Documents/Mirra" && state.current_app_dir != "/Documents";
        if can_go_back
            && ios_button(
                ui,
                s.btn_back,
                Some(IosIcon::ArrowLeft),
                IosButtonStyle::Subtle,
                None,
                26.0,
                pal,
            )
            .clicked()
        {
            let parent = parent_documents_dir(&state.current_app_dir);
            intents.push(UiIntent::NavigateAppDir(parent));
        }
        let crumb = state
            .current_app_dir
            .strip_prefix("/Documents")
            .unwrap_or("")
            .trim_start_matches('/');
        let crumb_lbl = if crumb.is_empty() {
            fmt_root_folder(lang, &current_app_name)
        } else {
            crumb.replace('/', " › ")
        };
        ui.label(
            RichText::new(crumb_lbl)
                .size(12.2)
                .strong()
                .color(pal.text_secondary),
        );

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(!transferring, |ui| {
                if ios_button(
                    ui,
                    s.btn_send_files,
                    Some(IosIcon::Upload),
                    IosButtonStyle::Primary,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                {
                    intents.push(UiIntent::PickAndUploadFiles);
                }
                ui.add_space(6.0);
                if ios_button(
                    ui,
                    s.btn_new_folder,
                    Some(IosIcon::FolderPlus),
                    IosButtonStyle::Secondary,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                {
                    state.show_new_folder_input = !state.show_new_folder_input;
                    state.new_folder_name.clear();
                }
            });
        });
    });

    if state.show_new_folder_input {
        ui.add_space(6.0);
        glass_card_full(ui, pal, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(s.files_folder_name_label)
                        .size(12.2)
                        .color(pal.text_secondary),
                );
                let te = ui.add(
                    egui::TextEdit::singleline(&mut state.new_folder_name)
                        .desired_width(230.0)
                        .hint_text(s.files_folder_name_hint),
                );
                let enter_pressed =
                    te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ios_button(
                    ui,
                    s.btn_create,
                    None,
                    IosButtonStyle::Primary,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                    || enter_pressed)
                    && !state.new_folder_name.trim().is_empty()
                {
                    let name = state.new_folder_name.trim().to_string();
                    state.show_new_folder_input = false;
                    state.new_folder_name.clear();
                    intents.push(UiIntent::CreateAppFolder(name));
                }
                if ios_button(
                    ui,
                    s.btn_cancel,
                    None,
                    IosButtonStyle::Subtle,
                    None,
                    26.0,
                    pal,
                )
                .clicked()
                {
                    state.show_new_folder_input = false;
                    state.new_folder_name.clear();
                }
            });
        });
    }
    ui.add_space(6.0);

    // Tall Entries List Card (with 1-click default star right on each folder row!)
    let full_w = ui.available_width();
    Frame::new()
        .fill(pal.card_bg)
        .stroke(Stroke::new(1.0_f32, pal.card_border))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width((full_w - 28.0).max(100.0));
            if state.app_loading {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.add(egui::Spinner::new().size(20.0).color(pal.accent_text));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(s.files_loading_dir)
                            .size(12.2)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(24.0);
                });
                return;
            }
            if state.app_entries.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(s.files_dir_empty_hint)
                            .size(12.3)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(24.0);
                });
                return;
            }

            let total = state.app_entries.len();
            let mut next_confirm_delete = state.confirm_delete_path.clone();
            let list_h = (ui.available_height() - 10.0).clamp(220.0, 390.0);
            egui::ScrollArea::vertical()
                .id_salt("app_files_scroll")
                .max_height(list_h)
                .auto_shrink([false, false])
                .show_rows(ui, 31.0, total, |ui, row_range| {
                    for idx in row_range {
                        let entry = &state.app_entries[idx];
                        let confirming_del =
                            next_confirm_delete.as_deref() == Some(entry.path.as_str());
                        let is_this_folder_default = entry.is_dir
                            && default_bundle == current_bundle
                            && default_dir == entry.path;

                        ui.horizontal(|ui| {
                            let (ic_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            if entry.is_dir {
                                paint_icon(ui.painter(), ic_rect, IosIcon::Folder, pal.amber);
                                let name_resp = ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(&entry.name)
                                                .size(12.8)
                                                .strong()
                                                .color(pal.text_primary),
                                        )
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand);
                                if name_resp.clicked() {
                                    next_confirm_delete = None;
                                    intents.push(UiIntent::NavigateAppDir(entry.path.clone()));
                                }
                                if is_this_folder_default {
                                    ios_badge(ui, Some(IosIcon::Star), s.badge_default, pal.accent);
                                }
                            } else {
                                paint_icon(ui.painter(), ic_rect, IosIcon::FileText, pal.accent);
                                ui.label(
                                    RichText::new(&entry.name)
                                        .size(12.5)
                                        .color(pal.text_primary),
                                );
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if confirming_del {
                                    if ios_button(
                                        ui,
                                        s.btn_cancel,
                                        None,
                                        IosButtonStyle::Subtle,
                                        None,
                                        24.0,
                                        pal,
                                    )
                                    .clicked()
                                    {
                                        next_confirm_delete = None;
                                    }
                                    ui.add_space(4.0);
                                    if ios_button(
                                        ui,
                                        s.btn_confirm_delete,
                                        None,
                                        IosButtonStyle::Destructive,
                                        None,
                                        24.0,
                                        pal,
                                    )
                                    .clicked()
                                    {
                                        next_confirm_delete = None;
                                        intents.push(UiIntent::DeleteAppEntry {
                                            remote_path: entry.path.clone(),
                                            is_dir: entry.is_dir,
                                        });
                                    }
                                } else {
                                    ui.add_enabled_ui(!transferring, |ui| {
                                        if ios_button(
                                            ui,
                                            s.btn_delete,
                                            Some(IosIcon::Trash),
                                            IosButtonStyle::Subtle,
                                            None,
                                            24.0,
                                            pal,
                                        )
                                        .clicked()
                                        {
                                            next_confirm_delete = Some(entry.path.clone());
                                        }
                                        if entry.is_dir && !is_this_folder_default {
                                            ui.add_space(4.0);
                                            if ios_button(
                                                ui,
                                                s.badge_default,
                                                Some(IosIcon::Star),
                                                IosButtonStyle::Secondary,
                                                None,
                                                24.0,
                                                pal,
                                            )
                                            .on_hover_text(s.tooltip_set_default_dir)
                                            .clicked()
                                            {
                                                intents.push(UiIntent::SetDefaultDropTarget {
                                                    bundle_id: current_bundle.clone(),
                                                    dir: entry.path.clone(),
                                                });
                                            }
                                        } else if !entry.is_dir {
                                            ui.add_space(4.0);
                                            if ios_button(
                                                ui,
                                                s.btn_download_short,
                                                Some(IosIcon::Download),
                                                IosButtonStyle::Secondary,
                                                None,
                                                24.0,
                                                pal,
                                            )
                                            .clicked()
                                            {
                                                intents.push(UiIntent::DownloadAppFile {
                                                    remote_path: entry.path.clone(),
                                                    size_bytes: entry.size_bytes,
                                                });
                                            }
                                        }
                                    });
                                    ui.add_space(6.0);
                                    if !entry.is_dir {
                                        ui.label(
                                            RichText::new(format_bytes_human(entry.size_bytes))
                                                .size(11.3)
                                                .color(pal.text_tertiary),
                                        );
                                    }
                                }
                            });
                        });
                        if idx + 1 < total {
                            ios_hairline(ui, pal, 24.0);
                        }
                    }
                });
            state.confirm_delete_path = next_confirm_delete;
        });
}

fn format_iphone_files_path(app_name: &str, dir: &str, lang: ResolvedLanguage) -> String {
    let prefix = strings(lang).ios_files_root_prefix;
    let sub = dir
        .strip_prefix("/Documents")
        .unwrap_or("")
        .trim_start_matches('/');
    if sub.is_empty() {
        format!("{prefix} › {app_name}")
    } else {
        format!("{prefix} › {app_name} › {}", sub.replace('/', " › "))
    }
}

pub(super) fn format_active_drop_destination(
    state: &FileBridgeUiState,
    config: &MirraConfig,
    lang: ResolvedLanguage,
) -> String {
    if state.sub_tab == FileBridgeSubTab::Apps {
        let app = state
            .selected_app_name()
            .unwrap_or_else(|| "iPhone".to_string());
        return format_iphone_files_path(&app, &state.current_app_dir, lang);
    }
    let default_dir = config
        .file_bridge_default_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("/Documents/Mirra");
    let app_name = state
        .overview
        .as_ref()
        .and_then(|ov| {
            config
                .file_bridge_default_app
                .as_deref()
                .and_then(|saved| ov.apps.iter().find(|a| a.bundle_id == saved))
                .or_else(|| ov.apps.first())
                .map(|a| a.display_name.clone())
        })
        .unwrap_or_else(|| "iPhone".to_string());
    format_iphone_files_path(&app_name, default_dir, lang)
}

fn paint_progress_bar(ui: &mut egui::Ui, fraction: f32, fill_col: Color32, pal: IosPalette) {
    let f = fraction.clamp(0.0, 1.0);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), Sense::hover());
    let track_bg = if pal.is_dark {
        Color32::from_rgb(36, 40, 54)
    } else {
        Color32::from_rgb(228, 232, 242)
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), track_bg);
    let fill_w = (rect.width() * f).max(if f > 0.0 { 6.0 } else { 0.0 });
    if fill_w > 0.0 {
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        p.rect(
            fill_rect,
            CornerRadius::same(3),
            fill_col,
            Stroke::NONE,
            StrokeKind::Inside,
        );
    }
}

fn compact_path_display(path: &std::path::Path) -> String {
    let s = path.display().to_string();
    let parts: Vec<&str> = s.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    if parts.len() > 2 {
        format!("…\\{}\\{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        s
    }
}

fn parent_documents_dir(current: &str) -> String {
    let trimmed = current.trim_end_matches('/');
    if trimmed == "/Documents" || trimmed.is_empty() {
        return "/Documents".to_string();
    }
    match trimmed.rfind('/') {
        Some(idx) if idx >= "/Documents".len() => trimmed[..idx].to_string(),
        _ => "/Documents".to_string(),
    }
}

pub(crate) fn pick_initial_app(
    apps: &[mirra_core::ShareableApp],
    config: &MirraConfig,
) -> Option<String> {
    if let Some(ref saved) = config.file_bridge_default_app {
        if apps.iter().any(|a| &a.bundle_id == saved) {
            return Some(saved.clone());
        }
    }
    apps.first().map(|a| a.bundle_id.clone())
}
