//! The 390 × 310 "window sill": a second, non-click-through window that keeps
//! the current illustration, subtitle and progress on the desktop while the
//! main window is put away.
//!
//! It has its own deferred viewport and its own state/receiver. Caption ink
//! hit-testing and `caption_ui` in `floating.rs` are intentionally not reused:
//! the captions stay click-through over their glyphs, while the sill is a
//! complete small control surface. Hover (or keyboard focus) reveals the
//! previous / play / next / return row.

use crate::art::ArtStore;
use crate::backend::model::PlaybackView;
use crate::backend::runtime::Runtime;
use crate::motion::MotionWatcher;
use crate::pages::scrub_internal_references;
use crate::theme::{self, alpha};
use crate::widgets;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Key, Pos2, Rect,
    Response, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportBuilder, ViewportId, ViewportInfo,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TITLE: &str = "幕间 · 窗台";
pub const WIDTH: f32 = 390.0;
pub const HEIGHT: f32 = 310.0;
const RIGHT_MARGIN: f32 = 20.0;
const BOTTOM_MARGIN: f32 = 68.0;
const RADIUS: f32 = 18.0;
const BOTTOM_HEIGHT: f32 = 41.0;
const TIME_HEIGHT: f32 = 38.0;
const PROBLEM_LIFETIME: Duration = Duration::from_millis(4200);

/// A Win32 placement, before winit/egui convert or round anything.
///
/// The monitor array is its native `rcMonitor` (`[left, top, right, bottom]`).
/// `dpi` is the effective DPI used for egui logical points; with the app's
/// default zoom it is the Windows DPI of the target monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PhysicalSillPlacement {
    monitor: [i32; 4],
    dpi: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// Place the logical WIDTH x HEIGHT sill at the target monitor's bottom-right
/// without ever normalising the virtual desktop to another monitor's scale.
/// Win32 monitor coordinates and rounded physical extents share one native
/// coordinate system, including negative coordinates on displays left of the
/// primary monitor.
fn physical_sill_placement(monitor: [i32; 4], dpi: u32) -> Option<PhysicalSillPlacement> {
    let [left, top, right, bottom] = monitor;
    if right <= left || bottom <= top || dpi == 0 {
        return None;
    }
    let scale = dpi as f64 / 96.0;
    let width = (f64::from(WIDTH) * scale).round();
    let height = (f64::from(HEIGHT) * scale).round();
    let right_margin = (f64::from(RIGHT_MARGIN) * scale).round();
    let bottom_margin = (f64::from(BOTTOM_MARGIN) * scale).round();
    if !width.is_finite()
        || !height.is_finite()
        || width < 1.0
        || height < 1.0
        || width > i32::MAX as f64
        || height > i32::MAX as f64
    {
        return None;
    }
    let width = width as i64;
    let height = height as i64;
    let right_margin = right_margin as i64;
    let bottom_margin = bottom_margin as i64;
    let (left, top, right, bottom) = (
        i64::from(left),
        i64::from(top),
        i64::from(right),
        i64::from(bottom),
    );
    // Keep the legacy top/left fallback for a monitor smaller than the sill.
    // On a monitor that fits, clamp the other side too so rounding at a high
    // DPI cannot put a few pixels of the window beyond the right/bottom edge.
    let x = if width > right - left {
        left
    } else {
        (right - width - right_margin).clamp(left, right - width)
    };
    let y = if height > bottom - top {
        top
    } else {
        (bottom - height - bottom_margin).clamp(top, bottom - height)
    };
    Some(PhysicalSillPlacement {
        monitor,
        dpi,
        x: i32::try_from(x).ok()?,
        y: i32::try_from(y).ok()?,
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
    })
}

struct SillState {
    runtime: Runtime,
    art: ArtStore,
    motion: MotionWatcher,
    busy: bool,
    problem: Option<(String, Instant)>,
    restore_requested: bool,
    closed: bool,
    window_handle: isize,
    region_pixels_per_point: f32,
    placement: Option<PhysicalSillPlacement>,
    placement_settled: bool,
}

pub struct SillOverlay {
    open: bool,
    state: Arc<Mutex<SillState>>,
}

impl SillOverlay {
    pub fn new(runtime: Runtime) -> Self {
        Self {
            open: false,
            state: Arc::new(Mutex::new(SillState {
                runtime,
                art: ArtStore::default(),
                motion: MotionWatcher::production(Instant::now()),
                busy: false,
                problem: None,
                restore_requested: false,
                closed: false,
                window_handle: 0,
                region_pixels_per_point: 0.0,
                placement: None,
                placement_settled: false,
            })),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.art.clear();
            state.restore_requested = false;
            state.closed = false;
            state.problem = None;
            state.busy = false;
            state.reset_window();
        }
        self.open = true;
    }

    /// Register the independent viewport for the current root pass. The
    /// deferred callback keeps receiving its own UI passes when the root is
    /// hidden, provided the root keeps running `App::logic`.
    pub fn show(&mut self, ctx: &Context) {
        let placement = root_physical_placement(ctx);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.closed {
            state.art.clear();
            state.closed = false;
            state.reset_window();
            self.open = false;
        }
        if !self.open {
            state.art.clear();
            state.reset_window();
            return;
        }
        state.placement = placement;
        state.placement_settled = false;
        drop(state);
        let state = Arc::clone(&self.state);
        ctx.show_viewport_deferred(viewport_id(), builder(ctx, placement), move |ui, _class| {
            let Ok(mut state) = state.lock() else {
                return;
            };
            state.ui(ui);
        });
    }

    /// True once per request. The hook only asks; the hidden root's `logic`
    /// is the single place that performs the actual restore.
    pub fn take_restore_request(&self) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        std::mem::take(&mut state.restore_requested)
    }

    pub fn close(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.art.clear();
        }
        self.open = false;
    }
}

pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("muran.sill")
}

