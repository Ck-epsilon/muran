use eframe::egui::{self, epaint::Mesh, Color32, FontFamily, FontId, Painter, Pos2, Rect, Stroke};
use std::sync::Arc;

pub const INK: Color32 = Color32::from_rgb(18, 9, 14);
pub const WINE: Color32 = Color32::from_rgb(27, 14, 21);
pub const PAPER: Color32 = Color32::from_rgb(245, 236, 223);
pub const COPPER: Color32 = Color32::from_rgb(213, 164, 120);
pub const COPPER_BRIGHT: Color32 = Color32::from_rgb(244, 211, 174);
pub const MUTED: Color32 = Color32::from_rgb(179, 156, 147);
pub const DIM: Color32 = Color32::from_rgb(132, 111, 110);

pub fn display_family() -> FontFamily {
    FontFamily::Name(Arc::from("Muran Display"))
}

pub fn ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn display(size: f32) -> FontId {
    FontId::new(size, display_family())
}

pub fn alpha(color: Color32, opacity: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// The font directory chosen by Windows itself, never an assumed C: path.
pub fn windows_fonts_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(
        std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows")),
    )
    .join("Fonts")
}

// Keep Microsoft YaHei first so the normal appearance is unchanged. If it is
// absent, use another already-installed CJK face before the Latin-only font;
// the executable carries none of these files itself.
const UI_FONT_FILES: &[&str] = &[
    "msyh.ttc",
    "msyh.ttf",
    "NotoSansSC-VF.ttf",
    "NotoSansCJK-Regular.ttc",
    "Deng.ttf",
    "simhei.ttf",
    "simsun.ttc",
    "segoeui.ttf",
];

fn load_ui_font(directory: &std::path::Path) -> Option<(&'static str, Vec<u8>)> {
    UI_FONT_FILES.iter().find_map(|name| {
        std::fs::read(directory.join(name))
            .ok()
            .map(|bytes| (*name, bytes))
    })
}

fn ui_font_data(name: &str, bytes: Vec<u8>) -> egui::FontData {
    let mut data = egui::FontData::from_owned(bytes);
    // SimSun's hinted outlines corrupt some Latin capitals, notably "M".
    // Its unhinted outlines are intact, so keep it usable only as a fallback.
    if name == "simsun.ttc" {
        data.tweak.hinting = Some(false);
    }
    data
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // Typography uses what Windows already ships with, just like the WebView
    // did. Nothing proprietary is copied into the installer.
    // The Windows directory is selected by the OS, not assumed to be C:.
    let fonts_directory = windows_fonts_dir();
    let display_font = fonts_directory.join("NotoSerifSC-VF.ttf");
    let ui_font =
        load_ui_font(&fonts_directory).map(|(name, bytes)| Arc::new(ui_font_data(name, bytes)));
    if let Some(font) = &ui_font {
        fonts.font_data.insert("muran-ui".into(), Arc::clone(font));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "muran-ui".into());
    }
    if let Ok(bytes) = std::fs::read(&display_font) {
        fonts.font_data.insert(
            "muran-display".into(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts.families.insert(
            display_family(),
            vec!["muran-display".into(), "muran-ui".into()],
        );
    } else if let Some(font) = ui_font {
        fonts
            .font_data
            .insert("muran-display-fallback".into(), font);
        fonts.families.insert(
            display_family(),
            vec!["muran-display-fallback".into(), "muran-ui".into()],
        );
    } else {
        fonts.families.insert(
            display_family(),
            fonts
                .families
                .get(&FontFamily::Proportional)
                .cloned()
                .unwrap_or_default(),
        );
    }
    ctx.set_fonts(fonts);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = WINE;
    style.visuals.window_fill = Color32::from_rgb(34, 19, 27);
    style.visuals.extreme_bg_color = Color32::from_rgb(18, 10, 15);
    style.visuals.faint_bg_color = Color32::from_rgb(42, 25, 33);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 27, 34);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(62, 40, 45);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(80, 52, 48);
    style.visuals.selection.bg_fill = Color32::from_rgb(132, 83, 59);
    style.visuals.selection.stroke = Stroke::new(1.0, PAPER);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, PAPER);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, COPPER_BRIGHT);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, PAPER);
    style.visuals.window_stroke = Stroke::new(1.0, alpha(COPPER, 0.16));
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.interact_size.y = 32.0;
    ctx.set_global_style(style);
}

