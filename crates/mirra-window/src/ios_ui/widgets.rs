use super::glass;
use super::icons::{paint_icon, IosIcon};
use super::theme::{darken, lerp_color, IosPalette};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

/// Visual hierarchy variants for Apple Liquid Glass / iOS action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IosButtonStyle {
    /// Vivid accent CTA with subtle elevation shadow and specular rim (e.g. Kết nối, Sửa ngay).
    Primary,
    /// Translucent glass surface with crisp hairline border (e.g. AirPlay, Quét lại).
    Secondary,
    /// Soft translucent red glass pill with crisp red border (e.g. Ngắt, Đặt lại).
    Destructive,
    /// Quiet inline tint for compact utilities (e.g. Làm mới, Tắt tiếng, GitHub).
    Subtle,
}

/// Rounded iOS card container (`20px` radius, hairline border).
fn glass_card(pal: IosPalette) -> Frame {
    let (fill, border) = if pal.is_glass {
        (Color32::TRANSPARENT, Color32::TRANSPARENT)
    } else {
        (pal.card_bg, pal.card_border)
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(16, 14))
}

/// Full-width rounded iOS card container — always stretches 100% to `ui.available_width()`
/// so every card aligns pixel-perfectly edge-to-edge regardless of text length inside.
pub fn glass_card_full<R>(
    ui: &mut Ui,
    pal: IosPalette,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let full_w = ui.available_width();
    let behind = ui.painter().add(egui::Shape::Noop);
    let card = glass_card(pal).show(ui, |ui| {
        // Padding and border on both sides.
        ui.set_min_width((full_w - 34.0).max(100.0));
        add_contents(ui)
    });
    if pal.is_glass {
        let shape = glass::raised(card.response.rect, 20.0, pal.card_bg, pal);
        ui.painter().set(behind, shape);
    }
    card
}

/// Strict 2-column iOS row with guaranteed horizontal separation (`gap >= 14px`) between
/// wrapping left text/badges and a fixed-width right control so text can NEVER overlap buttons.
pub fn ios_split_row(
    ui: &mut Ui,
    right_w: f32,
    gap: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    let total_w = ui.available_width();
    let left_w = (total_w - right_w - gap).max(100.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_width(left_w);
                ui.set_max_width(left_w);
                left(ui);
            },
        );
        ui.allocate_ui_with_layout(
            Vec2::new(right_w, 0.0),
            egui::Layout::top_down(egui::Align::RIGHT),
            |ui| {
                ui.set_min_width(right_w);
                ui.set_max_width(right_w);
                right(ui);
            },
        );
    });
}

/// Hairline horizontal inset separator (authentic iOS Settings row divider).
pub fn ios_hairline(ui: &mut Ui, pal: IosPalette, inset_left: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [
            Pos2::new(rect.left() + inset_left, y),
            Pos2::new(rect.right(), y),
        ],
        Stroke::new(0.85_f32, pal.hairline),
    );
}

