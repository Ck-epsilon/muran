//! A second, borderless native window for desktop captions.
//!
//! The surface stays transparent and is shaped with a Windows region around
//! the conservatively predicted glyph coverage. Mouse input outside that ink reaches the desktop
//! below; on the glyphs the overlay can be dragged to reposition it. The main
//! window remains open as the explicit way back.

use crate::backend::model::{Caption, PlaybackView};
use crate::backend::runtime::Runtime;
use crate::pages::scrub_internal_references;
use crate::theme;
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align, Color32, Context, CursorIcon, Pos2, Rect, Sense, TextFormat, Ui, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId, ViewportInfo,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TITLE: &str = "幕间 · 悬浮字幕";
pub const WIDTH: f32 = 940.0;
pub const HEIGHT: f32 = 252.0;
const TEXT_SIZE: f32 = 26.0;
const LINE_HEIGHT: f32 = 35.88;
const LETTER_SPACING: f32 = 0.91;
const PARAGRAPH_GAP: f32 = 1.0;
const CAPTION_WIDTH: f32 = WIDTH - 64.0;
const CAPTION_FIT_MARGIN: f32 = 8.0;
const CAPTION_FONT_SIZES: [f32; 9] = [26.0, 24.0, 22.0, 20.0, 18.0, 16.0, 15.0, 14.0, 13.0];
const SHADOWS: [([f32; 2], u8); 5] = [
    ([0.0, 2.0], 196),
    ([0.0, 1.0], 235),
    ([0.0, 0.0], 168),
    ([-1.0, 4.0], 70),
    ([1.0, 4.0], 70),
];
/// The ink mask is conservatively rounded up to these physical-pixel tiles
/// before it is handed to GDI. One-pixel scanline runs are needlessly complex
/// for the window manager; four-pixel tiles stay comfortably within native
/// region limits while remaining tighter than one box per text row.
const INK_TILE: usize = 4;
const HINT_DURATION: Duration = Duration::from_secs(8);
const PLACEHOLDER_TITLE: &str = "悬浮字幕已打开 · 暂无字幕";
const RETURN_HINT: &str = "按 Ctrl+Alt+B 或点托盘图标返回主窗";

struct CoverageAtlas {
    width: usize,
    height: usize,
    alpha: Vec<u8>,
}

/// One bit per physical window pixel. A true bit means that a painted glyph
/// (including one of the drop-shadow passes) can contribute alpha there.
struct InkMask {
    width: usize,
    height: usize,
    pixels: Vec<bool>,
}