fn builder(ctx: &Context, placement: Option<PhysicalSillPlacement>) -> ViewportBuilder {
    let viewport = ctx.input(|input| input.viewport().clone());
    let position = if let Some(placement) = placement {
        // A newly created winit window starts with its own native DPI, not the
        // root's. Only a provisional logical hint can be supplied here. Scale
        // the final physical point back by the DPI the HWND normally starts
        // with; the first sill pass then verifies and pins the real HWND with
        // the physical coordinates.
        let scale = provisional_window_scale(ctx);
        Pos2::new(placement.x as f32 / scale, placement.y as f32 / scale)
    } else {
        let monitor = viewport
            .outer_rect
            .and_then(|parent| monitor_bounds_at(parent.center(), ctx.pixels_per_point()));
        sill_position(&viewport, monitor)
    };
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

/// Resolve the monitor under the main window in physical desktop coordinates
/// and keep its native DPI for the whole lifetime of the sill viewport.
#[cfg(windows)]
fn root_physical_placement(ctx: &Context) -> Option<PhysicalSillPlacement> {
    let viewport = ctx.input(|input| input.viewport().clone());
    let pixels_per_point = ctx.pixels_per_point();
    let monitor = monitor_physical_bounds_at(viewport.outer_rect?.center(), pixels_per_point)?;
    let dpi = (pixels_per_point * 96.0).round();
    if !dpi.is_finite() || dpi < 1.0 || dpi > u32::MAX as f32 {
        return None;
    }
    physical_sill_placement(monitor, dpi as u32)
}

#[cfg(not(windows))]
fn root_physical_placement(_ctx: &Context) -> Option<PhysicalSillPlacement> {
    None
}

/// winit creates the new HWND with `CW_USEDEFAULT` and its first DPI normally
/// comes from that initial monitor (the primary one). Scale only the
/// provisional builder hint by that expected initial DPI and egui's zoom;
/// `apply_physical_position` is the authority once the real HWND exists.
#[cfg(windows)]
fn provisional_window_scale(ctx: &Context) -> f32 {
    let system_dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
    let native = if system_dpi > 0 {
        system_dpi as f32 / 96.0
    } else {
        1.0
    };
    (native * ctx.zoom_factor()).max(0.1)
}

#[cfg(not(windows))]
fn provisional_window_scale(ctx: &Context) -> f32 {
    ctx.zoom_factor().max(0.1)
}

impl SillState {
    fn reset_window(&mut self) {
        self.window_handle = 0;
        self.region_pixels_per_point = 0.0;
        self.placement = None;
        self.placement_settled = false;
        self.busy = false;
    }

    fn ui(&mut self, ui: &mut Ui) {
        if ui.input(|input| input.viewport().close_requested()) {
            // Alt+F4 or a window-manager close of the sill is never a reason
            // to leave the process headless with its main window hidden.
            self.restore_requested = true;
            self.closed = true;
            self.art.clear();
            ui.ctx().request_repaint_of(ViewportId::ROOT);
            return;
        }
        let reduced_motion = self.motion.reduced(Instant::now());
        self.art.set_reduced_motion(reduced_motion);
        if let Some((_, since)) = &self.problem {
            if since.elapsed() >= PROBLEM_LIFETIME {
                self.problem = None;
            }
        }
        let snapshot = self.runtime.snapshot();
        let playback = &snapshot.playback;
        let work = playback.work_id.as_ref().and_then(|work_id| {
            snapshot
                .library
                .as_ref()?
                .works
                .iter()
                .find(|work| &work.id == work_id)
        });
        let art_path = work.and_then(|work| work.selected_art.clone());
        let work_title = work.map(|work| work.title.as_str()).unwrap_or("幕间");
        let fallback_glyph = work.map(|work| title_glyph(&work.title));
        self.paint(
            ui,
            playback,
            art_path.as_deref(),
            work_title,
            fallback_glyph,
        );
        self.art.end_frame();
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }

    fn paint(
        &mut self,
        ui: &mut Ui,
        playback: &PlaybackView,
        art_path: Option<&str>,
        work_title: &str,
        fallback_glyph: Option<char>,
    ) {
        let screen = ui.max_rect();
        let painter = ui.painter().clone();
        let visual = Rect::from_min_max(
            screen.min,
            Pos2::new(screen.right(), screen.bottom() - BOTTOM_HEIGHT),
        );
        let controls = control_rects(visual);
        let busy = self.busy;
        let previous_enabled = !busy && playback.phase != "error";
        let next_enabled = previous_enabled;
        let play_enabled = !busy;
        let return_enabled = !busy;
        let previous = ui.interact(
            controls[0],
            ui.make_persistent_id("muran-sill-previous"),
            if previous_enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let play = ui.interact(
            controls[1],
            ui.make_persistent_id("muran-sill-play"),
            if play_enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let next = ui.interact(
            controls[2],
            ui.make_persistent_id("muran-sill-next"),
            if next_enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let return_main = ui.interact(
            controls[3],
            ui.make_persistent_id("muran-sill-return"),
            if return_enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let pointer_inside = ui
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|position| screen.contains(position));
        let keyboard_inside =
            previous.has_focus() || play.has_focus() || next.has_focus() || return_main.has_focus();
        let show_controls = pointer_inside || keyboard_inside;

        apply_physical_position(self, ui);
        apply_round_region(self, ui, &painter, screen);

        painter.rect_filled(
            screen,
            CornerRadius::same(RADIUS.round() as u8),
            Color32::from_rgb(27, 16, 23),
        );

        let mut drew_art = false;
        if let Some(path) = art_path.filter(|path| !path.trim().is_empty()) {
            if let Some(texture) = self.art.thumb(ui.ctx(), path, 512) {
                // object-fit: cover; object-position: center 42%.
                let side = WIDTH.max(visual.height());
                let overflow = side - visual.height();
                let image_rect = Rect::from_min_size(
                    Pos2::new(screen.left(), screen.top() - overflow * 0.42),
                    Vec2::splat(side),
                );
                let clipped = painter.with_clip_rect(visual.intersect(screen));
                clipped.image(
                    texture,
                    image_rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                drew_art = true;
            }
        }
        if !drew_art {
            paint_vertical_gradient(
                &painter,
                visual,
                &[
                    (0.0, Color32::from_rgb(118, 60, 80)),
                    (0.53, Color32::from_rgb(52, 24, 36)),
                    (1.0, Color32::from_rgb(24, 12, 19)),
                ],
            );
            let glyph = fallback_glyph.unwrap_or('幕');
            painter.text(
                visual.center() + Vec2::new(0.0, -11.0),
                Align2::CENTER_CENTER,
                glyph.to_string(),
                theme::display(150.0),
                Color32::from_rgba_unmultiplied(255, 222, 190, 24),
            );
            let divider_top = visual.top() + visual.height() * 0.19;
            let divider_bottom = divider_top + visual.height() * 0.38;
            let steps = 12;
            for index in 0..steps {
                let t0 = index as f32 / steps as f32;
                let t1 = (index + 1) as f32 / steps as f32;
                let center_weight = 1.0 - (t0 + t1 - 1.0).abs();
                painter.line_segment(
                    [
                        Pos2::new(
                            screen.center().x,
                            divider_top + (divider_bottom - divider_top) * t0,
                        ),
                        Pos2::new(
                            screen.center().x,
                            divider_top + (divider_bottom - divider_top) * t1,
                        ),
                    ],
                    Stroke::new(
                        1.0,
                        alpha(Color32::from_rgb(239, 194, 152), center_weight * 0.30),
                    ),
                );
            }
        }

        // The same layered scrim as the old sill: a soft dark crown for the
        // brand, and a deeper foot behind the subtitle.
        paint_vertical_gradient(
            &painter,
            visual,
            &[
                (0.0, Color32::from_rgba_unmultiplied(14, 7, 11, 140)),
                (0.24, Color32::from_rgba_unmultiplied(14, 7, 11, 20)),
                (0.48, Color32::from_rgba_unmultiplied(14, 7, 11, 0)),
                (0.62, Color32::from_rgba_unmultiplied(15, 8, 13, 66)),
                (1.0, Color32::from_rgba_unmultiplied(13, 7, 11, 217)),
            ],
        );

        // Brand, top-left.
        painter.text(
            Pos2::new(screen.left() + 17.0, screen.top() + 14.0),
            Align2::LEFT_TOP,
            "幕间",
            theme::display(18.0),
            Color32::from_rgba_unmultiplied(255, 242, 227, 245),
        );
        let brand_width = painter
            .layout_no_wrap(
                "幕间".to_owned(),
                theme::display(18.0),
                Color32::from_rgba_unmultiplied(255, 242, 227, 245),
            )
            .size()
            .x;
        painter.text(
            Pos2::new(
                screen.left() + 17.0 + brand_width + 7.0,
                screen.top() + 20.0,
            ),
            Align2::LEFT_TOP,
            "窗台",
            theme::ui(9.0),
            Color32::from_rgba_unmultiplied(255, 220, 187, 184),
        );

        // Sentence-loop pill, top-right.
        let loop_view = &playback.sentence_loop;
        if loop_view.active {
            let resting = loop_view.waiting;
            let text = format!(
                "一句之间 · {}/{}{}",
                loop_view.pass,
                loop_view.repeats,
                if resting { " · 停顿" } else { "" }
            );
            let font = theme::ui(10.0);
            let max_text_width = WIDTH * 0.65 - 20.0;
            let fitted = ellipsize(&painter, &text, font.clone(), max_text_width);
            let text_width = painter
                .layout_no_wrap(fitted.clone(), font.clone(), Color32::WHITE)
                .size()
                .x;
            let pill = Rect::from_min_size(
                Pos2::new(
                    screen.right() - 14.0 - text_width - 20.0,
                    screen.top() + 13.0,
                ),
                Vec2::new(text_width + 20.0, 23.0),
            );
            painter.rect_filled(
                pill,
                CornerRadius::same(12),
                Color32::from_rgba_unmultiplied(24, 13, 19, 178),
            );
            painter.rect_stroke(
                pill,
                CornerRadius::same(12),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(248, 209, 167, 61)),
                StrokeKind::Inside,
            );
            painter.text(
                pill.center(),
                Align2::CENTER_CENTER,
                fitted,
                font,
                if resting {
                    Color32::from_rgba_unmultiplied(255, 226, 193, 191)
                } else {
                    Color32::from_rgb(255, 225, 191)
                },
            );
        }

        if !show_controls {
            paint_caption(&painter, screen, visual, playback);
        } else {
            // The hover veil darkens the illustration instead of moving the
            // sill's layout. Caption fades out; the loop pill and brand stay
            // underneath while the control row is painted above them.
            painter.rect_filled(
                visual,
                CornerRadius::same(0),
                Color32::from_rgba_unmultiplied(16, 8, 13, 38),
            );
            painter.circle_filled(
                visual.center(),
                146.0,
                Color32::from_rgba_unmultiplied(16, 8, 13, 34),
            );
            paint_controls(
                ui,
                &painter,
                controls,
                playback,
                previous_enabled,
                next_enabled,
                play_enabled,
                return_enabled,
                [&previous, &play, &next, &return_main],
            );
        }

        // Progress: 3 px, warm fill over an 11% paper track.
        let progress_top = screen.bottom() - BOTTOM_HEIGHT;
        let progress_rect = Rect::from_min_size(
            Pos2::new(screen.left(), progress_top),
            Vec2::new(screen.width(), 3.0),
        );
        painter.rect_filled(
            progress_rect,
            CornerRadius::same(0),
            Color32::from_rgba_unmultiplied(255, 233, 210, 28),
        );
        let fraction = progress_fraction(playback.position_ms, playback.duration_ms);
        if fraction > 0.0 {
            let filled = Rect::from_min_size(
                progress_rect.min,
                Vec2::new(
                    (progress_rect.width() * fraction).max(1.0),
                    progress_rect.height(),
                ),
            );
            painter.rect_filled(
                filled,
                CornerRadius {
                    nw: 0,
                    ne: 3,
                    sw: 0,
                    se: 3,
                },
                Color32::from_rgb(232, 188, 145),
            );
        }

        // Footer: title on the left, timestamp on the right.
        let time_rect = Rect::from_min_size(
            Pos2::new(screen.left(), screen.bottom() - TIME_HEIGHT),
            Vec2::new(screen.width(), TIME_HEIGHT),
        );
        paint_vertical_gradient(
            &painter,
            time_rect,
            &[
                (0.0, Color32::from_rgb(32, 19, 27)),
                (1.0, Color32::from_rgb(26, 15, 22)),
            ],
        );
        let time_text = format!(
            "{} / {}",
            format_time(playback.position_ms),
            format_time(playback.duration_ms)
        );
        let time_font = theme::ui(10.5);
        let time_width = painter
            .layout_no_wrap(time_text.clone(), time_font.clone(), Color32::WHITE)
            .size()
            .x;
        let time_left = time_rect.right() - 16.0 - time_width;
        painter.text(
            Pos2::new(time_rect.right() - 16.0, time_rect.center().y),
            Align2::RIGHT_CENTER,
            time_text,
            time_font,
            Color32::from_rgba_unmultiplied(235, 186, 145, 199),
        );
        let title_max = (time_left - 12.0 - (time_rect.left() + 16.0)).max(0.0);
        let title_font = theme::ui(10.5);
        let title = ellipsize(&painter, work_title, title_font.clone(), title_max);
        painter
            .with_clip_rect(time_rect.intersect(Rect::from_min_max(
                Pos2::ZERO,
                Pos2::new(time_left - 8.0, time_rect.bottom()),
            )))
            .text(
                Pos2::new(time_rect.left() + 16.0, time_rect.center().y),
                Align2::LEFT_CENTER,
                title,
                title_font,
                Color32::from_rgba_unmultiplied(255, 233, 211, 194),
            );

        // A failed sill action stays inside the illustration and above its
        // controls, exactly like the absolute .sill-problem in the original.
        if let Some((message, _)) = &self.problem {
            paint_problem(&painter, visual, message);
        }

        painter.rect_stroke(
            screen.shrink(0.5),
            RADIUS,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 233, 211, 48)),
            StrokeKind::Inside,
        );

        self.activate(ui, playback, &previous, &play, &next, &return_main);
    }

    fn activate(
        &mut self,
        ui: &Ui,
        playback: &PlaybackView,
        previous: &Response,
        play: &Response,
        next: &Response,
        return_main: &Response,
    ) {
        if self.busy {
            return;
        }
        if self.return_requested(ui, return_main) {
            self.restore_requested = true;
            ui.ctx().request_repaint_of(ViewportId::ROOT);
            return;
        }
        let keyboard_activated =
            ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space));
        let keyboard_step = ui.input(|input| {
            if !input.modifiers.shift {
                (false, false)
            } else {
                (
                    input.key_pressed(Key::PageUp),
                    input.key_pressed(Key::PageDown),
                )
            }
        });
        let previous_pressed = keyboard_step.0
            || (playback.phase != "error"
                && (previous.clicked() || (previous.has_focus() && keyboard_activated)));
        let next_pressed = keyboard_step.1
            || (playback.phase != "error"
                && (next.clicked() || (next.has_focus() && keyboard_activated)));
        let play_pressed = play.clicked() || (play.has_focus() && keyboard_activated);
        if previous_pressed || next_pressed {
            if playback.phase != "error" {
                self.busy = true;
                let result = self
                    .runtime
                    .sentence_step(if previous_pressed { -1 } else { 1 });
                self.report(result);
            }
        } else if play_pressed {
            self.busy = true;
            let result = self.runtime.toggle_play();
            self.report(result);
        }
    }

    fn return_requested(&self, ui: &Ui, response: &Response) -> bool {
        let keyboard_activated =
            ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space));
        response.clicked() || (response.has_focus() && keyboard_activated)
    }

    fn report(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.problem = None,
            Err(error) => {
                let message = scrub_internal_references(&error);
                let message = if message.trim().is_empty() {
                    "这次没有完成，请再试一次。".to_owned()
                } else {
                    message
                };
                self.problem = Some((message, Instant::now()));
            }
        }
        self.busy = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_controls(
    ui: &mut Ui,
    painter: &egui::Painter,
    controls: [Rect; 4],
    playback: &PlaybackView,
    previous_enabled: bool,
    next_enabled: bool,
    play_enabled: bool,
    return_enabled: bool,
    responses: [&Response; 4],
) {
    let enabled = [previous_enabled, next_enabled, play_enabled, return_enabled];
    let tooltips: [Option<&str>; 4] = [
        previous_enabled.then_some("上一句（Shift + PageUp）"),
        next_enabled.then_some("下一句（Shift + PageDown）"),
        play_enabled.then_some(if playback.playing { "暂停" } else { "播放" }),
        return_enabled.then_some("返回主窗"),
    ];
    for (index, tooltip) in tooltips.iter().enumerate() {
        if enabled[index] {
            if let Some(tooltip) = tooltip {
                responses[index].clone().on_hover_text(*tooltip);
            }
        }
    }
    for (index, rect) in controls.iter().enumerate() {
        let response = responses[index];
        let active = enabled[index];
        let hover = active && response.hovered();
        let focused = active && response.has_focus();
        if hover {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let center = rect.center()
            - if hover {
                Vec2::new(0.0, 1.0)
            } else {
                Vec2::ZERO
            };
        if index == 3 {
            let fill = if !active {
                Color32::from_rgba_unmultiplied(27, 14, 21, 110)
            } else if hover {
                Color32::from_rgba_unmultiplied(65, 37, 46, 240)
            } else {
                Color32::from_rgba_unmultiplied(27, 14, 21, 219)
            };
            let fill_rect = Rect::from_center_size(center, rect.size());
            painter.rect_filled(
                fill_rect,
                18.0,
                Color32::from_rgba_unmultiplied(0, 0, 0, 76),
            );
            let mut inset = fill_rect;
            inset = inset.translate(Vec2::new(0.0, 1.0));
            painter.rect_filled(inset, 18.0, fill);
            painter.rect_stroke(
                inset,
                18.0,
                Stroke::new(
                    if focused { 1.6 } else { 1.0 },
                    if focused {
                        Color32::from_rgba_unmultiplied(244, 211, 174, 235)
                    } else if hover {
                        Color32::from_rgba_unmultiplied(255, 219, 181, 115)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 232, 209, 51)
                    },
                ),
                StrokeKind::Inside,
            );
            painter.text(
                inset.center(),
                Align2::CENTER_CENTER,
                "返回主窗",
                theme::ui(11.5),
                alpha(
                    Color32::from_rgb(255, 240, 222),
                    if active { 0.95 } else { 0.32 },
                ),
            );
            if focused {
                painter.rect_stroke(
                    inset.expand(3.0),
                    21.0,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 211, 174, 85)),
                    StrokeKind::Outside,
                );
            }
            continue;
        }
        let radius = if index == 1 { 20.0 } else { 18.0 };
        painter.circle_filled(
            center + Vec2::new(0.0, 4.0),
            radius,
            Color32::from_rgba_unmultiplied(0, 0, 0, 82),
        );
        let fill = if index == 1 {
            if hover {
                Color32::from_rgb(240, 222, 203)
            } else {
                Color32::from_rgb(226, 194, 164)
            }
        } else if hover {
            Color32::from_rgba_unmultiplied(65, 37, 46, 240)
        } else {
            Color32::from_rgba_unmultiplied(27, 14, 21, 219)
        };
        painter.circle_filled(center, radius, fill);
        painter.circle_stroke(
            center,
            radius - 0.5,
            Stroke::new(
                if focused { 1.6 } else { 1.0 },
                if focused {
                    Color32::from_rgba_unmultiplied(244, 211, 174, 235)
                } else if hover {
                    Color32::from_rgba_unmultiplied(255, 219, 181, 115)
                } else if index == 1 {
                    Color32::from_rgba_unmultiplied(255, 245, 229, 82)
                } else {
                    Color32::from_rgba_unmultiplied(255, 232, 209, 51)
                },
            ),
        );
        let icon_color = if index == 1 {
            alpha(
                Color32::from_rgb(48, 27, 34),
                if active { 1.0 } else { 0.36 },
            )
        } else {
            alpha(
                Color32::from_rgb(255, 240, 222),
                if active { 0.96 } else { 0.30 },
            )
        };
        let icon = match index {
            0 => "previous",
            1 if playback.playing => "pause",
            1 => "play",
            _ => "next",
        };
        widgets::draw_icon(painter, icon, center, 17.0, icon_color);
    }
}

