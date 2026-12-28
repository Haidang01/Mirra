//! The glass look: Windows blurs what is behind the window, and every surface on it gets a light
//! sheen and a rim that catches light at the top left and, weaker, at the bottom right.

use super::theme::IosPalette;
use egui::epaint::Mesh;
use egui::{Color32, Painter, Pos2, Rect, Shape, Vec2};
use std::f32::consts::{FRAC_PI_2, SQRT_2, TAU};

/// Points along the outline of a rounded rectangle with their outward direction, clockwise.
fn outline(rect: Rect, radius: f32) -> Vec<(Pos2, Vec2)> {
    const PER_CORNER: usize = 12;
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5);
    let inner = rect.shrink(r);
    let corners = [
        inner.right_bottom(),
        inner.left_bottom(),
        inner.left_top(),
        inner.right_top(),
    ];
    let mut points = Vec::with_capacity(4 * (PER_CORNER + 1));
    for (i, corner) in corners.into_iter().enumerate() {
        for step in 0..=PER_CORNER {
            let turn = i as f32 + step as f32 / PER_CORNER as f32;
            let out = Vec2::angled(turn * FRAC_PI_2);
            points.push((corner + out * r, out));
        }
    }
    points
}

/// White at this opacity. `Color32::from_white_alpha` converts through linear light and comes out
/// far brighter than its alpha says.
pub(super) const fn veil(alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

fn white(alpha: f32) -> Color32 {
    veil(alpha.clamp(0.0, 255.0) as u8)
}

/// Paints one piece of glass. `fill` is the tint; `glow` scales the light on it.
fn glass_shape(rect: Rect, radius: f32, fill: Color32, glow: f32) -> Shape {
    let points = outline(rect, radius);
    let count = points.len() as u32;

    // A vertical sheen. Colors change evenly with height, so a plain fan shows no seams.
    let mut sheen = Mesh::default();
    let sheen_at = |y: f32| {
        let down = ((y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        white(glow * (22.0 - 20.0 * down))
    };
    sheen.colored_vertex(rect.center(), sheen_at(rect.center().y));
    for (point, out) in &points {
        sheen.colored_vertex(*point - *out * 0.5, sheen_at(point.y));
    }
    for i in 0..count {
        sheen.add_triangle(0, 1 + i, 1 + (i + 1) % count);
    }

    // The rim: four rings, faded on both sides so that it stays smooth.
    let light = Vec2::new(-1.0, -1.0) / SQRT_2;
    let mut rim = Mesh::default();
    for (point, out) in &points {
        let facing = out.dot(light);
        let strength = 34.0 + 150.0 * facing.max(0.0).powi(2) + 70.0 * (-facing).max(0.0).powi(2);
        for (inset, share) in [(0.0, 0.0), (0.5, 1.0), (1.1, 1.0), (1.9, 0.0)] {
            rim.colored_vertex(*point - *out * inset, white(glow * strength * share));
        }
    }
    for i in 0..count {
        let (a, b) = (i * 4, (i + 1) % count * 4);
        for ring in 0..3 {
            rim.add_triangle(a + ring, a + ring + 1, b + ring);
            rim.add_triangle(b + ring, a + ring + 1, b + ring + 1);
        }
    }

    Shape::Vec(vec![
        Shape::rect_filled(rect, radius, fill),
        Shape::mesh(sheen),
        Shape::mesh(rim),
    ])
}

/// A raised surface, with a soft shadow around it.
pub fn raised(rect: Rect, radius: f32, fill: Color32, pal: IosPalette) -> Shape {
    let shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(if pal.is_dark { 46 } else { 20 }),
    };
    Shape::Vec(vec![
        shadow.as_shape(rect, radius).into(),
        glass_shape(rect, radius, fill, pal.glow()),
    ])
}

/// A surface that lies flat on another one.
pub fn flat(rect: Rect, radius: f32, fill: Color32, pal: IosPalette) -> Shape {
    glass_shape(rect, radius, fill, pal.glow() * 0.8)
}

/// A deep blue that only lets a hint of the desktop through, so that text stays easy to read and
/// a bright desktop does not turn it gray.
fn paint_night(painter: &Painter, rect: Rect) {
    const OPACITY: f32 = 0.93;
    let top = Color32::from_rgb(19, 25, 40).gamma_multiply(OPACITY);
    let bottom = Color32::from_rgb(8, 10, 16).gamma_multiply(OPACITY);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Light that shows through the window from above, so the glass has something to bend.
pub fn paint_backlight(painter: &Painter, rect: Rect, pal: IosPalette) {
    if pal.is_dark {
        paint_night(painter, rect);
    }
    // One cool light from above in the dark. More colors mix with the desktop into mud there.
    let night = [
        (
            Vec2::new(0.5, -0.12),
            0.62,
            0.20,
            Color32::from_rgb(64, 120, 255),
        ),
        (
            Vec2::new(1.05, 1.05),
            0.5,
            0.07,
            Color32::from_rgb(60, 150, 255),
        ),
    ];
    let day = [
        (Vec2::new(0.12, 0.02), 0.75, 0.13, pal.accent),
        (
            Vec2::new(0.98, 0.42),
            0.62,
            0.13,
            Color32::from_rgb(150, 92, 255),
        ),
        (
            Vec2::new(0.18, 1.0),
            0.6,
            0.13,
            Color32::from_rgb(20, 190, 190),
        ),
    ];
    let glows = if pal.is_dark { &night[..] } else { &day[..] };
    for &(at, size, alpha, color) in glows {
        let center = rect.lerp_inside(at);
        let radius = rect.height() * size;
        let mut mesh = Mesh::default();
        // Three rings make the light fall off softly instead of in a cone.
        const SLICES: u32 = 48;
        mesh.colored_vertex(center, color.gamma_multiply(alpha));
        for (reach, share) in [(0.33, 0.62), (0.66, 0.2), (1.0, 0.0)] {
            for i in 0..SLICES {
                let out = Vec2::angled(i as f32 / SLICES as f32 * TAU);
                let color = color.gamma_multiply(alpha * share);
                mesh.colored_vertex(center + out * radius * reach, color);
            }
        }
        for i in 0..SLICES {
            let next = (i + 1) % SLICES;
            mesh.add_triangle(0, 1 + i, 1 + next);
            for ring in 0..2 {
                let (a, b) = (1 + ring * SLICES, 1 + (ring + 1) * SLICES);
                mesh.add_triangle(a + i, b + i, a + next);
                mesh.add_triangle(a + next, b + i, b + next);
            }
        }
        painter.with_clip_rect(rect).add(Shape::mesh(mesh));
    }
}

/// Whether Windows can blur what is behind a window (Windows 11 22H2 or later). Elsewhere the
/// window keeps a solid background, because text over a sharp desktop cannot be read.
pub fn is_supported() -> bool {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct VersionInfo {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            service_pack: [u16; 128],
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(info: *mut VersionInfo) -> i32;
        }
        let mut info = VersionInfo {
            size: std::mem::size_of::<VersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            service_pack: [0; 128],
        };
        // SAFETY: `info` is a valid RTL_OSVERSIONINFOW with its size filled in.
        unsafe { RtlGetVersion(&mut info) == 0 && info.build >= 22621 }
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_stays_on_the_edge_even_for_a_pill() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(120.0, 40.0));
        for radius in [0.0, 8.0, 20.0, 99.0] {
            for (point, out) in outline(rect, radius) {
                assert!(rect.expand(0.01).contains(point), "{radius}: {point:?}");
                assert!((out.length() - 1.0).abs() < 1e-4);
            }
        }
    }
}
