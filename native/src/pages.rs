//! The non-listening rooms of the native shell. Every button here calls the
//! production runtime directly; nothing is previewed with fake data.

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

#[cfg(debug_assertions)]
struct LibraryPageProbe(Instant);

#[cfg(debug_assertions)]
impl LibraryPageProbe {
    fn start() -> Option<Self> {
        std::env::var_os("MURAN_NATIVE_LIBRARY_TRACE")
            .is_some()
            .then(|| Self(Instant::now()))
    }
}

#[cfg(debug_assertions)]
impl Drop for LibraryPageProbe {
    fn drop(&mut self) {
        eprintln!(
            "[library-page] render_ms={:.2}",
            self.0.elapsed().as_secs_f64() * 1000.0
        );
    }
}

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
const RECEPTION_NEUTRAL_ERROR: &str = "这次没能完成。请检查聆听文件夹后稍后再试。";
const RECEPTION_RESELECT_ERROR: &str = "请重新选择音频：这份作品的目录已经和刚才不一样了。";
const RECEPTION_RESELECT_COPY: &str =
    "这份作品的音频目录已经和刚才不一样了。请点「返回修改」，再点「查看内容」重新选择音频。";
const RECEPTION_NETWORK_ERROR: &str = "网络或来源服务器暂时不可用。请检查网络连接后再试一次。";
const RECEPTION_BUSY_ERROR: &str =
    "有文件正被其他程序占用，或当前账户没有写入权限。请关闭占用程序、检查聆听文件夹权限后再试。";
const RECEPTION_DISK_ERROR: &str =
    "没能写入本机磁盘。请确认聆听文件夹所在磁盘还有足够空间且可写，然后再试。";
const RECEPTION_SIZE_ERROR: &str =
    "文件的大小或版本与目录记录不一致。请点「返回修改」，再点「查看内容」重新核对后再收；如果反复出现，可能是来源文件正在更新。";
const RECEPTION_CLEANUP_ERROR: &str =
    "收件已经结束，但暂存文件还没清理干净。请关闭占用这些文件的程序后点「重试清理」；如果仍失败，可以稍后再试。";
const RECEPTION_ORGANIZE_ERROR: &str =
    "文件已经收齐，但还没能整理进馆藏。请确认聆听文件夹可写、没有同名冲突后再试。";
const RECEPTION_FOLDER_ERROR: &str =
    "聆听文件夹现在打不开。请先重新选择或更换聆听文件夹，再试一次。";
const RECEPTION_CARD_BUSY_ERROR: &str =
    "收件台还有记录。请先在收件台处理完卡片并关闭，再更换聆听文件夹。";
const RECEPTION_SOURCE_ERROR: &str =
    "来源里没有找到这部作品可收的内容，可能地址有误或作品已经下架。请检查地址后再试。";
/// Every copy the receiver can show after screening. They are deliberately
/// source-, path- and id-free; re-screening one of them must be a no-op
/// because callers store screened text and may screen it again while drawing.
const RECEPTION_SAFE_COPIES: [&str; 11] = [
    RECEPTION_NEUTRAL_ERROR,
    RECEPTION_RESELECT_COPY,
    RECEPTION_NETWORK_ERROR,
    RECEPTION_BUSY_ERROR,
    RECEPTION_DISK_ERROR,
    RECEPTION_SIZE_ERROR,
    RECEPTION_CLEANUP_ERROR,
    RECEPTION_ORGANIZE_ERROR,
    RECEPTION_FOLDER_ERROR,
    RECEPTION_CARD_BUSY_ERROR,
    RECEPTION_SOURCE_ERROR,
];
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

/// A safe, actionable classification of a receiver diagnostic. Raw backend
/// errors can name local paths, catalogue ids or the hidden source, so they
/// never reach the canvas; only one of these categories does. The categories
/// are what the user needs in order to act (or to know that retrying is
/// pointless until they do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceptionFailure {
    Reselect,
    Network,
    BusyOrPermission,
    DiskWrite,
    SizeOrVersion,
    Cleanup,
    Organize,
    Folder,
    CardBusy,
    Source,
    Unknown,
}

/// Classify a raw backend diagnostic from the transfer, catalogue or folder
/// layer. Matching is by meaning-bearing words of the app's own Chinese
/// diagnostics, never by raw names or ids; anything unrecognised stays
/// neutral. The exact terminal-cleanup marker wins only for the terminal
/// cleanup sentences, so an old-parts lock during a resumable transfer keeps
/// its "close the program holding the file, then continue" meaning.
fn classify_reception_failure(detail: &str) -> ReceptionFailure {
    let text = detail.trim();
    if text == RECEPTION_RESELECT_ERROR {
        return ReceptionFailure::Reselect;
    }
    if text.contains("收件台还有") || text.contains("先等收件入馆") {
        return ReceptionFailure::CardBusy;
    }
    if text.contains("聆听文件夹")
        && (text.contains("打不开") || text.contains("先选一个") || text.contains("重新选择"))
        || text.contains("先选一个聆听文件夹")
        || text.contains("先选一个地方安放音乐")
    {
        return ReceptionFailure::Folder;
    }
    if text.contains("重试清理")
        || text.contains("暂存没能清")
        || text.contains("暂存还没清")
        || text.contains("暂存没清")
        || text.contains("清掉未收完的暂存")
        || text.contains("没能清掉这件收件")
        || text.contains("临时文件仍没清")
        || text.contains("临时文件没有清")
        || text.contains("临时文件还没清")
        || text.contains("临时文件没清")
    {
        return ReceptionFailure::Cleanup;
    }
    if text.contains("旧版本临时分段") || text.contains("旧临时文件") || text.contains("旧的分片")
    {
        return ReceptionFailure::BusyOrPermission;
    }
    if text.contains("整理") || text.contains("曲库") || text.contains("放进") {
        return ReceptionFailure::Organize;
    }
    if text.contains("公开目录里没有这部作品")
        || text.contains("没有被公开目录接受")
        || text.contains("作品目录里")
        || text.contains("没有可选音频")
        || text.contains("没有可下载音轨")
    {
        return ReceptionFailure::Source;
    }
    if text.contains("大小")
        || text.contains("长度不对")
        || text.contains("不一致")
        || text.contains("发生了变化")
        || text.contains("更新了")
        || text.contains("版本")
        || text.contains("校验")
        || text.contains("没有通过检查")
        || text.contains("错位")
        || text.contains("文件信息")
    {
        return ReceptionFailure::SizeOrVersion;
    }
    if text.contains("占用")
        || text.contains("拒绝访问")
        || text.contains("权限")
        || text.contains("正在使用")
        || text.contains("另一个程序")
        || text.contains("另一程序")
        || text.contains("删不掉")
        || text.contains("无法删除")
    {
        return ReceptionFailure::BusyOrPermission;
    }
    if text.contains("磁盘")
        || text.contains("空间不足")
        || text.contains("没有足够的空间")
        || text.contains("没能写入")
        || text.contains("没能保存")
        || text.contains("写到磁盘")
        || text.contains("没能记下")
        || text.contains("没能准备")
        || text.contains("没有准备好")
        || text.contains("没能作废")
    {
        return ReceptionFailure::DiskWrite;
    }
    if text.contains("服务器")
        || text.contains("网络")
        || text.contains("连接")
        || text.contains("超时")
        || text.contains("响应")
        || text.contains("请求")
        || text.contains("没有收到回答")
        || text.contains("读不懂")
        || text.contains("通道")
        || text.contains("读到")
        || text.contains("目录服务")
    {
        return ReceptionFailure::Network;
    }
    ReceptionFailure::Unknown
}

/// The shared receiver and its older shell have their own diagnostic copy.
/// Do not pass that raw copy through the hidden native entrance: every
/// failure is replaced by one safe, source-independent sentence that still
/// tells the user which kind of problem they are facing. The sentences never
/// contain paths, the hidden source or internal work ids. Screening is
/// idempotent so already-screened copy can be stored and drawn again.
pub(crate) fn reception_error(detail: String) -> String {
    let text = detail.trim();
    if RECEPTION_SAFE_COPIES.contains(&text) {
        return text.to_owned();
    }
    match classify_reception_failure(text) {
        ReceptionFailure::Reselect => RECEPTION_RESELECT_COPY.to_owned(),
        ReceptionFailure::Network => RECEPTION_NETWORK_ERROR.to_owned(),
        ReceptionFailure::BusyOrPermission => RECEPTION_BUSY_ERROR.to_owned(),
        ReceptionFailure::DiskWrite => RECEPTION_DISK_ERROR.to_owned(),
        ReceptionFailure::SizeOrVersion => RECEPTION_SIZE_ERROR.to_owned(),
        ReceptionFailure::Cleanup => RECEPTION_CLEANUP_ERROR.to_owned(),
        ReceptionFailure::Organize => RECEPTION_ORGANIZE_ERROR.to_owned(),
        ReceptionFailure::Folder => RECEPTION_FOLDER_ERROR.to_owned(),
        ReceptionFailure::CardBusy => RECEPTION_CARD_BUSY_ERROR.to_owned(),
        ReceptionFailure::Source => RECEPTION_SOURCE_ERROR.to_owned(),
        ReceptionFailure::Unknown => RECEPTION_NEUTRAL_ERROR.to_owned(),
    }
}

