//! The non-listening rooms of the native shell. Every button here calls the
//! shared production runtime directly; nothing is previewed with fake data.

use crate::app::{MuranApp, Screen};
use crate::backend::classical::{self, ClassicalEdition, ClassicalProgress};
use crate::backend::download::{
    TransferInspection, TransferOptionView, TransferPlan, TransferView,
};
use crate::backend::model::DeleteOutcome;
use crate::backend::NativeEvents;
use crate::theme::{self, alpha};
use crate::widgets::{self, ButtonKind};
use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// Map a completed transfer's catalogue folder to the library's stable work
/// id. The two identifiers intentionally differ: the receiver names a folder,
/// while the library addresses its canonical directory by content hash.
pub(crate) fn received_work_id(
    library: &crate::backend::model::LibraryView,
    folder_name: &str,
) -> Option<String> {
    let wanted = std::path::Path::new(&library.root).join(folder_name);
    library
        .works
        .iter()
        .find(|work| std::path::Path::new(&work.directory) == wanted)
        .map(|work| work.id.clone())
}

pub enum InboxMessage {
    Inspected(Result<TransferInspection, String>),
    Planned(Result<TransferPlan, String>),
}

pub enum LibraryMessage {
    Deleted(Result<DeleteOutcome, String>),
}

const RECEPTION_EMPTY_BODY: &str = "从右侧粘贴作品地址开始。";
const RECEPTION_INPUT_LABEL: &str = "作品地址";
const RECEPTION_PLACEHOLDER: &str = "粘贴地址…";
const RECEPTION_NEUTRAL_ERROR: &str = "这次没能完成，请检查后稍后再试。";
const RECEPTION_RESELECT_ERROR: &str = "请重新选择音频：这份作品的目录已经和刚才不一样了。";
const UNNAMED_WORK: &str = "未命名作品";
const TRANSFER_LOCAL_FILE_NOTICE: &str = "收件台只认 asmr.one 的作品地址，不收本地文件。";
const TRANSFER_NOT_INBOX_NOTICE: &str = "请先打开收件台，再把作品地址拖进来。";
const TRANSFER_BUSY_NOTICE: &str = "正在查看上一部作品，请稍候再拖。";
const TRANSFER_EMPTY_TEXT_NOTICE: &str =
    "没有读到链接。请拖作品页的地址，或点右上角收件，把地址粘贴进去。";
const TRANSFER_INVALID_SHORTCUT_NOTICE: &str =
    "这个快捷方式里没有读到网页地址；请直接拖作品页的地址。";
const TRANSFER_WRONG_WORK_NOTICE: &str =
    "没有从拖入的地址里认出 asmr.one 的作品。请拖作品页的地址（像 asmr.one/work/RJ……）。";
const MAX_URL_SHORTCUT_BYTES: u64 = 64 * 1024;

/// Windows browsers commonly hand a dragged link to a native drop target as a
/// temporary Internet Shortcut (`.url`), while winit exposes only that file's
/// path. Read the shortcut's URL field, not arbitrary local files. A raw path
/// can also carry a textual HTTP URL when a drag source supplies it via HDROP.
/// Neither case makes a normal file path into a link.
#[derive(Debug, PartialEq, Eq)]
enum DroppedPath {
    Link(String),
    InvalidShortcut,
    LocalFile,
}

fn is_http_link(text: &str) -> bool {
    if text.is_empty()
        || text.len() > 8 * 1024
        || text.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        !host.is_empty() && !host.contains('\\')
    })
}

fn utf16_bytes(bytes: &[u8], big_endian: bool) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| {
            if big_endian {
                u16::from_be_bytes([pair[0], pair[1]])
            } else {
                u16::from_le_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&units).ok()
}

fn shortcut_text(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16_bytes(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16_bytes(rest, true);
    }
    String::from_utf8(bytes.to_vec()).ok()
}

fn internet_shortcut_url(text: &str) -> Option<String> {
    let mut in_shortcut = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_shortcut = line[1..line.len() - 1]
                .trim()
                .eq_ignore_ascii_case("InternetShortcut");
            continue;
        }
        if !in_shortcut {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("URL") {
            let value = value.trim();
            return is_http_link(value).then(|| value.to_owned());
        }
    }
    None
}

fn read_url_shortcut(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_URL_SHORTCUT_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    std::fs::File::open(path)
        .ok()?
        .take(MAX_URL_SHORTCUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_URL_SHORTCUT_BYTES {
        return None;
    }
    let text = shortcut_text(&bytes)?;
    internet_shortcut_url(&text)
}

fn classify_dropped_path(path: &Path) -> DroppedPath {
    if let Some(raw) = path.to_str().map(str::trim).filter(|raw| is_http_link(raw)) {
        return DroppedPath::Link(raw.to_owned());
    }
    let is_shortcut = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("url"));
    if is_shortcut {
        return match read_url_shortcut(path) {
            Some(url) => DroppedPath::Link(url),
            None => DroppedPath::InvalidShortcut,
        };
    }
    DroppedPath::LocalFile
}

fn transfer_drop_overlay(ctx: &egui::Context, inspecting: bool) {
    let overlay = ctx.viewport_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("muran-transfer-drop-overlay"),
    ));
    painter.rect_filled(
        overlay,
        0.0,
        Color32::from_rgba_unmultiplied(10, 5, 10, 196),
    );
    let card = Rect::from_center_size(
        overlay.center(),
        Vec2::new((overlay.width() - 48.0).min(600.0).max(280.0), 224.0),
    );
    let wash = Color32::from_rgba_unmultiplied(38, 23, 32, 248);
    painter.rect_filled(card, 24.0, wash);
    painter.rect_stroke(
        card,
        24.0,
        Stroke::new(1.5, alpha(theme::COPPER, 0.85)),
        StrokeKind::Inside,
    );
    let center = card.center();
    painter.text(
        Pos2::new(center.x, center.y - 68.0),
        Align2::CENTER_CENTER,
        "收件",
        theme::ui(11.5),
        theme::COPPER,
    );
    painter.text(
        Pos2::new(center.x, center.y - 27.0),
        Align2::CENTER_CENTER,
        if inspecting {
            "正在看作品目录…"
        } else {
            "松手，收进幕间"
        },
        theme::display(30.0),
        theme::PAPER,
    );
    widgets::divider(
        &painter,
        center.y + 10.0,
        card.left() + 46.0,
        card.right() - 46.0,
    );
    let description = "asmr.one 的作品地址 · 选音质，匹配的字幕、插画和资料一起收";
    let galley = painter.layout(
        description.to_owned(),
        theme::ui(13.0),
        theme::MUTED,
        (card.width() - 72.0).max(180.0),
    );
    painter.galley(
        Pos2::new(center.x - galley.size().x / 2.0, center.y + 27.0),
        galley,
        theme::MUTED,
    );
}

fn note_submit_enabled(draft: &str, has_track: bool) -> bool {
    has_track && draft.chars().count() <= 800
}

fn note_submit_label(draft: &str) -> &'static str {
    if draft.trim().is_empty() {
        "夹一张书签"
    } else {
        "留在旁注架"
    }
}

fn note_saved_notice(written_note: bool) -> &'static str {
    if written_note {
        "这一念，已经收进旁注架。"
    } else {
        "这一刻，已经夹好书签。"
    }
}

fn note_edit_save_enabled(draft: &str) -> bool {
    draft.chars().count() <= 800
}

fn consume_note_submit_shortcut(ui: &mut Ui, response: &Response) -> bool {
    response.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
}

fn journal_note_text(note: &crate::backend::model::Annotation) -> &str {
    if !note.note.is_empty() {
        &note.note
    } else if !note.line.is_empty() {
        &note.line
    } else {
        &note.track_title
    }
}

fn journal_day_notes<'a>(
    notes: &'a [crate::backend::model::Annotation],
    date: &str,
) -> Vec<&'a crate::backend::model::Annotation> {
    // Keep snapshot order: the legacy panel filters by local day without
    // sorting. The global notes shelf has its own separate list.
    notes.iter().filter(|note| note.day == date).collect()
}

fn journal_stop_label(position_ms: f64) -> String {
    // Match the legacy formatTime: clamp at zero, floor milliseconds to whole
    // seconds, and drop below one second. This is the stored resting place of
    // the track, not its listened duration or the current engine position.
    let seconds = position_ms.max(0.0).floor() as u64 / 1000;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("停在 {hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("停在 {minutes}:{seconds:02}")
    }
}

/// The shared receiver and its older shell have their own diagnostic copy.
/// Do not pass that raw copy through the hidden native entrance: action
/// failures all get one useful, source-independent recovery sentence. The
/// only exception is the exact, backend-typed reselect request; arbitrary
/// diagnostics that merely share its prefix are not trusted user copy.
fn reception_error(detail: String) -> String {
    if detail == RECEPTION_RESELECT_ERROR {
        return detail;
    }
    RECEPTION_NEUTRAL_ERROR.to_owned()
}

/// Only a failed transfer or a terminal card with a cleanup problem owns the
/// card's error copy and error colour. A pause is resumable state: even if a
/// legacy manifest left a diagnostic in its `error` slot, it must not turn
/// the paused card red. Diagnostics from failed workers can contain local
/// paths or catalogue ids, so they pass through `reception_error` before the
/// canvas ever sees them; a failed card with no detail still gets that safe
/// recovery sentence instead of silently losing its failure treatment.
fn reception_task_problem(task: &TransferView) -> Option<String> {
    match task.status.as_str() {
        "failed" => Some(task.error.as_deref().map_or_else(
            || RECEPTION_NEUTRAL_ERROR.to_owned(),
            |detail| reception_error(detail.to_owned()),
        )),
        "done" | "cancelled" => task
            .error
            .as_deref()
            .map(|detail| reception_error(detail.to_owned())),
        _ => None,
    }
}

fn internal_reference_label(text: &str) -> bool {
    let bytes = text.trim().as_bytes();
    if bytes.len() < 10
        || !bytes[..2].eq_ignore_ascii_case(b"rj")
        || !bytes[2..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let suffix = &bytes[10..];
    suffix.is_empty()
        || (suffix.starts_with(b" (")
            && suffix.ends_with(b")")
            && suffix.len() > 3
            && suffix[2..suffix.len() - 1].iter().all(u8::is_ascii_digit))
}
pub(crate) fn work_title_for_display(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() || internal_reference_label(title) {
        UNNAMED_WORK.to_owned()
    } else {
        title.to_owned()
    }
}
pub(crate) fn scrub_internal_references(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at + 10 <= bytes.len() {
        let label = &bytes[at..at + 10];
        if label[..2].eq_ignore_ascii_case(b"rj") && label[2..].iter().all(u8::is_ascii_digit) {
            output.push_str(&text[copied..at]);
            output.push_str(UNNAMED_WORK);
            at += 10;
            copied = at;
        } else {
            at += 1;
        }
    }
    output.push_str(&text[copied..]);
    output
}
pub(crate) fn contains_internal_reference(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(10).any(|label| {
        label[..2].eq_ignore_ascii_case(b"rj") && label[2..].iter().all(u8::is_ascii_digit)
    })
}

/// A work whose title was absent is named after its internal receiver id.
/// Keep those ids in the model and on disk, not on the native canvas. A real
/// catalogue title that merely happens to differ from the id is untouched.
fn displayed_title(title: &str, internal_names: &[&str]) -> String {
    let title = title.trim();
    if internal_names
        .iter()
        .any(|name| !name.trim().is_empty() && title.eq_ignore_ascii_case(name.trim()))
    {
        UNNAMED_WORK.to_owned()
    } else {
        work_title_for_display(title)
    }
}

fn library_title(work: &crate::backend::model::WorkView) -> String {
    work_title_for_display(&work.title)
}

fn reception_subtitle(task: &TransferView) -> String {
    let mut sub = format!("{}  ·  {} 首音频", task.option_label, task.audio_files);
    if task.supplementary_files > 0 {
        sub.push_str(&format!("  ·  {} 份随附", task.supplementary_files));
    }
    sub
}

fn inspection_summary(inspection: &TransferInspection) -> String {
    format!(
        "{}  ·  {} 个可选音频目录 · 可多选",
        if inspection.existing_folder {
            "聆听文件夹里已有一处同名位置"
        } else {
            "会放进新的作品文件夹"
        },
        inspection.options.len()
    )
}

fn chosen_option_ids(chosen: &str) -> Vec<&str> {
    chosen
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect()
}

fn option_is_chosen(chosen: &str, id: &str) -> bool {
    chosen_option_ids(chosen).contains(&id)
}

fn toggle_option_choice(chosen: &str, id: &str) -> String {
    let mut ids = chosen_option_ids(chosen);
    if let Some(index) = ids.iter().position(|existing| *existing == id) {
        ids.remove(index);
    } else {
        ids.push(id);
    }
    ids.join(",")
}

fn all_option_ids(options: &[TransferOptionView]) -> String {
    options
        .iter()
        .map(|option| option.id.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn coverage_message(chosen: &str, options: &[TransferOptionView]) -> String {
    let selected = options
        .iter()
        .filter(|option| option_is_chosen(chosen, &option.id))
        .count();
    if selected == 0 {
        return "至少选择一个音频目录，下载才会开始。".into();
    }
    if selected == options.len() {
        return "已选全部音频目录；字幕、插画和资料随作品核对，全部无误后入馆。".into();
    }
    // This is a fixed-height footer below the scroll area. Do not enumerate
    // arbitrary option labels here: with many options the paragraph would
    // wrap over the download buttons. The rows themselves already show which
    // boxes are checked; the footer only needs counts and the download scope.
    format!(
        "已选 {selected} / {} 个目录；只下载已选目录，不会加入未选目录的音频。",
        options.len()
    )
}

const INBOX_OPTION_ROW_HEIGHT: f32 = 68.0;
const INBOX_OPTION_GAP: f32 = 7.0;

/// Paint one receiver option with its scroll area's painter. The caller's
/// painter is clipped to the whole page, not to the scrolling viewport; using
/// it here would draw rows over the fixed heading and footer once scrolled.
fn inbox_option_row(
    ui: &mut Ui,
    option: &TransferOptionView,
    chosen: bool,
    first: bool,
    planning: bool,
    width: f32,
) -> bool {
    let (row, _) =
        ui.allocate_exact_size(Vec2::new(width, INBOX_OPTION_ROW_HEIGHT), Sense::hover());
    let resp = ui.interact(
        row,
        ui.scope_id().with(("inbox-option", option.id.as_str())),
        if planning {
            Sense::hover()
        } else {
            Sense::click()
        },
    );
    let painter = ui.painter();
    let hovered = resp.hovered() && !planning;
    painter.rect_filled(
        row,
        10.0,
        if chosen {
            alpha(theme::COPPER, 0.105)
        } else if hovered {
            alpha(theme::PAPER, 0.06)
        } else {
            alpha(theme::PAPER, 0.026)
        },
    );
    painter.rect_stroke(
        row,
        10.0,
        Stroke::new(
            1.0,
            if chosen {
                alpha(theme::COPPER, 0.55)
            } else {
                alpha(theme::PAPER, 0.075)
            },
        ),
        StrokeKind::Inside,
    );
    let check = Rect::from_center_size(
        Pos2::new(row.left() + 25.0, row.center().y),
        Vec2::splat(17.0),
    );
    if chosen {
        painter.rect_filled(check, 4.0, theme::COPPER_BRIGHT);
        painter.line_segment(
            [
                Pos2::new(check.left() + 4.0, check.center().y),
                Pos2::new(check.center().x - 0.5, check.bottom() - 4.0),
            ],
            Stroke::new(1.6, Color32::from_rgb(32, 19, 28)),
        );
        painter.line_segment(
            [
                Pos2::new(check.center().x - 0.5, check.bottom() - 4.0),
                Pos2::new(check.right() - 3.5, check.top() + 4.0),
            ],
            Stroke::new(1.6, Color32::from_rgb(32, 19, 28)),
        );
    }
    painter.rect_stroke(
        check,
        4.0,
        Stroke::new(
            1.3,
            if chosen {
                theme::COPPER_BRIGHT
            } else {
                alpha(theme::PAPER, 0.32)
            },
        ),
        StrokeKind::Inside,
    );
    painter.text(
        Pos2::new(row.left() + 47.0, row.top() + 10.0),
        Align2::LEFT_TOP,
        &option.label,
        theme::ui(14.0),
        if chosen {
            theme::COPPER_BRIGHT
        } else {
            theme::PAPER
        },
    );
    let e = &option.extras;
    let mut extra = format!("{}  ·  {} 首音频", option.format, option.file_count);
    let mut extras_parts = Vec::new();
    if e.images > 0 {
        extras_parts.push(format!("{} 张插画", e.images));
    }
    if e.subtitles > 0 {
        extras_parts.push(format!("{} 份字幕", e.subtitles));
    }
    if e.documents > 0 {
        extras_parts.push(format!("{} 份资料", e.documents));
    }
    if !extras_parts.is_empty() {
        extra.push_str(&format!("  ·  随附 {}", extras_parts.join(" / ")));
    }
    widgets::clipped_text(
        painter,
        Pos2::new(row.left() + 47.0, row.top() + 30.0),
        &extra,
        theme::ui(10.5),
        theme::MUTED,
        width - 240.0,
    );
    if !e.skipped_subtitles.is_empty() {
        let warning = format!(
            "字幕每轨仅取首份 · 未下载：{}",
            e.skipped_subtitles.join("、")
        );
        widgets::clipped_text(
            painter,
            Pos2::new(row.left() + 47.0, row.top() + 46.0),
            &warning,
            theme::ui(9.5),
            Color32::from_rgb(228, 157, 140),
            width - 240.0,
        );
        let _ = resp.clone().on_hover_text(warning);
    }
    let size_text = theme::fmt_bytes(option.total_bytes.saturating_add(e.total_bytes));
    painter.text(
        Pos2::new(row.right() - 23.0, row.center().y),
        Align2::RIGHT_CENTER,
        &size_text,
        theme::ui(15.0),
        if chosen {
            theme::COPPER_BRIGHT
        } else {
            theme::PAPER
        },
    );
    if first && chosen {
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(row.right() - 62.0, row.top() + 8.0),
                Vec2::new(36.0, 18.0),
            ),
            4.0,
            alpha(theme::COPPER, 0.18),
        );
        painter.text(
            Pos2::new(row.right() - 44.0, row.top() + 17.0),
            Align2::CENTER_CENTER,
            "默认",
            theme::ui(9.0),
            theme::COPPER,
        );
    }
    resp.clicked() && !planning
}

fn folder_change_notice(previous: Option<&str>, next: Option<&str>) -> &'static str {
    if previous == next {
        // Choosing cancel in the native folder dialog returns the current
        // snapshot unchanged. Picking the very same folder again also leaves
        // the root unchanged, so never claim that it was replaced.
        "聆听文件夹未更换。"
    } else if previous.is_none() {
        "已选择聆听文件夹。"
    } else if next.is_none() {
        "聆听文件夹已停用。"
    } else {
        "聆听文件夹已更换，馆藏已重扫。"
    }
}

/// Count catalogue entries, not the recording's individual tracks. A
/// multi-track edition is still one row in its composer and series.
fn tally_edition_group(rows: &mut Vec<(String, String, u64)>, en: &str, zh: &str) {
    if let Some(row) = rows.iter_mut().find(|row| row.0 == en) {
        row.2 += 1;
    } else {
        rows.push((en.to_owned(), zh.to_owned(), 1));
    }
}

fn scores_matches_query(edition: &ClassicalEdition, query: &str) -> bool {
    edition.title_zh.to_lowercase().contains(query)
        || edition.title_en.to_lowercase().contains(query)
        || edition.composer_zh.to_lowercase().contains(query)
        || edition.composer_en.to_lowercase().contains(query)
        || edition.series_zh.to_lowercase().contains(query)
        || edition.series_en.to_lowercase().contains(query)
        || edition.performer.to_lowercase().contains(query)
        || edition.id.to_lowercase().contains(query)
}

/// Case-insensitive natural title order: number runs compare numerically, so
/// "No. 2" precedes "No. 10" and the 32 sonatas stay in reading order.
fn score_title_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut ai, mut bi) = (0, 0);
    while ai < ab.len() && bi < bb.len() {
        let (ad, bd) = (ab[ai].is_ascii_digit(), bb[bi].is_ascii_digit());
        let (mut ae, mut be) = (ai, bi);
        if ad && bd {
            while ae < ab.len() && ab[ae].is_ascii_digit() {
                ae += 1;
            }
            while be < bb.len() && bb[be].is_ascii_digit() {
                be += 1;
            }
            let an = a[ai..ae].trim_start_matches('0');
            let bn = b[bi..be].trim_start_matches('0');
            let order = an
                .len()
                .cmp(&bn.len())
                .then_with(|| an.cmp(bn))
                .then_with(|| (ae - ai).cmp(&(be - bi)));
            if order != std::cmp::Ordering::Equal {
                return order;
            }
        } else {
            while ae < ab.len() && !ab[ae].is_ascii_digit() {
                ae += 1;
            }
            while be < bb.len() && !bb[be].is_ascii_digit() {
                be += 1;
            }
            let order = ab[ai..ae].cmp(&bb[bi..be]);
            if order != std::cmp::Ordering::Equal {
                return order;
            }
        }
        ai = ae;
        bi = be;
    }
    ab.len().cmp(&bb.len())
}

fn scores_search_results(editions: &[ClassicalEdition], query: &str) -> Vec<ClassicalEdition> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<_> = editions
        .iter()
        .filter(|edition| scores_matches_query(edition, &query))
        .cloned()
        .collect();
    rows.sort_by(|a, b| {
        a.composer_en
            .cmp(&b.composer_en)
            .then_with(|| a.series_en.cmp(&b.series_en))
            .then_with(|| score_title_cmp(&a.title_en, &b.title_en))
    });
    rows
}

fn scores_browse_results(
    editions: &[ClassicalEdition],
    composer: &str,
    series: &str,
) -> Vec<ClassicalEdition> {
    let mut rows: Vec<_> = editions
        .iter()
        .filter(|edition| {
            (composer.is_empty() || edition.composer_en == composer)
                && (composer.is_empty() || series.is_empty() || edition.series_en == series)
        })
        .cloned()
        .collect();
    rows.sort_by(|a, b| score_title_cmp(&a.title_en, &b.title_en));
    rows
}