const SILL_CAPTION_GAP: f32 = 1.0;
const SILL_CAPTION_MAX_PARAGRAPHS: usize = 6;
const SILL_CAPTION_MAX_ROWS: usize = 4;
const SILL_CAPTION_MARKER: &str = "… 字幕未完";

#[allow(clippy::too_many_arguments)]
fn layout_sill_caption_line(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    size: f32,
    color: Color32,
    max_width: f32,
    max_rows: usize,
    no_caption: bool,
) -> Arc<egui::Galley> {
    let mut format = TextFormat::simple(font.clone(), color);
    format.line_height = Some(size * 1.38);
    format.extra_letter_spacing = if no_caption { 1.5 } else { 0.7 };
    let mut job = LayoutJob::simple(text.to_owned(), font.clone(), color, max_width);
    job.sections[0].format = format;
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = true;
    job.halign = Align::Center;
    painter.layout_job(job)
}

/// Fit the sill's caption into the space between the top chrome and the
/// progress track. The old version trimmed whole paragraphs from the *head*
/// and clipped a long single paragraph from the top without saying anything,
/// so a listener lost the beginning of the sentence. This keeps the opening
/// paragraphs/rows and appends an explicit omission marker.
#[allow(clippy::too_many_arguments)]
fn fitted_sill_caption_galleys(
    painter: &egui::Painter,
    lines: &[String],
    font: &FontId,
    size: f32,
    color: Color32,
    max_width: f32,
    max_height: f32,
    no_caption: bool,
) -> Vec<Arc<egui::Galley>> {
    if lines.is_empty() || max_height <= 0.0 {
        return Vec::new();
    }
    let line_height = size * 1.38;
    let layout = |text: &str, rows: usize| {
        layout_sill_caption_line(
            painter, text, font, size, color, max_width, rows, no_caption,
        )
    };
    let height_of = |galleys: &[Arc<egui::Galley>]| -> f32 {
        galleys.iter().map(|galley| galley.size().y).sum::<f32>()
            + SILL_CAPTION_GAP * galleys.len().saturating_sub(1) as f32
    };
    let shown: Vec<&String> = lines.iter().take(SILL_CAPTION_MAX_PARAGRAPHS).collect();
    let full: Vec<Arc<egui::Galley>> = shown
        .iter()
        .map(|line| layout(line, SILL_CAPTION_MAX_ROWS))
        .collect();
    let all_visible = lines.len() <= SILL_CAPTION_MAX_PARAGRAPHS
        && height_of(&full) <= max_height
        && full.iter().all(|galley| !galley.elided);
    if all_visible {
        return full;
    }

    let marker = layout(SILL_CAPTION_MARKER, 1);
    // Reserve the gap and the marker's height. Any paragraph that has to be
    // cut short ends the list; the marker below it says the caption goes on.
    let budget = (max_height - SILL_CAPTION_GAP - marker.size().y).max(0.0);
    let mut galleys: Vec<Arc<egui::Galley>> = Vec::new();
    let mut used = 0.0_f32;
    for line in &shown {
        let gap = if galleys.is_empty() {
            0.0
        } else {
            SILL_CAPTION_GAP
        };
        let remaining = budget - used - gap;
        if remaining < line_height {
            break;
        }
        let rows = ((remaining / line_height).floor() as usize).clamp(1, SILL_CAPTION_MAX_ROWS);
        let galley = layout(line, rows);
        used += gap + galley.size().y;
        let elided = galley.elided;
        galleys.push(galley);
        if elided {
            break;
        }
    }
    // Guarantee the omission marker is visible: drop trailing kept
    // paragraphs if the measured heights left no room for it.
    while !galleys.is_empty() && used + SILL_CAPTION_GAP + marker.size().y > max_height + 0.01 {
        let gap = if galleys.len() > 1 {
            SILL_CAPTION_GAP
        } else {
            0.0
        };
        if let Some(removed) = galleys.pop() {
            used -= gap + removed.size().y;
        }
    }
    if used + SILL_CAPTION_GAP + marker.size().y <= max_height + 0.01 || galleys.is_empty() {
        galleys.push(marker);
    }
    galleys
}