/// Authentic iOS pill toggle switch (`#30D158` green when ON, sliding white thumb).
pub fn ios_switch(ui: &mut Ui, on: &mut bool, pal: IosPalette) -> Response {
    let desired = Vec2::new(46.0, 26.0);
    let (rect, mut response) = ui.allocate_exact_size(desired, Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    let off_col = if pal.is_glass && pal.is_dark {
        Color32::from_rgb(96, 102, 118)
    } else if pal.is_dark {
        Color32::from_rgb(56, 60, 74)
    } else {
        Color32::from_rgb(206, 210, 220)
    };
    let bg = lerp_color(off_col, pal.green, how_on);
    let r = rect.height() * 0.5;
    ui.painter()
        .rect_filled(rect, CornerRadius::same(r as u8), bg);

    let thumb_r = r - 2.5;
    let cx = egui::lerp((rect.left() + r)..=(rect.right() - r), how_on);
    let center = Pos2::new(cx, rect.center().y);
    ui.painter().circle_filled(
        Pos2::new(center.x, center.y + 1.0),
        thumb_r,
        Color32::from_rgba_unmultiplied(0, 0, 0, 42),
    );
    ui.painter().circle_filled(center, thumb_r, Color32::WHITE);
    response
}

/// Polished Apple Liquid Glass / iOS Action Button with specular rim, subtle elevation,
/// tactile press feedback, optional Lucide icon, and automatic `PointingHand` cursor.
pub fn ios_button(
    ui: &mut Ui,
    text: &str,
    icon: Option<IosIcon>,
    style: IosButtonStyle,
    width: Option<f32>,
    height: f32,
    pal: IosPalette,
) -> Response {
    let font_size = if height >= 34.0 {
        13.2
    } else if height >= 28.0 {
        12.6
    } else {
        12.0
    };
    let ic_size = if height >= 32.0 { 14.0 } else { 12.5 };
    let ic_gap = 6.0;
    let pad_x = if height >= 32.0 { 16.0 } else { 12.0 };

    let fg_measure = Color32::WHITE;
    let galley_measure = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::proportional(font_size),
        fg_measure,
    );
    let content_w = galley_measure.size().x
        + if icon.is_some() {
            ic_size + ic_gap
        } else {
            0.0
        };
    let final_w = width.unwrap_or_else(|| (content_w + pad_x * 2.0).max(64.0));

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(final_w, height), Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    // Note: `egui::Ui::add_enabled_ui(false, ...)` already multiplies opacity cleanly,
    // so do NOT manually double-dim alpha here (otherwise Light Mode disabled buttons become blank white!).
    let (fill, stroke_col, fg, has_shadow) = match style {
        IosButtonStyle::Primary => {
            let base = if pressed {
                darken(pal.accent, 18)
            } else if hovered {
                pal.accent_hover
            } else {
                pal.accent
            };
            let rim = Color32::from_rgba_unmultiplied(255, 255, 255, if hovered { 82 } else { 52 });
            (base, rim, Color32::WHITE, true)
        }
        IosButtonStyle::Secondary => {
            let base = if pressed {
                darken(pal.tile_bg, 10)
            } else if hovered {
                pal.tile_hover
            } else {
                pal.tile_bg
            };
            let rim = if hovered {
                pal.shell_border
            } else {
                pal.card_border
            };
            (base, rim, pal.text_primary, false)
        }
        IosButtonStyle::Destructive => {
            let alpha = if pressed {
                86
            } else if hovered {
                64
            } else {
                38
            };
            let base =
                Color32::from_rgba_unmultiplied(pal.red.r(), pal.red.g(), pal.red.b(), alpha);
            let rim = Color32::from_rgba_unmultiplied(
                pal.red.r(),
                pal.red.g(),
                pal.red.b(),
                if hovered { 155 } else { 105 },
            );
            let txt = if pal.is_glass && pal.is_dark {
                Color32::from_rgb(255, 226, 223)
            } else if pal.is_dark {
                Color32::from_rgb(255, 118, 110)
            } else {
                pal.red
            };
            (base, rim, txt, false)
        }
        IosButtonStyle::Subtle => {
            let base = if pressed {
                darken(pal.tile_bg, 8)
            } else if hovered {
                pal.tile_hover
            } else if pal.is_glass {
                pal.tile_bg
            } else {
                Color32::from_rgba_unmultiplied(
                    pal.tile_bg.r(),
                    pal.tile_bg.g(),
                    pal.tile_bg.b(),
                    if pal.is_dark { 175 } else { 215 },
                )
            };
            let rim = if hovered {
                pal.shell_border
            } else {
                Color32::from_rgba_unmultiplied(
                    pal.card_border.r(),
                    pal.card_border.g(),
                    pal.card_border.b(),
                    160,
                )
            };
            (base, rim, pal.text_secondary, false)
        }
    };

    let r = (height * 0.5).round() as u8;
    let p = ui.painter();

    if has_shadow && enabled && !pressed && !pal.is_glass {
        let shadow_rect = rect.translate(Vec2::new(0.0, 1.5));
        p.rect_filled(
            shadow_rect,
            CornerRadius::same(r),
            Color32::from_rgba_unmultiplied(
                pal.accent.r(),
                pal.accent.g(),
                pal.accent.b(),
                if pal.is_dark { 58 } else { 44 },
            ),
        );
    }

    if pal.is_glass {
        let clear = fill.gamma_multiply(if has_shadow { 0.86 } else { 1.0 });
        p.add(glass::flat(rect, height * 0.5, clear, pal));
    } else {
        p.rect(
            rect,
            CornerRadius::same(r),
            fill,
            Stroke::new(1.0_f32, stroke_col),
            StrokeKind::Inside,
        );
    }

    let y_shift = if pressed { 0.6 } else { 0.0 };
    let final_fg = if enabled {
        fg
    } else if matches!(style, IosButtonStyle::Primary) {
        Color32::WHITE
    } else {
        pal.text_secondary
    };
    let galley = p.layout_no_wrap(text.to_string(), FontId::proportional(font_size), final_fg);
    let total_w = galley.size().x
        + if icon.is_some() {
            ic_size + ic_gap
        } else {
            0.0
        };
    let start_x = rect.center().x - total_w * 0.5;
    let center_y = rect.center().y + y_shift;

    if let Some(ic) = icon {
        let ic_rect = Rect::from_center_size(
            Pos2::new(start_x + ic_size * 0.5, center_y),
            Vec2::splat(ic_size),
        );
        paint_icon(p, ic_rect, ic, final_fg);
        p.galley(
            Pos2::new(start_x + ic_size + ic_gap, center_y - galley.size().y * 0.5),
            galley,
            final_fg,
        );
    } else {
        p.galley(
            Pos2::new(start_x, center_y - galley.size().y * 0.5),
            galley,
            final_fg,
        );
    }

    resp
}

