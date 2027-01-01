use crate::art::ArtStore;
use crate::backend::classical::ClassicalManager;
use crate::backend::model::{Caption, PlaybackView, SentenceLoopView, Snapshot, WorkView};
use crate::backend::runtime::Runtime;
use crate::backend::{app_data_directory, NativeEvents};
use crate::close_dialog::{self, CloseDialogAvailability, DialogDecision};
use crate::floating::FloatingOverlay;
use crate::gravity::{Gravity, LensFocus};
use crate::instance::ActivationWatch;
use crate::keymap::{self, InputMode, Shortcut, UiCommand};
use crate::motion::MotionWatcher;
use crate::music_shape::MusicShape;
use crate::pages::PagesState;
use crate::ripple_ui::RippleUi;
use crate::scrub::{self, ScrubState};
use crate::shortcuts_help::ShortcutsHelp;
use crate::sill::SillOverlay;
use crate::theme::{self, alpha};
use crate::update::{self, BannerAction, UpdateController};
use crate::widgets::{self, ButtonKind};
use crate::window_shell::{
    shutdown_problem_description, CloseChoice, CloseDialog, WindowMode, WindowShell,
};
use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
    ViewportId,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Every source that can ask MuranApp to leave. Only the successful updater
/// handoff may leave while `Phase::Installing` is active: NSIS is already
/// waiting for this PID. A tray Quit, the exit dialog, a capture-exit request
/// or an OS close request must not discard that handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitTrigger {
    TrayQuit,
    CloseDialogExit,
    CaptureExit,
    RootWindowClose,
    InstallerHandoff,
}

impl ExitTrigger {
    fn is_user_initiated(self) -> bool {
        !matches!(self, Self::InstallerHandoff)
    }
}

fn exit_permitted(
    trigger: ExitTrigger,
    installing: bool,
    exiting: bool,
    shutdown_called: bool,
) -> bool {
    !exiting && !shutdown_called && (!installing || !trigger.is_user_initiated())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitSaveOutcome {
    Saved,
    LoggedForHandoff,
    ReportedToUser,
}

/// Handles the preference-save result of an exit that is already underway.
/// All outcomes continue closing the app. Only an ordinary user exit announces
/// a save error; the installer handoff only logs it so no blocking dialog can
/// delay exiting while NSIS is waiting for `/WAITPID`.
fn handle_exit_save(
    save_result: Result<(), String>,
    trigger: ExitTrigger,
    report_error: &mut dyn FnMut(&str),
) -> ExitSaveOutcome {
    match save_result {
        Ok(()) => ExitSaveOutcome::Saved,
        Err(error) => {
            eprintln!(
                "[window-shell] preference save on quit: {}",
                crate::pages::scrub_internal_references(&error)
            );
            if trigger.is_user_initiated() {
                report_error(&error);
                ExitSaveOutcome::ReportedToUser
            } else {
                ExitSaveOutcome::LoggedForHandoff
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Room,
    Ripples,
    Scores,
    Inbox,
    Library,
    Tuner,
    Preferences,
}

struct Toast {
    text: String,
    until: Instant,
    warm: bool,
}

const ROOM_ART_TOP: f32 = 76.0;
const ROOM_ART_MAX_HEIGHT: f32 = 532.0;
const ROOM_ART_BOTTOM_CLEARANCE: f32 = 156.0;
/// The caption now lives under the artwork instead of covering its bottom.
/// Reserve a quiet band for one/two lines and the optional loop status.
const ROOM_CAPTION_BAND: f32 = 72.0;
const ROOM_CAPTION_TRANSPORT_GAP: f32 = 6.0;
/// The listening-room artwork card is always a 16:10 landscape rectangle.
/// Source illustrations are centre-cropped to fill it without distortion.
const ROOM_ART_ASPECT: f32 = 16.0 / 10.0;
const ROOM_ART_SHIFT: f32 = 12.0;
const ROOM_INFO_GAP: f32 = 28.0;
const ROOM_INFO_MARGIN: f32 = 24.0;
const ROOM_INFO_MIN_WIDTH: f32 = 196.0;
/// Page heading top used by every non-room page. The update banner occupies
/// the band above it; a visible banner pushes headings down by its own height
/// plus this gap while the content body keeps its normal position.
const PAGE_HEADER_TOP: f32 = 96.0;
const PAGE_BANNER_GAP: f32 = 8.0;
const CHROME_HEIGHT: f32 = 64.0;

/// Top edge of page headings once the update banner's band is accounted for.
/// Content bodies keep their existing top; only the heading row moves so the
/// banner can never paint over titles, search fields or the room's artwork.
fn page_header_y(banner_bottom: Option<f32>) -> f32 {
    banner_bottom.map_or(PAGE_HEADER_TOP, |bottom| bottom + PAGE_BANNER_GAP)
}
const CHROME_NAV_START_BIAS: f32 = 188.0;
const CHROME_NAV_MINIMUM_START: f32 = 190.0;
const CHROME_NAV_STRIDE: f32 = 42.0;
const CHROME_NAV_BUTTON_INSET: f32 = 3.0;
const CHROME_NAV_BUTTON_SIZE: Vec2 = Vec2::new(40.0, 36.0);
const CHROME_NAV_BUTTON_COUNT: usize = 9;
const CHROME_TITLEBAR_PADDING: f32 = 2.0;

/// Keep a stationary press eligible for release as a click regardless of how
/// long it is held. egui's 0.8 s default otherwise turns a slow press into a
/// drag before release, so a click-only button never fires even when no drag
/// zone overlaps it. Pointer travel beyond `max_click_dist` still cancels the
/// click and lets sliders and empty title-bar zones begin their drag.
fn configure_pointer_interaction(ctx: &egui::Context) {
    ctx.options_mut(|options| {
        options.input_options.max_click_duration = f64::INFINITY;
    });
}

fn chrome_nav_stride(width: f32) -> f32 {
    if width < 860.0 {
        32.0
    } else {
        CHROME_NAV_STRIDE
    }
}

fn chrome_nav_button_size(width: f32) -> Vec2 {
    if width < 860.0 {
        Vec2::new(30.0, 32.0)
    } else {
        CHROME_NAV_BUTTON_SIZE
    }
}

fn chrome_nav_inset(width: f32) -> f32 {
    if width < 860.0 {
        2.0
    } else {
        CHROME_NAV_BUTTON_INSET
    }
}

fn chrome_nav_start(width: f32) -> f32 {
    (width * 0.5 - CHROME_NAV_START_BIAS).max(CHROME_NAV_MINIMUM_START)
}

fn chrome_pin_rect(width: f32) -> Rect {
    Rect::from_center_size(Pos2::new(width - 212.0, 31.0), Vec2::new(38.0, 34.0))
}

fn chrome_update_rect(width: f32) -> Rect {
    Rect::from_center_size(Pos2::new(width - 170.0, 31.0), Vec2::new(36.0, 34.0))
}

/// Dragging belongs to empty title-bar space only. The title-bar widget is
/// registered before the navigation buttons, so an overlapping drag rectangle
/// wins their slow press and turns the whole window instead of changing page.
fn chrome_drag_zones(width: f32) -> Vec<Rect> {
    let nav_start = chrome_nav_start(width);
    let toolbar_right = nav_start
        + chrome_nav_inset(width)
        + (CHROME_NAV_BUTTON_COUNT - 1) as f32 * chrome_nav_stride(width)
        + chrome_nav_button_size(width).x;
    let pin_left = chrome_pin_rect(width).left();
    let left = Rect::from_min_max(
        Pos2::ZERO,
        Pos2::new(
            (nav_start - CHROME_TITLEBAR_PADDING).max(0.0),
            CHROME_HEIGHT,
        ),
    );
    let right_start = toolbar_right + CHROME_TITLEBAR_PADDING;
    let right_end = pin_left - CHROME_TITLEBAR_PADDING;
    let right = (right_end > right_start).then(|| {
        Rect::from_min_max(
            Pos2::new(right_start, 0.0),
            Pos2::new(right_end, CHROME_HEIGHT),
        )
    });
    let mut zones = vec![left];
    zones.extend(right);
    zones
}

#[derive(Clone, Copy)]
struct RoomStage {
    art: Rect,
    info_left: f32,
    info_right: f32,
}

/// The artwork is the room's main object, so give it the space below the
/// chrome and above the transport. It fits the supplied aspect inside that
/// band; the listening room always passes ROOM_ART_ASPECT (16:10). A quiet
/// strip below the sleeve is kept for the track caption, which never covers
/// the illustration. Caption actions live in the window chrome.
fn room_stage(rect: Rect, warning_height: f32, aspect: f32) -> RoomStage {
    room_stage_with_reserve(rect, warning_height, aspect, 0.0)
}

/// The listening-room geometry with an extra top reservation for overlays
/// drawn above the page (currently the update banner). `rect` itself is not
/// shifted: the helper already ignores its top edge and places the sleeve at
/// (`ROOM_ART_TOP` + reservations), so leaving the rect alone keeps captions
/// and transport geometry anchored to the same frame.
fn room_stage_with_reserve(
    rect: Rect,
    warning_height: f32,
    aspect: f32,
    top_reserve: f32,
) -> RoomStage {
    let warning_shift = if warning_height > 0.0 {
        warning_height + 8.0
    } else {
        0.0
    };
    let band_top = ROOM_ART_TOP + top_reserve.max(0.0) + warning_shift;
    let band_height =
        (rect.height() - ROOM_ART_BOTTOM_CLEARANCE - band_top - ROOM_CAPTION_BAND).max(1.0);
    let height_limit = band_height.min(ROOM_ART_MAX_HEIGHT);
    // On a narrow, tall window height alone would crowd the caption column.
    // Keep at least 196 pt beside the sleeve; if width limits the sleeve,
    // centre it in the otherwise unused vertical band.
    let width_limit = (rect.width()
        - 2.0 * (ROOM_INFO_MARGIN - ROOM_ART_SHIFT + ROOM_INFO_GAP + ROOM_INFO_MIN_WIDTH))
        .max(1.0);
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    // Fit the requested aspect inside the same available band instead of
    // always taking a square. A wide card may use the reserved width while
    // the caption column keeps at least ROOM_INFO_MIN_WIDTH. Tests exercise
    // extreme values against this geometry helper; the listening room itself
    // always supplies the fixed ROOM_ART_ASPECT.
    let (width, height) = if aspect >= width_limit / height_limit {
        (width_limit, width_limit / aspect)
    } else {
        (height_limit * aspect, height_limit)
    };
    // A small optical shift makes room for the artwork's caption column; the
    // cover and its text stay one centred composition rather than two rails.
    let art = Rect::from_center_size(
        Pos2::new(
            rect.width() * 0.5 - ROOM_ART_SHIFT,
            band_top + band_height * 0.5,
        ),
        Vec2::new(width, height),
    );
    let info_right = rect.width() - ROOM_INFO_MARGIN;
    let info_left = (art.right() + ROOM_INFO_GAP).min(info_right);
    RoomStage {
        art,
        info_left,
        info_right,
    }
}

/// UV rectangle for centre-covering an illustration of `aspect` on the fixed
/// 16:10 artwork card. The source keeps its proportions and is simply clipped
/// at opposite edges (top/bottom for tall or square art, left/right for wider
/// art) instead of being stretched to the card.
fn room_art_uv(aspect: f32) -> Rect {
    if !aspect.is_finite() || aspect <= 0.0 {
        return Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
    }
    if aspect > ROOM_ART_ASPECT {
        let visible = ROOM_ART_ASPECT / aspect;
        let side = (1.0 - visible) * 0.5;
        Rect::from_min_max(Pos2::new(side, 0.0), Pos2::new(1.0 - side, 1.0))
    } else {
        let visible = aspect / ROOM_ART_ASPECT;
        let side = (1.0 - visible) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, side), Pos2::new(1.0, 1.0 - side))
    }
}

/// Size the pointer lens in source-texture space so it covers the same
/// apparent fraction of the visible 16:10 card as the original uncropped lens.
fn room_art_radius_scale(aspect: f32) -> f32 {
    if !aspect.is_finite() || aspect <= 0.0 {
        return 1.0;
    }
    let uv = room_art_uv(aspect);
    let visible_short = (uv.width() * aspect).min(uv.height());
    (visible_short / aspect.min(1.0)).clamp(0.0, 1.0)
}

/// Gravity eases in visible-card coordinates. Convert its focus to the
/// original texture's UV space before the lens is applied; the display later
/// shows that same UV rectangle, so pointer and effect stay aligned.
fn room_lens_focus(focus: LensFocus, aspect: f32) -> LensFocus {
    let uv = room_art_uv(aspect);
    LensFocus {
        center: [
            uv.left() + focus.center[0] * uv.width(),
            uv.top() + focus.center[1] * uv.height(),
        ],
        strength: focus.strength,
        radius_scale: room_art_radius_scale(aspect),
    }
}

const ROOM_CAPTION_SIZES: [f32; 8] = [19.0, 18.0, 17.0, 16.0, 15.0, 14.0, 13.0, 12.0];
const ROOM_CAPTION_GAP: f32 = 5.0;

struct RoomCaptionLayout {
    galleys: Vec<std::sync::Arc<egui::Galley>>,
    height: f32,
}

fn layout_room_caption(
    painter: &egui::Painter,
    line: &str,
    font_size: f32,
    width: f32,
    max_rows: Option<usize>,
) -> std::sync::Arc<egui::Galley> {
    let mut job =
        egui::text::LayoutJob::simple(line.to_owned(), theme::ui(font_size), theme::PAPER, width);
    if let Some(rows) = max_rows {
        job.wrap.max_rows = rows;
    }
    painter.layout_job(job)
}

/// Keep the main-room caption inside the sleeve and shrink the whole stack
/// proportionally before resorting to an explicit omission marker. The old
/// code grew its translucent box upward without any bound and could cover the
/// whole artwork and reach the top chrome.
fn fitted_room_caption(
    painter: &egui::Painter,
    lines: &[String],
    width: f32,
    available: f32,
) -> RoomCaptionLayout {
    if lines.is_empty() {
        return RoomCaptionLayout {
            galleys: Vec::new(),
            height: 0.0,
        };
    }
    let available = available.max(1.0);
    let height_of = |galleys: &[std::sync::Arc<egui::Galley>]| {
        galleys.iter().map(|galley| galley.size().y).sum::<f32>()
            + ROOM_CAPTION_GAP * galleys.len().saturating_sub(1) as f32
    };
    for font_size in ROOM_CAPTION_SIZES {
        let galleys: Vec<_> = lines
            .iter()
            .map(|line| layout_room_caption(painter, line, font_size, width, None))
            .collect();
        let height = height_of(&galleys);
        if height <= available {
            return RoomCaptionLayout { galleys, height };
        }
    }

    let font_size = *ROOM_CAPTION_SIZES
        .last()
        .expect("room caption sizes are nonempty");
    let all: Vec<_> = lines
        .iter()
        .map(|line| layout_room_caption(painter, line, font_size, width, None))
        .collect();
    let marker_template =
        layout_room_caption(painter, "… 还有未显示的字幕", font_size, width, None);
    let marker_room = ROOM_CAPTION_GAP + marker_template.size().y;
    let mut galleys = Vec::new();
    let mut height = 0.0;
    for galley in all {
        let next = height
            + if galleys.is_empty() {
                0.0
            } else {
                ROOM_CAPTION_GAP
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
        let room = (available - marker_room).max(1.0);
        let rows = (room / (font_size * 1.6)).floor().max(1.0) as usize;
        let first = layout_room_caption(painter, &lines[0], font_size, width, Some(rows));
        if first.size().y + marker_room <= available {
            height = first.size().y;
            galleys.push(first);
            partial_paragraph = true;
        }
    }
    let omitted = lines.len().saturating_sub(galleys.len());
    let marker_text = if partial_paragraph {
        "… 后续字幕未显示完".to_owned()
    } else if omitted == 1 {
        "… 还有 1 段未显示".to_owned()
    } else {
        format!("… 还有 {omitted} 段未显示")
    };
    let marker = layout_room_caption(painter, &marker_text, font_size, width, None);
    height += if galleys.is_empty() {
        0.0
    } else {
        ROOM_CAPTION_GAP
    } + marker.size().y;
    galleys.push(marker);
    RoomCaptionLayout { galleys, height }
}

const ROOM_CAPTION_LOOP_FONT_SIZE: f32 = 11.0;
const ROOM_CAPTION_LOOP_GAP: f32 = 8.0;
const ROOM_CAPTION_LOOP_HINT_START: &str = "点击循环这一句";
const ROOM_CAPTION_LOOP_HINT_STOP: &str = "这一句正在循环，点击取消循环";

const ROOM_FEEDBACK_EDGE_GAP: f32 = 24.0;
const ROOM_FEEDBACK_CAPTION_GAP: f32 = 12.0;
const ROOM_FEEDBACK_INFO_GAP: f32 = 12.0;
const ROOM_FEEDBACK_TEXT_PADDING_X: f32 = 18.0;
const ROOM_FEEDBACK_TEXT_PADDING_Y: f32 = 14.0;
const ROOM_FEEDBACK_HEADING_GAP: f32 = 4.0;
const ROOM_FEEDBACK_ACTIONS_GAP: f32 = 12.0;
const ROOM_FEEDBACK_BUTTON_SIZE: Vec2 = Vec2::new(94.0, 34.0);
// egui expands pointer hit-tests by its 5 pt interaction radius. A 12 pt gap
// keeps the two real hit regions disjoint even after that expansion.
const ROOM_FEEDBACK_BUTTON_GAP: f32 = 12.0;
// Keep the floating feedback clear of the timeline (top edge at h - 130).
const ROOM_FEEDBACK_TRANSPORT_GAP: f32 = 16.0;
const ROOM_FEEDBACK_ERROR_HEADING: &str = "这一首没有播放出来";
const ROOM_FEEDBACK_RECOVERING_HEADING: &str = "声音暂歇，正在等音频设备回来";
const ROOM_FEEDBACK_RECOVERING_MESSAGE: &str =
    "接回耳机或扬声器，或切回可用的播放设备后，会从这个位置自动继续。";
const ROOM_FEEDBACK_RETRY_LABEL: &str = "再试一次";
const ROOM_FEEDBACK_CHOOSE_LABEL: &str = "换一首";

/// The old playback surface showed at most one of these two states. An error
/// wins over recovery; recovery only appears for a playing track with a real
/// destination. `audio_recovering` is already gated by play intent in the
/// backend, and checking the public view too keeps paused, empty and future
/// loading states from showing a stale promise.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RoomPlaybackFeedback {
    Error(String),
    Recovering,
}

impl RoomPlaybackFeedback {
    fn heading(&self) -> &'static str {
        match self {
            Self::Error(_) => ROOM_FEEDBACK_ERROR_HEADING,
            Self::Recovering => ROOM_FEEDBACK_RECOVERING_HEADING,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Error(message) => message,
            Self::Recovering => ROOM_FEEDBACK_RECOVERING_MESSAGE,
        }
    }

    fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }
}