/// Only a failed transfer or a terminal card with a cleanup problem owns the
/// card's error copy and error colour. A pause is resumable state: even if a
/// legacy manifest left a diagnostic in its `error` slot, it must not turn
/// the paused card red. Diagnostics from failed workers can contain local
/// paths or catalogue ids, so they pass through `reception_error` before the
/// canvas ever sees them; a failed card with no detail still gets a safe
/// recovery sentence instead of silently losing its failure treatment. A
/// terminal card (`done` or `cancelled`) only carries an error when its
/// staging cleanup failed, so it always gets the coherent cleanup copy — the
/// card label and the sentence below it describe the same terminal state.
fn reception_task_problem(task: &TransferView) -> Option<String> {
    match task.status.as_str() {
        "failed" => Some(task.error.as_deref().map_or_else(
            || RECEPTION_NEUTRAL_ERROR.to_owned(),
            |detail| reception_error(detail.to_owned()),
        )),
        "done" | "cancelled" => task
            .error
            .as_deref()
            .map(|_| RECEPTION_CLEANUP_ERROR.to_owned()),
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

/// A wrapped paragraph bounded to `max_rows`, with an ellipsis when it does
/// not fit. Details that sit inside a fixed-height card use this instead of an
/// unbounded paragraph so a long title can never push the controls out.
fn paragraph_limited(
    painter: &egui::Painter,
    pos: Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
) -> f32 {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.wrap.max_rows = max_rows.max(1);
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let galley = painter.layout_job(job);
    let height = galley.size().y;
    painter.galley(pos, galley, color);
    height
}

/// A painted (self-drawn) focus ring, matching the widget family's 1.5 pt
/// bright copper outside stroke. Drawn only when the row owns keyboard focus.
fn paint_focus_ring(painter: &egui::Painter, rect: Rect, radius: f32) {
    painter.rect_stroke(
        rect.expand(2.0),
        radius + 2.0,
        Stroke::new(1.5, theme::COPPER_BRIGHT),
        StrokeKind::Outside,
    );
}

/// Keyboard activation for a focused self-drawn row. Pointer clicks still
/// arrive through `Response::clicked`; a focused row answers Enter and (by
/// default) Space like a button or checkbox.
fn row_keyboard_activated(ui: &Ui, response: &Response, enter_only: bool) -> bool {
    response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter)
                || (!enter_only && input.key_pressed(egui::Key::Space))
        })
}

/// When Tab moves focus to a row inside a scroll area, bring it into view.
/// Pointer focus is deliberately excluded so clicking a visible row never
/// makes the list jump.
fn keep_focus_visible(response: &Response) {
    if response.has_focus()
        && matches!(
            response.focused_via(),
            Some(egui::FocusDirection::Next | egui::FocusDirection::Previous)
        )
    {
        response.scroll_to_me(Some(egui::Align::Center));
    }
}

/// Vertical plan of the receiver inspection panel, relative to the panel's
/// top edge. Both the compact minimum-window layout and the regular layout
/// reserve one fixed line for the (single-line) error and a bounded block for
/// the footer, so the scrolling option list always ends above both: the list
/// can never paint over the coverage sentence or the action buttons.
#[derive(Clone, Copy, Debug, PartialEq)]
struct InspectionGeometry {
    compact: bool,
    title_font: f32,
    title_y: f32,
    summary_y: f32,
    heading_y: f32,
    options_top: f32,
    options_bottom: f32,
    error_y: f32,
    guard_y: f32,
    buttons_y: f32,
}

fn inspection_panel_top(bottom: f32) -> f32 {
    // The small-window panel starts directly below the page title so the
    // options and the fixed footer both fit at 720x500.
    if bottom < 700.0 {
        150.0
    } else {
        212.0
    }
}

fn inspection_geometry(compact: bool, panel_height: f32, title_h: f32) -> InspectionGeometry {
    if compact {
        let title_y = 12.0;
        let summary_y = title_y + title_h + 3.0;
        let heading_y = summary_y + 20.0;
        let options_top = heading_y + 22.0;
        let buttons_y = panel_height - 52.0;
        let guard_y = buttons_y - 38.0;
        // Two 11 pt lines: a safe recovery sentence can wrap twice at the
        // minimum window without ever reaching the coverage sentence below.
        let error_y = guard_y - 38.0;
        let options_bottom = error_y - 8.0;
        InspectionGeometry {
            compact,
            title_font: 22.0,
            title_y,
            summary_y,
            heading_y,
            options_top,
            options_bottom,
            error_y,
            guard_y,
            buttons_y,
        }
    } else {
        let title_y = 28.0;
        let summary_y = title_y + title_h + 5.0;
        let heading_y = summary_y + 40.0;
        let options_top = heading_y + 29.0;
        let buttons_y = panel_height - 60.0;
        let guard_y = buttons_y - 45.0;
        let error_y = guard_y - 40.0;
        let options_bottom = error_y - 10.0;
        InspectionGeometry {
            compact,
            title_font: 29.0,
            title_y,
            summary_y,
            heading_y,
            options_top,
            options_bottom,
            error_y,
            guard_y,
            buttons_y,
        }
    }
}

/// Width budget of a receiver task card. At the supported minimum window the
/// list column is only ~246 px wide; reserving the large percentage readout
/// beside the title used to leave roughly 80 px for the work title. In the
/// narrow layout the title takes the whole first line and the percentage
/// joins the size readout on the status line instead.
#[derive(Clone, Copy, Debug, PartialEq)]
struct InboxCardMetrics {
    narrow: bool,
    title_w: f32,
    detail_w: f32,
}

const INBOX_CARD_PERCENT_RESERVE: f32 = 60.0;

fn inbox_card_metrics(width: f32) -> InboxCardMetrics {
    let full_title_w = (width - 46.0 - 22.0).max(80.0);
    let wide_title_w = (width - 46.0 - 22.0 - INBOX_CARD_PERCENT_RESERVE - 8.0).max(120.0);
    let narrow = wide_title_w < 190.0;
    InboxCardMetrics {
        narrow,
        title_w: if narrow { full_title_w } else { wide_title_w },
        detail_w: (width - 44.0).max(80.0),
    }
}

/// The subtitle modal is a fixed 570x558 canvas, taller than a 720x500
/// window. Its canvas is placed in a vertical ScrollArea whose viewport is
/// capped to the height the window can actually show (frame padding and an
/// outer gap reserved on both sides). At 500 px this leaves enough room for
/// the header and lets the rhythm controls be reached by scrolling.
const SUBTITLE_MODAL_WIDTH: f32 = 570.0;
const SUBTITLE_MODAL_HEIGHT: f32 = 558.0;
const MODAL_INNER_MARGIN: f32 = 24.0;
const MODAL_SCREEN_GAP: f32 = 14.0;

pub(crate) fn subtitle_modal_viewport_height(screen_height: f32) -> f32 {
    let available = screen_height - 2.0 * (MODAL_INNER_MARGIN + MODAL_SCREEN_GAP);
    SUBTITLE_MODAL_HEIGHT.min(available.max(120.0))
}

/// Copy for the library's destructive action. The action deletes the whole
/// work folder permanently, including files that are not shown in the
/// library, and does not use the Recycle Bin. The entry point, confirmation
/// and outcome notice say the same thing in the same words.
const DELETE_WORK_TITLE: &str = "永久删除这部作品？";
const DELETE_WORK_WARNING: &str = "会永久删除整部作品文件夹（含音频、封面、字幕、随附资料，以及文件夹里没有显示在馆藏中的其他文件），不进回收站，无法恢复。其他作品不受影响。";
const DELETE_WORK_CONFIRM: &str = "永久删除";
const DELETE_WORK_CANCEL: &str = "取消";
const DELETE_WORK_DONE_NOTICE: &str = "作品文件夹已永久删除。";
const ROOT_WORK_DELETE_ACTION: &str = "根目录作品不可在这里删除";
const ROOT_WORK_DELETE_TOOLTIP: &str = "整个聆听文件夹本身也是一部作品，不能当成普通作品删除。请把作品放进单独的子文件夹，或在系统文件管理器中处理它。";

fn delete_work_label(busy: bool) -> &'static str {
    if busy {
        "正在删除…"
    } else {
        "永久删除…"
    }
}

fn normalised_folder_key(value: &str) -> String {
    let trimmed = value.trim().trim_end_matches(['\\', '/']);
    let unified = if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    };
    unified.replace('/', "\\").to_lowercase()
}

/// The library presents a folder that holds audio directly at the root as a
/// work whose directory is the listening root itself. The runtime refuses to
/// delete that folder as an ordinary work, so the page must not offer the
/// action (and must say why).
fn is_root_work(work_directory: &str, library_root: &str) -> bool {
    !library_root.trim().is_empty()
        && !work_directory.trim().is_empty()
        && normalised_folder_key(work_directory) == normalised_folder_key(library_root)
}

/// Copy for the two genuinely different "no works" states. A chosen folder
/// whose library is empty is not the same as never having chosen a folder;
/// the former shows its path and the rescan / change / Open Scores actions.
#[derive(Clone, Debug, PartialEq)]
struct EmptyLibraryCopy {
    title: &'static str,
    body: String,
    has_root: bool,
}