/// Keep the visible list and the detail pane on the same choice. A typed
/// search is flat (browse filters are ignored); an empty search follows the
/// active composer/series. A user-chosen result stays selected while it is
/// still visible; otherwise the first visible item replaces it. Zero results
/// clear the selection so no previous edition can leak into the empty state.
fn reconcile_scores_selection(
    selected: &mut String,
    search: &str,
    composer: &str,
    series: &str,
    editions: &[ClassicalEdition],
) {
    let visible = if search.trim().is_empty() {
        scores_browse_results(editions, composer, series)
    } else {
        scores_search_results(editions, search)
    };
    let Some(first) = visible.first() else {
        selected.clear();
        return;
    };
    if !visible.iter().any(|edition| edition.id == *selected) {
        *selected = first.id.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::download::{TransferExtrasView, TransferOptionView};
    use std::path::PathBuf;

    #[test]
    fn minimum_viewport_keeps_scores_hero_text_beside_the_browse_column() {
        for (width, bottom) in [
            (720.0_f32, 500.0_f32),
            (720.0, 760.0),
            (860.0, 500.0),
            (860.0, 620.0),
            (1040.0, 760.0),
            (1180.0, 760.0),
        ] {
            let layout = scores_layout(width, bottom);
            assert!(layout.info_w >= 210.0, "{width}x{bottom}: {:?}", layout);
            assert!(
                layout.info_x + layout.info_w <= layout.list_x - 15.0,
                "{width}x{bottom}: title copy must stop before the catalogue column: {:?}",
                layout
            );
            assert!(layout.info_x > 48.0 + layout.cover_side);
            assert!(layout.list_x + layout.list_w <= width - 47.0);
            assert!(layout.cover_side >= 118.0);
        }
        assert_eq!(scores_layout(720.0, 500.0).top, 180.0);
        assert_eq!(scores_layout(1180.0, 760.0).top, 218.0);
    }

    #[test]
    fn minimum_viewport_keeps_library_detail_inside_its_card() {
        for (width, bottom) in [
            (720.0_f32, 500.0_f32),
            (720.0, 760.0),
            (860.0, 500.0),
            (860.0, 620.0),
            (1040.0, 760.0),
            (1180.0, 760.0),
        ] {
            let rect = Rect::from_min_max(Pos2::new(0.0, 64.0), Pos2::new(width, bottom));
            let layout = library_layout(rect);
            assert_eq!(layout.dense, width < 860.0 || bottom < 560.0);
            assert!(layout.top >= layout.root_y + 30.0);
            let rail_right = 48.0 + layout.rail_w;
            let detail_left = rail_right + layout.rail_gap;
            let detail_right = width - 48.0;
            assert!(detail_left < detail_right);
            let detail_width = detail_right - detail_left;
            let (pad, side, gap) = if layout.dense {
                (14.0, 112.0, 16.0)
            } else {
                (22.0, 148.0, 26.0)
            };
            let info_w = detail_width - pad * 2.0 - side - gap;
            assert!(
                info_w >= 220.0,
                "{width}x{bottom}: book detail title column only has {info_w}px"
            );
            if layout.dense {
                // The compact detail must leave the first scrolled track row
                // visible between its metadata strip and the bottom actions.
                assert!(layout.top + pad + side + 9.0 <= bottom - 22.0 - 46.0 - 24.0);
            }
        }
        assert!(library_layout(Rect::from_min_max(Pos2::ZERO, Pos2::new(720.0, 500.0))).dense);
    }

    #[test]
    fn browse_groups_count_editions_not_the_recordings_tracks() {
        let mut composers = Vec::new();
        for e in &classical::catalog().editions {
            tally_edition_group(&mut composers, &e.composer_en, &e.composer_zh);
        }
        let bach = composers
            .iter()
            .find(|row| row.0 == "Johann Sebastian Bach")
            .unwrap();
        assert_eq!(bach.2, 101);
        let mut series = Vec::new();
        for e in classical::catalog()
            .editions
            .iter()
            .filter(|e| e.composer_en == bach.0)
        {
            tally_edition_group(&mut series, &e.series_en, &e.series_zh);
        }
        let variations = series.iter().find(|row| row.0 == "Variations").unwrap();
        assert_eq!(variations.2, 33);
        let beethoven = composers
            .iter()
            .find(|row| row.0 == "Ludwig van Beethoven")
            .unwrap();
        assert_eq!(beethoven.2, 43);
        assert_eq!(composers.iter().map(|row| row.2).sum::<u64>(), 454);
        assert_eq!(
            classical::catalog()
                .editions
                .iter()
                .filter(|e| e.composer_en == beethoven.0 && e.series_en == "Piano Sonatas")
                .count(),
            32
        );
    }

    #[test]
    fn detail_follows_every_browse_and_search_choice_without_orphan_selection() {
        let editions = &classical::catalog().editions;
        let mut selected = "steppes".to_owned();
        let (mut composer, mut series, mut search) = (String::new(), String::new(), String::new());
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        assert_eq!(
            selected, "steppes",
            "the existing initial choice is preserved"
        );

        // The same state changes performed by the composer, series and work
        // click handlers at the end of the scores frame.
        composer = "Ludwig van Beethoven".to_owned();
        series.clear();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        let visible = scores_browse_results(editions, &composer, &series);
        assert_eq!(selected, visible[0].id);
        assert_eq!(
            editions
                .iter()
                .find(|e| e.id == selected)
                .unwrap()
                .composer_en,
            "Ludwig van Beethoven"
        );

        series = "Piano Sonatas".to_owned();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        let visible = scores_browse_results(editions, &composer, &series);
        assert_eq!(visible.len(), 32);
        assert_eq!(selected, visible[0].id);
        let sonata = editions.iter().find(|e| e.id == selected).unwrap();
        assert_eq!(sonata.composer_en, "Ludwig van Beethoven");
        assert_eq!(sonata.series_en, "Piano Sonatas");
        assert!(sonata.title_en.starts_with("Piano Sonata No. 1"));

        let explicit = visible.last().unwrap().id.clone();
        assert!(visible
            .last()
            .unwrap()
            .title_en
            .starts_with("Piano Sonata No. 32"));
        selected = explicit.clone();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        assert_eq!(
            selected, explicit,
            "an explicit visible work stays selected"
        );

        search = "Toccatina".to_owned();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        assert_eq!(selected, "ext006");
        assert_eq!(scores_search_results(editions, &search)[0].id, selected);

        // A clicked search result stays while it still matches the edited query.
        search = "goldberg".to_owned();
        selected = "goldberg".into();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        assert_eq!(selected, "goldberg");
        let results = scores_search_results(editions, &search);
        assert!(results.iter().all(|e| scores_matches_query(e, &search)));

        // Search is flat and ignores the still-active browse filters. Changing
        // it to a disjoint result set moves the detail to the first visible row.
        search = "Didone abbandonata".to_owned();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        let results = scores_search_results(editions, &search);
        assert_eq!(selected, results[0].id);
        assert_eq!(selected, "ext001");

        search = "there-is-no-such-work-in-this-catalogue".to_owned();
        let before_empty = selected.clone();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        let results = scores_search_results(editions, &search);
        assert!(results.is_empty());
        assert!(
            selected.is_empty(),
            "zero results clear the selection instead of keeping an orphan detail"
        );
        assert!(editions.iter().all(|edition| edition.id != selected));
        assert_ne!(before_empty, selected);

        // Clearing search resumes the composer → series scope, not the last
        // search result that happens to sit in another composer's catalogue.
        search.clear();
        reconcile_scores_selection(&mut selected, &search, &composer, &series, editions);
        let visible = scores_browse_results(editions, &composer, &series);
        assert_eq!(selected, visible[0].id);
        assert_eq!(
            editions
                .iter()
                .find(|e| e.id == selected)
                .unwrap()
                .series_en,
            "Piano Sonatas"
        );
    }

    #[test]
    fn series_titles_use_natural_number_order() {
        let editions = &classical::catalog().editions;
        let sons = scores_browse_results(editions, "Ludwig van Beethoven", "Piano Sonatas");
        assert_eq!(sons.len(), 32);
        for (index, sonata) in sons.iter().enumerate() {
            assert!(sonata
                .title_en
                .starts_with(&format!("Piano Sonata No. {}", index + 1)));
        }
        assert_eq!(
            score_title_cmp("Piano Sonata No. 2", "Piano Sonata No. 10"),
            std::cmp::Ordering::Less
        );
        assert_eq!(score_title_cmp("Op. 2", "op. 10"), std::cmp::Ordering::Less);
        for pair in sons.windows(2) {
            assert_ne!(
                score_title_cmp(&pair[0].title_en, &pair[1].title_en),
                std::cmp::Ordering::Greater
            );
        }
    }

    #[test]
    fn reception_copy_does_not_reveal_the_source_and_neutralizes_its_diagnostics() {
        let brand = format!("{}{}", "asmr", ".one");
        let prefix = format!("{}{}", "R", "J");
        for copy in [
            RECEPTION_EMPTY_BODY,
            RECEPTION_INPUT_LABEL,
            RECEPTION_PLACEHOLDER,
            RECEPTION_NEUTRAL_ERROR,
        ] {
            let lower = copy.to_ascii_lowercase();
            assert!(
                !lower.contains(&brand)
                    && !lower.contains("asmr")
                    && !lower.contains(&prefix.to_ascii_lowercase()),
                "ui copy revealed the hidden source: {copy}"
            );
        }
        let actual_input_error = crate::backend::download::inspect_work(
            std::path::Path::new("."),
            "https://example.test/not-a-work",
        )
        .unwrap_err();
        let screened = reception_error(actual_input_error);
        assert_eq!(screened, RECEPTION_NEUTRAL_ERROR);
        let lower = screened.to_ascii_lowercase();
        assert!(!lower.contains("asmr") && !lower.contains(&prefix.to_ascii_lowercase()));
        let ordinary = "目录里目前没有可收的内容。".to_owned();
        assert_eq!(
            reception_error(ordinary),
            RECEPTION_NEUTRAL_ERROR,
            "even an innocent detail could disclose the private source"
        );
        let stale = "请重新选择音频：这份作品的目录已经和刚才不一样了。";
        assert_eq!(
            reception_error(stale.to_owned()),
            stale,
            "a changed catalogue asks for a fresh choice without exposing its ids"
        );
    }

    #[test]
    fn paused_cards_never_show_errors_but_real_failures_keep_safe_error_copy() {
        let prefix = format!("{}{}", "R", "J");
        let work_id = format!("{prefix}01717220");
        let task = |status: &str, error: Option<&str>| TransferView {
            id: "task-copy-classification".into(),
            work_id: work_id.clone(),
            title: work_id.clone(),
            folder_name: work_id.clone(),
            option_label: "无损".into(),
            status: status.into(),
            phase: String::new(),
            total_bytes: 9,
            done_bytes: 4,
            speed_bps: 0,
            peak_bps: 0,
            files_total: 1,
            files_done: 0,
            audio_files: 1,
            supplementary_files: 0,
            connections: 0,
            current_file: None,
            error: error.map(str::to_owned),
        };

        let stale = format!(
            "上次离开时还没收完，已经替你留在原地。E:\\music\\incoming\\{work_id}\\manifest.json"
        );
        let paused = task("paused", Some(&stale));
        assert_eq!(
            reception_task_problem(&paused),
            None,
            "even a legacy note in the error slot must not turn a resumable pause into an error"
        );
        assert_eq!(
            reception_task_problem(&task("downloading", Some(&stale))),
            None,
            "an active card reports progress, not a stray diagnostic"
        );

        let raw_failure =
            format!("没能写入收件临时文件：拒绝访问 E:\\music\\incoming\\{work_id}\\parts\\0.part");
        let failed = task("failed", Some(&raw_failure));
        let copy = reception_task_problem(&failed).expect("a real failure must stay an error");
        assert_eq!(copy, RECEPTION_NEUTRAL_ERROR);
        assert!(
            !copy.contains("01717220")
                && !copy
                    .to_ascii_lowercase()
                    .contains(&prefix.to_ascii_lowercase())
                && !copy.contains("E:\\music")
                && !copy.contains("incoming")
                && !copy.contains("parts"),
            "the failed card's diagnosis must not expose local paths or internal ids: {copy}"
        );
        assert_eq!(
            reception_task_problem(&task("failed", None)),
            Some(RECEPTION_NEUTRAL_ERROR.to_owned()),
            "a failed task without a stored diagnosis still gets visible failure copy"
        );
        let prefixed_path =
            format!("请重新选择音频：拒绝访问 E:\\music\\incoming\\{work_id}\\manifest.json");
        assert_eq!(
            reception_task_problem(&task("failed", Some(&prefixed_path))),
            Some(RECEPTION_NEUTRAL_ERROR.to_owned()),
            "sharing the reselect prefix must not let a raw path bypass screening"
        );
        assert_eq!(
            reception_task_problem(&task("done", Some("作品已经入馆，但临时文件还没清干净。"))),
            Some(RECEPTION_NEUTRAL_ERROR.to_owned()),
            "terminal cleanup warnings keep their existing error treatment"
        );
        assert_eq!(
            reception_task_problem(&task("cancelled", Some("收件已经取消，但暂存还没清干净。"))),
            Some(RECEPTION_NEUTRAL_ERROR.to_owned()),
            "a cancelled card's cleanup warning stays visible"
        );
    }

    #[test]
    fn hidden_reception_still_accepts_the_original_addresses_and_short_reference() {
        use crate::backend::download::parse_work_reference;
        let brand = format!("{}{}", "asmr", ".one");
        let alternate = format!("{}{}", "asmr", "-200.com");
        let prefix = format!("{}{}", "R", "J");
        let full = format!("{prefix}01717220");
        assert_eq!(
            parse_work_reference(&format!("https://{brand}/work/{full}?from=visit")),
            Some(full.clone())
        );
        assert_eq!(parse_work_reference(&full), Some(full.clone()));
        assert_eq!(
            parse_work_reference(&format!(
                "https://www.{alternate}/work/{}/?from=drop",
                format!("{prefix}123").to_lowercase()
            )),
            Some(format!("{prefix}00000123"))
        );
    }

    #[test]
    fn visible_inspection_and_task_values_keep_internal_ids_out_of_the_canvas() {
        let brand = format!("{}{}", "asmr", ".one");
        let prefix = format!("{}{}", "R", "J");
        let work_id = format!("{prefix}01717220");
        let inspection = TransferInspection {
            work_id: work_id.clone(),
            title: work_id.clone(),
            suggested_folder: work_id.clone(),
            existing_folder: true,
            options: vec![TransferOptionView {
                id: "option-1".into(),
                label: "无损".into(),
                format: "FLAC".into(),
                file_count: 2,
                total_bytes: 1,
                extras: TransferExtrasView {
                    images: 1,
                    subtitles: 0,
                    documents: 0,
                    total_bytes: 1,
                    skipped_subtitles: Vec::new(),
                },
            }],
        };
        let task = TransferView {
            id: "task-1".into(),
            work_id: work_id.clone(),
            title: work_id.clone(),
            folder_name: work_id.clone(),
            option_label: "无损".into(),
            status: "failed".into(),
            phase: String::new(),
            total_bytes: 10,
            done_bytes: 5,
            speed_bps: 0,
            peak_bps: 0,
            files_total: 2,
            files_done: 1,
            audio_files: 2,
            supplementary_files: 1,
            connections: 2,
            current_file: None,
            error: Some(format!("{brand} 返回错误")),
        };
        let title = displayed_title(&task.title, &[&task.work_id, &task.folder_name]);
        let inspection_title = displayed_title(
            &inspection.title,
            &[&inspection.work_id, &inspection.suggested_folder],
        );
        let subtitle = reception_subtitle(&task);
        let summary = inspection_summary(&inspection);
        let error = reception_error(task.error.clone().unwrap_or_default());
        for display in [&title, &inspection_title, &subtitle, &summary, &error] {
            let lower = display.to_ascii_lowercase();
            assert!(
                !lower.contains(&brand) && !lower.contains(&prefix.to_ascii_lowercase()),
                "internal id reached the canvas: {display}"
            );
        }
        assert_eq!(title, UNNAMED_WORK);
        assert_eq!(inspection_title, UNNAMED_WORK);
        assert!(
            subtitle.contains("无损")
                && subtitle.contains("2 首音频")
                && subtitle.contains("1 份随附")
        );
        assert!(
            summary.contains("1 个可选音频目录")
                && summary.contains("可多选")
                && summary.contains("已有一处同名位置")
        );
        assert_eq!(
            task.work_id, work_id,
            "hiding presentation must not rewrite the transfer identity"
        );
        assert_eq!(
            task.folder_name, work_id,
            "the on-disk folder contract must remain intact"
        );
        assert_eq!(
            displayed_title("草原夜色", &[&task.work_id, &task.folder_name]),
            "草原夜色"
        );
    }

    #[test]
    fn multi_select_coverage_toggle_and_folder_notice_do_not_overclaim() {
        let option = |id: &str, label: &str| TransferOptionView {
            id: id.into(),
            label: label.into(),
            format: "MP3".into(),
            file_count: 1,
            total_bytes: 1,
            extras: TransferExtrasView {
                images: 0,
                subtitles: 0,
                documents: 0,
                total_bytes: 0,
                skipped_subtitles: Vec::new(),
            },
        };
        let options = vec![
            option("opt-a", "本篇"),
            option("opt-b", "特典一"),
            option("opt-c", "特典二"),
        ];
        assert_eq!(chosen_option_ids(" opt-b, ,opt-a "), vec!["opt-b", "opt-a"]);
        assert!(option_is_chosen("opt-b,opt-a", "opt-a"));
        assert!(!option_is_chosen("opt-ab", "opt-a"));
        assert_eq!(toggle_option_choice("", "opt-a"), "opt-a");
        assert_eq!(toggle_option_choice("opt-a", "opt-b"), "opt-a,opt-b");
        assert_eq!(toggle_option_choice("opt-a,opt-b", "opt-a"), "opt-b");
        assert_eq!(toggle_option_choice("opt-b", "opt-a"), "opt-b,opt-a");
        assert_eq!(toggle_option_choice("opt-a", "opt-a"), "");
        assert_eq!(all_option_ids(&options), "opt-a,opt-b,opt-c");

        assert!(coverage_message("", &options).contains("至少选择一个音频目录"));
        let partial = coverage_message("opt-a", &options);
        assert_eq!(
            partial,
            "已选 1 / 3 个目录；只下载已选目录，不会加入未选目录的音频。"
        );
        assert!(
            partial.chars().count() < 80,
            "the footer stays within its fixed height"
        );
        assert!(coverage_message("opt-old", &options).contains("至少选择一个音频目录"));
        let all = coverage_message(&all_option_ids(&options), &options);
        assert!(all.contains("已选全部音频目录") && all.contains("字幕、插画和资料"));

        // Cancelling the native picker returns the same snapshot; the notice
        // must not claim a folder switch or rescan that did not happen.
        assert_eq!(
            folder_change_notice(Some(r"E:\music\A"), Some(r"E:\music\A")),
            "聆听文件夹未更换。"
        );
        assert_eq!(
            folder_change_notice(Some(r"E:\music\A"), Some(r"E:\music\B")),
            "聆听文件夹已更换，馆藏已重扫。"
        );
        assert_eq!(
            folder_change_notice(None, Some(r"E:\music\B")),
            "已选择聆听文件夹。"
        );
        assert_eq!(
            folder_change_notice(Some(r"E:\music\A"), None),
            "聆听文件夹已停用。"
        );
    }

    #[test]
    fn ordinary_child_albums_keep_their_folder_title_and_embedded_ids_are_scrubbed_from_errors() {
        let local = crate::backend::model::WorkView {
            id: "a shared id for both albums".into(),
            title: "夜航".into(),
            directory: r"E:\music\夜航".into(),
            tracks: vec![],
            artworks: vec![],
            selected_art: None,
        };
        assert_eq!(
            library_title(&local),
            "夜航",
            "a child album is normally titled after its folder; it must not be renamed"
        );
        let prefix = format!("{}{}", "R", "J");
        let work_id = format!("{prefix}01717220");
        let received = crate::backend::model::WorkView {
            title: work_id.clone(),
            directory: format!(r"E:\music\{work_id}"),
            ..local.clone()
        };
        assert_eq!(library_title(&received), UNNAMED_WORK);
        let duplicate = crate::backend::model::WorkView {
            title: format!("{work_id} (2)"),
            ..received.clone()
        };
        assert_eq!(
            library_title(&duplicate),
            UNNAMED_WORK,
            "the receiver's collision suffix is still the internal folder label"
        );
        let duplicate_local = crate::backend::model::WorkView {
            title: "夜航 (2)".into(),
            ..local
        };
        assert_eq!(library_title(&duplicate_local), "夜航 (2)");
        assert_eq!(received.title, work_id, "only the presentation changes");
        let warning = format!(
            "《{}》已从馆藏删除，但原文件暂时没能全部清理（拒绝访问 E:\\music\\{}\\incoming）。",
            work_id.to_lowercase(),
            work_id.to_lowercase()
        );
        let scrubbed = scrub_internal_references(&warning);
        assert!(
            !scrubbed
                .to_ascii_lowercase()
                .contains(&prefix.to_ascii_lowercase())
                && !scrubbed.contains("01717220")
        );
        assert!(
            scrubbed.contains("《未命名作品》")
                && scrubbed.contains("拒绝访问")
                && scrubbed.contains("没能全部清理")
        );
        assert_eq!(
            scrub_internal_references("普通作品《夜航》的保存提醒"),
            "普通作品《夜航》的保存提醒"
        );
    }

    #[test]
    fn scrolled_inbox_option_rows_paint_and_hit_only_inside_the_scroll_viewport() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let options: Vec<TransferOptionView> = ["first", "second", "third"]
            .into_iter()
            .enumerate()
            .map(|(index, id)| TransferOptionView {
                id: id.into(),
                label: format!("音频目录 {id}"),
                format: "FLAC".into(),
                file_count: 1,
                total_bytes: 1_000 + index as u64,
                extras: TransferExtrasView {
                    images: 0,
                    subtitles: 2,
                    documents: 0,
                    total_bytes: 0,
                    skipped_subtitles: if index == 0 {
                        Vec::new()
                    } else {
                        vec![format!("held-back-{id}.srt")]
                    },
                },
            })
            .collect();
        let viewport = Rect::from_min_size(Pos2::new(24.0, 32.0), Vec2::new(540.0, 105.0));
        let draw = |mut input: egui::RawInput, offset: f32| {
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0)));
            let mut rows = Vec::new();
            let mut clicked = Vec::new();
            let output = ctx.run_ui(input, |ui| {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(viewport)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt("inbox-options-scroll-test")
                    .auto_shrink([false, false])
                    .vertical_scroll_offset(offset)
                    .show(&mut child, |ui| {
                        ui.set_width(viewport.width());
                        for (index, option) in options.iter().enumerate() {
                            rows.push(Rect::from_min_size(
                                Pos2::new(viewport.left(), ui.cursor().top()),
                                Vec2::new(viewport.width(), INBOX_OPTION_ROW_HEIGHT),
                            ));
                            clicked.push(inbox_option_row(
                                ui,
                                option,
                                index == 0,
                                index == 0,
                                false,
                                viewport.width(),
                            ));
                            ui.add_space(INBOX_OPTION_GAP);
                        }
                    });
            });
            let shapes = output.shapes.clone();
            output.drop_without_applying_deltas();
            (rows, clicked, shapes)
        };
        let warning_shape = |shapes: &[egui::epaint::ClippedShape], wanted: &str| {
            shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text)
                        if text.galley.text().contains(wanted)
                            && text.galley.text().contains("未下载") =>
                    {
                        Some((text.visual_bounding_rect(), clipped.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing visible warning shape containing {wanted}"))
        };

        let (rows, clicked, shapes) = draw(egui::RawInput::default(), 65.0);
        assert_eq!(rows.len(), 3);
        assert_eq!(clicked, vec![false, false, false]);
        assert!(
            rows[0].top() < viewport.top() && rows[0].bottom() > viewport.top(),
            "the first row should peek into the viewport: {rows:?}"
        );
        assert!(
            viewport.contains_rect(rows[1]),
            "the second row must be fully visible after scrolling: {rows:?}"
        );
        let stride = rows[1].top() - rows[0].top();
        assert!(stride >= INBOX_OPTION_ROW_HEIGHT + INBOX_OPTION_GAP - 0.01);
        assert!((rows[2].top() - rows[1].top() - stride).abs() < 0.01);
        // A ScrollArea also emits a few transparent mask/scroll-chrome shapes
        // clipped to the parent. The concrete painted row primitives are the
        // finite non-mesh shapes; every one of them must obey the scroll clip.
        let row_shapes: Vec<_> = shapes
            .iter()
            .filter(|clipped| {
                !matches!(clipped.shape, egui::Shape::Mesh(_))
                    && clipped.shape.visual_bounding_rect().is_finite()
            })
            .collect();
        assert!(
            row_shapes.len() >= 20,
            "expected the painted row primitives"
        );
        for clipped in row_shapes {
            assert!(
                clipped.clip_rect.min.y >= viewport.top() - 0.01
                    && clipped.clip_rect.max.y <= viewport.bottom() + 0.01,
                "a scrolled row painted outside its viewport: clip {} shape {:?}",
                clipped.clip_rect,
                clipped.shape
            );
        }
        let (bounds, clip) = warning_shape(&shapes, "held-back-second.srt");
        assert!(viewport.expand(0.01).contains_rect(bounds));
        assert!(clip.expand(0.01).contains_rect(bounds));

        let (later_rows, _, later_shapes) = draw(egui::RawInput::default(), 140.0);
        assert!(
            viewport.contains_rect(later_rows[2]),
            "the last row is fully reachable at the bottom of the same viewport: {later_rows:?}"
        );
        let later_row_shapes: Vec<_> = later_shapes
            .iter()
            .filter(|clipped| {
                !matches!(clipped.shape, egui::Shape::Mesh(_))
                    && clipped.shape.visual_bounding_rect().is_finite()
            })
            .collect();
        assert!(
            later_row_shapes.len() >= 20,
            "expected the later painted row primitives"
        );
        for clipped in later_row_shapes {
            assert!(
                clipped.clip_rect.min.y >= viewport.top() - 0.01
                    && clipped.clip_rect.max.y <= viewport.bottom() + 0.01,
                "a later scrolled row leaked out of its viewport: clip {} shape {:?}",
                clipped.clip_rect,
                clipped.shape
            );
        }
        let (bounds, clip) = warning_shape(&later_shapes, "held-back-third.srt");
        assert!(viewport.expand(0.01).contains_rect(bounds));
        assert!(clip.expand(0.01).contains_rect(bounds));

        let click = rows[1].center();
        let mut hover_input = egui::RawInput::default();
        hover_input.events = vec![egui::Event::PointerMoved(click)];
        let (scrolled_rows, clicked, _) = draw(hover_input, 65.0);
        assert_eq!(scrolled_rows, rows);
        assert_eq!(clicked, vec![false, false, false]);
        let mut press_input = egui::RawInput::default();
        press_input.events = vec![egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }];
        let _ = draw(press_input, 65.0);
        let mut release_input = egui::RawInput::default();
        release_input.events = vec![egui::Event::PointerButton {
            pos: click,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let (_, clicked, _) = draw(release_input, 65.0);
        assert_eq!(
            clicked,
            vec![false, true, false],
            "clicking the visible second row must hit that row, not the offscreen first row"
        );
    }

    #[derive(Debug)]
    struct TransferFixtureFile(std::path::PathBuf);

    impl egui::DroppedFile for TransferFixtureFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|error| error.to_string())
        }
    }

    fn dropped_file(path: &Path) -> egui::DroppedFileHandle {
        std::sync::Arc::new(TransferFixtureFile(path.to_owned()))
    }

    fn hovered_file(path: &Path) -> egui::HoveredFile {
        egui::HoveredFile {
            path: Some(path.to_owned()),
            mime: String::new(),
        }
    }

    fn ole_text_event(text: crate::ole_drop::DroppedText) -> crate::ole_drop::DropEvents {
        crate::ole_drop::DropEvents {
            drops: vec![crate::ole_drop::OleDrop {
                files: Vec::new(),
                text,
            }],
            hover: None,
        }
    }

    fn seen_plain(text: &str) -> crate::ole_drop::DropEvents {
        ole_text_event(crate::ole_drop::DroppedText {
            seen: true,
            plain: Some(text.to_owned()),
            ..Default::default()
        })
    }

    fn transfer_inbox_fixture() -> InboxState {
        let (tx, rx) = mpsc::channel();
        InboxState {
            input: String::new(),
            inspected_input: String::new(),
            inspection: None,
            chosen: String::new(),
            inspecting: false,
            planning: false,
            start_error: None,
            tx,
            rx,
            drop_active: false,
            inspect_pending: false,
        }
    }

    fn shortcut_fixture(label: &str, bytes: &[u8]) -> std::path::PathBuf {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let directory = target.join("parity-transfer-drop-fixtures");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{}-{label}.url", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn painted_shapes(mut output: egui::FullOutput) -> Vec<egui::epaint::ClippedShape> {
        let shapes = output.shapes.clone();
        // A headless test owns the full paint list but has no renderer to
        // consume its font atlas. egui deliberately panics if texture deltas
        // are silently dropped, so acknowledge them after taking the shapes.
        output.drop_without_applying_deltas();
        shapes
    }

    #[test]
    fn internet_shortcuts_are_parsed_only_in_their_url_field_and_are_bounded() {
        let utf8 = shortcut_fixture(
            "utf8bom",
            b"\xEF\xBB\xBF[internetSHORTCUT]\r\nIconFile=C:\\notes.txt\r\nURL = https://asmr.one/work/RJ01717220?from=drop\r\n",
        );
        assert_eq!(
            classify_dropped_path(&utf8),
            DroppedPath::Link("https://asmr.one/work/RJ01717220?from=drop".into())
        );
        std::fs::remove_file(utf8).unwrap();

        let text = "[InternetShortcut]\r\nURL=https://asmr.one/work/RJ01717220\r\n";
        let mut utf16 = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let le = shortcut_fixture("utf16le", &utf16);
        assert_eq!(
            classify_dropped_path(&le),
            DroppedPath::Link("https://asmr.one/work/RJ01717220".into())
        );
        std::fs::remove_file(le).unwrap();

        let other_section = shortcut_fixture(
            "wrong-section",
            b"[Comments]\r\nURL=https://asmr.one/work/RJ01717220\r\n[InternetShortcut]\r\nIconFile=x.ico\r\n",
        );
        assert_eq!(
            classify_dropped_path(&other_section),
            DroppedPath::InvalidShortcut
        );
        std::fs::remove_file(other_section).unwrap();

        let local_url = shortcut_fixture(
            "local-scheme",
            b"[InternetShortcut]\r\nURL=file:///E:/Music/scene.flac\r\n",
        );
        assert_eq!(
            classify_dropped_path(&local_url),
            DroppedPath::InvalidShortcut
        );
        std::fs::remove_file(local_url).unwrap();

        let oversized = shortcut_fixture(
            "oversized",
            &vec![b'x'; MAX_URL_SHORTCUT_BYTES as usize + 1],
        );
        assert_eq!(
            classify_dropped_path(&oversized),
            DroppedPath::InvalidShortcut
        );
        std::fs::remove_file(oversized).unwrap();
        assert_eq!(
            classify_dropped_path(Path::new(r"E:\Music\还没有下载的.url")),
            DroppedPath::InvalidShortcut
        );
    }

    #[test]
    fn hover_overlay_and_drop_share_one_validated_inbox_inspection_path() {
        let url = PathBuf::from("https://asmr.one/work/RJ01717220");
        let mut hover = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        hover.hovered_files.push(hovered_file(&url));
        let mut inbox = transfer_inbox_fixture();
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, true, &hover),
            None
        );
        assert!(inbox.drop_active, "a real link hover shows the drop card");
        assert!(!inbox.inspect_pending, "hover never starts an inspection");
        assert!(inbox.input.is_empty());
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Room, true, true, &hover),
            None
        );
        assert!(!inbox.drop_active, "another screen does not show the cover");
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, false, &hover),
            None
        );
        assert!(!inbox.drop_active, "an unfocused window hides the cover");
        inbox.inspecting = true;
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, true, &hover),
            None
        );
        assert!(!inbox.drop_active, "no overlay over a busy inspection");
        inbox.inspecting = false;
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, true, &hover),
            None
        );
        assert!(inbox.drop_active);

        // The drop wins over a stale hovered file in the same raw frame, and
        // every dropped local file receives the old calm, specific refusal.
        let mut local_drop = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        local_drop.hovered_files.push(hovered_file(&url));
        local_drop
            .dropped_files
            .push(dropped_file(Path::new(r"E:\Music\scene.flac")));
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, true, &local_drop),
            Some(TRANSFER_LOCAL_FILE_NOTICE)
        );
        assert!(!inbox.drop_active);
        assert!(!inbox.inspect_pending && inbox.input.is_empty());

        let shortcut = shortcut_fixture(
            "accepted-drop",
            b"[InternetShortcut]\r\nURL=https://asmr.one/work/RJ01717220\r\n",
        );
        local_drop.dropped_files = vec![dropped_file(&shortcut)];
        inbox.input = "旧的地址".into();
        inbox.chosen = "old-quality".into();
        inbox.start_error = Some("旧错误".into());
        assert_eq!(
            inbox.absorb_window_transfer(Screen::Inbox, true, true, &local_drop),
            None
        );
        std::fs::remove_file(shortcut).unwrap();
        assert_eq!(inbox.input, "https://asmr.one/work/RJ01717220");
        assert!(inbox.inspect_pending);
        assert!(inbox.chosen.is_empty() && inbox.start_error.is_none());
        assert!(!inbox.drop_active);
        // The pending flag survives until the composer consumes it; the next
        // ordinary hover-less frame does not silently discard the link.
        assert_eq!(
            inbox.absorb_window_transfer(
                Screen::Inbox,
                true,
                true,
                &egui::RawInput {
                    focused: true,
                    ..Default::default()
                },
            ),
            None
        );
        assert!(inbox.inspect_pending);

        let mut wrong = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        wrong.dropped_files.push(dropped_file(Path::new(
            "https://example.com/work/RJ01717220",
        )));
        let mut untouched = transfer_inbox_fixture();
        assert_eq!(
            untouched.absorb_window_transfer(Screen::Inbox, true, true, &wrong),
            Some(TRANSFER_WRONG_WORK_NOTICE)
        );
        assert!(!untouched.inspect_pending && untouched.input.is_empty());

        let mut valid = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        valid.dropped_files.push(dropped_file(&url));
        assert_eq!(
            untouched.absorb_window_transfer(Screen::Journal, true, true, &valid),
            Some(TRANSFER_NOT_INBOX_NOTICE)
        );
        assert!(!untouched.inspect_pending && untouched.input.is_empty());
        assert_eq!(
            untouched.absorb_window_transfer(Screen::Inbox, false, true, &valid),
            Some("先选一个聆听文件夹，才有地方安放音乐。")
        );
        assert!(!untouched.inspect_pending);
        assert_eq!(untouched.input, url.to_string_lossy());
        untouched.input.clear();
        untouched.inspecting = true;
        assert_eq!(
            untouched.absorb_window_transfer(Screen::Inbox, true, true, &valid),
            Some(TRANSFER_BUSY_NOTICE)
        );
        assert!(!untouched.inspect_pending && untouched.input.is_empty());
    }

    #[test]
    fn headless_hover_paints_the_cover_with_legacy_copy_and_inside_geometry() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(1180.0, 760.0));
        let url = PathBuf::from("https://asmr.one/work/RJ01717220");
        let input = |hover: bool| {
            let mut raw = egui::RawInput {
                focused: true,
                screen_rect: Some(viewport),
                ..Default::default()
            };
            if hover {
                raw.hovered_files.push(hovered_file(&url));
            }
            raw
        };
        let mut inbox = transfer_inbox_fixture();
        let shapes = painted_shapes(ctx.run_ui(input(true), |ui| {
            let notice = ui.ctx().input(|input| {
                inbox.absorb_window_transfer(Screen::Inbox, true, input.focused, &input.raw)
            });
            assert!(notice.is_none());
            if inbox.drop_active {
                transfer_drop_overlay(ui.ctx(), inbox.inspecting);
            }
        }));
        assert!(inbox.drop_active);
        let description = "asmr.one 的作品地址 · 选音质，匹配的字幕、插画和资料一起收";
        let wanted = ["收件", "松手，收进幕间", description];
        for wanted_text in wanted {
            let text = shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text().contains(wanted_text) => {
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing painted overlay copy: {wanted_text}"));
            assert!(
                text.min.x >= viewport.left()
                    && text.min.y >= viewport.top()
                    && text.max.x <= viewport.right()
                    && text.max.y <= viewport.bottom(),
                "overlay copy {wanted_text:?} outside viewport: {text:?}"
            );
        }

        // Cancel/leave: the very next pass without hovered files clears the
        // state, paints no cover, and never starts work.
        let shapes = painted_shapes(ctx.run_ui(input(false), |ui| {
            let notice = ui.ctx().input(|input| {
                inbox.absorb_window_transfer(Screen::Inbox, true, input.focused, &input.raw)
            });
            assert!(notice.is_none());
            if inbox.drop_active {
                transfer_drop_overlay(ui.ctx(), inbox.inspecting);
            }
        }));
        assert!(!inbox.drop_active && !inbox.inspect_pending);
        assert!(shapes.iter().all(|clipped| {
            !matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains("松手，收进幕间"))
        }));

        // Dropped handles survive InputState ownership in the real headless
        // pass; the producer only marks the pending inspection and does not
        // paint the hover cover on a completed drop.
        let mut drop_raw = input(true);
        drop_raw.dropped_files.push(dropped_file(&url));
        let shapes = painted_shapes(ctx.run_ui(drop_raw, |ui| {
            let notice = ui.ctx().input(|input| {
                inbox.absorb_window_transfer(Screen::Inbox, true, input.focused, &input.raw)
            });
            assert!(notice.is_none());
            if inbox.drop_active {
                transfer_drop_overlay(ui.ctx(), inbox.inspecting);
            }
        }));
        assert!(inbox.inspect_pending && inbox.input == "https://asmr.one/work/RJ01717220");
        assert!(!inbox.drop_active);
        assert!(shapes.iter().all(|clipped| {
            !matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains("松手，收进幕间"))
        }));

        let shapes = painted_shapes(ctx.run_ui(
            egui::RawInput {
                focused: true,
                screen_rect: Some(viewport),
                ..Default::default()
            },
            |ui| transfer_drop_overlay(ui.ctx(), true),
        ));
        assert!(shapes.iter().any(
            |clipped| matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains("正在看作品目录…"))
        ));
        assert!(shapes.iter().all(
            |clipped| !matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains("松手，收进幕间"))
        ));
    }

    #[test]
    fn ole_text_reaches_inbox_through_the_shared_parser_and_keeps_one_batch() {
        let url = "https://asmr.one/work/RJ01717220";
        let events = seen_plain(url);
        let mut inbox = transfer_inbox_fixture();
        inbox.input = "旧地址".into();
        inbox.inspection = Some(TransferInspection {
            work_id: "RJ00000000".into(),
            title: "旧作品".into(),
            suggested_folder: "旧作品".into(),
            existing_folder: false,
            options: Vec::new(),
        });
        inbox.chosen = "旧音质".into();
        inbox.start_error = Some("旧错误".into());
        inbox.drop_active = true;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &events),
            None
        );
        assert_eq!(inbox.input, url);
        assert!(inbox.inspect_pending);
        assert!(!inbox.drop_active);
        assert!(inbox.inspection.is_none() && inbox.chosen.is_empty());
        assert!(inbox.start_error.is_none());

        // Two payloads in one UI frame: the first accepted link owns the
        // pending inspection, and later payloads are silently ignored while
        // it is in flight (as in the old DOM drag handler).
        let mut inbox = transfer_inbox_fixture();
        let second = "RJ22222222";
        let events = crate::ole_drop::DropEvents {
            drops: vec![
                crate::ole_drop::OleDrop {
                    files: Vec::new(),
                    text: crate::ole_drop::DroppedText {
                        seen: true,
                        uri_list: Some(url.into()),
                        ..Default::default()
                    },
                },
                crate::ole_drop::OleDrop {
                    files: Vec::new(),
                    text: crate::ole_drop::DroppedText {
                        seen: true,
                        plain: Some(second.into()),
                        ..Default::default()
                    },
                },
            ],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &events),
            None
        );
        assert_eq!(inbox.input, url);
        assert!(inbox.inspect_pending);

        // An invalid candidate before a valid one must not steal the valid
        // drop. The valid candidate still uses the shared parser's rules.
        let mut inbox = transfer_inbox_fixture();
        let events = crate::ole_drop::DropEvents {
            drops: vec![
                crate::ole_drop::OleDrop {
                    files: Vec::new(),
                    text: crate::ole_drop::DroppedText {
                        seen: true,
                        plain: Some("not a work link".into()),
                        ..Default::default()
                    },
                },
                crate::ole_drop::OleDrop {
                    files: Vec::new(),
                    text: crate::ole_drop::DroppedText {
                        seen: true,
                        plain: Some(second.into()),
                        ..Default::default()
                    },
                },
            ],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &events),
            None
        );
        assert_eq!(inbox.input, second);
        assert!(inbox.inspect_pending);
    }

    #[test]
    fn ole_empty_text_wins_over_files_and_only_files_keep_the_file_notices() {
        let mut inbox = transfer_inbox_fixture();
        let events = crate::ole_drop::DropEvents {
            drops: vec![crate::ole_drop::OleDrop {
                files: vec![PathBuf::from(r"E:\Music\scene.flac")],
                text: crate::ole_drop::DroppedText {
                    seen: true,
                    ..Default::default()
                },
            }],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &events),
            Some(TRANSFER_EMPTY_TEXT_NOTICE)
        );
        assert!(!inbox.inspect_pending && inbox.input.is_empty());

        inbox.drop_active = true;
        let files_only = crate::ole_drop::DropEvents {
            drops: vec![crate::ole_drop::OleDrop {
                files: vec![PathBuf::from(r"E:\Music\scene.flac")],
                text: Default::default(),
            }],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &files_only),
            Some(TRANSFER_LOCAL_FILE_NOTICE)
        );
        assert!(!inbox.inspect_pending && inbox.input.is_empty() && !inbox.drop_active);

        let invalid = crate::ole_drop::DropEvents {
            drops: vec![crate::ole_drop::OleDrop {
                files: vec![PathBuf::from(r"E:\Music\还没有下载的.url")],
                text: Default::default(),
            }],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &invalid),
            Some(TRANSFER_INVALID_SHORTCUT_NOTICE)
        );

        let shortcut = shortcut_fixture(
            "ole-accepted",
            b"[InternetShortcut]\r\nURL=https://asmr.one/work/RJ01717220\r\n",
        );
        let events = crate::ole_drop::DropEvents {
            drops: vec![crate::ole_drop::OleDrop {
                files: vec![shortcut.clone()],
                text: Default::default(),
            }],
            hover: None,
        };
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &events),
            None
        );
        std::fs::remove_file(shortcut).unwrap();
        assert_eq!(inbox.input, "https://asmr.one/work/RJ01717220");
        assert!(inbox.inspect_pending);
    }

    #[test]
    fn ole_text_uses_the_same_validation_screen_folder_and_busy_order() {
        let mut inbox = transfer_inbox_fixture();
        let wrong = seen_plain("https://example.test/work/RJ01717220");
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &wrong),
            Some(TRANSFER_WRONG_WORK_NOTICE)
        );
        assert!(!inbox.inspect_pending && inbox.input.is_empty());

        let valid = seen_plain("https://asmr.one/work/RJ01717220");
        assert_eq!(
            inbox.absorb_ole_events(Screen::Journal, true, true, &valid),
            Some(TRANSFER_NOT_INBOX_NOTICE)
        );
        assert!(!inbox.inspect_pending && inbox.input.is_empty());
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, false, true, &valid),
            Some("先选一个聆听文件夹，才有地方安放音乐。")
        );
        assert_eq!(inbox.input, "https://asmr.one/work/RJ01717220");
        assert!(!inbox.inspect_pending);
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &valid),
            None
        );
        assert!(inbox.inspect_pending);
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &seen_plain("RJ22222222")),
            Some(TRANSFER_BUSY_NOTICE)
        );
        assert_eq!(inbox.input, "https://asmr.one/work/RJ01717220");
    }

    #[test]
    fn ole_hover_accepts_only_text_capable_or_link_shaped_files() {
        let text_hover = crate::ole_drop::DropEvents {
            drops: Vec::new(),
            hover: Some(crate::ole_drop::DropHover {
                text_seen: true,
                files: Vec::new(),
            }),
        };
        let mut inbox = transfer_inbox_fixture();
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &text_hover),
            None
        );
        assert!(inbox.drop_active);
        assert!(!inbox.inspect_pending);

        let mut local_hover = text_hover.clone();
        local_hover.hover = Some(crate::ole_drop::DropHover {
            text_seen: false,
            files: vec![PathBuf::from(r"E:\Music\scene.flac")],
        });
        inbox.drop_active = false;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &local_hover),
            None
        );
        assert!(!inbox.drop_active);

        let url = PathBuf::from("https://asmr.one/work/RJ01717220");
        let link_hover = crate::ole_drop::DropEvents {
            drops: Vec::new(),
            hover: Some(crate::ole_drop::DropHover {
                text_seen: false,
                files: vec![url],
            }),
        };
        inbox.drop_active = false;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &link_hover),
            None
        );
        assert!(inbox.drop_active);
        inbox.drop_active = false;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Room, true, true, &link_hover),
            None
        );
        assert!(!inbox.drop_active);
        inbox.drop_active = false;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, false, &link_hover),
            None
        );
        assert!(!inbox.drop_active);
        inbox.inspecting = true;
        assert_eq!(
            inbox.absorb_ole_events(Screen::Inbox, true, true, &text_hover),
            None
        );
        assert!(!inbox.drop_active);
    }

    #[test]
    fn empty_and_whitespace_notes_use_bookmark_copy_and_the_same_length_gate() {
        assert!(note_submit_enabled("", true));
        assert!(note_submit_enabled(" \n\t", true));
        assert!(note_submit_enabled(&"念".repeat(800), true));
        assert!(!note_submit_enabled(&"念".repeat(801), true));
        assert!(
            !note_submit_enabled("", false),
            "no current track means disabled"
        );
        assert!(!note_submit_enabled(&"念".repeat(800), false));
        assert_eq!(note_submit_label(""), "夹一张书签");
        assert_eq!(note_submit_label("  \n "), "夹一张书签");
        assert_eq!(note_submit_label("这一句"), "留在旁注架");
        assert_eq!(note_saved_notice(false), "这一刻，已经夹好书签。");
        assert_eq!(note_saved_notice(true), "这一念，已经收进旁注架。");
        // Editing an existing annotation may clear it (the old update_note
        // stores an empty string); only the 800-character limit remains.
        assert!(note_edit_save_enabled(""));
        assert!(note_edit_save_enabled(" \n"));
        assert!(note_edit_save_enabled(&"念".repeat(800)));
        assert!(!note_edit_save_enabled(&"念".repeat(801)));
    }

    #[test]
    fn note_shortcut_needs_focus_stays_local_and_leaves_plain_enter_working() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let id = egui::Id::unique("note-shortcut-headless-test");
        let rect = Rect::from_min_size(Pos2::new(24.0, 24.0), Vec2::new(360.0, 90.0));
        let mut draft = "半句".to_owned();
        let screen = || egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(440.0, 700.0))),
            ..Default::default()
        };
        let mut focused = false;
        painted_shapes(ctx.run_ui(screen(), |ui| {
            ui.memory_mut(|memory| memory.request_focus(id));
            let response = ui.put(
                rect,
                egui::TextEdit::multiline(&mut draft).id(id).desired_rows(3),
            );
            focused = response.has_focus();
            assert!(!consume_note_submit_shortcut(ui, &response));
        }));
        assert!(focused, "test must exercise a genuinely focused TextEdit");

        let key = |modifiers: egui::Modifiers| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut submit = false;
        let mut leaked = true;
        let mut raw = screen();
        raw.events.push(key(egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        }));
        painted_shapes(ctx.run_ui(raw, |ui| {
            let response = ui.put(
                rect,
                egui::TextEdit::multiline(&mut draft).id(id).desired_rows(3),
            );
            submit = consume_note_submit_shortcut(ui, &response);
            leaked = ui.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            ..
                        }
                    )
                })
            });
        }));
        assert!(submit, "Ctrl+Enter on the focused editor submits");
        assert!(
            !leaked,
            "the consumed Enter is not also left for another handler"
        );
        assert_eq!(draft, "半句", "Ctrl+Enter does not insert a newline");

        let mut raw = screen();
        raw.events.push(key(egui::Modifiers::NONE));
        let mut submit = false;
        painted_shapes(ctx.run_ui(raw, |ui| {
            let response = ui.put(
                rect,
                egui::TextEdit::multiline(&mut draft).id(id).desired_rows(3),
            );
            submit = consume_note_submit_shortcut(ui, &response);
        }));
        assert!(
            !submit && draft == "半句\n",
            "plain Enter inserts the line break"
        );

        draft = "不要提交".into();
        ctx.memory_mut(|memory| memory.surrender_focus(id));
        let mut raw = screen();
        raw.events.push(key(egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        }));
        let mut submit = true;
        painted_shapes(ctx.run_ui(raw, |ui| {
            let response = ui.put(
                rect,
                egui::TextEdit::multiline(&mut draft).id(id).desired_rows(3),
            );
            submit = consume_note_submit_shortcut(ui, &response);
        }));
        assert!(
            !submit && draft == "不要提交",
            "a blurred editor cannot submit"
        );
    }

    fn annotation_fixture(
        id: &str,
        day: &str,
        note: &str,
        line: &str,
        track_title: &str,
        position_ms: f64,
    ) -> crate::backend::model::Annotation {
        crate::backend::model::Annotation {
            id: id.into(),
            work_id: "work".into(),
            track_id: "track".into(),
            position_ms,
            work_title: "作品".into(),
            track_title: track_title.into(),
            artwork: None,
            line: line.into(),
            note: note.into(),
            day: day.into(),
            created_at_ms: 1,
        }
    }

    #[test]
    fn journal_day_notes_keep_snapshot_order_and_fall_back_through_cache_title() {
        let notes = vec![
            annotation_fixture("written", "day-a", "写下的旁注", "字幕甲", "曲甲", 1.0),
            annotation_fixture("other-day", "day-b", "不应出现", "", "曲乙", 2.0),
            annotation_fixture("cached-line", "day-a", "", "当时的字幕", "曲丙", 3.0),
            annotation_fixture("title", "day-a", "", "", "只余曲名", 4.0),
            annotation_fixture("space-is-content", "day-a", " ", "字幕", "曲丁", 5.0),
        ];
        let day_a = journal_day_notes(&notes, "day-a");
        let ids: Vec<_> = day_a.iter().map(|note| note.id.as_str()).collect();
        assert_eq!(ids, ["written", "cached-line", "title", "space-is-content"]);
        assert_eq!(journal_note_text(day_a[0]), "写下的旁注");
        assert_eq!(journal_note_text(day_a[1]), "当时的字幕");
        assert_eq!(journal_note_text(day_a[2]), "只余曲名");
        // JavaScript `note.note || ...` treats a nonempty whitespace string
        // as present; the native backend trims new writes to an empty string.
        assert_eq!(journal_note_text(day_a[3]), " ");
        assert!(journal_day_notes(&notes, "no-such-day").is_empty());
        assert_eq!(journal_note_text(&notes[1]), "不应出现");
    }

    #[test]
    fn journal_stop_label_uses_stored_position_clamped_and_floored_like_legacy() {
        assert_eq!(journal_stop_label(0.0), "停在 0:00");
        assert_eq!(journal_stop_label(-5000.0), "停在 0:00");
        assert_eq!(journal_stop_label(61_999.9), "停在 1:01");
        assert_eq!(journal_stop_label(3_723_004.0), "停在 1:02:03");
        assert_eq!(journal_stop_label(f64::NAN), "停在 0:00");
    }
}

