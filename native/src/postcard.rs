//! A static, local postcard for a listening annotation. This is the native
//! replacement for the Canvas painter: geometry follows `postcardLayout.ts`,
//! while glyphs and vector shapes are rasterized on the CPU and PNG-encoded
//! without a browser, WebView, or network request.

use crate::backend::model::Annotation;
use crate::exports::ExportOutcome;
use fontdue::Font;
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_skia::{
    FillRule, FilterQuality, GradientStop, IntSize, LineCap, LineJoin, LinearGradient, Paint,
    PathBuilder, Pattern, Pixmap, Point, Rect, SpreadMode, Stroke, Transform,
};

pub const POSTCARD_WIDTH: u32 = 1200;
pub const POSTCARD_ART_HEIGHT: u32 = 520;
pub const POSTCARD_PAD: u32 = 76;
pub const POSTCARD_CONTENT_WIDTH: u32 = POSTCARD_WIDTH - POSTCARD_PAD * 2;
pub const POSTCARD_MAX_HEIGHT: u32 = 8000;
pub const POSTCARD_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const POSTCARD_SCALES: [f32; 8] = [1.0, 0.94, 0.88, 0.82, 0.76, 0.70, 0.64, 0.58];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PostcardTextLayout {
    pub subtitle_font_size: u32,
    pub subtitle_line_height: u32,
    pub private_font_size: u32,
    pub private_line_height: u32,
    pub header_start: u32,
    pub subtitle_start: u32,
    pub divider_y: u32,
    pub height: u32,
}

/// Pure geometry shared with tests, ported from the legacy layout contract.
pub fn layout_postcard_text(
    subtitle_lines: usize,
    private_lines: usize,
    scale: f32,
) -> PostcardTextLayout {
    let subtitle_font_size = (35.0 * scale).round() as u32;
    let subtitle_line_height = (52.0 * scale).round() as u32;
    let private_font_size = (29.0 * scale).round() as u32;
    let private_line_height = (48.0 * scale).round() as u32;
    let header_start = POSTCARD_ART_HEIGHT + 67;
    let subtitle_start = header_start + 38;
    let mut bottom =
        subtitle_start + subtitle_lines.saturating_sub(1) as u32 * subtitle_line_height;
    if subtitle_lines > 0 {
        bottom += (42.0 * scale).round() as u32;
    }
    let divider_y = bottom + 22;
    let mut cursor = divider_y + 25;
    if private_lines > 0 {
        cursor += (32.0 * scale).round() as u32;
        cursor += private_lines as u32 * private_line_height;
    }
    PostcardTextLayout {
        subtitle_font_size,
        subtitle_line_height,
        private_font_size,
        private_line_height,
        header_start,
        subtitle_start,
        divider_y,
        height: 900.max(cursor + 76),
    }
}

struct FontBook {
    sans: Font,
    serif: Font,
    mono: Font,
    fallback: Vec<Font>,
}

#[derive(Clone, Copy)]
enum FontRole {
    Sans,
    Serif,
    Mono,
}

impl FontBook {
    fn load() -> Result<Self, String> {
        let directory = crate::theme::windows_fonts_dir();
        let sans = first_font(
            &directory,
            &["msyh.ttc", "msyh.ttf", "Deng.ttf", "simsun.ttc"],
        )
        .ok_or_else(|| "未能读取系统中的中文字体，这张明信片没有生成。".to_owned())?;
        // fontdue uses the face's own design rather than synthesizing 500/600
        // weights; the regular sans face serves the body and metadata.
        let serif = first_font(&directory, &["NotoSerifSC-VF.ttf", "simsun.ttc"])
            .unwrap_or_else(|| sans.clone());
        // The legacy template asked for Cascadia Mono, then Consolas. Keep the
        // same order, and fall back to the UI face if neither is installed.
        let mono = first_font(
            &directory,
            &["CascadiaMono.ttf", "consolab.ttf", "consola.ttf"],
        )
        .unwrap_or_else(|| sans.clone());
        // Optional system faces are only for characters absent from the
        // selected family. No font bytes are bundled or downloaded.
        let fallback = [
            "seguisym.ttf",
            "seguiemj.ttf",
            "malgun.ttf",
            "SimsunExtG.ttf",
        ]
        .iter()
        .filter_map(|name| first_font(&directory, &[name]))
        .collect();
        Ok(Self {
            sans,
            serif,
            mono,
            fallback,
        })
    }

    fn primary(&self, role: FontRole) -> &Font {
        match role {
            FontRole::Sans => &self.sans,
            FontRole::Serif => &self.serif,
            FontRole::Mono => &self.mono,
        }
    }

    /// Pick the first face with a real outline for this character. A cmap
    /// entry alone is not enough: color/bitmap-only emoji would otherwise
    /// silently rasterize as an empty box in fontdue's monochrome renderer.
    fn face(&self, role: FontRole, character: char, px: f32) -> Option<&Font> {
        let primary = self.primary(role);
        if primary.has_glyph(character) {
            return Some(primary);
        }
        for font in [&self.sans, &self.serif, &self.mono]
            .into_iter()
            .chain(self.fallback.iter())
        {
            if font.has_glyph(character)
                && font
                    .rasterize(character, px.max(1.0))
                    .1
                    .iter()
                    .any(|&coverage| coverage != 0)
            {
                return Some(font);
            }
        }
        None
    }