fn empty_library_copy(root: Option<&str>, root_error: Option<&str>) -> EmptyLibraryCopy {
    match root {
        Some(_) if root_error.is_some() => {
            let reason = root_error.unwrap_or_default().trim_end_matches(['。', '.']);
            EmptyLibraryCopy {
                title: "上次的文件夹现在打不开",
                body: format!("{reason}。重新扫描、更换文件夹，或先浏览开放古典都可以。"),
                has_root: true,
            }
        }
        Some(_) => EmptyLibraryCopy {
            title: "这里还没有作品",
            body: "里面还没有可播放的音频。放入音乐后重新扫描，或从开放古典下载。".into(),
            has_root: true,
        },
        None => EmptyLibraryCopy {
            title: "尚未选择文件夹",
            body: "选一个存音乐的文件夹，原文件不会被移动。".into(),
            has_root: false,
        },
    }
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
    if resp.has_focus() && !planning {
        paint_focus_ring(painter, row, 10.0);
    }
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
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            !planning,
            chosen,
            format!("{}，{}", option.label, extra),
        )
    });
    keep_focus_visible(&resp);
    !planning && (resp.clicked() || row_keyboard_activated(ui, &resp, false))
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

    fn has_copper_focus_ring(shape: &egui::Shape) -> bool {
        match shape {
            egui::Shape::Rect(rect) => {
                rect.stroke.color == theme::COPPER_BRIGHT && (rect.stroke.width - 1.5).abs() < 0.01
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(has_copper_focus_ring),
            _ => false,
        }
    }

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
            let layout = library_layout(rect, 96.0);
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
        assert!(
            library_layout(
                Rect::from_min_max(Pos2::ZERO, Pos2::new(720.0, 500.0)),
                96.0
            )
            .dense
        );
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
        for copy in RECEPTION_SAFE_COPIES {
            let lower = copy.to_ascii_lowercase();
            assert!(
                !lower.contains("asmr")
                    && !lower.contains("rj")
                    && !lower.contains("e:\\")
                    && !lower.contains("incoming")
                    && !lower.contains("parts")
                    && !lower.contains("manifest"),
                "a screened recovery sentence must not carry source, path or ids: {copy}"
            );
        }
        let actual_input_error = crate::backend::download::inspect_work(
            std::path::Path::new("."),
            "https://example.test/not-a-work",
        )
        .unwrap_err();
        let screened = reception_error(actual_input_error);
        assert!(
            RECEPTION_SAFE_COPIES.contains(&screened.as_str()),
            "every screened diagnostic must be one of the safe sentences: {screened}"
        );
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
            RECEPTION_RESELECT_COPY,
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
        assert_eq!(
            copy, RECEPTION_BUSY_ERROR,
            "a refused write names the occupancy/permission category, not a neutral retry"
        );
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
            Some(RECEPTION_BUSY_ERROR.to_owned()),
            "sharing the reselect prefix must not let a raw path bypass screening"
        );
        assert_eq!(
            reception_task_problem(&task("done", Some("作品已经入馆，但临时文件还没清干净。"))),
            Some(RECEPTION_CLEANUP_ERROR.to_owned()),
            "an entered work with leftover staging gets the coherent cleanup sentence"
        );
        assert_eq!(
            reception_task_problem(&task("cancelled", Some("收件已经取消，但暂存还没清干净。"))),
            Some(RECEPTION_CLEANUP_ERROR.to_owned()),
            "a cancelled card's cleanup warning stays visible and matches its label"
        );
    }

    #[test]
    fn reception_errors_are_classified_into_actionable_safe_copy() {
        let prefix = format!("{}{}", "R", "J");
        let cases: [(&str, &str); 9] = [
            (
                "文件和目录里记录的大小不再一致，请重新拖入作品后再收。",
                RECEPTION_SIZE_ERROR,
            ),
            (
                "这个文件的旧版本临时分段没能清干净（拒绝访问 E:\\music\\RJ01717220\\x）。关闭占用程序后再点「接着收」。",
                RECEPTION_BUSY_ERROR,
            ),
            (
                "没能写入收件临时文件：磁盘空间不足 E:\\music\\incoming\\x",
                RECEPTION_DISK_ERROR,
            ),
            (
                "没能读到 asmr.one 的公开目录（目录服务响应超时）。请检查网络后再拖一次。",
                RECEPTION_NETWORK_ERROR,
            ),
            (
                "收件已经取消，但没能清掉未收完的暂存：拒绝访问 E:\\music\\x。可以点「重试清理」。",
                RECEPTION_CLEANUP_ERROR,
            ),
            (RECEPTION_RESELECT_ERROR, RECEPTION_RESELECT_COPY),
            (
                "文件已经收齐，但还没整理好：没能写入作品标题（拒绝访问 E:\\music\\x）。已收下的文件仍在原处；点「再试一次」会接着整理，不会重新下载。",
                RECEPTION_ORGANIZE_ERROR,
            ),
            (
                "目录里目前没有可收的内容。",
                RECEPTION_NEUTRAL_ERROR,
            ),
            (
                "收件台还有记录。先等收件入馆，或在收件台取消、清理并用「知道了」关闭卡片，再更换聆听文件夹。",
                RECEPTION_CARD_BUSY_ERROR,
            ),
        ];
        for (raw, expected) in cases {
            let screened = reception_error(raw.to_owned());
            assert_eq!(screened, expected, "raw diagnostic: {raw}");
            let lower = screened.to_ascii_lowercase();
            assert!(
                !lower.contains(&prefix.to_ascii_lowercase())
                    && !lower.contains("asmr")
                    && !lower.contains("e:\\")
                    && !lower.contains("incoming")
                    && !lower.contains("manifest")
                    && !lower.contains("parts"),
                "screened copy leaked source, path or ids: {screened}"
            );
            assert!(
                RECEPTION_SAFE_COPIES.contains(&screened.as_str()),
                "every category maps to a shared safe sentence"
            );
            assert_eq!(
                reception_error(screened.clone()),
                screened,
                "screening is idempotent for stored, already-screened copy"
            );
        }
        for copy in RECEPTION_SAFE_COPIES {
            assert_eq!(reception_error(copy.to_owned()), copy);
        }
        let folder = reception_error("聆听文件夹现在打不开。".to_owned());
        assert_eq!(folder, RECEPTION_FOLDER_ERROR);
        let source = reception_error("这部作品的目录里没有可选音频。".to_owned());
        assert_eq!(source, RECEPTION_SOURCE_ERROR);
    }

    #[test]
    fn inspection_layout_never_overlaps_options_error_guard_or_buttons() {
        for (compact, panel_height, title_h) in [
            (true, 330.0, 30.0),
            (true, 330.0, 58.0),
            (false, 528.0, 40.0),
            (false, 528.0, 76.0),
        ] {
            let geo = inspection_geometry(compact, panel_height, title_h);
            assert!(geo.options_bottom > geo.options_top);
            assert!(
                geo.options_bottom - geo.options_top >= INBOX_OPTION_ROW_HEIGHT,
                "at least one complete option row must fit: {geo:?}"
            );
            assert!(geo.options_bottom <= geo.error_y - 8.0 + 0.01);
            assert!(
                geo.error_y + 32.0 <= geo.guard_y + 0.01,
                "two wrapped error lines must not reach the coverage sentence: {geo:?}"
            );
            assert!(geo.guard_y + 30.0 <= geo.buttons_y + 0.01);
            assert!(geo.buttons_y + 40.0 <= panel_height - 8.0);
            assert!(geo.options_top >= geo.heading_y + 22.0 - 0.01);
        }
        assert_eq!(inspection_panel_top(500.0), 150.0);
        assert_eq!(inspection_panel_top(760.0), 212.0);
    }

    #[test]
    fn inbox_cards_keep_long_titles_readable_and_wrap_problem_details() {
        let narrow = inbox_card_metrics(246.0);
        assert!(narrow.narrow);
        assert!(
            narrow.title_w >= 170.0,
            "the narrow card title must not collapse to ~80 px: {narrow:?}"
        );
        assert_eq!(narrow.detail_w, 202.0);
        let wide = inbox_card_metrics(430.0);
        assert!(!wide.narrow);
        assert!(wide.title_w >= 200.0);
        assert_eq!(wide.detail_w, 386.0);
        assert!(inbox_card_metrics(0.0).title_w >= 80.0);
    }

    #[test]
    fn subtitle_modal_viewport_scrolls_to_the_rhythm_controls_at_720x500() {
        let viewport_h = subtitle_modal_viewport_height(500.0);
        assert!(viewport_h < SUBTITLE_MODAL_HEIGHT);
        assert!(viewport_h >= 300.0);
        assert!(viewport_h + 2.0 * (MODAL_INNER_MARGIN + MODAL_SCREEN_GAP) <= 500.0);
        assert_eq!(subtitle_modal_viewport_height(900.0), SUBTITLE_MODAL_HEIGHT);

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |offset: f32| -> (Rect, Rect) {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0)));
            let mut seen = None;
            let output = ctx.run_ui(input, |ui| {
                let viewport = Rect::from_min_size(
                    Pos2::new(48.0, MODAL_INNER_MARGIN + MODAL_SCREEN_GAP),
                    Vec2::new(SUBTITLE_MODAL_WIDTH, viewport_h),
                );
                let mut body = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(viewport)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt("subtitle-modal-body-scroll-test")
                    .auto_shrink([false, false])
                    .max_height(viewport_h)
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .vertical_scroll_offset(offset)
                    .show(&mut body, |ui| {
                        let (canvas, _) = ui.allocate_exact_size(
                            Vec2::new(SUBTITLE_MODAL_WIDTH, SUBTITLE_MODAL_HEIGHT),
                            Sense::hover(),
                        );
                        // The rhythm nudges live at the bottom of the 558 px
                        // canvas, around y+464..y+532.
                        let rhythm = Rect::from_min_size(
                            Pos2::new(canvas.left(), canvas.top() + 464.0),
                            Vec2::new(240.0, 68.0),
                        );
                        let clip = ui.clip_rect();
                        ui.painter().rect_filled(rhythm, 8.0, theme::COPPER_BRIGHT);
                        seen = Some((rhythm, clip));
                    });
            });
            output.drop_without_applying_deltas();
            seen.expect("the subtitle canvas laid out")
        };
        let (rhythm_top, clip_top) = draw(0.0);
        assert!(
            !clip_top.contains_rect(rhythm_top),
            "the rhythm controls start below the visible 424 px body: {rhythm_top:?} vs {clip_top:?}"
        );
        let (rhythm_scrolled, clip_scrolled) = draw(SUBTITLE_MODAL_HEIGHT - viewport_h);
        assert!(
            clip_scrolled.contains_rect(rhythm_scrolled),
            "scrolling the modal body must reach the rhythm controls: {rhythm_scrolled:?} vs {clip_scrolled:?}"
        );
    }

    #[test]
    fn self_drawn_rows_paint_a_focus_ring_and_publish_widget_info() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let option = TransferOptionView {
            id: "opt-focus".into(),
            label: "无损".into(),
            format: "FLAC".into(),
            file_count: 2,
            total_bytes: 100,
            extras: TransferExtrasView {
                images: 0,
                subtitles: 0,
                documents: 0,
                total_bytes: 0,
                skipped_subtitles: Vec::new(),
            },
        };
        let viewport = Rect::from_min_size(Pos2::new(24.0, 32.0), Vec2::new(360.0, 90.0));
        let mut row_id: Option<egui::Id> = None;
        let run = |ctx: &egui::Context, row_id: &mut Option<egui::Id>, request: bool| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0)));
            input.focused = true;
            ctx.run_ui(input, |ui| {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(viewport)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt("focus-option-test")
                    .auto_shrink([false, false])
                    .show(&mut child, |ui| {
                        ui.set_width(viewport.width());
                        let id = ui.scope_id().with(("inbox-option", option.id.as_str()));
                        *row_id = Some(id);
                        if request {
                            // Requesting focus during the pass is what makes
                            // this frame a "gained focus" frame for egui.
                            ui.ctx().memory_mut(|memory| memory.request_focus(id));
                        }
                        let _ = inbox_option_row(ui, &option, true, true, false, viewport.width());
                    });
            })
        };
        let first = run(&ctx, &mut row_id, false);
        first.drop_without_applying_deltas();
        let id = row_id.expect("row id captured");
        let second = run(&ctx, &mut row_id, true);
        assert!(
            ctx.memory(|memory| memory.has_focus(id)),
            "the option row must be reachable by keyboard focus"
        );
        assert!(
            second
                .shapes
                .iter()
                .any(|clipped| has_copper_focus_ring(&clipped.shape)),
            "a focused self-drawn option row must paint the bright copper focus ring"
        );
        let info = second
            .platform_output
            .events
            .iter()
            .find_map(|event| match event {
                egui::output::OutputEvent::FocusGained(info) => Some(info),
                _ => None,
            });
        let info = info.expect("focusing the row must publish its widget info to assistive tech");
        assert_eq!(info.role, egui::Role::CheckBox);
        assert_eq!(info.selected, Some(true));
        assert!(
            info.label
                .as_deref()
                .is_some_and(|label| label.contains("无损")),
            "widget info names the option: {:?}",
            info.label
        );
        let final_output = run(&ctx, &mut row_id, false);
        final_output.drop_without_applying_deltas();
    }

    #[test]
    fn delete_copy_root_guard_and_empty_library_states_are_coherent() {
        assert!(DELETE_WORK_WARNING.contains("永久删除"));
        assert!(DELETE_WORK_WARNING.contains("不进回收站"));
        assert!(DELETE_WORK_WARNING.contains("没有显示在馆藏中的其他文件"));
        assert!(DELETE_WORK_WARNING.contains("其他作品不受影响"));
        assert_eq!(DELETE_WORK_CONFIRM, "永久删除");
        assert_eq!(delete_work_label(false), "永久删除…");
        assert_eq!(delete_work_label(true), "正在删除…");
        assert!(ROOT_WORK_DELETE_ACTION.contains("根目录"));
        assert!(ROOT_WORK_DELETE_TOOLTIP.contains("聆听文件夹"));
        assert!(ROOT_WORK_DELETE_TOOLTIP.contains("系统文件管理器"));

        assert!(is_root_work(r"E:\music", r"E:\music"));
        assert!(is_root_work(r"E:\music\", r"E:\music"));
        assert!(is_root_work(r"\\?\E:\Music", r"E:\music"));
        assert!(is_root_work("E:/MUSIC/", r"E:\music"));
        assert!(!is_root_work(r"E:\music\work-a", r"E:\music"));
        assert!(!is_root_work(r"E:\music", r""));
        assert!(!is_root_work(r"C:\music", r"E:\music"));

        let empty_root = empty_library_copy(Some(r"E:\music"), None);
        assert!(empty_root.has_root);
        assert_eq!(empty_root.title, "这里还没有作品");
        assert!(empty_root.body.contains("重新扫描"));
        assert!(empty_root.body.contains("开放古典"));
        assert_ne!(empty_root.title, "尚未选择文件夹");
        let never_chosen = empty_library_copy(None, None);
        assert!(!never_chosen.has_root);
        assert_eq!(never_chosen.title, "尚未选择文件夹");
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
            untouched.absorb_window_transfer(Screen::Tuner, true, true, &valid),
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
            inbox.absorb_ole_events(Screen::Tuner, true, true, &valid),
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
            // The first accepted payload sets inspect_pending. Further drops
            // are ignored while that inspection is in flight, so do not
            // overwrite it or surface a busy toast for silently ignored later
            // payloads from the same batch.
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
    pub prefs_glow_pending: Option<f32>,
    pub prefs_relief_pending: Option<f32>,
    pub prefs_sentence_pending: Option<(u32, u32, u32, u32)>,
    pub tuner_spatial_pending: Option<f32>,
    pub subtitle_open: bool,
    pub subtitle_notice: Option<String>,
    pub note_modal_error: Option<String>,
    pub delete_busy: bool,
    /// Work id requested by a cancelled card's "再收一次" action. The inbox
    /// consumes it on the next frame to re-inspect the same public work
    /// without putting an internal id into the visible address field.
    pub inbox_again: Option<String>,
    pub library_tx: Sender<LibraryMessage>,
    pub library_rx: Receiver<LibraryMessage>,
    pub art_page: usize,
    /// Set when the library opens or its selection is reset, so the work
    /// rail scrolls the selected row into view once instead of fighting the
    /// user's own scrolling on every frame.
    pub library_rail_reveal: bool,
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
            prefs_glow_pending: None,
            prefs_relief_pending: None,
            prefs_sentence_pending: None,
            tuner_spatial_pending: None,
            subtitle_open: false,
            subtitle_notice: None,
            note_modal_error: None,
            delete_busy: false,
            inbox_again: None,
            art_page: 0,
            library_rail_reveal: true,
        }
    }
    pub(crate) fn any_modal(&self) -> bool {
        self.subtitle_open
            || self.delete_candidate.is_some()
            || self.note_editing.is_some()
            || self.note_delete.is_some()
            || self.postcard.is_some()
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
                    app.notice(DELETE_WORK_DONE_NOTICE);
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
    if let Some(library) = app.snapshot.library.as_ref() {
        if is_root_work(&work.directory, &library.root) {
            // The runtime refuses to remove the listening root itself. Never
            // open a destructive confirmation for an action that cannot run.
            app.pages.delete_candidate = None;
            return;
        }
    }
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
            p.text(
                Pos2::new(x, y + 24.0),
                Align2::LEFT_TOP,
                DELETE_WORK_TITLE,
                theme::display(29.0),
                theme::PAPER,
            );
            let title = library_title(&work);
            let title_h = paragraph_limited(
                &p,
                Pos2::new(x, y + 68.0),
                &title,
                theme::ui(16.0),
                theme::COPPER_BRIGHT,
                w,
                2,
            );
            let body_y = y + 68.0 + title_h + 14.0;
            p.rect_filled(
                Rect::from_min_size(Pos2::new(x, body_y), Vec2::new(w, 68.0)),
                10.0,
                alpha(Color32::from_rgb(167, 84, 75), 0.12),
            );
            p.rect_stroke(
                Rect::from_min_size(Pos2::new(x, body_y), Vec2::new(w, 68.0)),
                10.0,
                Stroke::new(1.0, alpha(Color32::from_rgb(219, 132, 113), 0.24)),
                StrokeKind::Inside,
            );
            paragraph(
                &p,
                Pos2::new(x + 16.0, body_y + 12.0),
                DELETE_WORK_WARNING,
                theme::ui(12.0),
                Color32::from_rgb(238, 190, 174),
                w - 32.0,
            );
            let buttons_y = y + 234.0;
            let cancel =
                Rect::from_min_size(Pos2::new(x + w - 218.0, buttons_y), Vec2::new(88.0, 40.0));
            let erase =
                Rect::from_min_size(Pos2::new(x + w - 120.0, buttons_y), Vec2::new(120.0, 40.0));
            if widgets::button(
                ui,
                cancel,
                "delete-cancel",
                DELETE_WORK_CANCEL,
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
                "delete-confirm",
                DELETE_WORK_CONFIRM,
                ButtonKind::Danger,
                true,
            )
            .clicked()
            {
                confirm = true;
            }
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
        app.notice("正在永久删除作品文件夹…");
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
    let width = SUBTITLE_MODAL_WIDTH;
    let height = SUBTITLE_MODAL_HEIGHT;
    let viewport_height = subtitle_modal_viewport_height(ctx.content_rect().height());
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(33, 20, 27))
        .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.40)))
        .corner_radius(18.0)
        .inner_margin(MODAL_INNER_MARGIN as i8);
    let response = egui::Modal::new(egui::Id::new("muran-subtitle-shadowing"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 184))
        .show(ctx, |ui| {
            ui.set_width(width);
            // The 570x558 canvas is taller than the supported 720x500 window.
            // Give it a bounded viewport and let the whole modal body scroll
            // so the rhythm controls at the bottom are always reachable.
            // The scroll area must be a real child of the modal's own Ui:
            // an unregistered `new_child` lets the modal frame measure only
            // the empty cursor row while the body is painted outside it.
            egui::ScrollArea::vertical()
                .id_salt("subtitle-modal-body-scroll")
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .max_height(viewport_height)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    ui.set_width(width);
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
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
                        Rect::from_min_size(Pos2::new(x + w - 31.0, y), Vec2::new(31.0, 31.0));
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
                                let (text_rect, _) =
                                    ui.allocate_exact_size(galley.size(), Sense::hover());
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
                    let choose = Rect::from_min_size(
                        Pos2::new(x + w - 166.0, y + 203.0),
                        Vec2::new(166.0, 36.0),
                    );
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
                    let helper: String = if let Some(error) =
                        track.as_ref().and_then(|t| t.subtitle_error.clone())
                    {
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
                        if widgets::button(ui, r, *id, label, ButtonKind::Ghost, track.is_some())
                            .clicked()
                        {
                            match app.runtime.nudge_offset_changed(*delta) {
                                Ok(true) => {
                                    app.refresh();
                                    app.pages.subtitle_notice =
                                        Some(format!("对齐已调整 {label}。"));
                                }
                                Ok(false) => {}
                                Err(error) => app.pages.subtitle_notice = Some(error),
                            }
                        }
                    }
                    let reset =
                        Rect::from_min_size(Pos2::new(x + 408.0, y + 297.0), Vec2::new(88.0, 30.0));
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
                    let next =
                        Rect::from_min_size(Pos2::new(x + 95.0, y + 383.0), Vec2::new(88.0, 34.0));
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
                    let toggle = Rect::from_min_size(
                        Pos2::new(x + 191.0, y + 383.0),
                        Vec2::new(156.0, 34.0),
                    );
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
                    for (i, (label, value, unit, step, max, repeat_kind)) in
                        columns.iter().enumerate()
                    {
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
                        let minus = Rect::from_center_size(
                            Pos2::new(cx - 54.0, y + 509.0),
                            Vec2::new(24.0, 28.0),
                        );
                        let plus = Rect::from_center_size(
                            Pos2::new(cx + 54.0, y + 509.0),
                            Vec2::new(24.0, 28.0),
                        );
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

fn library_layout(rect: Rect, header_y: f32) -> LibraryLayout {
    let width = rect.width();
    let dense = width < 860.0 || rect.bottom() < 560.0;
    let base_root_y: f32 = if dense { 174.0 } else { 194.0 };
    let root_y = base_root_y.max(header_y + 46.0);
    let base_top: f32 = if dense { 210.0 } else { 232.0 };
    LibraryLayout {
        dense,
        top: base_top.max(root_y + 36.0),
        root_y,
        rail_w: if width < 860.0 {
            (width * 0.25).clamp(188.0, 230.0)
        } else {
            (width * 0.25).clamp(248.0, 304.0)
        },
        rail_gap: if width < 860.0 { 16.0 } else { 24.0 },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LibraryArtPage {
    tile: f32,
    stride: f32,
    start: usize,
    per_page: usize,
    pages: usize,
    page: usize,
}

/// One source of truth for the detail card's artwork strip. The same page
/// calculation is used to request the visible thumbnails *before* the work
/// rail asks for its own 160 px thumbnails, so the selected cover and the
/// artwork strip do not wait behind a screenful of small rail decodes.
fn library_art_page(
    info_w: f32,
    dense: bool,
    total: usize,
    requested_page: usize,
) -> LibraryArtPage {
    let tile = if dense { 32.0 } else { 42.0 };
    let stride = tile + if dense { 4.0 } else { 7.0 };
    let per_page = ((info_w - 72.0) / stride).floor().clamp(3.0, 8.0) as usize;
    let pages = total.div_ceil(per_page);
    let page = requested_page.min(pages.saturating_sub(1));
    LibraryArtPage {
        tile,
        stride,
        start: page * per_page,
        per_page,
        pages,
        page,
    }
}

impl MuranApp {
    pub(crate) fn scores(&mut self, ui: &mut Ui, rect: Rect, header_y: f32) {
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, header_y),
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
            Pos2::new(right - search_w, header_y + 7.0),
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

        // The left detail column (jacket, title, actions, provenance) is
        // taller than a 720x500 window for long titles. It lives in its own
        // vertical ScrollArea so the download/cancel button, the failure
        // sentence and the source links are always reachable.
        let hero_gap = if compact { 16.0 } else { 28.0 };
        let hero_rect = Rect::from_min_max(
            Pos2::new(left, top),
            Pos2::new((list_x - hero_gap).max(left + 1.0), bottom - 12.0),
        );
        let mut hero_child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(hero_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt(format!("scores-detail-scroll-{}", edition.id))
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(&mut hero_child, |ui| {
                let origin = ui.cursor().min;
                let painter = ui.painter().clone();
                let left = origin.x;
                let top = origin.y;
                // Keep the usual scrollbar lane free so long text never hides under it.
                let info_w = (info_w - 12.0).max(1.0);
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
                    let b =
                        Rect::from_min_size(Pos2::new(info_x, action_y), Vec2::new(action_w, 46.0));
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
                        (progress.bytes_done as f64 / progress.total_bytes as f64 * 100.0)
                            .clamp(0.0, 100.0)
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
                        let cancel = Rect::from_min_size(
                            Pos2::new(info_x, action_y + 65.0),
                            Vec2::new(116.0, 34.0),
                        );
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
                                && matches!(
                                    p.phase.as_str(),
                                    "downloading" | "finishing" | "cancelling"
                                )
                        })
                        .unwrap_or(false);
                    let label = if own_progress.as_ref().map(|p| p.phase.as_str()) == Some("failed")
                    {
                        "再试一次".to_owned()
                    } else {
                        format!("下载到馆藏  ·  {}", theme::fmt_bytes(edition.total_bytes))
                    };
                    let b =
                        Rect::from_min_size(Pos2::new(info_x, action_y), Vec2::new(action_w, 46.0));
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
                let meta_w = (hero_rect.width() - 12.0).max(120.0);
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
                let source_rect = Rect::from_min_size(
                    source_resp.min,
                    Vec2::new(source_resp.width() + 6.0, 20.0),
                );
                let sr = ui
                    .interact(
                        source_rect,
                        ui.scope_id().with("scores-source-link-click"),
                        Sense::click(),
                    )
                    .on_hover_text("在浏览器里打开来源页");
                if sr.has_focus() {
                    paint_focus_ring(&painter, source_rect, 4.0);
                }
                sr.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Link,
                        true,
                        format!("来源 {}，在浏览器里打开来源页", edition.source),
                    )
                });
                keep_focus_visible(&sr);
                if sr.clicked() || row_keyboard_activated(ui, &sr, true) {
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
                let license_rect =
                    Rect::from_min_size(license.min, Vec2::new(license.width() + 6.0, 20.0));
                let lr = ui
                    .interact(
                        license_rect,
                        ui.scope_id().with("scores-license-link"),
                        Sense::click(),
                    )
                    .on_hover_text("在浏览器里打开许可页");
                if lr.has_focus() {
                    paint_focus_ring(&painter, license_rect, 4.0);
                }
                lr.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Link,
                        true,
                        format!("许可 {}，在浏览器里打开许可页", edition.license),
                    )
                });
                keep_focus_visible(&lr);
                if lr.clicked() || row_keyboard_activated(ui, &lr, true) {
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
                // Nothing is silently dropped any more: the scroll area grows to fit
                // the transfer note and the recording stats.
                py += paragraph(
                    &painter,
                    Pos2::new(meta_x, py),
                    &edition.transfer_note_zh,
                    theme::ui(11.0),
                    alpha(theme::MUTED, 0.86),
                    meta_w,
                ) + 4.0;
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
                let content_height = (py + 28.0 - origin.y).max(cover_side + 4.0);
                ui.advance_cursor_after_rect(Rect::from_min_size(
                    origin,
                    Vec2::new(hero_rect.width(), content_height),
                ));
            });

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
            let back_rect =
                Rect::from_min_size(Pos2::new(list_x, top - 4.0), Vec2::new(150.0, 32.0));
            let back = ui
                .interact(
                    back_rect,
                    ui.scope_id().with("scores-browser-back"),
                    Sense::click(),
                )
                .on_hover_text(if series_filter.is_empty() {
                    "全部作曲家"
                } else {
                    "返回系列"
                });
            if back.has_focus() {
                paint_focus_ring(&painter, back_rect, 8.0);
            }
            back.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    if series_filter.is_empty() {
                        "返回全部作曲家"
                    } else {
                        "返回系列列表"
                    },
                )
            });
            keep_focus_visible(&back);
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
            if back.clicked() || row_keyboard_activated(ui, &back, false) {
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
                        if resp.has_focus() {
                            paint_focus_ring(ui.painter(), row, 9.0);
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
                        let en_label = composers
                            .iter()
                            .find(|x| x.1 == *zh)
                            .map(|x| x.0.as_str())
                            .unwrap_or("");
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                format!("作曲家 {zh}，{en_label}，{count} 项"),
                            )
                        });
                        keep_focus_visible(&resp);
                        if resp.clicked() || row_keyboard_activated(ui, &resp, false) {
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
                        if resp.has_focus() {
                            paint_focus_ring(ui.painter(), row, 9.0);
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
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                format!("系列 {zh}，{count} 项"),
                            )
                        });
                        keep_focus_visible(&resp);
                        if resp.clicked() || row_keyboard_activated(ui, &resp, false) {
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
                        if resp.has_focus() {
                            paint_focus_ring(ui.painter(), row, 9.0);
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
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                format!(
                                    "{}，{}，{}",
                                    item.title_zh, item.composer_zh, item.performer
                                ),
                            )
                        });
                        keep_focus_visible(&resp);
                        if resp.clicked() || row_keyboard_activated(ui, &resp, false) {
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
        let status = task.status.as_str();
        let assembling = status == "downloading" && task.phase == "finishing";
        let active = matches!(status, "downloading" | "pausing" | "paused" | "cancelling");
        let problem = reception_task_problem(task);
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
        let detail_w = (width - 44.0).max(80.0);
        let detail_color = if problem.is_some() && status != "downloading" {
            Color32::from_rgb(221, 155, 139)
        } else {
            theme::MUTED
        };
        // A failure or cleanup note is a full sentence, not a progress line:
        // wrap it in the card and grow the card so it can be read in place.
        // Ordinary progress stays on one line and gets a hover tooltip.
        let detail_galley = if problem.is_some() && status != "downloading" {
            let mut job = egui::text::LayoutJob::simple(
                detail.clone(),
                theme::ui(10.5),
                detail_color,
                detail_w,
            );
            job.wrap.break_anywhere = true;
            Some(ui.painter().layout_job(job))
        } else {
            None
        };
        let extra = detail_galley
            .as_ref()
            .map(|galley| (galley.size().y - 15.0).max(0.0))
            .unwrap_or(0.0);
        let card_h = 158.0 + extra;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, card_h), Sense::hover());
        let painter = ui.painter().clone();
        widgets::card(
            &painter,
            rect,
            Color32::from_rgba_unmultiplied(34, 21, 30, 220),
            13.0,
        );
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
        let metrics = inbox_card_metrics(width);
        if !metrics.narrow {
            let percent_galley = painter.layout_no_wrap(
                percent_text.clone(),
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
                percent_galley,
                theme::PAPER,
            );
        }
        let title = displayed_title(&task.title, &[&task.work_id, &task.folder_name]);
        widgets::clipped_text(
            &painter,
            Pos2::new(rect.left() + 46.0, rect.top() + 12.0),
            &title,
            theme::ui(15.0),
            theme::PAPER,
            metrics.title_w,
        );
        ui.interact(
            Rect::from_min_size(
                Pos2::new(rect.left() + 46.0, rect.top() + 10.0),
                Vec2::new(metrics.title_w, 22.0),
            ),
            ui.scope_id().with(("task-title", task.id.as_str())),
            Sense::hover(),
        )
        .on_hover_text(title.clone());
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
            "pausing" => "正在暂停…".into(),
            "paused" => "已暂停".into(),
            "failed" => "下载中断".into(),
            "cancelling" => "正在取消…".into(),
            // The terminal states only claim what is true: a card that still
            // owns a staging folder to clean must not say "no files kept".
            "cancelled" if problem.is_some() => "已取消 · 暂存待清理".into(),
            "cancelled" => "已取消，未保留文件".into(),
            "done" if problem.is_some() => "已存入馆藏 · 暂存待清理".into(),
            _ => "已存入馆藏".into(),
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
            if metrics.narrow {
                // The title takes the whole first row in the narrow layout;
                // the percentage joins the status row instead of squeezing
                // the title into ~80 px.
                format!("{pct}%")
            } else {
                format!(
                    "{} / {}",
                    theme::fmt_bytes(task.done_bytes),
                    theme::fmt_bytes(task.total_bytes)
                )
            },
            theme::ui(10.5),
            theme::MUTED,
        );
        let detail_y = rect.top() + 94.0;
        let detail_h = if let Some(galley) = &detail_galley {
            let h = galley.size().y;
            painter.galley(
                Pos2::new(rect.left() + 22.0, detail_y),
                galley.clone(),
                detail_color,
            );
            h
        } else {
            widgets::clipped_text(
                &painter,
                Pos2::new(rect.left() + 22.0, rect.top() + 96.0),
                &detail,
                theme::ui(10.5),
                detail_color,
                detail_w,
            );
            16.0
        };
        ui.interact(
            Rect::from_min_size(
                Pos2::new(rect.left() + 22.0, detail_y),
                Vec2::new(detail_w, detail_h.max(16.0)),
            ),
            ui.scope_id().with(("task-detail", task.id.as_str())),
            Sense::hover(),
        )
        .on_hover_text(detail.clone());
        // Actions are right-aligned in reading order, least destructive first.
        let button_y = rect.top() + 116.0 + extra;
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
                        "重试清理"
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
                        "重试清理"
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
                    // A real restart: forget the cancelled card and inspect
                    // the same public work address again. The address is
                    // carried internally so an internal work id never appears
                    // in the composer field.
                    match self.runtime.dismiss_transfer(&task.id) {
                        Ok(()) => {
                            self.pages.inbox_again = Some(task.work_id.clone());
                            ui.ctx().request_repaint();
                        }
                        Err(error) => self.error(reception_error(error)),
                    }
                }
            }
        }
        let _ = active;
        rect.height() + 10.0
    }

    pub(crate) fn inbox(&mut self, ui: &mut Ui, rect: Rect, header_y: f32) {
        let Some(mut inbox) = self.pages.inbox.take() else {
            return;
        };
        if let Some(work_id) = self.pages.inbox_again.take() {
            if inbox.inspection.is_none() && !inbox.inspecting && !inbox.planning {
                let runtime = self.runtime.clone();
                let tx = inbox.tx.clone();
                let ctx = ui.ctx().clone();
                inbox.input.clear();
                inbox.inspected_input = work_id.clone();
                inbox.inspection = None;
                inbox.chosen.clear();
                inbox.start_error = None;
                inbox.inspect_pending = false;
                inbox.inspecting = true;
                let _ = std::thread::Builder::new()
                    .name("muran-inspect".into())
                    .spawn(move || {
                        let result = runtime.inspect_transfer(&work_id);
                        let _ = tx.send(InboxMessage::Inspected(result));
                        ctx.request_repaint();
                    });
            }
        }
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, header_y),
            Align2::LEFT_TOP,
            "收件台",
            theme::display(32.0),
            theme::PAPER,
        );
        if let Some(inspection) = inbox.inspection.clone() {
            self.inbox_inspection(ui, rect, &mut inbox, &inspection, header_y);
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
        // The privacy line and the failure sentence are stacked from the
        // bottom of the composer, so a wrapped error can never paint over the
        // privacy promise or the primary button above it.
        let privacy_galley = painter.layout(
            "匿名访客只留内存；仅读取公开目录，整部核对后下载。".to_owned(),
            theme::ui(11.0),
            theme::MUTED,
            cw,
        );
        let error_galley = inbox.start_error.as_ref().map(|error| {
            painter.layout(
                reception_error(error.clone()),
                theme::ui(11.0),
                Color32::from_rgb(237, 157, 138),
                cw,
            )
        });
        let mut bottom_y = composer.bottom() - 12.0;
        if let Some(galley) = error_galley {
            bottom_y -= galley.size().y;
            painter.galley(
                Pos2::new(cx, bottom_y),
                galley,
                Color32::from_rgb(237, 157, 138),
            );
            bottom_y -= 8.0;
        }
        if self.snapshot.root.is_some() {
            bottom_y -= privacy_galley.size().y;
            painter.galley(Pos2::new(cx, bottom_y), privacy_galley, theme::MUTED);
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
        header_y: f32,
    ) {
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        // Escape returns to the editable composer, exactly like the visible
        // "返回修改" button. It is ignored while a plan is being prepared.
        let mut leave = !inbox.planning
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let panel_top = inspection_panel_top(bottom).max(header_y + 50.0);
        let compact = panel_top < 200.0;
        let panel = Rect::from_min_max(
            Pos2::new(48.0, panel_top),
            Pos2::new(w - 48.0, bottom - 20.0),
        );
        widgets::card(
            &painter,
            panel,
            Color32::from_rgba_unmultiplied(32, 19, 28, 238),
            16.0,
        );
        let inset = if compact { 20.0 } else { 28.0 };
        let x = panel.left() + inset;
        let inner_w = panel.width() - inset * 2.0;
        let title = displayed_title(
            &inspection.title,
            &[&inspection.work_id, &inspection.suggested_folder],
        );
        let title_y = if compact { 12.0 } else { 28.0 };
        let title_h = paragraph_limited(
            &painter,
            Pos2::new(x, panel.top() + title_y),
            &title,
            theme::display(if compact { 22.0 } else { 29.0 }),
            theme::PAPER,
            inner_w - 70.0,
            2,
        );
        if title.chars().count() > 18 {
            ui.interact(
                Rect::from_min_size(
                    Pos2::new(x, panel.top() + title_y),
                    Vec2::new(inner_w - 70.0, title_h.max(1.0)),
                ),
                ui.scope_id().with("inbox-inspection-title"),
                Sense::hover(),
            )
            .on_hover_text(title.clone());
        }
        // The geometry reserves a capped two-row title, one fixed line for
        // the error, a bounded footer block and the action row. The option
        // list is laid out strictly between heading and footer, so it can
        // never paint over the coverage sentence or the buttons.
        let geo = inspection_geometry(compact, panel.height(), title_h);
        let summary = inspection_summary(inspection);
        widgets::clipped_text(
            &painter,
            Pos2::new(x, panel.top() + geo.summary_y),
            &summary,
            theme::ui(10.5),
            theme::MUTED,
            if compact { inner_w - 130.0 } else { inner_w },
        );
        let divider_y = panel.top() + geo.summary_y + if compact { 10.0 } else { 26.0 };
        widgets::divider(&painter, divider_y, x, x + inner_w);
        let heading_y = panel.top() + geo.heading_y;
        painter.text(
            Pos2::new(x, heading_y),
            Align2::LEFT_TOP,
            "选择要下载的音频（可多选）",
            theme::ui(if compact { 12.0 } else { 13.0 }),
            theme::PAPER,
        );
        let all_chosen = !inspection.options.is_empty()
            && inspection
                .options
                .iter()
                .all(|option| option_is_chosen(&inbox.chosen, &option.id));
        let all_rect = Rect::from_min_size(
            Pos2::new(
                x + inner_w - 122.0,
                heading_y - if compact { 7.0 } else { 5.0 },
            ),
            Vec2::new(122.0, if compact { 26.0 } else { 28.0 }),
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
        let buttons_y = panel.top() + geo.buttons_y;
        let guard_y = panel.top() + geo.guard_y;
        let opt_area = Rect::from_min_max(
            Pos2::new(x, panel.top() + geo.options_top),
            Pos2::new(x + inner_w, panel.top() + geo.options_bottom),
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
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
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
            let screened = reception_error(error.clone());
            let error_y = panel.top() + geo.error_y;
            paragraph_limited(
                &painter,
                Pos2::new(x, error_y),
                &screened,
                theme::ui(11.0),
                Color32::from_rgb(237, 157, 138),
                inner_w,
                2,
            );
            let error_id = ui.scope_id().with("inbox-inspection-error");
            ui.interact(
                Rect::from_min_size(Pos2::new(x, error_y), Vec2::new(inner_w, 34.0)),
                error_id,
                Sense::hover(),
            )
            .on_hover_text(screened);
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
            leave = true;
        }
        if leave {
            inbox.inspection = None;
            inbox.start_error = None;
            inbox.input = inbox.inspected_input.clone();
        }
        if inbox.planning {
            ui.ctx().request_repaint_after(Duration::from_millis(70));
        }
    }
    pub(crate) fn library(&mut self, ui: &mut Ui, rect: Rect, header_y: f32) {
        #[cfg(debug_assertions)]
        let _page_probe = LibraryPageProbe::start();
        #[cfg(debug_assertions)]
        let stage_started = Instant::now();
        #[cfg(debug_assertions)]
        macro_rules! library_stage {
            ($label:expr) => {
                if std::env::var_os("MURAN_NATIVE_LIBRARY_TRACE").is_some() {
                    eprintln!(
                        "[library-stage] {} {:.2}",
                        $label,
                        stage_started.elapsed().as_secs_f64() * 1000.0
                    );
                }
            };
        }
        let painter = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let layout = library_layout(rect, header_y);
        let dense = layout.dense;
        let left = 48.0;
        let right = w - 48.0;
        painter.text(
            Pos2::new(left, header_y),
            Align2::LEFT_TOP,
            "馆藏",
            theme::display(32.0),
            theme::PAPER,
        );
        // An empty library view (or none at all) is shown through the same
        // root-aware empty state below. This also keeps the detail rail from
        // ever indexing into an empty work list.
        let library = self
            .snapshot
            .library
            .clone()
            .filter(|library| !library.works.is_empty());
        let Some(library) = library else {
            let root = self.snapshot.root.clone();
            let root_error = self.root_open_error();
            let copy = empty_library_copy(root.as_deref(), root_error.as_deref());
            let panel = Rect::from_min_max(Pos2::new(left, 220.0), Pos2::new(right, bottom - 22.0));
            widgets::card(
                &painter,
                panel,
                Color32::from_rgba_unmultiplied(31, 18, 26, 170),
                16.0,
            );
            let c = Pos2::new(panel.center().x, panel.top() + 58.0);
            painter.circle_stroke(c, 34.0, Stroke::new(1.0, alpha(theme::COPPER, 0.45)));
            widgets::draw_icon(&painter, "folder", c, 24.0, theme::COPPER_BRIGHT);
            painter.text(
                Pos2::new(c.x, panel.top() + 112.0),
                Align2::CENTER_CENTER,
                copy.title,
                theme::display(26.0),
                theme::PAPER,
            );
            if let Some(root) = root.as_deref() {
                let path_w = (panel.width() - 80.0).max(160.0);
                let path_x = panel.center().x - path_w * 0.5;
                let path_y = panel.top() + 134.0;
                widgets::clipped_text(
                    &painter,
                    Pos2::new(path_x, path_y),
                    &format!("文件夹   {root}"),
                    theme::ui(10.5),
                    theme::MUTED,
                    path_w,
                );
                let path_id = ui.scope_id().with("library-empty-root-path");
                ui.interact(
                    Rect::from_min_size(Pos2::new(path_x, path_y - 2.0), Vec2::new(path_w, 20.0)),
                    path_id,
                    Sense::hover(),
                )
                .on_hover_text(root.to_owned());
                let body = painter.layout(
                    copy.body.clone(),
                    theme::ui(12.0),
                    theme::MUTED,
                    (panel.width() - 120.0).max(160.0),
                );
                painter.galley(
                    Pos2::new(panel.center().x - body.size().x * 0.5, panel.top() + 156.0),
                    body,
                    theme::MUTED,
                );
                let button_y = panel.top() + 196.0;
                let sizes = [
                    (112.0, "重新扫描"),
                    (128.0, "更换文件夹…"),
                    (124.0, "看看开放古典"),
                ];
                let gap = 8.0;
                let total: f32 = sizes.iter().map(|(w, _)| *w).sum::<f32>() + gap * 2.0;
                let mut bx = panel.center().x - total * 0.5;
                let rescan =
                    Rect::from_min_size(Pos2::new(bx, button_y), Vec2::new(sizes[0].0, 38.0));
                bx += sizes[0].0 + gap;
                let change =
                    Rect::from_min_size(Pos2::new(bx, button_y), Vec2::new(sizes[1].0, 38.0));
                bx += sizes[1].0 + gap;
                let scores =
                    Rect::from_min_size(Pos2::new(bx, button_y), Vec2::new(sizes[2].0, 38.0));
                if widgets::button(
                    ui,
                    rescan,
                    "library-empty-rescan",
                    "重新扫描",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    match self.runtime.rescan() {
                        Ok(snapshot) => {
                            let still_empty = snapshot.library.is_none() && snapshot.root.is_some();
                            self.snapshot = snapshot;
                            self.pages.expanded_work = None;
                            self.pages.art_page = 0;
                            if still_empty {
                                self.notice("重新扫描完成，这里还没有可播放的音频。");
                            } else {
                                self.notice("已重新扫描。");
                            }
                        }
                        Err(error) if error == crate::backend::library::NO_AUDIO_MESSAGE => {
                            self.notice("重新扫描完成，这里还没有可播放的音频。");
                        }
                        Err(error) => self.error(error),
                    }
                }
                if widgets::button(
                    ui,
                    change,
                    "library-empty-change-root",
                    "更换文件夹…",
                    ButtonKind::Ghost,
                    true,
                )
                .clicked()
                {
                    match self.runtime.choose_folder() {
                        Ok(snapshot) => {
                            let notice = folder_change_notice(Some(root), snapshot.root.as_deref());
                            self.snapshot = snapshot;
                            self.pages.expanded_work = None;
                            self.pages.art_page = 0;
                            self.notice(notice);
                        }
                        Err(error) => self.error(error),
                    }
                }
                if widgets::button(
                    ui,
                    scores,
                    "library-empty-scores",
                    "看看开放古典",
                    ButtonKind::Soft,
                    true,
                )
                .clicked()
                {
                    self.screen = Screen::Scores;
                }
            } else {
                painter.text(
                    Pos2::new(c.x, panel.top() + 132.0),
                    Align2::CENTER_CENTER,
                    copy.body.as_str(),
                    theme::ui(12.5),
                    theme::MUTED,
                );
                let b = Rect::from_center_size(
                    Pos2::new(c.x, panel.top() + 196.0),
                    Vec2::new(210.0, 42.0),
                );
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
            }
            return;
        };
        #[cfg(debug_assertions)]
        library_stage!("clone");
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
        let header_controls_y = header_y + 7.0;
        let rescan = Rect::from_min_size(
            Pos2::new(right - 118.0, header_controls_y),
            Vec2::new(118.0, 37.0),
        );
        let change = Rect::from_min_size(
            Pos2::new(rescan.left() - 132.0, header_controls_y),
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
        #[cfg(debug_assertions)]
        library_stage!("buttons");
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
            self.pages.library_rail_reveal = true;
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
        // The detail cover and artwork strip are the slowest-to-miss pixels
        // on this page. Request them before the rail queues a screenful of
        // smaller 160 px thumbnails; the art store's priority queue keeps
        // them ahead even when a selection changes while decodes are running.
        {
            let detail_pad = if dense { 14.0 } else { 22.0 };
            let side = if dense { 112.0 } else { 148.0 };
            let info_w =
                (detail.width() - detail_pad * 2.0 - side - if dense { 16.0 } else { 26.0 })
                    .max(1.0);
            if let Some(work) = library.works.iter().find(|work| work.id == selected_id) {
                let cover_path = work.selected_art.as_ref().or_else(|| work.artworks.first());
                if let Some(path) = cover_path {
                    self.art.thumb_async_priority(ui.ctx(), path, 384);
                }
                if !work.artworks.is_empty() {
                    let art_page =
                        library_art_page(info_w, dense, work.artworks.len(), self.pages.art_page);
                    for path in work
                        .artworks
                        .iter()
                        .skip(art_page.start)
                        .take(art_page.per_page)
                    {
                        self.art.thumb_async_priority(ui.ctx(), path, 128);
                    }
                }
            }
        }
        painter.text(
            Pos2::new(left, top),
            Align2::LEFT_TOP,
            format!("{} 部作品  ·  {} 条声音", library.works.len(), tracks),
            theme::ui(10.5),
            theme::COPPER,
        );
        let rail_top = top + 25.0;
        #[cfg(debug_assertions)]
        library_stage!("rail-enter");
        let rail_area = Rect::from_min_max(Pos2::new(left, rail_top), rail.max);
        let mut reveal_pending = self.pages.library_rail_reveal;
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rail_area)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt("library-work-scroll")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(&mut child, |ui| {
                let painter = ui.painter().clone();
                ui.set_width(rail_w);
                for work in &library.works {
                    let (row, _) = ui.allocate_exact_size(Vec2::new(rail_w, 86.0), Sense::hover());
                    let selected = work.id == selected_id;
                    if selected && reveal_pending {
                        if ui.clip_rect().contains_rect(row) {
                            reveal_pending = false;
                        } else {
                            ui.scroll_to_rect(row, Some(egui::Align::Center));
                        }
                    }
                    if !ui.is_rect_visible(row) {
                        ui.add_space(8.0);
                        continue;
                    }
                    let resp = ui
                        .interact(
                            row,
                            ui.scope_id().with(("library-work", work.id.as_str())),
                            Sense::click(),
                        )
                        .on_hover_text(library_title(work));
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
                    if resp.has_focus() {
                        paint_focus_ring(&painter, row, 12.0);
                    }
                    let thumb = Rect::from_min_size(
                        Pos2::new(row.left() + 10.0, row.top() + 10.0),
                        Vec2::splat(66.0),
                    );
                    let art = work.selected_art.as_ref().or_else(|| work.artworks.first());
                    if let Some(path) = art {
                        let tex = if ui.is_rect_visible(thumb) {
                            self.art.thumb_async(ui.ctx(), path, 160)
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
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            selected,
                            format!(
                                "{}，{} 轨，{} 张画片",
                                library_title(work),
                                work.tracks.len(),
                                work.artworks.len()
                            ),
                        )
                    });
                    keep_focus_visible(&resp);
                    if resp.clicked() || row_keyboard_activated(ui, &resp, false) {
                        self.pages.expanded_work = Some(work.id.clone());
                        self.pages.art_page = 0;
                    }
                    ui.add_space(8.0);
                }
            });
        self.pages.library_rail_reveal = reveal_pending;
        #[cfg(debug_assertions)]
        library_stage!("rail");
        let Some(work) = library.works.iter().find(|w| w.id == selected_id) else {
            return;
        };
        #[cfg(debug_assertions)]
        library_stage!("selected-work");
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
                self.art.thumb_async(ui.ctx(), path, 384)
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
        #[cfg(debug_assertions)]
        library_stage!("cover");
        let info_right = detail.right() - detail_pad;
        let info_w = (info_right - info_x).max(1.0);
        let mut y = detail.top() + detail_pad;
        let title = library_title(work);
        let title_h = paragraph_limited(
            &painter,
            Pos2::new(info_x, y),
            &title,
            theme::display(if dense { 22.0 } else { 29.0 }),
            theme::PAPER,
            info_w,
            2,
        );
        if title.chars().count() > 22 {
            let title_id = ui
                .scope_id()
                .with(("library-detail-title", work.id.as_str()));
            ui.interact(
                Rect::from_min_size(Pos2::new(info_x, y), Vec2::new(info_w, title_h.max(1.0))),
                title_id,
                Sense::hover(),
            )
            .on_hover_text(title.clone());
        }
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
            let art_page =
                library_art_page(info_w, dense, work.artworks.len(), self.pages.art_page);
            if art_page.page != self.pages.art_page {
                self.pages.art_page = art_page.page;
            }
            for (offset, path) in work
                .artworks
                .iter()
                .enumerate()
                .skip(art_page.start)
                .take(art_page.per_page)
            {
                let r = Rect::from_min_size(
                    Pos2::new(
                        info_x + (offset - art_page.start) as f32 * art_page.stride,
                        art_top,
                    ),
                    Vec2::splat(art_page.tile),
                );
                let resp = ui
                    .interact(
                        r,
                        ui.scope_id().with(("library-art", path.as_str())),
                        Sense::click(),
                    )
                    .on_hover_text("设为封面");
                let tex = if ui.is_rect_visible(r) {
                    self.art.thumb_async(ui.ctx(), path, 128)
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
                if resp.has_focus() {
                    paint_focus_ring(&painter, r.expand(2.0), 7.0);
                }
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::Button,
                        true,
                        chosen,
                        format!("画片 {} / {}，设为封面", offset + 1, work.artworks.len()),
                    )
                });
                keep_focus_visible(&resp);
                if (resp.clicked() || row_keyboard_activated(ui, &resp, false)) && !chosen {
                    match self.runtime.select_art(&work.id, path) {
                        Ok(snapshot) => {
                            self.snapshot = snapshot;
                            self.notice("封面已更换。");
                        }
                        Err(error) => self.error(error),
                    }
                }
            }
            y += art_page.stride;
            if art_page.pages > 1 {
                let by = art_top - 3.0;
                let prev =
                    Rect::from_min_size(Pos2::new(info_right - 66.0, by), Vec2::new(29.0, 30.0));
                if widgets::button(
                    ui,
                    prev,
                    "library-art-prev",
                    "‹",
                    ButtonKind::Ghost,
                    art_page.page > 0,
                )
                .clicked()
                {
                    self.pages.art_page = art_page.page.saturating_sub(1);
                }
                painter.text(
                    Pos2::new(info_right - 35.0, by + 15.0),
                    Align2::CENTER_CENTER,
                    format!("{}/{}", art_page.page + 1, art_page.pages),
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
                    art_page.page + 1 < art_page.pages,
                )
                .clicked()
                {
                    self.pages.art_page = art_page.page + 1;
                }
            }
        }
        let divider_y = (cover.bottom() + if dense { 9.0 } else { 11.0 }).max(y + 3.0);
        #[cfg(debug_assertions)]
        library_stage!("info-art");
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
                // egui's default 64 px minimum is taller than this short list
                // at 720x500; without this the painted rows leak past the
                // detail card into the action bar below.
                .min_scrolled_height(0.0)
                .show(&mut track_child, |ui| {
                    let painter = ui.painter().clone();
                    ui.set_width(list_rect.width());
                    for (i, track) in work.tracks.iter().enumerate() {
                        let (row, _) = ui.allocate_exact_size(
                            Vec2::new(list_rect.width(), 37.0),
                            Sense::hover(),
                        );
                        if !ui.is_rect_visible(row) {
                            ui.add_space(2.0);
                            continue;
                        }
                        let resp = ui
                            .interact(
                                row,
                                ui.scope_id().with(("library-track", track.id.as_str())),
                                Sense::click(),
                            )
                            .on_hover_text(track.title.clone());
                        let active = self.snapshot.playback.track_id.as_deref()
                            == Some(track.id.as_str())
                            && self.snapshot.playback.work_id.as_deref() == Some(work.id.as_str());
                        if active {
                            painter.rect_filled(row, 8.0, alpha(theme::COPPER, 0.10));
                        } else if resp.hovered() {
                            painter.rect_filled(row, 8.0, alpha(theme::PAPER, 0.055));
                        }
                        if resp.has_focus() {
                            paint_focus_ring(&painter, row, 8.0);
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
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                active,
                                format!(
                                    "{:02} {}，{}",
                                    i + 1,
                                    track.title,
                                    if active {
                                        if self.snapshot.playback.playing {
                                            "正在听"
                                        } else {
                                            "停在这里"
                                        }
                                    } else if track.played {
                                        "听过"
                                    } else {
                                        "未播放"
                                    }
                                ),
                            )
                        });
                        keep_focus_visible(&resp);
                        if resp.clicked() || row_keyboard_activated(ui, &resp, false) {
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
        } else {
            // Never drop the track list silently: at the minimum window a
            // long title can leave too little room, so say so instead.
            paragraph(
                &painter,
                Pos2::new(detail.left() + detail_pad, list_top + 2.0),
                "窗口较矮，曲目暂未显示。放大窗口后即可查看。",
                theme::ui(11.0),
                theme::MUTED,
                (detail.width() - detail_pad * 2.0).max(120.0),
            );
        }
        #[cfg(debug_assertions)]
        library_stage!("details-and-tracks");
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
        if is_root_work(&work.directory, &library.root) {
            // The listening root itself cannot be deleted as an ordinary
            // work. Do not offer an action that is guaranteed to fail.
            let hint_w = 236.0;
            let hint_x = detail.right() - detail_pad - hint_w;
            widgets::clipped_text(
                &painter,
                Pos2::new(hint_x, action_top + 9.0),
                ROOT_WORK_DELETE_ACTION,
                theme::ui(10.5),
                theme::MUTED,
                hint_w,
            );
            let hint_id = ui.scope_id().with("library-delete-root-hint");
            ui.interact(
                Rect::from_min_size(Pos2::new(hint_x, action_top), Vec2::new(hint_w, 30.0)),
                hint_id,
                Sense::hover(),
            )
            .on_hover_text(ROOT_WORK_DELETE_TOOLTIP);
        } else {
            let delete_b = Rect::from_min_size(
                Pos2::new(detail.right() - detail_pad - 110.0, action_top),
                Vec2::new(110.0, 30.0),
            );
            let del_label = delete_work_label(self.pages.delete_busy);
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
        #[cfg(debug_assertions)]
        library_stage!("end");
    }
    pub(crate) fn preferences(&mut self, ui: &mut Ui, rect: Rect, header_y: f32) {
        let outer = ui.painter().clone();
        let (w, bottom) = (rect.width(), rect.bottom());
        let left = 48.0;
        let right = w - 48.0;
        let usable = right - left;
        outer.text(
            Pos2::new(left, header_y),
            Align2::LEFT_TOP,
            "设置",
            theme::display(32.0),
            theme::PAPER,
        );
        let shortcuts_button = Rect::from_min_size(
            Pos2::new(right - 112.0, header_y - 2.0),
            Vec2::new(112.0, 36.0),
        );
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
                if widgets::toggle_labeled(
                    ui,
                    glow_toggle,
                    "pref-glow-toggle",
                    prefs.glow_enabled,
                    true,
                    "随声微光",
                    "",
                )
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
                let (glow_resp, glow_next) = widgets::slider_labeled(
                    ui,
                    glow_slider,
                    "pref-glow-slider",
                    displayed_glow,
                    0.0,
                    1.0,
                    prefs.glow_enabled,
                    theme::COPPER,
                    "随声微光亮度",
                    "先打开随声微光",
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
                    "引力透镜 · 画片光场",
                    theme::display(22.0),
                    theme::PAPER,
                );
                p.text(
                    Pos2::new(x + 18.0, relief_y + 46.0),
                    Align2::LEFT_TOP,
                    "指针附近会弯折画片、浮起暖光，移动鼠标即可看到。",
                    theme::ui(11.5),
                    theme::MUTED,
                );
                let relief_toggle = Rect::from_center_size(
                    Pos2::new(relief_card.right() - 39.0, relief_y + 28.0),
                    Vec2::new(44.0, 30.0),
                );
                if widgets::toggle_labeled(
                    ui,
                    relief_toggle,
                    "pref-relief-toggle",
                    prefs.relief_enabled,
                    true,
                    "引力透镜 · 画片光场",
                    "",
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
                let (relief_resp, relief_next) = widgets::slider_labeled(
                    ui,
                    relief_slider,
                    "pref-relief-slider",
                    displayed_depth,
                    0.0,
                    100.0,
                    prefs.relief_enabled,
                    theme::COPPER,
                    "引力透镜深度",
                    "先打开引力透镜 · 画片光场",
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
                if widgets::toggle_labeled(
                    ui,
                    auto_toggle,
                    "pref-auto-toggle",
                    prefs.auto_organize,
                    true,
                    "自动整理",
                    "",
                )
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
                    let (response, next) = widgets::slider_labeled(
                        ui,
                        slider_r,
                        ("pref-rhythm-slider", i),
                        value,
                        *min,
                        *max,
                        true,
                        theme::COPPER,
                        label,
                        "",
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
                    ("本机", "馆藏与设置只存本机。"),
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