/// Authentic full-width Apple iOS Segmented Control — unified recessed track with
/// mathematically equal segments and an elevated active capsule inside.
pub fn ios_segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    current: &mut T,
    options: &[(T, &str)],
    height: f32,
    pal: IosPalette,
) -> bool {
    if options.is_empty() {
        return false;
    }
    let mut changed = false;
    let track_w = ui.available_width();
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, height), Sense::hover());

    let track_bg = pal.track_bg;
    let track_border = if pal.is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 20)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 14)
    };
    let track_r = 11u8;
    let p = ui.painter();
    p.rect(
        track_rect,
        CornerRadius::same(track_r),
        track_bg,
        Stroke::new(1.0_f32, track_border),
        StrokeKind::Inside,
    );

    let pad = 3.0;
    let gap = 2.0;
    let inner = track_rect.shrink(pad);
    let n = options.len() as f32;
    let seg_w = ((inner.width() - gap * (n - 1.0)) / n).max(32.0);
    let active_r = 8u8;
    let base_id = ui.id().with(id_salt);

    for (idx, &(val, label)) in options.iter().enumerate() {
        let active = *current == val;
        let x0 = inner.left() + idx as f32 * (seg_w + gap);
        let seg_rect =
            Rect::from_min_size(Pos2::new(x0, inner.top()), Vec2::new(seg_w, inner.height()));
        let resp = ui.interact(seg_rect, base_id.with(idx), Sense::click());
        if resp.hovered() && !active {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        let p = ui.painter();
        if active {
            // Subtle elevation shadow under active iOS segment
            if !pal.is_glass {
                let shadow = seg_rect.translate(Vec2::new(0.0, 1.0));
                p.rect_filled(
                    shadow,
                    CornerRadius::same(active_r),
                    Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 85 } else { 28 }),
                );
            }
            let active_fill = pal.track_active;
            let active_rim = if pal.is_dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 42)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 16)
            };
            if pal.is_glass {
                p.add(glass::flat(seg_rect, f32::from(active_r), active_fill, pal));
            } else {
                p.rect(
                    seg_rect,
                    CornerRadius::same(active_r),
                    active_fill,
                    Stroke::new(0.9_f32, active_rim),
                    StrokeKind::Inside,
                );
            }
        } else if resp.hovered() {
            p.rect_filled(
                seg_rect,
                CornerRadius::same(active_r),
                Color32::from_rgba_unmultiplied(
                    pal.text_primary.r(),
                    pal.text_primary.g(),
                    pal.text_primary.b(),
                    if pal.is_dark { 14 } else { 10 },
                ),
            );
        }

        let text_col = if active {
            pal.text_primary
        } else if resp.hovered() {
            pal.text_primary
        } else {
            pal.text_secondary
        };
        let font_sz = if height <= 26.0 {
            11.4
        } else if options.len() >= 4 {
            12.2
        } else {
            12.6
        };
        p.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(font_sz),
            text_col,
        );

        if resp.clicked() && !active {
            *current = val;
            changed = true;
        }
    }

    changed
}