fn room_playback_feedback(playback: &PlaybackView) -> Option<RoomPlaybackFeedback> {
    if let Some(error) = playback.error.as_deref() {
        return Some(RoomPlaybackFeedback::Error(
            crate::pages::scrub_internal_references(error),
        ));
    }
    if playback.audio_recovering
        && playback.phase == "playing"
        && playback.playing
        && playback.track_id.is_some()
    {
        return Some(RoomPlaybackFeedback::Recovering);
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoomPlaybackAction {
    Retry,
    ChooseAnother,
}

struct RoomFeedbackLayout {
    error: bool,
    panel: Rect,
    heading: Arc<egui::Galley>,
    message: Arc<egui::Galley>,
    retry: Option<Rect>,
    choose: Option<Rect>,
}

fn room_feedback_text(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    max_rows: Option<usize>,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.break_anywhere = true;
    if let Some(rows) = max_rows {
        job.wrap.max_rows = rows;
    }
    painter.layout_job(job)
}

/// Lay out the error card / recovery notice at the foot of the sleeve. Its
/// width follows the sleeve but never reaches the caption column, and it
/// stays above the timeline. The bottom is anchored to the transport clearance
/// rather than the sleeve bottom: a fixed 16:10 card is shorter at the minimum
/// window, and anchoring to its bottom would push the notice into the caption
/// area. Error copy that cannot fit is capped with egui's ellipsis instead of
/// covering the controls.
fn room_feedback_layout(
    painter: &egui::Painter,
    room: Rect,
    art: Rect,
    playback: &PlaybackView,
    top_limit: f32,
) -> Option<RoomFeedbackLayout> {
    let feedback = room_playback_feedback(playback)?;
    let error = feedback.is_error();
    let heading_size = if error { 13.0 } else { 12.5 };
    let left_limit = room.left() + ROOM_FEEDBACK_EDGE_GAP;
    let right_limit = (art.right() + ROOM_INFO_GAP - ROOM_FEEDBACK_INFO_GAP)
        .min(room.right() - ROOM_FEEDBACK_EDGE_GAP);
    let width = (art.width() - 2.0 * ROOM_FEEDBACK_CAPTION_GAP)
        .max(360.0)
        .min((right_limit - left_limit).max(1.0));
    let left =
        (art.center().x - width * 0.5).clamp(left_limit, (right_limit - width).max(left_limit));
    let text_width = (width - 2.0 * ROOM_FEEDBACK_TEXT_PADDING_X).max(1.0);
    let heading = room_feedback_text(
        painter,
        feedback.heading(),
        theme::ui(heading_size),
        Color32::from_rgb(255, 233, 223),
        text_width,
        None,
    );
    let action_height = if error {
        ROOM_FEEDBACK_ACTIONS_GAP + ROOM_FEEDBACK_BUTTON_SIZE.y
    } else {
        0.0
    };
    let fixed_height = 2.0 * ROOM_FEEDBACK_TEXT_PADDING_Y
        + heading.size().y
        + ROOM_FEEDBACK_HEADING_GAP
        + action_height;
    let bottom = room.bottom() - 130.0 - ROOM_FEEDBACK_TRANSPORT_GAP;
    let available_message = (bottom - top_limit - fixed_height).max(1.0);
    let mut message = room_feedback_text(
        painter,
        feedback.message(),
        theme::ui(11.5),
        Color32::from_rgba_unmultiplied(249, 217, 204, 166),
        text_width,
        None,
    );
    if message.size().y > available_message + 0.01 {
        let mut rows = (available_message / (11.5 * 1.45)).floor().max(1.0) as usize;
        loop {
            let capped = room_feedback_text(
                painter,
                feedback.message(),
                theme::ui(11.5),
                Color32::from_rgba_unmultiplied(249, 217, 204, 166),
                text_width,
                Some(rows),
            );
            if capped.size().y <= available_message + 0.01 || rows == 1 {
                message = capped;
                break;
            }
            rows -= 1;
        }
    }
    let panel_height = fixed_height + message.size().y;
    let panel = Rect::from_min_max(
        Pos2::new(left, bottom - panel_height),
        Pos2::new(left + width, bottom),
    );
    let (retry, choose) = if error {
        let actions_y = panel.bottom() - ROOM_FEEDBACK_TEXT_PADDING_Y - ROOM_FEEDBACK_BUTTON_SIZE.y;
        let choose = Rect::from_min_size(
            Pos2::new(
                panel.right() - ROOM_FEEDBACK_TEXT_PADDING_X - ROOM_FEEDBACK_BUTTON_SIZE.x,
                actions_y,
            ),
            ROOM_FEEDBACK_BUTTON_SIZE,
        );
        let retry = Rect::from_min_size(
            Pos2::new(
                choose.left() - ROOM_FEEDBACK_BUTTON_GAP - ROOM_FEEDBACK_BUTTON_SIZE.x,
                actions_y,
            ),
            ROOM_FEEDBACK_BUTTON_SIZE,
        );
        (Some(retry), Some(choose))
    } else {
        (None, None)
    };
    Some(RoomFeedbackLayout {
        error,
        panel,
        heading,
        message,
        retry,
        choose,
    })
}

/// Draw the playback feedback and return a user action without touching the
/// app or the runtime. The caller routes the action through the existing
/// runtime entry points; a painted/disabled-looking button is never enough.
fn draw_room_feedback(ui: &mut Ui, layout: &RoomFeedbackLayout) -> Option<RoomPlaybackAction> {
    let painter = ui.painter().clone();
    let (background, border) = if layout.error {
        (
            Color32::from_rgba_unmultiplied(38, 18, 25, 242),
            Color32::from_rgba_unmultiplied(235, 162, 142, 77),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(38, 18, 25, 237),
            Color32::from_rgba_unmultiplied(235, 162, 142, 61),
        )
    };
    theme::shadow(&painter, layout.panel, 15.0, 22.0, 0.38);
    painter.rect_filled(layout.panel, 15.0, background);
    painter.rect_stroke(
        layout.panel,
        15.0,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let text_left = layout.panel.left() + ROOM_FEEDBACK_TEXT_PADDING_X;
    let mut y = layout.panel.top() + ROOM_FEEDBACK_TEXT_PADDING_Y;
    painter.galley(
        Pos2::new(text_left, y),
        layout.heading.clone(),
        Color32::from_rgb(255, 233, 223),
    );
    y += layout.heading.size().y + ROOM_FEEDBACK_HEADING_GAP;
    painter.galley(
        Pos2::new(text_left, y),
        layout.message.clone(),
        Color32::from_rgba_unmultiplied(249, 217, 204, 166),
    );
    let mut action = None;
    if let Some(retry) = layout.retry {
        if widgets::button(
            ui,
            retry,
            "playback-error-retry",
            ROOM_FEEDBACK_RETRY_LABEL,
            ButtonKind::Primary,
            true,
        )
        .clicked()
        {
            action = Some(RoomPlaybackAction::Retry);
        }
    }
    if let Some(choose) = layout.choose {
        if widgets::button(
            ui,
            choose,
            "playback-error-another",
            ROOM_FEEDBACK_CHOOSE_LABEL,
            ButtonKind::Ghost,
            true,
        )
        .clicked()
        {
            action = Some(RoomPlaybackAction::ChooseAnother);
        }
    }
    action
}

const WELCOME_CHOOSE_LABEL: &str = "选择文件夹";
const WELCOME_CHOOSE_ANOTHER_LABEL: &str = "选择另一个文件夹";
const WELCOME_RETRY_LABEL: &str = "再试一次";
const WELCOME_FAILURE_EMPTY_HEADING: &str = "已选的文件夹里现在没有可播放的音频";
const WELCOME_EMPTY_RESCAN_NOTICE: &str = "重新扫描完成，这里还没有可播放的音频。";
const WELCOME_FAILURE_FOLDER_HEADING: &str = "上次的文件夹现在打不开";
const WELCOME_FAILURE_CHOICE_HEADING: &str = "这次没能选择聆听文件夹";
const WELCOME_ACTIONS_TOP: f32 = 158.0;
const WELCOME_FAILURE_TOP: f32 = 164.0;
const WELCOME_FAILURE_ACTIONS_GAP: f32 = 16.0;
const WELCOME_FAILURE_PADDING_X: f32 = 16.0;
const WELCOME_FAILURE_PADDING_Y: f32 = 12.0;
const WELCOME_FAILURE_HEADING_GAP: f32 = 4.0;
const WELCOME_FAILURE_RETRY_GAP: f32 = 10.0;
const WELCOME_FAILURE_RETRY_SIZE: Vec2 = Vec2::new(92.0, 32.0);
const WELCOME_FAILURE_VIGNETTE_GAP: f32 = 28.0;
const WELCOME_FAILURE_EDGE_GAP: f32 = 20.0;
const WELCOME_CHOOSE_SIZE: Vec2 = Vec2::new(182.0, 38.0);
const WELCOME_SCORES_OFFSET: f32 = 196.0;
const WELCOME_SCORES_SIZE: Vec2 = Vec2::new(142.0, 38.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WelcomeFailureKind {
    /// A folder the shared runtime tried to open, shown as
    /// "上次的文件夹现在打不开：{PlaybackView::error}".
    Folder,
    /// A refusal before any folder was opened, for example the incoming-transfer
    /// guard. It must not claim the folder itself could not be opened.
    Choice,
    /// A saved folder opened fine but currently contains no playable audio.
    /// This is a calm state, not an error, yet it must not look like "no
    /// folder has ever been chosen".
    EmptyRoot,
}

/// The failure block on the welcome page. The message is always the runtime's
/// existing Chinese error, kept verbatim apart from internal references.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WelcomeFailure {
    kind: WelcomeFailureKind,
    message: String,
}

impl WelcomeFailure {
    fn folder(message: &str) -> Self {
        Self {
            kind: WelcomeFailureKind::Folder,
            message: crate::pages::scrub_internal_references(message),
        }
    }

    fn choice(message: &str) -> Self {
        Self {
            kind: WelcomeFailureKind::Choice,
            message: crate::pages::scrub_internal_references(message),
        }
    }

    fn empty_root() -> Self {
        Self {
            kind: WelcomeFailureKind::EmptyRoot,
            message: "重新扫描、选择另一个文件夹，或先浏览开放古典都可以。".to_owned(),
        }
    }

    fn heading(&self) -> &'static str {
        match self.kind {
            WelcomeFailureKind::Folder => WELCOME_FAILURE_FOLDER_HEADING,
            WelcomeFailureKind::Choice => WELCOME_FAILURE_CHOICE_HEADING,
            WelcomeFailureKind::EmptyRoot => WELCOME_FAILURE_EMPTY_HEADING,
        }
    }
}

/// Whether the welcome page should show the calm "the saved folder is now
/// empty" block. It only applies when a folder is actually remembered, there
/// is no library with playable works (no library at all, or an empty one),
/// and the runtime is not already reporting a playback error.
fn calm_empty_root_is_welcome(
    root: Option<&str>,
    library_has_works: Option<bool>,
    playback_error: Option<&str>,
) -> bool {
    root.is_some() && !library_has_works.unwrap_or(false) && playback_error.is_none()
}

/// "Retry" on the calm saved-empty page rescans the same folder. The runtime
/// reports that it still has no playable audio as an error, just like choosing
/// an empty folder for the first time. Only the first case must stay in the
/// calm empty state; an explicit empty-folder choice still gets its error.
fn retry_empty_root_stays_calm(was_calm_empty: bool, message: &str) -> bool {
    was_calm_empty && message == crate::backend::library::NO_AUDIO_MESSAGE
}

/// The welcome page's only local recovery memory. Folder-open errors already
/// live in `PlaybackView::error`; this holds a chooser refusal that did not
/// reach that field yet (and follows the old page's retry/cancel semantics).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WelcomeRecovery {
    local: Option<WelcomeFailure>,
}

impl WelcomeRecovery {
    /// The block to paint. While the runtime snapshot carries a folder error
    /// it is the source; a local refusal (for example the incoming-transfer
    /// guard) fills in when the snapshot has no error to show.
    fn failure(&self, playback_error: Option<&str>) -> Option<WelcomeFailure> {
        playback_error
            .map(WelcomeFailure::folder)
            .or_else(|| self.local.clone())
    }

    /// The chooser returned Err. `playback_error` comes from the refreshed
    /// snapshot: when it matches, the runtime already carries the reason and
    /// the snapshot owns the block.
    fn choose_failed(&mut self, message: &str, playback_error: Option<&str>) {
        self.local = if playback_error == Some(message) {
            None
        } else {
            Some(WelcomeFailure::choice(message))
        };
    }

    /// The chooser returned Ok. `resolved` is whether that snapshot carries
    /// a new outcome: a library, an error, or a changed root. Ok without any
    /// of those is the dialog's cancel path: no failure is added or cleared,
    /// as in the earlier welcome page.
    fn chosen(&mut self, resolved: bool) {
        if resolved {
            self.local = None;
        }
    }

    /// A retry returned Ok. A library or a fresh snapshot error replaces any
    /// local reason; a local folder error is also resolved by an Ok answer.
    /// A chooser refusal is kept when the retry produced no new outcome (for
    /// example rescanning with no saved folder cannot clear the transfer
    /// guard): Ok alone is not that refusal's success.
    fn retried(&mut self, has_library: bool, has_playback_error: bool) {
        let folder_error = self
            .local
            .as_ref()
            .is_some_and(|failure| failure.kind == WelcomeFailureKind::Folder);
        if has_library || has_playback_error || folder_error {
            self.local = None;
        }
    }

    /// A retry returned Err. On the welcome page the refreshed snapshot
    /// normally carries the same message; a read race can still be local.
    fn retry_failed(&mut self, message: &str, playback_error: Option<&str>) {
        self.local = if playback_error == Some(message) {
            None
        } else {
            Some(WelcomeFailure::folder(message))
        };
    }

    /// A library became available (a chosen folder or a received album), so
    /// the old welcome failure no longer applies.
    fn library_present(&mut self) {
        self.local = None;
    }
}

/// Whether an `Ok` chooser snapshot carries a new result. Cancel returns the
/// unchanged snapshot: same root, no library, no error. The runtime also
/// answers Ok when a chosen root is calmly empty or another scan won a race;
/// those still change the root or the error and must replace an old refusal.
fn chosen_snapshot_resolves(previous_root: Option<&str>, next: &Snapshot) -> bool {
    next.root.as_deref() != previous_root || next.library.is_some() || next.playback.error.is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WelcomeAction {
    Choose,
    Scores,
    Retry,
}

struct WelcomeLayout {
    top: f32,
    recovery: Option<WelcomeRecoveryLayout>,
    choose: Rect,
    scores: Rect,
}

struct WelcomeRecoveryLayout {
    panel: Rect,
    heading: Arc<egui::Galley>,
    message: Arc<egui::Galley>,
    retry: Rect,
}

fn welcome_vignette_panel(rect: Rect) -> Rect {
    let center = Pos2::new(rect.width() * 0.73, rect.height() * 0.44);
    Rect::from_center_size(center, Vec2::splat((rect.height() * 0.53).min(395.0)))
}

/// Lay out the welcome page's text and its real controls. Without a failure
/// every coordinate is the original welcome page. With one, the failure block
/// takes the slot above the actions and both actions move down.
fn welcome_layout(
    painter: &egui::Painter,
    rect: Rect,
    warning_height: f32,
    failure: Option<&WelcomeFailure>,
    header_y: f32,
    warning_top: f32,
) -> WelcomeLayout {
    let (w, h) = (rect.width(), rect.height());
    let left = (w * 0.10).max(62.0);
    let top = (((h - 64.0) * 0.5) - 102.0)
        .max(105.0)
        .max(header_y)
        .max(warning_top + warning_height + 12.0);
    let mut actions_top = top + WELCOME_ACTIONS_TOP;
    let recovery = failure.map(|failure| {
        // Stop before the brand vignette on the right. At the supported
        // 860-wide window this keeps the copy clear of the illustration.
        let vignette = welcome_vignette_panel(rect);
        let width = (w * 0.41)
            .clamp(300.0, 560.0)
            .min((vignette.left() - WELCOME_FAILURE_VIGNETTE_GAP - left).max(260.0));
        let text_width = (width - 2.0 * WELCOME_FAILURE_PADDING_X).max(1.0);
        let heading = room_feedback_text(
            painter,
            failure.heading(),
            theme::ui(13.5),
            Color32::from_rgb(255, 233, 223),
            text_width,
            None,
        );
        let fixed_height = 2.0 * WELCOME_FAILURE_PADDING_Y
            + heading.size().y
            + WELCOME_FAILURE_HEADING_GAP
            + WELCOME_FAILURE_RETRY_GAP
            + WELCOME_FAILURE_RETRY_SIZE.y;
        let panel_top = top + WELCOME_FAILURE_TOP;
        // Keep the choose button below the panel inside the window too. Only
        // an unusually long OS message reaches this cap; the normal runtime
        // copy ("这个文件夹现在不可用" etc.) is never elided.
        let bottom_limit =
            h - WELCOME_FAILURE_EDGE_GAP - WELCOME_CHOOSE_SIZE.y - WELCOME_FAILURE_ACTIONS_GAP;
        let available_message = (bottom_limit - panel_top - fixed_height).max(1.0);
        let message_color = Color32::from_rgba_unmultiplied(249, 217, 204, 200);
        let mut message = room_feedback_text(
            painter,
            &failure.message,
            theme::ui(12.0),
            message_color,
            text_width,
            None,
        );
        if message.size().y > available_message + 0.01 {
            let mut rows = (available_message / (12.0 * 1.45)).floor().max(1.0) as usize;
            loop {
                let capped = room_feedback_text(
                    painter,
                    &failure.message,
                    theme::ui(12.0),
                    message_color,
                    text_width,
                    Some(rows),
                );
                if capped.size().y <= available_message + 0.01 || rows == 1 {
                    message = capped;
                    break;
                }
                rows -= 1;
            }
        }
        let panel_height = fixed_height + message.size().y;
        let panel = Rect::from_min_size(Pos2::new(left, panel_top), Vec2::new(width, panel_height));
        let retry = Rect::from_min_size(
            Pos2::new(
                panel.left() + WELCOME_FAILURE_PADDING_X,
                panel.bottom() - WELCOME_FAILURE_PADDING_Y - WELCOME_FAILURE_RETRY_SIZE.y,
            ),
            WELCOME_FAILURE_RETRY_SIZE,
        );
        actions_top = panel.bottom() + WELCOME_FAILURE_ACTIONS_GAP;
        WelcomeRecoveryLayout {
            panel,
            heading,
            message,
            retry,
        }
    });
    let choose = Rect::from_min_size(Pos2::new(left, actions_top), WELCOME_CHOOSE_SIZE);
    let scores = Rect::from_min_size(
        Pos2::new(left + WELCOME_SCORES_OFFSET, actions_top),
        WELCOME_SCORES_SIZE,
    );
    WelcomeLayout {
        top,
        recovery,
        choose,
        scores,
    }
}

/// Paint the welcome recovery block and the two actions, returning a real
/// user action. The caller routes it through the existing runtime entry
/// points; no control here is decorative.
fn draw_welcome_interactions(ui: &mut Ui, layout: &WelcomeLayout) -> Option<WelcomeAction> {
    let mut action = None;
    if let Some(recovery) = &layout.recovery {
        let painter = ui.painter().clone();
        theme::shadow(&painter, recovery.panel, 12.0, 16.0, 0.24);
        painter.rect_filled(
            recovery.panel,
            12.0,
            Color32::from_rgba_unmultiplied(38, 18, 25, 242),
        );
        painter.rect_stroke(
            recovery.panel,
            12.0,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(235, 162, 142, 77)),
            StrokeKind::Inside,
        );
        let text_left = recovery.panel.left() + WELCOME_FAILURE_PADDING_X;
        let mut y = recovery.panel.top() + WELCOME_FAILURE_PADDING_Y;
        painter.galley(
            Pos2::new(text_left, y),
            recovery.heading.clone(),
            Color32::from_rgb(255, 233, 223),
        );
        y += recovery.heading.size().y + WELCOME_FAILURE_HEADING_GAP;
        painter.galley(
            Pos2::new(text_left, y),
            recovery.message.clone(),
            Color32::from_rgba_unmultiplied(249, 217, 204, 200),
        );
        if widgets::button(
            ui,
            recovery.retry,
            "welcome-error-retry",
            WELCOME_RETRY_LABEL,
            ButtonKind::Ghost,
            true,
        )
        .clicked()
        {
            action = Some(WelcomeAction::Retry);
        }
    }
    let choose_label = if layout.recovery.is_some() {
        WELCOME_CHOOSE_ANOTHER_LABEL
    } else {
        WELCOME_CHOOSE_LABEL
    };
    if widgets::button(
        ui,
        layout.choose,
        "welcome-choose",
        choose_label,
        ButtonKind::Primary,
        true,
    )
    .clicked()
    {
        action = Some(WelcomeAction::Choose);
    }
    if widgets::button(
        ui,
        layout.scores,
        "welcome-scores",
        "浏览开放古典",
        ButtonKind::Ghost,
        true,
    )
    .clicked()
    {
        action = Some(WelcomeAction::Scores);
    }
    action
}

fn room_caption_loop_text(loop_state: &SentenceLoopView) -> Option<String> {
    if !loop_state.active {
        return None;
    }
    if loop_state.waiting {
        Some(format!(
            "第 {} / {} 遍 · 停顿 {:.1} 秒",
            loop_state.pass,
            loop_state.repeats,
            loop_state.waiting_ms as f64 / 1000.0
        ))
    } else {
        Some(format!(
            "一句之间 · 第 {} / {} 遍",
            loop_state.pass, loop_state.repeats
        ))
    }
}

struct RoomCaptionBlock {
    box_rect: Rect,
    text: RoomCaptionLayout,
    loop_galley: Option<Arc<egui::Galley>>,
    loop_pill: Option<Rect>,
}

const ROOM_CAPTION_ART_GAP: f32 = 12.0;
const ROOM_CAPTION_PAD_Y: f32 = 4.0;

/// Lay the subtitle below the artwork, in the reserved quiet strip. The
/// returned box is only a transparent text hit area; no dark panel is painted
/// behind the caption. Long stacks shrink or show an explicit omission marker
/// so they can never run into the timeline or the error notice.
fn room_caption_block(
    painter: &egui::Painter,
    art: Rect,
    caption: &Caption,
    loop_state: &SentenceLoopView,
    max_bottom: f32,
) -> Option<RoomCaptionBlock> {
    if caption.lines.is_empty() {
        return None;
    }
    let width = (art.width() + 96.0).clamp(360.0, 860.0);
    let box_left = art.center().x - width * 0.5;
    let box_right = art.center().x + width * 0.5;
    let top = art.bottom() + ROOM_CAPTION_ART_GAP;
    if max_bottom <= top {
        return None;
    }
    let loop_galley = room_caption_loop_text(loop_state)
        .map(|text| layout_room_caption(painter, &text, ROOM_CAPTION_LOOP_FONT_SIZE, width, None));
    let loop_extra = loop_galley
        .as_ref()
        .map_or(0.0, |galley| ROOM_CAPTION_LOOP_GAP + galley.size().y);
    let available = max_bottom - top - ROOM_CAPTION_PAD_Y * 2.0 - loop_extra;
    let smallest = ROOM_CAPTION_SIZES.last().copied().unwrap_or(12.0);
    if available < smallest * 1.25 {
        return None;
    }
    let text = fitted_room_caption(painter, &caption.lines, width, available);
    let content_h = text.height + loop_extra;
    let bottom = top + ROOM_CAPTION_PAD_Y * 2.0 + content_h;
    let box_rect = Rect::from_min_max(Pos2::new(box_left, top), Pos2::new(box_right, bottom));
    let loop_pill = loop_galley.as_ref().map(|galley| {
        let text_top = box_rect.top() + ROOM_CAPTION_PAD_Y + text.height + ROOM_CAPTION_LOOP_GAP;
        Rect::from_center_size(
            Pos2::new(box_rect.center().x, text_top + galley.size().y * 0.5),
            Vec2::new(galley.size().x + 18.0, galley.size().y + 6.0),
        )
    });
    Some(RoomCaptionBlock {
        box_rect,
        text,
        loop_galley,
        loop_pill,
    })
}

fn draw_room_caption(ui: &mut Ui, block: &RoomCaptionBlock, loop_active: bool) -> egui::Response {
    let response = ui.interact(
        block.box_rect,
        ui.scope_id().with("room-caption-loop"),
        Sense::click(),
    );
    let hovered = response.hovered();
    let painter = ui.painter();
    // The underline/outline is the only feedback around the caption. There is
    // deliberately no filled dark box behind the words.
    if hovered || loop_active {
        painter.rect_stroke(
            block.box_rect.expand(2.0),
            9.0,
            Stroke::new(
                1.0,
                alpha(theme::COPPER_BRIGHT, if hovered { 0.24 } else { 0.14 }),
            ),
            StrokeKind::Inside,
        );
    }
    let mut y = block.box_rect.top() + ROOM_CAPTION_PAD_Y;
    for galley in &block.text.galleys {
        let x = block.box_rect.center().x - galley.size().x * 0.5;
        painter.galley(Pos2::new(x, y), galley.clone(), theme::PAPER);
        y += galley.size().y + ROOM_CAPTION_GAP;
    }
    if let (Some(galley), Some(marker)) = (&block.loop_galley, block.loop_pill) {
        painter.rect_stroke(
            marker,
            marker.height() * 0.5,
            Stroke::new(1.0, alpha(theme::COPPER, 0.22)),
            StrokeKind::Inside,
        );
        painter.galley(
            Pos2::new(
                marker.center().x - galley.size().x * 0.5,
                marker.center().y - galley.size().y * 0.5,
            ),
            galley.clone(),
            Color32::from_rgb(255, 225, 195),
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            block.box_rect.expand(2.0),
            12.0,
            Stroke::new(1.5, theme::COPPER_BRIGHT),
            StrokeKind::Outside,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            if loop_active {
                ROOM_CAPTION_LOOP_HINT_STOP
            } else {
                ROOM_CAPTION_LOOP_HINT_START
            },
        )
    });
    response.on_hover_text(if loop_active {
        ROOM_CAPTION_LOOP_HINT_STOP
    } else {
        ROOM_CAPTION_LOOP_HINT_START
    })
}

pub struct MuranApp {
    pub runtime: Runtime,
    pub classical: ClassicalManager,
    pub snapshot: Snapshot,
    pub screen: Screen,
    pub art: ArtStore,
    pub pages: PagesState,
    pub toast: Option<Toast>,
    welcome_recovery: WelcomeRecovery,
    update: UpdateController,
    pub capture_path: Option<String>,
    pub capture_delay: Duration,
    pub started: Instant,
    pub frames: u32,
    pub capture_requested: bool,
    pub capture_exit: bool,
    pub session_id: u128,
    pub pinned: bool,
    pub floating: FloatingOverlay,
    pub sill: SillOverlay,
    pub window_mode: WindowMode,
    pub close_dialog: CloseDialog,
    pub shortcuts_help: ShortcutsHelp,
    /// Owns the root window's OLE drop registration for its whole lifetime.
    pub(crate) window_drop: crate::ole_drop::WindowDrop,
    window_shell: WindowShell,
    activation: ActivationWatch,
    shell_started: bool,
    exiting: bool,
    shutdown_called: bool,
    capture_exit_pending: Arc<AtomicBool>,
    window_warning: Option<String>,
    pub gravity: Gravity,
    pub ripples: RippleUi,
    scrub: ScrubState,
    music_shape: MusicShape,
    motion: MotionWatcher,
    ripples_paused_main: bool,
    was_ripples: bool,
    #[cfg(debug_assertions)]
    pub floating_probe_steps: Vec<u64>,
    #[cfg(debug_assertions)]
    ripple_probe_pending: Option<(u64, String)>,
    #[cfg(debug_assertions)]
    library_click_probe: Option<Instant>,
}

impl MuranApp {
    pub fn new(cc: &eframe::CreationContext<'_>, activation: ActivationWatch) -> Self {
        theme::install(&cc.egui_ctx);
        configure_pointer_interaction(&cc.egui_ctx);
        let events = NativeEvents::new(cc.egui_ctx.clone());
        let runtime = Runtime::new(Some(app_data_directory()));
        let overlay_runtime = runtime.clone();
        let sill_runtime = runtime.clone();
        let snapshot = runtime.snapshot();
        let classical = ClassicalManager::new();
        let tick_runtime = runtime.clone();
        let _ = std::thread::Builder::new()
            .name("muran-listen-tick".into())
            .spawn(move || {
                while !tick_runtime.is_stopping() {
                    tick_runtime.tick(&events);
                    std::thread::sleep(Duration::from_millis(80));
                }
            });
        let screen = match std::env::var("MURAN_NATIVE_SCREEN")
            .unwrap_or_default()
            .as_str()
        {
            "scores" => Screen::Scores,
            #[cfg(debug_assertions)]
            "ripples" | "pitch" => Screen::Ripples,
            "inbox" => Screen::Inbox,
            "library" => Screen::Library,
            "tuner" => Screen::Tuner,
            "prefs" | "preferences" => Screen::Preferences,
            _ => Screen::Room,
        };
        let window_drop = {
            #[cfg(windows)]
            {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                match cc.window_handle().ok().map(|handle| handle.as_raw()) {
                    Some(RawWindowHandle::Win32(handle)) => {
                        match crate::ole_drop::WindowDrop::install(
                            handle.hwnd.get(),
                            Some(cc.egui_ctx.clone()),
                        ) {
                            Ok(drop) => drop,
                            Err(message) => {
                                eprintln!("[muran] OLE drop registration failed: {message}");
                                crate::ole_drop::WindowDrop::default()
                            }
                        }
                    }
                    _ => {
                        eprintln!(
                            "[muran] root window did not expose a Win32 handle for OLE drops"
                        );
                        crate::ole_drop::WindowDrop::default()
                    }
                }
            }
            #[cfg(not(windows))]
            {
                crate::ole_drop::WindowDrop::default()
            }
        };
        let mut app = Self {
            runtime,
            classical,
            snapshot,
            screen,
            art: ArtStore::default(),
            pages: PagesState::new(),
            toast: None,
            welcome_recovery: WelcomeRecovery::default(),
            update: UpdateController::production(&cc.egui_ctx),
            capture_path: std::env::var("MURAN_NATIVE_CAPTURE").ok(),
            capture_delay: Duration::from_millis(
                std::env::var("MURAN_NATIVE_CAPTURE_DELAY_MS")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(350),
            ),
            started: Instant::now(),
            frames: 0,
            capture_requested: false,
            capture_exit: std::env::var("MURAN_NATIVE_CAPTURE_EXIT").as_deref() != Ok("0"),
            session_id: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            pinned: false,
            floating: FloatingOverlay::new(overlay_runtime),
            sill: SillOverlay::new(sill_runtime),
            window_mode: WindowMode::Main,
            close_dialog: CloseDialog::default(),
            shortcuts_help: ShortcutsHelp::default(),
            window_drop,
            window_shell: WindowShell::new(),
            activation,
            shell_started: false,
            exiting: false,
            shutdown_called: false,
            capture_exit_pending: Arc::new(AtomicBool::new(false)),
            window_warning: None,
            gravity: Gravity::default(),
            ripples: RippleUi::new(),
            scrub: ScrubState::default(),
            music_shape: MusicShape::new(),
            motion: MotionWatcher::production(Instant::now()),
            ripples_paused_main: false,
            was_ripples: false,
            #[cfg(debug_assertions)]
            floating_probe_steps: std::env::var("MURAN_NATIVE_FLOAT_TOGGLE_MS")
                .unwrap_or_default()
                .split(',')
                .filter_map(|value| value.trim().parse().ok())
                .collect(),
            #[cfg(debug_assertions)]
            ripple_probe_pending: None,
            #[cfg(debug_assertions)]
            library_click_probe: None,
        };
        if app.snapshot.preferences.identity_migration_notice.is_some() {
            app.notice("旧版撞名设置已整理；保留与待处理的项目见设置页。");
        }
        #[cfg(debug_assertions)]
        if let Ok(spec) = std::env::var("MURAN_NATIVE_UPDATE_PREVIEW") {
            app.update = UpdateController::debug_preview(&spec);
        }
        #[cfg(debug_assertions)]
        if let Ok(section) = std::env::var("MURAN_NATIVE_HELP_PREVIEW")
            .unwrap_or_default()
            .parse::<usize>()
        {
            if section < crate::shortcuts_help::HELP_SECTIONS.len() {
                app.shortcuts_help.open(&cc.egui_ctx);
                app.shortcuts_help.select_section(section);
            }
        }
        #[cfg(debug_assertions)]
        if std::env::var("MURAN_NATIVE_PIN_TEST").as_deref() == Ok("1") {
            app.pinned = true;
        }
        #[cfg(debug_assertions)]
        if std::env::var("MURAN_NATIVE_START_PAUSED").as_deref() == Ok("1")
            && app.snapshot.playback.playing
        {
            let _ = app.runtime.toggle_play();
            app.refresh();
        }
        #[cfg(debug_assertions)]
        if let Ok(script) = std::env::var("MURAN_NATIVE_PLAY_TOGGLE_MS") {
            let steps: Vec<u64> = script
                .split(',')
                .filter_map(|value| value.trim().parse().ok())
                .collect();
            if !steps.is_empty() {
                let feed = app.runtime.clone();
                let _ = std::thread::Builder::new()
                    .name("muran-playback-probe".into())
                    .spawn(move || {
                        let start = Instant::now();
                        for at in steps {
                            let elapsed = start.elapsed();
                            let target = Duration::from_millis(at);
                            if target > elapsed {
                                std::thread::sleep(target - elapsed);
                            }
                            if feed.is_stopping() {
                                break;
                            }
                            if let Err(message) = feed.toggle_play() {
                                eprintln!("[playback-probe] {message}");
                            }
                        }
                    });
            }
        }
        #[cfg(debug_assertions)]
        if let Ok(script) = std::env::var("MURAN_NATIVE_FLOAT_CUES") {
            let feed = app.runtime.clone();
            let _ = std::thread::Builder::new()
                .name("muran-overlay-cues".into())
                .spawn(move || {
                    for step in script.split(';') {
                        let Some((delay, position)) = step.split_once(',') else {
                            continue;
                        };
                        let (Ok(delay), Ok(position)) =
                            (delay.parse::<u64>(), position.parse::<f64>())
                        else {
                            continue;
                        };
                        std::thread::sleep(Duration::from_millis(delay));
                        if feed.is_stopping() {
                            break;
                        }
                        if let Err(message) = feed.seek(position) {
                            eprintln!(
                                "[muran] overlay cue probe: {}",
                                crate::pages::scrub_internal_references(&message)
                            );
                        }
                    }
                });
        }
        #[cfg(debug_assertions)]
        app.preview_panel(&cc.egui_ctx);
        #[cfg(debug_assertions)]
        if let Ok(spec) = std::env::var("MURAN_NATIVE_RIPPLE_PROBE") {
            app.screen = Screen::Ripples;
            let delay = std::env::var("MURAN_NATIVE_RIPPLE_PROBE_DELAY_MS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            if delay == 0 {
                app.ripples.debug_probe(&spec);
                eprintln!("[ripple-probe] {}", app.ripples.debug_summary());
            } else {
                app.ripple_probe_pending = Some((delay, spec));
            }
        }
        #[cfg(debug_assertions)]
        if let Ok(value) = std::env::var("MURAN_NATIVE_GRAVITY_PROBE") {
            let point = match value.trim() {
                "center" => Some([0.5, 0.5]),
                "upper-right" => Some([0.70, 0.34]),
                "lower-left" => Some([0.30, 0.68]),
                "edge" => Some([0.015, 0.50]),
                other => other
                    .split_once(',')
                    .and_then(|(x, y)| Some([x.trim().parse().ok()?, y.trim().parse().ok()?])),
            };
            if point.is_some() {
                app.gravity.set_fixture(point);
            }
        }
        #[cfg(debug_assertions)]
        if let Ok(mode) = std::env::var("MURAN_NATIVE_PLAY_MODE") {
            match app.runtime.set_play_mode(&mode) {
                Ok(_) => app.refresh(),
                Err(message) => eprintln!("[play-mode-probe] {message}"),
            }
        }
        // Isolated visual checks can enter each read-only catalogue level.
        // This seeds navigation state only; release builds have no such switch.
        #[cfg(debug_assertions)]
        if let Ok(view) = std::env::var("MURAN_NATIVE_SCORES_VIEW") {
            let mut parts = view.splitn(4, '|');
            app.pages.scores_composer = parts.next().unwrap_or_default().to_owned();
            app.pages.scores_series = parts.next().unwrap_or_default().to_owned();
            app.pages.scores_search = parts.next().unwrap_or_default().to_owned();
            app.pages.scores_selected = parts.next().unwrap_or("steppes").to_owned();
        }
        // The existing isolated floating-overlay capture opens the overlay
        // directly. Keep that entry usable, but route it through the same
        // mode bookkeeping as an interactive floating entry.
        if app.floating.open {
            app.window_mode = WindowMode::Floating;
            if let Err(message) = app.runtime.set_window_mode("floating") {
                eprintln!("[window-mode-probe] {message}");
            }
            app.refresh();
            cc.egui_ctx
                .send_viewport_cmd(ViewportCommand::Visible(false));
        }
        app
    }

