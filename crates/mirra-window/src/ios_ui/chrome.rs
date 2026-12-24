use super::glass;
use super::icons::{paint_icon, IosIcon};
use super::theme::{lerp_color, truncate_chars, IosPalette};
use egui::{
    Color32, CornerRadius, FontId, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2,
};
use std::f32::consts::PI;

/// Draws the sleek Titanium iPhone Pro Hero vector thumbnail with a smooth multi-band iOS wallpaper gradient.
pub fn paint_iphone_hero_widget(ui: &mut Ui, size: Vec2, active: bool) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();

    // Outer Titanium body
    let body = rect.shrink2(Vec2::new(2.0, 1.0));
    p.rect(
        body,
        CornerRadius::same(11),
        Color32::from_rgb(20, 22, 28),
        Stroke::new(1.8_f32, Color32::from_rgb(138, 145, 160)),
        StrokeKind::Inside,
    );

    // Smooth vertical gradient inside OLED screen (10 seamless bands, zero sharp mid-step!)
    let scr = body.shrink(3.2);
    let top_col = if active {
        Color32::from_rgb(38, 198, 255)
    } else {
        Color32::from_rgb(48, 140, 255)
    };
    let bot_col = if active {
        Color32::from_rgb(28, 108, 225)
    } else {
        Color32::from_rgb(26, 46, 128)
    };

    let bands = 10;
    let band_h = scr.height() / bands as f32;
    for i in 0..bands {
        let t = i as f32 / (bands - 1) as f32;
        let col = lerp_color(top_col, bot_col, t);
        let y0 = scr.top() + i as f32 * band_h;
        let y1 = if i + 1 == bands {
            scr.bottom()
        } else {
            y0 + band_h + 0.6
        };
        let band_rect = Rect::from_min_max(Pos2::new(scr.left(), y0), Pos2::new(scr.right(), y1));
        let cr = if i == 0 {
            CornerRadius {
                nw: 8,
                ne: 8,
                sw: 0,
                se: 0,
            }
        } else if i + 1 == bands {
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 8,
                se: 8,
            }
        } else {
            CornerRadius::ZERO
        };
        p.rect_filled(band_rect, cr, col);
    }

    // Dynamic Island pill
    let di = Rect::from_center_size(
        Pos2::new(scr.center().x, scr.top() + 5.5),
        Vec2::new(scr.width() * 0.42, 3.8),
    );
    p.rect_filled(di, CornerRadius::same(2), Color32::from_rgb(8, 10, 14));

    // Crisp Home indicator
    let hb = Rect::from_center_size(
        Pos2::new(scr.center().x, scr.bottom() - 4.0),
        Vec2::new(scr.width() * 0.45, 2.0),
    );
    p.rect_filled(
        hb,
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(255, 255, 255, 220),
    );
}

/// Draws an authentic iOS battery icon with live percentage fill bar.
pub fn paint_ios_battery(ui: &mut Ui, percent: u8, pal: IosPalette) {
    let pct = percent.min(100);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 13.0), Sense::hover());
        let p = ui.painter();
        let body = Rect::from_min_size(rect.min, Vec2::new(23.0, 13.0));
        let outline_col = if pal.is_dark {
            Color32::from_rgba_unmultiplied(255, 255, 255, 115)
        } else {
            Color32::from_rgba_unmultiplied(0, 0, 0, 105)
        };
        p.rect_stroke(
            body,
            CornerRadius::same(4),
            Stroke::new(1.1_f32, outline_col),
            StrokeKind::Inside,
        );
        let nub = Rect::from_min_size(
            Pos2::new(body.right() + 0.8, body.center().y - 2.6),
            Vec2::new(2.0, 5.2),
        );
        p.rect_filled(nub, CornerRadius::same(1), outline_col);

        let inner = body.shrink(2.1);
        let fill_w = (inner.width() * (pct as f32 / 100.0)).max(2.0);
        let fill_rect = Rect::from_min_size(inner.min, Vec2::new(fill_w, inner.height()));
        let fill_col = if pct <= 20 {
            pal.red
        } else if pct <= 40 {
            pal.amber
        } else {
            pal.green
        };
        p.rect_filled(fill_rect, CornerRadius::same(2), fill_col);

        ui.label(
            RichText::new(format!("{pct}%"))
                .size(12.2)
                .strong()
                .color(pal.text_secondary),
        );
    });
}