fn paint_caption(painter: &egui::Painter, screen: Rect, visual: Rect, playback: &PlaybackView) {
    let (lines, no_caption) = if let Some(error) = &playback.error {
        let _ = error;
        (vec!["这一幕暂时没有声音".to_owned()], false)
    } else if let Some(caption) = &playback.caption {
        if caption.lines.iter().any(|line| !line.trim().is_empty()) {
            (caption.lines.clone(), false)
        } else {
            (vec!["此刻无字幕".to_owned()], true)
        }
    } else {
        (vec!["此刻无字幕".to_owned()], true)
    };
    let size = if no_caption { 15.0 } else { 20.0 };
    let font = theme::ui(size);
    let max_width = screen.width() - 38.0;
    let color = if no_caption {
        Color32::from_rgba_unmultiplied(255, 233, 207, 158)
    } else {
        Color32::from_rgb(255, 244, 229)
    };
    let max_height = (visual.height() - 61.0).max(0.0);
    let galleys = fitted_sill_caption_galleys(
        painter, &lines, &font, size, color, max_width, max_height, no_caption,
    );
    let total = galleys.iter().map(|galley| galley.size().y).sum::<f32>()
        + SILL_CAPTION_GAP * galleys.len().saturating_sub(1) as f32;
    // Keep the block between the brand/top chrome and the progress track.
    let mut top = visual.bottom() - 19.0 - total;
    top = top.max(visual.top() + 42.0);
    for galley in galleys {
        let height = galley.size().y;
        // Two soft black passes approximate the old text-shadow closely
        // enough to keep white glyphs legible over bright cover art.
        painter.galley(
            Pos2::new(screen.center().x, top + 2.0),
            galley.clone(),
            Color32::from_rgba_unmultiplied(0, 0, 0, 170),
        );
        painter.galley(Pos2::new(screen.center().x, top), galley, color);
        top += height + SILL_CAPTION_GAP;
    }
}

