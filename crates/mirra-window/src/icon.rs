use crate::icon_art;
use winit::window::{Icon, WindowAttributes};

/// The app icon as a PNG file.
pub fn png(size: u32) -> image::ImageResult<Vec<u8>> {
    let mut file = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut file,
        &icon_art::render(size),
        size,
        size,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )?;
    Ok(file.into_inner())
}

/// Backgrounds for `letter_tile`, dark enough for white letters.
pub const TILE_COLORS: [[u8; 3]; 8] = [
    [0, 108, 224],
    [200, 58, 48],
    [30, 130, 76],
    [176, 92, 0],
    [122, 72, 200],
    [0, 122, 138],
    [196, 48, 116],
    [84, 96, 116],
];

/// A square PNG picture with the round corners of an iPhone icon.
pub fn rounded(picture: &[u8]) -> image::ImageResult<Vec<u8>> {
    let mut picture = read_png(picture)?;
    round_corners(&mut picture);
    to_png(&picture)
}

/// A PNG picture in `size`, smoother than when the screen shrinks it.
pub(crate) fn small_picture(picture: &[u8], size: u32) -> image::ImageResult<image::RgbaImage> {
    let filter = image::imageops::FilterType::Triangle;
    let picture = read_png(picture)?;
    Ok(image::imageops::resize(&picture, size, size, filter))
}

fn read_png(picture: &[u8]) -> image::ImageResult<image::RgbaImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(picture), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    reader.limits(limits);
    Ok(reader.decode()?.into_rgba8())
}

/// A PNG picture of `letter` on a colored tile.
pub fn letter_tile(letter: char, color: [u8; 3], size: u32) -> image::ImageResult<Vec<u8>> {
    use ab_glyph::{Font, FontVec, ScaleFont};
    let [r, g, b] = color;
    let mut tile = image::RgbaImage::from_pixel(size, size, image::Rgba([r, g, b, 255]));
    let font = std::fs::read(mirra_core::platform_paths::system_fonts_dir().join("segoeuib.ttf"))?;
    let font = FontVec::try_from_vec(font).map_err(std::io::Error::other)?;
    let scale = font.as_scaled(size as f32 * 0.72);
    if let Some(shape) = font.outline_glyph(scale.scaled_glyph(letter)) {
        let bounds = shape.px_bounds();
        let left = (size as f32 - bounds.width()) / 2.0;
        let top = (size as f32 - bounds.height()) / 2.0;
        shape.draw(|x, y, cover| {
            let (x, y) = (x + left.max(0.0) as u32, y + top.max(0.0) as u32);
            if let Some(pixel) = tile.get_pixel_mut_checked(x, y) {
                for part in &mut pixel.0[..3] {
                    *part += ((255 - *part) as f32 * cover.clamp(0.0, 1.0)) as u8;
                }
            }
        });
    }
    round_corners(&mut tile);
    to_png(&tile)
}

fn round_corners(picture: &mut image::RgbaImage) {
    let (width, height) = (picture.width() as f32, picture.height() as f32);
    let radius = width.min(height) * 0.225;
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let past = |at: u32, size: f32| {
            let at = at as f32 + 0.5;
            (radius - at.min(size - at)).max(0.0)
        };
        let cover = radius + 0.5 - past(x, width).hypot(past(y, height));
        pixel.0[3] = (f32::from(pixel.0[3]) * cover.clamp(0.0, 1.0)) as u8;
    }
}

fn to_png(picture: &image::RgbaImage) -> image::ImageResult<Vec<u8>> {
    let mut file = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut file, image::ImageFormat::Png)?;
    Ok(file.into_inner())
}

/// Sets the icon of the title bar and of the taskbar. Without the second one Windows takes the
/// icon it remembers for the exe, which can be an outdated one.
pub fn with_app_icon(attributes: WindowAttributes) -> WindowAttributes {
    let size = 64u32;
    let Ok(icon) = Icon::from_rgba(icon_art::render(size), size, size) else {
        return attributes;
    };
    #[cfg(target_os = "windows")]
    let attributes = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attributes.with_taskbar_icon(Some(icon.clone()))
    };
    attributes.with_window_icon(Some(icon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_have_round_corners() {
        let tile = letter_tile('Đ', TILE_COLORS[0], 96).unwrap();
        let tile = image::load_from_memory(&rounded(&tile).unwrap()).unwrap();
        let tile = tile.into_rgba8();
        assert_eq!(tile.get_pixel(0, 0)[3], 0);
        assert_eq!(tile.get_pixel(48, 1)[3], 255);
        assert!(tile.pixels().any(|p| p.0 == [255; 4]), "the letter shows");
        assert!(rounded(b"no picture").is_err());
    }
}