pub struct InboxState {
    pub input: String,
    pub inspected_input: String,
    pub inspection: Option<TransferInspection>,
    pub chosen: String,
    pub inspecting: bool,
    pub planning: bool,
    pub start_error: Option<String>,
    pub tx: Sender<InboxMessage>,
    pub rx: Receiver<InboxMessage>,
    /// True only while the current raw egui frame says a link is hovering
    /// over the visible Inbox. It is recomputed on every frame.
    pub drop_active: bool,
    /// Set by a dropped work link; the regular composer consumes it and uses
    /// the same inspection thread and validation as "查看内容".
    pub inspect_pending: bool,
}

impl InboxState {
    /// Consume this frame's real egui window-drop input. `drop_active` is
    /// cleared first on every call, so a cancel, blur, consumed drop, or a
    /// later frame without a hovered link cannot leave the overlay behind.
    pub(crate) fn absorb_window_transfer(
        &mut self,
        screen: Screen,
        has_listening_folder: bool,
        focused: bool,
        raw: &egui::RawInput,
    ) -> Option<&'static str> {
        self.drop_active = false;
        if !raw.dropped_files.is_empty() {
            return self.absorb_dropped_paths(
                raw.dropped_files.iter().map(|file| file.path()),
                screen,
                has_listening_folder,
            );
        }
        let hovered_link = raw.hovered_files.iter().any(|file| {
            file.path
                .as_deref()
                .is_some_and(|path| matches!(classify_dropped_path(path), DroppedPath::Link(_)))
        });
        self.drop_active = focused
            && screen == Screen::Inbox
            && !self.inspecting
            && !self.planning
            && hovered_link;
        None
    }

    /// Accept one link only through the shared work-reference parser. Both
    /// file shortcuts and text/HTML drops end here, so the old URL and RJ
    /// boundaries cannot drift between entry points.
    fn accept_dropped_link(
        &mut self,
        screen: Screen,
        has_listening_folder: bool,
        url: String,
    ) -> Option<&'static str> {
        if crate::backend::download::parse_work_reference(&url).is_none() {
            return Some(TRANSFER_WRONG_WORK_NOTICE);
        }
        if screen != Screen::Inbox {
            return Some(TRANSFER_NOT_INBOX_NOTICE);
        }
        if self.inspecting || self.planning || self.inspect_pending {
            return Some(TRANSFER_BUSY_NOTICE);
        }
        self.inspection = None;
        self.chosen.clear();
        self.start_error = None;
        self.input = url;
        if !has_listening_folder {
            return Some("先选一个聆听文件夹，才有地方安放音乐。");
        }
        self.inspect_pending = true;
        None
    }

    /// The one path for CF_HDROP/egui file drops and binary CF_HDROP payloads.
    fn absorb_dropped_paths<'a>(
        &mut self,
        paths: impl IntoIterator<Item = &'a Path>,
        screen: Screen,
        has_listening_folder: bool,
    ) -> Option<&'static str> {
        let mut saw_shortcut = false;
        for path in paths {
            match classify_dropped_path(path) {
                DroppedPath::Link(url) => {
                    return self.accept_dropped_link(screen, has_listening_folder, url);
                }
                DroppedPath::InvalidShortcut => saw_shortcut = true,
                DroppedPath::LocalFile => {}
            }
        }
        Some(if saw_shortcut {
            TRANSFER_INVALID_SHORTCUT_NOTICE
        } else {
            TRANSFER_LOCAL_FILE_NOTICE
        })
    }

    /// Consume owned payloads from the OLE drop target. `text_seen` is the
    /// browser-equivalent "this drag can carry a link" test: any recognised
    /// text format wins over Files, even when the text is empty. Only a drag
    /// with no text format at all continues down the existing file path.
    pub(crate) fn absorb_ole_events(
        &mut self,
        screen: Screen,
        has_listening_folder: bool,
        focused: bool,
        events: &crate::ole_drop::DropEvents,
    ) -> Option<&'static str> {
        let mut notice = None;
        for drop in &events.drops {
            if !drop.text.seen && drop.files.is_empty() {
                continue;
            }
            let one = if drop.text.seen {
                let text = drop.text.joined();
                if text.trim().is_empty() {
                    Some(TRANSFER_EMPTY_TEXT_NOTICE)
                } else {
                    self.accept_dropped_link(screen, has_listening_folder, text)
                }
            } else {
                self.absorb_dropped_paths(
                    drop.files.iter().map(std::path::PathBuf::as_path),
                    screen,
                    has_listening_folder,
                )
            };
            // The first accepted payload sets inspect_pending. Tauri ignores
            // any further drops while its inspection is in flight, so do not
            // overwrite that inspection or surface a busy toast for silently
            // ignored later payloads from the same batch.
            if one.is_none() {
                notice = None;
                break;
            }
            if notice.is_none() {
                notice = one;
            }
        }
        if !events.drops.is_empty() {
            self.drop_active = false;
        } else if let Some(hover) = &events.hover {
            let hovered_link = hover.text_seen
                || hover
                    .files
                    .iter()
                    .any(|path| matches!(classify_dropped_path(path), DroppedPath::Link(_)));
            self.drop_active |= focused
                && screen == Screen::Inbox
                && !self.inspecting
                && !self.planning
                && hovered_link;
        }
        notice
    }
}

pub struct PagesState {
    pub scores_search: String,
    pub scores_selected: String,
    /// Browse path is composer (English canonical key) → series → work.
    pub scores_composer: String,
    pub scores_series: String,
    pub inbox: Option<InboxState>,
    pub expanded_work: Option<String>,
    pub delete_candidate: Option<String>,
    pub note_draft: String,
    pub note_editing: Option<(String, String)>,
    pub note_delete: Option<String>,
    pub postcard: Option<PostcardPreview>,
    pub journal_confirm_day: Option<String>,
    pub journal_confirm_clear: bool,
    pub prefs_glow_pending: Option<f32>,
    pub prefs_relief_pending: Option<f32>,
    pub prefs_sentence_pending: Option<(u32, u32, u32, u32)>,
    pub subtitle_open: bool,
    pub subtitle_notice: Option<String>,
    pub note_modal_error: Option<String>,
    pub delete_busy: bool,
    pub library_tx: Sender<LibraryMessage>,
    pub library_rx: Receiver<LibraryMessage>,
    pub art_page: usize,
}

impl PagesState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let (library_tx, library_rx) = mpsc::channel();
        Self {
            inbox: Some(InboxState {
                input: String::new(),
                inspected_input: String::new(),
                inspection: None,
                chosen: String::new(),
                inspecting: false,
                planning: false,
                start_error: None,
                tx,
                rx,
                drop_active: false,
                inspect_pending: false,
            }),
            library_tx,
            library_rx,
            scores_search: String::new(),
            scores_selected: String::new(),
            scores_composer: String::new(),
            scores_series: String::new(),
            expanded_work: None,
            delete_candidate: None,
            note_draft: String::new(),
            note_editing: None,
            note_delete: None,
            postcard: None,
            journal_confirm_day: None,
            journal_confirm_clear: false,
            prefs_glow_pending: None,
            prefs_relief_pending: None,
            prefs_sentence_pending: None,
            subtitle_open: false,
            subtitle_notice: None,
            note_modal_error: None,
            delete_busy: false,
            art_page: 0,
        }
    }
    pub(crate) fn any_modal(&self) -> bool {
        self.subtitle_open
            || self.delete_candidate.is_some()
            || self.note_editing.is_some()
            || self.note_delete.is_some()
            || self.postcard.is_some()
            || self.journal_confirm_day.is_some()
            || self.journal_confirm_clear
    }
}

/// A rasterized postcard kept open by the studio modal. The same PNG bytes
/// feed the preview texture and the save action; opening the modal only
/// rasterizes in memory, never writes a file.
pub struct PostcardPreview {
    pub note: crate::backend::model::Annotation,
    pub width: u32,
    pub height: u32,
    pub png: Option<Vec<u8>>,
    pub texture: Option<egui::TextureHandle>,
    pub error: Option<String>,
    pub message: Option<String>,
}

impl PostcardPreview {
    pub fn open(note: &crate::backend::model::Annotation, ctx: &egui::Context) -> Self {
        match crate::postcard::render_postcard(note) {
            Ok(rendered) => {
                let pixels = egui::ColorImage::from_rgba_unmultiplied(
                    [rendered.width as usize, rendered.height as usize],
                    &rendered.rgba,
                );
                let texture = ctx.load_texture(
                    format!("muran-postcard-preview-{}-{}", note.id, rendered.width),
                    pixels,
                    egui::TextureOptions::LINEAR,
                );
                Self {
                    note: note.clone(),
                    width: rendered.width,
                    height: rendered.height,
                    png: Some(rendered.png),
                    texture: Some(texture),
                    error: None,
                    message: None,
                }
            }
            Err(error) => Self {
                note: note.clone(),
                width: 0,
                height: 0,
                png: None,
                texture: None,
                error: Some(error),
                message: None,
            },
        }
    }
}

/// Consume background results. This runs from `App::logic`, which eframe also
/// calls while the root window is hidden; an inspection, deletion or transfer
/// plan must not wait for the room to become visible again.
pub fn poll_background(app: &mut MuranApp, ctx: &egui::Context) {
    while let Ok(message) = app.pages.library_rx.try_recv() {
        match message {
            LibraryMessage::Deleted(Ok(outcome)) => {
                app.pages.delete_busy = false;
                app.pages.expanded_work = None;
                app.pages.art_page = 0;
                app.snapshot = outcome.snapshot;
                if let Some(warning) = outcome.cleanup_warning {
                    app.error(warning);
                } else {
                    app.notice("作品已移出馆藏。");
                }
            }
            LibraryMessage::Deleted(Err(error)) => {
                app.pages.delete_busy = false;
                app.error(error);
            }
        }
    }
    let Some(mut inbox) = app.pages.inbox.take() else {
        return;
    };
    while let Ok(message) = inbox.rx.try_recv() {
        match message {
            InboxMessage::Inspected(Ok(result)) => {
                inbox.inspecting = false;
                if result.options.is_empty() {
                    app.error("这部作品的目录里没有可选音频。");
                    inbox.inspection = None;
                } else {
                    inbox.chosen = result
                        .options
                        .first()
                        .map(|o| o.id.clone())
                        .unwrap_or_default();
                    inbox.inspection = Some(result);
                    inbox.start_error = None;
                }
            }
            InboxMessage::Inspected(Err(error)) => {
                inbox.inspecting = false;
                app.error(reception_error(error));
            }
            InboxMessage::Planned(Ok(plan)) => {
                inbox.planning = false;
                match app
                    .runtime
                    .begin_transfer(&NativeEvents::new(ctx.clone()), plan)
                {
                    Ok(_) => {
                        inbox.inspection = None;
                        inbox.start_error = None;
                        inbox.input.clear();
                        app.notice("已加入收件台。");
                    }
                    Err(error) => inbox.start_error = Some(reception_error(error)),
                }
            }
            InboxMessage::Planned(Err(error)) => {
                inbox.planning = false;
                inbox.start_error = Some(reception_error(error));
            }
        }
    }
    app.pages.inbox = Some(inbox);
}

/// Consume this frame's drop input. This stays in `App::ui` because eframe's
/// hidden-window logic pass has no fresh input (its raw input is the last
/// visible frame's, which must not be replayed as a new drop).
pub fn poll_input(app: &mut MuranApp, ctx: &egui::Context) {
    let Some(mut inbox) = app.pages.inbox.take() else {
        return;
    };
    let ole_events = app.window_drop.poll_events();
    let screen = app.screen;
    let has_listening_folder = app.snapshot.root.is_some();
    let drop_notice = ctx.input(|input| {
        let file_notice =
            inbox.absorb_window_transfer(screen, has_listening_folder, input.focused, &input.raw);
        let ole_notice =
            inbox.absorb_ole_events(screen, has_listening_folder, input.focused, &ole_events);
        file_notice.or(ole_notice)
    });
    app.pages.inbox = Some(inbox);
    if let Some(text) = drop_notice {
        app.notice(text);
    }
}

fn paragraph(
    painter: &egui::Painter,
    pos: Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> f32 {
    let galley = painter.layout(text.to_owned(), font, color, width);
    let height = galley.size().y;
    painter.galley(pos, galley, color);
    height
}

fn text_field(
    ui: &mut Ui,
    rect: Rect,
    value: &mut String,
    hint: &str,
    font_size: f32,
    left_padding: i8,
) -> Response {
    ui.painter()
        .rect_filled(rect, 10.0, Color32::from_rgba_unmultiplied(13, 8, 12, 190));
    ui.painter().rect_stroke(
        rect,
        10.0,
        Stroke::new(1.0, alpha(theme::PAPER, 0.13)),
        StrokeKind::Inside,
    );
    let response = ui.put(
        rect.shrink2(Vec2::new(3.0, 2.0)),
        egui::TextEdit::singleline(value)
            .hint_text(hint.to_owned())
            .font(theme::ui(font_size))
            .text_color(theme::PAPER)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: left_padding,
                right: 11,
                top: 9,
                bottom: 9,
            }))
            .desired_width(rect.width() - 6.0),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            10.0,
            Stroke::new(1.0, alpha(theme::COPPER, 0.70)),
            StrokeKind::Inside,
        );
    }
    response
}

fn open_external(url: &str) {
    // These are the catalogue's own attribution URLs. Ask the registered
    // browser to open them without routing the address through a shell.
    let _ = std::process::Command::new("rundll32.exe")
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .spawn();
}

fn progress_phase(progress: &ClassicalProgress) -> &'static str {
    match progress.phase.as_str() {
        "downloading" => "正在收下唱片",
        "finishing" => "正在核对、落座",
        "cancelling" => "正在收手，等当前一小段停稳",
        "done" => "已经入馆",
        "cancelled" => "已取消入馆",
        "failed" => "这次没能收全",
        _ => "",
    }
}