fn paint_problem(painter: &egui::Painter, visual: Rect, message: &str) {
    let font = theme::ui(10.5);
    let max_width = visual.width() - 46.0;
    let mut job = LayoutJob::simple(message.to_owned(), font.clone(), Color32::WHITE, max_width);
    job.sections[0].format.line_height = Some(15.75);
    job.wrap.max_rows = 2;
    let galley = painter.layout_job(job);
    let height = galley.size().y.max(15.75) + 12.0;
    let rect = Rect::from_min_size(
        Pos2::new(visual.left() + 13.0, visual.bottom() - 11.0 - height),
        Vec2::new(visual.width() - 26.0, height),
    );
    painter.rect_filled(rect, 9.0, Color32::from_rgba_unmultiplied(36, 14, 21, 240));
    painter.rect_stroke(
        rect,
        9.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(238, 154, 136, 87)),
        StrokeKind::Inside,
    );
    let text_pos = Pos2::new(
        visual.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.with_clip_rect(rect.shrink(4.0)).galley(
        text_pos,
        galley,
        Color32::from_rgb(255, 224, 210),
    );
}

fn paint_vertical_gradient(painter: &egui::Painter, rect: Rect, stops: &[(f32, Color32)]) {
    if stops.is_empty() || rect.height() <= 0.0 {
        return;
    }
    let rows = (rect.height() / 2.0).ceil().max(1.0) as usize;
    for row in 0..rows {
        let t0 = row as f32 / rows as f32;
        let t1 = (row + 1) as f32 / rows as f32;
        let color = gradient_at(stops, (t0 + t1) * 0.5);
        let strip = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + rect.height() * t0),
            Pos2::new(rect.right(), rect.top() + rect.height() * t1 + 0.5),
        );
        painter.rect_filled(strip, CornerRadius::same(0), color);
    }
}

fn gradient_at(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for index in 1..stops.len() {
        let (end_t, end_color) = stops[index];
        if t <= end_t {
            let (start_t, start_color) = stops[index - 1];
            let f = if end_t > start_t {
                (t - start_t) / (end_t - start_t)
            } else {
                1.0
            };
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * f).round() as u8;
            return Color32::from_rgba_unmultiplied(
                mix(start_color.r(), end_color.r()),
                mix(start_color.g(), end_color.g()),
                mix(start_color.b(), end_color.b()),
                mix(start_color.a(), end_color.a()),
            );
        }
    }
    stops[stops.len() - 1].1
}

fn ellipsize(painter: &egui::Painter, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
        <= max_width
    {
        return text.to_owned();
    }
    let characters: Vec<char> = text.chars().collect();
    for take in (0..characters.len()).rev() {
        let mut candidate: String = characters.iter().take(take).collect();
        candidate.push('…');
        if painter
            .layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_width
        {
            return candidate;
        }
    }
    "…".to_owned()
}

fn control_rects(visual: Rect) -> [Rect; 4] {
    let widths = [36.0, 40.0, 36.0, 74.0];
    let gap = 8.0;
    let total = widths.iter().sum::<f32>() + gap * 3.0;
    let mut x = visual.center().x - total * 0.5;
    // `.sill-hover-controls` is inset in `.sill-visual`; its flex row is
    // centred above the 3 px progress track and the footer.
    let center_y = visual.center().y;
    let mut result = [Rect::NOTHING; 4];
    for (index, width) in widths.iter().enumerate() {
        let height = if index == 1 { 40.0 } else { 36.0 };
        result[index] = Rect::from_min_size(
            Pos2::new(x, center_y - height * 0.5),
            Vec2::new(*width, height),
        );
        x += width + gap;
    }
    result
}