    fn missing_message(&self, character: char) -> String {
        let encoded = format!("U+{:04X}", character as u32);
        format!("系统字体无法以单色栅格显示字符「{character}」（{encoded}）。这张明信片没有生成，旁注没有改动；请替换或删去该字符后再试。")
    }
}

/// Joiners and variation selectors choose how neighboring glyphs are drawn;
/// they do not occupy a cell of their own in this renderer.
fn is_unpainted(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}' | '\u{E0100}'..='\u{E01EF}')
}

/// fontdue gives us glyph outlines, not a text shaper. Accept standalone
/// outlines and ordinary ignorable code points, but refuse sequences that
/// need mark attachment, ZWJ composition, skin tones, flags, or keycaps.
/// Drawing those as independent glyphs would silently produce a different
/// message from the one the listener wrote.
fn validate_supported_text(text: &str) -> Result<(), String> {
    for character in text.chars() {
        if character == '\u{200D}'
            || matches!(character, '\u{E0020}'..='\u{E007F}' | '\u{1100}'..='\u{115E}' | '\u{1161}'..='\u{11FF}' | '\u{A960}'..='\u{A97F}' | '\u{D7B0}'..='\u{D7FF}')
        {
            return Err(unsupported_sequence_message(character));
        }
        if is_unpainted(character) {
            continue;
        }
        if unicode_normalization::char::is_combining_mark(character)
            || matches!(character, '\u{1F1E6}'..='\u{1F1FF}' | '\u{1F3FB}'..='\u{1F3FF}')
        {
            return Err(unsupported_sequence_message(character));
        }
    }
    Ok(())
}

fn unsupported_sequence_message(character: char) -> String {
    format!("这张明信片暂不支持需要叠加定位或合字整形的字符序列（遇到 U+{:04X}）。没有生成图片，旁注没有改动；请改用独立的字符或预组合字符后再试。", character as u32)
}

fn first_font(directory: &Path, names: &[&str]) -> Option<Font> {
    names.iter().find_map(|name| {
        let bytes = std::fs::read(directory.join(name)).ok()?;
        Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
    })
}

static FONTS: OnceLock<Result<FontBook, String>> = OnceLock::new();

fn fonts() -> Result<&'static FontBook, String> {
    FONTS
        .get_or_init(FontBook::load)
        .as_ref()
        .map_err(Clone::clone)
}

/// The finished raster. `rgba` is the opaque, premultiplied top-down RGBA
/// pixmap for the in-app preview (equal to straight RGBA at alpha 255);
/// `png` is exactly what the save dialog writes.
pub struct RenderedPostcard {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub png: Vec<u8>,
}

/// Format like the legacy postcard's `formatTime`: zero-padded seconds, an
/// unpadded minute, and hours only when present. This is deliberately not the
/// player's clock formatting, which uses a different minute width.
pub fn format_time(ms: f64) -> String {
    let total = if ms.is_finite() {
        (ms.max(0.0) / 1000.0).floor() as u64
    } else {
        0
    };
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn title_glyph(title: &str) -> char {
    let trimmed = title.trim();
    trimmed
        .chars()
        .find(|c| c.is_alphabetic())
        .or_else(|| trimmed.chars().next())
        .unwrap_or('幕')
}

fn measure(fonts: &FontBook, role: FontRole, px: f32, text: &str) -> Result<f32, String> {
    let mut width = 0.0;
    let mut previous: Option<(&Font, char)> = None;
    for character in text.chars() {
        if is_unpainted(character) {
            continue;
        }
        let font = fonts
            .face(role, character, px)
            .ok_or_else(|| fonts.missing_message(character))?;
        if let Some((left, previous_character)) = previous {
            if std::ptr::eq(left, font) {
                width += font
                    .horizontal_kern(previous_character, character, px)
                    .unwrap_or(0.0);
            }
        }
        width += font.metrics(character, px).advance_width;
        previous = Some((font, character));
    }
    Ok(width)
}

fn fit_text(fonts: &FontBook, px: f32, text: &str, max_width: f32) -> Result<String, String> {
    if measure(fonts, FontRole::Sans, px, text)? <= max_width {
        return Ok(text.to_owned());
    }
    let mut characters: Vec<char> = text.chars().collect();
    while characters.len() > 1 {
        let mut candidate: String = characters.iter().collect();
        candidate.push('…');
        if measure(fonts, FontRole::Sans, px, &candidate)? <= max_width {
            break;
        }
        characters.pop();
    }
    Ok(characters.iter().collect::<String>() + "…")
}

fn wrap_text(
    fonts: &FontBook,
    role: FontRole,
    px: f32,
    text: &str,
    max_width: f32,
) -> Result<Vec<String>, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut result = Vec::new();
    for paragraph in normalized.split('\n') {
        let mut line = String::new();
        for character in paragraph.chars() {
            let mut candidate = line.clone();
            candidate.push(character);
            if !line.is_empty() && measure(fonts, role, px, &candidate)? > max_width {
                result.push(line.trim_end().to_owned());
                line = if character.is_whitespace() {
                    String::new()
                } else {
                    character.to_string()
                };
            } else {
                line = candidate;
            }
        }
        result.push(line.trim_end().to_owned());
    }
    Ok(result)
}