pub(crate) fn library_modal(app: &mut MuranApp, ctx: &egui::Context) {
    let Some(id) = app.pages.delete_candidate.clone() else {
        return;
    };
    let Some(work) = app
        .snapshot
        .library
        .as_ref()
        .and_then(|library| library.works.iter().find(|work| work.id == id))
        .cloned()
    else {
        app.pages.delete_candidate = None;
        return;
    };
    let mut dismiss = false;
    let mut confirm = false;
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(36, 22, 29))
        .stroke(Stroke::new(
            1.0,
            alpha(Color32::from_rgb(214, 132, 116), 0.50),
        ))
        .corner_radius(18.0)
        .inner_margin(26);
    let response = egui::Modal::new(egui::Id::new("muran-delete-work"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
        .show(ctx, |ui| {
            ui.set_width(466.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(466.0, 288.0), Sense::hover());
            let p = ui.painter().clone();
            let (x, y, w) = (rect.left(), rect.top(), rect.width());
            p.text(Pos2::new(x, y + 24.0), Align2::LEFT_TOP, "删除这部作品？", theme::display(29.0), theme::PAPER);
            let title = library_title(&work);
            let title_h = paragraph(&p, Pos2::new(x, y + 68.0), &title, theme::ui(16.0), theme::COPPER_BRIGHT, w);
            let body_y = y + 68.0 + title_h + 14.0;
            p.rect_filled(Rect::from_min_size(Pos2::new(x, body_y), Vec2::new(w, 68.0)), 10.0, alpha(Color32::from_rgb(167, 84, 75), 0.12));
            p.rect_stroke(Rect::from_min_size(Pos2::new(x, body_y), Vec2::new(w, 68.0)), 10.0, Stroke::new(1.0, alpha(Color32::from_rgb(219, 132, 113), 0.24)), StrokeKind::Inside);
            let warning = "会删除整部作品文件夹（含音频、封面、字幕和随附资料），无法恢复。其他作品不受影响。";
            paragraph(&p, Pos2::new(x + 16.0, body_y + 12.0), warning, theme::ui(12.0), Color32::from_rgb(238, 190, 174), w - 32.0);
            let buttons_y = y + 234.0;
            let cancel = Rect::from_min_size(Pos2::new(x + w - 218.0, buttons_y), Vec2::new(88.0, 40.0));
            let erase = Rect::from_min_size(Pos2::new(x + w - 120.0, buttons_y), Vec2::new(120.0, 40.0));
            if widgets::button(ui, cancel, "delete-cancel", "取消", ButtonKind::Ghost, true).clicked() { dismiss = true; }
            if widgets::button(ui, erase, "delete-confirm", "删除作品", ButtonKind::Danger, true).clicked() { confirm = true; }
        });
    if response.should_close() || dismiss {
        app.pages.delete_candidate = None;
    }
    if confirm {
        let runtime = app.runtime.clone();
        let tx = app.pages.library_tx.clone();
        let worker_ctx = ctx.clone();
        let id = work.id.clone();
        app.pages.delete_busy = true;
        app.pages.delete_candidate = None;
        app.notice("正在删除作品…");
        let _ = std::thread::Builder::new()
            .name("muran-delete-work".into())
            .spawn(move || {
                let result = runtime.delete_work(&id);
                let _ = tx.send(LibraryMessage::Deleted(result));
                worker_ctx.request_repaint();
            });
    }
}

pub(crate) fn subtitle_modal(app: &mut MuranApp, ctx: &egui::Context) {
    if !app.pages.subtitle_open {
        return;
    }
    let playback = app.snapshot.playback.clone();
    let track = playback.work_id.as_ref().and_then(|work_id| {
        app.snapshot
            .library
            .as_ref()?
            .works
            .iter()
            .find(|work| &work.id == work_id)?
            .tracks
            .iter()
            .find(|track| Some(&track.id) == playback.track_id.as_ref())
            .cloned()
    });
    let sentence = app.snapshot.preferences.sentence.clone();
    let loop_state = playback.sentence_loop.clone();
    let width = 570.0;
    let height = 558.0;
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(33, 20, 27))
        .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.40)))
        .corner_radius(18.0)
        .inner_margin(24);
    let response = egui::Modal::new(egui::Id::new("muran-subtitle-shadowing"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
        .show(ctx, |ui| {
            ui.set_width(width);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            let p = ui.painter().clone();
            let (x, y, w) = (rect.left(), rect.top(), rect.width());
            p.text(
                Pos2::new(x, y + 22.0),
                Align2::LEFT_TOP,
                "字幕与跟读",
                theme::display(29.0),
                theme::PAPER,
            );
            let close =
                Rect::from_min_size(Pos2::new(x + w - 31.0, y - 2.0), Vec2::new(31.0, 31.0));
            if widgets::icon_button(
                ui,
                close,
                "subtitle-close-modal",
                "close",
                true,
                false,
                "关闭（Esc）",
            )
            .clicked()
            {
                app.pages.subtitle_open = false;
            }
            p.text(
                Pos2::new(x, y + 68.0),
                Align2::LEFT_TOP,
                "正在听",
                theme::ui(9.0),
                theme::COPPER,
            );
            let track_title = track
                .as_ref()
                .map(|t| t.title.as_str())
                .unwrap_or("还没有选中曲目");
            widgets::clipped_text(
                &p,
                Pos2::new(x, y + 85.0),
                track_title,
                theme::ui(13.5),
                theme::PAPER,
                w - 30.0,
            );
            let cap_rect = Rect::from_min_size(Pos2::new(x, y + 111.0), Vec2::new(w, 67.0));
            p.rect_filled(
                cap_rect,
                9.0,
                Color32::from_rgba_unmultiplied(10, 6, 10, 195),
            );
            p.rect_stroke(
                cap_rect,
                9.0,
                Stroke::new(1.0, alpha(theme::PAPER, 0.075)),
                StrokeKind::Inside,
            );
            let cap_lines = playback
                .caption
                .as_ref()
                .map(|c| c.lines.join("\n"))
                .unwrap_or_default();
            if cap_lines.trim().is_empty() {
                p.text(
                    cap_rect.center(),
                    Align2::CENTER_CENTER,
                    "暂无字幕",
                    theme::ui(12.5),
                    theme::MUTED,
                );
            } else {
                // Overlapping cues are merged by the runtime, so this preview
                // can contain more rows than the old fixed 67 px box held.
                // Give it a real vertical scroll area instead of painting over
                // the alignment controls below; the bar appears when needed.
                let viewport = cap_rect.shrink2(Vec2::new(12.0, 7.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(viewport)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt("subtitle-modal-caption-scroll")
                    .max_height(viewport.height())
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .show(&mut child, |ui| {
                        let galley = ui.painter().layout(
                            cap_lines,
                            theme::display(18.0),
                            theme::PAPER,
                            viewport.width() - 10.0,
                        );
                        let (text_rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                        ui.painter().galley(text_rect.min, galley, theme::PAPER);
                    });
            }

            p.text(
                Pos2::new(x, y + 194.0),
                Align2::LEFT_TOP,
                "字幕",
                theme::ui(9.0),
                theme::COPPER,
            );
            let sub_name = track.as_ref().and_then(|t| t.subtitle_name.clone());
            let status = match track
                .as_ref()
                .map(|t| t.subtitle_status.as_str())
                .unwrap_or("")
            {
                "loaded" => "已挂上",
                "empty" => "这份字幕没有可读的句子",
                "error" => "这份字幕没能读出来",
                "none" | "" => "暂无字幕",
                _ => "状态未知",
            };
            widgets::clipped_text(
                &p,
                Pos2::new(x, y + 214.0),
                sub_name.as_deref().unwrap_or(status),
                theme::ui(13.0),
                if sub_name.is_some() {
                    theme::PAPER
                } else {
                    theme::MUTED
                },
                w - 185.0,
            );
            let choose =
                Rect::from_min_size(Pos2::new(x + w - 166.0, y + 203.0), Vec2::new(166.0, 36.0));
            if widgets::button(
                ui,
                choose,
                "subtitle-choose-file",
                "选择字幕…",
                ButtonKind::Soft,
                true,
            )
            .clicked()
            {
                match app.runtime.choose_subtitle() {
                    Ok(Some(name)) => {
                        app.pages.subtitle_notice = Some(format!("已挂上「{name}」。"));
                        app.refresh();
                    }
                    Ok(None) => {}
                    Err(error) => app.pages.subtitle_notice = Some(error),
                }
            }
            let helper: String =
                if let Some(error) = track.as_ref().and_then(|t| t.subtitle_error.clone()) {
                    error
                } else if status == "empty" {
                    // An attached file with no usable timed sentence must not
                    // fall through to the generic supported-formats hint.
                    "这份字幕没有可读的句子，请换一份字幕文件。".to_owned()
                } else if track.as_ref().map(|t| t.cues.is_empty()).unwrap_or(true) {
                    "支持 SRT、VTT、LRC、ASS。".to_owned()
                } else {
                    format!(
                        "{} 句 · {status}",
                        track.as_ref().map(|t| t.cues.len()).unwrap_or(0)
                    )
                };
            widgets::clipped_text(
                &p,
                Pos2::new(x, y + 236.0),
                &helper,
                theme::ui(10.5),
                if track
                    .as_ref()
                    .and_then(|t| t.subtitle_error.as_ref())
                    .is_some()
                {
                    Color32::from_rgb(228, 157, 140)
                } else {
                    theme::MUTED
                },
                w,
            );
            widgets::divider(&p, y + 258.0, x, x + w);

            p.text(
                Pos2::new(x, y + 273.0),
                Align2::LEFT_TOP,
                "对齐",
                theme::ui(9.0),
                theme::COPPER,
            );
            p.text(
                Pos2::new(x + w, y + 267.0),
                Align2::RIGHT_TOP,
                format!(
                    "{:+.0} ms",
                    track.as_ref().map(|t| t.offset_ms).unwrap_or(0.0)
                ),
                theme::display(17.0),
                theme::COPPER_BRIGHT,
            );
            let nudges: [(&str, f64, &str); 6] = [
                ("-500 ms", -500.0, "sub-offset-m500"),
                ("-100 ms", -100.0, "sub-offset-m100"),
                ("-50 ms", -50.0, "sub-offset-m50"),
                ("+50 ms", 50.0, "sub-offset-p50"),
                ("+100 ms", 100.0, "sub-offset-p100"),
                ("+500 ms", 500.0, "sub-offset-p500"),
            ];
            for (i, (label, delta, id)) in nudges.iter().enumerate() {
                let r = Rect::from_min_size(
                    Pos2::new(x + i as f32 * 66.0, y + 297.0),
                    Vec2::new(61.0, 30.0),
                );
                if widgets::button(ui, r, *id, label, ButtonKind::Ghost, track.is_some()).clicked()
                {
                    match app.runtime.nudge_offset_changed(*delta) {
                        Ok(true) => {
                            app.refresh();
                            app.pages.subtitle_notice = Some(format!("对齐已调整 {label}。"));
                        }
                        Ok(false) => {}
                        Err(error) => app.pages.subtitle_notice = Some(error),
                    }
                }
            }
            let reset = Rect::from_min_size(Pos2::new(x + 408.0, y + 297.0), Vec2::new(88.0, 30.0));
            if widgets::button(
                ui,
                reset,
                "sub-offset-reset",
                "归零",
                ButtonKind::Soft,
                track.is_some(),
            )
            .clicked()
            {
                match app.runtime.reset_offset() {
                    Ok(()) => {
                        app.refresh();
                        app.pages.subtitle_notice = Some("对齐已归零。".into());
                    }
                    Err(error) => app.pages.subtitle_notice = Some(error),
                }
            }
            widgets::divider(&p, y + 341.0, x, x + w);

            p.text(
                Pos2::new(x, y + 357.0),
                Align2::LEFT_TOP,
                "跟读",
                theme::ui(9.0),
                theme::COPPER,
            );
            let loop_text = if loop_state.active {
                let waiting = if loop_state.waiting {
                    format!("  ·  句间停 {} ms", loop_state.waiting_ms)
                } else {
                    String::new()
                };
                format!(
                    "第 {} 句  ·  第 {} / {} 遍{}",
                    loop_state.cue_index.map(|i| i + 1).unwrap_or_default(),
                    loop_state.pass,
                    loop_state.repeats,
                    waiting
                )
            } else if track.as_ref().map(|t| t.cues.is_empty()).unwrap_or(true) {
                "暂无可用字幕".to_owned()
            } else {
                "未开始".to_owned()
            };
            p.text(
                Pos2::new(x + w, y + 356.0),
                Align2::RIGHT_TOP,
                &loop_text,
                theme::ui(10.5),
                if loop_state.active {
                    theme::COPPER_BRIGHT
                } else {
                    theme::MUTED
                },
            );
            let can_sentence = track.as_ref().map(|t| !t.cues.is_empty()).unwrap_or(false)
                && playback.error.is_none();
            let prev = Rect::from_min_size(Pos2::new(x, y + 383.0), Vec2::new(88.0, 34.0));
            let next = Rect::from_min_size(Pos2::new(x + 95.0, y + 383.0), Vec2::new(88.0, 34.0));
            if widgets::button(
                ui,
                prev,
                "sub-sentence-prev",
                "上一句",
                ButtonKind::Ghost,
                can_sentence,
            )
            .clicked()
            {
                match app.runtime.sentence_step_moved(-1) {
                    Ok(true) => {
                        app.refresh();
                        app.pages.subtitle_notice = Some("上一句。".into());
                    }
                    Ok(false) => {}
                    Err(error) => app.pages.subtitle_notice = Some(error),
                }
            }
            if widgets::button(
                ui,
                next,
                "sub-sentence-next",
                "下一句",
                ButtonKind::Ghost,
                can_sentence,
            )
            .clicked()
            {
                match app.runtime.sentence_step_moved(1) {
                    Ok(true) => {
                        app.refresh();
                        app.pages.subtitle_notice = Some("下一句。".into());
                    }
                    Ok(false) => {}
                    Err(error) => app.pages.subtitle_notice = Some(error),
                }
            }
            let toggle =
                Rect::from_min_size(Pos2::new(x + 191.0, y + 383.0), Vec2::new(156.0, 34.0));
            if widgets::button(
                ui,
                toggle,
                "sub-sentence-loop",
                if loop_state.active {
                    "停下跟读"
                } else {
                    "跟读这一句"
                },
                if loop_state.active {
                    ButtonKind::Active
                } else {
                    ButtonKind::Primary
                },
                can_sentence || loop_state.active,
            )
            .clicked()
            {
                let was_active = loop_state.active;
                match app.runtime.toggle_sentence_loop() {
                    Ok(()) => {
                        app.refresh();
                        app.pages.subtitle_notice = Some(if was_active {
                            "跟读已停止。".into()
                        } else {
                            "跟读已开始。".into()
                        });
                    }
                    Err(error) => app.pages.subtitle_notice = Some(error),
                }
            }
            let info = if loop_state.active {
                "重复当前句；调整后自动对齐。"
            } else {
                "重放当前句，含前后留白。"
            };
            widgets::clipped_text(
                &p,
                Pos2::new(x, y + 427.0),
                info,
                theme::ui(10.5),
                theme::MUTED,
                w,
            );
            widgets::divider(&p, y + 447.0, x, x + w);

            p.text(
                Pos2::new(x, y + 464.0),
                Align2::LEFT_TOP,
                "节奏",
                theme::ui(9.0),
                theme::COPPER,
            );
            p.text(
                Pos2::new(x + w, y + 463.0),
                Align2::RIGHT_TOP,
                "自动保存",
                theme::ui(10.0),
                theme::MUTED,
            );
            let columns: [(&str, u32, &'static str, u32, u32, bool); 4] = [
                ("句前留白", sentence.before_ms, "ms", 50, 2000, false),
                ("句后余韵", sentence.after_ms, "ms", 50, 3000, false),
                ("句间停顿", sentence.pause_ms, "ms", 100, 5000, false),
                ("重复次数", sentence.repeats, "遍", 1, 20, true),
            ];
            for (i, (label, value, unit, step, max, repeat_kind)) in columns.iter().enumerate() {
                let col_w = (w - 24.0) / 4.0;
                let cx = x + col_w * i as f32 + col_w * 0.5;
                p.text(
                    Pos2::new(cx, y + 487.0),
                    Align2::CENTER_TOP,
                    *label,
                    theme::ui(10.5),
                    theme::MUTED,
                );
                p.text(
                    Pos2::new(cx, y + 509.0),
                    Align2::CENTER_CENTER,
                    format!("{value} {unit}"),
                    theme::ui(13.0),
                    theme::PAPER,
                );
                let minus =
                    Rect::from_center_size(Pos2::new(cx - 54.0, y + 509.0), Vec2::new(24.0, 28.0));
                let plus =
                    Rect::from_center_size(Pos2::new(cx + 54.0, y + 509.0), Vec2::new(24.0, 28.0));
                let min_allowed = if *repeat_kind { 1 } else { 0 };
                let mut changed = false;
                if widgets::button(
                    ui,
                    minus,
                    ("sub-rhythm-down", *label),
                    "-",
                    ButtonKind::Soft,
                    *value > min_allowed,
                )
                .clicked()
                {
                    changed = true;
                    let mut s = sentence.clone();
                    match i {
                        0 => s.before_ms = value.saturating_sub(*step).max(0),
                        1 => s.after_ms = value.saturating_sub(*step).max(0),
                        2 => s.pause_ms = value.saturating_sub(*step).max(0),
                        _ => s.repeats = value.saturating_sub(*step).max(1),
                    };
                    app.snapshot = app.runtime.set_sentence_settings(
                        s.before_ms,
                        s.after_ms,
                        s.pause_ms,
                        s.repeats,
                    );
                }
                if widgets::button(
                    ui,
                    plus,
                    ("sub-rhythm-up", *label),
                    "+",
                    ButtonKind::Soft,
                    *value < *max,
                )
                .clicked()
                {
                    changed = true;
                    let mut s = sentence.clone();
                    match i {
                        0 => s.before_ms = (value + *step).min(*max),
                        1 => s.after_ms = (value + *step).min(*max),
                        2 => s.pause_ms = (value + *step).min(*max),
                        _ => s.repeats = (value + *step).min(*max),
                    };
                    app.snapshot = app.runtime.set_sentence_settings(
                        s.before_ms,
                        s.after_ms,
                        s.pause_ms,
                        s.repeats,
                    );
                }
                if changed {
                    app.pages.subtitle_notice = Some("节奏已保存。".into());
                }
            }
            if let Some(notice) = app.pages.subtitle_notice.clone() {
                widgets::clipped_text(
                    &p,
                    Pos2::new(x, y + 532.0),
                    &notice,
                    theme::ui(10.5),
                    theme::COPPER_BRIGHT,
                    w,
                );
            }
        });
    if response.should_close() {
        app.pages.subtitle_open = false;
    }
}

pub(crate) fn notes_modals(app: &mut MuranApp, ctx: &egui::Context) {
    if let Some((id, initial)) = app.pages.note_editing.clone() {
        let Some(note) = app
            .snapshot
            .notes
            .iter()
            .find(|note| note.id == id)
            .cloned()
        else {
            app.pages.note_editing = None;
            return;
        };
        let mut text = initial;
        let mut save = false;
        let mut dismiss = false;
        let error = app.pages.note_modal_error.clone();
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(33, 20, 27))
            .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.40)))
            .corner_radius(18.0)
            .inner_margin(26);
        let response = egui::Modal::new(egui::Id::new("muran-edit-note"))
            .frame(frame)
            .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
            .show(ctx, |ui| {
                ui.set_width(540.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(540.0, 356.0), Sense::hover());
                let p = ui.painter().clone();
                let (x, y, w) = (rect.left(), rect.top(), rect.width());
                p.text(
                    Pos2::new(x, y + 23.0),
                    Align2::LEFT_TOP,
                    "编辑旁注",
                    theme::display(28.0),
                    theme::PAPER,
                );
                widgets::clipped_text(
                    &p,
                    Pos2::new(x, y + 69.0),
                    &format!(
                        "{}  ·  {}  ·  {}",
                        work_title_for_display(&note.work_title),
                        note.track_title,
                        theme::fmt_time(note.position_ms.max(0.0) as u64)
                    ),
                    theme::ui(10.5),
                    theme::MUTED,
                    w,
                );
                widgets::divider(&p, y + 94.0, x, x + w);
                let edit_rect = Rect::from_min_size(Pos2::new(x, y + 110.0), Vec2::new(w, 140.0));
                p.rect_filled(
                    edit_rect,
                    10.0,
                    Color32::from_rgba_unmultiplied(12, 8, 12, 185),
                );
                p.rect_stroke(
                    edit_rect,
                    10.0,
                    Stroke::new(1.0, alpha(theme::PAPER, 0.12)),
                    StrokeKind::Inside,
                );
                let edit_response = ui.put(
                    edit_rect.shrink2(Vec2::new(3.0, 2.0)),
                    egui::TextEdit::multiline(&mut text)
                        .font(theme::display(15.5))
                        .text_color(theme::PAPER)
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 10)))
                        .desired_width(w - 6.0)
                        .desired_rows(5),
                );
                if edit_response.has_focus() {
                    p.rect_stroke(
                        edit_rect,
                        10.0,
                        Stroke::new(1.0, alpha(theme::COPPER, 0.68)),
                        StrokeKind::Inside,
                    );
                }
                let count = text.chars().count();
                p.text(
                    Pos2::new(x + 1.0, y + 263.0),
                    Align2::LEFT_TOP,
                    format!("{count} / 800 字"),
                    theme::ui(10.0),
                    if count > 800 {
                        Color32::from_rgb(232, 157, 138)
                    } else {
                        theme::DIM
                    },
                );
                let note_line = if let Some(error) = error {
                    error
                } else if count > 800 {
                    "最多 800 字，请删短后再保存。".to_owned()
                } else if note.line.trim().is_empty() {
                    String::new()
                } else {
                    format!("仍夹着当时的字幕：「{}」", note.line.trim())
                };
                widgets::clipped_text(
                    &p,
                    Pos2::new(x + 1.0, y + 285.0),
                    &note_line,
                    theme::ui(10.0),
                    if count > 800 || app.pages.note_modal_error.is_some() {
                        Color32::from_rgb(232, 157, 138)
                    } else {
                        theme::MUTED
                    },
                    w,
                );
                let cancel =
                    Rect::from_min_size(Pos2::new(x + w - 238.0, y + 314.0), Vec2::new(90.0, 36.0));
                let ok = Rect::from_min_size(
                    Pos2::new(x + w - 140.0, y + 314.0),
                    Vec2::new(140.0, 36.0),
                );
                if widgets::button(
                    ui,
                    cancel,
                    "note-edit-cancel",
                    "取消",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    dismiss = true;
                }
                if widgets::button(
                    ui,
                    ok,
                    "note-edit-save",
                    "保存",
                    ButtonKind::Primary,
                    note_edit_save_enabled(&text),
                )
                .clicked()
                {
                    save = true;
                }
                text
            });
        let should_close = response.should_close();
        let new_text = response.inner;
        if should_close || dismiss {
            app.pages.note_editing = None;
            app.pages.note_modal_error = None;
        } else if save {
            match app.runtime.update_note(&id, new_text.trim()) {
                Ok(snapshot) => {
                    app.snapshot = snapshot;
                    app.pages.note_editing = None;
                    app.pages.note_modal_error = None;
                    app.notice("旁注已经改好。");
                }
                Err(error) => {
                    app.pages.note_modal_error = Some(error);
                    app.pages.note_editing = Some((id, new_text));
                }
            }
        } else {
            app.pages.note_editing = Some((id, new_text));
        }
        return;
    }
    if let Some(id) = app.pages.note_delete.clone() {
        let Some(note) = app
            .snapshot
            .notes
            .iter()
            .find(|note| note.id == id)
            .cloned()
        else {
            app.pages.note_delete = None;
            return;
        };
        let mut dismiss = false;
        let mut confirm = false;
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(36, 22, 29))
            .stroke(Stroke::new(
                1.0,
                alpha(Color32::from_rgb(214, 132, 116), 0.50),
            ))
            .corner_radius(18.0)
            .inner_margin(26);
        let response = egui::Modal::new(egui::Id::new("muran-delete-note"))
            .frame(frame)
            .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
            .show(ctx, |ui| {
                ui.set_width(466.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(466.0, 246.0), Sense::hover());
                let p = ui.painter().clone();
                let (x, y, w) = (rect.left(), rect.top(), rect.width());
                p.text(
                    Pos2::new(x, y + 24.0),
                    Align2::LEFT_TOP,
                    "删除这段旁注？",
                    theme::display(29.0),
                    theme::PAPER,
                );
                let source = if note.note.trim().is_empty() {
                    note.line.trim()
                } else {
                    note.note.trim()
                };
                let mut short: String = source.chars().take(44).collect();
                if source.chars().count() > 44 {
                    short.push('…');
                }
                let excerpt = format!("「{short}」");
                let quote_h = paragraph(
                    &p,
                    Pos2::new(x, y + 70.0),
                    &excerpt,
                    theme::display(15.5),
                    theme::COPPER_BRIGHT,
                    w,
                );
                let body_y = (y + 70.0 + quote_h + 18.0).min(y + 164.0);
                paragraph(
                    &p,
                    Pos2::new(x, body_y),
                    "删除后无法恢复，聆听和日记不受影响。",
                    theme::ui(12.0),
                    theme::MUTED,
                    w,
                );
                let cancel =
                    Rect::from_min_size(Pos2::new(x + w - 213.0, y + 190.0), Vec2::new(88.0, 40.0));
                let erase = Rect::from_min_size(
                    Pos2::new(x + w - 115.0, y + 190.0),
                    Vec2::new(115.0, 40.0),
                );
                if widgets::button(
                    ui,
                    cancel,
                    "note-delete-cancel",
                    "取消",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    dismiss = true;
                }
                if widgets::button(
                    ui,
                    erase,
                    "note-delete-confirm",
                    "删除旁注",
                    ButtonKind::Danger,
                    true,
                )
                .clicked()
                {
                    confirm = true;
                }
            });
        if response.should_close() || dismiss {
            app.pages.note_delete = None;
        }
        if confirm {
            match app.runtime.delete_note(&id) {
                Ok(snapshot) => {
                    app.snapshot = snapshot;
                    app.pages.note_delete = None;
                    app.notice("旁注已删除。");
                }
                Err(error) => {
                    app.pages.note_delete = None;
                    app.error(error);
                }
            }
        }
        return;
    }
    if let Some(date) = app.pages.journal_confirm_day.clone() {
        let Some(day) = app
            .snapshot
            .journal
            .iter()
            .find(|day| day.date == date)
            .cloned()
        else {
            app.pages.journal_confirm_day = None;
            return;
        };
        let mut dismiss = false;
        let mut confirm = false;
        let total: u64 = day.tracks.iter().map(|t| t.listened_ms).sum();
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(36, 22, 29))
            .stroke(Stroke::new(
                1.0,
                alpha(Color32::from_rgb(214, 132, 116), 0.50),
            ))
            .corner_radius(18.0)
            .inner_margin(26);
        let response = egui::Modal::new(egui::Id::new("muran-delete-journal-day"))
            .frame(frame)
            .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
            .show(ctx, |ui| {
                ui.set_width(466.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(466.0, 250.0), Sense::hover());
                let p = ui.painter().clone();
                let (x, y, w) = (rect.left(), rect.top(), rect.width());
                p.text(
                    Pos2::new(x, y + 24.0),
                    Align2::LEFT_TOP,
                    "删除当天日记？",
                    theme::display(29.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x, y + 77.0),
                    Align2::LEFT_TOP,
                    &day.date,
                    theme::display(24.0),
                    theme::COPPER_BRIGHT,
                );
                paragraph(
                    &p,
                    Pos2::new(x, y + 113.0),
                    &format!(
                        "当天 {} 条声音，共 {}。删除后无法恢复；仅删这份日记，音频与旁注不受影响。",
                        day.tracks.len(),
                        theme::fmt_time(total)
                    ),
                    theme::ui(12.0),
                    theme::MUTED,
                    w,
                );
                let cancel =
                    Rect::from_min_size(Pos2::new(x + w - 213.0, y + 198.0), Vec2::new(88.0, 40.0));
                let erase = Rect::from_min_size(
                    Pos2::new(x + w - 115.0, y + 198.0),
                    Vec2::new(115.0, 40.0),
                );
                if widgets::button(
                    ui,
                    cancel,
                    "journal-day-cancel",
                    "取消",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    dismiss = true;
                }
                if widgets::button(
                    ui,
                    erase,
                    "journal-day-confirm",
                    "删除当天",
                    ButtonKind::Danger,
                    true,
                )
                .clicked()
                {
                    confirm = true;
                }
            });
        if response.should_close() || dismiss {
            app.pages.journal_confirm_day = None;
        }
        if confirm {
            match app.runtime.delete_journal_day(&date) {
                Ok(snapshot) => {
                    app.snapshot = snapshot;
                    app.pages.journal_confirm_day = None;
                    app.notice("当天日记已删除。");
                }
                Err(error) => {
                    app.pages.journal_confirm_day = None;
                    app.error(error);
                }
            }
        }
        return;
    }
    if app.pages.journal_confirm_clear {
        let mut dismiss = false;
        let mut confirm = false;
        let days = app.snapshot.journal.len();
        let tracks: usize = app.snapshot.journal.iter().map(|d| d.tracks.len()).sum();
        let frame = egui::Frame::NONE
            .fill(Color32::from_rgb(36, 22, 29))
            .stroke(Stroke::new(
                1.0,
                alpha(Color32::from_rgb(214, 132, 116), 0.50),
            ))
            .corner_radius(18.0)
            .inner_margin(26);
        let response = egui::Modal::new(egui::Id::new("muran-clear-journal"))
            .frame(frame)
            .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
            .show(ctx, |ui| {
                ui.set_width(466.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(466.0, 250.0), Sense::hover());
                let p = ui.painter().clone();
                let (x, y, w) = (rect.left(), rect.top(), rect.width());
                p.text(
                    Pos2::new(x, y + 24.0),
                    Align2::LEFT_TOP,
                    "清空聆听日记？",
                    theme::display(29.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x, y + 77.0),
                    Align2::LEFT_TOP,
                    format!("{days} 天  ·  {tracks} 条聆听记录"),
                    theme::ui(13.0),
                    theme::COPPER_BRIGHT,
                );
                paragraph(
                    &p,
                    Pos2::new(x, y + 113.0),
                    "无法恢复。只清空聆听日记，音乐、封面、旁注和设置均保留。",
                    theme::ui(12.0),
                    theme::MUTED,
                    w,
                );
                let cancel =
                    Rect::from_min_size(Pos2::new(x + w - 213.0, y + 198.0), Vec2::new(88.0, 40.0));
                let erase = Rect::from_min_size(
                    Pos2::new(x + w - 115.0, y + 198.0),
                    Vec2::new(115.0, 40.0),
                );
                if widgets::button(
                    ui,
                    cancel,
                    "journal-clear-cancel",
                    "取消",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    dismiss = true;
                }
                if widgets::button(
                    ui,
                    erase,
                    "journal-clear-confirm",
                    "清空日记",
                    ButtonKind::Danger,
                    true,
                )
                .clicked()
                {
                    confirm = true;
                }
            });
        if response.should_close() || dismiss {
            app.pages.journal_confirm_clear = false;
        }
        if confirm {
            match app.runtime.clear_journal() {
                Ok(snapshot) => {
                    app.snapshot = snapshot;
                    app.pages.journal_confirm_clear = false;
                    app.notice("聆听日记已清空，旁注保留。");
                }
                Err(error) => {
                    app.pages.journal_confirm_clear = false;
                    app.error(error);
                }
            }
        }
    }
    postcard_modal(app, ctx);
}