    /// Lets the isolated visual preview open a modal without synthetic pointer
    /// events. It is compiled out of release builds and never alters persisted
    /// preferences or media.
    #[cfg(debug_assertions)]
    fn preview_panel(&mut self, ctx: &eframe::egui::Context) {
        let Ok(panel) = std::env::var("MURAN_NATIVE_PANEL") else {
            return;
        };
        match panel.as_str() {
            "close" => self.close_dialog.open(),
            "subtitle" => self.pages.subtitle_open = true,
            "delete-work" => {
                self.pages.delete_candidate = self
                    .snapshot
                    .library
                    .as_ref()
                    .and_then(|library| library.works.first())
                    .map(|work| work.id.clone())
            }
            "edit-note" => {
                self.pages.note_editing = self
                    .snapshot
                    .notes
                    .first()
                    .map(|note| (note.id.clone(), note.note.clone()))
            }
            "delete-note" => {
                self.pages.note_delete = self.snapshot.notes.first().map(|note| note.id.clone())
            }
            "postcard" => {
                self.pages.postcard = self
                    .snapshot
                    .notes
                    .first()
                    .map(|note| crate::pages::PostcardPreview::open(note, ctx))
            }
            _ => {}
        }
    }

    pub fn refresh(&mut self) {
        self.snapshot = self.runtime.snapshot();
        self.sync_welcome_recovery();
    }

    /// A library in the snapshot means the welcome page — and its old folder
    /// failure — is over, even when an Open Scores receipt opened it.
    fn sync_welcome_recovery(&mut self) {
        if self.snapshot.library.is_some() {
            self.welcome_recovery.library_present();
        }
    }

    fn welcome_failure(&self) -> Option<WelcomeFailure> {
        if let Some(failure) = self
            .welcome_recovery
            .failure(self.snapshot.playback.error.as_deref())
        {
            return Some(failure);
        }
        // A saved folder can open calmly empty (for example after the user
        // moved its files away). The runtime reports neither an error nor a
        // library, so without this the welcome page would look exactly like
        // a first launch and never mention the folder that is already chosen.
        let calm_empty = calm_empty_root_is_welcome(
            self.snapshot.root.as_deref(),
            self.snapshot
                .library
                .as_ref()
                .map(|library| !library.works.is_empty()),
            self.snapshot.playback.error.as_deref(),
        );
        calm_empty.then(WelcomeFailure::empty_root)
    }

    /// The library's empty state shares the welcome page's vocabulary. Only
    /// an actual folder-open failure gets the unavailable copy; a calmly empty
    /// saved folder must keep saying that there is no playable audio yet.
    pub(crate) fn root_open_error(&self) -> Option<String> {
        let failure = self.welcome_failure()?;
        (failure.kind == WelcomeFailureKind::Folder).then_some(failure.message)
    }

    /// The welcome page's real choose-folder action. A failure keeps its
    /// block (and the existing toast); a snapshot with a new result clears it.
    /// An unchanged Ok snapshot is the native chooser's cancel path.
    fn welcome_choose_folder(&mut self) {
        match self.runtime.choose_folder() {
            Ok(next) => {
                let resolved = chosen_snapshot_resolves(self.snapshot.root.as_deref(), &next);
                self.snapshot = next;
                self.welcome_recovery.chosen(resolved);
                self.screen = Screen::Room;
            }
            Err(error) => {
                self.refresh();
                self.welcome_recovery
                    .choose_failed(&error, self.snapshot.playback.error.as_deref());
                self.error(error);
            }
        }
    }

    /// The welcome failure block's real retry: reopen the saved root again.
    /// The old page's "再试一次" called the same rescan entry point.
    fn welcome_retry(&mut self) {
        let was_calm_empty = self
            .welcome_failure()
            .is_some_and(|failure| failure.kind == WelcomeFailureKind::EmptyRoot);
        match self.runtime.rescan() {
            Ok(next) => {
                let has_library = next.library.is_some();
                let playback_error = next.playback.error.clone();
                self.welcome_recovery
                    .retried(has_library, playback_error.is_some());
                self.snapshot = next;
                if let Some(error) = playback_error {
                    self.error(error);
                }
            }
            Err(error) if retry_empty_root_stays_calm(was_calm_empty, &error) => {
                self.refresh();
                self.notice(WELCOME_EMPTY_RESCAN_NOTICE);
            }
            Err(error) => {
                self.refresh();
                self.welcome_recovery
                    .retry_failed(&error, self.snapshot.playback.error.as_deref());
                self.error(error);
            }
        }
    }

    /// Keep the local preview honest across frames which do not paint the
    /// room at all (other pages, overlay modes, and modal sheets). The
    /// playback identity, duration, stop, and end-of-track checks live in
    /// `ScrubState::reconcile`; this owns the shell's visibility boundary.
    fn sync_scrub(&mut self) {
        if self.screen != Screen::Room
            || self.window_mode != WindowMode::Main
            || self.pages.any_modal()
            || self.shortcuts_help.is_open()
        {
            self.scrub.cancel();
        } else {
            self.scrub.reconcile(&self.snapshot.playback);
        }
    }

    fn commit_scrub_seek(&mut self, target_ms: f64) {
        // ScrubState has already cleared its preview. Even a failed seek
        // therefore leaves no stale thumb behind; the normal error/refresh
        // path owns the visible failure and the next preview starts clean.
        self.scrub.cancel();
        let result = self.runtime.seek(target_ms);
        self.refresh();
        self.report(result);
    }