struct Canvas {
    pixmap: Pixmap,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        Ok(Self {
            pixmap: Pixmap::new(width, height)
                .ok_or_else(|| "这张明信片的画布没有分配成功。".to_owned())?,
        })
    }

    fn set(&mut self, r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, a);
        paint.anti_alias = true;
        paint
    }

    fn gradient(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stops: &[(f32, u8, u8, u8, u8)],
    ) -> Paint<'static> {
        let stops = stops
            .iter()
            .map(|&(offset, r, g, b, a)| {
                GradientStop::new(offset, tiny_skia::Color::from_rgba8(r, g, b, a))
            })
            .collect();
        let shader = LinearGradient::new(
            Point::from_xy(x0, y0),
            Point::from_xy(x1, y1),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        )
        .expect("postcard gradient stops are valid constants");
        let mut paint = Paint::default();
        paint.shader = shader;
        paint.anti_alias = true;
        paint
    }

    fn rect(&mut self, x: f32, y: f32, width: f32, height: f32, paint: &Paint) {
        if let Some(rect) = Rect::from_xywh(x, y, width, height) {
            self.pixmap
                .fill_rect(rect, paint, Transform::identity(), None);
        }
    }

    fn round_rect(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        fill: &Paint,
        stroke: Option<&Paint>,
        line_width: f32,
    ) {
        let r = radius.min(width / 2.0).min(height / 2.0);
        let k = 0.552_284_8 * r;
        let mut builder = PathBuilder::new();
        builder.move_to(x + r, y);
        builder.line_to(x + width - r, y);
        builder.cubic_to(x + width - r + k, y, x + width, y + r - k, x + width, y + r);
        builder.line_to(x + width, y + height - r);
        builder.cubic_to(
            x + width,
            y + height - r + k,
            x + width - r + k,
            y + height,
            x + width - r,
            y + height,
        );
        builder.line_to(x + r, y + height);
        builder.cubic_to(
            x + r - k,
            y + height,
            x,
            y + height - r + k,
            x,
            y + height - r,
        );
        builder.line_to(x, y + r);
        builder.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        builder.close();
        if let Some(path) = builder.finish() {
            self.pixmap
                .fill_path(&path, fill, FillRule::Winding, Transform::identity(), None);
            if let Some(stroke_paint) = stroke {
                let mut outline = Stroke::default();
                outline.width = line_width;
                self.pixmap
                    .stroke_path(&path, stroke_paint, &outline, Transform::identity(), None);
            }
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, radius: f32, paint: &Paint) {
        let mut builder = PathBuilder::new();
        if let Some(rect) = Rect::from_xywh(cx - radius, cy - radius, radius * 2.0, radius * 2.0) {
            builder.push_oval(rect);
            if let Some(path) = builder.finish() {
                self.pixmap
                    .fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, paint: &Paint) {
        let mut builder = PathBuilder::new();
        builder.move_to(x0, y0);
        builder.line_to(x1, y1);
        if let Some(path) = builder.finish() {
            let mut stroke = Stroke::default();
            stroke.width = width;
            stroke.line_cap = LineCap::Butt;
            stroke.line_join = LineJoin::Round;
            self.pixmap
                .stroke_path(&path, paint, &stroke, Transform::identity(), None);
        }
    }

    fn outline_rect(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        line_width: f32,
        paint: &Paint,
    ) {
        let mut builder = PathBuilder::new();
        builder.move_to(x, y);
        builder.line_to(x + width, y);
        builder.line_to(x + width, y + height);
        builder.line_to(x, y + height);
        builder.close();
        if let Some(path) = builder.finish() {
            let mut stroke = Stroke::default();
            stroke.width = line_width;
            self.pixmap
                .stroke_path(&path, paint, &stroke, Transform::identity(), None);
        }
    }

    /// Blend a fontdue coverage bitmap onto our opaque paper. All text is
    /// drawn after either an opaque illustration or the opaque paper wash.
    fn text(
        &mut self,
        fonts: &FontBook,
        role: FontRole,
        px: f32,
        text: &str,
        x: f32,
        baseline: f32,
        rgba: [u8; 4],
    ) -> Result<(), String> {
        let width = self.pixmap.width() as i32;
        let height = self.pixmap.height() as i32;
        let data = self.pixmap.data_mut();
        let mut pen = x;
        let mut previous: Option<(&Font, char)> = None;
        for character in text.chars() {
            if is_unpainted(character) {
                continue;
            }
            let font = fonts
                .face(role, character, px)
                .ok_or_else(|| fonts.missing_message(character))?;
            if let Some((left, previous_character)) = previous {
                if std::ptr::eq(left, font) {
                    pen += font
                        .horizontal_kern(previous_character, character, px)
                        .unwrap_or(0.0);
                }
            }
            let (metrics, coverage) = font.rasterize(character, px);
            if coverage.iter().all(|&coverage| coverage == 0) && !character.is_whitespace() {
                return Err(fonts.missing_message(character));
            }
            let gx = (pen + metrics.xmin as f32).round() as i32;
            let gy = (baseline - metrics.ymin as f32 - metrics.height as f32).round() as i32;
            for row in 0..metrics.height {
                let py = gy + row as i32;
                if py < 0 || py >= height {
                    continue;
                }
                for column in 0..metrics.width {
                    let px_x = gx + column as i32;
                    if px_x < 0 || px_x >= width {
                        continue;
                    }
                    let coverage = coverage[row * metrics.width + column] as u32;
                    if coverage == 0 {
                        continue;
                    }
                    let alpha = (coverage * rgba[3] as u32 + 127) / 255;
                    let inverse = 255 - alpha;
                    let index = ((py * width + px_x) * 4) as usize;
                    for channel in 0..3 {
                        data[index + channel] = ((rgba[channel] as u32 * alpha
                            + data[index + channel] as u32 * inverse
                            + 127)
                            / 255) as u8;
                    }
                    data[index + 3] = 255;
                }
            }
            pen += metrics.advance_width;
            previous = Some((font, character));
        }
        Ok(())
    }

    fn centered_text(
        &mut self,
        fonts: &FontBook,
        role: FontRole,
        px: f32,
        text: &str,
        center_x: f32,
        baseline: f32,
        rgba: [u8; 4],
    ) -> Result<(), String> {
        let width = measure(fonts, role, px, text)?;
        self.text(
            fonts,
            role,
            px,
            text,
            center_x - width / 2.0,
            baseline,
            rgba,
        )
    }

    fn right_text(
        &mut self,
        fonts: &FontBook,
        role: FontRole,
        px: f32,
        text: &str,
        right: f32,
        baseline: f32,
        rgba: [u8; 4],
    ) -> Result<(), String> {
        let width = measure(fonts, role, px, text)?;
        self.text(fonts, role, px, text, right - width, baseline, rgba)
    }

    /// Paint a single decorative glyph centred by its actual ink bounding box,
    /// rather than by Canvas's em-relative `middle` baseline.
    fn ink_centered(
        &mut self,
        fonts: &FontBook,
        role: FontRole,
        px: f32,
        text: &str,
        center_x: f32,
        center_y: f32,
        rgba: [u8; 4],
    ) -> Result<(), String> {
        let character = text
            .chars()
            .find(|&character| !is_unpainted(character))
            .unwrap_or('幕');
        let font = fonts
            .face(role, character, px)
            .ok_or_else(|| fonts.missing_message(character))?;
        let (metrics, coverage) = font.rasterize(character, px);
        if coverage.iter().all(|&coverage| coverage == 0) && !character.is_whitespace() {
            return Err(fonts.missing_message(character));
        }
        let pen_x = center_x - metrics.xmin as f32 - metrics.width as f32 / 2.0;
        let baseline = center_y + metrics.ymin as f32 + metrics.height as f32 / 2.0;
        self.text(fonts, role, px, text, pen_x, baseline, rgba)
    }
}

fn artwork_pixmap(path: &str) -> Result<Pixmap, String> {
    let bytes = std::fs::read(path)
        .map_err(|_| "插画局部未能载入。请确认插画还在原处，再把这张旁注做成明信片。".to_owned())?;
    let image = image::load_from_memory(&bytes)
        .map_err(|_| "插画局部未能载入。请确认插画还在原处，再把这张旁注做成明信片。".to_owned())?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut premultiplied = rgba.into_raw();
    for pixel in premultiplied.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * alpha + 127) / 255) as u8;
            }
        }
    }
    Pixmap::from_vec(
        premultiplied,
        IntSize::from_wh(width, height).ok_or_else(|| "插画尺寸无效。".to_owned())?,
    )
    .ok_or_else(|| "插画尺寸无效。".to_owned())
}