/// The studio preview and explicit local save. The PNG is already in memory
/// before this modal opens; the only file-system write is the user's chosen
/// destination after the native save dialog returns.
fn postcard_modal(app: &mut MuranApp, ctx: &egui::Context) {
    let Some(mut state) = app.pages.postcard.take() else {
        return;
    };
    let mut dismiss = false;
    let mut save = false;
    let mut retry = false;
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(34, 20, 28))
        .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.34)))
        .corner_radius(18.0)
        .inner_margin(26);
    let response = egui::Modal::new(egui::Id::new("muran-postcard-studio"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 190))
        .show(ctx, |ui| {
            let width = 660.0;
            ui.set_width(width);
            let header_h = 82.0;
            // Leave room for the frame margins and the fixed header/status/actions
            // even when the window is at its 620 px minimum logical height.
            let area_h = (ctx.content_rect().height() - 244.0).clamp(120.0, 390.0);
            let (show_w, show_h) = if let Some(texture) = state.texture.as_ref() {
                let native_size = texture.size_vec2();
                let scale = (width / native_size.x).min(area_h / native_size.y);
                (native_size.x * scale, native_size.y * scale)
            } else {
                (width, 118.0)
            };
            let total_h = header_h + show_h + 12.0 + 27.0 + 25.0 + 40.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());
            let p = ui.painter().clone();
            let (x, y) = (rect.left(), rect.top());
            widgets::clipped_text(
                &p,
                Pos2::new(x, y + 22.0),
                &state.note.track_title,
                theme::display(24.0),
                theme::PAPER,
                width,
            );
            widgets::clipped_text(
                &p,
                Pos2::new(x + 1.0, y + 56.0),
                &format!(
                    "{}  ·  {}  ·  {}",
                    work_title_for_display(&state.note.work_title),
                    state.note.day,
                    crate::postcard::format_time(state.note.position_ms)
                ),
                theme::ui(10.5),
                theme::MUTED,
                width,
            );
            let preview_y = y + header_h;
            if let Some(texture) = state.texture.as_ref() {
                let image_rect = Rect::from_min_size(
                    Pos2::new(x + (width - show_w) / 2.0, preview_y),
                    Vec2::new(show_w, show_h),
                );
                theme::shadow(&p, image_rect, 10.0, 16.0, 0.34);
                p.image(
                    texture.id(),
                    image_rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                p.rect_stroke(
                    image_rect.expand(0.5),
                    6.0,
                    Stroke::new(1.0, alpha(theme::PAPER, 0.16)),
                    StrokeKind::Outside,
                );
            } else {
                let error_rect =
                    Rect::from_min_size(Pos2::new(x, preview_y), Vec2::new(width, show_h));
                p.rect_filled(
                    error_rect,
                    12.0,
                    Color32::from_rgba_unmultiplied(15, 9, 14, 190),
                );
                p.rect_stroke(
                    error_rect,
                    12.0,
                    Stroke::new(1.0, alpha(Color32::from_rgb(214, 132, 116), 0.35)),
                    StrokeKind::Inside,
                );
                widgets::draw_icon(
                    &p,
                    "picture",
                    Pos2::new(x + 35.0, preview_y + show_h / 2.0),
                    24.0,
                    alpha(theme::COPPER, 0.74),
                );
                paragraph(
                    &p,
                    Pos2::new(x + 62.0, preview_y + show_h / 2.0 - 14.0),
                    state.error.as_deref().unwrap_or("明信片生成失败。"),
                    theme::ui(13.0),
                    Color32::from_rgb(238, 167, 147),
                    width - 88.0,
                );
            }
            let description_y = preview_y + show_h + 12.0;
            let description = "PNG 含插画、字幕、时间与旁注；仅保存在本机。";
            p.text(
                Pos2::new(x + 1.0, description_y),
                Align2::LEFT_TOP,
                description,
                theme::ui(10.5),
                theme::MUTED,
            );
            if state.texture.is_some() {
                p.text(
                    Pos2::new(x + width - 1.0, description_y),
                    Align2::RIGHT_TOP,
                    format!("{} × {} px  ·  PNG", state.width, state.height),
                    theme::ui(10.0),
                    theme::COPPER,
                );
            }
            let status_y = description_y + 27.0;
            if let Some(message) = state.message.as_deref() {
                widgets::clipped_text(
                    &p,
                    Pos2::new(x + 1.0, status_y),
                    message,
                    theme::ui(11.0),
                    theme::COPPER_BRIGHT,
                    width,
                );
            } else if state.texture.is_some() {
                if let Some(error) = state.error.as_deref() {
                    widgets::clipped_text(
                        &p,
                        Pos2::new(x + 1.0, status_y),
                        error,
                        theme::ui(11.0),
                        Color32::from_rgb(238, 167, 147),
                        width,
                    );
                }
            }
            let button_y = status_y + 25.0;
            let close_rect = Rect::from_min_size(
                Pos2::new(x + width - 132.0 - 10.0 - 190.0, button_y),
                Vec2::new(132.0, 40.0),
            );
            if widgets::button(
                ui,
                close_rect,
                "postcard-close",
                "返回",
                ButtonKind::Ghost,
                true,
            )
            .clicked()
            {
                dismiss = true;
            }
            let action_rect = Rect::from_min_size(
                Pos2::new(x + width - 190.0, button_y),
                Vec2::new(190.0, 40.0),
            );
            if state.texture.is_some() {
                if widgets::button(
                    ui,
                    action_rect,
                    "postcard-save",
                    "保存 PNG…",
                    ButtonKind::Primary,
                    state.png.is_some(),
                )
                .clicked()
                {
                    save = true;
                }
            } else if widgets::button(
                ui,
                action_rect,
                "postcard-retry",
                "重试画面",
                ButtonKind::Primary,
                true,
            )
            .clicked()
            {
                retry = true;
            }
        });
    let closed = response.should_close() || dismiss;
    if retry {
        let note = state.note.clone();
        app.pages.postcard = Some(PostcardPreview::open(&note, ctx));
        return;
    }
    if save && state.png.is_some() {
        match crate::postcard::export_postcard(state.png.as_deref().unwrap_or_default()) {
            Ok(crate::exports::ExportOutcome::Saved(path)) => {
                let message = format!("明信片已保存到 {}", path.display());
                state.message = Some(message.clone());
                state.error = None;
                app.notice(message);
            }
            Ok(crate::exports::ExportOutcome::Cancelled) => {
                state.message = Some("已取消，未保存。".to_owned());
                state.error = None;
            }
            Err(error) => {
                state.error = Some(error.clone());
                state.message = None;
                app.error(error);
            }
        }
    }
    if !closed {
        app.pages.postcard = Some(state);
    }
}

#[derive(Clone, Copy, Debug)]
struct ScoresLayout {
    top: f32,
    list_w: f32,
    list_x: f32,
    hero_right: f32,
    cover_side: f32,
    info_x: f32,
    info_w: f32,
}

fn scores_layout(width: f32, bottom: f32) -> ScoresLayout {
    let left = 48.0;
    let right = width - 48.0;
    let compact = width < 860.0;
    let top = if compact { 180.0 } else { 218.0 };
    let list_w = if compact {
        (width * 0.36).clamp(250.0, 310.0)
    } else {
        (width * 0.295).clamp(310.0, 440.0)
    };
    let list_x = right - list_w;
    let hero_gap = if compact { 16.0 } else { 28.0 };
    let hero_right = list_x - hero_gap;
    let cover_side = if compact {
        (width - 602.0).clamp(118.0, 158.0)
    } else if width < 1050.0 {
        // Keep enough width beside the sleeve for a readable title at the
        // supported minimum; the tall-window cap made this column too narrow.
        (width - 702.0).clamp(158.0, 230.0)
    } else {
        (bottom - top - 150.0).clamp(190.0, 280.0)
    };
    let info_gap = if compact { 16.0 } else { 28.0 };
    let info_x = left + cover_side + info_gap;
    ScoresLayout {
        top,
        list_w,
        list_x,
        hero_right,
        cover_side,
        info_x,
        info_w: (hero_right - info_x).max(1.0),
    }
}

#[derive(Clone, Copy, Debug)]
struct LibraryLayout {
    dense: bool,
    top: f32,
    root_y: f32,
    rail_w: f32,
    rail_gap: f32,
}

fn library_layout(rect: Rect) -> LibraryLayout {
    let width = rect.width();
    let dense = width < 860.0 || rect.bottom() < 560.0;
    LibraryLayout {
        dense,
        top: if dense { 210.0 } else { 232.0 },
        root_y: if dense { 174.0 } else { 194.0 },
        rail_w: if width < 860.0 {
            (width * 0.25).clamp(188.0, 230.0)
        } else {
            (width * 0.25).clamp(248.0, 304.0)
        },
        rail_gap: if width < 860.0 { 16.0 } else { 24.0 },
    }
}

