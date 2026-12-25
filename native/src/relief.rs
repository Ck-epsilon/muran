//! GPU-friendly artwork re-lighting, expressed as plain pixels.
//!
//! The source cover is never modified on disk. This derives a height field
//! from luminance, lights it from below with a warm pool of light, and returns
//! an RGBA frame that the renderer uploads as a native texture. The same pure
//! function powers tests and the optional headless benchmark.

use egui::ColorImage;

/// A normalized, centre-cropped square preview. Keeping this at 512 leaves
/// plenty of headroom at the default 446pt cover size even on 150% displays.
pub fn square_preview(bytes: &[u8], max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let side = decoded.width().min(decoded.height());
    let x = (decoded.width() - side) / 2;
    let y = (decoded.height() - side) / 2;
    let square = decoded.crop_imm(x, y, side, side).to_rgb8();
    let resized = image::imageops::resize(&square, max, max, image::imageops::FilterType::Lanczos3);
    Some((max, max, resized.into_raw()))
}

pub fn from_file(path: &str, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    square_preview(&bytes, max)
}

/// A preview texture plus the decoded source's proportions for room layout.
///
/// The texture's pixel dimensions are integers and may round a very thin
/// decoded source to one pixel on its short edge. `aspect` is measured before
/// that rounding, so the listening room still lays the whole source out at
/// its original proportions when it draws the texture.
pub struct RoomPreview {
    pub width: u32,
    pub height: u32,
    pub aspect: f32,
    pub rgb: Vec<u8>,
}

/// Keep the complete illustration in proportion for the large listening room.
/// Smaller sources stay at native size; larger ones are bounded by `max`.
pub fn room_preview(bytes: &[u8], max: u32) -> Option<RoomPreview> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }
    let aspect = width as f32 / height as f32;
    let longest = width.max(height).max(1);
    let rgb = decoded.to_rgb8();
    if longest <= max {
        return Some(RoomPreview {
            width,
            height,
            aspect,
            rgb: rgb.into_raw(),
        });
    }
    let max = max.max(1);
    let scale = max as f32 / longest as f32;
    let scaled_width = ((width as f32 * scale).round() as u32).max(1);
    let scaled_height = ((height as f32 * scale).round() as u32).max(1);
    let resized = image::imageops::resize(
        &rgb,
        scaled_width,
        scaled_height,
        image::imageops::FilterType::Lanczos3,
    );
    Some(RoomPreview {
        width: scaled_width,
        height: scaled_height,
        aspect,
        rgb: resized.into_raw(),
    })
}

pub fn room_from_file(path: &str, max: u32) -> Option<RoomPreview> {
    let bytes = std::fs::read(path).ok()?;
    room_preview(&bytes, max)
}