fn draw_monogram(canvas: &mut Canvas, fonts: &FontBook, title: &str) -> Result<(), String> {
    let sky = canvas.gradient(
        0.0,
        0.0,
        POSTCARD_WIDTH as f32,
        POSTCARD_ART_HEIGHT as f32,
        &[
            (0.0, 53, 25, 37, 255),
            (0.52, 103, 56, 70, 255),
            (1.0, 29, 17, 25, 255),
        ],
    );
    canvas.rect(
        0.0,
        0.0,
        POSTCARD_WIDTH as f32,
        POSTCARD_ART_HEIGHT as f32,
        &sky,
    );
    let glyph = title_glyph(title).to_string();
    canvas.ink_centered(
        fonts,
        FontRole::Serif,
        430.0,
        &glyph,
        POSTCARD_WIDTH as f32 / 2.0,
        POSTCARD_ART_HEIGHT as f32 / 2.0 - 4.0,
        [248, 217, 186, 18],
    )?;
    let line = canvas.set(238, 195, 156, 51);
    canvas.line(
        POSTCARD_WIDTH as f32 / 2.0,
        120.0,
        POSTCARD_WIDTH as f32 / 2.0,
        POSTCARD_ART_HEIGHT as f32 - 120.0,
        1.5,
        &line,
    );
    Ok(())
}