    pub fn notice(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            until: Instant::now() + Duration::from_secs(5),
            warm: true,
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: crate::pages::scrub_internal_references(&text.into()),
            until: Instant::now() + Duration::from_secs(7),
            warm: false,
        });
    }

    pub fn report<T>(&mut self, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(message) => {
                self.error(message);
                None
            }
        }
    }

    /// Create the tray once, on the first root logic pass. A missing tray is a
    /// visible degradation, never a reason to close or hide the main window.
    fn ensure_window_shell(&mut self) {
        if self.shell_started {
            return;
        }
        self.shell_started = true;
        if let Err(error) = self.window_shell.ensure_tray() {
            let message = format!("{error}。主窗和窗台仍可使用；这次不能把主窗单独收进托盘。");
            eprintln!("[window-shell] {message}");
            self.error(message);
        }
    }

    fn apply_runtime_window_mode(&mut self, mode: &str) {
        if let Err(error) = self.runtime.set_window_mode(mode) {
            eprintln!("[window-shell] set_window_mode({mode}): {error}");
        }
        self.refresh();
    }

    /// Single restore path for the tray, Ctrl+Alt+B, a child window's close
    /// request and the sill's return button. The root is always made visible
    /// again before dismissing the compact surface.
    fn restore_main(&mut self, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        let previous = self.window_mode;
        self.window_shell.disable_hotkey();
        self.window_mode = WindowMode::Main;
        self.floating.open = false;
        self.sill.close();
        self.apply_runtime_window_mode("main");
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
        ctx.request_repaint_of(ViewportId::ROOT);
        if previous != WindowMode::Main {
            if let Some(warning) = self.window_warning.take() {
                self.error(warning);
            }
        }
    }

    /// Toggle the lightweight caption overlay. Entering it is allowed only
    /// when there is a real way back (the global hotkey or a tray icon).
    /// Leaving it, by every route, restores the main window.
    fn toggle_floating(&mut self, ctx: &egui::Context) {
        if self.window_mode == WindowMode::Floating || self.floating.open {
            self.floating.open = false;
            self.restore_main(ctx);
            self.notice("已收起悬浮字幕。");
            return;
        }
        if self.window_mode != WindowMode::Main {
            return;
        }
        let hotkey_error = self.window_shell.enable_hotkey().err();
        if hotkey_error.is_some() && !self.window_shell.tray_available() {
            // The tray may only have failed at startup because Explorer was
            // not ready yet. Retry it on demand before refusing to hide the
            // root, so a recovered tray still counts as a way back.
            let _ = self.window_shell.ensure_tray();
        }
        if let Some(error) = &hotkey_error {
            if !self.window_shell.tray_available() {
                let message = format!(
                    "{error}。系统托盘也不可用，为避免找不到返回主窗的入口，这次没有收起主窗。"
                );
                eprintln!("[window-shell] {message}");
                self.error(message);
                return;
            }
        }
        self.window_mode = WindowMode::Floating;
        self.floating.open = true;
        self.apply_runtime_window_mode("floating");
        let failure_hint = if let Some(error) = &hotkey_error {
            let message = format!("{error}。请点托盘图标或再次打开幕间返回主窗。");
            eprintln!("[window-shell] {message}");
            self.window_warning = Some(message.clone());
            Some(message)
        } else {
            self.window_warning = None;
            None
        };
        let had_caption = self
            .snapshot
            .playback
            .caption
            .as_ref()
            .is_some_and(|caption| !caption.lines.is_empty());
        // The overlay has no close button of its own. Paint the way back (and
        // a reason when the global hotkey failed) on the caption surface
        // itself, including when no caption is currently visible.
        let hint = failure_hint.unwrap_or_else(|| {
            if had_caption {
                "按 Ctrl+Alt+B 或点托盘图标可返回主窗；拖动字幕可换位置。".to_owned()
            } else {
                "悬浮字幕已打开。按 Ctrl+Alt+B 或点托盘图标返回主窗；拖动可换位置。".to_owned()
            }
        });
        self.floating.set_hint(hint);
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
        self.notice(if had_caption {
            "悬浮字幕已打开。拖动字幕窗口可以换位置。"
        } else {
            "悬浮字幕已打开。播放有字幕的内容时会显示在这里。"
        });
        #[cfg(debug_assertions)]
        if std::env::var_os("MURAN_NATIVE_FLOAT_TRACE").is_some() {
            eprintln!("[float] window_mode floating (main hidden)");
        }
        ctx.request_repaint();
    }

    fn sill_available(&self) -> bool {
        self.snapshot
            .library
            .as_ref()
            .is_some_and(|library| !library.works.is_empty())
    }

    fn enter_sill(&mut self, ctx: &egui::Context) -> Result<(), String> {
        self.refresh();
        if !self.sill_available() {
            return Err("书库还是空的，暂时不能打开窗台。请先放入一张作品，再回来。".to_owned());
        }
        let hotkey_problem = self.window_shell.enable_hotkey().err();
        if let Err(error) = self.runtime.set_window_mode("sill") {
            self.window_shell.disable_hotkey();
            return Err(error);
        }
        self.window_mode = WindowMode::Sill;
        self.floating.open = false;
        self.sill.open();
        self.refresh();
        if let Some(error) = hotkey_problem {
            let message = format!("{error}。窗台仍可用，鼠标移入后可点“返回主窗”回到这里。");
            eprintln!("[window-shell] {message}");
            self.window_warning = Some(message);
        } else {
            self.window_warning = None;
        }
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
        ctx.request_repaint();
        Ok(())
    }

    fn enter_tray(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if let Err(error) = self.window_shell.ensure_tray() {
            return Err(error);
        }
        if let Err(error) = self.runtime.set_window_mode("tray") {
            return Err(error);
        }
        self.window_shell.disable_hotkey();
        self.window_mode = WindowMode::Tray;
        self.floating.open = false;
        self.sill.close();
        self.window_warning = None;
        self.refresh();
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
        ctx.request_repaint();
        Ok(())
    }

    /// Open the close prompt. A tray that failed at startup gets a fresh
    /// chance on demand, so the dialog never presents a stale unavailable
    /// state for the rest of the process lifetime.
    fn open_close_dialog(&mut self) {
        if !self.window_shell.tray_available() {
            let _ = self.window_shell.ensure_tray();
        }
        self.close_dialog.open();
    }

    fn handle_close_dialog(&mut self, ctx: &egui::Context, decision: DialogDecision) {
        match decision {
            DialogDecision::Cancel => {
                self.close_dialog.cancel();
            }
            DialogDecision::Choose(choice) => {
                if !self.close_dialog.begin(choice) {
                    return;
                }
                if choice == CloseChoice::Exit {
                    // The dialog stays busy while the process exits. A save
                    // failure is reported once and never keeps the app alive.
                    self.close_dialog.succeed();
                    self.begin_exit(ctx, ExitTrigger::CloseDialogExit);
                    return;
                }
                let result = match choice {
                    CloseChoice::Sill => self.enter_sill(ctx),
                    CloseChoice::Tray => self.enter_tray(ctx),
                    CloseChoice::Exit => unreachable!(),
                };
                match result {
                    Ok(()) => {
                        self.close_dialog.succeed();
                    }
                    Err(error) => {
                        self.close_dialog.fail(error);
                    }
                }
            }
        }
    }

    /// Intercept every OS-level close request, including Alt+F4 while a
    /// compact surface was on screen. Never shut down until one of the three
    /// cards (or the tray's explicit Quit) has selected an exit path.
    fn intercept_root_close(&mut self, ctx: &egui::Context) {
        if self.exiting || !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::CancelClose);
        if !exit_permitted(
            ExitTrigger::RootWindowClose,
            self.update.is_installing(),
            self.exiting,
            self.shutdown_called,
        ) {
            // Installing lasts only until NSIS has been handed off; the normal
            // exit is requested by the updater once that succeeds.
            return;
        }
        let minimized = ctx.input(|input| input.viewport().minimized.unwrap_or(false));
        if self.window_mode != WindowMode::Main {
            self.restore_main(ctx);
        } else if minimized {
            // A minimized root cannot show the dialog. Restore it first so a
            // close request (Alt+F4, taskbar close) never opens the prompt on
            // a window the user cannot see.
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
        }
        self.open_close_dialog();
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// The only shutdown entry. Preferences are saved once; a user exit then
    /// shows the one error dialog if needed, while the installer handoff only
    /// logs a failure and continues so it never blocks NSIS's `/WAITPID`.
    fn begin_exit(&mut self, ctx: &egui::Context, trigger: ExitTrigger) {
        if !exit_permitted(
            trigger,
            self.update.is_installing(),
            self.exiting,
            self.shutdown_called,
        ) {
            return;
        }
        self.exiting = true;
        self.shutdown_called = true;
        // Remove the OLE target before any viewport closes. Winit also calls
        // RevokeDragDrop from WM_DESTROY; the second revoke simply fails.
        self.window_drop.shutdown();
        self.close_dialog.succeed();
        self.floating.open = false;
        self.sill.close();
        self.window_shell.shutdown();
        handle_exit_save(self.runtime.shutdown(), trigger, &mut |error| {
            let _ = rfd::MessageDialog::new()
                .set_title("幕间 · 设置没有保存")
                .set_description(shutdown_problem_description(error))
                .set_level(rfd::MessageLevel::Error)
                .show();
        });
        ctx.send_viewport_cmd_to(
            ViewportId::from_hash_of("muran.floating.captions"),
            ViewportCommand::Close,
        );
        ctx.send_viewport_cmd_to(crate::sill::viewport_id(), ViewportCommand::Close);
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        ctx.request_repaint();
    }

    fn poll_capture_exit(&mut self, ctx: &egui::Context) {
        if self.capture_exit_pending.swap(false, Ordering::AcqRel) {
            self.begin_exit(ctx, ExitTrigger::CaptureExit);
        }
    }

    #[cfg(debug_assertions)]
    fn poll_floating_probe(&mut self, ctx: &egui::Context) {
        if self.floating_probe_steps.is_empty() {
            return;
        }
        let elapsed = self.started.elapsed().as_millis() as u64;
        let mut due = 0;
        while self
            .floating_probe_steps
            .first()
            .is_some_and(|at| *at <= elapsed)
        {
            self.floating_probe_steps.remove(0);
            due += 1;
        }
        for _ in 0..due {
            self.toggle_floating(ctx);
        }
    }

    fn backdrop(&self, painter: &egui::Painter, rect: Rect, breath: f32) {
        painter.rect_filled(rect, 17.0, theme::WINE);
        let inner = rect.shrink(16.0);
        theme::linear_gradient(
            painter,
            inner,
            Color32::from_rgb(29, 15, 23),
            Color32::from_rgb(14, 8, 12),
        );
        let intensity = if self.snapshot.preferences.glow_enabled {
            self.snapshot.preferences.glow_intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let live = (1.0 + breath.clamp(-1.0, 1.0) * 0.16) * intensity;
        let glow = |opacity: f32| {
            let a = ((opacity * live).clamp(0.0, 1.0) * 255.0) as u8;
            Color32::from_rgba_unmultiplied(188, 117, 57, a)
        };
        if self.screen == Screen::Room {
            theme::radial_glow(
                painter,
                Pos2::new(rect.center().x - rect.width() * 0.035, rect.height() * 0.49),
                rect.width() * 0.57,
                glow(0.125),
                glow(0.0),
            );
            theme::radial_glow(
                painter,
                Pos2::new(rect.center().x, rect.height() * 0.44),
                rect.width() * 0.30,
                glow(0.075),
                glow(0.0),
            );
        } else {
            theme::radial_glow(
                painter,
                Pos2::new(rect.width() * 0.83, rect.height() * 0.1),
                rect.width() * 0.46,
                glow(0.085),
                glow(0.0),
            );
        }
    }

    fn storage_warning_galley(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        top: f32,
    ) -> Option<(Pos2, std::sync::Arc<egui::Galley>)> {
        let error = self.snapshot.playback.storage_warning.as_deref()?;
        let left = ((rect.width() - 880.0) * 0.5).max(48.0);
        let galley = painter.layout(
            crate::pages::scrub_internal_references(error),
            theme::ui(12.0),
            Color32::from_rgb(236, 172, 136),
            (rect.width() - left * 2.0).max(1.0),
        );
        Some((Pos2::new(left, top), galley))
    }

    fn toggle_pinned(&mut self, ctx: &egui::Context) {
        self.pinned = !self.pinned;
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.pinned {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
        self.notice(if self.pinned {
            "主窗口已置顶。"
        } else {
            "已取消置顶。"
        });
    }

    fn chrome(&mut self, ui: &mut Ui, rect: Rect) {
        let w = rect.width();
        let nav_stride = chrome_nav_stride(w);
        let nav_inset = chrome_nav_inset(w);
        let nav_button_size = chrome_nav_button_size(w);
        let painter = ui.painter().clone();
        // Brand seal: an open curtain in two strokes.
        let seal = Rect::from_min_size(Pos2::new(28.0, 22.0), Vec2::splat(24.0));
        painter.rect_stroke(
            seal,
            6.0,
            Stroke::new(1.3, alpha(theme::COPPER, 0.78)),
            StrokeKind::Inside,
        );
        for x in [36.8, 43.2] {
            painter.line_segment(
                [Pos2::new(x, 29.0), Pos2::new(x, 39.0)],
                Stroke::new(1.8, Color32::from_rgb(229, 189, 152)),
            );
        }
        painter.text(
            Pos2::new(62.0, 22.0),
            Align2::LEFT_TOP,
            "幕间",
            theme::ui(19.0),
            Color32::from_rgb(248, 237, 223),
        );
        for (index, zone) in chrome_drag_zones(w).into_iter().enumerate() {
            let drag = ui.interact(
                zone,
                ui.scope_id().with(("window-drag", index)),
                Sense::click_and_drag(),
            );
            if drag.double_clicked() {
                let is_max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
            } else if drag.drag_started_by(egui::PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        }

        // Page titles already name each destination. The rail is drawn forms
        // with hover labels, keeping the window chrome quiet and non-redundant.
        let tabs = [
            (Screen::Room, "nav-room", "聆听室"),
            (Screen::Scores, "nav-scores", "开放古典"),
            (Screen::Inbox, "inbox", "收件台"),
            (Screen::Library, "nav-library", "馆藏"),
            (Screen::Tuner, "tune", "调音"),
            (Screen::Preferences, "settings", "设置"),
        ];
        let mut x = chrome_nav_start(w);
        for (screen, icon, label) in tabs {
            let r = Rect::from_min_size(Pos2::new(x + nav_inset, 14.0), nav_button_size);
            let resp = widgets::icon_button(
                ui,
                r,
                ("nav", label),
                icon,
                true,
                self.screen == screen,
                label,
            );
            let inbox = screen == Screen::Inbox && !self.runtime.transfers().is_empty();
            if inbox {
                let count = self.runtime.transfers().len().min(9).to_string();
                painter.circle_filled(Pos2::new(r.right() - 5.0, 17.0), 7.0, theme::COPPER);
                painter.text(
                    Pos2::new(r.right() - 5.0, 17.0),
                    Align2::CENTER_CENTER,
                    count,
                    theme::ui(8.5),
                    theme::INK,
                );
            }
            if resp.clicked() {
                #[cfg(debug_assertions)]
                if screen == Screen::Library
                    && self.screen != Screen::Library
                    && std::env::var_os("MURAN_NATIVE_NAV_PROBE").is_some()
                {
                    self.library_click_probe = Some(Instant::now());
                }
                if screen == Screen::Library {
                    self.pages.library_rail_reveal = true;
                }
                self.screen = screen;
            }
            x += nav_stride;
        }
        // Caption actions are toolbar peers of Settings, not overlays on the
        // illustration. They retain their original widget ids and labels.
        let r = Rect::from_min_size(Pos2::new(x + nav_inset, 14.0), nav_button_size);
        let subtitles_open = self.pages.subtitle_open;
        if widgets::icon_button(
            ui,
            r,
            "room-subtitles",
            "captions",
            true,
            subtitles_open,
            if subtitles_open {
                "收起字幕与跟读"
            } else {
                "字幕与跟读"
            },
        )
        .clicked()
        {
            self.pages.subtitle_open = !subtitles_open;
        }
        x += nav_stride;
        let r = Rect::from_min_size(Pos2::new(x + nav_inset, 14.0), nav_button_size);
        let floating_open = self.floating.open;
        if widgets::icon_button(
            ui,
            r,
            "room-floating",
            "floating",
            true,
            floating_open,
            if floating_open {
                "收起悬浮字幕"
            } else {
                "悬浮字幕"
            },
        )
        .clicked()
        {
            self.toggle_floating(ui.ctx());
        }
        x += nav_stride;
        let r = Rect::from_min_size(Pos2::new(x + nav_inset, 14.0), nav_button_size);
        if widgets::icon_button(
            ui,
            r,
            "nav-shortcuts",
            "keys",
            true,
            self.shortcuts_help.is_open(),
            "快捷键（H）",
        )
        .clicked()
        {
            self.shortcuts_help.open(ui.ctx());
        }
        widgets::divider(&painter, 64.0, 0.0, w);

        // A temporary native window Z-order toggle. It is deliberately not
        // written to preferences and resets when the app closes.
        let pin_rect = chrome_pin_rect(w);
        if widgets::icon_button(
            ui,
            pin_rect,
            "window-pin",
            "pin",
            true,
            self.pinned,
            if self.pinned {
                "取消置顶"
            } else {
                "置顶"
            },
        )
        .clicked()
        {
            self.toggle_pinned(ui.ctx());
        }
        let update_view = self.update.view();
        let update_rect = chrome_update_rect(w);
        if self.update.icon_visible() {
            let label = update_view.action_label();
            let update_enabled = update_view.enabled && !update_view.is_installing();
            if widgets::icon_button(
                ui,
                update_rect,
                "window-update",
                "update",
                update_enabled,
                update_view.needs_attention(),
                &label,
            )
            .clicked()
            {
                let now_ms = self.started.elapsed().as_millis() as u64;
                self.update.icon_clicked(now_ms);
            }
            if update_view.needs_attention() {
                let dot = Pos2::new(update_rect.right() - 9.0, update_rect.top() + 8.0);
                ui.painter()
                    .circle_filled(dot, 4.2, Color32::from_rgb(34, 19, 26));
                ui.painter().circle_filled(dot, 2.8, theme::COPPER_BRIGHT);
            }
        }
        let is_maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let controls = [
            ("minimize", "minimize", rect.width() - 128.0, "最小化"),
            (
                "maximize",
                if is_maximized { "restore" } else { "maximize" },
                rect.width() - 85.0,
                if is_maximized { "还原" } else { "最大化" },
            ),
            ("close", "close", rect.width() - 42.0, "关闭"),
        ];
        for (action, icon, cx, label) in controls {
            let r = Rect::from_center_size(Pos2::new(cx, 31.0), Vec2::splat(38.0));
            // The id stays keyed by the action, not the glyph, so focus and
            // hover survive the maximize/restore icon swap.
            let resp = widgets::icon_button(ui, r, ("window", action), icon, true, false, label);
            if action == "maximize" && is_maximized {
                // widgets::draw_icon has no "restore" glyph yet; its unknown
                // icon arm draws nothing, so paint the two overlapping frames
                // here in the same colour the icon button would have used.
                let visual =
                    Rect::from_center_size(r.center(), Vec2::new(r.width(), r.height().min(34.0)));
                let c = visual.center();
                let s = visual.width().min(visual.height()) * 0.44;
                let color = if resp.hovered() {
                    theme::PAPER
                } else {
                    theme::COPPER
                };
                let painter = ui.painter();
                for offset in [
                    Vec2::new(s * 0.28, -s * 0.28),
                    Vec2::new(-s * 0.28, s * 0.28),
                ] {
                    painter.rect_stroke(
                        Rect::from_center_size(c + offset, Vec2::splat(s * 0.86)),
                        (s * 0.14).max(1.0),
                        Stroke::new((s * 0.13).clamp(1.35, 2.2), color),
                        StrokeKind::Inside,
                    );
                }
            }
            if resp.clicked() {
                match action {
                    "minimize" => ui
                        .ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    "maximize" => ui
                        .ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized)),
                    "close" => {
                        // An installer hand-off is already on its way to the
                        // exit path. Do not let its close prompt put the root
                        // into the tray, where the /WAITPID installer could
                        // wait for a process that is no longer being polled.
                        if !self.update.is_installing() {
                            self.open_close_dialog();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn room(&mut self, ui: &mut Ui, rect: Rect, reduced_motion: bool, header_y: f32) {
        let snap = self.snapshot.clone();
        let painter = ui.painter().clone();
        let Some(library) = snap.library.as_ref() else {
            self.welcome(ui, rect, header_y);
            return;
        };
        let playback = &snap.playback;
        let work = playback
            .work_id
            .as_ref()
            .and_then(|id| library.works.iter().find(|w| &w.id == id))
            .or_else(|| library.works.first());
        let Some(work) = work else {
            self.welcome(ui, rect, header_y);
            return;
        };
        let track = playback
            .track_id
            .as_ref()
            .and_then(|id| work.tracks.iter().find(|t| &t.id == id))
            .or_else(|| work.tracks.first());
        let (w, h) = (rect.width(), rect.height());
        let banner_shift = if header_y > PAGE_HEADER_TOP {
            (header_y - ROOM_ART_TOP).max(0.0)
        } else {
            0.0
        };
        let warning_top = if header_y > PAGE_HEADER_TOP {
            header_y
        } else {
            80.0
        };
        let warning = self.storage_warning_galley(&painter, rect, warning_top);
        let warning_height = warning.as_ref().map_or(0.0, |(_, galley)| galley.size().y);
        let art_path = work
            .selected_art
            .clone()
            .or_else(|| work.artworks.first().cloned());
        let art_aspect = art_path
            .as_ref()
            .and_then(|path| {
                self.art
                    .main_dimensions(ui.ctx(), path, || crate::relief::room_from_file(path, 512))
            })
            .unwrap_or(1.0);
        // Reserve the warning's real wrapped height and the fixed 16:10
        // artwork card before placing it and the caption column.
        let stage = room_stage_with_reserve(rect, warning_height, ROOM_ART_ASPECT, banner_shift);
        let art = stage.art;
        let art_uv = room_art_uv(art_aspect);

        let has_art = art_path.is_some();
        let relief_on = snap.preferences.relief_enabled && snap.preferences.relief_depth > 0.0;
        let modal = self.pages.subtitle_open
            || self.pages.delete_candidate.is_some()
            || self.pages.note_editing.is_some()
            || self.pages.note_delete.is_some()
            || self.pages.postcard.is_some()
            || self.pages.delete_busy
            || self.shortcuts_help.is_open();
        let (focused, hover) = ui.input(|i| (i.focused, i.pointer.hover_pos()));
        if modal || !focused {
            self.scrub.cancel();
        }
        self.scrub.reconcile(playback);
        if self.scrub.is_active()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.scrub.cancel();
            ui.ctx().request_repaint();
        }
        let scrub_target = self.scrub.target_ms();
        let previewing = scrub_target.is_some();
        let preview_caption = scrub_target.and_then(|target| {
            let preview_track = playback
                .track_id
                .as_ref()
                .and_then(|id| work.tracks.iter().find(|track| &track.id == id))?;
            scrub::preview_caption(preview_track, target)
        });
        let pointer = if relief_on && !modal && has_art && focused {
            hover.filter(|p| art.contains(*p)).map(|p| {
                [
                    (p.x - art.left()) / art.width(),
                    (p.y - art.top()) / art.height(),
                ]
            })
        } else {
            None
        };
        #[cfg(debug_assertions)]
        let pointer = self
            .gravity
            .fixture()
            .filter(|_| relief_on && !modal && has_art)
            .or(pointer);
        // Reduced motion stops ambient animation, not the local lens itself.
        // Snap directly under the pointer with no easing or follow-up frames;
        // the user still gets the visible result of their own pointer action.
        let lens = if reduced_motion {
            self.gravity.snap(pointer)
        } else {
            self.gravity.update(pointer, Instant::now())
        }
        .map(|focus| room_lens_focus(focus, art_aspect));
        if !reduced_motion && self.gravity.is_animating() {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }

        // The default listening room is the music's shape.  The ink is drawn
        // around the real sleeve, then those same freshly added sleeve shapes
        // receive the spring while it is still unsettled.  There is no ripple
        // switch here: `playing` and the measured spectral peak drive it.
        let shape_motion = self.music_shape.paint(
            ui,
            rect,
            art,
            playback.playing,
            playback.shape_hz,
            !reduced_motion,
        );
        let shape_layer = ui.painter().layer_id();
        let shape_start = ui
            .ctx()
            .graphics(|graphics| graphics.get(shape_layer).map(|list| list.next_idx()));
        theme::shadow(&painter, art, 10.0, 38.0, 0.78);
        if let Some(path) = art_path {
            if let Some(tex) = self.art.main(
                ui.ctx(),
                &path,
                || crate::relief::room_from_file(&path, 512),
                snap.preferences.relief_enabled,
                snap.preferences.relief_depth,
                if snap.preferences.glow_enabled {
                    snap.preferences.glow_intensity
                } else {
                    0.0
                },
                if reduced_motion { 0.0 } else { playback.breath },
                lens,
            ) {
                let image = egui::Image::new(egui::load::SizedTexture::new(tex, art.size()))
                    .fit_to_exact_size(art.size())
                    .uv(art_uv)
                    .corner_radius(12.0);
                ui.put(art, image);
            } else {
                self.cover_fallback(&painter, art, work);
            }
        } else {
            self.cover_fallback(&painter, art, work);
        }
        painter.rect_stroke(
            art,
            12.0,
            Stroke::new(1.0, alpha(theme::PAPER, 0.13)),
            StrokeKind::Inside,
        );
        // A narrow copper catch-light along the top lip makes the sleeve feel inset.
        painter.line_segment(
            [
                art.left_top() + Vec2::new(14.0, 1.0),
                art.right_top() + Vec2::new(-14.0, 1.0),
            ],
            Stroke::new(1.0, alpha(theme::COPPER_BRIGHT, 0.10)),
        );
        if let Some(start) = shape_start {
            if !shape_motion.is_settled() {
                crate::ripple_ui::warp_layer(
                    ui.ctx(),
                    shape_layer,
                    start,
                    art.center(),
                    shape_motion,
                );
            }
        }

        let feedback_top_limit = rect.top()
            + ROOM_ART_TOP
            + banner_shift
            + if warning_height > 0.0 {
                warning_height + 8.0
            } else {
                0.0
            };
        let feedback_layout =
            room_feedback_layout(&painter, rect, art, playback, feedback_top_limit);
        let normal_caption_bottom = rect.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP;
        // A recovery/error notice takes over the space under the artwork.
        // Showing a partial caption underneath it would make both harder to
        // read, so the explicit notice temporarily replaces the caption.
        if feedback_layout.is_none() {
            self.captions(
                ui,
                art,
                playback,
                normal_caption_bottom,
                previewing,
                preview_caption.as_ref(),
            );
        }
        let left = ((w - 880.0) * 0.5).max(48.0);
        let right = w - left;
        let info_width = (stage.info_right - stage.info_left).max(1.0);
        let title = track.map(|t| t.title.as_str()).unwrap_or(&playback.title);
        let mut title_job = egui::text::LayoutJob::simple(
            title.to_owned(),
            theme::display(20.0),
            theme::PAPER,
            info_width,
        );
        title_job.wrap.max_rows = 4;
        let mut title_galley = painter.layout_job(title_job.clone());
        if title_galley.size().x > info_width + 0.01 {
            // Ordinary titles keep word boundaries (including at the minimum
            // column width). Only an unbreakable token wider than the whole
            // column falls back to character wrapping instead of overrunning.
            title_job.wrap.break_anywhere = true;
            title_galley = painter.layout_job(title_job);
        }
        let title_y = art.bottom() - 4.0 - title_galley.size().y;
        widgets::clipped_text(
            &painter,
            Pos2::new(stage.info_left, title_y - 21.0),
            &crate::pages::work_title_for_display(&work.title),
            theme::ui(11.5),
            theme::COPPER,
            info_width,
        );
        painter.galley(
            Pos2::new(stage.info_left, title_y),
            title_galley,
            theme::PAPER,
        );
        if let Some(action) = feedback_layout
            .as_ref()
            .and_then(|layout| draw_room_feedback(ui, layout))
        {
            match action {
                RoomPlaybackAction::Retry => self.toggle_play(),
                RoomPlaybackAction::ChooseAnother => self.choose_another_track(),
            }
        }
        widgets::divider(&painter, h - 119.0, left, right);
        let position = scrub_target.unwrap_or(playback.position_ms as f64);
        let duration = playback.duration_ms.max(1) as f64;
        let timeline = Rect::from_min_max(
            Pos2::new(left + 44.0, h - 130.0),
            Pos2::new(right - 44.0, h - 108.0),
        );
        let time_color = if previewing {
            theme::COPPER_BRIGHT
        } else {
            theme::MUTED
        };
        painter.text(
            Pos2::new(left, timeline.center().y),
            Align2::LEFT_CENTER,
            theme::fmt_time(position.round().max(0.0) as u64),
            theme::ui(11.0),
            time_color,
        );
        painter.text(
            Pos2::new(right, timeline.center().y),
            Align2::RIGHT_CENTER,
            theme::fmt_time(playback.duration_ms),
            theme::ui(11.0),
            theme::MUTED,
        );
        let slider = widgets::scrub_slider_labeled(
            ui,
            timeline,
            "seek",
            (position / duration).clamp(0.0, 1.0) as f32,
            0.0,
            1.0,
            playback.duration_ms > 0,
            theme::COPPER,
            "播放进度",
            "当前曲目还不能跳转",
        );
        let outcome = self.scrub.apply(playback, slider.input);
        if outcome.preview_ms.is_some()
            || outcome.commit_ms.is_some()
            || previewing != self.scrub.is_active()
        {
            ui.ctx().request_repaint();
        }
        if let Some(target_ms) = outcome.commit_ms {
            self.commit_scrub_seek(target_ms);
        }

        let transport_cx = if w >= 1040.0 {
            w * 0.5
        } else {
            (w * 0.365).max(232.0)
        };
        let cy = h - 62.0;
        let prev = widgets::icon_button(
            ui,
            Rect::from_center_size(Pos2::new(transport_cx - 74.0, cy), Vec2::new(34.0, 36.0)),
            "prev-track",
            "previous",
            true,
            false,
            "上一轨",
        );
        if prev.clicked() {
            if let Err(e) = self.runtime.step(-1) {
                self.error(e);
            }
        }
        let play_r = Rect::from_center_size(Pos2::new(transport_cx, cy), Vec2::splat(42.0));
        let play = ui.interact(play_r, ui.scope_id().with("play-pause"), Sense::click());
        painter.circle_filled(
            play_r.center() + Vec2::new(0.0, 2.0),
            22.0,
            Color32::from_rgba_unmultiplied(4, 2, 4, 110),
        );
        let playing = playback.playing;
        let hovered = play.hovered();
        painter.circle_filled(
            play_r.center(),
            21.0,
            if hovered {
                Color32::from_rgb(255, 239, 211)
            } else {
                Color32::from_rgb(243, 225, 197)
            },
        );
        widgets::draw_icon(
            &painter,
            if playing { "pause" } else { "play" },
            play_r.center()
                + if playing {
                    Vec2::ZERO
                } else {
                    Vec2::new(1.5, 0.0)
                },
            19.0,
            Color32::from_rgb(44, 25, 21),
        );
        if play.clicked() {
            self.toggle_play();
        }
        if play.has_focus() {
            painter.circle_stroke(
                play_r.center(),
                24.5,
                Stroke::new(1.6, theme::COPPER_BRIGHT),
            );
        }
        play.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                if playing { "暂停" } else { "播放" },
            )
        });
        if play.hovered() {
            play.clone().on_hover_text("播放 / 暂停（空格）");
        }
        let next = widgets::icon_button(
            ui,
            Rect::from_center_size(Pos2::new(transport_cx + 74.0, cy), Vec2::new(34.0, 36.0)),
            "next-track",
            "next",
            true,
            false,
            "下一轨",
        );
        if next.clicked() {
            if let Err(e) = self.runtime.step(1) {
                self.error(e);
            }
        }

        let mode = match playback.play_mode.as_str() {
            "repeat_one" => (
                "repeat_one",
                "播放顺序：单曲循环。本曲自然结束后从开头重播；手动上一轨、下一轨仍会切歌。点击切换。",
            ),
            "shuffle" => (
                "shuffle",
                "播放顺序：随机播放。每轮馆藏曲目各播放一次；上一轨退回本轮来路，手动选曲会重新起一轮。点击切换。",
            ),
            "sequence" => (
                "sequence",
                "播放顺序：顺序播放。按馆藏顺序播到末轨后停下，停在可重播的起点；手动切轨仍可环绕。点击切换。",
            ),
            _ => (
                "repeat",
                "播放顺序：列表循环。本曲结束后按馆藏顺序继续，末轨之后回到第一轨。点击切换。",
            ),
        };
        if widgets::mode_button(
            ui,
            Rect::from_center_size(Pos2::new(transport_cx - 160.0, cy), Vec2::new(42.0, 30.0)),
            "play-mode",
            mode.0,
            mode.1,
        )
        .clicked()
        {
            match self.runtime.cycle_play_mode() {
                Ok(_) => {
                    self.refresh();
                    let name = match self.snapshot.playback.play_mode.as_str() {
                        "repeat_one" => "单曲循环",
                        "shuffle" => "随机播放",
                        "sequence" => "顺序播放",
                        _ => "列表循环",
                    };
                    self.notice(format!("播放顺序已切换为「{name}」。"));
                }
                Err(e) => self.error(e),
            }
        }

        // Sound controls, anchored to the right edge of the content column.
        let vol_icon = widgets::icon_button(
            ui,
            Rect::from_center_size(Pos2::new(right - 278.0, cy), Vec2::new(32.0, 34.0)),
            "mute",
            "volume",
            true,
            playback.muted,
            if playback.muted {
                "取消静音"
            } else {
                "静音"
            },
        );
        if vol_icon.clicked() {
            self.runtime.toggle_mute();
            self.refresh();
        }
        if playback.muted {
            // The volume glyph is the same whether muted or not, so a slash
            // over it carries the muted state even without colour perception.
            let c = Pos2::new(right - 278.0, cy);
            let s = 32.0_f32.min(34.0) * 0.44;
            let color = if vol_icon.hovered() {
                theme::PAPER
            } else {
                theme::COPPER_BRIGHT
            };
            ui.painter().line_segment(
                [
                    c + Vec2::new(-s * 0.36, s * 0.36),
                    c + Vec2::new(s * 0.36, -s * 0.36),
                ],
                Stroke::new(2.0, color),
            );
        }
        let volume = Rect::from_min_max(
            Pos2::new(right - 257.0, cy - 12.0),
            Pos2::new(right - 179.0, cy + 12.0),
        );
        let shown_volume = if playback.muted {
            0.0
        } else {
            playback.volume.clamp(0.0, 1.0)
        };
        let (vol_resp, v) = widgets::slider_labeled(
            ui,
            volume,
            "volume",
            shown_volume,
            0.0,
            1.0,
            true,
            theme::COPPER,
            "音量",
            "",
        );
        if v.is_some() || vol_resp.dragged() {
            painter.text(
                Pos2::new(volume.center().x, volume.top() - 10.0),
                Align2::CENTER_BOTTOM,
                format!("{}%", volume_percent(v.unwrap_or(shown_volume))),
                theme::ui(10.5),
                alpha(theme::PAPER, 0.84),
            );
        }
        if let Some(value) = v {
            self.runtime.set_volume(value);
            if playback.muted {
                self.runtime.toggle_mute();
            }
            self.refresh();
        }
        let orig = Rect::from_min_max(
            Pos2::new(right - 162.0, cy - 14.0),
            Pos2::new(right - 85.0, cy + 14.0),
        );
        let tuned = Rect::from_min_max(
            Pos2::new(right - 81.0, cy - 14.0),
            Pos2::new(right, cy + 14.0),
        );
        let active_original = playback.tone == "original";
        if widgets::button(
            ui,
            orig,
            "tone-original",
            "原声",
            if active_original {
                ButtonKind::Active
            } else {
                ButtonKind::Ghost
            },
            true,
        )
        .clicked()
        {
            if let Some(e) = self.runtime.set_tone("original").err() {
                self.error(e);
            }
            self.refresh();
        }
        if widgets::button(
            ui,
            tuned,
            "tone-tuned",
            "调音",
            if active_original {
                ButtonKind::Ghost
            } else {
                ButtonKind::Active
            },
            true,
        )
        .clicked()
        {
            if let Some(e) = self.runtime.set_tone("tuned").err() {
                self.error(e);
            }
            self.refresh();
        }

        if let Some((pos, galley)) = warning {
            painter.galley(pos, galley, Color32::from_rgb(236, 172, 136));
        }
        if playing {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }

    fn cover_fallback(&self, painter: &egui::Painter, rect: Rect, work: &WorkView) {
        theme::linear_gradient(
            painter,
            rect,
            Color32::from_rgb(67, 43, 51),
            Color32::from_rgb(29, 21, 29),
        );
        painter.rect_stroke(
            rect.shrink(20.0),
            4.0,
            Stroke::new(1.0, alpha(theme::COPPER, 0.25)),
            StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "幕间",
            theme::display(44.0),
            alpha(theme::PAPER, 0.35),
        );
    }

    fn captions(
        &mut self,
        ui: &mut Ui,
        art: Rect,
        playback: &PlaybackView,
        max_bottom: f32,
        previewing: bool,
        preview_caption: Option<&Caption>,
    ) {
        let caption = if previewing {
            preview_caption
        } else {
            playback.caption.as_ref()
        };
        let Some(caption) = caption else {
            return;
        };
        let loop_state = if previewing {
            SentenceLoopView::default()
        } else {
            playback.sentence_loop.clone()
        };
        let block = {
            let painter = ui.painter();
            room_caption_block(painter, art, caption, &loop_state, max_bottom)
        };
        let Some(block) = block else {
            return;
        };
        let clicked = draw_room_caption(ui, &block, loop_state.active).clicked();
        if !previewing && clicked {
            self.toggle_room_sentence_loop();
        }
    }

    fn welcome(&mut self, ui: &mut Ui, rect: Rect, header_y: f32) {
        let painter = ui.painter().clone();
        let warning_top = if header_y > PAGE_HEADER_TOP {
            header_y
        } else {
            80.0
        };
        let warning = self.storage_warning_galley(&painter, rect, warning_top);
        let warning_height = warning.as_ref().map_or(0.0, |(_, galley)| galley.size().y);
        let failure = self.welcome_failure();
        let layout = welcome_layout(
            &painter,
            rect,
            warning_height,
            failure.as_ref(),
            header_y,
            warning_top,
        );
        let top = layout.top;
        let left = (rect.width() * 0.10).max(62.0);
        painter.text(
            Pos2::new(left - 1.0, top),
            Align2::LEFT_TOP,
            "开始聆听",
            theme::display(64.0),
            theme::PAPER,
        );
        painter.text(
            Pos2::new(left, top + 101.0),
            Align2::LEFT_TOP,
            "选择一个放着音乐的文件夹。",
            theme::ui(17.0),
            theme::PAPER,
        );
        painter.text(
            Pos2::new(left, top + 132.0),
            Align2::LEFT_TOP,
            "没有上传，没有账号，没有试听。",
            theme::ui(13.0),
            theme::MUTED,
        );
        match draw_welcome_interactions(ui, &layout) {
            Some(WelcomeAction::Choose) => self.welcome_choose_folder(),
            Some(WelcomeAction::Retry) => self.welcome_retry(),
            Some(WelcomeAction::Scores) => self.screen = Screen::Scores,
            None => {}
        }

        // Native brand vignette: a warm paper moon behind layered curtains.
        let panel = welcome_vignette_panel(rect);
        let center = panel.center();
        theme::shadow(&painter, panel, 18.0, 38.0, 0.50);
        painter.rect_filled(panel, 18.0, Color32::from_rgb(30, 26, 36));
        let panel_clip = painter.with_clip_rect(panel.shrink(1.0));
        theme::linear_gradient(
            &panel_clip,
            panel.shrink(1.0),
            Color32::from_rgb(44, 31, 44),
            Color32::from_rgb(15, 17, 26),
        );
        theme::radial_glow(
            &panel_clip,
            center + Vec2::new(19.0, -47.0),
            155.0,
            Color32::from_rgba_unmultiplied(248, 211, 148, 45),
            Color32::from_rgba_unmultiplied(248, 211, 148, 0),
        );
        panel_clip.circle_filled(
            center + Vec2::new(28.0, -48.0),
            103.0,
            Color32::from_rgb(242, 205, 147),
        );
        panel_clip.circle_filled(
            center + Vec2::new(8.0, -71.0),
            94.0,
            Color32::from_rgb(47, 33, 46),
        );
        let hills = vec![
            center + Vec2::new(-210.0, 160.0),
            center + Vec2::new(-210.0, 75.0),
            center + Vec2::new(-102.0, 31.0),
            center + Vec2::new(-20.0, 84.0),
            center + Vec2::new(82.0, 22.0),
            center + Vec2::new(210.0, 90.0),
            center + Vec2::new(210.0, 160.0),
        ];
        panel_clip.add(egui::Shape::convex_polygon(
            hills,
            Color32::from_rgb(64, 48, 54),
            Stroke::NONE,
        ));
        let near = vec![
            center + Vec2::new(-210.0, 160.0),
            center + Vec2::new(-210.0, 116.0),
            center + Vec2::new(-92.0, 75.0),
            center + Vec2::new(10.0, 116.0),
            center + Vec2::new(95.0, 80.0),
            center + Vec2::new(210.0, 125.0),
            center + Vec2::new(210.0, 160.0),
        ];
        panel_clip.add(egui::Shape::convex_polygon(
            near,
            Color32::from_rgb(37, 31, 42),
            Stroke::NONE,
        ));
        painter.rect_stroke(
            panel,
            18.0,
            Stroke::new(1.0, alpha(theme::COPPER, 0.26)),
            StrokeKind::Inside,
        );
        if let Some((pos, galley)) = warning {
            painter.galley(pos, galley, Color32::from_rgb(236, 172, 136));
        }
    }

    fn toggle_play(&mut self) {
        if self.update.is_installing() {
            return;
        }
        match self.runtime.toggle_play() {
            Ok(()) => self.refresh(),
            Err(e) => self.error(e),
        }
    }

    fn toggle_room_sentence_loop(&mut self) {
        let result = self.runtime.toggle_sentence_loop();
        // A failed toggle can still have changed the playback (for example,
        // seeking to the cue start can fail). Refresh before painting the
        // toast so the room and the subtitle modal never keep stale state.
        self.refresh();
        if let Err(error) = result {
            self.error(error);
        }
    }

    fn choose_another_track(&mut self) {
        self.screen = Screen::Library;
        self.pages.expanded_work = self.snapshot.playback.work_id.clone();
        self.pages.art_page = 0;
        self.pages.library_rail_reveal = true;
    }

    fn has_listening_target(&self) -> bool {
        let Some(library) = &self.snapshot.library else {
            return false;
        };
        let Some(work_id) = self.snapshot.playback.work_id.as_deref() else {
            return false;
        };
        let Some(track_id) = self.snapshot.playback.track_id.as_deref() else {
            return false;
        };
        library
            .works
            .iter()
            .any(|work| work.id == work_id && work.tracks.iter().any(|track| track.id == track_id))
    }

    fn subtitle_shortcut_feedback(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.pages.subtitle_open {
            self.pages.subtitle_notice = Some(message);
        } else {
            self.notice(message);
        }
    }

    /// Reserve Space for play/pause when focus is on a non-text control.
    /// Must run before any widget is built: egui turns a focused button's
    /// Space into a synthetic click when the widget is created, so consuming
    /// the event in `global_keys` (after the chrome) would be too late, and
    /// the focused chrome button would click instead of toggling playback.
    fn claim_space_playback(&self, ctx: &egui::Context) -> bool {
        if self.update.is_installing()
            || self.close_dialog.is_open()
            || self.pages.any_modal()
            || self.shortcuts_help.is_open()
            || self.screen == Screen::Ripples
        {
            return false;
        }
        if !self.has_listening_target() {
            return false;
        }
        if !keymap::control_has_focus(ctx) {
            return false;
        }
        ctx.input_mut(|input| keymap::take_space_play(input))
    }

    fn global_keys(&mut self, ui: &mut Ui, space_playback: bool) {
        if self.update.is_installing() || self.close_dialog.is_open() {
            return;
        }
        if self.pages.any_modal() {
            return;
        }
        // The help sheet is above the page, including Ripples and every
        // focused widget. Its own small key set is routed first and never
        // produces a listening action.
        if self.shortcuts_help.is_open() {
            let commands = ui
                .ctx()
                .input_mut(|input| keymap::take_commands(input, InputMode::Help));
            for command in commands {
                if let UiCommand::Help(command) = command {
                    self.shortcuts_help.handle_command(ui.ctx(), command);
                }
            }
            return;
        }
        if self.screen == Screen::Ripples {
            return;
        }
        if space_playback {
            self.perform_shortcut(Shortcut::TogglePlay, ui.ctx());
            return;
        }
        if !keymap::key_input_available(ui.ctx(), false) {
            return;
        }
        let commands = ui
            .ctx()
            .input_mut(|input| keymap::take_commands(input, InputMode::Listening));
        let mut rescanned_this_frame = false;
        for command in commands {
            let UiCommand::Shortcut(shortcut) = command else {
                continue;
            };
            if shortcut.needs_listening_target() && !self.has_listening_target() {
                continue;
            }
            // The native rescan is synchronous. A frame can carry several
            // repeat events for one held F5; the old `working` guard allowed
            // only one scan at a time, so collapse same-frame repeats too.
            if shortcut == Shortcut::Rescan {
                if rescanned_this_frame {
                    continue;
                }
                rescanned_this_frame = true;
            }
            self.perform_shortcut(shortcut, ui.ctx());
        }
    }

    fn perform_shortcut(&mut self, shortcut: Shortcut, ctx: &egui::Context) {
        match shortcut {
            Shortcut::TogglePlay => self.toggle_play(),
            Shortcut::StepTrack(direction) => {
                let result = self.runtime.step(direction);
                self.report(result);
                self.refresh();
            }
            Shortcut::StepSentence(direction) => {
                let result = self.runtime.sentence_step_moved(direction);
                let moved = result.as_ref().is_ok_and(|moved| *moved);
                self.report(result.map(|_| ()));
                self.refresh();
                if moved {
                    self.subtitle_shortcut_feedback(if direction < 0 {
                        "上一句。"
                    } else {
                        "下一句。"
                    });
                }
            }
            Shortcut::SeekBy(delta_ms) => {
                let target = keymap::seek_target(
                    self.snapshot.playback.position_ms,
                    self.snapshot.playback.duration_ms,
                    delta_ms,
                );
                let result = self.runtime.seek(target as f64);
                self.report(result);
                self.refresh();
            }
            Shortcut::SeekStart => {
                let result = self.runtime.seek(0.0);
                self.report(result);
                self.refresh();
            }
            Shortcut::SeekBeforeEnd => {
                if let Some(target) = keymap::end_target(self.snapshot.playback.duration_ms) {
                    let result = self.runtime.seek(target as f64);
                    self.report(result);
                    self.refresh();
                }
            }
            Shortcut::VolumeBy(step) => {
                let target = keymap::volume_target(self.snapshot.playback.volume, step);
                self.runtime.set_volume(target);
                self.refresh();
                self.notice(format!("音量 {}%。", volume_percent(target)));
            }
            Shortcut::ToggleMute => {
                self.runtime.toggle_mute();
                self.refresh();
            }
            Shortcut::CycleTone => {
                let tone = keymap::next_tone(&self.snapshot.playback.tone);
                let result = self.runtime.set_tone(tone);
                let ok = result.is_ok();
                self.report(result);
                self.refresh();
                if ok {
                    self.notice(if tone == "original" {
                        "已切换为原声。"
                    } else {
                        "已切换为调音。"
                    });
                }
            }
            Shortcut::ToggleSentenceLoop => {
                let was_active = self.snapshot.playback.sentence_loop.active;
                let result = self.runtime.toggle_sentence_loop();
                let ok = result.is_ok();
                self.report(result);
                self.refresh();
                if ok {
                    self.subtitle_shortcut_feedback(if was_active {
                        "跟读已停止。"
                    } else {
                        "跟读已开始。"
                    });
                }
            }
            Shortcut::TogglePinned => self.toggle_pinned(ctx),
            Shortcut::ToggleFloating => self.toggle_floating(ctx),
            Shortcut::ChooseSubtitle => match self.runtime.choose_subtitle() {
                Ok(Some(name)) => {
                    self.refresh();
                    self.subtitle_shortcut_feedback(format!("已挂上「{name}」。"));
                }
                Ok(None) => {}
                Err(error) => self.error(error),
            },
            Shortcut::ReplayFromStart => {
                if self.snapshot.playback.phase == "error" {
                    self.toggle_play();
                } else {
                    let result = self.runtime.seek(0.0);
                    let ok = result.is_ok();
                    self.report(result);
                    self.refresh();
                    if ok && !self.snapshot.playback.playing {
                        self.toggle_play();
                    }
                }
            }
            Shortcut::NudgeOffset(delta_ms) => {
                let result = self.runtime.nudge_offset_changed(delta_ms as f64);
                let changed = result.as_ref().is_ok_and(|changed| *changed);
                self.report(result.map(|_| ()));
                self.refresh();
                if changed {
                    self.subtitle_shortcut_feedback(format!("对齐已调整：{delta_ms:+} ms。"));
                }
            }
            Shortcut::ResetOffset => {
                let result = self.runtime.reset_offset();
                let ok = result.is_ok();
                self.report(result);
                self.refresh();
                if ok {
                    self.subtitle_shortcut_feedback("对齐已归零。");
                }
            }
            Shortcut::Rescan => match self.runtime.rescan() {
                Ok(next) => {
                    let has_library = next.library.is_some();
                    let playback_error = next.playback.error.clone();
                    self.snapshot = next;
                    self.pages.expanded_work = None;
                    self.pages.art_page = 0;
                    self.welcome_recovery
                        .retried(has_library, playback_error.is_some());
                    if let Some(error) = playback_error {
                        self.error(error);
                    } else {
                        self.notice("已重新扫描。");
                    }
                }
                Err(error) => {
                    self.refresh();
                    self.welcome_recovery
                        .retry_failed(&error, self.snapshot.playback.error.as_deref());
                    self.error(error);
                }
            },
            Shortcut::StepWork(direction) => {
                let Some(library) = &self.snapshot.library else {
                    return;
                };
                let Some(current) = self.snapshot.playback.work_id.as_deref() else {
                    return;
                };
                let Some(index) = library.works.iter().position(|work| work.id == current) else {
                    return;
                };
                let Some(target) = keymap::step_index(index, library.works.len(), direction) else {
                    return;
                };
                let id = library.works[target].id.clone();
                let result = self.runtime.select_work(&id);
                self.report(result);
                self.refresh();
            }
            Shortcut::SelectTrack(index) => {
                let Some(library) = &self.snapshot.library else {
                    return;
                };
                let Some(current) = self.snapshot.playback.work_id.as_deref() else {
                    return;
                };
                let Some(work) = library.works.iter().find(|work| work.id == current) else {
                    return;
                };
                let Some(index) = keymap::track_index(index, work.tracks.len()) else {
                    return;
                };
                let track = &work.tracks[index];
                let id = track.id.clone();
                let result = self.runtime.select_track(&id);
                self.report(result);
                self.refresh();
            }
            Shortcut::OpenTracksDetail | Shortcut::OpenArtworkDetail => {
                let Some(current) = self.snapshot.playback.work_id.clone() else {
                    return;
                };
                self.pages.expanded_work = Some(current);
                self.pages.art_page = 0;
                self.screen = Screen::Library;
                self.pages.library_rail_reveal = true;
            }
            Shortcut::OpenLibrary => {
                self.pages.library_rail_reveal = true;
                self.screen = Screen::Library;
            }
            Shortcut::OpenHelp => self.shortcuts_help.open(ctx),
            Shortcut::ChooseFolder => match self.runtime.choose_folder() {
                Ok(next) => {
                    let resolved = chosen_snapshot_resolves(self.snapshot.root.as_deref(), &next);
                    self.snapshot = next;
                    self.welcome_recovery.chosen(resolved);
                }
                Err(error) => {
                    self.refresh();
                    self.welcome_recovery
                        .choose_failed(&error, self.snapshot.playback.error.as_deref());
                    self.error(error);
                }
            },
            Shortcut::RetryPlayback => {
                if self.snapshot.playback.phase == "error" {
                    self.toggle_play();
                }
            }
        }
    }

    fn toast(&mut self, ui: &mut Ui, rect: Rect, banner_visible: bool) {
        let now = Instant::now();
        let Some(toast) = &self.toast else {
            return;
        };
        if now >= toast.until {
            self.toast = None;
            return;
        }
        // The toast shares the top-right corner with the update banner and
        // the room's storage warning. Measure both and move below whatever
        // is actually on screen this frame.
        let warning_height = if self.screen == Screen::Room {
            self.storage_warning_galley(ui.painter(), rect, 80.0)
                .map_or(0.0, |(_, galley)| galley.size().y)
        } else {
            0.0
        };
        let top = toast_top(banner_visible, warning_height);
        let painter = ui.painter();
        let color = if toast.warm {
            theme::PAPER
        } else {
            Color32::from_rgb(255, 198, 183)
        };
        let galley = painter.layout(toast.text.clone(), theme::ui(13.0), color, 390.0);
        let size = Vec2::new(galley.size().x + 38.0, galley.size().y + 22.0);
        let r = Rect::from_min_size(Pos2::new(rect.right() - size.x - 24.0, top), size);
        painter.rect_filled(r, 10.0, Color32::from_rgb(46, 29, 33));
        painter.rect_stroke(
            r,
            10.0,
            Stroke::new(
                1.0,
                if toast.warm {
                    alpha(theme::COPPER, 0.35)
                } else {
                    alpha(Color32::from_rgb(238, 145, 128), 0.55)
                },
            ),
            StrokeKind::Inside,
        );
        painter.galley(r.left_top() + Vec2::new(19.0, 11.0), galley, color);
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }

    /// While the install job is handing off to NSIS, page content is off
    /// limits: no pointer hits, focused widgets, shortcuts or playback actions.
    /// The title bar stays available for dragging and the window buttons, and
    /// the banner is painted after this guard so it stays readable.
    fn update_installing_guard(&self, ctx: &egui::Context, rect: Rect) {
        let guard = Rect::from_min_max(Pos2::new(rect.left(), CHROME_HEIGHT), rect.max);
        if guard.width() <= 0.0 || guard.height() <= 0.0 {
            return;
        }
        egui::Area::new(egui::Id::new("muran-update-installing-guard"))
            .order(egui::Order::Foreground)
            .fixed_pos(guard.min)
            .interactable(true)
            .movable(false)
            .show(ctx, |ui| {
                let _ = ui.allocate_exact_size(guard.size(), Sense::click());
            });
    }

    fn capture(&mut self, ui: &mut Ui) {
        let Some(path) = self.capture_path.clone() else {
            return;
        };
        if self.started.elapsed() < self.capture_delay {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
            return;
        }
        if !self.capture_requested {
            self.capture_requested = true;
            let ctx = ui.ctx().clone();
            let exit = self.capture_exit;
            let exit_pending = Arc::clone(&self.capture_exit_pending);
            ctx.clone().request_screenshot(move |image| {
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
                if exit {
                    exit_pending.store(true, Ordering::Release);
                }
                ctx.request_repaint();
            });
            ui.ctx().request_repaint();
        } else if !self.capture_exit {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// Top edge of the toast: below the update banner and the room's storage
/// warning when either is on screen. Kept as a pure helper so the stacking
/// rule is testable without a window.
fn toast_top(banner_visible: bool, warning_height: f32) -> f32 {
    let mut top = 80.0_f32;
    let warning_top = if banner_visible {
        crate::update::banner_bottom_value() + PAGE_BANNER_GAP
    } else {
        80.0
    };
    if banner_visible {
        top = top.max(crate::update::banner_bottom_value() + 10.0);
    }
    if warning_height > 0.0 {
        top = top.max(warning_top + warning_height + 10.0);
    }
    top
}

fn volume_percent(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 100.0).round() as u8
}

impl eframe::App for MuranApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.exiting {
            return;
        }
        // A hidden root viewport still receives `logic` but no egui `ui` pass.
        // Poll the updater here so a background check/download can finish and,
        // above all, a successful installer hand-off can take the normal exit
        // path while the main window is in the tray or another compact mode.
        let now_ms = self.started.elapsed().as_millis() as u64;
        self.update.poll(now_ms);
        if let Some(delay) = self.update.repaint_after(now_ms) {
            ctx.request_repaint_after(delay);
        }
        if self.update.take_exit_request() {
            // NSIS is already waiting on this PID via /WAITPID. Use the same
            // preference-save, viewport-close and single-instance cleanup path
            // as every other exit, but log a save failure instead of opening
            // a blocking dialog that could make NSIS time out.
            self.begin_exit(ctx, ExitTrigger::InstallerHandoff);
            return;
        }
        self.ensure_window_shell();
        if self.activation.requested() {
            // A later launch of this same native app signals us instead of
            // showing a notice it cannot use to recover a hidden window.
            self.restore_main(ctx);
        }
        let minimized = ctx.input(|input| input.viewport().minimized.unwrap_or(false));
        let events = self.window_shell.poll(self.window_mode, minimized);
        if events.quit {
            self.begin_exit(ctx, ExitTrigger::TrayQuit);
            if self.exiting {
                return;
            }
        }
        if events.restore && (self.window_mode != WindowMode::Main || minimized) {
            self.restore_main(ctx);
        }
        if self.exiting {
            return;
        }
        #[cfg(debug_assertions)]
        self.poll_floating_probe(ctx);
        if self.exiting {
            return;
        }
        self.poll_capture_exit(ctx);
        if self.exiting {
            return;
        }
        if self.sill.take_restore_request() && self.window_mode == WindowMode::Sill {
            self.restore_main(ctx);
        }
        if self.window_mode == WindowMode::Floating
            && (self.floating.close_requested() || !self.floating.open)
        {
            self.restore_main(ctx);
            self.notice("已收起悬浮字幕。");
        }
        self.intercept_root_close(ctx);
        // Results of background inbox and deletion work are independent of a
        // painted root. Consume them here so tray/sill/floating mode cannot
        // strand a completed plan until the user restores the main window.
        crate::pages::poll_background(self, ctx);
        if self.window_mode != WindowMode::Main {
            // A hidden root is not a drop surface. Discard any hover/drop left
            // by the frame that hid it instead of replaying it on restore.
            self.window_drop.clear_transient();
            // A hidden root has no visible artwork; drop its textures rather
            // than keeping a paused animation alive behind the sill.
            self.art.clear();
            self.gravity.reset();
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // Reserve Space for playback before any widget (including chrome) is
        // built; the focused button must not also see it as a click.
        let space_playback = self.claim_space_playback(ui.ctx());
        if self.pinned && self.frames == 0 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
        }
        self.frames = self.frames.saturating_add(1);
        #[cfg(debug_assertions)]
        if self.screen == Screen::Room {
            if let Ok(at_ms) = std::env::var("MURAN_NATIVE_OPEN_LIBRARY_MS") {
                if at_ms
                    .parse::<u64>()
                    .is_ok_and(|at| self.started.elapsed().as_millis() as u64 >= at)
                {
                    if std::env::var_os("MURAN_NATIVE_NAV_PROBE").is_some() {
                        self.library_click_probe = Some(Instant::now());
                    }
                    self.pages.library_rail_reveal = true;
                    self.screen = Screen::Library;
                }
            }
        }
        let reduced_motion = self.motion.reduced(Instant::now());
        self.art.set_reduced_motion(reduced_motion);
        if self.update.is_installing() {
            // Nothing on the page or any focused widget may react while the
            // installer is being launched and this process is winding down.
            ui.ctx().memory_mut(|memory| memory.stop_text_input());
            ui.ctx().input_mut(|input| {
                input.events.retain(|event| {
                    !matches!(event, egui::Event::Key { .. } | egui::Event::Text(_))
                });
            });
        }
        #[cfg(debug_assertions)]
        if let Some((at_ms, spec)) = self.ripple_probe_pending.clone() {
            if self.started.elapsed().as_millis() as u64 >= at_ms {
                self.ripple_probe_pending = None;
                self.ripples.debug_probe(&spec);
                eprintln!("[ripple-probe] {}", self.ripples.debug_summary());
            }
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("MURAN_NATIVE_FRAME_TRACE").is_some() {
            eprintln!(
                "[frame] elapsed_ms={} count={}",
                self.started.elapsed().as_millis(),
                self.frames
            );
        }
        #[cfg(debug_assertions)]
        if self.screen == Screen::Room
            && self.frames % 6 == 0
            && std::env::var_os("MURAN_NATIVE_SHAPE_TRACE").is_some()
        {
            eprintln!(
                "[shape-trace] ms={} playing={} hz={:.2} {}",
                self.started.elapsed().as_millis(),
                self.snapshot.playback.playing,
                self.snapshot.playback.shape_hz,
                self.music_shape.debug_summary(),
            );
        }
        let runtime_library_token = self.runtime.library_token();
        let local_library_token = self
            .snapshot
            .library
            .as_ref()
            .map(Runtime::library_view_token);
        if runtime_library_token != local_library_token {
            #[cfg(debug_assertions)]
            if std::env::var_os("MURAN_NATIVE_LIBRARY_TRACE").is_some() {
                eprintln!(
                    "[library-token] deep refresh runtime={runtime_library_token:?} local={local_library_token:?}"
                );
            }
            self.snapshot = self.runtime.snapshot();
        } else {
            #[cfg(debug_assertions)]
            if std::env::var_os("MURAN_NATIVE_LIBRARY_TRACE").is_some() {
                eprintln!("[library-token] live refresh");
            }
            self.runtime.refresh_live(&mut self.snapshot);
        }
        self.sync_welcome_recovery();
        if self.screen == Screen::Ripples && !self.was_ripples {
            if self.snapshot.playback.playing && self.runtime.toggle_play().is_ok() {
                self.ripples_paused_main = true;
                self.refresh();
            }
        } else if self.screen != Screen::Ripples && self.was_ripples {
            if std::mem::take(&mut self.ripples_paused_main) && !self.snapshot.playback.playing {
                let _ = self.runtime.toggle_play();
                self.refresh();
            }
        }
        self.was_ripples = self.screen == Screen::Ripples;
        self.sync_scrub();
        if self.screen != Screen::Room {
            self.gravity.reset();
        }
        crate::pages::poll_input(self, ui.ctx());
        let rect = ui.max_rect();
        let active_screen = self.screen;
        if active_screen != Screen::Room {
            self.music_shape.leave();
        }
        if active_screen == Screen::Ripples {
            self.ripples.background(ui, rect);
        } else {
            self.ripples.on_leave();
            let breath = if reduced_motion {
                0.0
            } else {
                self.snapshot.playback.breath
            };
            self.backdrop(ui.painter(), rect, breath);
        }
        self.chrome(ui, rect);
        let content = Rect::from_min_max(Pos2::new(0.0, 64.0), rect.max);
        let help_was_open = self.shortcuts_help.is_open();
        self.global_keys(ui, space_playback);
        self.sync_scrub();
        // Keep Ripples' own P/Space/Backspace/Delete/digit keys asleep for
        // the frame *in which the sheet closes* as well: its Escape or Enter
        // event has already been consumed, but another key in the same input
        // batch must not leak into the page underneath.
        self.ripples.set_keyboard_suspended(
            self.close_dialog.is_open() || help_was_open || self.shortcuts_help.is_open(),
        );
        // Reserve the banner's band before laying out the page. A page action
        // can open a modal later in this same frame; that only makes the
        // reservation harmless because the banner is then not painted.
        let update_view = self.update.view();
        let update_banner_bottom = if self.pages.any_modal() || self.shortcuts_help.is_open() {
            None
        } else {
            update::banner_bottom(&update_view)
        };
        let header_y = page_header_y(update_banner_bottom);
        match active_screen {
            Screen::Room => self.room(ui, rect, reduced_motion, header_y),
            Screen::Ripples => self.ripples.page(ui, rect),
            Screen::Scores => self.scores(ui, content, header_y),
            Screen::Inbox => self.inbox(ui, content, header_y),
            Screen::Library => self.library(ui, content, header_y),
            Screen::Tuner => crate::tuner::page(self, ui, content, header_y),
            Screen::Preferences => self.preferences(ui, content, header_y),
        }
        #[cfg(debug_assertions)]
        if active_screen == Screen::Library {
            if let Some(started) = self.library_click_probe.take() {
                eprintln!(
                    "[nav-probe] click_to_library_ready_ms={:.2}",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        if self.pages.subtitle_open && active_screen == Screen::Room {
            crate::pages::subtitle_modal(self, ui.ctx());
        } else if active_screen != Screen::Room {
            self.pages.subtitle_open = false;
        }
        crate::pages::library_modal(self, ui.ctx());
        crate::pages::notes_modals(self, ui.ctx());
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            17.0,
            Stroke::new(1.0, alpha(theme::PAPER, 0.13)),
            StrokeKind::Inside,
        );
        crate::shortcuts_help::show(ui.ctx(), &mut self.shortcuts_help);
        let installing = self.update.is_installing();
        let modal_open = self.pages.any_modal() || self.shortcuts_help.is_open();
        let banner_visible = !modal_open && update::banner_bottom(&update_view).is_some();
        self.toast(ui, rect, banner_visible);
        if installing && !modal_open {
            self.update_installing_guard(ui.ctx(), rect);
        }
        if !modal_open {
            let now_ms = self.started.elapsed().as_millis() as u64;
            let output = update::banner(ui.ctx(), rect, &update_view);
            match output.action {
                BannerAction::None => {}
                BannerAction::Dismiss => self.update.dismiss(),
                BannerAction::Install => self.update.install_now(),
                BannerAction::Retry => self.update.retry(now_ms, true),
            }
            if output.action != BannerAction::None {
                let now_ms = self.started.elapsed().as_millis() as u64;
                if let Some(delay) = self.update.repaint_after(now_ms) {
                    ui.ctx().request_repaint_after(delay);
                }
            }
        }
        self.capture(ui);
        let availability = CloseDialogAvailability {
            tray_available: self.window_shell.tray_available(),
            sill_available: self.sill_available(),
        };
        if let Some(decision) = close_dialog::show(ui.ctx(), &mut self.close_dialog, availability) {
            self.handle_close_dialog(ui.ctx(), decision);
        }
        let ctx = ui.ctx().clone();
        let was_floating = self.floating.open;
        self.floating.show(&ctx);
        self.sill.show(&ctx);
        self.art.end_frame();
        if was_floating && !self.floating.open && self.window_mode == WindowMode::Main {
            self.notice("已收起悬浮字幕。");
        }
    }
}

impl Drop for MuranApp {
    fn drop(&mut self) {
        if !self.shutdown_called {
            let _ = self.runtime.shutdown();
        }
    }
}

#[cfg(test)]
mod room_stage_tests {
    use super::*;

    fn inside(inner: Rect, outer: Rect) {
        assert!(inner.left() >= outer.left() - 0.01);
        assert!(inner.top() >= outer.top() - 0.01);
        assert!(inner.right() <= outer.right() + 0.01);
        assert!(inner.bottom() <= outer.bottom() + 0.01);
    }

    #[test]
    fn default_square_room_uses_the_caption_band_and_keeps_transport_clear() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let stage = room_stage(rect, 0.0, 1.0);
        assert!((stage.art.width() - 456.0).abs() < 0.01);
        assert!((stage.art.height() - 456.0).abs() < 0.01);
        assert!((stage.art.top() - 76.0).abs() < 0.01);
        assert!(stage.art.bottom() <= rect.height() - 130.0 - 25.0);
        assert!(
            stage.art.bottom() + ROOM_CAPTION_ART_GAP
                <= rect.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP
        );
        assert!((stage.art.center().x - rect.center().x + 12.0).abs() < 0.01);

        let info_width = stage.info_right - stage.info_left;
        assert!(info_width >= 280.0);
        assert!(stage.info_left > stage.art.right());
        assert!(stage.info_right <= rect.right() - 24.0 + 0.01);
    }

    #[test]
    fn minimum_window_still_fits_square_art_and_caption() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0));
        let stage = room_stage(rect, 0.0, 1.0);
        assert!((stage.art.width() - 196.0).abs() < 0.01);
        assert!((stage.art.height() - 196.0).abs() < 0.01);
        assert!(stage.art.bottom() <= rect.height() - 130.0 - 25.0);
        assert!(
            stage.art.bottom() + ROOM_CAPTION_ART_GAP
                <= rect.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP
        );
        assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
    }

    #[test]
    fn narrow_tall_room_reserves_a_readable_caption_column() {
        for (width, height) in [(860.0, 760.0), (940.0, 760.0)] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let stage = room_stage(rect, 0.0, 1.0);
            assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
            assert!(stage.art.top() >= ROOM_ART_TOP);
            assert!(stage.art.bottom() < rect.height() - 130.0 - 25.0);
        }
        let narrow = room_stage(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(860.0, 760.0)),
            0.0,
            1.0,
        );
        assert!((narrow.art.width() - 388.0).abs() < 0.01);
        assert!((narrow.info_right - narrow.info_left - ROOM_INFO_MIN_WIDTH).abs() < 0.01);
    }

    #[test]
    fn warning_reserves_its_height_without_covering_the_art() {
        for warning_height in [16.0_f32, 32.0, 48.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
            let stage = room_stage(rect, warning_height, 1.0);
            assert!((stage.art.top() - 76.0 - warning_height - 8.0).abs() < 0.01);
            assert!(
                (stage.art.bottom() - (rect.height() - 156.0 - ROOM_CAPTION_BAND)).abs() < 0.01
            );
            assert!(stage.info_right - stage.info_left >= 190.0);
        }
    }

    #[test]
    fn supported_viewport_range_keeps_layout_inside_window() {
        for width in [720.0, 860.0, 940.0, 1040.0, 1180.0] {
            for height in [500.0, 620.0, 680.0, 720.0, 760.0] {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
                let stage = room_stage(rect, 0.0, 1.0);
                inside(stage.art, rect);
                assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
                assert!(stage.art.right() < stage.info_left);
                assert!(stage.art.bottom() < rect.height() - 130.0);
            }
        }
    }

    #[test]
    fn wide_and_tall_art_keeps_source_proportions_without_crowding_caption() {
        for aspect in [16.0 / 9.0, 4.0 / 3.0, 3.0 / 2.0, 2.0 / 3.0, 9.0 / 16.0] {
            for (width, height) in [
                (860.0, 620.0),
                (860.0, 760.0),
                (940.0, 760.0),
                (1040.0, 720.0),
                (1180.0, 760.0),
            ] {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
                let stage = room_stage(rect, 0.0, aspect);
                inside(stage.art, rect);
                assert!((stage.art.width() / stage.art.height() - aspect).abs() < 0.001);
                assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
                assert!(stage.art.right() < stage.info_left);
                assert!(stage.art.top() >= ROOM_ART_TOP);
                assert!(stage.art.bottom() <= height - ROOM_ART_BOTTOM_CLEARANCE + 0.01);
            }
        }
    }

    #[test]
    fn wide_art_uses_available_width_while_tall_art_uses_available_height() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let wide = room_stage(rect, 0.0, 16.0 / 9.0);
        assert!((wide.art.width() - 708.0).abs() < 0.01);
        assert!((wide.art.height() - 398.25).abs() < 0.01);
        assert!((wide.info_right - wide.info_left - ROOM_INFO_MIN_WIDTH).abs() < 0.01);
        let tall = room_stage(rect, 0.0, 2.0 / 3.0);
        assert!((tall.art.height() - 456.0).abs() < 0.01);
        assert!((tall.art.width() - 304.0).abs() < 0.01);
        assert!((tall.art.top() - ROOM_ART_TOP).abs() < 0.01);
    }

    #[test]
    fn extreme_source_aspects_are_not_clamped_out_of_proportion() {
        for aspect in [400.0_f32, 1.0 / 400.0] {
            for (width, height) in [(1180.0, 760.0), (860.0, 620.0)] {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
                let stage = room_stage(rect, 0.0, aspect);
                inside(stage.art, rect);
                assert!(stage.art.width() > 0.0 && stage.art.height() > 0.0);
                let output_ratio = stage.art.width() / stage.art.height();
                assert!((output_ratio / aspect - 1.0).abs() < 0.0001);
                assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
                assert!(stage.art.right() < stage.info_left);
            }
        }
    }

    #[test]
    fn listening_room_art_card_is_always_sixteen_by_ten() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let stage = room_stage(rect, 0.0, ROOM_ART_ASPECT);
        assert!((ROOM_ART_ASPECT - 1.6).abs() < 0.000001);
        assert!((stage.art.width() - 708.0).abs() < 0.01);
        assert!((stage.art.height() - 442.5).abs() < 0.01);
        assert!((stage.art.top() - 82.75).abs() < 0.01);
        assert!((stage.art.width() / stage.art.height() - 1.6).abs() < 0.0001);
        assert!(stage.art.bottom() <= rect.height() - 130.0 - 25.0);
        assert!((stage.info_right - stage.info_left - ROOM_INFO_MIN_WIDTH).abs() < 0.01);
        assert!(stage.info_left > stage.art.right());

        for (width, height) in [
            (720.0, 500.0),
            (860.0, 620.0),
            (860.0, 760.0),
            (940.0, 760.0),
            (1040.0, 720.0),
            (1180.0, 760.0),
            (1366.0, 768.0),
        ] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            for warning_height in [0.0_f32, 20.0, 48.0] {
                let stage = room_stage(rect, warning_height, ROOM_ART_ASPECT);
                inside(stage.art, rect);
                assert!((stage.art.width() / stage.art.height() - 1.6).abs() < 0.0001);
                assert!(stage.info_right - stage.info_left >= ROOM_INFO_MIN_WIDTH - 0.01);
                assert!(stage.art.right() < stage.info_left);
                assert!(stage.art.bottom() < rect.height() - 130.0);
            }
        }
    }

    #[test]
    fn room_art_uv_center_covers_the_sixteen_by_ten_card() {
        let same = room_art_uv(ROOM_ART_ASPECT);
        assert!(same.left().abs() < 0.0001 && same.right() - 1.0 < 0.0001);
        assert!(same.top().abs() < 0.0001 && same.bottom() - 1.0 < 0.0001);

        let square = room_art_uv(1.0);
        assert!(square.left().abs() < 0.0001 && square.right() - 1.0 < 0.0001);
        assert!((square.top() - 0.1875).abs() < 0.0001);
        assert!((square.bottom() - 0.8125).abs() < 0.0001);

        let wide = room_art_uv(16.0 / 9.0);
        assert!((wide.left() - 0.05).abs() < 0.0001);
        assert!((wide.right() - 0.95).abs() < 0.0001);
        assert!(wide.top().abs() < 0.0001 && wide.bottom() - 1.0 < 0.0001);

        let tall = room_art_uv(9.0 / 16.0);
        assert!(tall.left().abs() < 0.0001 && tall.right() - 1.0 < 0.0001);
        assert!((tall.top() - (1.0 - (9.0 / 16.0) / 1.6) / 2.0).abs() < 0.0001);
        assert!((tall.center().y - 0.5).abs() < 0.0001);

        for invalid in [0.0_f32, -1.0, f32::NAN, f32::INFINITY] {
            let full = room_art_uv(invalid);
            assert!(full.left().abs() < 0.0001 && full.right() - 1.0 < 0.0001);
            assert!(full.top().abs() < 0.0001 && full.bottom() - 1.0 < 0.0001);
        }
    }

    #[test]
    fn lens_focus_maps_into_the_visible_crop_with_matching_radius_scale() {
        let square_center = room_lens_focus(
            LensFocus {
                center: [0.5, 0.5],
                strength: 1.0,
                radius_scale: 1.0,
            },
            1.0,
        );
        assert!((square_center.center[0] - 0.5).abs() < 0.0001);
        assert!((square_center.center[1] - 0.5).abs() < 0.0001);
        assert!((square_center.radius_scale - 0.625).abs() < 0.0001);
        let square_top = room_lens_focus(
            LensFocus {
                center: [0.0, 0.0],
                strength: 1.0,
                radius_scale: 1.0,
            },
            1.0,
        );
        assert!((square_top.center[1] - 0.1875).abs() < 0.0001);
        let square_bottom = room_lens_focus(
            LensFocus {
                center: [1.0, 1.0],
                strength: 1.0,
                radius_scale: 1.0,
            },
            1.0,
        );
        assert!((square_bottom.center[1] - 0.8125).abs() < 0.0001);

        let wide = room_lens_focus(
            LensFocus {
                center: [0.5, 0.0],
                strength: 1.0,
                radius_scale: 1.0,
            },
            16.0 / 9.0,
        );
        assert!((wide.center[0] - 0.5).abs() < 0.0001);
        assert!((wide.center[1] - 0.0).abs() < 0.0001);
        assert!((wide.radius_scale - 1.0).abs() < 0.0001);

        let tall = room_lens_focus(
            LensFocus {
                center: [0.5, 0.0],
                strength: 1.0,
                radius_scale: 1.0,
            },
            9.0 / 16.0,
        );
        let tall_top = (1.0 - (9.0 / 16.0) / 1.6) / 2.0;
        assert!((tall.center[0] - 0.5).abs() < 0.0001);
        assert!((tall.center[1] - tall_top).abs() < 0.0001);
        assert!((tall.radius_scale - 0.625).abs() < 0.0001);

        let four_thirds = room_lens_focus(
            LensFocus {
                center: [0.5, 0.0],
                strength: 1.0,
                radius_scale: 1.0,
            },
            4.0 / 3.0,
        );
        assert!((four_thirds.radius_scale - (4.0 / 3.0) / 1.6).abs() < 0.0001);
        assert!((four_thirds.center[1] - 0.08333333).abs() < 0.0001);
    }

    #[test]
    fn titlebar_drag_zones_leave_every_toolbar_and_chrome_button_clickable() {
        for width in [720.0_f32, 860.0, 940.0, 1040.0, 1180.0, 1600.0] {
            let nav_start = chrome_nav_start(width);
            let nav_stride = chrome_nav_stride(width);
            let nav_inset = chrome_nav_inset(width);
            let nav_button_size = chrome_nav_button_size(width);
            let mut buttons: Vec<Rect> = (0..CHROME_NAV_BUTTON_COUNT)
                .map(|index| {
                    Rect::from_min_size(
                        Pos2::new(nav_start + nav_inset + index as f32 * nav_stride, 14.0),
                        nav_button_size,
                    )
                })
                .collect();
            buttons.push(chrome_pin_rect(width));
            buttons.push(chrome_update_rect(width));
            buttons.extend(
                [width - 128.0, width - 85.0, width - 42.0]
                    .into_iter()
                    .map(|center| {
                        Rect::from_center_size(Pos2::new(center, 31.0), Vec2::splat(38.0))
                    }),
            );

            let zones = chrome_drag_zones(width);
            assert!((zones[0].width() - (nav_start - CHROME_TITLEBAR_PADDING)).abs() < 0.01);
            assert_eq!(zones.len(), 2, "width {width}");
            assert!(
                zones[1].width() > 0.0,
                "width {width}: the middle title-bar drag zone remains available"
            );
            for (index, first) in buttons.iter().enumerate() {
                for second in buttons.iter().skip(index + 1) {
                    assert!(
                        !first.intersects(*second),
                        "width {width}: chrome controls {first:?} and {second:?} must not overlap"
                    );
                }
            }
            for zone in &zones {
                for button in &buttons {
                    assert!(
                        !zone.intersects(*button),
                        "width {width}: drag zone {zone:?} must not overlap {button:?}"
                    );
                }
            }
            assert!(zones
                .iter()
                .any(|zone| zone.contains(Pos2::new(20.0, 30.0))));
            for button in &buttons {
                assert!(
                    zones.iter().all(|zone| !zone.contains(button.center())),
                    "width {width}: button center {:?} must belong to its button only",
                    button.center()
                );
            }
        }
    }

    fn fitted_room(lines: &[String], width: f32, available: f32) -> RoomCaptionLayout {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0)));
        let mut result = None;
        let output = ctx.run_ui(input, |ui| {
            result = Some(fitted_room_caption(ui.painter(), lines, width, available));
        });
        output.drop_without_applying_deltas();
        result.expect("one test frame")
    }

    #[test]
    fn overlapping_room_captions_shrink_inside_the_caption_band() {
        let available = ROOM_CAPTION_BAND - 2.0 * ROOM_CAPTION_PAD_Y;
        let lines: Vec<String> = (0..20)
            .map(|index| format!("第{index}行是同时生效的另一条字幕。"))
            .collect();
        let layout = fitted_room(&lines, 708.0, available);
        assert!(layout.height <= available + 0.01);
        assert!(layout.galleys[0].size().y < 26.0, "the stack must shrink");
        assert!(
            layout
                .galleys
                .last()
                .is_some_and(|galley| galley.text().contains("未显示")),
            "a caption band that cannot hold every line must say so"
        );
    }

    #[test]
    fn room_caption_overflow_is_bounded_and_never_silently_clipped() {
        let available = 300.0;
        let lines: Vec<String> = (0..20)
            .map(|index| format!("第{index}段：{}", "很长的字幕需要折行，".repeat(40)))
            .collect();
        let layout = fitted_room(&lines, 468.0, available);
        assert!(layout.height <= available + 0.01);
        assert!(
            layout.galleys.last().unwrap().text().contains("未显示"),
            "overflow must leave an explicit visible marker"
        );
        assert!(layout.galleys.len() <= lines.len());
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn pointer_frame(
        ctx: &egui::Context,
        time: f64,
        events: Vec<egui::Event>,
        rect: Rect,
        sense: egui::Sense,
    ) -> (bool, bool) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut clicked = false;
        let mut drag_started = false;
        let output = ctx.run_ui(input, |ui| {
            let response = ui.interact(rect, egui::Id::new("pointer-gesture-probe"), sense);
            clicked = response.clicked();
            drag_started = response.drag_started_by(egui::PointerButton::Primary);
        });
        output.drop_without_applying_deltas();
        (clicked, drag_started)
    }

    #[test]
    fn a_stationary_slow_press_still_clicks_without_changing_drag_distance() {
        fn clicks_after_hold(configure: bool) -> bool {
            let ctx = egui::Context::default();
            if configure {
                configure_pointer_interaction(&ctx);
            }
            let rect = Rect::from_min_size(Pos2::new(50.0, 50.0), Vec2::new(100.0, 40.0));
            let pos = rect.center();
            let click = egui::Sense::click();
            pointer_frame(&ctx, 0.0, vec![egui::Event::PointerMoved(pos)], rect, click);
            pointer_frame(&ctx, 0.05, vec![pointer_button(pos, true)], rect, click);
            pointer_frame(&ctx, 1.1, Vec::new(), rect, click);
            pointer_frame(&ctx, 1.15, vec![pointer_button(pos, false)], rect, click).0
        }

        assert!(
            !clicks_after_hold(false),
            "control: egui's 0.8 s timeout rejects the slow click before the fix"
        );
        assert!(clicks_after_hold(true));
    }

    #[test]
    fn a_slow_press_can_still_start_a_drag_after_pointer_travel() {
        let ctx = egui::Context::default();
        configure_pointer_interaction(&ctx);
        assert_eq!(
            ctx.options(|options| options.input_options.max_click_dist),
            6.0,
            "the movement threshold separating clicks from drags must stay unchanged"
        );
        let rect = Rect::from_min_size(Pos2::new(50.0, 50.0), Vec2::new(100.0, 40.0));
        let pos = rect.center();
        let moved = pos + Vec2::new(40.0, 0.0);
        let both = egui::Sense::click_and_drag();
        pointer_frame(&ctx, 0.0, vec![egui::Event::PointerMoved(pos)], rect, both);
        pointer_frame(&ctx, 0.05, vec![pointer_button(pos, true)], rect, both);
        let (_, early_drag) = pointer_frame(&ctx, 1.1, Vec::new(), rect, both);
        assert!(
            !early_drag,
            "a stationary hold must not turn into a drag by time alone"
        );
        let (_, drag_started) = pointer_frame(
            &ctx,
            1.12,
            vec![egui::Event::PointerMoved(moved)],
            rect,
            both,
        );
        assert!(
            drag_started,
            "travel past the unchanged distance threshold starts a drag"
        );
        let (clicked_on_release, _) =
            pointer_frame(&ctx, 1.14, vec![pointer_button(moved, false)], rect, both);
        assert!(!clicked_on_release);
    }
}