pub fn linear_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(egui::Shape::mesh(mesh));
}

pub fn horizontal_gradient(painter: &Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(egui::Shape::mesh(mesh));
}

/// Smooth radial light pool, built as a triangle fan.
pub fn radial_glow(painter: &Painter, center: Pos2, radius: f32, inner: Color32, outer: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, inner);
    let segments = 48;
    for i in 0..segments {
        let a = i as f32 / segments as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + egui::vec2(a.cos(), a.sin()) * radius, outer);
    }
    for i in 0..segments {
        let next = (i + 1) % segments;
        mesh.add_triangle(0, 1 + i as u32, 1 + next as u32);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Layered soft shadow around a rounded rectangle.
pub fn shadow(painter: &Painter, rect: Rect, radius: f32, spread: f32, strength: f32) {
    let layers = 14;
    for i in (0..layers).rev() {
        let t = i as f32 / (layers - 1) as f32;
        let expand = spread * t;
        let opacity = strength * (1.0 - t).powf(2.2) / layers as f32 * 4.5;
        painter.rect_filled(
            rect.expand(expand)
                .translate(egui::vec2(0.0, 4.0 + expand * 0.28)),
            radius + expand * 0.45,
            Color32::from_rgba_unmultiplied(5, 2, 6, (opacity.min(0.5) * 255.0) as u8),
        );
    }
}

pub fn hairline(painter: &Painter, a: Pos2, b: Pos2, opacity: f32) {
    painter.line_segment([a, b], Stroke::new(1.0, alpha(PAPER, opacity)));
}

pub fn fmt_time(ms: u64) -> String {
    let seconds = ms / 1000;
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_font_uses_existing_system_fallbacks_in_priority_order() {
        let directory =
            std::env::temp_dir().join(format!("muran-font-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        for (name, bytes) in [
            ("msyh.ttc", b"yahei".as_slice()),
            ("NotoSansSC-VF.ttf", b"noto".as_slice()),
            ("Deng.ttf", b"deng".as_slice()),
            ("segoeui.ttf", b"segoe".as_slice()),
        ] {
            std::fs::write(directory.join(name), bytes).unwrap();
        }
        assert_eq!(
            load_ui_font(&directory),
            Some(("msyh.ttc", b"yahei".to_vec()))
        );
        std::fs::remove_file(directory.join("msyh.ttc")).unwrap();
        assert_eq!(
            load_ui_font(&directory),
            Some(("NotoSansSC-VF.ttf", b"noto".to_vec()))
        );
        std::fs::remove_file(directory.join("NotoSansSC-VF.ttf")).unwrap();
        assert_eq!(
            load_ui_font(&directory),
            Some(("Deng.ttf", b"deng".to_vec()))
        );
        std::fs::remove_file(directory.join("Deng.ttf")).unwrap();
        assert_eq!(
            load_ui_font(&directory),
            Some(("segoeui.ttf", b"segoe".to_vec()))
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn missing_font_directory_has_no_ui_font_instead_of_panicking() {
        let directory =
            std::env::temp_dir().join(format!("muran-font-missing-{}", std::process::id()));
        assert_eq!(load_ui_font(&directory), None);
    }

    #[test]
    fn simsun_fallback_disables_only_its_hinting() {
        assert_eq!(
            ui_font_data("simsun.ttc", b"simsun".to_vec()).tweak.hinting,
            Some(false)
        );
        for name in UI_FONT_FILES.iter().filter(|name| **name != "simsun.ttc") {
            assert_eq!(
                ui_font_data(name, b"font".to_vec()).tweak.hinting,
                None,
                "{name} must keep its original hinting"
            );
        }
    }
}