/// Render one annotation. No file is written here; the caller owns the native
/// preview and save dialog. An annotation that names an illustration is
/// rejected if that illustration cannot be read or decoded, matching the old
/// studio rather than silently replacing the listener's art with a monogram.
pub fn render_postcard(note: &Annotation) -> Result<RenderedPostcard, String> {
    let shown_work_title = crate::pages::work_title_for_display(&note.work_title);
    for text in [
        &shown_work_title,
        &note.track_title,
        &note.day,
        &note.line,
        &note.note,
    ] {
        validate_supported_text(text)?;
    }
    let fonts = fonts()?;
    let artwork = note
        .artwork
        .as_deref()
        .filter(|path| !path.is_empty())
        .map(artwork_pixmap)
        .transpose()?;
    let mut layout = None;
    let mut subtitle = Vec::new();
    let mut private_lines = Vec::new();
    for &scale in &POSTCARD_SCALES {
        let metrics = layout_postcard_text(0, 0, scale);
        subtitle = if note.line.is_empty() {
            Vec::new()
        } else {
            wrap_text(
                fonts,
                FontRole::Sans,
                metrics.subtitle_font_size as f32,
                &note.line,
                POSTCARD_CONTENT_WIDTH as f32,
            )?
        };
        private_lines = if note.note.is_empty() {
            Vec::new()
        } else {
            wrap_text(
                fonts,
                FontRole::Sans,
                metrics.private_font_size as f32,
                &note.note,
                POSTCARD_CONTENT_WIDTH as f32,
            )?
        };
        let candidate = layout_postcard_text(subtitle.len(), private_lines.len(), scale);
        if candidate.height <= POSTCARD_MAX_HEIGHT {
            layout = Some(candidate);
            break;
        }
    }
    let Some(layout) = layout else {
        return Err(
            "这张明信片的换行太多，一张图片放不下。旁注没有改动；请合并一些空行或换行后再试。"
                .to_owned(),
        );
    };
    let width = POSTCARD_WIDTH;
    let height = layout.height;
    let mut canvas = Canvas::new(width, height)?;
    let width_f = width as f32;
    let art_f = POSTCARD_ART_HEIGHT as f32;
    let height_f = height as f32;
    let pad = POSTCARD_PAD as f32;
    let paper = canvas.gradient(
        0.0,
        art_f,
        0.0,
        height_f,
        &[
            (0.0, 247, 235, 220, 255),
            (0.6, 241, 226, 208, 255),
            (1.0, 234, 214, 192, 255),
        ],
    );
    canvas.rect(0.0, art_f, width_f, height_f - art_f, &paper);

    if let Some(art) = artwork {
        let aw = art.width() as f32;
        let ah = art.height() as f32;
        let scale = (width_f / aw).max(art_f / ah);
        let offset_x = (width_f - aw * scale) / 2.0;
        let offset_y = (art_f - ah * scale) * 0.4;
        // Pattern takes the source-to-canvas transform (it inverts it while
        // sampling), unlike draw_pixmap whose shader ignores non-translation.
        let mut paint = Paint::default();
        paint.shader = Pattern::new(
            art.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bicubic,
            1.0,
            Transform::from_row(scale, 0.0, 0.0, scale, offset_x, offset_y),
        );
        if let Some(clip) = Rect::from_xywh(0.0, 0.0, width_f, art_f) {
            canvas
                .pixmap
                .fill_rect(clip, &paint, Transform::identity(), None);
        }
    } else {
        draw_monogram(&mut canvas, fonts, &shown_work_title)?;
    }

    let top = canvas.gradient(
        0.0,
        0.0,
        0.0,
        190.0,
        &[(0.0, 12, 7, 10, 120), (1.0, 12, 7, 10, 0)],
    );
    canvas.rect(0.0, 0.0, width_f, 190.0, &top);
    let bottom = canvas.gradient(
        0.0,
        art_f - 150.0,
        0.0,
        art_f,
        &[(0.0, 18, 9, 13, 0), (1.0, 18, 9, 13, 133)],
    );
    canvas.rect(0.0, art_f - 150.0, width_f, 150.0, &bottom);
    let seam = canvas.set(142, 87, 63, 184);
    canvas.rect(0.0, art_f - 2.0, width_f, 2.0, &seam);
    let highlight = canvas.set(255, 248, 235, 128);
    canvas.rect(0.0, art_f, width_f, 2.0, &highlight);

    let badge_fill = canvas.set(255, 240, 222, 33);
    let badge_stroke = canvas.set(255, 232, 207, 110);
    canvas.round_rect(
        76.0,
        43.0,
        38.0,
        38.0,
        10.0,
        &badge_fill,
        Some(&badge_stroke),
        1.2,
    );
    canvas.ink_centered(
        fonts,
        FontRole::Serif,
        19.0,
        "幕",
        76.0 + 19.0,
        63.0,
        [255, 243, 228, 255],
    )?;
    canvas.text(
        fonts,
        FontRole::Serif,
        23.0,
        "幕间",
        76.0 + 52.0,
        70.0,
        [255, 243, 230, 255],
    )?;
    canvas.right_text(
        fonts,
        FontRole::Sans,
        18.0,
        &note.day,
        width_f - pad,
        69.0,
        [255, 240, 224, 201],
    )?;

    let source = fit_text(
        fonts,
        20.0,
        &format!("{}  ·  {}", shown_work_title, note.track_title),
        width_f - pad * 2.0 - 166.0,
    )?;
    canvas.text(
        fonts,
        FontRole::Sans,
        20.0,
        &source,
        pad,
        layout.header_start as f32,
        [128, 82, 71, 255],
    )?;
    let seal = canvas.set(62, 34, 44, 255);
    canvas.round_rect(
        width_f - pad - 124.0,
        layout.header_start as f32 - 32.0,
        124.0,
        43.0,
        21.5,
        &seal,
        None,
        1.0,
    );
    canvas.centered_text(
        fonts,
        FontRole::Mono,
        22.0,
        &format_time(note.position_ms),
        width_f - pad - 62.0,
        layout.header_start as f32,
        [255, 240, 223, 255],
    )?;

    for (index, line) in subtitle.iter().enumerate() {
        canvas.text(
            fonts,
            FontRole::Sans,
            layout.subtitle_font_size as f32,
            line,
            pad,
            layout.subtitle_start as f32 + 21.0 + index as f32 * layout.subtitle_line_height as f32,
            [53, 33, 42, 255],
        )?;
    }
    let rule = canvas.set(127, 82, 70, 64);
    canvas.line(
        pad,
        layout.divider_y as f32,
        width_f - pad,
        layout.divider_y as f32,
        1.2,
        &rule,
    );
    let dot = canvas.set(161, 111, 88, 255);
    canvas.circle(width_f / 2.0, layout.divider_y as f32, 3.0, &dot);

    if private_lines.is_empty() {
        let quiet = canvas.set(131, 89, 74, 122);
        for index in -1..=1 {
            canvas.circle(
                width_f / 2.0 + index as f32 * 18.0,
                layout.divider_y as f32 + 46.0,
                2.5,
                &quiet,
            );
        }
    } else {
        for (index, line) in private_lines.iter().enumerate() {
            canvas.text(
                fonts,
                FontRole::Sans,
                layout.private_font_size as f32,
                line,
                pad,
                layout.divider_y as f32 + 92.0 + index as f32 * layout.private_line_height as f32,
                [61, 40, 48, 255],
            )?;
        }
    }
    let keyline = canvas.set(128, 80, 65, 46);
    canvas.outline_rect(24.5, 24.5, width_f - 49.0, height_f - 49.0, 1.0, &keyline);
    let png = canvas
        .pixmap
        .encode_png()
        .map_err(|error| format!("明信片 PNG 编码失败：{error}"))?;
    validate_png(&png)?;
    let rgba = canvas.pixmap.take().to_vec();
    Ok(RenderedPostcard {
        width,
        height,
        rgba,
        png,
    })
}