impl InkMask {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![false; width.saturating_mul(height)],
        }
    }

    /// Map the four atlas vertices of each laid-out glyph quad onto this
    /// window. The font atlas is the CPU copy of the same coverage texture
    /// egui renders with linear filtering. Sampling its four possible taps is
    /// conservative at glyph edges; callers also grow the final mask by one
    /// physical pixel to absorb DPI rounding and filtering at quad borders.
    fn mark_row(
        &mut self,
        vertices: &[eframe::egui::epaint::Vertex],
        origin: Pos2,
        row_offset: Vec2,
        layer: Vec2,
        pixels_per_point: f32,
        atlas: &CoverageAtlas,
    ) {
        // This mirrors epaint's pixel snapping of each independently painted
        // galley before its row-local vertices are added.
        let snap = |value: f32| (value * pixels_per_point).round();
        let base_x = snap(origin.x + layer.x) + row_offset.x * pixels_per_point;
        let base_y = snap(origin.y + layer.y) + row_offset.y * pixels_per_point;
        for quad in vertices.chunks_exact(4) {
            let left = base_x + quad[0].pos.x.min(quad[2].pos.x) * pixels_per_point;
            let right = base_x + quad[1].pos.x.max(quad[3].pos.x) * pixels_per_point;
            let top = base_y + quad[0].pos.y.min(quad[1].pos.y) * pixels_per_point;
            let bottom = base_y + quad[2].pos.y.max(quad[3].pos.y) * pixels_per_point;
            if !left.is_finite()
                || !right.is_finite()
                || !top.is_finite()
                || !bottom.is_finite()
                || right <= left
                || bottom <= top
            {
                continue;
            }
            let first_x = (left.floor() as i32).max(0);
            let last_x = (right.ceil() as i32).min(self.width as i32);
            let first_y = (top.floor() as i32).max(0);
            let last_y = (bottom.ceil() as i32).min(self.height as i32);
            // Handedness of UV corners is fixed by epaint's add_rect_with_uv.
            let (u_left, u_right) = (quad[0].uv.x, quad[1].uv.x);
            let (v_top, v_bottom) = (quad[0].uv.y, quad[2].uv.y);
            for y in first_y..last_y {
                let cy = y as f32 + 0.5;
                if cy < top - 0.01 || cy > bottom + 0.01 {
                    continue;
                }
                let fy = ((cy - top) / (bottom - top)).clamp(0.0, 1.0);
                let v = v_top + fy * (v_bottom - v_top);
                for x in first_x..last_x {
                    let cx = x as f32 + 0.5;
                    if cx < left - 0.01 || cx > right + 0.01 {
                        continue;
                    }
                    let fx = ((cx - left) / (right - left)).clamp(0.0, 1.0);
                    let u = u_left + fx * (u_right - u_left);
                    if atlas.nonzero_bilinear_tap(u, v) {
                        self.pixels[y as usize * self.width + x as usize] = true;
                    }
                }
            }
        }
    }

    fn grow_once(&mut self) {
        let source = self.pixels.clone();
        for y in 0..self.height {
            for x in 0..self.width {
                if !source[y * self.width + x] {
                    continue;
                }
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx >= 0
                            && ny >= 0
                            && (nx as usize) < self.width
                            && (ny as usize) < self.height
                        {
                            self.pixels[ny as usize * self.width + nx as usize] = true;
                        }
                    }
                }
            }
        }
    }

    /// Cover ink with physical tiles of `tile` pixels. Tiles are conservative:
    /// a tile is present if any of its pixels is ink, including the safety
    /// growth. Larger tiles trade some transparent padding for a much simpler
    /// native region.
    fn runs_tiled(&self, tile: usize) -> Vec<[i32; 4]> {
        let tile = tile.max(1);
        let width = (self.width + tile - 1) / tile;
        let height = (self.height + tile - 1) / tile;
        let on = |x: usize, y: usize| {
            (y * tile..((y + 1) * tile).min(self.height)).any(|py| {
                (x * tile..((x + 1) * tile).min(self.width))
                    .any(|px| self.pixels[py * self.width + px])
            })
        };
        let mut rects: Vec<[i32; 4]> = Vec::new();
        let mut previous: Vec<(i32, i32, usize)> = Vec::new();
        for y in 0..height {
            let mut current: Vec<(i32, i32, usize)> = Vec::new();
            let mut start = None;
            for x in 0..=width {
                match (start, x < width && on(x, y)) {
                    (None, true) => start = Some(x as i32),
                    (Some(left), false) => {
                        if let Some(&(_, _, index)) = previous
                            .iter()
                            .find(|&&(a, b, _)| a == left && b == x as i32)
                        {
                            rects[index][3] = ((y + 1) * tile).min(self.height) as i32;
                            current.push((left, x as i32, index));
                        } else {
                            let index = rects.len();
                            rects.push([
                                left * tile as i32,
                                (y * tile) as i32,
                                (x * tile).min(self.width) as i32,
                                ((y + 1) * tile).min(self.height) as i32,
                            ]);
                            current.push((left, x as i32, index));
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
            previous = current;
        }
        rects
    }
}

impl CoverageAtlas {
    /// GL_LINEAR blends the four texels surrounding the unnormalized atlas
    /// coordinate (texel centres are at half integers). A pixel can receive
    /// ink when any tap that can have nonzero weight covers a nonzero texel.
    fn nonzero_bilinear_tap(&self, u: f32, v: f32) -> bool {
        if self.width == 0 || self.height == 0 || !u.is_finite() || !v.is_finite() {
            return false;
        }
        let base_x = (u - 0.5).floor() as i32;
        let base_y = (v - 0.5).floor() as i32;
        for y in base_y..=base_y + 1 {
            if y < 0 || y as usize >= self.height {
                continue;
            }
            for x in base_x..=base_x + 1 {
                if x >= 0
                    && (x as usize) < self.width
                    && self.alpha[y as usize * self.width + x as usize] != 0
                {
                    return true;
                }
            }
        }
        false
    }
}

struct OverlayState {
    runtime: Runtime,
    closed: bool,
    hwnd: isize,
    applied_region: Vec<[i32; 4]>,
    ink_signature: u64,
    ink_valid: bool,
    ink_rects: Vec<[i32; 4]>,
    /// The one-shot "how do I get back" line shown after entering the
    /// overlay. It fades out on its own so it never becomes permanent chrome.
    entry_hint: Option<String>,
    hint_until: Option<Instant>,
    #[cfg(debug_assertions)]
    capture_path: Option<String>,
    #[cfg(debug_assertions)]
    capture_delay: Duration,
    #[cfg(debug_assertions)]
    capture_requested: bool,
    #[cfg(debug_assertions)]
    started: Instant,
}

pub struct FloatingOverlay {
    pub open: bool,
    state: Arc<Mutex<OverlayState>>,
}

impl FloatingOverlay {
    pub fn new(runtime: Runtime) -> Self {
        #[cfg(debug_assertions)]
        let (open, capture_path, capture_delay, started) = {
            let capture_path = std::env::var("MURAN_NATIVE_FLOAT_PROBE").ok();
            let open = capture_path.is_some()
                || std::env::var("MURAN_NATIVE_OPEN_FLOAT").as_deref() == Ok("1");
            let capture_delay = std::env::var("MURAN_NATIVE_CAPTURE_DELAY_MS")
                .ok()
                .and_then(|s| s.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(Duration::from_millis(900));
            (open, capture_path, capture_delay, Instant::now())
        };
        #[cfg(not(debug_assertions))]
        let open = false;
        let state = OverlayState {
            runtime,
            closed: false,
            hwnd: 0,
            applied_region: Vec::new(),
            ink_signature: 0,
            ink_valid: false,
            ink_rects: Vec::new(),
            entry_hint: None,
            hint_until: None,
            #[cfg(debug_assertions)]
            capture_path,
            #[cfg(debug_assertions)]
            capture_delay,
            #[cfg(debug_assertions)]
            capture_requested: false,
            #[cfg(debug_assertions)]
            started,
        };
        Self {
            open,
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn builder(&self, ctx: &Context) -> ViewportBuilder {
        let viewport = ctx.input(|input| input.viewport().clone());
        let monitor = viewport
            .outer_rect
            .and_then(|parent| monitor_bounds_at(parent.center(), ctx.pixels_per_point()));
        let position = overlay_position(&viewport, monitor);
        ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([WIDTH, HEIGHT])
            .with_position(position)
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            .with_drag_and_drop(false)
    }

    /// Register the overlay for this main-window pass. Its own deferred pass
    /// reads fresh runtime state and keeps repainting while it is open, so it
    /// does not depend on the main window being visible or continuous.
    pub fn show(&mut self, ctx: &Context) {
        let Some(mut state) = self.state.lock().ok() else {
            return;
        };
        if state.closed {
            state.closed = false;
            state.reset_window();
            self.open = false;
        }
        if !self.open {
            state.reset_window();
            return;
        }
        drop(state);
        let state = Arc::clone(&self.state);
        ctx.show_viewport_deferred(
            ViewportId::from_hash_of("muran.floating.captions"),
            self.builder(ctx),
            move |ui, _class| {
                let Some(mut state) = state.lock().ok() else {
                    return;
                };
                state.caption_ui(ui);
            },
        );
    }

    /// The caption viewport reports its own close request while the root is
    /// hidden. The root only sees logic passes then, so let it ask the shared
    /// state without running another caption pass.
    pub fn close_requested(&self) -> bool {
        self.state.lock().map(|state| state.closed).unwrap_or(false)
    }

    /// Show a temporary way-back hint on the overlay. Overrides the default
    /// entry hint; expires on its own after `HINT_DURATION`.
    pub fn set_hint(&self, text: impl Into<String>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let text: String = text.into();
        state.entry_hint = Some(scrub_internal_references(&text));
        state.hint_until = Some(Instant::now() + HINT_DURATION);
    }
}

impl OverlayState {
    fn reset_window(&mut self) {
        self.hwnd = 0;
        self.applied_region.clear();
        self.ink_valid = false;
        self.ink_rects.clear();
    }

    fn caption_ui(&mut self, ui: &mut Ui) {
        if ui.input(|input| input.viewport().close_requested()) {
            self.closed = true;
            self.reset_window();
            ui.ctx().request_repaint_of(ViewportId::ROOT);
            return;
        }
        let now = Instant::now();
        if self.hint_until.is_some_and(|until| now >= until) {
            self.entry_hint = None;
            self.hint_until = None;
        }
        let playback: PlaybackView = self.runtime.snapshot().playback;
        #[cfg(debug_assertions)]
        if std::env::var_os("MURAN_NATIVE_FLOAT_TRACE").is_some() {
            eprintln!(
                "[float] phase={} position_ms={} caption={} error={}",
                playback.phase,
                playback.position_ms,
                playback
                    .caption
                    .as_ref()
                    .map(|caption| caption.lines.len())
                    .unwrap_or(0),
                playback
                    .error
                    .as_deref()
                    .map(scrub_internal_references)
                    .unwrap_or_default(),
            );
        }
        let screen = ui.max_rect();
        let painter = ui.painter().clone();
        let base = visible_lines(playback.caption.as_ref(), playback.error.as_deref());
        let has_caption = playback
            .caption
            .as_ref()
            .is_some_and(|caption| caption.lines.iter().any(|line| !line.trim().is_empty()));
        let hint = active_hint(self.entry_hint.as_deref(), self.hint_until, now);
        let lines = overlay_lines(base, !has_caption, hint);

        let layout = fitted_caption_layout(&painter, &lines);
        let laid_out = layout.galleys;
        let height = layout.height;
        let mut top = screen.center().y - height * 0.5;
        let mut hits: Vec<Rect> = Vec::new();
        let pixels_per_point = ui.ctx().pixels_per_point();
        let physical_width = (screen.width() * pixels_per_point).round().max(1.0) as usize;
        let physical_height = (screen.height() * pixels_per_point).round().max(1.0) as usize;
        // Glyph layouts stay identical for seconds at a time while playback
        // advances. Key the CPU atlas scan on everything that positions ink,
        // including atlas UVs, so each new cue is shaped once rather than at
        // every frame while the same caption remains on screen.
        let mut signature: u64 = 0xcbf29ce484222325;
        let mut mix = |word: u32| {
            for byte in word.to_le_bytes() {
                signature ^= u64::from(byte);
                signature = signature.wrapping_mul(0x00000100000001b3);
            }
        };
        mix(pixels_per_point.to_bits());
        mix(screen.center().x.to_bits());
        mix(top.to_bits());
        mix(physical_width as u32);
        mix(physical_height as u32);
        for galley in &laid_out {
            for row in &galley.rows {
                mix(row.pos.x.to_bits());
                mix(row.pos.y.to_bits());
                let vertices = &row.visuals.mesh.vertices[row.visuals.glyph_vertex_range.clone()];
                mix(vertices.len() as u32);
                for vertex in vertices {
                    mix(vertex.pos.x.to_bits());
                    mix(vertex.pos.y.to_bits());
                    mix(vertex.uv.x.to_bits());
                    mix(vertex.uv.y.to_bits());
                }
            }
        }
        let reuse_ink = self.ink_valid && self.ink_signature == signature;
        let atlas = if laid_out.is_empty() || reuse_ink {
            None
        } else {
            ui.ctx().fonts(|fonts| {
                let image = fonts.image();
                let [width, height] = fonts.font_image_resolution();
                (image.resolution() == [width, height] && width > 0 && height > 0).then(|| {
                    CoverageAtlas {
                        width,
                        height,
                        alpha: image.pixels().iter().map(|pixel| pixel.a()).collect(),
                    }
                })
            })
        };
        let mut ink = (!reuse_ink).then(|| InkMask::new(physical_width, physical_height));
        for galley in &laid_out {
            // `halign: Center` puts x = 0 at the centre of each row. The text
            // shape is therefore anchored at the centre of the overlay.
            let origin = Pos2::new(screen.center().x, top);
            for row in &galley.rows {
                let mesh = row
                    .visuals
                    .mesh_bounds
                    .translate(origin.to_vec2() + row.pos.to_vec2());
                if !mesh.min.x.is_finite()
                    || !mesh.min.y.is_finite()
                    || !mesh.max.x.is_finite()
                    || !mesh.max.y.is_finite()
                {
                    continue;
                }
                let hit = painted_hit_bounds(mesh).intersect(screen);
                if hit.is_positive() {
                    hits.push(hit);
                }
                if let (Some(ink), Some(atlas)) = (ink.as_mut(), atlas.as_ref()) {
                    let vertices =
                        &row.visuals.mesh.vertices[row.visuals.glyph_vertex_range.clone()];
                    for &(offset, _) in &SHADOWS {
                        ink.mark_row(
                            vertices,
                            origin,
                            row.pos.to_vec2(),
                            Vec2::new(offset[0], offset[1]),
                            pixels_per_point,
                            atlas,
                        );
                    }
                    ink.mark_row(
                        vertices,
                        origin,
                        row.pos.to_vec2(),
                        Vec2::ZERO,
                        pixels_per_point,
                        atlas,
                    );
                }
            }
            for &(offset, alpha) in &SHADOWS {
                painter.galley_with_override_text_color(
                    origin + Vec2::new(offset[0], offset[1]),
                    galley.clone(),
                    Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
                );
            }
            painter.galley(origin, galley.clone(), Color32::from_rgb(255, 248, 239));
            top += galley.size().y + PARAGRAPH_GAP;
        }

        if let Some(hit) = hits.iter().copied().reduce(Rect::union) {
            let response = ui.interact(hit, ui.scope_id().with("caption-drag"), Sense::drag());
            if response.hovered() || response.dragged() {
                ui.ctx().set_cursor_icon(if response.dragged() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                });
            }
            if response.drag_started_by(egui::PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }

        let rects = if reuse_ink {
            self.ink_rects.clone()
        } else {
            let mut ink = ink.expect("a fresh layout always creates its ink mask");
            ink.grow_once();
            let ink_rects = ink.runs_tiled(INK_TILE);
            let rects = if atlas.is_some() && !ink_rects.is_empty() {
                ink_rects
            } else {
                physical_regions(&hits, screen.width(), screen.height(), pixels_per_point)
            };
            self.ink_signature = signature;
            self.ink_valid = true;
            self.ink_rects = rects.clone();
            rects
        };
        self.apply_region(rects);
        self.capture_probe(ui);
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }

    fn apply_region(&mut self, rects: Vec<[i32; 4]>) {
        #[cfg(windows)]
        if self.hwnd != 0
            && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(self.hwnd as _) } == 0
        {
            self.reset_window();
        }
        // An empty list still has to be applied once: without a region the
        // transparent window would intercept the mouse over its whole area.
        if self.hwnd != 0 && self.applied_region == rects {
            return;
        }
        #[cfg(windows)]
        {
            if self.hwnd == 0 {
                let handle = find_overlay_window();
                if handle == 0 {
                    return;
                }
                self.hwnd = handle;
            }
            use windows_sys::Win32::Graphics::Gdi::{
                CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, ERROR, RGN_OR,
            };
            let hwnd = self.hwnd as *mut core::ffi::c_void;
            let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
            if region.is_null() {
                return;
            }
            let mut ok = true;
            for [left, top, right, bottom] in &rects {
                let next = unsafe { CreateRectRgn(*left, *top, *right, *bottom) };
                if next.is_null() {
                    ok = false;
                    break;
                }
                let combined = unsafe { CombineRgn(region, region, next, RGN_OR) };
                unsafe {
                    DeleteObject(next);
                }
                if combined == ERROR {
                    ok = false;
                    break;
                }
            }
            // SetWindowRgn owns a non-null region only when it succeeds.
            if ok && unsafe { SetWindowRgn(hwnd, region, 1) } != 0 {
                self.applied_region = rects;
            } else {
                unsafe {
                    DeleteObject(region);
                }
                // A recreated native window has a new handle. Look it up on
                // the next frame rather than retaining the failed one.
                self.hwnd = 0;
            }
        }
        #[cfg(not(windows))]
        {
            let _ = rects;
        }
    }

    fn capture_probe(&mut self, ui: &Ui) {
        #[cfg(debug_assertions)]
        if let Some(path) = self.capture_path.clone() {
            if !self.capture_requested && self.started.elapsed() >= self.capture_delay {
                self.capture_requested = true;
                ui.ctx().clone().request_screenshot(move |image| {
                    let rgba: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(parent) = std::path::Path::new(&path).parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = image::save_buffer(
                        &path,
                        &rgba,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    );
                });
            }
        }
        #[cfg(not(debug_assertions))]
        let _ = ui;
    }
}

/// Centre over the monitor containing the main window. The work area keeps
/// the captions clear of its taskbar; the parent rectangle is also the anchor
/// when a native monitor query is unavailable.
fn overlay_position(viewport: &ViewportInfo, monitor: Option<Rect>) -> Pos2 {
    if let Some(bounds) = monitor {
        return Pos2::new(
            (bounds.center().x - WIDTH * 0.5).max(bounds.left()),
            (bounds.bottom() - HEIGHT - 92.0).max(bounds.top()),
        );
    }
    if let Some(parent) = viewport.outer_rect {
        return Pos2::new(
            (parent.center().x - WIDTH * 0.5).max(parent.left()),
            (parent.bottom() - HEIGHT - 4.0).max(parent.top()),
        );
    }
    match viewport.monitor_size {
        Some(size) => Pos2::new(
            ((size.x - WIDTH) * 0.5).max(0.0),
            (size.y - HEIGHT - 92.0).max(0.0),
        ),
        None => Pos2::new(160.0, 120.0),
    }
}

/// Locate the work area in the same logical screen space egui uses for
/// viewport positions. Win32 reports native desktop pixels, including a
/// monitor to the right of or to the left of the primary display.
#[cfg(windows)]
fn monitor_bounds_at(point: Pos2, pixels_per_point: f32) -> Option<Rect> {
    if !point.x.is_finite()
        || !point.y.is_finite()
        || !pixels_per_point.is_finite()
        || pixels_per_point <= 0.0
    {
        return None;
    }
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let native_point = POINT {
        x: (point.x * pixels_per_point)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32,
        y: (point.y * pixels_per_point)
            .round()
            .clamp(i32::MIN as f32, i32::MAX as f32) as i32,
    };
    let monitor = unsafe { MonitorFromPoint(native_point, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let work = info.rcWork;
    Some(Rect::from_min_max(
        Pos2::new(
            work.left as f32 / pixels_per_point,
            work.top as f32 / pixels_per_point,
        ),
        Pos2::new(
            work.right as f32 / pixels_per_point,
            work.bottom as f32 / pixels_per_point,
        ),
    ))
}

#[cfg(not(windows))]
fn monitor_bounds_at(_point: Pos2, _pixels_per_point: f32) -> Option<Rect> {
    None
}

/// Resolve only a window owned by this process. The application's data-directory
/// scoping allows another isolated instance to exist with the same fixed title.
#[cfg(windows)]
fn find_overlay_window() -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    };

    struct Search {
        pid: u32,
        title: Vec<u16>,
        found: isize,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> i32 {
        let search = unsafe { &mut *(param as *mut Search) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != search.pid {
            return 1;
        }
        let mut title = [0u16; 64];
        let count = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        if count > 0 && title[..count as usize] == search.title[..] {
            search.found = hwnd as isize;
            return 0;
        }
        1
    }

    let mut search = Search {
        pid: unsafe { GetCurrentProcessId() },
        title: TITLE.encode_utf16().collect(),
        found: 0,
    };
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    search.found
}

/// The visible glyph meshes define the drag surface. Include only the reach of
/// the painted drop shadow, not an invisible comfort margin around a galley.
fn painted_hit_bounds(mesh: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(mesh.left() - 1.0, mesh.top()),
        Pos2::new(mesh.right() + 1.0, mesh.bottom() + 4.0),
    )
}

/// Captions take precedence while a cue is active. A failed track has no
/// caption from the backend, so the same scrubbed error shown by the main
/// window becomes the overlay's fallback without exposing internal labels.
fn visible_lines(caption: Option<&Caption>, error: Option<&str>) -> Vec<String> {
    let lines = match (caption.filter(|caption| !caption.lines.is_empty()), error) {
        (Some(caption), _) => caption.lines.clone(),
        (None, Some(error)) => vec![scrub_internal_references(error)],
        (None, None) => Vec::new(),
    };
    lines
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect()
}

fn active_hint<'a>(hint: Option<&'a str>, until: Option<Instant>, now: Instant) -> Option<&'a str> {
    hint.filter(|_| until.is_some_and(|until| now < until))
}

/// Add the temporary way-back hint to the caption lines. With no caption at
/// all the overlay still needs visible, draggable ink, so it shows a neutral
/// placeholder and the default return line instead of looking like an empty
/// transparent window that swallows clicks over nothing.
fn overlay_lines(mut lines: Vec<String>, returns_needed: bool, hint: Option<&str>) -> Vec<String> {
    let hint = hint.filter(|hint| !hint.trim().is_empty());
    if let Some(hint) = hint {
        lines.push(hint.to_owned());
    }
    if lines.is_empty() {
        lines.push(PLACEHOLDER_TITLE.to_owned());
        lines.push(RETURN_HINT.to_owned());
    } else if returns_needed && hint.is_none() {
        lines.push(RETURN_HINT.to_owned());
    }
    lines
}

struct CaptionLayout {
    galleys: Vec<Arc<egui::Galley>>,
    height: f32,
}

fn layout_caption_paragraph(
    painter: &egui::Painter,
    line: &str,
    font_size: f32,
    max_rows: Option<usize>,
) -> Arc<egui::Galley> {
    let mut format = TextFormat::simple(theme::ui(font_size), Color32::from_rgb(255, 248, 239));
    format.line_height = Some(LINE_HEIGHT * font_size / TEXT_SIZE);
    format.extra_letter_spacing = LETTER_SPACING * font_size / TEXT_SIZE;
    let mut job = LayoutJob::simple(
        line.to_owned(),
        theme::ui(font_size),
        format.color,
        CAPTION_WIDTH,
    );
    job.sections[0].format = format;
    job.wrap.max_rows = max_rows.unwrap_or(usize::MAX);
    job.wrap.break_anywhere = true;
    job.halign = Align::Center;
    painter.layout_job(job)
}

fn laid_out_height(galleys: &[Arc<egui::Galley>], gap: f32) -> f32 {
    galleys.iter().map(|galley| galley.size().y).sum::<f32>()
        + gap * galleys.len().saturating_sub(1) as f32
}

/// Fit every merged cue paragraph. First shrink proportionally down to 13 px;
/// if even that cannot fit, keep as much as the window can show and make the
/// omission explicit on a final marker paragraph. The old fixed 26 px layout
/// silently clipped rows above and below the 252 px overlay.
fn fitted_caption_layout(painter: &egui::Painter, lines: &[String]) -> CaptionLayout {
    if lines.is_empty() {
        return CaptionLayout {
            galleys: Vec::new(),
            height: 0.0,
        };
    }
    let available = (HEIGHT - 2.0 * CAPTION_FIT_MARGIN).max(1.0);
    for font_size in CAPTION_FONT_SIZES {
        let galleys: Vec<Arc<egui::Galley>> = lines
            .iter()
            .map(|line| layout_caption_paragraph(painter, line, font_size, None))
            .collect();
        let height = laid_out_height(&galleys, PARAGRAPH_GAP);
        if height <= available {
            return CaptionLayout { galleys, height };
        }
    }

    let font_size = *CAPTION_FONT_SIZES
        .last()
        .expect("caption sizes are nonempty");
    let all: Vec<Arc<egui::Galley>> = lines
        .iter()
        .map(|line| layout_caption_paragraph(painter, line, font_size, None))
        .collect();
    let marker_template = layout_caption_paragraph(painter, "… 还有未显示的字幕", font_size, None);
    let marker_room = PARAGRAPH_GAP + marker_template.size().y;
    let mut galleys = Vec::new();
    let mut height = 0.0;
    for galley in all {
        let next = height
            + if galleys.is_empty() {
                0.0
            } else {
                PARAGRAPH_GAP
            }
            + galley.size().y;
        if next + marker_room <= available {
            height = next;
            galleys.push(galley);
        } else {
            break;
        }
    }
    let mut partial_paragraph = false;
    if galleys.is_empty() {
        // A single very long paragraph can be taller than the window by
        // itself. Keep its first rows so the visible part still identifies
        // the active sentence, then display the omission marker below it.
        let room = (available - marker_room).max(1.0);
        let rows = (room / (LINE_HEIGHT * font_size / TEXT_SIZE))
            .floor()
            .max(1.0) as usize;
        let first = layout_caption_paragraph(painter, &lines[0], font_size, Some(rows));
        if first.size().y + marker_room <= available {
            height = first.size().y;
            galleys.push(first);
            partial_paragraph = true;
        }
    }
    let omitted_paragraphs = lines.len().saturating_sub(galleys.len());
    let marker_text = if partial_paragraph {
        "… 后续字幕未显示完".to_owned()
    } else if omitted_paragraphs == 1 {
        "… 还有 1 段未显示".to_owned()
    } else {
        format!("… 还有 {omitted_paragraphs} 段未显示")
    };
    let marker = layout_caption_paragraph(painter, &marker_text, font_size, None);
    height += if galleys.is_empty() {
        0.0
    } else {
        PARAGRAPH_GAP
    } + marker.size().y;
    galleys.push(marker);
    CaptionLayout { galleys, height }
}

/// Convert logical visible-glyph rectangles into the physical window region
/// accepted by `SetWindowRgn`. Clipping here means malformed or extremely
/// long cues cannot enlarge the hit target beyond the window.
pub(crate) fn physical_regions(
    rects: &[Rect],
    width: f32,
    height: f32,
    pixels_per_point: f32,
) -> Vec<[i32; 4]> {
    if !width.is_finite()
        || !height.is_finite()
        || !pixels_per_point.is_finite()
        || width <= 0.0
        || height <= 0.0
        || pixels_per_point <= 0.0
    {
        return Vec::new();
    }
    let physical_width = (width * pixels_per_point).round().max(1.0) as i32;
    let physical_height = (height * pixels_per_point).round().max(1.0) as i32;
    rects
        .iter()
        .filter_map(|rect| {
            if !rect.min.x.is_finite()
                || !rect.min.y.is_finite()
                || !rect.max.x.is_finite()
                || !rect.max.y.is_finite()
            {
                return None;
            }
            let left = ((rect.left() * pixels_per_point).floor() as i32).clamp(0, physical_width);
            let top = ((rect.top() * pixels_per_point).floor() as i32).clamp(0, physical_height);
            let right = ((rect.right() * pixels_per_point).ceil() as i32).clamp(0, physical_width);
            let bottom =
                ((rect.bottom() * pixels_per_point).ceil() as i32).clamp(0, physical_height);
            (right > left && bottom > top).then_some([left, top, right, bottom])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        active_hint, fitted_caption_layout, overlay_lines, overlay_position, painted_hit_bounds,
        physical_regions, visible_lines, CaptionLayout, CoverageAtlas, InkMask, CAPTION_FIT_MARGIN,
        HEIGHT, LINE_HEIGHT, PARAGRAPH_GAP, PLACEHOLDER_TITLE, RETURN_HINT, WIDTH,
    };
    use crate::backend::model::Caption;
    use eframe::egui;
    use eframe::egui::epaint::Vertex;
    use eframe::egui::{pos2, vec2, Color32, Pos2, Rect, Vec2, ViewportInfo};

    #[test]
    fn atlas_taps_only_include_texels_that_can_reach_a_pixel() {
        let mut alpha = vec![0; 16];
        alpha[4 + 2] = 255;
        let atlas = CoverageAtlas {
            width: 4,
            height: 4,
            alpha,
        };
        assert!(atlas.nonzero_bilinear_tap(2.5, 1.5));
        assert!(atlas.nonzero_bilinear_tap(1.6, 1.5));
        assert!(!atlas.nonzero_bilinear_tap(1.4, 1.5));
        assert!(!atlas.nonzero_bilinear_tap(2.5, 0.4));
        assert!(!atlas.nonzero_bilinear_tap(f32::NAN, 1.5));
    }

    #[test]
    fn ink_mask_maps_glyph_quads_to_physical_pixels_and_grows_for_safety() {
        let mut alpha = vec![0; 16];
        alpha[4 + 2] = 200;
        let atlas = CoverageAtlas {
            width: 4,
            height: 4,
            alpha,
        };
        let mut mask = InkMask::new(6, 6);
        let vertex = |x: f32, y: f32, u: f32, v: f32| Vertex {
            pos: pos2(x, y),
            uv: pos2(u, v),
            color: Color32::WHITE,
        };
        mask.mark_row(
            &[
                vertex(0.0, 0.0, 0.0, 0.0),
                vertex(4.0, 0.0, 4.0, 0.0),
                vertex(0.0, 4.0, 0.0, 4.0),
                vertex(4.0, 4.0, 4.0, 4.0),
            ],
            pos2(0.0, 0.0),
            Vec2::ZERO,
            Vec2::ZERO,
            1.0,
            &atlas,
        );
        let at = |mask: &InkMask, x: usize, y: usize| mask.pixels[y * mask.width + x];
        assert!(at(&mask, 1, 0));
        assert!(at(&mask, 2, 1));
        assert!(!at(&mask, 0, 1));
        assert!(!at(&mask, 3, 0));
        mask.grow_once();
        assert!(at(&mask, 1, 0));
        assert!(at(&mask, 3, 2));
        assert!(!at(&mask, 4, 3));
        let runs = mask.runs_tiled(1);
        let area: i32 = runs.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
        assert_eq!(area, 12);
        assert_eq!(runs, vec![[0, 0, 4, 3]]);
        assert_eq!(mask.runs_tiled(2), vec![[0, 0, 4, 4]]);
        assert_eq!(mask.runs_tiled(4), vec![[0, 0, 4, 4]]);
    }

    #[test]
    fn captions_win_while_present_and_blank_paragraphs_are_ignored() {
        let caption = Caption {
            lines: vec!["第一行".into(), "  \t".into(), "第二行".into()],
            start_ms: 0,
            end_ms: 1000,
        };
        assert_eq!(
            visible_lines(Some(&caption), Some("失败")),
            vec!["第一行", "第二行"]
        );
        let empty = Caption {
            lines: Vec::new(),
            ..caption
        };
        assert_eq!(visible_lines(Some(&empty), Some("失败")), vec!["失败"]);
        assert!(visible_lines(None, None).is_empty());
    }

    #[test]
    fn fallback_error_removes_internal_labels_before_layout() {
        let raw = format!("无法打开 rj{:08} 的音频。", 12345678);
        let lines = visible_lines(None, Some(&raw));
        assert_eq!(lines.len(), 1);
        assert!(!crate::pages::contains_internal_reference(&lines[0]));
        assert_eq!(lines[0], crate::pages::scrub_internal_references(&raw));
    }

    #[test]
    fn caption_hit_regions_are_physical_bounded_and_skip_invisible_text() {
        let inside = Rect::from_min_size(Pos2::new(100.25, 20.5), Vec2::new(50.0, 35.0));
        let outside = Rect::from_min_size(Pos2::new(-100.0, 300.0), Vec2::new(20.0, 10.0));
        let regions = physical_regions(&[inside, outside], 940.0, 252.0, 1.5);
        assert_eq!(regions, vec![[150, 30, 226, 84]]);
    }

    #[test]
    fn caption_hit_regions_clip_to_the_overlay_and_reject_invalid_input() {
        let wide = Rect::from_min_max(Pos2::new(-20.0, -10.0), Pos2::new(980.0, 290.0));
        assert_eq!(
            physical_regions(&[wide], 940.0, 252.0, 1.0),
            vec![[0, 0, 940, 252]]
        );
        assert_eq!(
            physical_regions(&[wide], 940.0, 252.0, 0.0),
            Vec::<[i32; 4]>::new()
        );
        assert_eq!(
            physical_regions(&[], 940.0, 252.0, 1.25),
            Vec::<[i32; 4]>::new()
        );
    }

    #[test]
    fn painted_hit_bounds_cover_glyphs_and_shadow_without_drag_room() {
        let mesh = Rect::from_min_max(Pos2::new(100.0, 20.0), Pos2::new(140.0, 50.0));
        let hit = painted_hit_bounds(mesh);
        assert_eq!(hit.min, Pos2::new(99.0, 20.0));
        assert_eq!(hit.max, Pos2::new(141.0, 54.0));
        assert!(hit.contains_rect(mesh));
        assert!(hit.width() - mesh.width() == 2.0);
        assert!(hit.height() - mesh.height() == 4.0);
    }

    #[test]
    fn overlay_uses_the_parent_screen_origin_and_work_area() {
        let mut viewport = ViewportInfo::default();
        viewport.monitor_size = Some(vec2(2560.0, 1440.0));
        viewport.outer_rect = Some(Rect::from_min_max(
            Pos2::new(690.0, 340.0),
            Pos2::new(1870.0, 1100.0),
        ));
        let right_monitor = Rect::from_min_max(Pos2::new(2560.0, 0.0), Pos2::new(4480.0, 1080.0));
        assert_eq!(
            overlay_position(&viewport, Some(right_monitor)),
            Pos2::new(2560.0 + (1920.0 - WIDTH) * 0.5, 1080.0 - HEIGHT - 92.0)
        );
        let left_monitor = Rect::from_min_max(Pos2::new(-1920.0, -80.0), Pos2::new(0.0, 1000.0));
        assert_eq!(
            overlay_position(&viewport, Some(left_monitor)),
            Pos2::new(-1920.0 + (1920.0 - WIDTH) * 0.5, 1000.0 - HEIGHT - 92.0)
        );
        assert_eq!(
            overlay_position(&viewport, None),
            Pos2::new(1280.0 - WIDTH * 0.5, 1100.0 - HEIGHT - 4.0)
        );
        viewport.outer_rect = None;
        assert_eq!(
            overlay_position(&viewport, None),
            Pos2::new((2560.0 - WIDTH) * 0.5, 1440.0 - HEIGHT - 92.0)
        );
    }

    fn fitted(lines: &[String]) -> CaptionLayout {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, HEIGHT)));
        let mut result = None;
        let output = ctx.run_ui(input, |ui| {
            result = Some(fitted_caption_layout(ui.painter(), lines));
        });
        output.drop_without_applying_deltas();
        result.expect("one test frame")
    }

    #[test]
    fn merged_two_line_cues_shrink_together_and_keep_all_eight_paragraphs_inside() {
        let lines: Vec<String> = (0..8).map(|index| format!("第{index}行的字幕")).collect();
        let layout = fitted(&lines);
        assert_eq!(layout.galleys.len(), 8);
        assert_eq!(layout.galleys.last().unwrap().text(), lines[7]);
        assert!(
            layout.galleys[0].size().y < LINE_HEIGHT,
            "eight single-line paragraphs need a smaller proportional line height"
        );
        assert!(layout.height <= HEIGHT - 2.0 * CAPTION_FIT_MARGIN + 0.01);
        let top = HEIGHT * 0.5 - layout.height * 0.5;
        assert!(top >= CAPTION_FIT_MARGIN - 0.01);
        assert!(top + layout.height <= HEIGHT - CAPTION_FIT_MARGIN + 0.01);
    }

    #[test]
    fn unlimited_merged_text_is_bounded_and_an_explicit_marker_replaces_silent_clipping() {
        let lines: Vec<String> = (0..12)
            .map(|index| format!("第{index}段：{}", "这是一段很长需要折行的字幕。".repeat(22)))
            .collect();
        let layout = fitted(&lines);
        assert!(layout.height <= HEIGHT - 2.0 * CAPTION_FIT_MARGIN + 0.01);
        assert!(
            layout.galleys.last().unwrap().text().contains("未显示"),
            "overflow must be explicit instead of disappearing above the window"
        );
        assert!(layout.galleys.last().unwrap().text().len() < 50);
        assert!(layout.galleys.len() < lines.len() + 1);
    }

    #[test]
    fn ordinary_two_line_caption_keeps_the_original_typography() {
        let lines = vec!["第一行".to_owned(), "第二行".to_owned()];
        let layout = fitted(&lines);
        assert_eq!(layout.galleys.len(), 2);
        let expected = 2.0 * LINE_HEIGHT + PARAGRAPH_GAP;
        assert!(
            (layout.height - expected).abs() < 0.6,
            "ordinary typography regressed: measured {} versus expected {expected}, first paragraph {}",
            layout.height,
            layout.galleys[0].size().y
        );
    }

    #[test]
    fn empty_overlay_shows_a_draggable_placeholder_and_the_way_back() {
        let lines = overlay_lines(Vec::new(), true, None);
        assert_eq!(
            lines,
            vec![PLACEHOLDER_TITLE.to_owned(), RETURN_HINT.to_owned()]
        );
        let layout = fitted(&lines);
        assert_eq!(layout.galleys.len(), 2);
        assert!(
            layout.height <= HEIGHT - 2.0 * CAPTION_FIT_MARGIN + 0.01,
            "the placeholder must fit inside the overlay"
        );
    }

    #[test]
    fn error_only_overlay_keeps_the_error_and_adds_the_way_back() {
        let lines = overlay_lines(vec!["这一幕暂时没有声音".to_owned()], true, None);
        assert_eq!(
            lines,
            vec!["这一幕暂时没有声音".to_owned(), RETURN_HINT.to_owned()]
        );
    }

    #[test]
    fn captions_keep_their_lines_and_append_a_temporary_hint() {
        let caption = vec!["第一句".to_owned(), "第二句".to_owned()];
        assert_eq!(overlay_lines(caption.clone(), false, None), caption);
        let with_hint = overlay_lines(caption, false, Some("按 Ctrl+Alt+B 可返回主窗。"));
        assert_eq!(with_hint.len(), 3);
        assert_eq!(with_hint[0], "第一句");
        assert_eq!(with_hint[2], "按 Ctrl+Alt+B 可返回主窗。");
        // No caption and a hint: the hint is the only ink shown.
        assert_eq!(
            overlay_lines(Vec::new(), true, Some("按 Ctrl+Alt+B 可返回主窗。")),
            vec!["按 Ctrl+Alt+B 可返回主窗。".to_owned()]
        );
        // A blank hint is ignored and the default return line comes back.
        assert_eq!(
            overlay_lines(vec!["错误".to_owned()], true, Some("   ")),
            vec!["错误".to_owned(), RETURN_HINT.to_owned()]
        );
    }

    #[test]
    fn the_entry_hint_expires_on_its_own() {
        let now = std::time::Instant::now();
        let until = now + std::time::Duration::from_secs(8);
        assert_eq!(active_hint(Some("提示"), Some(until), now), Some("提示"));
        assert_eq!(active_hint(Some("提示"), Some(until), until), None);
        assert_eq!(
            active_hint(
                Some("提示"),
                Some(until),
                until + std::time::Duration::from_secs(1)
            ),
            None
        );
        assert_eq!(active_hint(Some("提示"), None, now), None);
        assert_eq!(active_hint(None, Some(until), now), None);
    }
}