#[cfg(test)]
mod background_inbox_tests {
    use super::*;
    use crate::backend::download::{TransferExtrasView, TransferInspection, TransferOptionView};
    use crate::pages::{poll_background, InboxMessage, PagesState};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    pub(super) struct AppTestProfile(PathBuf);

    impl AppTestProfile {
        pub(super) fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "muran-{label}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub(super) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for AppTestProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn app_without_window(profile: &Path, screen: Screen) -> MuranApp {
        let runtime = Runtime::new(Some(profile.to_path_buf()));
        let snapshot = runtime.snapshot();
        let overlay_runtime = runtime.clone();
        let sill_runtime = runtime.clone();
        MuranApp {
            runtime,
            classical: ClassicalManager::new(),
            snapshot,
            screen,
            art: ArtStore::default(),
            pages: PagesState::new(),
            toast: None,
            welcome_recovery: WelcomeRecovery::default(),
            update: UpdateController::for_test(false, None, Box::new(|_, _, _, _| Err(()))),
            capture_path: None,
            capture_delay: Duration::ZERO,
            started: Instant::now(),
            frames: 0,
            capture_requested: false,
            capture_exit: false,
            session_id: 0,
            pinned: false,
            floating: FloatingOverlay::new(overlay_runtime),
            sill: SillOverlay::new(sill_runtime),
            window_mode: WindowMode::Main,
            close_dialog: CloseDialog::default(),
            shortcuts_help: ShortcutsHelp::default(),
            window_drop: Default::default(),
            window_shell: WindowShell::new(),
            activation: ActivationWatch::inert_for_test(),
            shell_started: false,
            exiting: false,
            shutdown_called: false,
            capture_exit_pending: Arc::new(AtomicBool::new(false)),
            window_warning: None,
            gravity: Gravity::default(),
            ripples: RippleUi::new(),
            scrub: ScrubState::default(),
            music_shape: MusicShape::new(),
            motion: MotionWatcher::production(Instant::now()),
            ripples_paused_main: false,
            was_ripples: false,
            #[cfg(debug_assertions)]
            floating_probe_steps: Vec::new(),
            #[cfg(debug_assertions)]
            ripple_probe_pending: None,
            #[cfg(debug_assertions)]
            library_click_probe: None,
        }
    }