/// Same envelope validation as the old backend, applied to our own output and
/// again before a save dialog result is allowed to touch a file.
pub fn validate_png(bytes: &[u8]) -> Result<(), String> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const END: &[u8; 12] = b"\0\0\0\0IEND\xaeB`\x82";
    if bytes.len() < 33
        || bytes.len() > POSTCARD_MAX_BYTES
        || &bytes[..8] != SIGNATURE
        || &bytes[12..16] != b"IHDR"
        || !bytes.ends_with(END)
    {
        return Err("这张明信片没有生成成有效的 PNG，本次没有写入文件。".to_owned());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 || width > POSTCARD_MAX_HEIGHT || height > POSTCARD_MAX_HEIGHT {
        return Err("明信片尺寸无效，本次没有写入文件。".to_owned());
    }
    Ok(())
}

/// Atomic write beside the chosen destination. Cancelling the dialog, an
/// invalid render, an over-limit image, or a missing parent never touches an
/// existing export.
pub fn export_postcard(png: &[u8]) -> Result<ExportOutcome, String> {
    validate_png(png)?;
    let chosen = rfd::FileDialog::new()
        .set_title("保存明信片（只写入你选择的位置）")
        .add_filter("PNG 图像", &["png"])
        .set_file_name("幕间明信片.png")
        .save_file();
    let Some(chosen) = chosen else {
        return Ok(ExportOutcome::Cancelled);
    };
    write_postcard(&chosen, png)?;
    Ok(ExportOutcome::Saved(chosen))
}