/// Circular glass icon button (used for top window controls & refresh).
pub fn ios_circle_icon_button(
    ui: &mut Ui,
    icon: IosIcon,
    size: f32,
    pal: IosPalette,
    danger_hover: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let bg = if pressed {
        if danger_hover {
            darken(pal.red, 18)
        } else {
            darken(pal.tile_hover, 10)
        }
    } else if hovered {
        if danger_hover {
            pal.red
        } else {
            pal.tile_hover
        }
    } else {
        pal.tile_bg
    };
    let icon_col = if (hovered || pressed) && danger_hover {
        Color32::WHITE
    } else {
        pal.text_primary
    };
    let border_col = if hovered && !danger_hover {
        pal.shell_border
    } else {
        pal.card_border
    };
    let p = ui.painter();
    if pal.is_glass {
        p.add(glass::flat(rect, size * 0.5, bg, pal));
    } else {
        p.circle_filled(rect.center(), size * 0.5, bg);
        p.circle_stroke(rect.center(), size * 0.5, Stroke::new(0.9_f32, border_col));
    }
    paint_icon(p, rect.shrink(size * 0.25), icon, icon_col);
    resp.on_hover_text(tooltip)
}

/// Authentic iOS Control Center squircle tile with centered vector icon + clean label.
pub fn ios_control_tile(
    ui: &mut Ui,
    width: f32,
    height: f32,
    icon: IosIcon,
    label: &str,
    active: bool,
    danger: bool,
    pal: IosPalette,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (fill, stroke_col, icon_col, text_col) = if active {
        (
            if pressed {
                darken(pal.accent, 18)
            } else if hovered {
                pal.accent_hover
            } else {
                pal.accent
            },
            Color32::from_rgba_unmultiplied(255, 255, 255, 78),
            Color32::WHITE,
            Color32::WHITE,
        )
    } else if danger {
        let base_a = if pressed {
            84
        } else if hovered {
            64
        } else {
            34
        };
        (
            Color32::from_rgba_unmultiplied(pal.red.r(), pal.red.g(), pal.red.b(), base_a),
            Color32::from_rgba_unmultiplied(
                pal.red.r(),
                pal.red.g(),
                pal.red.b(),
                if hovered { 150 } else { 105 },
            ),
            pal.red,
            if pal.is_dark {
                Color32::from_rgb(255, 130, 124)
            } else {
                pal.red
            },
        )
    } else {
        (
            if pressed {
                darken(pal.tile_bg, 10)
            } else if hovered {
                pal.tile_hover
            } else {
                pal.tile_bg
            },
            if hovered {
                pal.shell_border
            } else {
                pal.card_border
            },
            pal.text_primary,
            if hovered {
                pal.text_primary
            } else {
                pal.text_secondary
            },
        )
    };

    let p = ui.painter();
    let r = CornerRadius::same(16);
    if active && !pressed && !pal.is_glass {
        let shadow = rect.translate(Vec2::new(0.0, 1.5));
        p.rect_filled(
            shadow,
            r,
            Color32::from_rgba_unmultiplied(
                pal.accent.r(),
                pal.accent.g(),
                pal.accent.b(),
                if pal.is_dark { 52 } else { 38 },
            ),
        );
    }
    if pal.is_glass {
        p.add(glass::raised(rect, 18.0, fill, pal));
    } else {
        p.rect(
            rect,
            r,
            fill,
            Stroke::new(1.0_f32, stroke_col),
            StrokeKind::Inside,
        );
    }

    let y_shift = if pressed { 0.6 } else { 0.0 };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.top() + height * 0.37 + y_shift),
        Vec2::splat(19.5),
    );
    paint_icon(p, icon_rect, icon, icon_col);

    p.text(
        Pos2::new(rect.center().x, rect.bottom() - 14.5 + y_shift),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.6),
        text_col,
    );

    resp
}

/// Compact iOS translucent badge pill (e.g., USB, Wi-Fi, OK, CHÚ Ý).
pub fn ios_badge(ui: &mut Ui, icon: Option<IosIcon>, text: &str, color: Color32) -> Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 30);
    let inner = Frame::new()
        .fill(bg)
        .stroke(Stroke::new(
            0.9_f32,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 105),
        ))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if let Some(ic) = icon {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(11.5), Sense::hover());
                    paint_icon(ui.painter(), r, ic, color);
                }
                ui.label(RichText::new(text).color(color).size(11.2).strong());
            });
        });
    ui.interact(inner.response.rect, inner.response.id, Sense::hover())
}