pub(crate) fn format_time(milliseconds: u64) -> String {
    let total = milliseconds / 1000;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub(crate) fn progress_fraction(position_ms: u64, duration_ms: u64) -> f32 {
    (position_ms as f64 / duration_ms.max(1) as f64).clamp(0.0, 1.0) as f32
}

pub(crate) fn title_glyph(title: &str) -> char {
    let trimmed = title.trim();
    trimmed
        .chars()
        .find(|character| character.is_alphabetic())
        .or_else(|| trimmed.chars().next())
        .unwrap_or('幕')
}

/// Right-bottom placement in logical screen points. `monitor` is the full
/// monitor rectangle (not the work area): the old sill leaves 20 px to the
/// right edge and 68 px below, which clears a bottom taskbar.
fn sill_position_from(
    monitor: Option<Rect>,
    parent: Option<Rect>,
    monitor_size: Option<Vec2>,
) -> Pos2 {
    if let Some(bounds) = monitor {
        return Pos2::new(
            (bounds.right() - WIDTH - RIGHT_MARGIN).max(bounds.left()),
            (bounds.bottom() - HEIGHT - BOTTOM_MARGIN).max(bounds.top()),
        );
    }
    if let Some(parent) = parent {
        return Pos2::new(
            (parent.right() - WIDTH - RIGHT_MARGIN).max(parent.left()),
            (parent.bottom() - HEIGHT - BOTTOM_MARGIN).max(parent.top()),
        );
    }
    if let Some(size) = monitor_size {
        return Pos2::new(
            (size.x - WIDTH - RIGHT_MARGIN).max(0.0),
            (size.y - HEIGHT - BOTTOM_MARGIN).max(0.0),
        );
    }
    Pos2::new(160.0, 120.0)
}

fn sill_position(viewport: &ViewportInfo, monitor: Option<Rect>) -> Pos2 {
    sill_position_from(monitor, viewport.outer_rect, viewport.monitor_size)
}

#[cfg(windows)]
fn logical_monitor_rect(physical: [i32; 4], pixels_per_point: f32) -> Option<Rect> {
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return None;
    }
    let [left, top, right, bottom] = physical;
    if right <= left || bottom <= top {
        return None;
    }
    Some(Rect::from_min_max(
        Pos2::new(
            left as f32 / pixels_per_point,
            top as f32 / pixels_per_point,
        ),
        Pos2::new(
            right as f32 / pixels_per_point,
            bottom as f32 / pixels_per_point,
        ),
    ))
}

/// The target monitor in native Win32 pixels. The point comes from the root
/// viewport's logical rectangle, so multiply it back by the root's effective
/// pixels per point before asking Win32 which monitor it is on.
#[cfg(windows)]
fn monitor_physical_bounds_at(point: Pos2, pixels_per_point: f32) -> Option<[i32; 4]> {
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
    let full = info.rcMonitor;
    Some([full.left, full.top, full.right, full.bottom])
}

/// The fallback builder's full monitor rectangle in logical screen points.
/// Win32 reports native pixels, including negative coordinates for displays
/// left of the primary one.
#[cfg(windows)]
fn monitor_bounds_at(point: Pos2, pixels_per_point: f32) -> Option<Rect> {
    logical_monitor_rect(
        monitor_physical_bounds_at(point, pixels_per_point)?,
        pixels_per_point,
    )
}

#[cfg(not(windows))]
fn monitor_bounds_at(_point: Pos2, _pixels_per_point: f32) -> Option<Rect> {
    None
}

/// The builder's logical hint cannot override the DPI winit gives a new HWND.
/// Re-anchor the actual window with `SetWindowPos` in native pixels instead.
/// Size is left to winit's WM_DPICHANGED path: it preserves the logical
/// 390 x 310 size while converting the existing window to the target DPI.
/// The same pass re-checks after a later DPI/zoom change so a suggested rect
/// cannot silently move the sill away from the bottom-right anchor.
#[cfg(windows)]
fn apply_physical_position(state: &mut SillState, ui: &Ui) {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, IsWindow, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };

    let Some(mut target) = state.placement else {
        return;
    };
    if state.window_handle == 0 || unsafe { IsWindow(state.window_handle as HWND) } == 0 {
        state.window_handle = find_sill_window();
        state.region_pixels_per_point = 0.0;
    }
    if state.window_handle == 0 {
        return;
    }
    let hwnd = state.window_handle as HWND;
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return;
    }
    let actual_width = rect.right - rect.left;
    let actual_height = rect.bottom - rect.top;
    if !state.placement_settled {
        if actual_width == target.width && actual_height == target.height {
            state.placement_settled = true;
        }
    } else {
        let pixels_per_point = ui.ctx().pixels_per_point();
        let dpi = (pixels_per_point * 96.0).round();
        if pixels_per_point.is_finite() && (1.0..=u32::MAX as f32).contains(&dpi) {
            let dpi = dpi as u32;
            if dpi != target.dpi {
                if let Some(updated) = physical_sill_placement(target.monitor, dpi) {
                    state.placement = Some(updated);
                    target = updated;
                }
            }
        }
    }
    if rect.left != target.x || rect.top != target.y {
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                target.x,
                target.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

#[cfg(not(windows))]
fn apply_physical_position(_state: &mut SillState, _ui: &Ui) {}

#[cfg(windows)]
fn apply_round_region(state: &mut SillState, ui: &Ui, _painter: &egui::Painter, _screen: Rect) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
    let ppp = ui.ctx().pixels_per_point();
    if !ppp.is_finite() || ppp <= 0.0 {
        return;
    }
    if state.window_handle == 0 || unsafe { IsWindow(state.window_handle as HWND) } == 0 {
        state.window_handle = find_sill_window();
        state.region_pixels_per_point = 0.0;
    }
    if state.window_handle == 0 || (state.region_pixels_per_point - ppp).abs() < 0.001 {
        return;
    }
    let width = (WIDTH * ppp).round().max(1.0) as i32;
    let height = (HEIGHT * ppp).round().max(1.0) as i32;
    let diameter = (RADIUS * 2.0 * ppp).round().max(1.0) as i32;
    let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter) };
    if region.is_null() {
        return;
    }
    let result = unsafe { SetWindowRgn(state.window_handle as HWND, region, 1) };
    if result == 0 {
        unsafe {
            DeleteObject(region);
        }
    } else {
        state.region_pixels_per_point = ppp;
    }
}

#[cfg(not(windows))]
fn apply_round_region(_state: &mut SillState, _ui: &Ui, _painter: &egui::Painter, _screen: Rect) {}