impl MuranApp {
    pub(crate) fn scores(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, 96.0),
            Align2::LEFT_TOP,
            "开放古典",
            theme::display(32.0),
            theme::PAPER,
        );
        let ScoresLayout {
            top,
            list_w,
            list_x,
            cover_side,
            info_x,
            info_w,
            ..
        } = scores_layout(w, bottom);
        let compact = w < 860.0;

        let root = self.runtime.classical_root().ok();
        let catalog = classical::catalog_view(root.as_deref());
        if self.pages.scores_selected.is_empty()
            || !catalog
                .editions
                .iter()
                .any(|e| e.id == self.pages.scores_selected)
        {
            self.pages.scores_selected = if catalog.editions.iter().any(|e| e.id == "steppes") {
                "steppes".to_owned()
            } else {
                catalog
                    .editions
                    .first()
                    .map(|e| e.id.clone())
                    .unwrap_or_default()
            };
        }
        let installed = catalog
            .editions
            .iter()
            .filter(|e| e.installed_work_id.is_some())
            .count();
        let active = self.classical.progress();

        let search_w = 288.0;
        let search = Rect::from_min_size(
            Pos2::new(right - search_w, 103.0),
            Vec2::new(search_w, 38.0),
        );
        text_field(
            ui,
            search,
            &mut self.pages.scores_search,
            "搜索作曲家、作品或演奏者",
            12.5,
            39,
        );
        reconcile_scores_selection(
            &mut self.pages.scores_selected,
            &self.pages.scores_search.clone(),
            &self.pages.scores_composer.clone(),
            &self.pages.scores_series.clone(),
            &catalog.editions,
        );
        let selected_id = self.pages.scores_selected.clone();
        let Some(edition) = catalog
            .editions
            .iter()
            .find(|e| e.id == selected_id)
            .cloned()
        else {
            // No visible edition means no detail. Keep the search and right
            // pane visible so the zero-result state explains itself.
            let searching = !self.pages.scores_search.trim().is_empty();
            painter.text(
                Pos2::new(list_x, top - 2.0),
                Align2::LEFT_TOP,
                if searching {
                    "搜索结果"
                } else {
                    "开放古典"
                },
                theme::display(21.0),
                theme::PAPER,
            );
            if searching {
                painter.text(
                    Pos2::new(right, top + 10.0),
                    Align2::RIGHT_TOP,
                    "0 项",
                    theme::ui(10.5),
                    theme::MUTED,
                );
            }
            let center = Pos2::new(list_x + list_w * 0.5, top + 146.0);
            widgets::draw_icon(
                &painter,
                "search",
                center,
                25.0,
                alpha(theme::COPPER_BRIGHT, 0.64),
            );
            painter.text(
                Pos2::new(center.x, center.y + 43.0),
                Align2::CENTER_CENTER,
                "没有找到作品",
                theme::ui(16.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(center.x, center.y + 69.0),
                Align2::CENTER_CENTER,
                "换个关键词，或清空搜索后按作曲家浏览。",
                theme::ui(11.5),
                theme::MUTED,
            );
            return;
        };
        widgets::draw_icon(
            &painter,
            "search",
            search.left_center() + Vec2::new(20.0, 0.0),
            15.0,
            alpha(theme::PAPER, 0.38),
        );

        let cover = Rect::from_min_size(Pos2::new(left, top), Vec2::splat(cover_side));
        theme::shadow(&painter, cover, 12.0, 30.0, 0.70);
        if let Some(tex) = self.art.embedded_thumb(ui.ctx(), &edition.id, 512) {
            let image = egui::Image::new(egui::load::SizedTexture::new(tex, cover.size()))
                .fit_to_exact_size(cover.size())
                .corner_radius(12.0);
            ui.put(cover, image);
        } else {
            painter.rect_filled(cover, 12.0, Color32::from_rgb(55, 35, 41));
        }
        painter.rect_stroke(
            cover,
            12.0,
            Stroke::new(1.0, alpha(theme::COPPER_BRIGHT, 0.20)),
            StrokeKind::Inside,
        );

        let mut y = top + 1.0;
        widgets::clipped_text(
            &painter,
            Pos2::new(info_x, y),
            &edition.composer_zh,
            theme::ui(13.0),
            theme::COPPER,
            info_w,
        );
        y += if compact { 24.0 } else { 27.0 };
        let title_size = if info_w < 230.0 {
            22.0
        } else if info_w < 250.0 {
            24.0
        } else if info_w < 320.0 {
            27.0
        } else {
            33.0
        };
        y += paragraph(
            &painter,
            Pos2::new(info_x, y),
            &edition.title_zh,
            theme::display(title_size),
            theme::PAPER,
            info_w,
        ) + if compact { 6.0 } else { 10.0 };
        y += paragraph(
            &painter,
            Pos2::new(info_x, y),
            &format!(
                "{}  ·  {}  ·  {}",
                edition.performer, edition.role_zh, edition.year
            ),
            theme::ui(13.5),
            theme::PAPER,
            info_w,
        ) + if compact { 5.0 } else { 7.0 };
        widgets::clipped_text(
            &painter,
            Pos2::new(info_x, y),
            &format!("录音  {}", edition.recording_zh),
            theme::ui(11.5),
            theme::MUTED,
            info_w,
        );
        y += if compact { 24.0 } else { 30.0 };

        let action_y = (y + if compact { 8.0 } else { 12.0 }).max(top + cover_side - 62.0);
        let action_w = info_w.min(310.0);
        let mut hero_bottom = cover.bottom();
        let own_progress = active
            .as_ref()
            .filter(|p| p.edition_id == edition.id)
            .cloned();
        let own_active = own_progress
            .as_ref()
            .map(|p| matches!(p.phase.as_str(), "downloading" | "finishing" | "cancelling"))
            .unwrap_or(false);
        if edition.installed_work_id.is_some() {
            let b = Rect::from_min_size(Pos2::new(info_x, action_y), Vec2::new(action_w, 46.0));
            if widgets::button(
                ui,
                b,
                "scores-listen",
                "去聆听室",
                ButtonKind::Primary,
                true,
            )
            .clicked()
            {
                let id = edition.installed_work_id.clone().unwrap_or_default();
                if let Err(error) = self.runtime.select_work(&id) {
                    self.error(error);
                } else {
                    self.screen = Screen::Room;
                    self.refresh();
                }
            }
            painter.text(
                Pos2::new(info_x, b.bottom() + 10.0),
                Align2::LEFT_TOP,
                "已下载  ·  离线可听",
                theme::ui(10.5),
                theme::COPPER,
            );
            hero_bottom = hero_bottom.max(b.bottom() + 27.0);
        } else if let Some(progress) = own_progress.as_ref().filter(|_| own_active) {
            let pct = if progress.total_bytes > 0 {
                (progress.bytes_done as f64 / progress.total_bytes as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                100.0
            };
            painter.text(
                Pos2::new(info_x, action_y),
                Align2::LEFT_TOP,
                progress_phase(progress),
                theme::ui(13.0),
                theme::COPPER_BRIGHT,
            );
            painter.text(
                Pos2::new(info_x + action_w, action_y),
                Align2::RIGHT_TOP,
                format!("{pct:.0}%"),
                theme::ui(13.0),
                theme::PAPER,
            );
            let bar = Rect::from_min_max(
                Pos2::new(info_x, action_y + 25.0),
                Pos2::new(info_x + action_w, action_y + 30.0),
            );
            painter.rect_filled(bar, 2.5, alpha(theme::PAPER, 0.12));
            painter.rect_filled(
                Rect::from_min_max(
                    bar.min,
                    Pos2::new(bar.left() + bar.width() * pct as f32 / 100.0, bar.bottom()),
                ),
                2.5,
                theme::COPPER_BRIGHT,
            );
            let detail = match progress.current_title.as_ref() {
                Some(title) if progress.phase == "downloading" => format!(
                    "{}  /  {}  ·  {}",
                    progress.tracks_done, progress.total_tracks, title
                ),
                _ => format!(
                    "{}  /  {} 首  ·  {}",
                    progress.tracks_done,
                    progress.total_tracks,
                    theme::fmt_bytes(progress.bytes_done)
                ),
            };
            widgets::clipped_text(
                &painter,
                Pos2::new(info_x, action_y + 39.0),
                &detail,
                theme::ui(10.5),
                theme::MUTED,
                action_w,
            );
            if progress.phase == "downloading" {
                let cancel =
                    Rect::from_min_size(Pos2::new(info_x, action_y + 65.0), Vec2::new(116.0, 34.0));
                if widgets::button(
                    ui,
                    cancel,
                    "scores-cancel",
                    "取消下载",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    if let Err(error) = self
                        .classical
                        .cancel(&NativeEvents::new(ui.ctx().clone()), &edition.id)
                    {
                        self.error(error);
                    }
                }
            }
            hero_bottom = hero_bottom.max(
                action_y
                    + if progress.phase == "downloading" {
                        99.0
                    } else {
                        56.0
                    },
            );
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        } else {
            let blocked = active
                .as_ref()
                .map(|p| {
                    p.edition_id != edition.id
                        && matches!(p.phase.as_str(), "downloading" | "finishing" | "cancelling")
                })
                .unwrap_or(false);
            let label = if own_progress.as_ref().map(|p| p.phase.as_str()) == Some("failed") {
                "再试一次".to_owned()
            } else {
                format!("下载到馆藏  ·  {}", theme::fmt_bytes(edition.total_bytes))
            };
            let b = Rect::from_min_size(Pos2::new(info_x, action_y), Vec2::new(action_w, 46.0));
            if widgets::button(ui, b, "scores-start", &label, ButtonKind::Primary, !blocked)
                .clicked()
                && !blocked
            {
                match self.classical.start(
                    NativeEvents::new(ui.ctx().clone()),
                    self.runtime.clone(),
                    &edition.id,
                ) {
                    Ok(_) => self.notice(format!("《{}》开始入馆。", edition.title_zh)),
                    Err(error) => self.error(error),
                }
            }
            let mut action_bottom = b.bottom();
            if blocked {
                action_bottom += 11.0
                    + paragraph(
                        &painter,
                        Pos2::new(info_x, b.bottom() + 11.0),
                        "先完成当前下载。",
                        theme::ui(10.5),
                        theme::MUTED,
                        action_w,
                    );
            } else if let Some(error) = own_progress
                .as_ref()
                .filter(|p| p.phase == "failed")
                .and_then(|p| p.error.as_deref())
            {
                action_bottom += 11.0
                    + paragraph(
                        &painter,
                        Pos2::new(info_x, b.bottom() + 11.0),
                        error,
                        theme::ui(10.5),
                        Color32::from_rgb(228, 155, 136),
                        action_w,
                    );
            }
            if own_progress.as_ref().map(|p| p.phase.as_str()) == Some("cancelled") {
                // The cancelled progress remains inspectable; the primary button above is a fresh start.
            }
            hero_bottom = hero_bottom.max(action_bottom);
        }

        // Provenance lives under the jacket and stays part of the same page,
        // never hidden behind a hover or a modal.
        let meta_x = left;
        let meta_w = (list_x - 28.0 - left).max(260.0);
        let mut py = hero_bottom + if compact { 14.0 } else { 20.0 };
        widgets::divider(&painter, py, meta_x, meta_x + meta_w);
        py += if compact { 8.0 } else { 10.0 };
        painter.text(
            Pos2::new(meta_x, py),
            Align2::LEFT_TOP,
            "来源与许可",
            theme::ui(9.5),
            theme::COPPER,
        );
        py += if compact { 17.0 } else { 19.0 };
        let source_resp = painter.text(
            Pos2::new(meta_x, py),
            Align2::LEFT_TOP,
            format!("来源  {}  ↗", edition.source),
            theme::ui(11.5),
            theme::COPPER_BRIGHT,
        );
        let sr = ui
            .interact(
                Rect::from_min_size(source_resp.min, Vec2::new(source_resp.width() + 6.0, 20.0)),
                ui.scope_id().with("scores-source-link-click"),
                Sense::click(),
            )
            .on_hover_text("在浏览器里打开来源页");
        if sr.clicked() {
            open_external(if edition.source_page_url.is_empty() {
                &edition.source_url
            } else {
                &edition.source_page_url
            });
        }
        let license_pos = if compact {
            Pos2::new(meta_x, py + 18.0)
        } else {
            Pos2::new(meta_x + 235.0, py)
        };
        let license = painter.text(
            license_pos,
            Align2::LEFT_TOP,
            format!("许可  {}  ↗", edition.license),
            theme::ui(11.5),
            theme::COPPER_BRIGHT,
        );
        let lr = ui.interact(
            Rect::from_min_size(license.min, Vec2::new(license.width() + 6.0, 20.0)),
            ui.scope_id().with("scores-license-link"),
            Sense::click(),
        );
        if lr.clicked() {
            open_external(&edition.license_url);
        }
        py += if compact { 36.0 } else { 21.0 };
        py += paragraph(
            &painter,
            Pos2::new(meta_x, py),
            &edition.rights_note,
            theme::ui(11.0),
            theme::MUTED,
            meta_w,
        ) + 5.0;
        if py + 28.0 < bottom {
            py += paragraph(
                &painter,
                Pos2::new(meta_x, py),
                &edition.transfer_note_zh,
                theme::ui(11.0),
                alpha(theme::MUTED, 0.86),
                meta_w,
            ) + 4.0;
        }
        if py + 22.0 < bottom {
            painter.text(
                Pos2::new(meta_x, py + 2.0),
                Align2::LEFT_TOP,
                format!(
                    "{} 首  ·  {}  ·  {}",
                    edition.track_count,
                    theme::fmt_time(edition.total_duration_ms),
                    theme::fmt_bytes(edition.total_bytes)
                ),
                theme::ui(10.0),
                theme::DIM,
            );
        }

        // A three-step catalogue: composer → series → work. Search is the
        // flat shortcut; browsing keeps context and shows only one level.
        let query = self.pages.scores_search.trim().to_lowercase();
        let searching = !query.is_empty();
        let composer_filter = self.pages.scores_composer.clone();
        let series_filter = self.pages.scores_series.clone();
        let mut filtered_works: Vec<ClassicalEdition> = Vec::new();
        let mut composers: Vec<(String, String, u64)> = Vec::new();
        let mut series: Vec<(String, String, u64)> = Vec::new();
        if searching {
            filtered_works = scores_search_results(&catalog.editions, &query);
            painter.text(
                Pos2::new(list_x, top - 2.0),
                Align2::LEFT_TOP,
                "搜索结果",
                theme::display(21.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(right, top + 10.0),
                Align2::RIGHT_TOP,
                format!("{} 项", filtered_works.len()),
                theme::ui(10.5),
                theme::MUTED,
            );
        } else if composer_filter.is_empty() {
            for e in &catalog.editions {
                tally_edition_group(&mut composers, &e.composer_en, &e.composer_zh);
            }
            composers.sort_by(|a, b| a.0.cmp(&b.0));
            painter.text(
                Pos2::new(list_x, top - 2.0),
                Align2::LEFT_TOP,
                "作曲家",
                theme::display(21.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(right, top + 10.0),
                Align2::RIGHT_TOP,
                format!("已入馆 {installed} / {}", catalog.editions.len()),
                theme::ui(10.5),
                theme::MUTED,
            );
        } else {
            let composer_zh = catalog
                .editions
                .iter()
                .find(|e| e.composer_en == composer_filter)
                .map(|e| e.composer_zh.as_str())
                .unwrap_or("作曲家");
            let back_label = if series_filter.is_empty() {
                "‹ 作曲家".to_owned()
            } else {
                "‹ 系列".to_owned()
            };
            let back = ui
                .interact(
                    Rect::from_min_size(Pos2::new(list_x, top - 4.0), Vec2::new(150.0, 32.0)),
                    ui.scope_id().with("scores-browser-back"),
                    Sense::click(),
                )
                .on_hover_text(if series_filter.is_empty() {
                    "全部作曲家"
                } else {
                    "返回系列"
                });
            painter.text(
                Pos2::new(list_x + 1.0, top + 1.0),
                Align2::LEFT_TOP,
                &back_label,
                theme::ui(12.5),
                if back.hovered() {
                    theme::PAPER
                } else {
                    theme::COPPER_BRIGHT
                },
            );
            if back.clicked() {
                if series_filter.is_empty() {
                    self.pages.scores_composer.clear();
                }
                self.pages.scores_series.clear();
            }
            if series_filter.is_empty() {
                for e in catalog
                    .editions
                    .iter()
                    .filter(|e| e.composer_en == composer_filter)
                {
                    tally_edition_group(&mut series, &e.series_en, &e.series_zh);
                }
                series.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
                widgets::clipped_text(
                    &painter,
                    Pos2::new(list_x + 112.0, top + 1.0),
                    composer_zh,
                    theme::display(21.0),
                    theme::PAPER,
                    list_w - 116.0,
                );
            } else {
                filtered_works =
                    scores_browse_results(&catalog.editions, &composer_filter, &series_filter);
                // The heading uses the same series label as the row that was chosen.
                if let Some(zh) = catalog
                    .editions
                    .iter()
                    .find(|e| e.composer_en == composer_filter && e.series_en == series_filter)
                    .map(|e| e.series_zh.as_str())
                {
                    widgets::clipped_text(
                        &painter,
                        Pos2::new(list_x + 112.0, top + 1.0),
                        zh,
                        theme::display(21.0),
                        theme::PAPER,
                        list_w - 116.0,
                    );
                }
                painter.text(
                    Pos2::new(right, top + 10.0),
                    Align2::RIGHT_TOP,
                    format!("{} 项", filtered_works.len()),
                    theme::ui(10.5),
                    theme::MUTED,
                );
            }
        }
        let rows_top = top + 42.0;
        let rows_rect =
            Rect::from_min_max(Pos2::new(list_x, rows_top), Pos2::new(right, bottom - 18.0));
        let scroll_key =
            format!("scores-browse-{searching}-{query}-{composer_filter}-{series_filter}");
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rows_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let mut choose_composer: Option<String> = None;
        let mut choose_series: Option<String> = None;
        let mut choose_work: Option<String> = None;
        egui::ScrollArea::vertical()
            .id_salt(scroll_key)
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_width((rows_rect.width() - 5.0).max(100.0));
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
                if !searching && composer_filter.is_empty() {
                    for (_, zh, count) in &composers {
                        let (row, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 55.0),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            ui.painter()
                                .rect_filled(row, 9.0, alpha(theme::PAPER, 0.055));
                        }
                        ui.painter().text(
                            Pos2::new(row.left() + 12.0, row.top() + 7.0),
                            Align2::LEFT_TOP,
                            zh,
                            theme::ui(17.0),
                            theme::PAPER,
                        );
                        let en = composers
                            .iter()
                            .find(|x| x.1 == *zh)
                            .map(|x| x.0.as_str())
                            .unwrap_or("");
                        ui.painter().text(
                            Pos2::new(row.left() + 13.0, row.top() + 32.0),
                            Align2::LEFT_TOP,
                            en,
                            theme::ui(10.0),
                            theme::MUTED,
                        );
                        ui.painter().text(
                            Pos2::new(row.right() - 31.0, row.center().y),
                            Align2::RIGHT_CENTER,
                            format!("{count} 项"),
                            theme::ui(11.0),
                            theme::MUTED,
                        );
                        ui.painter().text(
                            Pos2::new(row.right() - 13.0, row.center().y - 1.0),
                            Align2::CENTER_CENTER,
                            "›",
                            theme::ui(19.0),
                            theme::COPPER,
                        );
                        if resp.clicked() {
                            choose_composer =
                                composers.iter().find(|x| x.1 == *zh).map(|x| x.0.clone());
                        }
                    }
                } else if !searching && series_filter.is_empty() {
                    for (_, zh, count) in &series {
                        let (row, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 53.0),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            ui.painter()
                                .rect_filled(row, 9.0, alpha(theme::PAPER, 0.055));
                        }
                        ui.painter().text(
                            Pos2::new(row.left() + 12.0, row.center().y - 1.0),
                            Align2::LEFT_CENTER,
                            zh,
                            theme::ui(16.0),
                            theme::PAPER,
                        );
                        ui.painter().text(
                            Pos2::new(row.right() - 31.0, row.center().y),
                            Align2::RIGHT_CENTER,
                            format!("{count} 项"),
                            theme::ui(11.0),
                            theme::MUTED,
                        );
                        ui.painter().text(
                            Pos2::new(row.right() - 13.0, row.center().y - 1.0),
                            Align2::CENTER_CENTER,
                            "›",
                            theme::ui(19.0),
                            theme::COPPER,
                        );
                        if resp.clicked() {
                            choose_series = series.iter().find(|x| x.1 == *zh).map(|x| x.0.clone());
                        }
                    }
                } else {
                    let items: Vec<&ClassicalEdition> = filtered_works.iter().collect();
                    if items.is_empty() {
                        ui.painter().text(
                            Pos2::new(rows_rect.left(), rows_rect.top() + 22.0),
                            Align2::LEFT_TOP,
                            "没有找到作品",
                            theme::ui(13.0),
                            theme::MUTED,
                        );
                    }
                    for item in items {
                        let (row, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 58.0),
                            Sense::click(),
                        );
                        let selected = item.id == selected_id;
                        if selected {
                            ui.painter()
                                .rect_filled(row, 9.0, alpha(theme::COPPER, 0.105));
                            ui.painter().rect_stroke(
                                row,
                                9.0,
                                Stroke::new(1.0, alpha(theme::COPPER, 0.42)),
                                StrokeKind::Inside,
                            );
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(row, 9.0, alpha(theme::PAPER, 0.055));
                        }
                        let thumb = Rect::from_min_size(
                            Pos2::new(row.left() + 7.0, row.center().y - 22.0),
                            Vec2::splat(44.0),
                        );
                        // Scrolled-away shelves neither decode nor keep an
                        // animation clock awake.
                        if ui.is_rect_visible(thumb) {
                            if let Some(tex) = self.art.embedded_thumb(ui.ctx(), &item.id, 96) {
                                ui.painter().image(
                                    tex,
                                    thumb,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                        }
                        let text_x = thumb.right() + 10.0;
                        let title_w = (row.right() - text_x - 30.0).max(60.0);
                        widgets::clipped_text(
                            ui.painter(),
                            Pos2::new(text_x, row.top() + 10.0),
                            &item.title_zh,
                            theme::ui(12.5),
                            if selected {
                                theme::COPPER_BRIGHT
                            } else {
                                theme::PAPER
                            },
                            title_w,
                        );
                        let sub = if searching {
                            format!(
                                "{} · {} · {}",
                                item.composer_zh, item.series_zh, item.performer
                            )
                        } else {
                            format!(
                                "{} · {}",
                                item.performer,
                                theme::fmt_time(item.total_duration_ms)
                            )
                        };
                        widgets::clipped_text(
                            ui.painter(),
                            Pos2::new(text_x, row.top() + 32.0),
                            &sub,
                            theme::ui(10.0),
                            theme::MUTED,
                            title_w,
                        );
                        if item.installed_work_id.is_some() {
                            widgets::draw_icon(
                                ui.painter(),
                                "check",
                                Pos2::new(row.right() - 17.0, row.center().y),
                                11.0,
                                theme::COPPER,
                            );
                        } else if active
                            .as_ref()
                            .map(|p| {
                                p.edition_id == item.id
                                    && matches!(
                                        p.phase.as_str(),
                                        "downloading" | "finishing" | "cancelling"
                                    )
                            })
                            .unwrap_or(false)
                        {
                            ui.painter().circle_filled(
                                Pos2::new(row.right() - 17.0, row.center().y),
                                3.0,
                                theme::COPPER_BRIGHT,
                            );
                        }
                        if resp.clicked() {
                            choose_work = Some(item.id.clone());
                        }
                    }
                }
            });
        if let Some(en) = choose_composer {
            self.pages.scores_composer = en;
            self.pages.scores_series.clear();
        }
        if let Some(en) = choose_series {
            self.pages.scores_series = en;
        }
        if let Some(id) = choose_work {
            self.pages.scores_selected = id;
        }
        reconcile_scores_selection(
            &mut self.pages.scores_selected,
            &self.pages.scores_search.clone(),
            &self.pages.scores_composer.clone(),
            &self.pages.scores_series.clone(),
            &catalog.editions,
        );
    }

    fn inbox_empty(&self, ui: &mut Ui, area: Rect) {
        let painter = ui.painter().clone();
        painter.rect_filled(area, 16.0, Color32::from_rgba_unmultiplied(31, 18, 26, 170));
        painter.rect_stroke(
            area,
            16.0,
            Stroke::new(1.0, alpha(theme::PAPER, 0.09)),
            StrokeKind::Inside,
        );
        let c = Pos2::new(area.center().x, area.center().y - 42.0);
        for (r, a) in [(64.0, 0.035), (50.0, 0.06), (36.0, 0.10)] {
            painter.circle_filled(c, r, alpha(theme::COPPER, a));
        }
        painter.circle_stroke(c, 45.0, Stroke::new(1.0, alpha(theme::COPPER, 0.34)));
        widgets::draw_icon(&painter, "download", c, 35.0, theme::COPPER_BRIGHT);
        painter.text(
            Pos2::new(c.x, c.y + 78.0),
            Align2::CENTER_CENTER,
            "暂无收件",
            theme::display(26.0),
            theme::PAPER,
        );
        let galley = painter.layout(
            RECEPTION_EMPTY_BODY.to_owned(),
            theme::ui(12.5),
            theme::MUTED,
            area.width() - 100.0,
        );
        painter.galley(
            Pos2::new(area.center().x - galley.size().x * 0.5, c.y + 104.0),
            galley,
            theme::MUTED,
        );
    }

    fn inbox_task(&mut self, ui: &mut Ui, task: &TransferView, width: f32) -> f32 {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 158.0), Sense::hover());
        let painter = ui.painter().clone();
        widgets::card(
            &painter,
            rect,
            Color32::from_rgba_unmultiplied(34, 21, 30, 220),
            13.0,
        );
        let status = task.status.as_str();
        let assembling = status == "downloading" && task.phase == "finishing";
        let active = matches!(status, "downloading" | "pausing" | "paused" | "cancelling");
        let problem = reception_task_problem(task);
        let mark_color = match status {
            "done" => theme::COPPER_BRIGHT,
            "failed" => Color32::from_rgb(230, 146, 125),
            "paused" | "cancelled" => theme::MUTED,
            _ => theme::COPPER,
        };
        let mark_c = Pos2::new(rect.left() + 24.0, rect.top() + 27.0);
        if status == "done" {
            painter.circle_filled(mark_c, 12.0, alpha(theme::COPPER, 0.18));
            widgets::draw_icon(&painter, "check", mark_c, 12.0, mark_color);
        } else {
            painter.circle_stroke(mark_c, 9.0, Stroke::new(1.5, mark_color));
            if status == "downloading" && !assembling {
                painter.circle_filled(mark_c, 4.0, mark_color);
            } else if status == "paused" {
                widgets::draw_icon(&painter, "pause", mark_c, 8.0, mark_color);
            }
        }
        let pct = if task.total_bytes == 0 {
            if status == "done" {
                100
            } else {
                0
            }
        } else {
            ((task.done_bytes as f64 / task.total_bytes as f64) * 100.0)
                .floor()
                .clamp(0.0, 100.0) as u32
        };
        let percent_text = format!("{pct}%");
        let percent_galley = painter.layout_no_wrap(
            percent_text,
            theme::display(25.0),
            if status == "failed" {
                mark_color
            } else {
                theme::PAPER
            },
        );
        painter.galley(
            Pos2::new(
                rect.right() - 22.0 - percent_galley.size().x,
                rect.top() + 13.0,
            ),
            percent_galley.clone(),
            theme::PAPER,
        );
        let title = displayed_title(&task.title, &[&task.work_id, &task.folder_name]);
        widgets::clipped_text(
            &painter,
            Pos2::new(rect.left() + 46.0, rect.top() + 12.0),
            &title,
            theme::ui(15.0),
            theme::PAPER,
            width - 115.0 - percent_galley.size().x,
        );
        let sub = reception_subtitle(task);
        widgets::clipped_text(
            &painter,
            Pos2::new(rect.left() + 46.0, rect.top() + 35.0),
            &sub,
            theme::ui(10.5),
            theme::MUTED,
            width - 72.0,
        );
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + 22.0, rect.top() + 61.0),
            Pos2::new(rect.right() - 22.0, rect.top() + 65.0),
        );
        painter.rect_filled(bar, 2.0, alpha(theme::PAPER, 0.105));
        let fill_w = bar.width() * pct as f32 / 100.0;
        if fill_w > 0.0 {
            painter.rect_filled(
                Rect::from_min_max(bar.min, Pos2::new(bar.left() + fill_w, bar.bottom())),
                2.0,
                if status == "failed" {
                    mark_color
                } else {
                    theme::COPPER_BRIGHT
                },
            );
        }
        let label = match status {
            "downloading" if assembling => "正在核对文件".to_owned(),
            "downloading" if task.speed_bps > 0 => {
                format!("下载中  ·  {}/s", theme::fmt_bytes(task.speed_bps))
            }
            "downloading" if task.connections > 0 => "等待下一份文件".to_owned(),
            "downloading" => "等待服务器响应".to_owned(),
            "pausing" => "正在暂停…".to_owned(),
            "paused" => "已暂停".to_owned(),
            "failed" => "下载中断".to_owned(),
            "cancelling" => "正在取消…".to_owned(),
            "cancelled" => "已取消，未保留文件".to_owned(),
            _ => "已存入馆藏".to_owned(),
        };
        painter.text(
            Pos2::new(rect.left() + 22.0, rect.top() + 76.0),
            Align2::LEFT_TOP,
            &label,
            theme::ui(11.5),
            if status == "failed" {
                mark_color
            } else {
                theme::COPPER_BRIGHT
            },
        );
        painter.text(
            Pos2::new(rect.right() - 22.0, rect.top() + 76.0),
            Align2::RIGHT_TOP,
            format!(
                "{} / {}",
                theme::fmt_bytes(task.done_bytes),
                theme::fmt_bytes(task.total_bytes)
            ),
            theme::ui(10.5),
            theme::MUTED,
        );
        let detail = if status == "downloading" && !assembling {
            let name = task
                .current_file
                .as_deref()
                .map(|p| p.rsplit('/').next().unwrap_or(p))
                .unwrap_or("");
            format!(
                "{} / {}  ·  {}    {} 路并行  ·  峰值 {}/s",
                task.files_done,
                task.files_total,
                name,
                task.connections,
                theme::fmt_bytes(task.peak_bps)
            )
        } else if let Some(problem) = &problem {
            problem.clone()
        } else if status == "done" {
            format!("{} 个文件，已存入馆藏。", task.files_total)
        } else {
            format!(
                "{} / {} 个文件  ·  {} 路并行",
                task.files_done, task.files_total, task.connections
            )
        };
        widgets::clipped_text(
            &painter,
            Pos2::new(rect.left() + 22.0, rect.top() + 96.0),
            &detail,
            theme::ui(10.5),
            if problem.is_some() && status != "downloading" {
                Color32::from_rgb(221, 155, 139)
            } else {
                theme::MUTED
            },
            width - 44.0,
        );
        // Actions are right-aligned in reading order, least destructive first.
        let button_y = rect.top() + 116.0;
        let mut button_x = rect.right() - 18.0;
        let mut push_button =
            |ui: &mut Ui, label: &str, kind: ButtonKind, enabled: bool, id: (&str, &str)| -> bool {
                let bw = (label.chars().count() as f32 * 12.5 + 25.0).clamp(68.0, 132.0);
                button_x -= bw;
                let r = Rect::from_min_size(Pos2::new(button_x, button_y), Vec2::new(bw, 29.0));
                button_x -= 7.0;
                widgets::button(ui, r, id, label, kind, enabled).clicked()
            };
        match status {
            "downloading" => {
                if !assembling
                    && push_button(
                        ui,
                        "取消",
                        ButtonKind::Ghost,
                        true,
                        ("task-cancel", &task.id),
                    )
                {
                    if let Err(error) = self.runtime.cancel_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
                if !assembling
                    && push_button(ui, "暂停", ButtonKind::Soft, true, ("task-pause", &task.id))
                {
                    if let Err(error) = self.runtime.pause_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
            }
            "paused" | "failed" => {
                if push_button(
                    ui,
                    "取消",
                    ButtonKind::Ghost,
                    true,
                    ("task-cancel", &task.id),
                ) {
                    if let Err(error) = self.runtime.cancel_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
                if push_button(
                    ui,
                    if status == "failed" {
                        "再试一次"
                    } else {
                        "接着收"
                    },
                    ButtonKind::Primary,
                    true,
                    ("task-resume", &task.id),
                ) {
                    if let Err(error) = self
                        .runtime
                        .resume_transfer(&NativeEvents::new(ui.ctx().clone()), &task.id)
                    {
                        self.error(reception_error(error));
                    }
                }
            }
            "pausing" => {
                if push_button(
                    ui,
                    "取消",
                    ButtonKind::Ghost,
                    true,
                    ("task-cancel", &task.id),
                ) {
                    if let Err(error) = self.runtime.cancel_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
            }
            "cancelling" => {}
            "done" => {
                if push_button(
                    ui,
                    "去聆听室",
                    ButtonKind::Ghost,
                    true,
                    ("task-listen", &task.id),
                ) {
                    // A received work is named by its catalogue folder here;
                    // the library addresses it by a hash of its canonical
                    // directory. Resolve the fresh library entry after rescan
                    // instead of passing the catalogue's RJ id to select_work.
                    match self.runtime.rescan() {
                        Ok(fresh) => {
                            self.snapshot = fresh;
                            let selected =
                                self.snapshot.library.as_ref().and_then(|library| {
                                    received_work_id(library, &task.folder_name)
                                });
                            match selected {
                                Some(id) => match self.runtime.select_work(&id) {
                                    Ok(()) => {
                                        self.snapshot = self.runtime.snapshot();
                                        self.screen = Screen::Room;
                                    }
                                    Err(error) => self.error(reception_error(error)),
                                },
                                None => self
                                    .error("刚收好的作品还没在馆藏里找到。请到馆藏刷新一次再试。"),
                            }
                        }
                        Err(error) => self.error(reception_error(error)),
                    }
                }
                if push_button(
                    ui,
                    if problem.is_some() {
                        "再试清理"
                    } else {
                        "知道了"
                    },
                    if problem.is_some() {
                        ButtonKind::Soft
                    } else {
                        ButtonKind::Ghost
                    },
                    true,
                    ("task-dismiss", &task.id),
                ) {
                    if let Err(error) = self.runtime.dismiss_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
            }
            _ => {
                if push_button(
                    ui,
                    if problem.is_some() {
                        "再试清理"
                    } else {
                        "知道了"
                    },
                    ButtonKind::Ghost,
                    true,
                    ("task-dismiss", &task.id),
                ) {
                    if let Err(error) = self.runtime.dismiss_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
                if u8::from(status == "cancelled") == 1
                    && problem.is_none()
                    && push_button(
                        ui,
                        "再收一次",
                        ButtonKind::Soft,
                        true,
                        ("task-again", &task.id),
                    )
                {
                    // Dismissing a clean cancellation only forgets its card;
                    // the input on the right can be used to choose again.
                    if let Err(error) = self.runtime.dismiss_transfer(&task.id) {
                        self.error(reception_error(error));
                    }
                }
            }
        }
        let _ = active;
        rect.height() + 10.0
    }

    pub(crate) fn inbox(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(mut inbox) = self.pages.inbox.take() else {
            return;
        };
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, 96.0),
            Align2::LEFT_TOP,
            "收件台",
            theme::display(32.0),
            theme::PAPER,
        );
        if let Some(inspection) = inbox.inspection.clone() {
            self.inbox_inspection(ui, rect, &mut inbox, &inspection);
            if inbox.drop_active {
                transfer_drop_overlay(ui.ctx(), inbox.inspecting);
            }
            self.pages.inbox = Some(inbox);
            return;
        }
        let tasks = self.runtime.transfers();
        let composer_w = 352.0f32.min((w - 200.0).max(250.0));
        let composer = Rect::from_min_max(
            Pos2::new(right - composer_w, 212.0),
            Pos2::new(right, bottom - 22.0),
        );
        let list_top = if tasks.is_empty() { 213.0 } else { 252.0 };
        let list_area = Rect::from_min_max(
            Pos2::new(left, list_top),
            Pos2::new(composer.left() - 26.0, bottom - 22.0),
        );
        if !tasks.is_empty() {
            painter.text(
                Pos2::new(left, 213.0),
                Align2::LEFT_TOP,
                "下载任务",
                theme::display(21.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(list_area.right(), 221.0),
                Align2::RIGHT_TOP,
                format!("{} 项", tasks.len()),
                theme::ui(10.5),
                theme::MUTED,
            );
        }
        if tasks.is_empty() {
            self.inbox_empty(ui, list_area);
        } else {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(list_area)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            egui::ScrollArea::vertical()
                .id_salt("inbox-task-scroll")
                .auto_shrink([false, false])
                .show(&mut child, |ui| {
                    ui.set_width(list_area.width());
                    for (i, task) in tasks.iter().enumerate() {
                        self.inbox_task(ui, task, list_area.width());
                        let _ = i;
                    }
                });
            if tasks
                .iter()
                .any(|t| matches!(t.status.as_str(), "downloading" | "pausing" | "cancelling"))
            {
                ui.ctx().request_repaint_after(Duration::from_millis(120));
            }
        }

        // The address desk is always visible, even when several cards fill the list.
        widgets::card(
            &painter,
            composer,
            Color32::from_rgba_unmultiplied(34, 21, 30, 235),
            15.0,
        );
        let cx = composer.left() + 22.0;
        let cw = composer.width() - 44.0;
        painter.text(
            Pos2::new(cx, composer.top() + 22.0),
            Align2::LEFT_TOP,
            "收新作品",
            theme::display(23.0),
            theme::PAPER,
        );
        painter.text(
            Pos2::new(cx, composer.top() + 59.0),
            Align2::LEFT_TOP,
            RECEPTION_INPUT_LABEL,
            theme::ui(11.5),
            theme::COPPER,
        );
        let field = Rect::from_min_size(Pos2::new(cx, composer.top() + 84.0), Vec2::new(cw, 43.0));
        let field_resp = text_field(ui, field, &mut inbox.input, RECEPTION_PLACEHOLDER, 12.5, 11);
        let enter = field_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let inspect_pending = std::mem::take(&mut inbox.inspect_pending);
        if self.snapshot.root.is_none() {
            let msg = "先选一个聆听文件夹，才有地方安放音乐。";
            let g = painter.layout(msg.to_owned(), theme::ui(12.0), theme::MUTED, cw);
            painter.galley(
                Pos2::new(cx, composer.top() + 144.0),
                g.clone(),
                theme::MUTED,
            );
            let by = composer.top() + 144.0 + g.size().y + 14.0;
            let choose = Rect::from_min_size(Pos2::new(cx, by), Vec2::new(cw, 41.0));
            if widgets::button(
                ui,
                choose,
                "inbox-choose-folder",
                "选一个聆听文件夹",
                ButtonKind::Primary,
                !inbox.inspecting,
            )
            .clicked()
            {
                match self.runtime.choose_folder() {
                    Ok(snapshot) => {
                        self.snapshot = snapshot;
                        inbox.start_error = None;
                    }
                    Err(error) => inbox.start_error = Some(reception_error(error)),
                }
            }
        } else {
            let blocked_busy = inbox.inspecting || inbox.planning;
            let enabled = !blocked_busy && !inbox.input.trim().is_empty();
            let button_rect =
                Rect::from_min_size(Pos2::new(cx, composer.top() + 141.0), Vec2::new(cw, 43.0));
            if widgets::button(
                ui,
                button_rect,
                "inbox-inspect",
                if inbox.inspecting {
                    "正在读取…"
                } else {
                    "查看内容"
                },
                ButtonKind::Primary,
                enabled,
            )
            .clicked()
                || (enter && enabled)
                || (inspect_pending && enabled)
            {
                let raw = inbox.input.trim().to_owned();
                let runtime = self.runtime.clone();
                let tx = inbox.tx.clone();
                let ctx = ui.ctx().clone();
                inbox.inspecting = true;
                inbox.start_error = None;
                inbox.inspected_input = raw.clone();
                let _ = std::thread::Builder::new()
                    .name("muran-inspect".into())
                    .spawn(move || {
                        let result = runtime.inspect_transfer(&raw);
                        let _ = tx.send(InboxMessage::Inspected(result));
                        ctx.request_repaint();
                    });
            }
        }
        if self.snapshot.root.is_some() {
            paragraph(
                &painter,
                Pos2::new(cx, composer.top() + 202.0),
                "匿名访客只留内存；仅读取公开目录，整部核对后下载。",
                theme::ui(11.0),
                theme::MUTED,
                cw,
            );
        }
        if let Some(error) = &inbox.start_error {
            let top = composer.bottom() - 84.0;
            let err_galley = painter.layout(
                reception_error(error.clone()),
                theme::ui(11.0),
                Color32::from_rgb(237, 157, 138),
                cw,
            );
            painter.galley(
                Pos2::new(cx, top),
                err_galley.clone(),
                Color32::from_rgb(237, 157, 138),
            );
        }
        if inbox.inspecting || inbox.planning {
            ui.ctx().request_repaint_after(Duration::from_millis(70));
        }
        if inbox.drop_active {
            transfer_drop_overlay(ui.ctx(), inbox.inspecting);
        }
        self.pages.inbox = Some(inbox);
    }

    fn inbox_inspection(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        inbox: &mut InboxState,
        inspection: &TransferInspection,
    ) {
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let panel = Rect::from_min_max(Pos2::new(48.0, 212.0), Pos2::new(w - 48.0, bottom - 20.0));
        widgets::card(
            &painter,
            panel,
            Color32::from_rgba_unmultiplied(32, 19, 28, 238),
            16.0,
        );
        let x = panel.left() + 28.0;
        let inner_w = panel.width() - 56.0;
        let mut y = panel.top() + 28.0;
        let title_color = theme::PAPER;
        let title = displayed_title(
            &inspection.title,
            &[&inspection.work_id, &inspection.suggested_folder],
        );
        let title_h = paragraph(
            &painter,
            Pos2::new(x, y),
            &title,
            theme::display(29.0),
            title_color,
            inner_w - 70.0,
        );
        // Fit the fixed-height option and action zones even for long titles.
        let y_after_title = y + title_h.min(76.0) + 5.0;
        let summary = inspection_summary(inspection);
        widgets::clipped_text(
            &painter,
            Pos2::new(x, y_after_title),
            &summary,
            theme::ui(10.5),
            theme::MUTED,
            inner_w,
        );
        y = y_after_title + 26.0;
        widgets::divider(&painter, y, x, x + inner_w);
        y += 14.0;
        painter.text(
            Pos2::new(x, y),
            Align2::LEFT_TOP,
            "选择要下载的音频（可多选）",
            theme::ui(13.0),
            theme::PAPER,
        );
        let all_chosen = !inspection.options.is_empty()
            && inspection
                .options
                .iter()
                .all(|option| option_is_chosen(&inbox.chosen, &option.id));
        let all_rect = Rect::from_min_size(
            Pos2::new(x + inner_w - 122.0, y - 5.0),
            Vec2::new(122.0, 28.0),
        );
        if widgets::button(
            ui,
            all_rect,
            "inbox-options-all",
            if all_chosen {
                "取消全选"
            } else {
                "全选所有目录"
            },
            ButtonKind::Ghost,
            !inbox.planning && !inspection.options.is_empty(),
        )
        .clicked()
        {
            inbox.chosen = if all_chosen {
                String::new()
            } else {
                all_option_ids(&inspection.options)
            };
            inbox.start_error = None;
        }
        y += 29.0;
        let buttons_y = panel.bottom() - 60.0;
        let guard_y = buttons_y - 45.0;
        let opt_area = Rect::from_min_max(
            Pos2::new(x, y),
            Pos2::new(x + inner_w, (guard_y - 34.0).max(y + 58.0)),
        );
        // Rows with omitted captions need three separate lines: the option
        // name, its extras summary, and the warning naming omitted subtitles.
        // The old 57 px row put the summary and warning on top of each other.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(opt_area)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt("inbox-options-scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_width(inner_w);
                for (i, option) in inspection.options.iter().enumerate() {
                    let chosen = option_is_chosen(&inbox.chosen, &option.id);
                    if inbox_option_row(ui, option, chosen, i == 0, inbox.planning, inner_w) {
                        inbox.chosen = toggle_option_choice(&inbox.chosen, &option.id);
                        inbox.start_error = None;
                    }
                    ui.add_space(INBOX_OPTION_GAP);
                }
            });
        let guard = coverage_message(&inbox.chosen, &inspection.options);
        paragraph(
            &painter,
            Pos2::new(x, guard_y),
            &guard,
            theme::ui(10.5),
            theme::MUTED,
            inner_w,
        );
        if let Some(error) = &inbox.start_error {
            widgets::clipped_text(
                &painter,
                Pos2::new(x, guard_y - 22.0),
                &reception_error(error.clone()),
                theme::ui(11.0),
                Color32::from_rgb(237, 157, 138),
                inner_w,
            );
        }
        let primary_w = 158.0;
        let primary_rect = Rect::from_min_size(
            Pos2::new(x + inner_w - primary_w, buttons_y),
            Vec2::new(primary_w, 40.0),
        );
        let ghost_rect = Rect::from_min_size(
            Pos2::new(primary_rect.left() - 116.0, buttons_y),
            Vec2::new(106.0, 40.0),
        );
        if widgets::button(
            ui,
            primary_rect,
            "inbox-begin",
            if inbox.planning {
                "正在准备…"
            } else {
                "下载到馆藏"
            },
            ButtonKind::Primary,
            !inbox.planning && !inbox.chosen.is_empty(),
        )
        .clicked()
        {
            let runtime = self.runtime.clone();
            let raw = inbox.inspected_input.clone();
            let option = inbox.chosen.clone();
            let tx = inbox.tx.clone();
            let ctx = ui.ctx().clone();
            inbox.planning = true;
            inbox.start_error = None;
            let _ = std::thread::Builder::new()
                .name("muran-plan-transfer".into())
                .spawn(move || {
                    let result = runtime.plan_transfer(&raw, &option);
                    let _ = tx.send(InboxMessage::Planned(result));
                    ctx.request_repaint();
                });
        }
        if widgets::button(
            ui,
            ghost_rect,
            "inbox-not-now",
            "返回修改",
            ButtonKind::Ghost,
            !inbox.planning,
        )
        .clicked()
        {
            inbox.inspection = None;
            inbox.start_error = None;
            inbox.input = inbox.inspected_input.clone();
        }
        if inbox.planning {
            ui.ctx().request_repaint_after(Duration::from_millis(70));
        }
    }
    pub(crate) fn library(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let layout = library_layout(rect);
        let dense = layout.dense;
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, 96.0),
            Align2::LEFT_TOP,
            "馆藏",
            theme::display(32.0),
            theme::PAPER,
        );
        let Some(library) = self.snapshot.library.clone() else {
            let panel = Rect::from_min_max(Pos2::new(left, 220.0), Pos2::new(right, bottom - 22.0));
            widgets::card(
                &painter,
                panel,
                Color32::from_rgba_unmultiplied(31, 18, 26, 170),
                16.0,
            );
            let c = Pos2::new(panel.center().x, panel.center().y - 44.0);
            painter.circle_stroke(c, 42.0, Stroke::new(1.0, alpha(theme::COPPER, 0.45)));
            widgets::draw_icon(&painter, "folder", c, 28.0, theme::COPPER_BRIGHT);
            painter.text(
                Pos2::new(c.x, c.y + 75.0),
                Align2::CENTER_CENTER,
                "尚未选择文件夹",
                theme::display(28.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(c.x, c.y + 112.0),
                Align2::CENTER_CENTER,
                "选一个存音乐的文件夹，原文件不会被移动。",
                theme::ui(12.5),
                theme::MUTED,
            );
            let b = Rect::from_center_size(Pos2::new(c.x, c.y + 160.0), Vec2::new(210.0, 44.0));
            if widgets::button(
                ui,
                b,
                "library-choose-empty",
                "选一个聆听文件夹",
                ButtonKind::Primary,
                true,
            )
            .clicked()
            {
                if let Err(error) = self.runtime.choose_folder() {
                    self.error(error);
                } else {
                    self.refresh();
                }
            }
            return;
        };
        let root = library.root.clone();
        let tracks: usize = library.works.iter().map(|w| w.tracks.len()).sum();
        widgets::clipped_text(
            &painter,
            Pos2::new(left, layout.root_y),
            &format!("文件夹   {}", root),
            theme::ui(10.5),
            theme::MUTED,
            (right - left - 295.0).max(120.0),
        );
        let rescan = Rect::from_min_size(Pos2::new(right - 118.0, 103.0), Vec2::new(118.0, 37.0));
        let change = Rect::from_min_size(
            Pos2::new(rescan.left() - 132.0, 103.0),
            Vec2::new(122.0, 37.0),
        );
        if widgets::button(
            ui,
            rescan,
            "library-rescan",
            "重新扫描",
            ButtonKind::Ghost,
            true,
        )
        .clicked()
        {
            match self.runtime.rescan() {
                Ok(snapshot) => {
                    self.snapshot = snapshot;
                    self.pages.expanded_work = None;
                    self.pages.art_page = 0;
                    self.notice("已重新扫描。");
                }
                Err(error) => self.error(error),
            }
        }
        if widgets::button(
            ui,
            change,
            "library-change-root",
            "更换文件夹…",
            ButtonKind::Ghost,
            true,
        )
        .clicked()
        {
            match self.runtime.choose_folder() {
                Ok(snapshot) => {
                    let notice = folder_change_notice(
                        Some(&root),
                        snapshot
                            .library
                            .as_ref()
                            .map(|library| library.root.as_str()),
                    );
                    self.snapshot = snapshot;
                    self.pages.expanded_work = None;
                    self.pages.art_page = 0;
                    self.notice(notice);
                }
                Err(error) => self.error(error),
            }
        }
        let top = layout.top;
        if library.works.is_empty() {
            let panel = Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom - 22.0));
            widgets::card(
                &painter,
                panel,
                Color32::from_rgba_unmultiplied(31, 18, 26, 170),
                16.0,
            );
            let c = Pos2::new(panel.center().x, panel.center().y - 30.0);
            painter.circle_stroke(c, 42.0, Stroke::new(1.0, alpha(theme::COPPER, 0.45)));
            widgets::draw_icon(&painter, "folder", c, 28.0, theme::COPPER_BRIGHT);
            painter.text(
                Pos2::new(c.x, c.y + 76.0),
                Align2::CENTER_CENTER,
                "这里还没有作品",
                theme::display(27.0),
                theme::PAPER,
            );
            painter.text(
                Pos2::new(c.x, c.y + 112.0),
                Align2::CENTER_CENTER,
                "放入音乐后重新扫描，或从开放古典下载。",
                theme::ui(12.5),
                theme::MUTED,
            );
            let b = Rect::from_center_size(Pos2::new(c.x, c.y + 158.0), Vec2::new(170.0, 42.0));
            if widgets::button(
                ui,
                b,
                "library-empty-scores",
                "看看开放古典",
                ButtonKind::Primary,
                true,
            )
            .clicked()
            {
                self.screen = Screen::Scores;
            }
            return;
        }
        let selected_id = self
            .pages
            .expanded_work
            .clone()
            .filter(|id| library.works.iter().any(|w| &w.id == id))
            .or_else(|| {
                self.snapshot
                    .playback
                    .work_id
                    .clone()
                    .filter(|id| library.works.iter().any(|w| &w.id == id))
            })
            .unwrap_or_else(|| library.works[0].id.clone());
        if self.pages.expanded_work.as_ref() != Some(&selected_id) {
            self.pages.expanded_work = Some(selected_id.clone());
            self.pages.art_page = 0;
        }
        let rail_w = layout.rail_w;
        let rail = Rect::from_min_max(
            Pos2::new(left, top),
            Pos2::new(left + rail_w, bottom - 22.0),
        );
        let detail = Rect::from_min_max(
            Pos2::new(rail.right() + layout.rail_gap, top),
            Pos2::new(right, bottom - 22.0),
        );
        painter.text(
            Pos2::new(left, top),
            Align2::LEFT_TOP,
            format!("{} 部作品  ·  {} 条声音", library.works.len(), tracks),
            theme::ui(10.5),
            theme::COPPER,
        );
        let rail_top = top + 25.0;
        let rail_area = Rect::from_min_max(Pos2::new(left, rail_top), rail.max);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rail_area)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt("library-work-scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_width(rail_w);
                for work in &library.works {
                    let (row, _) = ui.allocate_exact_size(Vec2::new(rail_w, 86.0), Sense::hover());
                    let resp = ui.interact(
                        row,
                        ui.scope_id().with(("library-work", work.id.as_str())),
                        Sense::click(),
                    );
                    let selected = work.id == selected_id;
                    let playing_here =
                        self.snapshot.playback.work_id.as_deref() == Some(work.id.as_str());
                    painter.rect_filled(
                        row,
                        12.0,
                        if selected {
                            alpha(theme::COPPER, 0.105)
                        } else if resp.hovered() {
                            alpha(theme::PAPER, 0.07)
                        } else {
                            Color32::from_rgba_unmultiplied(29, 17, 24, 165)
                        },
                    );
                    painter.rect_stroke(
                        row,
                        12.0,
                        Stroke::new(
                            1.0,
                            if selected {
                                alpha(theme::COPPER, 0.44)
                            } else {
                                alpha(theme::PAPER, 0.075)
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    let thumb = Rect::from_min_size(
                        Pos2::new(row.left() + 10.0, row.top() + 10.0),
                        Vec2::splat(66.0),
                    );
                    let art = work.selected_art.as_ref().or_else(|| work.artworks.first());
                    if let Some(path) = art {
                        let tex = if ui.is_rect_visible(thumb) {
                            self.art.thumb(ui.ctx(), path, 160)
                        } else {
                            None
                        };
                        if let Some(tex) = tex {
                            painter.image(
                                tex,
                                thumb,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            painter.rect_filled(thumb, 8.0, Color32::from_rgb(53, 35, 43));
                            widgets::draw_icon(
                                &painter,
                                "note",
                                thumb.center(),
                                22.0,
                                alpha(theme::COPPER, 0.68),
                            );
                        }
                    } else {
                        painter.rect_filled(thumb, 8.0, Color32::from_rgb(53, 35, 43));
                        widgets::draw_icon(
                            &painter,
                            "note",
                            thumb.center(),
                            22.0,
                            alpha(theme::COPPER, 0.68),
                        );
                    }
                    let tx = thumb.right() + 11.0;
                    let title = library_title(work);
                    widgets::clipped_text(
                        &painter,
                        Pos2::new(tx, row.top() + 17.0),
                        &title,
                        theme::ui(13.0),
                        if selected {
                            theme::COPPER_BRIGHT
                        } else {
                            theme::PAPER
                        },
                        row.right() - tx - 16.0,
                    );
                    widgets::clipped_text(
                        &painter,
                        Pos2::new(tx, row.top() + 40.0),
                        &format!(
                            "{} 轨  ·  {} 张画片",
                            work.tracks.len(),
                            work.artworks.len()
                        ),
                        theme::ui(10.0),
                        theme::MUTED,
                        row.right() - tx - 16.0,
                    );
                    if playing_here {
                        painter.circle_filled(
                            Pos2::new(tx + 3.0, row.top() + 66.0),
                            2.5,
                            theme::COPPER_BRIGHT,
                        );
                        painter.text(
                            Pos2::new(tx + 12.0, row.top() + 66.0),
                            Align2::LEFT_CENTER,
                            if self.snapshot.playback.playing {
                                "正在听"
                            } else {
                                "停在这里"
                            },
                            theme::ui(9.5),
                            theme::COPPER,
                        );
                    }
                    if resp.clicked() {
                        self.pages.expanded_work = Some(work.id.clone());
                        self.pages.art_page = 0;
                    }
                    ui.add_space(8.0);
                }
            });
        let Some(work) = library.works.iter().find(|w| w.id == selected_id) else {
            return;
        };
        widgets::card(
            &painter,
            detail,
            Color32::from_rgba_unmultiplied(32, 19, 28, 232),
            16.0,
        );
        let detail_pad = if dense { 14.0 } else { 22.0 };
        let side = if dense { 112.0 } else { 148.0 };
        let cover = Rect::from_min_size(
            detail.min + Vec2::new(detail_pad, detail_pad),
            Vec2::splat(side),
        );
        let selected_art_path = work
            .selected_art
            .clone()
            .or_else(|| work.artworks.first().cloned());
        theme::shadow(&painter, cover, 10.0, 24.0, 0.45);
        if let Some(path) = selected_art_path.as_ref() {
            let tex = if ui.is_rect_visible(cover) {
                self.art.thumb(ui.ctx(), path, 384)
            } else {
                None
            };
            if let Some(tex) = tex {
                let image = egui::Image::new(egui::load::SizedTexture::new(tex, cover.size()))
                    .fit_to_exact_size(cover.size())
                    .corner_radius(10.0);
                ui.put(cover, image);
            } else {
                painter.rect_filled(cover, 10.0, Color32::from_rgb(53, 35, 43));
                widgets::draw_icon(
                    &painter,
                    "note",
                    cover.center(),
                    38.0,
                    alpha(theme::COPPER, 0.68),
                );
            }
        } else {
            theme::linear_gradient(
                &painter,
                cover,
                Color32::from_rgb(65, 42, 52),
                Color32::from_rgb(27, 20, 29),
            );
            widgets::draw_icon(
                &painter,
                "note",
                cover.center(),
                38.0,
                alpha(theme::COPPER, 0.68),
            );
        }
        painter.rect_stroke(
            cover,
            10.0,
            Stroke::new(1.0, alpha(theme::COPPER_BRIGHT, 0.17)),
            StrokeKind::Inside,
        );
        let info_x = cover.right() + if dense { 16.0 } else { 26.0 };
        let info_right = detail.right() - detail_pad;
        let info_w = (info_right - info_x).max(1.0);
        let mut y = detail.top() + detail_pad;
        let title = library_title(work);
        let title_h = paragraph(
            &painter,
            Pos2::new(info_x, y),
            &title,
            theme::display(if dense { 22.0 } else { 29.0 }),
            theme::PAPER,
            info_w,
        );
        y += title_h + 2.0;
        painter.text(
            Pos2::new(info_x, y),
            Align2::LEFT_TOP,
            &format!(
                "{} 条声音  ·  {} 张画片",
                work.tracks.len(),
                work.artworks.len()
            ),
            theme::ui(10.5),
            theme::MUTED,
        );
        y += if dense { 22.0 } else { 25.0 };
        painter.text(
            Pos2::new(info_x, y),
            Align2::LEFT_TOP,
            "画片",
            theme::ui(10.5),
            theme::COPPER,
        );
        y += if dense { 19.0 } else { 21.0 };
        let art_top = y;
        if work.artworks.is_empty() {
            painter.text(
                Pos2::new(info_x, art_top + 8.0),
                Align2::LEFT_TOP,
                "暂无画片，聆听室会使用默认封面。",
                theme::ui(11.0),
                theme::MUTED,
            );
            y += 38.0;
        } else {
            let art_tile = if dense { 32.0 } else { 42.0 };
            let art_stride = art_tile + if dense { 4.0 } else { 7.0 };
            let per_page = ((info_w - 72.0) / art_stride).floor().clamp(3.0, 8.0) as usize;
            let pages = work.artworks.len().div_ceil(per_page);
            let page = self.pages.art_page.min(pages.saturating_sub(1));
            if page != self.pages.art_page {
                self.pages.art_page = page;
            }
            let start = page * per_page;
            for (offset, path) in work.artworks.iter().enumerate().skip(start).take(per_page) {
                let r = Rect::from_min_size(
                    Pos2::new(info_x + (offset - start) as f32 * art_stride, art_top),
                    Vec2::splat(art_tile),
                );
                let resp = ui.interact(
                    r,
                    ui.scope_id().with(("library-art", path.as_str())),
                    Sense::click(),
                );
                let tex = if ui.is_rect_visible(r) {
                    self.art.thumb(ui.ctx(), path, 128)
                } else {
                    None
                };
                if let Some(tex) = tex {
                    painter.image(
                        tex,
                        r,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    painter.rect_filled(r, 5.0, Color32::from_rgb(53, 35, 43));
                    widgets::draw_icon(
                        &painter,
                        "note",
                        r.center(),
                        16.0,
                        alpha(theme::COPPER, 0.68),
                    );
                }
                let chosen = selected_art_path.as_deref() == Some(path.as_str());
                painter.rect_stroke(
                    r.expand(if chosen { 2.5 } else { 0.0 }),
                    6.0,
                    Stroke::new(
                        if chosen { 1.8 } else { 1.0 },
                        if chosen {
                            theme::COPPER_BRIGHT
                        } else {
                            alpha(theme::PAPER, 0.15)
                        },
                    ),
                    StrokeKind::Outside,
                );
                if resp.hovered() {
                    painter.rect_stroke(
                        r.expand(1.5),
                        6.0,
                        Stroke::new(1.0, alpha(theme::COPPER_BRIGHT, 0.65)),
                        StrokeKind::Outside,
                    );
                }
                if resp.clicked() && !chosen {
                    match self.runtime.select_art(&work.id, path) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.notice("封面已更换。");
                        }
                        Err(error) => self.error(error),
                    }
                }
            }
            y += art_stride;
            if pages > 1 {
                let by = art_top - 3.0;
                let prev =
                    Rect::from_min_size(Pos2::new(info_right - 66.0, by), Vec2::new(29.0, 30.0));
                if widgets::button(
                    ui,
                    prev,
                    "library-art-prev",
                    "‹",
                    ButtonKind::Ghost,
                    page > 0,
                )
                .clicked()
                {
                    self.pages.art_page = page.saturating_sub(1);
                }
                painter.text(
                    Pos2::new(info_right - 35.0, by + 15.0),
                    Align2::CENTER_CENTER,
                    format!("{}/{}", page + 1, pages),
                    theme::ui(9.5),
                    theme::MUTED,
                );
                let next =
                    Rect::from_min_size(Pos2::new(info_right - 28.0, by), Vec2::new(28.0, 30.0));
                if widgets::button(
                    ui,
                    next,
                    "library-art-next",
                    "›",
                    ButtonKind::Ghost,
                    page + 1 < pages,
                )
                .clicked()
                {
                    self.pages.art_page = page + 1;
                }
            }
        }
        let divider_y = (cover.bottom() + if dense { 9.0 } else { 11.0 }).max(y + 3.0);
        widgets::divider(
            &painter,
            divider_y,
            detail.left() + detail_pad,
            detail.right() - detail_pad,
        );
        let sec_y = divider_y + if dense { 8.0 } else { 11.0 };
        painter.text(
            Pos2::new(detail.left() + detail_pad, sec_y),
            Align2::LEFT_TOP,
            "曲目",
            theme::display(19.0),
            theme::PAPER,
        );
        let list_top = sec_y + if dense { 24.0 } else { 28.0 };
        let list_bottom = detail.bottom() - if dense { 46.0 } else { 48.0 };
        let list_rect = Rect::from_min_max(
            Pos2::new(detail.left() + 20.0, list_top),
            Pos2::new(detail.right() - 16.0, list_bottom),
        );
        if list_rect.height() >= 24.0 {
            let mut track_child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(list_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            egui::ScrollArea::vertical()
                .id_salt("library-track-scroll")
                .auto_shrink([false, false])
                .show(&mut track_child, |ui| {
                    ui.set_width(list_rect.width());
                    for (i, track) in work.tracks.iter().enumerate() {
                        let (row, _) = ui.allocate_exact_size(
                            Vec2::new(list_rect.width(), 37.0),
                            Sense::hover(),
                        );
                        let resp = ui.interact(
                            row,
                            ui.scope_id().with(("library-track", track.id.as_str())),
                            Sense::click(),
                        );
                        let active = self.snapshot.playback.track_id.as_deref()
                            == Some(track.id.as_str())
                            && self.snapshot.playback.work_id.as_deref() == Some(work.id.as_str());
                        if active {
                            painter.rect_filled(row, 8.0, alpha(theme::COPPER, 0.10));
                        } else if resp.hovered() {
                            painter.rect_filled(row, 8.0, alpha(theme::PAPER, 0.055));
                        }
                        painter.text(
                            Pos2::new(row.left() + 14.0, row.center().y),
                            Align2::LEFT_CENTER,
                            format!("{:02}", i + 1),
                            theme::ui(9.5),
                            if active {
                                theme::COPPER_BRIGHT
                            } else {
                                theme::DIM
                            },
                        );
                        widgets::clipped_text(
                            &painter,
                            Pos2::new(row.left() + 42.0, row.center().y - 8.0),
                            &track.title,
                            theme::ui(13.0),
                            if active {
                                theme::COPPER_BRIGHT
                            } else {
                                theme::PAPER
                            },
                            row.width() - 130.0,
                        );
                        if active {
                            widgets::clipped_text(
                                &painter,
                                Pos2::new(row.right() - 74.0, row.center().y - 7.0),
                                if self.snapshot.playback.playing {
                                    "正在听"
                                } else {
                                    "停在这里"
                                },
                                theme::ui(9.5),
                                theme::COPPER,
                                64.0,
                            );
                        } else if track.played {
                            widgets::clipped_text(
                                &painter,
                                Pos2::new(row.right() - 42.0, row.center().y - 7.0),
                                "听过",
                                theme::ui(9.5),
                                theme::DIM,
                                34.0,
                            );
                        }
                        if resp.clicked() {
                            let result = (|| -> Result<(), String> {
                                let before = self.runtime.snapshot();
                                let same_work =
                                    before.playback.work_id.as_deref() == Some(work.id.as_str());
                                let same_track =
                                    before.playback.track_id.as_deref() == Some(track.id.as_str());
                                if same_work && same_track {
                                    return if before.playback.playing {
                                        Ok(())
                                    } else {
                                        self.runtime.toggle_play()
                                    };
                                }
                                if !same_work {
                                    self.runtime.select_work(&work.id)?;
                                }
                                let after_load = self.runtime.snapshot();
                                if after_load.playback.track_id.as_deref()
                                    != Some(track.id.as_str())
                                {
                                    self.runtime.select_track(&track.id)?;
                                }
                                let after_select = self.runtime.snapshot();
                                if !after_select.playback.playing {
                                    self.runtime.toggle_play()?;
                                }
                                Ok(())
                            })();
                            self.refresh();
                            match result {
                                Ok(()) => {
                                    self.screen = Screen::Room;
                                }
                                Err(error) => self.error(error),
                            }
                        }
                        ui.add_space(2.0);
                    }
                });
        }
        // Destructive controls sit apart from everyday listening and always
        // require a second, explicit confirmation.
        let action_top = detail.bottom() - if dense { 38.0 } else { 42.0 };
        let play_b = Rect::from_min_size(
            Pos2::new(detail.left() + detail_pad, action_top),
            Vec2::new(158.0, 30.0),
        );
        let same_work = self.snapshot.playback.work_id.as_deref() == Some(work.id.as_str());
        if widgets::button(
            ui,
            play_b,
            "library-open-room",
            if same_work {
                "回到聆听室"
            } else {
                "去聆听室"
            },
            ButtonKind::Soft,
            true,
        )
        .clicked()
        {
            if !same_work {
                if let Err(error) = self.runtime.select_work(&work.id) {
                    self.error(error);
                }
            }
            self.refresh();
            self.screen = Screen::Room;
        }
        let delete_b = Rect::from_min_size(
            Pos2::new(detail.right() - detail_pad - 110.0, action_top),
            Vec2::new(110.0, 30.0),
        );
        let del_label = if self.pages.delete_busy {
            "正在移出…"
        } else {
            "移出馆藏…"
        };
        if widgets::button(
            ui,
            delete_b,
            "library-delete-open",
            del_label,
            ButtonKind::Danger,
            !self.pages.delete_busy,
        )
        .clicked()
        {
            self.pages.delete_candidate = Some(work.id.clone());
        }
    }
    pub(crate) fn journal(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        let notes = self.snapshot.notes.clone();
        let journal = self.snapshot.journal.clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, 96.0),
            Align2::LEFT_TOP,
            "手账",
            theme::display(32.0),
            theme::PAPER,
        );
        // Exports are explicit local writes: the native Save dialog chooses
        // the path, and cancelling never creates a file. Both formats include
        // all journal days and the notes attached to those days.
        let export_json =
            Rect::from_min_size(Pos2::new(right - 100.0, 103.0), Vec2::new(100.0, 31.0));
        let export_md = Rect::from_min_size(
            Pos2::new(export_json.left() - 8.0 - 132.0, 103.0),
            Vec2::new(132.0, 31.0),
        );
        for (button, id, label, format, kind) in [
            (
                export_md,
                "journal-export-markdown",
                "导出 Markdown",
                crate::exports::ExportFormat::Markdown,
                "Markdown",
            ),
            (
                export_json,
                "journal-export-json",
                "导出 JSON",
                crate::exports::ExportFormat::Json,
                "JSON",
            ),
        ] {
            if widgets::button(ui, button, id, label, ButtonKind::Ghost, true).clicked() {
                match crate::exports::export_journal(&self.snapshot, format) {
                    Ok(crate::exports::ExportOutcome::Saved(path)) => {
                        self.notice(format!("{kind} 手账已导出到 {}", path.display()))
                    }
                    Ok(crate::exports::ExportOutcome::Cancelled) => self.notice("已取消，未导出。"),
                    Err(error) => self.error(error),
                }
                // The dialog was in front of the window; do not leave an old
                // hover or pointer state painted after it closes.
                ui.ctx().request_repaint();
            }
        }
        let gap = 24.0;
        let left_w = ((right - left - gap) * 0.57).floor();
        let right_x = left + left_w + gap;
        let right_w = right - right_x;

        // Compose a new annotation against the current, already-catalogued sound.
        let compose = Rect::from_min_size(Pos2::new(left, 206.0), Vec2::new(left_w, 180.0));
        widgets::card(
            &painter,
            compose,
            Color32::from_rgba_unmultiplied(32, 19, 28, 205),
            14.0,
        );
        painter.text(
            Pos2::new(compose.left() + 17.0, compose.top() + 14.0),
            Align2::LEFT_TOP,
            "写旁注",
            theme::ui(9.0),
            theme::COPPER,
        );
        let now_playing = self
            .snapshot
            .playback
            .work_id
            .as_ref()
            .and_then(|id| {
                self.snapshot
                    .library
                    .as_ref()?
                    .works
                    .iter()
                    .find(|w| &w.id == id)
            })
            .and_then(|work| {
                work.tracks
                    .iter()
                    .find(|t| Some(&t.id) == self.snapshot.playback.track_id.as_ref())
                    .map(|t| (library_title(work), t.title.clone()))
            });
        let context_line = now_playing
            .as_ref()
            .map(|(work, track)| {
                format!(
                    "{work}  ·  {track}  ·  {}",
                    theme::fmt_time(self.snapshot.playback.position_ms)
                )
            })
            .unwrap_or_else(|| "播放作品后，可写旁注。".to_owned());
        widgets::clipped_text(
            &painter,
            Pos2::new(compose.left() + 88.0, compose.top() + 13.0),
            &context_line,
            theme::ui(10.5),
            theme::MUTED,
            left_w - 104.0,
        );
        let draft_rect = Rect::from_min_size(
            Pos2::new(compose.left() + 16.0, compose.top() + 40.0),
            Vec2::new(left_w - 32.0, 72.0),
        );
        painter.rect_filled(
            draft_rect,
            9.0,
            Color32::from_rgba_unmultiplied(12, 8, 12, 185),
        );
        painter.rect_stroke(
            draft_rect,
            9.0,
            Stroke::new(1.0, alpha(theme::PAPER, 0.11)),
            StrokeKind::Inside,
        );
        let draft_resp = ui.put(
            draft_rect.shrink2(Vec2::new(3.0, 1.0)),
            egui::TextEdit::multiline(&mut self.pages.note_draft)
                .hint_text("此刻的声音，让你想到……")
                .font(theme::ui(13.0))
                .text_color(theme::PAPER)
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(11, 8)))
                .desired_width(draft_rect.width() - 6.0)
                .desired_rows(3),
        );
        // Ctrl/Cmd+Enter belongs to the focused note field only. egui's
        // multiline editor does not insert a newline for this modified Enter,
        // and consume_key keeps it from leaking into any other handler.
        let submit_shortcut = consume_note_submit_shortcut(ui, &draft_resp);
        if draft_resp.has_focus() {
            painter.rect_stroke(
                draft_rect,
                9.0,
                Stroke::new(1.0, alpha(theme::COPPER, 0.68)),
                StrokeKind::Inside,
            );
        }
        let draft_count = self.pages.note_draft.chars().count();
        painter.text(
            Pos2::new(compose.left() + 18.0, compose.bottom() - 21.0),
            Align2::LEFT_CENTER,
            format!("{draft_count} / 800"),
            theme::ui(9.5),
            if draft_count > 800 {
                Color32::from_rgb(232, 157, 138)
            } else {
                theme::DIM
            },
        );
        let add_btn = Rect::from_min_size(
            Pos2::new(compose.right() - 184.0, compose.bottom() - 43.0),
            Vec2::new(166.0, 34.0),
        );
        let can_add = note_submit_enabled(&self.pages.note_draft, now_playing.is_some());
        if widgets::button(
            ui,
            add_btn,
            "note-add",
            note_submit_label(&self.pages.note_draft),
            ButtonKind::Primary,
            can_add,
        )
        .clicked()
            || (submit_shortcut && can_add)
        {
            let written_note = !self.pages.note_draft.trim().is_empty();
            let text = self.pages.note_draft.trim().to_owned();
            match self.runtime.add_note(&text) {
                Ok(snapshot) => {
                    self.snapshot = snapshot;
                    self.pages.note_draft.clear();
                    self.notice(note_saved_notice(written_note));
                }
                Err(error) => self.error(error),
            }
        }

        let notes_head_y = compose.bottom() + 18.0;
        painter.text(
            Pos2::new(left + 2.0, notes_head_y),
            Align2::LEFT_TOP,
            "旁注",
            theme::display(21.0),
            theme::PAPER,
        );
        painter.text(
            Pos2::new(left + left_w - 2.0, notes_head_y + 7.0),
            Align2::RIGHT_TOP,
            format!("{} 条", notes.len()),
            theme::ui(10.0),
            theme::MUTED,
        );
        let notes_area = Rect::from_min_max(
            Pos2::new(left, notes_head_y + 33.0),
            Pos2::new(left + left_w, bottom - 22.0),
        );
        if notes.is_empty() {
            widgets::card(
                &painter,
                notes_area,
                Color32::from_rgba_unmultiplied(27, 16, 23, 110),
                13.0,
            );
            widgets::draw_icon(
                &painter,
                "note",
                Pos2::new(notes_area.center().x, notes_area.center().y - 22.0),
                25.0,
                alpha(theme::COPPER, 0.66),
            );
            painter.text(
                Pos2::new(notes_area.center().x, notes_area.center().y + 18.0),
                Align2::CENTER_CENTER,
                "还没有旁注",
                theme::ui(12.0),
                theme::MUTED,
            );
        } else {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(notes_area)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            egui::ScrollArea::vertical()
                .id_salt("journal-note-scroll")
                .auto_shrink([false, false])
                .show(&mut child, |ui| {
                    ui.set_width(left_w - 4.0);
                    for note in &notes {
                        let card_w = left_w - 4.0;
                        let art_path = note.artwork.clone().filter(|_| true);
                        let has_art = art_path.is_some();
                        let text_off = if has_art { 72.0 } else { 16.0 };
                        let text_w = (card_w - text_off - 16.0).max(100.0);
                        let line_galley = if note.line.trim().is_empty() {
                            None
                        } else {
                            Some(painter.layout(
                                format!("「{}」", note.line.trim()),
                                theme::display(14.5),
                                alpha(theme::PAPER, 0.70),
                                text_w,
                            ))
                        };
                        let note_galley = if note.note.is_empty() {
                            None
                        } else {
                            Some(painter.layout(
                                note.note.clone(),
                                theme::display(15.5),
                                theme::PAPER,
                                text_w,
                            ))
                        };
                        let line_h = line_galley
                            .as_ref()
                            .map(|g| g.size().y + 5.0)
                            .unwrap_or(0.0);
                        let content_y = 51.0;
                        let note_h = note_galley.as_ref().map(|g| g.size().y).unwrap_or(0.0);
                        let actions_y = content_y + line_h + note_h + 11.0;
                        let card_h = actions_y + 28.0 + 11.0;
                        let (card, _) =
                            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                        painter.rect_filled(
                            card,
                            12.0,
                            Color32::from_rgba_unmultiplied(32, 19, 28, 190),
                        );
                        painter.rect_stroke(
                            card,
                            12.0,
                            Stroke::new(1.0, alpha(theme::PAPER, 0.075)),
                            StrokeKind::Inside,
                        );
                        if let Some(path) = art_path.as_ref() {
                            let tr = Rect::from_min_size(
                                Pos2::new(card.left() + 13.0, card.top() + 14.0),
                                Vec2::splat(48.0),
                            );
                            let tex = if ui.is_rect_visible(tr) {
                                self.art.thumb(ui.ctx(), path, 128)
                            } else {
                                None
                            };
                            if let Some(tex) = tex {
                                painter.image(
                                    tex,
                                    tr,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            } else {
                                painter.rect_filled(tr, 7.0, Color32::from_rgb(53, 35, 43));
                                widgets::draw_icon(
                                    &painter,
                                    "note",
                                    tr.center(),
                                    18.0,
                                    alpha(theme::COPPER, 0.65),
                                );
                            }
                        }
                        let tx = card.left() + text_off;
                        painter.text(
                            Pos2::new(tx, card.top() + 13.0),
                            Align2::LEFT_TOP,
                            format!(
                                "{}   ·   {}",
                                note.day,
                                theme::fmt_time(note.position_ms.max(0.0) as u64)
                            ),
                            theme::ui(10.0),
                            theme::COPPER,
                        );
                        widgets::clipped_text(
                            &painter,
                            Pos2::new(tx, card.top() + 31.0),
                            &format!(
                                "{}  ·  {}",
                                work_title_for_display(&note.work_title),
                                note.track_title
                            ),
                            theme::ui(10.5),
                            theme::MUTED,
                            text_w,
                        );
                        let mut cy = card.top() + content_y;
                        if let Some(g) = line_galley {
                            let h = g.size().y;
                            painter.galley(Pos2::new(tx, cy), g, alpha(theme::PAPER, 0.70));
                            cy += h + 5.0;
                        }
                        if let Some(g) = note_galley {
                            painter.galley(Pos2::new(tx, cy), g, theme::PAPER);
                        }
                        let ay = card.top() + actions_y;
                        let delete_r = Rect::from_min_size(
                            Pos2::new(card.right() - 16.0 - 62.0, ay),
                            Vec2::new(62.0, 28.0),
                        );
                        let edit_r = Rect::from_min_size(
                            Pos2::new(delete_r.left() - 6.0 - 62.0, ay),
                            Vec2::new(62.0, 28.0),
                        );
                        let postcard_r = Rect::from_min_size(
                            Pos2::new(edit_r.left() - 6.0 - 84.0, ay),
                            Vec2::new(84.0, 28.0),
                        );
                        let jump_r = Rect::from_min_size(
                            Pos2::new(postcard_r.left() - 6.0 - 118.0, ay),
                            Vec2::new(118.0, 28.0),
                        );
                        if widgets::button(
                            ui,
                            jump_r,
                            ("note-jump", note.id.as_str()),
                            "跳到此处",
                            ButtonKind::Soft,
                            true,
                        )
                        .clicked()
                        {
                            match self.runtime.jump_to_note(&note.id) {
                                Ok(snapshot) => {
                                    self.snapshot = snapshot;
                                    self.screen = Screen::Room;
                                    self.notice("已定位到旁注。");
                                }
                                Err(error) => self.error(error),
                            }
                        }
                        if widgets::button(
                            ui,
                            edit_r,
                            ("note-edit", note.id.as_str()),
                            "编辑",
                            ButtonKind::Ghost,
                            true,
                        )
                        .clicked()
                        {
                            self.pages.note_editing = Some((note.id.clone(), note.note.clone()));
                            self.pages.note_modal_error = None;
                        }
                        if widgets::button(
                            ui,
                            postcard_r,
                            ("note-postcard", note.id.as_str()),
                            "明信片",
                            ButtonKind::Soft,
                            true,
                        )
                        .clicked()
                        {
                            let ctx = ui.ctx().clone();
                            self.pages.postcard = Some(PostcardPreview::open(note, &ctx));
                        }
                        if widgets::button(
                            ui,
                            delete_r,
                            ("note-delete", note.id.as_str()),
                            "删除",
                            ButtonKind::Danger,
                            true,
                        )
                        .clicked()
                        {
                            self.pages.note_delete = Some(note.id.clone());
                        }
                        ui.add_space(9.0);
                    }
                });
        }

        // Listening journal. A day is only ever removed after its own confirmation.
        painter.text(
            Pos2::new(right_x + 2.0, notes_head_y),
            Align2::LEFT_TOP,
            "聆听日记",
            theme::display(21.0),
            theme::PAPER,
        );
        painter.text(
            Pos2::new(right_x + 106.0, notes_head_y + 7.0),
            Align2::LEFT_TOP,
            format!("{} 天", journal.len()),
            theme::ui(10.0),
            theme::MUTED,
        );
        if !journal.is_empty() {
            let clear_r = Rect::from_min_size(
                Pos2::new(right - 82.0, notes_head_y + 1.0),
                Vec2::new(80.0, 28.0),
            );
            if widgets::button(
                ui,
                clear_r,
                "journal-clear-open",
                "清空…",
                ButtonKind::Ghost,
                true,
            )
            .clicked()
            {
                self.pages.journal_confirm_clear = true;
            }
        }
        let diary_area = Rect::from_min_max(
            Pos2::new(right_x, notes_head_y + 33.0),
            Pos2::new(right, bottom - 22.0),
        );
        if journal.is_empty() {
            widgets::card(
                &painter,
                diary_area,
                Color32::from_rgba_unmultiplied(27, 16, 23, 110),
                13.0,
            );
            let c = diary_area.center();
            widgets::draw_icon(
                &painter,
                "clock",
                Pos2::new(c.x, c.y - 20.0),
                26.0,
                alpha(theme::COPPER, 0.66),
            );
            painter.text(
                Pos2::new(c.x, c.y + 20.0),
                Align2::CENTER_CENTER,
                "播放后会自动记录聆听时长。",
                theme::ui(12.0),
                theme::MUTED,
            );
        } else {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(diary_area)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            egui::ScrollArea::vertical()
                .id_salt("journal-day-scroll")
                .auto_shrink([false, false])
                .show(&mut child, |ui| {
                    ui.set_width(right_w - 4.0);
                    for day in &journal {
                        let card_w = right_w - 4.0;
                        let total: u64 = day.tracks.iter().map(|t| t.listened_ms).sum();
                        let day_notes = journal_day_notes(&notes, &day.date);
                        let note_text_w = (card_w - 15.0 - 52.0 - 15.0).max(80.0);
                        let base_card_h = 54.0 + day.tracks.len() as f32 * 46.0 + 44.0;
                        let notes_heading_rel = 55.0 + day.tracks.len() as f32 * 46.0 + 3.0;
                        let mut note_rows: Vec<(f32, f32)> = Vec::new();
                        let mut next_note_y = notes_heading_rel + 20.0;
                        for note in &day_notes {
                            let height = painter
                                .layout(
                                    journal_note_text(note).to_owned(),
                                    theme::ui(11.5),
                                    alpha(theme::PAPER, 0.86),
                                    note_text_w,
                                )
                                .size()
                                .y
                                .max(14.0);
                            note_rows.push((next_note_y, height));
                            next_note_y += height + 5.0;
                        }
                        let (card_h, button_y_rel) = if day_notes.is_empty() {
                            (base_card_h, base_card_h - 36.0)
                        } else {
                            let button_y = next_note_y + 8.0;
                            (button_y + 36.0, button_y)
                        };
                        let (card, _) =
                            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                        painter.rect_filled(
                            card,
                            12.0,
                            Color32::from_rgba_unmultiplied(32, 19, 28, 190),
                        );
                        painter.rect_stroke(
                            card,
                            12.0,
                            Stroke::new(1.0, alpha(theme::PAPER, 0.075)),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            Pos2::new(card.left() + 15.0, card.top() + 14.0),
                            Align2::LEFT_TOP,
                            &day.date,
                            theme::display(20.0),
                            theme::PAPER,
                        );
                        painter.text(
                            Pos2::new(card.right() - 15.0, card.top() + 22.0),
                            Align2::RIGHT_TOP,
                            format!(
                                "听了 {}  ·  {} 条声音",
                                theme::fmt_time(total),
                                day.tracks.len()
                            ),
                            theme::ui(10.0),
                            theme::MUTED,
                        );
                        widgets::divider(
                            &painter,
                            card.top() + 48.0,
                            card.left() + 15.0,
                            card.right() - 15.0,
                        );
                        for (i, listened) in day.tracks.iter().enumerate() {
                            let ty = card.top() + 55.0 + i as f32 * 46.0;
                            let tr = Rect::from_min_size(
                                Pos2::new(card.left() + 15.0, ty),
                                Vec2::splat(35.0),
                            );
                            if let Some(path) = listened.artwork.as_ref() {
                                let tex = if ui.is_rect_visible(tr) {
                                    self.art.thumb(ui.ctx(), path, 96)
                                } else {
                                    None
                                };
                                if let Some(tex) = tex {
                                    painter.image(
                                        tex,
                                        tr,
                                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                } else {
                                    painter.rect_filled(tr, 6.0, Color32::from_rgb(53, 35, 43));
                                    widgets::draw_icon(
                                        &painter,
                                        "note",
                                        tr.center(),
                                        15.0,
                                        alpha(theme::COPPER, 0.65),
                                    );
                                }
                            } else {
                                painter.rect_filled(tr, 6.0, Color32::from_rgb(53, 35, 43));
                                widgets::draw_icon(
                                    &painter,
                                    "note",
                                    tr.center(),
                                    15.0,
                                    alpha(theme::COPPER, 0.65),
                                );
                            }
                            let tx = tr.right() + 10.0;
                            widgets::clipped_text(
                                &painter,
                                Pos2::new(tx, ty + 3.0),
                                &listened.track_title,
                                theme::ui(12.0),
                                theme::PAPER,
                                card.right() - tx - 92.0,
                            );
                            widgets::clipped_text(
                                &painter,
                                Pos2::new(tx, ty + 20.0),
                                &work_title_for_display(&listened.work_title),
                                theme::ui(9.5),
                                theme::MUTED,
                                card.right() - tx - 92.0,
                            );
                            painter.text(
                                Pos2::new(card.right() - 15.0, ty + 10.0),
                                Align2::RIGHT_CENTER,
                                format!("听了 {}", theme::fmt_time(listened.listened_ms)),
                                theme::ui(10.0),
                                theme::COPPER,
                            );
                            painter.text(
                                Pos2::new(card.right() - 15.0, ty + 26.0),
                                Align2::RIGHT_CENTER,
                                journal_stop_label(listened.position_ms),
                                theme::ui(9.5),
                                theme::MUTED,
                            );
                        }
                        if !day_notes.is_empty() {
                            widgets::divider(
                                &painter,
                                card.top() + notes_heading_rel - 8.0,
                                card.left() + 15.0,
                                card.right() - 15.0,
                            );
                            painter.text(
                                Pos2::new(card.left() + 15.0, card.top() + notes_heading_rel),
                                Align2::LEFT_TOP,
                                "这一天留下的旁注",
                                theme::ui(9.5),
                                theme::COPPER,
                            );
                            for ((offset, _), note) in note_rows.iter().zip(&day_notes) {
                                let row_y = card.top() + offset;
                                painter.text(
                                    Pos2::new(card.left() + 15.0, row_y + 1.0),
                                    Align2::LEFT_TOP,
                                    theme::fmt_time(note.position_ms.max(0.0) as u64),
                                    theme::ui(9.5),
                                    theme::COPPER,
                                );
                                let galley = painter.layout(
                                    journal_note_text(note).to_owned(),
                                    theme::ui(11.5),
                                    alpha(theme::PAPER, 0.86),
                                    note_text_w,
                                );
                                painter.galley(
                                    Pos2::new(card.left() + 15.0 + 52.0, row_y),
                                    galley,
                                    alpha(theme::PAPER, 0.86),
                                );
                            }
                        }
                        let button_y = card.top() + button_y_rel;
                        painter.text(
                            Pos2::new(card.left() + 15.0, button_y + 14.0),
                            Align2::LEFT_CENTER,
                            "只删日记，不动声音",
                            theme::ui(9.5),
                            theme::DIM,
                        );
                        let del = Rect::from_min_size(
                            Pos2::new(card.right() - 15.0 - 122.0, button_y),
                            Vec2::new(122.0, 28.0),
                        );
                        if widgets::button(
                            ui,
                            del,
                            ("journal-day-delete", day.date.as_str()),
                            "删去这一天…",
                            ButtonKind::Ghost,
                            true,
                        )
                        .clicked()
                        {
                            self.pages.journal_confirm_day = Some(day.date.clone());
                        }
                        ui.add_space(10.0);
                    }
                });
        }
    }
    pub(crate) fn preferences(&mut self, ui: &mut Ui, rect: Rect) {
        let outer = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        let usable = right - left;
        outer.text(
            Pos2::new(left, 96.0),
            Align2::LEFT_TOP,
            "设置",
            theme::display(32.0),
            theme::PAPER,
        );
        let shortcuts_button =
            Rect::from_min_size(Pos2::new(right - 112.0, 94.0), Vec2::new(112.0, 36.0));
        if widgets::button(
            ui,
            shortcuts_button,
            "preferences-shortcuts",
            "快捷键",
            ButtonKind::Soft,
            true,
        )
        .on_hover_text("打开完整键盘表（H）")
        .clicked()
        {
            self.shortcuts_help.open(ui.ctx());
        }
        let prefs = self.snapshot.preferences.clone();
        let notice = prefs.identity_migration_notice.clone();
        let notice_height = notice
            .as_deref()
            .map(|text| {
                outer
                    .layout(
                        text.to_owned(),
                        theme::ui(11.5),
                        theme::MUTED,
                        usable - 36.0,
                    )
                    .size()
                    .y
            })
            .unwrap_or(0.0);
        let content_height = 526.0 + notice.as_ref().map_or(0.0, |_| notice_height + 76.0);
        let area = Rect::from_min_max(Pos2::new(left, 202.0), Pos2::new(right, bottom - 18.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt("preferences-scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_width(usable);
                let (content, _) =
                    ui.allocate_exact_size(Vec2::new(usable, content_height), Sense::hover());
                let p = ui.painter().clone();
                let x = content.left();
                let y = content.top();
                let gap = 24.0;
                let left_w = ((usable - gap) * 0.57).floor();
                let rx = x + left_w + gap;
                let rw = usable - left_w - gap;
                let displayed_glow = self
                    .pages
                    .prefs_glow_pending
                    .unwrap_or(prefs.glow_intensity)
                    .clamp(0.0, 1.0);
                let displayed_depth = self
                    .pages
                    .prefs_relief_pending
                    .unwrap_or(prefs.relief_depth)
                    .clamp(0.0, 100.0);
                let displayed_sentence = self.pages.prefs_sentence_pending.unwrap_or((
                    prefs.sentence.before_ms,
                    prefs.sentence.after_ms,
                    prefs.sentence.pause_ms,
                    prefs.sentence.repeats,
                ));

                // Ambient glow.
                let glow_card = Rect::from_min_size(Pos2::new(x, y), Vec2::new(left_w, 118.0));
                widgets::card(
                    &p,
                    glow_card,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 200),
                    14.0,
                );
                p.text(
                    Pos2::new(x + 18.0, y + 14.0),
                    Align2::LEFT_TOP,
                    "随声微光",
                    theme::display(22.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x + 18.0, y + 46.0),
                    Align2::LEFT_TOP,
                    "封套随音乐明暗变化。",
                    theme::ui(11.5),
                    theme::MUTED,
                );
                let glow_toggle = Rect::from_center_size(
                    Pos2::new(glow_card.right() - 39.0, y + 28.0),
                    Vec2::new(44.0, 30.0),
                );
                if widgets::toggle(ui, glow_toggle, "pref-glow-toggle", prefs.glow_enabled)
                    .clicked()
                {
                    match self.runtime.set_glow(!prefs.glow_enabled, displayed_glow) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.pages.prefs_glow_pending = None;
                        }
                        Err(error) => self.error(error),
                    }
                }
                p.text(
                    Pos2::new(x + 18.0, y + 78.0),
                    Align2::LEFT_TOP,
                    "亮度",
                    theme::ui(10.5),
                    if prefs.glow_enabled {
                        theme::MUTED
                    } else {
                        theme::DIM
                    },
                );
                p.text(
                    Pos2::new(glow_card.right() - 18.0, y + 76.0),
                    Align2::RIGHT_TOP,
                    format!("{:>3.0}%", displayed_glow * 100.0),
                    theme::ui(11.0),
                    if prefs.glow_enabled {
                        theme::COPPER_BRIGHT
                    } else {
                        theme::DIM
                    },
                );
                let glow_slider = Rect::from_min_size(
                    Pos2::new(x + 18.0, y + 92.0),
                    Vec2::new(left_w - 36.0, 22.0),
                );
                let (glow_resp, glow_next) = widgets::slider(
                    ui,
                    glow_slider,
                    "pref-glow-slider",
                    displayed_glow,
                    0.0,
                    1.0,
                    prefs.glow_enabled,
                    theme::COPPER,
                );
                let mut commit_glow = None;
                if let Some(next) = glow_next {
                    let value = ((next * 100.0).round() / 100.0).clamp(0.0, 1.0);
                    self.pages.prefs_glow_pending = Some(value);
                    if !glow_resp.dragged() {
                        commit_glow = Some(value);
                    }
                }
                if glow_resp.drag_stopped() {
                    commit_glow = self.pages.prefs_glow_pending;
                }
                if let Some(value) = commit_glow {
                    match self.runtime.set_glow(prefs.glow_enabled, value) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.pages.prefs_glow_pending = None;
                        }
                        Err(error) => {
                            self.pages.prefs_glow_pending = None;
                            self.error(error);
                        }
                    }
                }

                // Relief depth.
                let relief_y = y + 126.0;
                let relief_card =
                    Rect::from_min_size(Pos2::new(x, relief_y), Vec2::new(left_w, 136.0));
                widgets::card(
                    &p,
                    relief_card,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 200),
                    14.0,
                );
                p.text(
                    Pos2::new(x + 18.0, relief_y + 14.0),
                    Align2::LEFT_TOP,
                    "封面浮雕",
                    theme::display(22.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x + 18.0, relief_y + 46.0),
                    Align2::LEFT_TOP,
                    "为封套增加浮雕层次。",
                    theme::ui(11.5),
                    theme::MUTED,
                );
                let relief_toggle = Rect::from_center_size(
                    Pos2::new(relief_card.right() - 39.0, relief_y + 28.0),
                    Vec2::new(44.0, 30.0),
                );
                if widgets::toggle(
                    ui,
                    relief_toggle,
                    "pref-relief-toggle",
                    prefs.relief_enabled,
                )
                .clicked()
                {
                    match self
                        .runtime
                        .set_relief(!prefs.relief_enabled, displayed_depth)
                    {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.pages.prefs_relief_pending = None;
                        }
                        Err(error) => self.error(error),
                    }
                }
                p.text(
                    Pos2::new(x + 18.0, relief_y + 79.0),
                    Align2::LEFT_TOP,
                    "深度",
                    theme::ui(10.5),
                    if prefs.relief_enabled {
                        theme::MUTED
                    } else {
                        theme::DIM
                    },
                );
                p.text(
                    Pos2::new(relief_card.right() - 18.0, relief_y + 77.0),
                    Align2::RIGHT_TOP,
                    format!("{:.0} / 100", displayed_depth),
                    theme::ui(11.0),
                    if prefs.relief_enabled {
                        theme::COPPER_BRIGHT
                    } else {
                        theme::DIM
                    },
                );
                let relief_slider = Rect::from_min_size(
                    Pos2::new(x + 18.0, relief_y + 93.0),
                    Vec2::new(left_w - 36.0, 22.0),
                );
                let (relief_resp, relief_next) = widgets::slider(
                    ui,
                    relief_slider,
                    "pref-relief-slider",
                    displayed_depth,
                    0.0,
                    100.0,
                    prefs.relief_enabled,
                    theme::COPPER,
                );
                let mut commit_relief = None;
                if let Some(next) = relief_next {
                    let value = next.round().clamp(0.0, 100.0);
                    self.pages.prefs_relief_pending = Some(value);
                    if !relief_resp.dragged() {
                        commit_relief = Some(value);
                    }
                }
                if relief_resp.drag_stopped() {
                    commit_relief = self.pages.prefs_relief_pending;
                }
                if let Some(value) = commit_relief {
                    match self.runtime.set_relief(prefs.relief_enabled, value) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.pages.prefs_relief_pending = None;
                        }
                        Err(error) => {
                            self.pages.prefs_relief_pending = None;
                            self.error(error);
                        }
                    }
                }

                // Incoming organisation.
                let auto_y = relief_y + 144.0;
                let auto_card = Rect::from_min_size(Pos2::new(x, auto_y), Vec2::new(left_w, 80.0));
                widgets::card(
                    &p,
                    auto_card,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 200),
                    14.0,
                );
                p.text(
                    Pos2::new(x + 18.0, auto_y + 13.0),
                    Align2::LEFT_TOP,
                    "自动整理",
                    theme::display(21.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x + 18.0, auto_y + 45.0),
                    Align2::LEFT_TOP,
                    "按文件类型整理；关闭后保留原名、平铺保存。",
                    theme::ui(11.5),
                    theme::MUTED,
                );
                let auto_toggle = Rect::from_center_size(
                    Pos2::new(auto_card.right() - 39.0, auto_y + 27.0),
                    Vec2::new(44.0, 30.0),
                );
                if widgets::toggle(ui, auto_toggle, "pref-auto-toggle", prefs.auto_organize)
                    .clicked()
                {
                    match self.runtime.set_auto_organize(!prefs.auto_organize) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.notice(if !prefs.auto_organize {
                                "以后入馆的作品按类型归整。"
                            } else {
                                "以后入馆的作品保留原名，平铺保存。"
                            });
                        }
                        Err(error) => self.error(error),
                    }
                }

                // The listening folder, with its real path rather than a decorative name.
                let root_y = auto_y + 90.0;
                let root_card = Rect::from_min_size(
                    Pos2::new(x, root_y),
                    Vec2::new(left_w, (y + 526.0 - root_y).max(120.0)),
                );
                widgets::card(
                    &p,
                    root_card,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 200),
                    14.0,
                );
                p.text(
                    Pos2::new(x + 18.0, root_y + 14.0),
                    Align2::LEFT_TOP,
                    "聆听文件夹",
                    theme::display(21.0),
                    theme::PAPER,
                );
                let root = self
                    .snapshot
                    .library
                    .as_ref()
                    .map(|library| library.root.clone());
                widgets::clipped_text(
                    &p,
                    Pos2::new(x + 18.0, root_y + 55.0),
                    root.as_deref().unwrap_or("还没有选择聆听文件夹。"),
                    theme::ui(12.5),
                    if root.is_some() {
                        theme::PAPER
                    } else {
                        theme::MUTED
                    },
                    left_w - 36.0,
                );
                p.text(
                    Pos2::new(x + 18.0, root_y + 80.0),
                    Align2::LEFT_TOP,
                    "音乐、字幕和新下载的作品都在这里；不会移动原文件。",
                    theme::ui(11.0),
                    theme::MUTED,
                );
                let change_r = Rect::from_min_size(
                    Pos2::new(root_card.right() - 151.0, root_y + 16.0),
                    Vec2::new(133.0, 32.0),
                );
                if widgets::button(
                    ui,
                    change_r,
                    "prefs-change-root",
                    "更换文件夹…",
                    ButtonKind::Soft,
                    true,
                )
                .clicked()
                {
                    match self.runtime.choose_folder() {
                        Ok(snapshot) => {
                            let notice = folder_change_notice(
                                root.as_deref(),
                                snapshot
                                    .library
                                    .as_ref()
                                    .map(|library| library.root.as_str()),
                            );
                            self.snapshot = snapshot;
                            self.pages.expanded_work = None;
                            self.pages.art_page = 0;
                            self.notice(notice);
                        }
                        Err(error) => self.error(error),
                    }
                }

                // Shadowing rhythm.
                let rhythm_card = Rect::from_min_size(Pos2::new(rx, y), Vec2::new(rw, 326.0));
                widgets::card(
                    &p,
                    rhythm_card,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 200),
                    14.0,
                );
                p.text(
                    Pos2::new(rx + 18.0, y + 14.0),
                    Align2::LEFT_TOP,
                    "逐句跟读",
                    theme::display(22.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(rx + 18.0, y + 47.0),
                    Align2::LEFT_TOP,
                    "设置每句前后留白和重复次数。",
                    theme::ui(11.5),
                    theme::MUTED,
                );
                let rows = [
                    ("句前留白", "ms", 0.0_f32, 2000.0, 50.0),
                    ("句后余韵", "ms", 0.0, 3000.0, 50.0),
                    ("句间停顿", "ms", 0.0, 5000.0, 100.0),
                    ("重复次数", "遍", 1.0, 20.0, 1.0),
                ];
                let mut commit_sentence: Option<(u32, u32, u32, u32)> = None;
                for (i, (label, unit, min, max, step)) in rows.iter().enumerate() {
                    let row_y = y + 81.0 + i as f32 * 51.0;
                    let current = displayed_sentence.0
                        + match i {
                            0 => 0,
                            1 => 0,
                            _ => 0,
                        };
                    let value = match i {
                        0 => displayed_sentence.0,
                        1 => displayed_sentence.1,
                        2 => displayed_sentence.2,
                        _ => displayed_sentence.3,
                    } as f32;
                    let _ = current;
                    p.text(
                        Pos2::new(rx + 18.0, row_y),
                        Align2::LEFT_TOP,
                        *label,
                        theme::ui(12.0),
                        theme::PAPER,
                    );
                    p.text(
                        Pos2::new(rhythm_card.right() - 18.0, row_y),
                        Align2::RIGHT_TOP,
                        format!("{value:.0} {unit}"),
                        theme::ui(11.0),
                        theme::COPPER_BRIGHT,
                    );
                    let slider_r = Rect::from_min_size(
                        Pos2::new(rx + 18.0, row_y + 20.0),
                        Vec2::new(rw - 36.0, 22.0),
                    );
                    let (response, next) = widgets::slider(
                        ui,
                        slider_r,
                        ("pref-rhythm-slider", i),
                        value,
                        *min,
                        *max,
                        true,
                        theme::COPPER,
                    );
                    if let Some(next) = next {
                        let quantized = ((next / *step).round() * *step).clamp(*min, *max) as u32;
                        let mut tuple = displayed_sentence;
                        match i {
                            0 => tuple.0 = quantized,
                            1 => tuple.1 = quantized,
                            2 => tuple.2 = quantized,
                            _ => tuple.3 = quantized,
                        }
                        self.pages.prefs_sentence_pending = Some(tuple);
                        if !response.dragged() {
                            commit_sentence = Some(tuple);
                        }
                    }
                    if response.drag_stopped() {
                        commit_sentence = self.pages.prefs_sentence_pending;
                    }
                }
                if let Some((before, after, pause, repeats)) = commit_sentence {
                    self.snapshot = self
                        .runtime
                        .set_sentence_settings(before, after, pause, repeats);
                    self.pages.prefs_sentence_pending = None;
                }
                p.text(
                    Pos2::new(rx + 18.0, rhythm_card.bottom() - 32.0),
                    Align2::LEFT_TOP,
                    "松手即保存；当前跟读会重新对齐。",
                    theme::ui(10.0),
                    theme::MUTED,
                );

                // Honest boundaries.
                let privacy_y = y + 340.0;
                let privacy = Rect::from_min_size(
                    Pos2::new(rx, privacy_y),
                    Vec2::new(rw, y + 526.0 - privacy_y),
                );
                widgets::card(
                    &p,
                    privacy,
                    Color32::from_rgba_unmultiplied(32, 19, 28, 155),
                    14.0,
                );
                p.text(
                    Pos2::new(rx + 18.0, privacy_y + 14.0),
                    Align2::LEFT_TOP,
                    "数据与隐私",
                    theme::display(21.0),
                    theme::PAPER,
                );
                let lines = [
                    ("本机", "馆藏、设置与手账只存本机。"),
                    ("本地", "音乐从本地文件夹直接播放。"),
                    ("来源", "开放古典保留来源、授权与署名信息。"),
                ];
                for (i, (tag, line)) in lines.iter().enumerate() {
                    let ly = privacy_y + 56.0 + i as f32 * 39.0;
                    p.rect_filled(
                        Rect::from_min_size(Pos2::new(rx + 18.0, ly + 1.0), Vec2::new(42.0, 22.0)),
                        6.0,
                        alpha(theme::COPPER, 0.15),
                    );
                    p.text(
                        Pos2::new(rx + 39.0, ly + 12.0),
                        Align2::CENTER_CENTER,
                        *tag,
                        theme::ui(10.0),
                        theme::COPPER_BRIGHT,
                    );
                    paragraph(
                        &p,
                        Pos2::new(rx + 70.0, ly + 2.0),
                        line,
                        theme::ui(10.8),
                        theme::MUTED,
                        rw - 88.0,
                    );
                }

                if let Some(text) = notice.as_deref() {
                    let notice_y = y + 542.0;
                    let card = Rect::from_min_size(
                        Pos2::new(x, notice_y),
                        Vec2::new(usable, notice_height + 60.0),
                    );
                    widgets::card(
                        &p,
                        card,
                        Color32::from_rgba_unmultiplied(42, 26, 22, 210),
                        14.0,
                    );
                    p.text(
                        Pos2::new(x + 18.0, notice_y + 12.0),
                        Align2::LEFT_TOP,
                        "旧版设置迁移",
                        theme::display(20.0),
                        theme::PAPER,
                    );
                    paragraph(
                        &p,
                        Pos2::new(x + 18.0, notice_y + 42.0),
                        text,
                        theme::ui(11.5),
                        theme::MUTED,
                        usable - 36.0,
                    );
                }
            });
    }
}