/// Returns `true` when `backend` represents a transient hotswap/failover or waiting state
/// (rather than an active streaming transport) so UI badges never falsely report USB or Wi-Fi live.
pub(crate) fn is_transient_backend(backend: &str) -> bool {
    backend.starts_with("Reconnecting")
        || backend.starts_with("Switching")
        || backend.starts_with("Retrying")
        || backend.starts_with("Signal lost")
        || backend.starts_with("Đang chuyển")
        || backend.starts_with("Đang kết nối lại")
        || backend.starts_with("Đang thử lại")
        || backend.starts_with("Mất tín hiệu")
}

/// Paints the Dynamic Island pill **mathematically dead-centered** at `center_pos`
/// with auto-fitted width based on the measured text galley (never stretched or off-center!).
pub fn paint_dynamic_island_centered(
    painter: &Painter,
    center_pos: Pos2,
    busy_label: Option<&str>,
    toast: Option<(bool, &str)>,
    live_info: Option<(f32, &str)>,
    pal: IosPalette,
    time_sec: f64,
) {
    let (label, dot_col, is_spinning, border_col) = if let Some(busy) = busy_label {
        (
            truncate_chars(busy, 28),
            pal.accent,
            true,
            Color32::from_rgba_unmultiplied(pal.accent.r(), pal.accent.g(), pal.accent.b(), 175),
        )
    } else if let Some((is_err, msg)) = toast {
        let col = if is_err { pal.red } else { pal.green };
        (
            truncate_chars(msg, 30),
            col,
            false,
            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 165),
        )
    } else if let Some((fps, backend)) = live_info {
        if is_transient_backend(backend) {
            (
                truncate_chars(backend, 28),
                pal.amber,
                true,
                Color32::from_rgba_unmultiplied(pal.amber.r(), pal.amber.g(), pal.amber.b(), 175),
            )
        } else {
            let short_link = if backend.contains("AirPlay") {
                "AirPlay"
            } else if backend.contains("Wi-Fi") {
                "Wi-Fi"
            } else if backend.contains("USB") {
                "USB"
            } else {
                "Demo"
            };
            (
                format!("Mirra · {short_link} · {fps:.0} FPS"),
                pal.green,
                false,
                Color32::from_rgba_unmultiplied(pal.green.r(), pal.green.g(), pal.green.b(), 125),
            )
        }
    } else {
        (
            "Mirra".to_string(),
            Color32::from_rgb(42, 82, 160),
            false,
            Color32::from_rgba_unmultiplied(255, 255, 255, 38),
        )
    };

    let galley = painter.layout_no_wrap(label, FontId::proportional(12.4), Color32::WHITE);
    let pad_x = 14.0;
    let icon_gap = 18.0;
    let pill_w = (galley.size().x + pad_x * 2.0 + icon_gap).clamp(112.0, 248.0);
    let pill_h = 28.0;
    let pill_rect = Rect::from_center_size(center_pos, Vec2::new(pill_w, pill_h));

    // Pitch-black OLED Dynamic Island capsule
    painter.rect(
        pill_rect,
        CornerRadius::same(14),
        Color32::from_rgb(9, 10, 14),
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    // Leading status indicator (camera lens / live green dot / animated arc spinner)
    let dot_center = Pos2::new(pill_rect.left() + pad_x + 4.0, center_pos.y);
    if is_spinning {
        let base_a = (time_sec * 5.0) as f32;
        let pts: Vec<Pos2> = (0..=10)
            .map(|i| {
                let a = base_a + (i as f32 / 10.0) * (PI * 1.25);
                Pos2::new(dot_center.x + a.cos() * 4.5, dot_center.y + a.sin() * 4.5)
            })
            .collect();
        painter.add(Shape::line(pts, Stroke::new(1.6_f32, pal.accent)));
    } else if busy_label.is_none() && toast.is_none() && live_info.is_none() {
        // Subtle iPhone camera lens dot
        painter.circle_filled(dot_center, 4.4, Color32::from_rgb(20, 26, 40));
        painter.circle_filled(dot_center, 2.0, dot_col);
    } else {
        painter.circle_filled(dot_center, 3.8, dot_col);
    }

    // Crisp label centered vertically inside the remaining pill area
    let text_x = dot_center.x + 11.0;
    let text_pos = Pos2::new(text_x, center_pos.y - galley.size().y * 0.5);
    painter.galley(text_pos, galley, Color32::WHITE);
}