/// Resolve only a window owned by this process. Another isolated instance
/// can show the same fixed sill title at the same time.
#[cfg(windows)]
fn find_sill_window() -> isize {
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn time_formatting_matches_the_old_js_floor_and_hour_rule() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(59_999), "0:59");
        assert_eq!(format_time(60_000), "1:00");
        assert_eq!(format_time(3_599_999), "59:59");
        assert_eq!(format_time(3_600_000), "1:00:00");
        assert_eq!(format_time(36_000_000), "10:00:00");
    }

    #[test]
    fn play_progress_clamps_and_never_divides_by_zero() {
        assert_eq!(progress_fraction(0, 0), 0.0);
        assert_eq!(progress_fraction(1, 0), 1.0);
        assert_eq!(progress_fraction(50, 100), 0.5);
        assert_eq!(progress_fraction(150, 100), 1.0);
    }

    #[test]
    fn title_glyph_prefers_a_letter_and_falls_back_to_first_character() {
        assert_eq!(title_glyph(""), '幕');
        assert_eq!(title_glyph("  春日   "), '春');
        assert_eq!(title_glyph("《夜曲》"), '夜');
        assert_eq!(title_glyph("1234"), '1');
    }

    #[test]
    fn sill_sits_at_the_bottom_right_with_the_legacy_margins() {
        let monitor = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0));
        assert_eq!(
            sill_position_from(Some(monitor), None, None),
            pos2(1510.0, 702.0)
        );
    }

    #[test]
    fn sill_clamps_to_a_small_monitor_instead_of_going_off_screen() {
        let monitor = Rect::from_min_max(pos2(0.0, 0.0), pos2(320.0, 280.0));
        assert_eq!(
            sill_position_from(Some(monitor), None, None),
            pos2(0.0, 0.0)
        );
    }

    #[test]
    fn sill_handles_negative_coordinates_on_a_left_secondary_monitor() {
        let monitor = Rect::from_min_max(pos2(-1920.0, 0.0), pos2(0.0, 1080.0));
        let position = sill_position_from(Some(monitor), None, None);
        assert_eq!(position, pos2(-410.0, 702.0));
        assert!(position.x >= monitor.left());
        assert!(position.x + WIDTH <= monitor.right());
        assert!(position.y + HEIGHT <= monitor.bottom());
    }

    #[test]
    fn physical_monitor_rectangles_convert_to_logical_points_at_high_dpi() {
        assert_eq!(
            logical_monitor_rect([0, 0, 3840, 2160], 2.0),
            Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0)))
        );
        assert_eq!(
            logical_monitor_rect([-2560, 0, 0, 1440], 1.25),
            Some(Rect::from_min_max(pos2(-2048.0, 0.0), pos2(0.0, 1152.0)))
        );
        assert_eq!(logical_monitor_rect([0, 0, 0, 0], 1.0), None);
        assert_eq!(logical_monitor_rect([0, 0, 1920, 1080], 0.0), None);
    }

    #[test]
    fn dpi_scaled_sill_keeps_the_same_logical_bottom_right_margin() {
        let monitor = logical_monitor_rect([0, 0, 3840, 2160], 2.0).unwrap();
        assert_eq!(
            sill_position_from(Some(monitor), None, None),
            pos2(1510.0, 702.0)
        );
    }

    #[test]
    fn placement_falls_back_to_parent_then_monitor_size_then_default() {
        let parent = Rect::from_min_max(pos2(100.0, 100.0), pos2(900.0, 700.0));
        assert_eq!(
            sill_position_from(None, Some(parent), None),
            pos2(490.0, 322.0)
        );
        assert_eq!(
            sill_position_from(None, None, Some(vec2(1920.0, 1080.0))),
            pos2(1510.0, 702.0)
        );
        assert_eq!(sill_position_from(None, None, None), pos2(160.0, 120.0));
    }

    #[test]
    fn control_row_is_centered_and_all_four_buttons_fit_inside_the_sill() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH, HEIGHT));
        let visual = Rect::from_min_max(
            screen.min,
            Pos2::new(screen.right(), screen.bottom() - BOTTOM_HEIGHT),
        );
        let controls = control_rects(visual);
        assert!(controls.iter().all(|rect| visual.contains_rect(*rect)));
        let total = controls[3].right() - controls[0].left();
        assert!((controls[0].left() - (visual.center().x - total * 0.5)).abs() < 0.01);
        assert!((controls[1].center().y - visual.center().y).abs() < 0.01);
        for pair in controls.windows(2) {
            assert!((pair[1].left() - pair[0].right() - 8.0).abs() < 0.01);
        }
        assert_eq!(controls[1].height(), 40.0);
        assert_eq!(controls[0].width(), 36.0);
        assert_eq!(controls[2].width(), 36.0);
        assert_eq!(controls[3].width(), 74.0);
    }

    #[test]
    fn gradients_interpolate_and_hold_the_edge_colors() {
        let stops = [
            (0.0, Color32::from_rgb(0, 10, 20)),
            (1.0, Color32::from_rgb(100, 110, 120)),
        ];
        assert_eq!(gradient_at(&stops, -1.0), stops[0].1);
        assert_eq!(gradient_at(&stops, 2.0), stops[1].1);
        assert_eq!(gradient_at(&stops, 0.5), Color32::from_rgb(50, 60, 70));
    }

    #[test]
    fn physical_placement_handles_a_higher_dpi_secondary_on_the_right() {
        // Primary 1920x1080 at 100%, secondary 1920x1080 at 150%. The target
        // monitor's physical coordinates are untouched by the primary's DPI.
        let placement = physical_sill_placement([1920, 0, 3840, 1080], 144).unwrap();
        assert_eq!(
            (placement.x, placement.y, placement.width, placement.height),
            (3225, 513, 585, 465)
        );
        assert_eq!(placement.x + placement.width + 30, 3840);
        assert_eq!(placement.y + placement.height + 102, 1080);
        assert_eq!(placement.monitor, [1920, 0, 3840, 1080]);
        assert_eq!(placement.dpi, 144);
    }

    #[test]
    fn physical_placement_handles_a_lower_dpi_secondary_on_the_right() {
        // Primary 2560x1440 at 150%, secondary 1920x1080 at 100%. Using the
        // primary's DPI for this target would put x at 6105, beyond 4480.
        let placement = physical_sill_placement([2560, 0, 4480, 1080], 96).unwrap();
        assert_eq!(
            (placement.x, placement.y, placement.width, placement.height),
            (4070, 702, 390, 310)
        );
        assert_eq!(placement.x + placement.width + 20, 4480);
        assert_eq!(placement.y + placement.height + 68, 1080);
    }

    #[test]
    fn physical_placement_keeps_negative_coordinates_inside_a_left_monitor() {
        let placement = physical_sill_placement([-2560, 0, 0, 1440], 144).unwrap();
        assert_eq!(
            (placement.x, placement.y, placement.width, placement.height),
            (-615, 873, 585, 465)
        );
        assert_eq!(placement.x + placement.width + 30, 0);
        assert_eq!(placement.y + placement.height + 102, 1440);
        assert!(placement.x >= -2560 && placement.x + placement.width <= 0);
        assert!(placement.y >= 0 && placement.y + placement.height <= 1440);
    }

    #[test]
    fn physical_placement_preserves_the_same_dpi_geometry() {
        let normal = physical_sill_placement([0, 0, 1920, 1080], 96).unwrap();
        assert_eq!(
            (normal.x, normal.y, normal.width, normal.height),
            (1510, 702, 390, 310)
        );
        let high_dpi = physical_sill_placement([0, 0, 3840, 2160], 192).unwrap();
        assert_eq!(
            (high_dpi.x, high_dpi.y, high_dpi.width, high_dpi.height),
            (3020, 1404, 780, 620)
        );
        // A small monitor still falls back to its top-left, never a negative
        // monitor-relative inset.
        let tiny = physical_sill_placement([0, 0, 320, 280], 96).unwrap();
        assert_eq!((tiny.x, tiny.y), (0, 0));
        assert!(physical_sill_placement([0, 0, 0, 1080], 96).is_none());
        assert!(physical_sill_placement([0, 0, 1920, 1080], 0).is_none());
    }

    /// Win32-only smoke fixture: it does not open a GUI event loop or the
    /// application. It verifies that a real (hidden) HWND accepts the native
    /// coordinates unchanged, including converting the logical size at its
    /// actual monitor DPI. A single-monitor CI desktop cannot exercise the
    /// mixed-DPI transition itself; the policy cases above do that arithmetic.
    #[cfg(windows)]
    #[test]
    fn win32_hidden_window_accepts_the_physical_placement() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::HiDpi::{
            GetDpiForWindow, SetThreadDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowRect, SetWindowPos, SWP_NOACTIVATE,
            SWP_NOZORDER, WS_POPUP,
        };

        let wide =
            |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
        let previous_awareness =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let class = wide("STATIC");
        let title = wide("muran physical placement fixture");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            eprintln!("skipped: this desktop session cannot create a hidden test window");
            if !previous_awareness.is_null() {
                unsafe { SetThreadDpiAwarenessContext(previous_awareness) };
            }
            return;
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        assert_ne!(
            unsafe {
                GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
            },
            0
        );
        let monitor = [
            info.rcMonitor.left,
            info.rcMonitor.top,
            info.rcMonitor.right,
            info.rcMonitor.bottom,
        ];
        let expected = physical_sill_placement(monitor, dpi).unwrap();
        assert_ne!(
            unsafe {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    expected.x,
                    expected.y,
                    expected.width,
                    expected.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            },
            0
        );
        let mut actual = RECT::default();
        assert_ne!(unsafe { GetWindowRect(hwnd, &mut actual) }, 0);
        assert_eq!(
            (
                actual.left,
                actual.top,
                actual.right - actual.left,
                actual.bottom - actual.top
            ),
            (expected.x, expected.y, expected.width, expected.height)
        );
        eprintln!(
            "Win32 fixture monitor={monitor:?} dpi={dpi} placement=({}, {}, {}x{})",
            expected.x, expected.y, expected.width, expected.height
        );
        unsafe {
            DestroyWindow(hwnd);
            if !previous_awareness.is_null() {
                SetThreadDpiAwarenessContext(previous_awareness);
            }
        }
    }

    fn sill_caption(lines: &[String], no_caption: bool) -> (Vec<Arc<egui::Galley>>, f32, f32) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, HEIGHT)));
        let mut result = None;
        let output = ctx.run_ui(input, |ui| {
            let visual = ui.max_rect();
            let size = if no_caption { 15.0 } else { 20.0 };
            let max_height = (visual.height() - 61.0).max(0.0);
            let galleys = fitted_sill_caption_galleys(
                ui.painter(),
                lines,
                &theme::ui(size),
                size,
                Color32::from_rgb(255, 244, 229),
                visual.width() - 38.0,
                max_height,
                no_caption,
            );
            let total = galleys.iter().map(|galley| galley.size().y).sum::<f32>()
                + SILL_CAPTION_GAP * galleys.len().saturating_sub(1) as f32;
            result = Some((galleys, total, max_height));
        });
        output.drop_without_applying_deltas();
        result.expect("one test frame")
    }

    #[test]
    fn a_long_single_sill_paragraph_keeps_its_beginning_and_the_omission_marker() {
        let long = format!("开头：{}", "这段字幕很长，需要折成好几行。".repeat(20));
        let lines = vec![long.clone()];
        let (galleys, total, max_height) = sill_caption(&lines, false);
        assert_eq!(galleys.len(), 2, "one partial paragraph plus the marker");
        assert_eq!(galleys[0].text(), long, "the beginning must not be clipped");
        assert!(
            galleys[0].elided,
            "the paragraph is cut short by its row cap"
        );
        assert_eq!(galleys[1].text(), SILL_CAPTION_MARKER);
        assert!(galleys[1].text().contains("字幕未完"));
        assert!(
            total <= max_height + 0.01,
            "the caption must stay in bounds"
        );
    }

    #[test]
    fn many_sill_paragraphs_keep_the_opening_lines_with_a_marker_instead_of_dropping_them() {
        let mut lines: Vec<String> = (0..3).map(|index| format!("开头第{index}句")).collect();
        lines.push(format!("中段：{}", "这一段很长，会被截断。".repeat(12)));
        lines.extend((5..10).map(|index| format!("后面的第{index}段")));
        let (galleys, total, max_height) = sill_caption(&lines, false);
        assert!(
            galleys.len() >= 4,
            "the opening paragraphs survive instead of being removed from the head"
        );
        for index in 0..3 {
            assert_eq!(
                galleys[index].text(),
                lines[index],
                "opening paragraph {index} must stay"
            );
        }
        assert!(galleys[3].text().starts_with("中段："));
        assert!(galleys[3].elided, "the long paragraph is cut with a marker");
        let last = galleys.last().unwrap();
        assert_eq!(last.text(), SILL_CAPTION_MARKER);
        assert!(
            galleys
                .iter()
                .all(|galley| !galley.text().contains("后面的第9段")),
            "paragraphs past the window are not silently half-drawn"
        );
        assert!(total <= max_height + 0.01);
    }

    #[test]
    fn a_short_sill_caption_is_unchanged_and_has_no_marker() {
        let lines = vec!["第一行".to_owned(), "第二行".to_owned()];
        let (galleys, total, max_height) = sill_caption(&lines, false);
        assert_eq!(galleys.len(), 2);
        assert_eq!(galleys[0].text(), "第一行");
        assert_eq!(galleys[1].text(), "第二行");
        assert!(galleys.iter().all(|galley| !galley.elided));
        assert!(
            galleys
                .iter()
                .all(|galley| galley.text() != SILL_CAPTION_MARKER),
            "no marker when nothing was omitted"
        );
        assert!(total <= max_height + 0.01);
    }

    #[test]
    fn more_than_six_sill_paragraphs_are_marked_as_incomplete() {
        let lines: Vec<String> = (0..8).map(|index| format!("第{index}句")).collect();
        let (galleys, total, max_height) = sill_caption(&lines, false);
        assert_eq!(galleys.len(), 7, "six paragraphs plus the omission marker");
        for index in 0..6 {
            assert_eq!(galleys[index].text(), lines[index]);
        }
        assert_eq!(galleys[6].text(), SILL_CAPTION_MARKER);
        assert!(
            galleys
                .iter()
                .all(|galley| !galley.text().contains("第7句")),
            "the seventh and eighth paragraphs are omitted with the marker"
        );
        assert!(total <= max_height + 0.01);
    }
}