pub fn write_postcard(destination: &Path, png: &[u8]) -> Result<(), String> {
    validate_png(png)?;
    let parent = destination
        .parent()
        .ok_or_else(|| "所选位置不是有效的保存路径。".to_owned())?;
    if !parent.is_dir() {
        return Err("所选位置的文件夹已经不在，本次没有写出文件。".to_owned());
    }
    let mut staging = None;
    for _ in 0..16 {
        let mut nonce = std::collections::hash_map::RandomState::new().build_hasher();
        nonce.write_u32(std::process::id());
        if let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) {
            nonce.write_u128(elapsed.as_nanos());
        }
        let temp: PathBuf = parent.join(format!(
            ".muran-postcard-{:x}-{:016x}.tmp",
            std::process::id(),
            nonce.finish()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => {
                staging = Some((temp, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("没能写入所选位置：{error}")),
        }
    }
    let Some((temp, mut file)) = staging else {
        return Err("没能写入所选位置：无法创建独立的暂存文件。".to_owned());
    };
    // Only this freshly and exclusively created path can be cleaned up here.
    // An existing file with any similar temporary name is never replaced.
    if let Err(error) = file.write_all(png) {
        drop(file);
        let _ = std::fs::remove_file(&temp);
        return Err(format!("没能写入所选位置：{error}"));
    }
    drop(file);
    if let Err(error) = std::fs::rename(&temp, destination) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("没能写入所选位置：{error}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_and_time_match_the_legacy_contract() {
        let empty = layout_postcard_text(0, 0, 1.0);
        assert_eq!(
            empty,
            PostcardTextLayout {
                subtitle_font_size: 35,
                subtitle_line_height: 52,
                private_font_size: 29,
                private_line_height: 48,
                header_start: 587,
                subtitle_start: 625,
                divider_y: 647,
                height: 900
            }
        );
        let full = layout_postcard_text(3, 7, 1.0);
        assert_eq!(full.divider_y, 793);
        assert_eq!(full.height, 900.max(793 + 25 + 32 + 7 * 48 + 76));
        let tight = layout_postcard_text(0, 250, 0.58);
        assert_eq!(tight.height, 7767);
        assert!(tight.height <= POSTCARD_MAX_HEIGHT);
        assert_eq!(layout_postcard_text(0, 258, 0.58).height, 7991);
        assert!(layout_postcard_text(0, 259, 0.58).height > POSTCARD_MAX_HEIGHT);
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65_999.0), "1:05");
        assert_eq!(format_time(3_661_000.0), "1:01:01");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn title_glyph_prefers_a_letter_and_wrapping_keeps_hard_lines() {
        assert_eq!(title_glyph("《夜航》"), '夜');
        assert_eq!(title_glyph("   "), '幕');
        assert_eq!(title_glyph("123 · Étude"), 'É');
        let fonts = fonts().expect("Windows fonts available for raster tests");
        let lines =
            wrap_text(fonts, FontRole::Sans, 29.0, "第一段\r\n\r\n第二段", 10000.0).unwrap();
        assert_eq!(lines, vec!["第一段", "", "第二段"]);
        let narrow = wrap_text(fonts, FontRole::Sans, 29.0, "幕间留声", 70.0).unwrap();
        assert!(narrow.len() >= 2);
        assert_eq!(narrow.concat(), "幕间留声");
    }

    #[test]
    fn bad_png_cannot_touch_the_destination() {
        let dir = std::env::temp_dir().join(format!(
            "muran-native-postcard-bad-png-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("regression.png");
        std::fs::write(&target, b"old bytes").unwrap();
        assert!(write_postcard(&target, b"not a png").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"old bytes");
        assert!(write_postcard(&dir.join("missing").join("x.png"), b"not a png").is_err());
        std::fs::remove_file(&target).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample(line: &str, note: &str) -> Annotation {
        Annotation {
            id: "postcard-unit".to_owned(),
            work_title: "《夜航》".to_owned(),
            track_title: "01 夜航 · 第三乐章".to_owned(),
            position_ms: 3_661_000.0,
            day: "2026-12-21".to_owned(),
            line: line.to_owned(),
            note: note.to_owned(),
            ..Annotation::default()
        }
    }

    #[test]
    fn real_fonts_rasterize_opaque_rgba_png_and_the_empty_fallback_is_deterministic() {
        let quiet = sample("", "");
        let first = render_postcard(&quiet).expect("monogram postcard");
        assert_eq!((first.width, first.height), (1200, 900));
        assert_eq!(first.rgba.len(), 1200 * 900 * 4);
        assert!(first.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
        validate_png(&first.png).unwrap();
        let decoded = image::load_from_memory(&first.png).unwrap().to_rgba8();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (first.width, first.height)
        );
        assert_eq!(
            decoded.as_raw(),
            &first.rgba,
            "preview RGBA and the encoded PNG pixels must match"
        );

        let second = render_postcard(&quiet).expect("second render");
        assert_eq!(
            first.png, second.png,
            "identical input must produce the same PNG bytes"
        );

        let mut empty_path = quiet.clone();
        empty_path.artwork = Some(String::new());
        assert_eq!(
            render_postcard(&empty_path).unwrap().png,
            first.png,
            "an empty artwork path follows the legacy falsy/monogram branch"
        );
        let mut absent = quiet;
        absent.artwork =
            Some(r"E:\muran-native-fixtures\this-file-is-intentionally-absent.jpg".to_owned());
        let error = match render_postcard(&absent) {
            Err(error) => error,
            Ok(_) => panic!("missing artwork must not become a monogram"),
        };
        assert!(error.contains("插画局部未能载入"));
    }

    #[test]
    fn long_notes_shrink_once_and_excess_hard_breaks_never_allocate_a_canvas() {
        let reduced = render_postcard(&sample("", &"\n".repeat(159)))
            .expect("the second scale must fit 160 empty lines");
        assert_eq!(reduced.height, 7978);
        validate_png(&reduced.png).unwrap();
        let image = image::load_from_memory(&reduced.png).unwrap().to_rgba8();
        assert_eq!((image.width(), image.height()), (1200, 7978));
        assert_eq!(image.as_raw(), &reduced.rgba);

        let error = match render_postcard(&sample("", &"\n".repeat(258))) {
            Err(error) => error,
            Ok(_) => panic!("259 lines exceed the tightest layout"),
        };
        assert!(error.contains("换行太多"), "unexpected error: {error}");
    }

    #[test]
    fn valid_png_replaces_the_destination_without_touching_foreign_staging_files() {
        let dir = std::env::temp_dir().join(format!(
            "muran-native-postcard-valid-png-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("positive.png");
        std::fs::write(&target, b"old bytes").unwrap();
        let foreign_name = format!(".muran-postcard-{}.tmp", std::process::id());
        let foreign = dir.join(&foreign_name);
        assert!(
            !foreign.exists(),
            "fixture must be clean before the staging guard test"
        );
        std::fs::write(&foreign, b"not our staging file").unwrap();
        let rendered = render_postcard(&sample("第一行。", "")).unwrap();
        write_postcard(&target, &rendered.png).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), rendered.png);
        let staging: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".muran-postcard-")
                    && entry.file_name() != foreign_name.as_str()
            })
            .collect();
        assert!(
            staging.is_empty(),
            "staging files must not survive a successful save"
        );
        assert_eq!(
            std::fs::read(&foreign).unwrap(),
            b"not our staging file",
            "a pre-existing predictable-looking filename must remain untouched"
        );
        std::fs::remove_file(&foreign).unwrap();
        std::fs::remove_file(&target).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_font_fallback_renders_symbols_and_missing_characters_are_refused() {
        let fonts = fonts().unwrap();
        // These include glyphs absent from Microsoft YaHei that are present
        // in the installed Segoe symbol / Malgun faces on this test machine.
        for character in ['♪', '♫', '✓', '❤', '✨', '🎵', '𝄞', '가'] {
            assert!(
                fonts.face(FontRole::Sans, character, 29.0).is_some(),
                "no outline resolved for U+{:04X}",
                character as u32
            );
        }
        let musical = fonts.face(FontRole::Sans, '🎵', 29.0).unwrap();
        assert!(
            !std::ptr::eq(musical, &fonts.sans),
            "the musical-note emoji must come from a fallback face"
        );
        let decorated = render_postcard(&sample(
            "音色 ♪ ♫ ✓ ❤ ✨ 🎵 𝄞 가",
            "旁注：荣耀 ✨ 与旋律 🎵 ❤️",
        ))
        .expect("fallback glyphs should have real monochrome coverage");
        validate_png(&decorated.png).unwrap();
        let decoded = image::load_from_memory(&decorated.png).unwrap().to_rgba8();
        assert_eq!(decoded.as_raw(), &decorated.rgba);
        let dir = std::env::temp_dir().join(format!(
            "muran-native-postcard-fallback-fonts-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fallback-symbols.png"), &decorated.png).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let refused = match render_postcard(&sample("", "无法显示的字符：\u{10FFFF}")) {
            Err(error) => error,
            Ok(_) => panic!("a character with no outline must not be drawn as tofu"),
        };
        assert!(refused.contains("U+10FFFF"), "unexpected error: {refused}");
        assert!(
            refused.contains("没有生成"),
            "the failure must state that no postcard was produced: {refused}"
        );
    }

    #[test]
    fn ignorable_controls_are_transparent_and_unshaped_sequences_are_refused() {
        let plain = render_postcard(&sample("幕间留声", "旁注：夜色")).unwrap();
        let format_only = render_postcard(&sample(
            "幕间\u{115F}\u{1160}\u{00AD}\u{034F}留声",
            "\u{061C}\u{180B}旁注：夜色",
        ))
        .unwrap();
        assert_eq!(
            plain.png, format_only.png,
            "zero-width default-ignorable marks must not reject or visibly change a note"
        );
        for (text, code) in [
            ("e\u{0301}", "U+0301"),
            ("👨‍👩‍👧", "U+200D"),
            ("👍🏽", "U+1F3FD"),
            ("🇨🇳", "U+1F1E8"),
            ("1\u{FE0F}\u{20E3}", "U+20E3"),
            ("🏴󠁧󠁢󠁥󠁮󠁧󠁿", "U+E0067"),
            ("가", "U+1100"),
            ("각", "U+1100"),
        ] {
            let error = match render_postcard(&sample("", text)) { Err(error) => error, Ok(_) => panic!("an unshaped sequence must not be silently drawn as independent glyphs: {text:?}") };
            assert!(
                error.contains(code)
                    && error.contains("没有生成")
                    && error.contains("旁注没有改动"),
                "unexpected error: {error}"
            );
        }
        for (text, code) in [
            ("旁注：\t夜色", "U+0009"),
            ("旁注：\u{1680}夜色", "U+1680"),
            ("旁注：\u{0085}夜色", "U+0085"),
        ] {
            let error = match render_postcard(&sample("", text)) {
                Err(error) => error,
                Ok(_) => panic!(
                    "width-bearing or non-ignorable controls must not silently vanish: {text:?}"
                ),
            };
            assert!(
                error.contains(code) && error.contains("没有生成"),
                "unexpected error: {error}"
            );
        }
        assert!(
            render_postcard(&sample("café · 荣耀 ✨ 🎵 ❤️", "")).is_ok(),
            "precomposed accented text and standalone outlined symbols remain supported"
        );
    }

    #[test]
    fn a_saved_receiver_folder_name_is_not_printed_on_a_postcard() {
        let prefix = format!("{}{}", "R", "J");
        let work_id = format!("{prefix}01717220");
        let mut saved = sample("", "只属于这一刻");
        for (index, title) in [work_id.clone(), format!("{work_id} (2)")]
            .into_iter()
            .enumerate()
        {
            saved.work_title = title.clone();
            let mut unnamed = saved.clone();
            unnamed.work_title = "未命名作品".into();
            let from_saved = render_postcard(&saved).unwrap();
            let from_unnamed = render_postcard(&unnamed).unwrap();
            assert_eq!(from_saved.png, from_unnamed.png, "both the monogram and header must use the neutral title, including a collision suffix ({index})");
            assert_eq!(
                saved.work_title, title,
                "the stored annotation is left untouched"
            );
        }
    }
}