    fn option(id: &str, label: &str) -> TransferOptionView {
        TransferOptionView {
            id: id.into(),
            label: label.into(),
            format: "FLAC".into(),
            file_count: 2,
            total_bytes: 2048,
            extras: TransferExtrasView {
                images: 0,
                subtitles: 0,
                documents: 0,
                total_bytes: 0,
                skipped_subtitles: Vec::new(),
            },
        }
    }

    #[test]
    fn real_poll_background_consumes_late_inspection_without_stealing_the_current_screen() {
        let profile = AppTestProfile::new("a22-real-path");
        let mut app = app_without_window(profile.path(), Screen::Inbox);
        let ctx = egui::Context::default();

        {
            let inbox = app.pages.inbox.as_mut().unwrap();
            inbox.inspecting = true;
            inbox.chosen = "old-choice".into();
            inbox.start_error = Some("旧错误".into());
        }
        app.screen = Screen::Preferences;
        app.pages
            .inbox
            .as_ref()
            .unwrap()
            .tx
            .send(InboxMessage::Inspected(Ok(TransferInspection {
                work_id: "RJ01717220".into(),
                title: "迟到的检查结果".into(),
                suggested_folder: "迟到的检查结果".into(),
                existing_folder: false,
                options: vec![option("opt-flac", "无损"), option("opt-mp3", "轻听")],
            })))
            .unwrap();
        poll_background(&mut app, &ctx);
        assert!(
            app.screen == Screen::Preferences,
            "a late success must not pull the preferences page back to Inbox"
        );
        assert!(app.toast.is_none());
        let inbox = app.pages.inbox.as_ref().expect("inbox survives polling");
        assert!(!inbox.inspecting);
        assert_eq!(inbox.chosen, "opt-flac");
        assert_eq!(inbox.start_error, None);
        assert_eq!(inbox.inspection.as_ref().unwrap().options.len(), 2);

        app.screen = Screen::Tuner;
        app.pages.inbox.as_mut().unwrap().inspecting = true;
        app.pages
            .inbox
            .as_ref()
            .unwrap()
            .tx
            .send(InboxMessage::Inspected(Ok(TransferInspection {
                work_id: "RJ01717221".into(),
                title: "空目录".into(),
                suggested_folder: "空目录".into(),
                existing_folder: false,
                options: Vec::new(),
            })))
            .unwrap();
        poll_background(&mut app, &ctx);
        assert!(app.screen == Screen::Tuner);
        assert_eq!(
            app.toast.as_ref().unwrap().text,
            "这部作品的目录里没有可选音频。"
        );
        assert!(!app.toast.as_ref().unwrap().warm);
        let inbox = app.pages.inbox.as_ref().unwrap();
        assert!(!inbox.inspecting);
        assert!(inbox.inspection.is_none());

        app.screen = Screen::Library;
        app.toast = None;
        app.pages.inbox.as_mut().unwrap().inspecting = true;
        app.pages
            .inbox
            .as_ref()
            .unwrap()
            .tx
            .send(InboxMessage::Inspected(Err("延迟超时".into())))
            .unwrap();
        poll_background(&mut app, &ctx);
        assert!(app.screen == Screen::Library);
        let toast = app
            .toast
            .as_ref()
            .expect("a failed inspection reports safely");
        assert_eq!(
            toast.text,
            crate::pages::reception_error("延迟超时".into()),
            "background inspection errors keep the same classified safe copy as the inbox"
        );
        assert!(!toast.warm);
        assert!(!toast.text.contains("延迟超时"));
        let inbox = app.pages.inbox.as_ref().unwrap();
        assert!(!inbox.inspecting);
    }
}

#[cfg(test)]
mod playback_feedback_tests {
    use super::*;

    const ROOM_SIZES: [(f32, f32); 3] = [(1180.0, 760.0), (860.0, 620.0), (1366.0, 768.0)];
    const ROOM_ASPECTS: [f32; 6] = [
        1.0,
        16.0 / 10.0,
        16.0 / 9.0,
        9.0 / 16.0,
        4.0 / 3.0,
        2.0 / 3.0,
    ];