/// Apply the listening room's lighting model to an RGB preview. The field is
/// measured in source pixels, so rectangular illustrations keep their aspect.
///
/// `depth` is the relief amount (the persisted preference, 0..1), `intensity`
/// the warm-light amount and `breath` the live RMS output signal (-1..1).
pub fn relight(
    rgb: &[u8],
    width: u32,
    height: u32,
    depth: f32,
    intensity: f32,
    breath: f32,
) -> ColorImage {
    let depth = (depth / 100.0).clamp(0.0, 1.0);
    let (w, h) = (width as usize, height as usize);
    let n = w * h;
    assert_eq!(rgb.len(), n * 3);
    let mut luma = vec![0.0f32; n];
    for i in 0..n {
        luma[i] = (0.2126 * rgb[i * 3] as f32
            + 0.7152 * rgb[i * 3 + 1] as f32
            + 0.0722 * rgb[i * 3 + 2] as f32)
            / 255.0;
    }
    // A broad soft height field. Three separable box passes give a rounded,
    // embossed edge rather than a noisy per-pixel filter.
    let mut soft = luma.clone();
    let mut scratch = vec![0.0f32; n];
    let rad = 2usize;
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0;
                for k in x.saturating_sub(rad)..=(x + rad).min(w - 1) {
                    sum += soft[y * w + k];
                }
                scratch[y * w + x] = sum / (2 * rad + 1) as f32;
            }
        }
        for x in 0..w {
            for y in 0..h {
                let mut sum = 0.0;
                for k in y.saturating_sub(rad)..=(y + rad).min(h - 1) {
                    sum += scratch[k * w + x];
                }
                soft[y * w + x] = sum / (2 * rad + 1) as f32;
            }
        }
    }
    // Warm downward-facing light plus a soft cool fill from above. Screen
    // coordinates grow downward, so a positive Y gradient catches the light
    // from the bottom of the sleeve.
    let lx: f32 = 0.10;
    let ly: f32 = 0.82;
    let lz: f32 = 0.56;
    let ln = (lx * lx + ly * ly + lz * lz).sqrt();
    let glow = intensity.clamp(0.0, 1.0) * (1.0 + breath.clamp(-1.0, 1.0) * 0.12);
    let mut out = vec![egui::Color32::BLACK; n];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let xl = x.saturating_sub(1);
            let xr = (x + 1).min(w - 1);
            let yu = y.saturating_sub(1);
            let yd = (y + 1).min(h - 1);
            // Height gradient. Soft luminance makes broad faces lift while
            // high-contrast linework (type, stripes) keeps its crisp edge.
            let blend = 0.42 + depth.clamp(0.0, 1.0) * 0.40;
            let gx = ((soft[y * w + xr] - soft[y * w + xl]) * blend
                + (luma[y * w + xr] - luma[y * w + xl]) * (1.0 - blend))
                * 6.5;
            let gy = ((soft[yd * w + x] - soft[yu * w + x]) * blend
                + (luma[yd * w + x] - luma[yu * w + x]) * (1.0 - blend))
                * 6.5;
            // Normal of z = depth * height. The dot with light is made
            // relative to a flat surface, giving highlights on the side
            // facing the lamp and shade on the away side.
            let nx = -gx * depth.max(0.12);
            let ny = -gy * depth.max(0.12);
            let inv = 1.0 / (nx * nx + ny * ny + 1.0).sqrt();
            let dot = (nx * lx + ny * ly + lz) * inv / ln;
            let flat = lz / ln;
            let delta = (dot - flat) * (0.68 + glow * 0.36);
            // Preserve hue while lifting warm tones. Avoid clipping the
            // typography into illegibility by keeping the gain bounded.
            let gain = (1.0 + delta).clamp(0.58, 1.78);
            let base_lum = luma[i];
            let warm = glow * (0.032 + delta.max(0.0) * 0.26) * (0.32 + base_lum);
            let r = rgb[i * 3] as f32 * gain + warm * 255.0 * 1.00;
            let g = rgb[i * 3 + 1] as f32 * gain + warm * 255.0 * 0.70;
            let b = rgb[i * 3 + 2] as f32 * gain + warm * 255.0 * 0.42;
            out[i] = egui::Color32::from_rgb(
                r.min(255.0).max(0.0) as u8,
                g.min(255.0).max(0.0) as u8,
                b.min(255.0).max(0.0) as u8,
            );
        }
    }
    ColorImage::new([w, h], out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relighting_preserves_dimensions_and_modifies_gradient() {
        let rgb: Vec<u8> = (0..32 * 32)
            .flat_map(|i| {
                let v = ((i % 32) * 8) as u8;
                [v, v / 2, 100]
            })
            .collect();
        let lit = relight(&rgb, 32, 32, 60.0, 0.7, 0.2);
        assert_eq!(lit.width(), 32);
        assert_eq!(lit.height(), 32);
        assert!(lit
            .pixels()
            .iter()
            .any(|p| p.r() != rgb[(32 * 16 + 16) * 3]));
        let again = relight(&rgb, 32, 32, 60.0, 0.7, 0.2);
        assert_eq!(lit.pixels(), again.pixels());
    }

    #[test]
    fn rectangular_relight_keeps_resolution_and_changes_pixels() {
        let (width, height) = (64usize, 36usize);
        let rgb: Vec<u8> = (0..width * height)
            .flat_map(|i| {
                let v = ((i % width) * 4) as u8;
                [v, v / 2, 100]
            })
            .collect();
        let lit = relight(&rgb, width as u32, height as u32, 60.0, 0.7, 0.2);
        assert_eq!(lit.width(), width);
        assert_eq!(lit.height(), height);
        assert!(lit
            .pixels()
            .iter()
            .zip(rgb.chunks_exact(3))
            .any(|(pixel, source)| pixel.r() != source[0]));
    }

    #[test]
    fn room_preview_preserves_whole_landscape_and_portrait_frames() {
        for (source_width, source_height) in [(120u32, 80u32), (60, 120), (120, 120)] {
            let source = image::RgbImage::from_fn(source_width, source_height, |x, y| {
                image::Rgb([x as u8, y as u8, 77])
            });
            let mut cursor = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(source)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .unwrap();
            let preview = room_preview(cursor.get_ref(), 64).unwrap();
            assert_eq!(preview.width.max(preview.height), 64);
            assert_eq!(
                preview.rgb.len(),
                preview.width as usize * preview.height as usize * 3
            );
            let source_ratio = source_width as f32 / source_height as f32;
            assert!((preview.width as f32 / preview.height as f32 - source_ratio).abs() < 0.02);
            assert_eq!(preview.aspect, source_ratio);
        }
    }

    #[test]
    fn room_preview_retains_original_aspect_after_extreme_thumbnail_rounding() {
        for (source_width, source_height) in [(4000u32, 10u32), (10, 4000)] {
            let source =
                image::RgbImage::from_pixel(source_width, source_height, image::Rgb([23, 80, 140]));
            let mut cursor = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(source)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .unwrap();
            let preview = room_preview(cursor.get_ref(), 512).unwrap();
            assert_eq!(preview.width.min(preview.height), 1);
            assert_eq!(preview.width.max(preview.height), 512);
            let source_ratio = source_width as f32 / source_height as f32;
            assert_eq!(preview.aspect, source_ratio);
            // The decoded texture would be visibly distorted if this rounded
            // size were also used as the room's layout aspect.
            let rounded_ratio = preview.width as f32 / preview.height as f32;
            assert!((rounded_ratio / source_ratio - 1.0).abs() > 0.2);
            assert_eq!(preview.rgb.len(), 512 * 3);
        }
    }
}