/// Mathematically centered Floating Pill Tab Bar docked at the bottom (iOS 26/27 style).
pub fn paint_floating_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    items: &[(T, IosIcon, &str)],
    pal: IosPalette,
) -> bool {
    let mut changed = false;
    let item_w = if items.len() >= 4 { 92.0 } else { 104.0 };
    let item_h = 36.0;
    let gap = 4.0;
    let pad_x = 6.0;
    let pad_y = 5.0;
    let dock_w =
        items.len() as f32 * item_w + (items.len().saturating_sub(1) as f32) * gap + pad_x * 2.0;
    let dock_h = item_h + pad_y * 2.0;

    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), dock_h), Sense::hover());
    let dock_rect = Rect::from_center_size(row_rect.center(), Vec2::new(dock_w, dock_h));

    // Subtle elevation shadow under floating pill dock
    if pal.is_glass {
        let shape = glass::raised(dock_rect, dock_h * 0.5, pal.tab_dock_bg, pal);
        ui.painter().add(shape);
    } else {
        let shadow_rect = dock_rect.translate(Vec2::new(0.0, 2.0));
        ui.painter().rect_filled(
            shadow_rect,
            CornerRadius::same(24),
            Color32::from_rgba_unmultiplied(0, 0, 0, if pal.is_dark { 75 } else { 22 }),
        );
        ui.painter().rect(
            dock_rect,
            CornerRadius::same(24),
            pal.tab_dock_bg,
            Stroke::new(1.0_f32, pal.card_border),
            StrokeKind::Inside,
        );
    }

    for (i, &(val, icon, label)) in items.iter().enumerate() {
        let active = *current == val;
        let x0 = dock_rect.left() + pad_x + i as f32 * (item_w + gap);
        let y0 = dock_rect.top() + pad_y;
        let btn_rect = Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(item_w, item_h));
        let resp = ui.interact(btn_rect, ui.id().with(("ios_tab", i)), Sense::click());
        if resp.hovered() && !active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let p = ui.painter();
        if active && pal.is_glass {
            p.add(glass::flat(
                btn_rect,
                item_h * 0.5,
                pal.tab_active_pill,
                pal,
            ));
        } else if active {
            p.rect(
                btn_rect,
                CornerRadius::same(18),
                pal.tab_active_pill,
                Stroke::new(
                    0.9_f32,
                    Color32::from_rgba_unmultiplied(
                        255,
                        255,
                        255,
                        if pal.is_dark { 32 } else { 0 },
                    ),
                ),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            p.rect_filled(
                btn_rect,
                CornerRadius::same(18),
                Color32::from_rgba_unmultiplied(
                    pal.text_primary.r(),
                    pal.text_primary.g(),
                    pal.text_primary.b(),
                    14,
                ),
            );
        }

        let icon_col = if active {
            pal.accent_text
        } else {
            pal.text_secondary
        };
        let text_col = if active {
            if pal.is_dark {
                Color32::WHITE
            } else {
                pal.accent_text
            }
        } else {
            pal.text_secondary
        };

        // Measure icon + text together so each tab item is centered inside its capsule!
        let galley = p.layout_no_wrap(label.to_string(), FontId::proportional(12.8), text_col);
        let ic_size = 14.5;
        let spacing = 6.0;
        let total_w = ic_size + spacing + galley.size().x;
        let start_x = btn_rect.center().x - total_w * 0.5;
        let ic_rect = Rect::from_center_size(
            Pos2::new(start_x + ic_size * 0.5, btn_rect.center().y),
            Vec2::splat(ic_size),
        );
        paint_icon(p, ic_rect, icon, icon_col);
        p.galley(
            Pos2::new(
                start_x + ic_size + spacing,
                btn_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_col,
        );

        if resp.clicked() && !active {
            *current = val;
            changed = true;
        }
    }

    changed
}