    fn screen(width: f32, height: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))
    }

    fn playing_fixture() -> PlaybackView {
        PlaybackView {
            phase: "playing".into(),
            work_id: Some("work-night".into()),
            track_id: Some("track-night".into()),
            title: "夜航".into(),
            playing: true,
            position_ms: 12_000,
            duration_ms: 180_000,
            volume: 0.8,
            muted: false,
            tone: "original".into(),
            breath: 0.0,
            shape_hz: 220.0,
            caption: None,
            error: None,
            audio_recovering: false,
            storage_warning: None,
            floating: false,
            window_mode: "main".into(),
            sentence_loop: SentenceLoopView::default(),
            play_mode: "list_loop".into(),
        }
    }

    fn error_fixture(message: &str) -> PlaybackView {
        let mut playback = playing_fixture();
        playback.phase = "error".into();
        playback.playing = false;
        playback.error = Some(message.into());
        playback
    }

    fn caption_fixture() -> Caption {
        Caption {
            lines: vec!["风从很远的地方回来。".into(), "别急着关灯。".into()],
            start_ms: 12_000,
            end_ms: 16_000,
        }
    }

    fn waiting_loop() -> SentenceLoopView {
        SentenceLoopView {
            active: true,
            cue_index: Some(0),
            pass: 2,
            repeats: 3,
            waiting: true,
            waiting_ms: 2_340,
        }
    }

    fn feedback_context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx
    }

    fn shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[derive(Clone, Debug)]
    struct FeedbackProbe {
        panel: Rect,
        heading: String,
        message: String,
        message_height: f32,
        message_elided: bool,
        heading_elided: bool,
        retry: Option<Rect>,
        choose: Option<Rect>,
    }

    impl FeedbackProbe {
        fn from_layout(layout: &RoomFeedbackLayout) -> Self {
            Self {
                panel: layout.panel,
                heading: layout.heading.text().to_owned(),
                message: layout.message.text().to_owned(),
                message_height: layout.message.size().y,
                message_elided: layout.message.elided,
                heading_elided: layout.heading.elided,
                retry: layout.retry,
                choose: layout.choose,
            }
        }
    }

    struct FeedbackFrame {
        probe: Option<FeedbackProbe>,
        action: Option<RoomPlaybackAction>,
        texts: Vec<String>,
    }

    fn feedback_frame(
        ctx: &egui::Context,
        playback: &PlaybackView,
        room: Rect,
        aspect: f32,
        top_limit: f32,
        mut input: egui::RawInput,
    ) -> FeedbackFrame {
        input.screen_rect = Some(room);
        let mut probe = None;
        let mut action = None;
        let output = ctx.run_ui(input, |ui| {
            let art = room_stage(room, 0.0, aspect).art;
            if let Some(layout) = room_feedback_layout(ui.painter(), room, art, playback, top_limit)
            {
                probe = Some(FeedbackProbe::from_layout(&layout));
                action = draw_room_feedback(ui, &layout);
            }
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        FeedbackFrame {
            probe,
            action,
            texts,
        }
    }

    fn feedback_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            events,
            ..Default::default()
        }
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_feedback(
        ctx: &egui::Context,
        playback: &PlaybackView,
        room: Rect,
        aspect: f32,
        top_limit: f32,
        pos: Pos2,
    ) -> Option<RoomPlaybackAction> {
        assert!(feedback_frame(
            ctx,
            playback,
            room,
            aspect,
            top_limit,
            egui::RawInput::default()
        )
        .action
        .is_none());
        assert!(feedback_frame(
            ctx,
            playback,
            room,
            aspect,
            top_limit,
            feedback_input(vec![egui::Event::PointerMoved(pos)])
        )
        .action
        .is_none());
        assert!(
            feedback_frame(
                ctx,
                playback,
                room,
                aspect,
                top_limit,
                feedback_input(vec![pointer_button(pos, true)])
            )
            .action
            .is_none(),
            "the press frame must not count as a click"
        );
        feedback_frame(
            ctx,
            playback,
            room,
            aspect,
            top_limit,
            feedback_input(vec![pointer_button(pos, false)]),
        )
        .action
    }

    #[test]
    fn playback_feedback_only_shows_a_live_error_or_audio_recovery() {
        let mut playback = playing_fixture();
        assert_eq!(room_playback_feedback(&playback), None);

        playback.audio_recovering = true;
        assert_eq!(
            room_playback_feedback(&playback),
            Some(RoomPlaybackFeedback::Recovering)
        );

        playback.error = Some("找不到这首音频，文件可能被移动或删除了。".into());
        assert_eq!(
            room_playback_feedback(&playback),
            Some(RoomPlaybackFeedback::Error(
                "找不到这首音频，文件可能被移动或删除了。".into()
            ))
        );

        // The next runtime snapshot may replace the error with the automatic
        // recovery promise, then clear recovery without a restart. There is no
        // local dismissed/permanent error flag in the UI.
        playback.error = None;
        assert_eq!(
            room_playback_feedback(&playback),
            Some(RoomPlaybackFeedback::Recovering)
        );
        playback.audio_recovering = false;
        assert_eq!(room_playback_feedback(&playback), None);

        for (phase, playing, has_track) in [
            ("paused", false, true),
            ("playing", false, true),
            ("empty", false, false),
            ("loading", true, true),
            ("playing", true, false),
            ("error", true, true),
        ] {
            let mut playback = playing_fixture();
            playback.phase = phase.into();
            playback.playing = playing;
            playback.track_id = has_track.then(|| "track-night".into());
            playback.audio_recovering = true;
            assert_eq!(
                room_playback_feedback(&playback),
                None,
                "stale recovery must be hidden for phase={phase}, playing={playing}, has_track={has_track}"
            );
        }
    }

    #[test]
    fn error_and_recovery_copy_matches_the_old_room_contract() {
        let ctx = feedback_context();
        let room = screen(1180.0, 760.0);
        let top_limit = room.top() + ROOM_ART_TOP;

        let mut error = error_fixture("设备暂时没有回应，插好耳机后可以再试一次。");
        error.caption = Some(caption_fixture());
        let error_frame = feedback_frame(
            &ctx,
            &error,
            room,
            1.0,
            top_limit,
            egui::RawInput::default(),
        );
        let probe = error_frame.probe.as_ref().expect("error card");
        assert_eq!(probe.heading, "这一首没有播放出来");
        assert_eq!(probe.message, "设备暂时没有回应，插好耳机后可以再试一次。");
        assert!(!probe.heading_elided);
        assert!(!probe.message_elided);
        assert!(probe.message_height >= 11.5);
        assert!(probe.retry.is_some());
        assert!(probe.choose.is_some());
        for wanted in [
            "这一首没有播放出来",
            "设备暂时没有回应，插好耳机后可以再试一次。",
            "再试一次",
            "换一首",
        ] {
            assert!(
                error_frame.texts.iter().any(|text| text == wanted),
                "missing painted feedback text: {wanted}"
            );
        }
        assert_eq!(
            error_frame.texts.len(),
            4,
            "the old error card has only these two actions"
        );

        let mut recovering = playing_fixture();
        recovering.audio_recovering = true;
        recovering.caption = Some(caption_fixture());
        let recovery_frame = feedback_frame(
            &ctx,
            &recovering,
            room,
            1.0,
            top_limit,
            egui::RawInput::default(),
        );
        let probe = recovery_frame.probe.as_ref().expect("recovery notice");
        assert_eq!(probe.heading, "声音暂歇，正在等音频设备回来");
        assert_eq!(
            probe.message,
            "接回耳机或扬声器，或切回可用的播放设备后，会从这个位置自动继续。"
        );
        assert!(!probe.heading_elided);
        assert!(!probe.message_elided);
        assert!(probe.retry.is_none() && probe.choose.is_none());
        for wanted in [
            "声音暂歇，正在等音频设备回来",
            "接回耳机或扬声器，或切回可用的播放设备后，会从这个位置自动继续。",
        ] {
            assert!(recovery_frame.texts.iter().any(|text| text == wanted));
        }
        assert_eq!(recovery_frame.texts.len(), 2, "recovery has no buttons");
    }

    #[test]
    fn error_card_fits_inside_supported_rooms_and_clears_the_transport() {
        let ctx = feedback_context();
        let error = error_fixture("找不到这首音频，文件可能被移动或删除了。");
        let mut cases = 0;
        for (width, height) in ROOM_SIZES {
            let room = screen(width, height);
            let top_limit = room.top() + ROOM_ART_TOP;
            for aspect in ROOM_ASPECTS {
                let stage = room_stage(room, 0.0, aspect);
                let probe = feedback_frame(
                    &ctx,
                    &error,
                    room,
                    aspect,
                    top_limit,
                    egui::RawInput::default(),
                )
                .probe
                .expect("error layout");
                let label = format!("{width}x{height} aspect={aspect}");
                assert!(probe.panel.is_finite(), "{label}: finite panel");
                assert!(
                    room.contains_rect(probe.panel),
                    "{label}: panel leaves room"
                );
                assert!(
                    probe.panel.left() >= room.left() + ROOM_FEEDBACK_EDGE_GAP - 0.01
                        && probe.panel.right() <= room.right() - ROOM_FEEDBACK_EDGE_GAP + 0.01,
                    "{label}: horizontal room padding"
                );
                assert!(
                    probe.panel.right() <= stage.info_left - ROOM_FEEDBACK_INFO_GAP + 0.01,
                    "{label}: panel covers the title column"
                );
                assert!(
                    probe.panel.top() >= top_limit - 0.01,
                    "{label}: panel covers chrome"
                );
                assert!(
                    probe.panel.bottom()
                        <= room.bottom() - 130.0 - ROOM_FEEDBACK_TRANSPORT_GAP + 0.01,
                    "{label}: panel covers the timeline"
                );
                let retry = probe.retry.expect("retry action");
                let choose = probe.choose.expect("another-track action");
                for button in [retry, choose] {
                    assert_eq!(button.size(), ROOM_FEEDBACK_BUTTON_SIZE);
                    assert!(
                        probe.panel.contains_rect(button),
                        "{label}: button leaves card"
                    );
                    assert!(room.contains_rect(button), "{label}: button leaves room");
                }
                assert!(
                    retry.right() <= choose.left() - ROOM_FEEDBACK_BUTTON_GAP + 0.01,
                    "{label}: action hit areas overlap"
                );
                assert!(
                    retry.bottom() <= probe.panel.bottom() - ROOM_FEEDBACK_TEXT_PADDING_Y + 0.01
                );
                assert!(choose.right() <= probe.panel.right() - ROOM_FEEDBACK_TEXT_PADDING_X + 0.5);
                assert_eq!(probe.heading, ROOM_FEEDBACK_ERROR_HEADING);
                assert_eq!(probe.message, "找不到这首音频，文件可能被移动或删除了。");
                assert!(!probe.message_elided);
                cases += 1;
            }
        }
        assert_eq!(cases, ROOM_SIZES.len() * ROOM_ASPECTS.len());
    }

    #[test]
    fn long_error_details_wrap_and_elide_before_covering_the_room_controls() {
        let ctx = feedback_context();
        let long = format!(
            "{}【这句只应在省略之外】",
            "播放设备没有回应，请检查连接。".repeat(80)
        );
        let error = error_fixture(&long);
        for (width, height, aspect) in [
            (1180.0, 760.0, 1.0),
            (860.0, 620.0, 1.0),
            (860.0, 620.0, 9.0 / 16.0),
        ] {
            let room = screen(width, height);
            let top_limit = room.top() + ROOM_ART_TOP;
            let probe = feedback_frame(
                &ctx,
                &error,
                room,
                aspect,
                top_limit,
                egui::RawInput::default(),
            )
            .probe
            .expect("long error layout");
            assert!(probe.message.starts_with("播放设备没有回应"));
            assert!(
                probe.message_height > 30.0,
                "the detail must wrap onto several lines"
            );
            assert!(
                probe.message_elided,
                "the bounded detail needs an explicit omission mark"
            );
            assert!(
                probe.panel.top() >= top_limit - 0.01,
                "{width}x{height} aspect={aspect}: long error covers chrome"
            );
            assert!(
                probe.panel.bottom() <= room.bottom() - 130.0 - ROOM_FEEDBACK_TRANSPORT_GAP + 0.01
            );
            let retry = probe.retry.expect("retry stays visible");
            let choose = probe.choose.expect("choose stays visible");
            assert!(probe.panel.contains_rect(retry) && probe.panel.contains_rect(choose));
            assert!(retry.intersects(probe.panel) && !retry.intersects(choose));
        }
    }

    #[test]
    fn feedback_buttons_route_retry_and_another_track_and_clear_with_recovery() {
        let room = screen(1180.0, 760.0);
        let aspect = 1.0;
        let top_limit = room.top() + ROOM_ART_TOP;
        let error = error_fixture("找不到这首音频，文件可能被移动或删除了。");
        let ctx = feedback_context();
        let probe = feedback_frame(
            &ctx,
            &error,
            room,
            aspect,
            top_limit,
            egui::RawInput::default(),
        )
        .probe
        .expect("error layout");
        let retry = probe.retry.expect("retry action");
        let choose = probe.choose.expect("choose action");

        // Every pointer gesture starts with an already-painted button, then
        // hover / press / release in separate frames, as the real egui host does.
        let ctx = feedback_context();
        assert_eq!(
            click_feedback(&ctx, &error, room, aspect, top_limit, retry.center()),
            Some(RoomPlaybackAction::Retry)
        );
        let ctx = feedback_context();
        assert_eq!(
            click_feedback(&ctx, &error, room, aspect, top_limit, choose.center()),
            Some(RoomPlaybackAction::ChooseAnother)
        );
        let ctx = feedback_context();
        assert_eq!(
            click_feedback(&ctx, &error, room, aspect, top_limit, probe.panel.center()),
            None,
            "the card body is copy, not a dismiss target"
        );
        let ctx = feedback_context();
        assert_eq!(
            click_feedback(
                &ctx,
                &error,
                room,
                aspect,
                top_limit,
                Pos2::new(
                    retry.right() + ROOM_FEEDBACK_BUTTON_GAP * 0.5,
                    retry.center().y,
                ),
            ),
            None,
            "the gap between the two actions belongs to neither, even with egui's hit radius"
        );

        let mut recovered = playing_fixture();
        recovered.audio_recovering = true;
        let ctx = feedback_context();
        let probe = feedback_frame(
            &ctx,
            &recovered,
            room,
            aspect,
            top_limit,
            egui::RawInput::default(),
        )
        .probe
        .expect("recovery notice");
        assert!(probe.retry.is_none() && probe.choose.is_none());
        let ctx = feedback_context();
        assert_eq!(
            click_feedback(&ctx, &recovered, room, aspect, top_limit, retry.center()),
            None,
            "after error -> recovery the old retry target is gone"
        );
    }

    #[test]
    fn room_caption_loop_marker_shows_pass_and_pause_in_seconds() {
        let mut loop_state = SentenceLoopView::default();
        assert_eq!(room_caption_loop_text(&loop_state), None);

        loop_state.active = true;
        loop_state.cue_index = Some(0);
        loop_state.pass = 2;
        loop_state.repeats = 3;
        loop_state.waiting = false;
        loop_state.waiting_ms = 2_340;
        assert_eq!(
            room_caption_loop_text(&loop_state).as_deref(),
            Some("一句之间 · 第 2 / 3 遍")
        );

        loop_state.waiting = true;
        assert_eq!(
            room_caption_loop_text(&loop_state).as_deref(),
            Some("第 2 / 3 遍 · 停顿 2.3 秒")
        );

        loop_state.active = false;
        assert_eq!(room_caption_loop_text(&loop_state), None);
        loop_state.active = true;
        loop_state.waiting = false;
        loop_state.waiting_ms = 0;
        loop_state.pass = 1;
        loop_state.repeats = 1;
        assert_eq!(
            room_caption_loop_text(&loop_state).as_deref(),
            Some("一句之间 · 第 1 / 1 遍")
        );
    }

    #[derive(Clone, Debug)]
    struct CaptionProbe {
        bounds: Rect,
        text_height: f32,
        loop_text: Option<String>,
        loop_height: f32,
        pill: Option<Rect>,
        visible_lines: Vec<String>,
    }

    fn caption_probe(block: &RoomCaptionBlock) -> CaptionProbe {
        CaptionProbe {
            bounds: block.box_rect,
            text_height: block.text.height,
            loop_text: block
                .loop_galley
                .as_ref()
                .map(|galley| galley.text().to_owned()),
            loop_height: block
                .loop_galley
                .as_ref()
                .map_or(0.0, |galley| galley.size().y),
            pill: block.loop_pill,
            visible_lines: block
                .text
                .galleys
                .iter()
                .map(|galley| galley.text().to_owned())
                .collect(),
        }
    }

    struct CaptionFrame {
        probe: Option<CaptionProbe>,
        clicked: bool,
        texts: Vec<String>,
    }

    fn caption_frame(
        ctx: &egui::Context,
        room: Rect,
        art: Rect,
        caption: &Caption,
        loop_state: &SentenceLoopView,
        bottom: f32,
        mut input: egui::RawInput,
    ) -> CaptionFrame {
        input.screen_rect = Some(room);
        let mut probe = None;
        let mut clicked = false;
        let output = ctx.run_ui(input, |ui| {
            if let Some(block) = room_caption_block(ui.painter(), art, caption, loop_state, bottom)
            {
                probe = Some(caption_probe(&block));
                clicked = draw_room_caption(ui, &block, loop_state.active).clicked();
            }
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        CaptionFrame {
            probe,
            clicked,
            texts,
        }
    }

    fn click_caption(
        ctx: &egui::Context,
        room: Rect,
        art: Rect,
        caption: &Caption,
        loop_state: &SentenceLoopView,
        bottom: f32,
        pos: Pos2,
    ) -> bool {
        assert!(
            !caption_frame(
                ctx,
                room,
                art,
                caption,
                loop_state,
                bottom,
                egui::RawInput::default()
            )
            .clicked
        );
        assert!(
            !caption_frame(
                ctx,
                room,
                art,
                caption,
                loop_state,
                bottom,
                feedback_input(vec![egui::Event::PointerMoved(pos)])
            )
            .clicked
        );
        assert!(
            !caption_frame(
                ctx,
                room,
                art,
                caption,
                loop_state,
                bottom,
                feedback_input(vec![pointer_button(pos, true)])
            )
            .clicked,
            "the press frame must not count as a click"
        );
        caption_frame(
            ctx,
            room,
            art,
            caption,
            loop_state,
            bottom,
            feedback_input(vec![pointer_button(pos, false)]),
        )
        .clicked
    }

    #[test]
    fn caption_hitbox_stays_below_the_sleeve_and_above_the_transport() {
        let ctx = feedback_context();
        let caption = caption_fixture();
        let states = [
            SentenceLoopView::default(),
            SentenceLoopView {
                active: true,
                cue_index: Some(0),
                pass: 1,
                repeats: 3,
                waiting: false,
                waiting_ms: 0,
            },
            waiting_loop(),
        ];
        for (width, height) in ROOM_SIZES {
            let room = screen(width, height);
            let normal_bottom = room.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP;
            for aspect in ROOM_ASPECTS {
                let art = room_stage(room, 0.0, aspect).art;
                for state in &states {
                    let label = format!("{width}x{height} aspect={aspect}");
                    let frame = caption_frame(
                        &ctx,
                        room,
                        art,
                        &caption,
                        state,
                        normal_bottom,
                        egui::RawInput::default(),
                    );
                    let probe = frame.probe.expect("short caption fits in the quiet band");
                    assert!(
                        probe.bounds.top() >= art.bottom() + ROOM_CAPTION_ART_GAP - 0.01,
                        "{label}: caption overlaps the artwork: {:?} in {:?}",
                        probe.bounds,
                        art
                    );
                    assert!(
                        probe.bounds.bottom() <= normal_bottom + 0.01
                            && probe.bounds.bottom() <= room.bottom() - 130.0,
                        "{label}: caption reaches the transport/timeline"
                    );
                    assert!(
                        probe.bounds.left() >= room.left() - 0.01
                            && probe.bounds.right() <= room.right() + 0.01,
                        "{label}: caption leaves the room horizontally"
                    );
                    assert!(
                        probe.visible_lines == caption.lines,
                        "{label}: the short test caption should remain fully visible"
                    );
                    let expected = room_caption_loop_text(state);
                    assert_eq!(probe.loop_text.as_deref(), expected.as_deref(), "{label}");
                    match &probe.pill {
                        Some(pill) => {
                            let expected = expected.expect("a marker has a pill");
                            assert!(probe.bounds.expand(0.01).contains_rect(*pill), "{label}");
                            assert!(
                                pill.top()
                                    >= probe.bounds.top() + ROOM_CAPTION_PAD_Y + probe.text_height
                                        - 0.01,
                                "{label}: marker covers caption text"
                            );
                            assert!(
                                pill.bottom() <= probe.bounds.bottom() + 0.01,
                                "{label}: marker leaves the caption box"
                            );
                            assert!(
                                frame.texts.iter().any(|text| text == &expected),
                                "{label}: marker was not painted"
                            );
                        }
                        None => assert!(expected.is_none(), "{label}"),
                    }
                    if !state.active {
                        assert_eq!(probe.loop_height, 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn minimum_window_keeps_feedback_and_caption_from_overlapping() {
        let ctx = feedback_context();
        let room = screen(720.0, 500.0);
        let top_limit = room.top() + ROOM_ART_TOP;
        let art = room_stage(room, 0.0, ROOM_ART_ASPECT).art;
        let caption = caption_fixture();
        let normal_bottom = room.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP;
        let mut checked = 0;
        for recovering in [true, false] {
            let mut playback = playing_fixture();
            if recovering {
                playback.audio_recovering = true;
            } else {
                playback.error = Some("找不到这首音频，文件可能被移动或删除了。".into());
            }
            let feedback = feedback_frame(
                &ctx,
                &playback,
                room,
                ROOM_ART_ASPECT,
                top_limit,
                egui::RawInput::default(),
            )
            .probe
            .expect("feedback fits in the minimum room");
            assert!(room.contains_rect(feedback.panel));
            assert!(
                feedback.panel.bottom()
                    <= room.bottom() - 130.0 - ROOM_FEEDBACK_TRANSPORT_GAP + 0.01
            );
            let bottom = (feedback.panel.top() - ROOM_FEEDBACK_CAPTION_GAP).min(normal_bottom);
            let frame = caption_frame(
                &ctx,
                room,
                art,
                &caption,
                &SentenceLoopView::default(),
                bottom,
                egui::RawInput::default(),
            );
            if let Some(probe) = frame.probe {
                assert!(probe.bounds.top() >= art.bottom() + ROOM_CAPTION_ART_GAP - 0.01);
                assert!(probe.bounds.bottom() <= normal_bottom + 0.01);
                assert!(!probe.bounds.intersects(feedback.panel));
                assert_eq!(probe.visible_lines, caption.lines);
            }
            checked += 1;
        }
        assert_eq!(checked, 2);

        // With no notice, the quiet strip below the minimum 16:10 artwork
        // still holds the short caption; it no longer covers the picture.
        let short = caption_frame(
            &ctx,
            room,
            art,
            &caption,
            &SentenceLoopView::default(),
            normal_bottom,
            egui::RawInput::default(),
        )
        .probe
        .expect("short caption must remain visible at 720x500 without a notice");
        assert!(short.bounds.top() >= art.bottom() + ROOM_CAPTION_ART_GAP - 0.01);
        assert!(short.bounds.bottom() <= normal_bottom + 0.01);
        assert_eq!(short.visible_lines, caption.lines);
        assert!(!short.bounds.intersects(art));

        let long = Caption {
            lines: (0..20)
                .map(|index| format!("第{index}行是同时生效的另一条字幕。"))
                .collect(),
            start_ms: 12_000,
            end_ms: 16_000,
        };
        let probe = caption_frame(
            &ctx,
            room,
            art,
            &long,
            &SentenceLoopView::default(),
            normal_bottom,
            egui::RawInput::default(),
        )
        .probe
        .expect("overflowing captions must still show a bounded marker");
        assert!(probe.bounds.top() >= art.bottom() + ROOM_CAPTION_ART_GAP - 0.01);
        assert!(probe.bounds.bottom() <= normal_bottom + 0.01);
        assert!(!probe.visible_lines.is_empty());
        assert!(probe
            .visible_lines
            .iter()
            .any(|line| line.contains("未显示")));
    }

    #[test]
    fn caption_click_stays_available_while_loop_marker_follows_view_state() {
        let ctx = feedback_context();
        let room = screen(1180.0, 760.0);
        let art = room_stage(room, 0.0, 1.0).art;
        let caption = caption_fixture();
        let bottom = room.bottom() - 130.0 - ROOM_CAPTION_TRANSPORT_GAP;
        let mut loop_state = SentenceLoopView::default();

        let inactive = caption_frame(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            egui::RawInput::default(),
        );
        let bounds = inactive.probe.expect("inactive caption").bounds;
        assert!(inactive
            .texts
            .iter()
            .all(|text| text != "一句之间 · 第 1 / 3 遍"));
        assert!(click_caption(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            bounds.center()
        ));

        loop_state.active = true;
        loop_state.cue_index = Some(0);
        loop_state.pass = 1;
        loop_state.repeats = 3;
        let ctx = feedback_context();
        let active = caption_frame(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            egui::RawInput::default(),
        );
        assert_eq!(
            active.probe.as_ref().unwrap().loop_text.as_deref(),
            Some("一句之间 · 第 1 / 3 遍")
        );
        assert!(active
            .texts
            .iter()
            .any(|text| text == "一句之间 · 第 1 / 3 遍"));
        assert!(click_caption(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            bounds.center()
        ));

        loop_state.waiting = true;
        loop_state.waiting_ms = 1_500;
        let ctx = feedback_context();
        let waiting = caption_frame(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            egui::RawInput::default(),
        );
        assert_eq!(
            waiting.probe.as_ref().unwrap().loop_text.as_deref(),
            Some("第 1 / 3 遍 · 停顿 1.5 秒")
        );
        assert!(waiting
            .texts
            .iter()
            .any(|text| text == "第 1 / 3 遍 · 停顿 1.5 秒"));

        let ctx = feedback_context();
        assert!(
            !click_caption(
                &ctx,
                room,
                art,
                &caption,
                &loop_state,
                bottom,
                Pos2::new(art.left() + 2.0, art.top() + 2.0)
            ),
            "a click outside the caption box is not a caption toggle"
        );
        let ctx = feedback_context();
        assert!(
            !click_caption(
                &ctx,
                room,
                art,
                &caption,
                &loop_state,
                bottom,
                Pos2::new(bounds.right() + 30.0, bounds.center().y)
            ),
            "a point beside the caption is outside its hit area"
        );

        loop_state.active = false;
        loop_state.waiting = false;
        let ctx = feedback_context();
        let cleared = caption_frame(
            &ctx,
            room,
            art,
            &caption,
            &loop_state,
            bottom,
            egui::RawInput::default(),
        );
        assert!(cleared.probe.as_ref().unwrap().loop_text.is_none());
        assert!(cleared
            .texts
            .iter()
            .all(|text| !text.contains("一句之间") && !text.contains("停顿")));
    }

    fn enter_input(modifiers: egui::Modifiers) -> egui::RawInput {
        feedback_input(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }])
    }

    fn plain_enter_retries(playback: &PlaybackView, modifiers: egui::Modifiers) -> bool {
        let ctx = feedback_context();
        let mut retry = false;
        let mut input = enter_input(modifiers);
        input.screen_rect = Some(screen(1180.0, 760.0));
        let output = ctx.run_ui(input, |ui| {
            let context = ui.ctx().clone();
            let commands = if keymap::key_input_available(&context, false) {
                context.input_mut(|input| keymap::take_commands(input, InputMode::Listening))
            } else {
                Vec::new()
            };
            retry = playback.phase == "error"
                && commands.contains(&UiCommand::Shortcut(Shortcut::RetryPlayback));
        });
        output.drop_without_applying_deltas();
        retry
    }

    #[test]
    fn enter_retries_only_an_error_and_respects_focused_buttons() {
        let error = error_fixture("声音没能开始，插好耳机后再试一次。");
        assert!(plain_enter_retries(&error, egui::Modifiers::NONE));
        assert!(
            plain_enter_retries(
                &error,
                egui::Modifiers {
                    shift: true,
                    ..Default::default()
                }
            ),
            "the old shortcut accepts Shift+Enter too"
        );
        assert!(!plain_enter_retries(
            &error,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            }
        ));
        assert!(!plain_enter_retries(
            &error,
            egui::Modifiers {
                alt: true,
                ..Default::default()
            }
        ));
        assert!(!plain_enter_retries(
            &playing_fixture(),
            egui::Modifiers::NONE
        ));

        let ctx = feedback_context();
        let room = screen(1180.0, 760.0);
        let button_rect = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(110.0, 34.0));
        let mut first = egui::RawInput::default();
        first.screen_rect = Some(room);
        let output = ctx.run_ui(first, |ui| {
            let response = widgets::button(
                ui,
                button_rect,
                "enter-focus-probe",
                "聚焦按钮",
                ButtonKind::Primary,
                true,
            );
            response.request_focus();
        });
        output.drop_without_applying_deltas();
        assert!(
            ctx.memory(|memory| memory.focused().is_some()),
            "the probe must establish keyboard focus"
        );

        let mut global_retry = false;
        let mut button_activated = false;
        let mut input = enter_input(egui::Modifiers::NONE);
        input.screen_rect = Some(room);
        let output = ctx.run_ui(input, |ui| {
            let response = widgets::button(
                ui,
                button_rect,
                "enter-focus-probe",
                "聚焦按钮",
                ButtonKind::Primary,
                true,
            );
            let context = ui.ctx().clone();
            let commands = if keymap::key_input_available(&context, false) {
                context.input_mut(|input| keymap::take_commands(input, InputMode::Listening))
            } else {
                Vec::new()
            };
            global_retry = commands.contains(&UiCommand::Shortcut(Shortcut::RetryPlayback));
            button_activated = response.clicked();
        });
        output.drop_without_applying_deltas();
        assert!(
            !global_retry,
            "a focused click target owns Enter, so the room must not retry a second time"
        );
        assert!(
            button_activated,
            "egui turns Enter into the focused button's own activation"
        );
    }

    #[test]
    fn space_on_a_focused_button_is_playback_not_a_click() {
        let ctx = feedback_context();
        let room = screen(1180.0, 760.0);
        let button_rect = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(110.0, 34.0));
        let mut first = egui::RawInput::default();
        first.screen_rect = Some(room);
        let output = ctx.run_ui(first, |ui| {
            let response = widgets::button(
                ui,
                button_rect,
                "space-focus-probe",
                "聚焦按钮",
                ButtonKind::Primary,
                true,
            );
            response.request_focus();
        });
        output.drop_without_applying_deltas();
        assert!(
            ctx.memory(|memory| memory.focused().is_some()),
            "the probe must establish keyboard focus"
        );

        let mut reserved = false;
        let mut button_activated = false;
        let mut leftover = Vec::new();
        let mut input = feedback_input(vec![
            egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Key {
                key: egui::Key::M,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        input.screen_rect = Some(room);
        let output = ctx.run_ui(input, |ui| {
            // Mirrors MuranApp::claim_space_playback at the top of ui(): a
            // focused non-text control is detected before any widget exists.
            let context = ui.ctx().clone();
            reserved = keymap::control_has_focus(&context)
                && context.input_mut(|state| keymap::take_space_play(state));
            let response = widgets::button(
                ui,
                button_rect,
                "space-focus-probe",
                "聚焦按钮",
                ButtonKind::Primary,
                true,
            );
            button_activated = response.clicked();
            leftover = context.input(|state| state.events.clone());
        });
        output.drop_without_applying_deltas();
        assert!(
            reserved,
            "a focused button must not swallow the global Space play/pause key"
        );
        assert!(
            !button_activated,
            "Space is playback, not a click on the focused button"
        );
        assert_eq!(leftover.len(), 1, "only the unrelated M event remains");
        assert!(matches!(
            &leftover[0],
            egui::Event::Key {
                key: egui::Key::M,
                ..
            }
        ));
    }
}

#[cfg(test)]
mod exit_gate_tests {
    use super::*;

    const USER_TRIGGERS: [ExitTrigger; 4] = [
        ExitTrigger::TrayQuit,
        ExitTrigger::CloseDialogExit,
        ExitTrigger::CaptureExit,
        ExitTrigger::RootWindowClose,
    ];

    #[test]
    fn every_user_exit_is_blocked_while_installing_but_the_handoff_is_allowed() {
        for trigger in USER_TRIGGERS {
            assert!(
                !exit_permitted(trigger, true, false, false),
                "{trigger:?} must not discard the installer handoff"
            );
            assert!(
                exit_permitted(trigger, false, false, false),
                "{trigger:?} must still work outside Installing"
            );
        }
        assert!(exit_permitted(
            ExitTrigger::InstallerHandoff,
            true,
            false,
            false
        ));
        for trigger in USER_TRIGGERS
            .into_iter()
            .chain([ExitTrigger::InstallerHandoff])
        {
            assert!(!exit_permitted(trigger, false, true, false));
            assert!(!exit_permitted(trigger, false, false, true));
            assert!(!exit_permitted(trigger, true, true, true));
        }
    }

    #[test]
    fn installing_handoff_save_failure_does_not_announce_a_blocking_dialog() {
        let trigger = ExitTrigger::InstallerHandoff;
        assert!(exit_permitted(trigger, true, false, false));
        let mut announced: Vec<String> = Vec::new();
        let outcome = handle_exit_save(Err("disk full".to_owned()), trigger, &mut |error| {
            announced.push(error.to_owned())
        });
        assert_eq!(outcome, ExitSaveOutcome::LoggedForHandoff);
        assert!(
            announced.is_empty(),
            "no modal may hold the process while NSIS waits for it"
        );
    }

    #[test]
    fn ordinary_exit_still_reports_a_save_failure_once() {
        for trigger in USER_TRIGGERS {
            let mut announced: Vec<String> = Vec::new();
            let outcome = handle_exit_save(Err("disk full".to_owned()), trigger, &mut |error| {
                announced.push(error.to_owned())
            });
            assert_eq!(outcome, ExitSaveOutcome::ReportedToUser);
            assert_eq!(announced, ["disk full"]);
        }
        let mut announced: Vec<String> = Vec::new();
        assert_eq!(
            handle_exit_save(Ok(()), ExitTrigger::TrayQuit, &mut |error| {
                announced.push(error.to_owned())
            }),
            ExitSaveOutcome::Saved
        );
        assert!(announced.is_empty());
    }
}

#[cfg(test)]
mod welcome_recovery_tests {
    use super::*;

    const WELCOME_SIZES: [(f32, f32); 5] = [
        (1180.0, 760.0),
        (860.0, 620.0),
        (1366.0, 768.0),
        (860.0, 900.0),
        (1366.0, 620.0),
    ];

    fn screen(width: f32, height: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))
    }

    fn welcome_context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx
    }

    fn shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[derive(Clone, Debug)]
    struct WelcomeProbe {
        top: f32,
        panel: Option<Rect>,
        heading: Option<String>,
        message: Option<String>,
        heading_elided: bool,
        message_elided: bool,
        retry: Option<Rect>,
        choose: Rect,
        scores: Rect,
    }

    impl WelcomeProbe {
        fn from_layout(layout: &WelcomeLayout) -> Self {
            let recovery = layout.recovery.as_ref();
            Self {
                top: layout.top,
                panel: recovery.map(|r| r.panel),
                heading: recovery.map(|r| r.heading.text().to_owned()),
                message: recovery.map(|r| r.message.text().to_owned()),
                heading_elided: recovery.is_some_and(|r| r.heading.elided),
                message_elided: recovery.is_some_and(|r| r.message.elided),
                retry: recovery.map(|r| r.retry),
                choose: layout.choose,
                scores: layout.scores,
            }
        }
    }

    struct WelcomeFrame {
        probe: WelcomeProbe,
        action: Option<WelcomeAction>,
        texts: Vec<String>,
    }

    fn welcome_frame(
        ctx: &egui::Context,
        rect: Rect,
        warning_height: f32,
        failure: Option<&WelcomeFailure>,
        mut input: egui::RawInput,
    ) -> WelcomeFrame {
        input.screen_rect = Some(rect);
        let mut probe = None;
        let mut action = None;
        let output = ctx.run_ui(input, |ui| {
            let painter = ui.painter().clone();
            let layout = welcome_layout(
                &painter,
                rect,
                warning_height,
                failure,
                PAGE_HEADER_TOP,
                80.0,
            );
            probe = Some(WelcomeProbe::from_layout(&layout));
            action = draw_welcome_interactions(ui, &layout);
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        WelcomeFrame {
            probe: probe.expect("welcome layout ran"),
            action,
            texts,
        }
    }

    fn welcome_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            events,
            ..Default::default()
        }
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_welcome(
        ctx: &egui::Context,
        rect: Rect,
        warning_height: f32,
        failure: Option<&WelcomeFailure>,
        pos: Pos2,
    ) -> Option<WelcomeAction> {
        assert!(welcome_frame(
            ctx,
            rect,
            warning_height,
            failure,
            egui::RawInput::default()
        )
        .action
        .is_none());
        assert!(welcome_frame(
            ctx,
            rect,
            warning_height,
            failure,
            welcome_input(vec![egui::Event::PointerMoved(pos)])
        )
        .action
        .is_none());
        assert!(
            welcome_frame(
                ctx,
                rect,
                warning_height,
                failure,
                welcome_input(vec![pointer_button(pos, true)])
            )
            .action
            .is_none(),
            "the press frame must not count as a click"
        );
        welcome_frame(
            ctx,
            rect,
            warning_height,
            failure,
            welcome_input(vec![pointer_button(pos, false)]),
        )
        .action
    }

    #[test]
    fn welcome_copy_and_recovery_state_match_the_old_page_contract() {
        let unreachable = "这个文件夹现在不可用";
        let failure = WelcomeFailure::folder(unreachable);
        assert_eq!(failure.heading(), "上次的文件夹现在打不开");
        assert_eq!(failure.message, unreachable);

        let mut recovery = WelcomeRecovery::default();
        assert_eq!(
            recovery.failure(None),
            None,
            "the first welcome has no block"
        );

        // An open failure lives in the runtime snapshot and is visible on
        // every later read while that snapshot still carries it.
        recovery.choose_failed(unreachable, Some(unreachable));
        assert_eq!(recovery.local, None, "the snapshot already owns this error");
        let first = recovery
            .failure(Some(unreachable))
            .expect("persistent folder failure");
        let second = recovery
            .failure(Some(unreachable))
            .expect("still visible on the next frame");
        assert_eq!(first, second);
        assert_eq!(first.heading(), "上次的文件夹现在打不开");
        assert_eq!(first.message, unreachable);

        // Ok without a new library is the native chooser's cancel path: the
        // existing block stays, and no new failure is added.
        recovery.chosen(false);
        assert_eq!(recovery.failure(Some(unreachable)), Some(first.clone()));

        // A real open clears the block and the snapshot error is gone too.
        recovery.chosen(true);
        assert_eq!(recovery.failure(None), None);

        // Retry failure keeps the latest reason; retry success clears it.
        recovery.choose_failed(unreachable, Some(unreachable));
        recovery.retry_failed("这里还没有可播放的音频", Some("这里还没有可播放的音频"));
        assert_eq!(recovery.local, None);
        assert_eq!(
            recovery
                .failure(Some("这里还没有可播放的音频"))
                .unwrap()
                .message,
            "这里还没有可播放的音频"
        );
        recovery.retried(false, true);
        assert_eq!(
            recovery.failure(Some("这里还没有可播放的音频")),
            Some(WelcomeFailure::folder("这里还没有可播放的音频")),
            "the snapshot error is still shown after the retry"
        );
        assert_eq!(recovery.failure(None), None, "a clean snapshot clears it");

        // A chooser refusal that never reaches PlaybackView::error (the
        // incoming-transfer guard) is still persistent and has accurate copy.
        let transfer = "收件台还有记录。先等收件入馆，或在收件台取消、清理并用「知道了」关闭卡片，再更换聆听文件夹。";
        let mut refusal = WelcomeRecovery::default();
        refusal.choose_failed(transfer, None);
        let shown = refusal.failure(None).expect("block for a chooser refusal");
        assert_eq!(shown.kind, WelcomeFailureKind::Choice);
        assert_eq!(shown.heading(), "这次没能选择聆听文件夹");
        assert_eq!(shown.message, transfer);
        assert!(!shown.heading().contains("打不开"));
        assert_eq!(
            refusal.failure(Some(unreachable)),
            Some(WelcomeFailure::folder(unreachable)),
            "a runtime folder error keeps the old page's priority over a local refusal"
        );
        refusal.chosen(false);
        assert_eq!(refusal.failure(None), Some(shown.clone()));
        refusal.retried(false, false);
        assert_eq!(
            refusal.failure(None),
            Some(shown.clone()),
            "a retry that produced no new outcome must not clear the refusal"
        );
        refusal.retried(true, false);
        assert_eq!(refusal.failure(None), None);

        refusal.choose_failed(transfer, None);
        refusal.library_present();
        assert_eq!(refusal.failure(None), None);

        // A read-race error from retry is local only when the snapshot did
        // not adopt the same message; it still uses the folder heading.
        let mut race = WelcomeRecovery::default();
        race.retry_failed("馆藏在读取时发生了变化，请再扫描一次。", None);
        assert_eq!(
            race.failure(None).unwrap().heading(),
            "上次的文件夹现在打不开"
        );
        race.retried(false, false);
        assert_eq!(
            race.failure(None),
            None,
            "an Ok retry resolves a local folder error"
        );
    }

    #[test]
    fn first_welcome_geometry_and_text_are_unchanged_without_a_failure() {
        let ctx = welcome_context();

        let rect = screen(1180.0, 760.0);
        let frame = welcome_frame(&ctx, rect, 0.0, None, egui::RawInput::default());
        assert!(frame.probe.panel.is_none() && frame.probe.retry.is_none());
        assert_eq!(frame.probe.top, 246.0);
        assert_eq!(
            frame.probe.choose,
            Rect::from_min_size(Pos2::new(118.0, 404.0), Vec2::new(182.0, 38.0))
        );
        assert_eq!(
            frame.probe.scores,
            Rect::from_min_size(Pos2::new(314.0, 404.0), Vec2::new(142.0, 38.0))
        );
        assert_eq!(
            frame.texts,
            vec!["选择文件夹".to_owned(), "浏览开放古典".to_owned()]
        );

        let rect = screen(860.0, 620.0);
        let frame = welcome_frame(&ctx, rect, 0.0, None, egui::RawInput::default());
        assert_eq!(frame.probe.top, 176.0);
        assert_eq!(
            frame.probe.choose,
            Rect::from_min_size(Pos2::new(86.0, 334.0), Vec2::new(182.0, 38.0))
        );

        // A warning taller than the default gap still reserves its old top
        // inset and never pushes the welcome actions out of the window.
        let frame = welcome_frame(&ctx, rect, 100.0, None, egui::RawInput::default());
        assert_eq!(frame.probe.top, 192.0);
        assert!(frame.probe.choose.bottom() <= rect.bottom() - WELCOME_FAILURE_EDGE_GAP + 0.01);
    }

    #[test]
    fn welcome_failure_is_visible_and_controls_stay_reachable_at_supported_sizes() {
        let failure = WelcomeFailure::folder("这个文件夹现在不可用");
        for (width, height) in WELCOME_SIZES {
            let rect = screen(width, height);
            let ctx = welcome_context();
            let frame = welcome_frame(&ctx, rect, 0.0, Some(&failure), egui::RawInput::default());
            assert_eq!(frame.action, None);
            for wanted in [
                "上次的文件夹现在打不开",
                "这个文件夹现在不可用",
                "再试一次",
                "选择另一个文件夹",
                "浏览开放古典",
            ] {
                assert!(
                    frame.texts.iter().any(|text| text == wanted),
                    "{width}x{height}: missing painted text {wanted}: {:?}",
                    frame.texts
                );
            }
            assert_eq!(
                frame.probe.heading.as_deref(),
                Some("上次的文件夹现在打不开")
            );
            assert_eq!(frame.probe.message.as_deref(), Some("这个文件夹现在不可用"));
            assert!(!frame.probe.heading_elided);
            assert!(
                !frame.probe.message_elided,
                "{width}x{height}: the normal runtime reason must stay complete"
            );

            let panel = frame.probe.panel.expect("failure panel");
            let retry = frame.probe.retry.expect("retry hit rect");
            let choose = frame.probe.choose;
            let scores = frame.probe.scores;
            assert!(
                rect.contains_rect(panel),
                "{width}x{height}: panel outside window"
            );
            assert!(rect.contains_rect(choose));
            assert!(rect.contains_rect(scores));
            assert!(panel.contains_rect(retry));
            assert!(
                panel.bottom() <= choose.top() - 8.0,
                "{width}x{height}: panel overlaps the actions"
            );
            assert!(choose.right() < scores.left());
            assert!(
                choose.bottom() <= height - WELCOME_FAILURE_EDGE_GAP + 0.01,
                "{width}x{height}: actions leave the window"
            );
            assert!(
                choose.bottom() <= height - WELCOME_FAILURE_EDGE_GAP + 0.01,
                "{width}x{height}: actions leave the window"
            );
            let vignette = welcome_vignette_panel(rect);
            assert!(
                panel.right() <= vignette.left() - WELCOME_FAILURE_VIGNETTE_GAP + 0.01,
                "{width}x{height}: failure copy overlaps the brand vignette"
            );
            assert!(
                panel.top() >= frame.probe.top + WELCOME_ACTIONS_TOP + 1.0,
                "{width}x{height}: the block must sit below the tagline"
            );
            // egui expands hit tests by a 5 pt interaction radius. This gap
            // keeps the two real targets disjoint after that expansion.
            assert!(retry.bottom() + 10.0 < choose.top());
        }
    }

    #[test]
    fn welcome_failure_buttons_route_by_real_hits_and_default_copy_returns_on_success() {
        let rect = screen(1180.0, 760.0);
        let failure = WelcomeFailure::folder("这个文件夹现在不可用");
        let probe = welcome_frame(
            &welcome_context(),
            rect,
            0.0,
            Some(&failure),
            egui::RawInput::default(),
        )
        .probe;
        let retry = probe.retry.expect("retry hit rect");
        let choose = probe.choose;
        let scores = probe.scores;
        let panel = probe.panel.expect("failure panel");

        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                retry.center()
            ),
            Some(WelcomeAction::Retry)
        );
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                choose.center()
            ),
            Some(WelcomeAction::Choose)
        );
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                scores.center()
            ),
            Some(WelcomeAction::Scores)
        );
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                panel.center()
            ),
            None,
            "the failure card body is copy, not a dismiss or action target"
        );
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                Pos2::new(choose.left() + 20.0, probe.top + WELCOME_ACTIONS_TOP + 10.0)
            ),
            None,
            "the old choose location must not retain a hit region after the actions move"
        );
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                Some(&failure),
                Pos2::new(choose.center().x, (panel.bottom() + choose.top()) * 0.5)
            ),
            None,
            "the gap between the card and the actions belongs to neither"
        );

        // After success the block, its retry hit target and the alternate
        // label are gone; the original welcome geometry is back.
        let ctx = welcome_context();
        let recovered = welcome_frame(&ctx, rect, 0.0, None, egui::RawInput::default());
        assert!(recovered.probe.panel.is_none());
        assert!(recovered.probe.retry.is_none());
        assert_eq!(
            recovered.texts,
            vec!["选择文件夹".to_owned(), "浏览开放古典".to_owned()]
        );
        assert_eq!(recovered.probe.choose.top(), recovered.probe.top + 158.0);
        assert_eq!(
            click_welcome(
                &welcome_context(),
                rect,
                0.0,
                None,
                recovered.probe.choose.center()
            ),
            Some(WelcomeAction::Choose)
        );
    }

    #[test]
    fn welcome_failure_persists_across_frames_until_a_folder_opens() {
        let rect = screen(1180.0, 760.0);
        let error = "这个文件夹现在不可用";
        let mut recovery = WelcomeRecovery::default();
        let ctx = welcome_context();

        let first_failure = recovery
            .failure(Some(error))
            .expect("the snapshot error is visible");
        let first = welcome_frame(
            &ctx,
            rect,
            0.0,
            Some(&first_failure),
            egui::RawInput::default(),
        );
        let second = welcome_frame(
            &ctx,
            rect,
            0.0,
            Some(&first_failure),
            egui::RawInput::default(),
        );
        assert!(first
            .texts
            .iter()
            .any(|text| text == "上次的文件夹现在打不开"));
        assert_eq!(
            first.texts, second.texts,
            "the block is painted on the next frame"
        );
        assert_eq!(first.probe.choose, second.probe.choose);

        // Cancel is not success: the persistent block stays unchanged.
        recovery.chosen(false);
        let still = recovery
            .failure(Some(error))
            .expect("cancel keeps the failure");
        let third = welcome_frame(&ctx, rect, 0.0, Some(&still), egui::RawInput::default());
        assert_eq!(third.texts, first.texts);

        // Real success: no library error in the fresh snapshot and the block
        // (plus the alternate choose label) is gone.
        recovery.chosen(true);
        assert_eq!(recovery.failure(None), None);
        let cleared = welcome_frame(&ctx, rect, 0.0, None, egui::RawInput::default());
        assert!(cleared.probe.panel.is_none());
        assert!(cleared
            .texts
            .iter()
            .all(|text| text != "上次的文件夹现在打不开"
                && text != "再试一次"
                && text != "选择另一个文件夹"));
        assert_eq!(
            cleared.texts,
            vec!["选择文件夹".to_owned(), "浏览开放古典".to_owned()]
        );
        assert_eq!(
            cleared.probe.choose.top(),
            cleared.probe.top + WELCOME_ACTIONS_TOP
        );
    }

    #[test]
    fn welcome_long_failure_and_warning_stay_bounded_without_hiding_the_reason_start() {
        let long = format!(
            "这个文件夹现在不可用。{}",
            "系统返回：设备没有响应。".repeat(100)
        );
        let failure = WelcomeFailure::folder(&long);
        for (width, height) in [(860.0, 620.0), (1180.0, 760.0)] {
            let rect = screen(width, height);
            let ctx = welcome_context();
            let warning_height = 100.0;
            let frame = welcome_frame(
                &ctx,
                rect,
                warning_height,
                Some(&failure),
                egui::RawInput::default(),
            );
            let probe = &frame.probe;
            let panel = probe.panel.expect("long failure layout");
            assert!(
                probe.top >= 80.0 + warning_height + 12.0,
                "{width}x{height}: the storage warning still reserves its top space"
            );
            assert!(rect.contains_rect(panel));
            assert!(panel.bottom() <= probe.choose.top() - 8.0);
            assert!(probe.choose.bottom() <= height - WELCOME_FAILURE_EDGE_GAP + 0.01);
            assert!(probe
                .message
                .as_deref()
                .unwrap()
                .starts_with("这个文件夹现在不可用。"));
            assert!(
                probe.message_elided,
                "{width}x{height}: an oversized OS reason ends with an explicit omission mark"
            );
            assert_eq!(probe.heading.as_deref(), Some("上次的文件夹现在打不开"));
            assert!(frame.texts.iter().any(|text| text == "再试一次"));
            assert!(frame.texts.iter().any(|text| text == "选择另一个文件夹"));
        }
    }

    #[test]
    fn calm_empty_saved_folder_gets_its_own_heading_and_keeps_recovery_actions() {
        let failure = WelcomeFailure::empty_root();
        assert_eq!(failure.kind, WelcomeFailureKind::EmptyRoot);
        assert_eq!(failure.heading(), "已选的文件夹里现在没有可播放的音频");
        for (width, height) in WELCOME_SIZES {
            let rect = screen(width, height);
            let ctx = welcome_context();
            let frame = welcome_frame(&ctx, rect, 0.0, Some(&failure), egui::RawInput::default());
            assert_eq!(frame.action, None);
            for wanted in [
                "已选的文件夹里现在没有可播放的音频",
                "重新扫描、选择另一个文件夹，或先浏览开放古典都可以。",
                "再试一次",
                "选择另一个文件夹",
                "浏览开放古典",
            ] {
                assert!(
                    frame.texts.iter().any(|text| text == wanted),
                    "{width}x{height}: missing painted text {wanted}: {:?}",
                    frame.texts
                );
            }
            assert_eq!(
                frame.probe.heading.as_deref(),
                Some("已选的文件夹里现在没有可播放的音频")
            );
            assert!(
                !frame
                    .texts
                    .iter()
                    .any(|text| text == "上次的文件夹现在打不开"),
                "{width}x{height}: an empty saved folder is not an error opening it"
            );
            let panel = frame.probe.panel.expect("calm empty panel");
            assert!(rect.contains_rect(panel));
            assert!(panel.contains_rect(frame.probe.retry.expect("retry hit rect")));
            assert!(frame.probe.retry.is_some());
            assert!(panel.bottom() <= frame.probe.choose.top() - 8.0);
            assert!(rect.contains_rect(frame.probe.choose));
            assert!(rect.contains_rect(frame.probe.scores));
        }
    }

    #[test]
    fn calm_empty_gate_needs_a_saved_root_no_works_and_no_error() {
        // Saved folder, no library yet (empty scan) or an empty library.
        assert!(calm_empty_root_is_welcome(Some("D:\\音乐"), None, None));
        assert!(calm_empty_root_is_welcome(
            Some("D:\\音乐"),
            Some(false),
            None
        ));
        // Unselected folder, playable works, or an existing runtime error:
        // those states own the welcome page themselves.
        assert!(!calm_empty_root_is_welcome(None, None, None));
        assert!(!calm_empty_root_is_welcome(
            Some("D:\\音乐"),
            Some(true),
            None
        ));
        assert!(!calm_empty_root_is_welcome(
            Some("D:\\音乐"),
            None,
            Some("上次的文件夹现在打不开")
        ));
        assert!(!calm_empty_root_is_welcome(None, Some(false), None));
    }

    #[test]
    fn retrying_a_calm_empty_saved_root_does_not_turn_it_into_an_open_error() {
        let no_audio = crate::backend::library::NO_AUDIO_MESSAGE;
        assert!(retry_empty_root_stays_calm(true, no_audio));
        // The same runtime message is still an error when the user explicitly
        // chose an empty folder: that path never starts from the calm block.
        assert!(!retry_empty_root_stays_calm(false, no_audio));
        // A real rescan failure on the calm page keeps its error block.
        assert!(!retry_empty_root_stays_calm(true, "拒绝访问"));
    }
}

