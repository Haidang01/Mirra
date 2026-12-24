//! The app icon: a phone standing beside a computer screen. Drawn in code, so it is sharp at
//! every size. `mirra-cli/build.rs` includes this file too, for the icon inside the exe.

type Rgb = [f32; 3];

const TEAL: Rgb = [34.0, 199.0, 169.0];
const BLUE: Rgb = [11.0, 99.0, 216.0];
const DEEP_BLUE: Rgb = [12.0, 79.0, 180.0];
const WHITE: Rgb = [255.0; 3];

/// Straight-alpha RGBA pixels, row by row. Shapes are measured on a 100 by 100 sheet.
pub fn render(size: u32) -> Vec<u8> {
    let pixel = 100.0 / size as f32;
    // The see-through computer screen needs more weight when only a few pixels are left for it.
    let screen_alpha = if size <= 32 { 0.5 } else { 0.36 };
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let x = (column as f32 + 0.5) * pixel;
            let y = (row as f32 + 0.5) * pixel;
            let cover = |cx, cy, w, h, r| {
                (0.5 - rounded_box(x - cx, y - cy, w, h, r) / pixel).clamp(0.0, 1.0)
            };

            let badge = cover(50.0, 50.0, 92.0, 92.0, 22.0);
            let mut color = mix(TEAL, BLUE, ((x + y - 8.0) / 184.0).clamp(0.0, 1.0));

            let computer = cover(43.0, 45.0, 56.0, 40.0, 6.0)
                .max(cover(43.0, 69.0, 18.0, 9.0, 0.0))
                .max(cover(43.0, 75.0, 36.0, 5.0, 2.5));
            color = mix(color, WHITE, computer * screen_alpha);

            color = mix(color, DEEP_BLUE, cover(67.5, 58.0, 33.0, 54.0, 9.5));
            color = mix(color, WHITE, cover(67.5, 58.0, 27.0, 48.0, 6.5));
            color = mix(color, DEEP_BLUE, cover(67.5, 39.1, 10.0, 3.2, 1.6));

            rgba.extend(color.map(|c| c.round() as u8));
            rgba.push((badge * 255.0).round() as u8);
        }
    }
    rgba
}

/// Distance to the edge of a box centred on the origin, negative inside.
fn rounded_box(x: f32, y: f32, width: f32, height: f32, radius: f32) -> f32 {
    let dx = x.abs() - width / 2.0 + radius;
    let dy = y.abs() - height / 2.0 + radius;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
}