#[cfg(test)]
mod shell_helper_tests {
    use super::*;

    #[test]
    fn toast_starts_below_whatever_banner_and_warning_are_painted() {
        assert_eq!(toast_top(false, 0.0), 80.0);
        assert_eq!(toast_top(true, 0.0), 135.0);
        assert_eq!(toast_top(false, 40.0), 130.0);
        assert_eq!(toast_top(true, 40.0), 183.0);
        assert_eq!(toast_top(false, 100.0), 190.0);
        assert_eq!(toast_top(true, 100.0), 243.0);
    }

    #[test]
    fn volume_percent_clamps_and_rounds_to_whole_percent() {
        assert_eq!(volume_percent(0.0), 0);
        assert_eq!(volume_percent(0.254), 25);
        assert_eq!(volume_percent(0.256), 26);
        assert_eq!(volume_percent(0.5), 50);
        assert_eq!(volume_percent(1.0), 100);
        assert_eq!(volume_percent(1.4), 100);
        assert_eq!(volume_percent(-0.2), 0);
    }
}

#[cfg(test)]
mod ui_render_tests {
    use super::background_inbox_tests::{app_without_window, AppTestProfile};
    use super::*;
    use crate::backend::model::{LibraryView, TrackView};
    use crate::update::{Phase, UpdateView};

    fn raw_input(screen: Rect, time: f64) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            focused: true,
            ..Default::default()
        }
    }

    fn headless_context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx
    }

    fn text_shapes(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                out.push((text.galley.text().to_owned(), rect));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    text_shapes(shape, out);
                }
            }
            _ => {}
        }
    }

    fn text_entries(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect, Rect)> {
        let mut out = Vec::new();
        for clipped in shapes {
            let mut local = Vec::new();
            text_shapes(&clipped.shape, &mut local);
            for (text, rect) in local {
                out.push((text, rect, rect.intersect(clipped.clip_rect)));
            }
        }
        out
    }

    fn rect_shapes(shape: &egui::Shape, out: &mut Vec<(Rect, Color32)>) {
        match shape {
            egui::Shape::Rect(rect) => out.push((rect.rect, rect.fill)),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    rect_shapes(shape, out);
                }
            }
            _ => {}
        }
    }

    fn filled_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(Rect, Color32)> {
        let mut out = Vec::new();
        for clipped in shapes {
            let mut local = Vec::new();
            rect_shapes(&clipped.shape, &mut local);
            out.extend(local);
        }
        out
    }

    fn synthetic_track(id: &str, title: &str) -> TrackView {
        TrackView {
            id: id.to_owned(),
            title: title.to_owned(),
            audio_path: String::new(),
            subtitle_name: None,
            subtitle_status: String::new(),
            subtitle_error: None,
            cues: Vec::new(),
            offset_ms: 0.0,
            played: false,
        }
    }

    fn synthetic_work(index: usize, prefix: &str, track_count: usize) -> WorkView {
        let id = format!("{prefix}-{index:02}");
        let tracks = (1..=track_count)
            .map(|track| synthetic_track(&format!("{id}-t{track:02}"), &format!("TRACK{track:02}")))
            .collect();
        WorkView {
            id,
            title: format!("{prefix}WORK{index:02}"),
            directory: String::new(),
            tracks,
            artworks: Vec::new(),
            selected_art: None,
        }
    }

    fn install_library(app: &mut MuranApp, works: Vec<WorkView>, selected: &str, reveal: bool) {
        let track_id = works
            .iter()
            .find(|work| work.id == selected)
            .and_then(|work| work.tracks.first())
            .map(|track| track.id.clone());
        app.snapshot.library = Some(LibraryView {
            root: r"E:\fixtures\ui-library".into(),
            works,
        });
        app.snapshot.root = Some(r"E:\fixtures\ui-library".into());
        app.snapshot.playback.work_id = Some(selected.to_owned());
        app.snapshot.playback.track_id = track_id;
        app.snapshot.playback.playing = false;
        app.snapshot.playback.error = None;
        app.snapshot.playback.storage_warning = None;
        app.pages.expanded_work = Some(selected.to_owned());
        app.pages.art_page = 0;
        app.pages.library_rail_reveal = reveal;
    }

    fn page_shapes(
        app: &mut MuranApp,
        screen: Screen,
        rect: Rect,
        header_y: f32,
    ) -> Vec<egui::epaint::ClippedShape> {
        let ctx = headless_context();
        let content = Rect::from_min_max(Pos2::new(0.0, 64.0), rect.max);
        let output = ctx.run_ui(raw_input(rect, 0.0), |ui| match screen {
            Screen::Scores => app.scores(ui, content, header_y),
            Screen::Inbox => app.inbox(ui, content, header_y),
            Screen::Library => app.library(ui, content, header_y),
            Screen::Tuner => crate::tuner::page(app, ui, content, header_y),
            Screen::Preferences => app.preferences(ui, content, header_y),
            Screen::Room | Screen::Ripples => unreachable!("page_shapes is for tab pages"),
        });
        let shapes = output.shapes.clone();
        output.drop_without_applying_deltas();
        shapes
    }

    fn update_view_showing_ready() -> UpdateView {
        UpdateView {
            phase: Phase::Ready {
                version: "1.21.8".into(),
            },
            visible: true,
            enabled: true,
            failure: None,
            reinstall: false,
        }
    }

    #[test]
    fn subtitle_modal_frame_wraps_the_scrollable_body_at_both_supported_sizes() {
        let profile = AppTestProfile::new("subtitle-modal-render");
        let mut app = app_without_window(profile.path(), Screen::Room);
        app.pages.subtitle_open = true;
        for (width, height) in [(720.0_f32, 500.0_f32), (1180.0, 760.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let ctx = headless_context();
            let mut shapes = Vec::new();
            for frame in 0..3 {
                let output = ctx.run_ui(raw_input(screen, frame as f64 * 0.1), |ui| {
                    crate::pages::subtitle_modal(&mut app, ui.ctx());
                });
                shapes = output.shapes.clone();
                output.drop_without_applying_deltas();
            }
            let frame = filled_rects(&shapes)
                .into_iter()
                .filter(|(_, fill)| *fill == Color32::from_rgb(33, 20, 27))
                .map(|(rect, _)| rect)
                .max_by(|a, b| {
                    a.width()
                        .mul_add(a.height(), 0.0)
                        .partial_cmp(&b.width().mul_add(b.height(), 0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .expect("subtitle modal paints its warm frame");
            assert!(
                frame.height() > 300.0,
                "{width}x{height}: modal frame {frame:?} must wrap the scroll body, not just the empty cursor row"
            );
            assert!(
                frame.top() >= 0.0 && frame.bottom() <= height,
                "{width}x{height}: modal frame leaves the window: {frame:?}"
            );
            assert!(
                text_entries(&shapes)
                    .iter()
                    .any(|(text, _, _)| text.contains("字幕与跟读")),
                "{width}x{height}: modal title is not painted inside the wrapped body"
            );
            // The body is taller than the wrapped viewport at both supported
            // sizes; scrolling over the modal must bring the bottom rhythm
            // control fully into view without any text leaking outside the
            // frame. This is what a clipped, unwrapped sheet would fail.
            let mut reached = false;
            let mut time = 1.0;
            for _ in 0..120 {
                time += 1.0 / 60.0;
                let mut input = raw_input(screen, time);
                input.events = vec![
                    egui::Event::PointerMoved(frame.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, -120.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                let output = ctx.run_ui(input, |ui| {
                    crate::pages::subtitle_modal(&mut app, ui.ctx());
                });
                let entries = text_entries(&output.shapes);
                output.drop_without_applying_deltas();
                if entries.iter().any(|(text, shape, visible)| {
                    text.contains("跟读这一句")
                        && visible.height() >= shape.height() - 0.5
                        && visible.top() >= frame.top()
                        && visible.bottom() <= frame.bottom()
                }) {
                    reached = true;
                    break;
                }
            }
            assert!(
                reached,
                "{width}x{height}: scrolling the modal body could not reveal the bottom control inside {frame:?}"
            );
        }
    }

    #[test]
    fn library_track_text_is_clipped_to_the_track_scroll_viewport() {
        let profile = AppTestProfile::new("library-track-clip");
        let mut app = app_without_window(profile.path(), Screen::Library);
        install_library(
            &mut app,
            vec![synthetic_work(1, "CLIP", 8)],
            "CLIP-01",
            false,
        );
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0));
        let shapes = page_shapes(&mut app, Screen::Library, screen, PAGE_HEADER_TOP);
        let list_bottom = 500.0 - 22.0 - 46.0;
        let tracks: Vec<_> = text_entries(&shapes)
            .into_iter()
            .filter(|(text, _, _)| text.contains("TRACK"))
            .collect();
        let overflowing: Vec<_> = tracks
            .iter()
            .filter(|(_, shape_rect, _)| shape_rect.bottom() > list_bottom + 0.5)
            .collect();
        assert!(
            !overflowing.is_empty(),
            "the 720x500 track viewport should partially expose a second row whose text would otherwise extend below it"
        );
        for (text, shape_rect, visible_rect) in &tracks {
            assert!(
                visible_rect.bottom() <= list_bottom + 0.5,
                "track text {text:?} at {shape_rect:?} is still visible down to {:?}, past the scroll viewport bottom {list_bottom}",
                visible_rect.bottom()
            );
        }
    }

    #[test]
    fn library_rail_scrolls_the_selected_work_into_view() {
        let profile = AppTestProfile::new("library-rail-reveal");
        let mut app = app_without_window(profile.path(), Screen::Library);
        let works: Vec<_> = (1..=12)
            .map(|index| synthetic_work(index, "RAIL", 1))
            .collect();
        install_library(&mut app, works, "RAIL-12", true);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let content = Rect::from_min_max(Pos2::new(0.0, 64.0), screen.max);
        let ctx = headless_context();
        let mut shapes = Vec::new();
        for frame in 0..6 {
            let output = ctx.run_ui(raw_input(screen, frame as f64 * 0.1), |ui| {
                app.library(ui, content, PAGE_HEADER_TOP);
            });
            shapes = output.shapes.clone();
            output.drop_without_applying_deltas();
        }
        let selected_in_rail = text_entries(&shapes).into_iter().any(|(text, _, visible)| {
            text.contains("RAILWORK12") && visible.width() > 0.0 && visible.left() < 300.0
        });
        assert!(
            selected_in_rail,
            "the selected work's rail row must be scrolled into view; detail title alone is not enough"
        );
        assert!(
            !app.pages.library_rail_reveal,
            "the reveal request should clear once the selected row is visible"
        );
    }

    #[test]
    fn library_empty_state_names_an_unavailable_root_and_keeps_calm_empty_copy() {
        let profile = AppTestProfile::new("library-empty-root");
        let mut app = app_without_window(profile.path(), Screen::Library);
        app.snapshot.library = None;
        app.snapshot.root = Some(r"E:\fixtures\missing-library".into());
        app.snapshot.playback.error = Some("这个聆听文件夹现在不可用".into());
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0));
        let shapes = page_shapes(&mut app, Screen::Library, screen, PAGE_HEADER_TOP);
        let texts: Vec<String> = text_entries(&shapes)
            .into_iter()
            .map(|(text, _, _)| text)
            .collect();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("上次的文件夹现在打不开")),
            "an unavailable root must use the welcome page's folder-failure wording: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("这个聆听文件夹现在不可用")),
            "the library empty state should retain the runtime's folder reason"
        );
        assert!(
            !texts.iter().any(|text| text.contains("这里还没有作品")),
            "a missing folder must not be described as an ordinary empty folder"
        );

        app.snapshot.playback.error = None;
        let shapes = page_shapes(&mut app, Screen::Library, screen, PAGE_HEADER_TOP);
        let texts: Vec<String> = text_entries(&shapes)
            .into_iter()
            .map(|(text, _, _)| text)
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("这里还没有作品")),
            "a saved, calmly empty folder keeps the empty-library copy: {texts:?}"
        );
    }

    #[test]
    fn tuner_stats_row_and_spatial_card_do_not_overlap_in_real_paint() {
        let profile = AppTestProfile::new("tuner-paint");
        let mut app = app_without_window(profile.path(), Screen::Tuner);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let shapes = page_shapes(&mut app, Screen::Tuner, screen, PAGE_HEADER_TOP);
        let rects = filled_rects(&shapes);
        let stat_fill = theme::alpha(theme::PAPER, 0.035);
        let stats: Vec<Rect> = rects
            .iter()
            .filter(|(rect, fill)| *fill == stat_fill && (rect.height() - 62.0).abs() < 0.5)
            .map(|(rect, _)| *rect)
            .collect();
        assert_eq!(
            stats.len(),
            4,
            "expected the four tuner stat cells in the paint list, got {stats:?}"
        );
        let stats_bottom = stats
            .iter()
            .map(|rect| rect.bottom())
            .fold(f32::MIN, f32::max);
        let control_fill = Color32::from_rgba_unmultiplied(30, 17, 25, 214);
        let control = rects
            .iter()
            .filter(|(_, fill)| *fill == control_fill)
            .map(|(rect, _)| *rect)
            .max_by(|a, b| {
                a.width()
                    .partial_cmp(&b.width())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("the spatial control card is painted");
        assert!(
            control.top() >= stats_bottom + 8.0,
            "spatial card top {} must clear the stats row bottom {stats_bottom} by at least 8px",
            control.top()
        );
        let last_note = text_entries(&shapes)
            .into_iter()
            .find(|(text, _, _)| text.contains("只作用于调音"))
            .expect("the last stat cell's note is painted");
        assert!(
            control.top() >= last_note.2.bottom() + 8.0,
            "spatial card top {} must stay below the last stat note bottom {}",
            control.top(),
            last_note.2.bottom()
        );
    }

    #[test]
    fn update_banner_never_overlaps_tab_headings_or_controls_at_supported_sizes() {
        let view = update_view_showing_ready();
        for (width, height) in [(720.0_f32, 500.0_f32), (1180.0, 760.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let ctx = headless_context();
            let mut banner_rect = None;
            let output = ctx.run_ui(raw_input(screen, 0.0), |ui| {
                banner_rect = update::banner(ui.ctx(), screen, &view).rect;
            });
            output.drop_without_applying_deltas();
            let banner = banner_rect.expect("ready update banner paints a rect");
            let header_y = page_header_y(Some(banner.bottom()));
            assert!(header_y > banner.bottom());

            let profile = AppTestProfile::new("banner-pages");
            let mut app = app_without_window(profile.path(), Screen::Room);
            install_library(
                &mut app,
                vec![synthetic_work(1, "BANNER", 2)],
                "BANNER-01",
                false,
            );
            for screen_name in [
                Screen::Scores,
                Screen::Inbox,
                Screen::Library,
                Screen::Tuner,
                Screen::Preferences,
            ] {
                let shapes = page_shapes(&mut app, screen_name, screen, header_y);
                for (text, shape_rect, visible) in text_entries(&shapes) {
                    if visible.width() > 0.0 && visible.height() > 0.0 && banner.intersects(visible)
                    {
                        panic!(
                            "{width}x{height} {screen_name:?}: page text {text:?} at {shape_rect:?} (visible {visible:?}) is painted under the update banner {banner:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn update_banner_reserves_room_art_welcome_copy_and_storage_warning() {
        let banner_bottom = 125.0;
        let header_y = page_header_y(Some(banner_bottom));
        let rect = Rect::from_min_max(Pos2::new(0.0, 64.0), Pos2::new(1180.0, 760.0));
        let reserve = (header_y - ROOM_ART_TOP).max(0.0);
        let stage = room_stage_with_reserve(rect, 0.0, ROOM_ART_ASPECT, reserve);
        assert!(
            stage.art.top() >= header_y,
            "room artwork top {} must clear the banner floor {header_y}",
            stage.art.top()
        );
        let warning_height = 30.0;
        let stage_with_warning =
            room_stage_with_reserve(rect, warning_height, ROOM_ART_ASPECT, reserve);
        assert!(
            stage_with_warning.art.top() >= header_y + warning_height + 8.0 - 0.01,
            "room artwork must also clear the warning moved below the banner"
        );

        let ctx = headless_context();
        let mut welcome_top = 0.0;
        let output = ctx.run_ui(raw_input(rect, 0.0), |ui| {
            let layout =
                welcome_layout(ui.painter(), rect, warning_height, None, header_y, header_y);
            welcome_top = layout.top;
        });
        output.drop_without_applying_deltas();
        assert!(
            welcome_top >= header_y + warning_height + 12.0 - 0.01,
            "welcome copy top {welcome_top} must sit below a storage warning moved under the banner"
        );

        let profile = AppTestProfile::new("banner-room-warning");
        let mut app = app_without_window(profile.path(), Screen::Room);
        install_library(
            &mut app,
            vec![synthetic_work(1, "ROOM", 2)],
            "ROOM-01",
            false,
        );
        app.snapshot.playback.storage_warning = Some("合成存储警告：剩余空间不足".into());
        let ctx = headless_context();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let output = ctx.run_ui(raw_input(screen, 0.0), |ui| {
            app.room(ui, screen, false, header_y);
        });
        let warning = text_entries(&output.shapes)
            .into_iter()
            .find(|(text, _, _)| text.contains("合成存储警告"))
            .expect("room paints the moved storage warning");
        output.drop_without_applying_deltas();
        assert!(
            warning.1.top() >= banner_bottom + PAGE_BANNER_GAP - 0.01,
            "storage warning at {:?} must start under the banner band ending at {banner_bottom}",
            warning.1
        );
    }
}
