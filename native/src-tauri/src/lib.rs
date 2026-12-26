mod audio;
mod classical;
mod download;
mod events;
mod identity;
mod library;
mod model;
mod moments;
mod organize;
mod prefs;
mod runtime;
mod subtitles;

use classical::{ClassicalCatalog, ClassicalManager, ClassicalProgress};
use download::{TransferInspection, TransferView};
use model::{DeleteOutcome, PlaybackView, Snapshot};
use runtime::Runtime;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, State, WindowEvent};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

impl events::AppEvents for AppHandle {
    fn playback_changed(&self, view: &model::PlaybackView) {
        let _ = self.emit("playback", view);
    }
    fn library_changed(&self, snapshot: model::Snapshot) {
        if let Err(error) = self.emit("library-changed", snapshot) {
            eprintln!("failed to announce refreshed library: {error}");
        }
    }
    fn classical_progress_changed(&self, progress: &ClassicalProgress) {
        let _ = self.emit("classical-progress", progress);
    }
    fn allow_artwork_root(&self, root: &std::path::Path) {
        let _ = self.asset_protocol_scope().allow_directory(root, true);
    }
}

const FLOATING_SIZE: (f64, f64) = (940.0, 252.0);
const SILL_SIZE: (f64, f64) = (390.0, 310.0);

#[cfg(windows)]
fn clear_overlay_region(overlay: &tauri::WebviewWindow) {
    use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;
    if let Ok(hwnd) = overlay.hwnd() {
        // A null region restores the full native window shape. SetWindowRgn
        // takes ownership only of a non-null region.
        unsafe {
            SetWindowRgn(hwnd.0 as *mut core::ffi::c_void, std::ptr::null_mut(), 1);
        }
    }
}

#[cfg(not(windows))]
fn clear_overlay_region(_overlay: &tauri::WebviewWindow) {}

fn position_floating(overlay: &tauri::WebviewWindow, main: &tauri::WebviewWindow) {
    if let Ok(Some(monitor)) = main.primary_monitor() {
        let scale = monitor.scale_factor();
        let width = (FLOATING_SIZE.0 * scale).round() as i32;
        let height = (FLOATING_SIZE.1 * scale).round() as i32;
        let x = monitor.position().x + (monitor.size().width as i32 - width) / 2;
        let y = monitor.position().y + monitor.size().height as i32
            - height
            - (92.0 * scale).round() as i32;
        let _ = overlay.set_position(tauri::PhysicalPosition::new(x, y.max(monitor.position().y)));
    }
}

fn position_sill(overlay: &tauri::WebviewWindow, main: &tauri::WebviewWindow) {
    let monitor = main
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| main.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let scale = monitor.scale_factor();
        let width = (SILL_SIZE.0 * scale).round() as i32;
        let height = (SILL_SIZE.1 * scale).round() as i32;
        let margin = (20.0 * scale).round() as i32;
        // Leave room for the taskbar even though Tauri exposes the full
        // monitor rectangle here. The card remains inside small work areas.
        let bottom = (68.0 * scale).round() as i32;
        let x = (monitor.position().x + monitor.size().width as i32 - width - margin)
            .max(monitor.position().x);
        let y = (monitor.position().y + monitor.size().height as i32 - height - bottom)
            .max(monitor.position().y);
        let _ = overlay.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

fn restore_main_window(app: &AppHandle) -> Result<(), String> {
    let runtime = app.state::<Runtime>();
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    if let Some(overlay) = app.get_webview_window("floating") {
        let _ = app.global_shortcut().unregister("ctrl+alt+b");
        let _ = overlay.set_ignore_cursor_events(true);
        overlay.hide().map_err(|error| error.to_string())?;
        clear_overlay_region(&overlay);
    }
    main.show().map_err(|error| error.to_string())?;
    if main.is_minimized().unwrap_or(false) {
        let _ = main.unminimize();
    }
    let _ = main.set_focus();
    runtime.set_window_mode("main")?;
    runtime.emit(app);
    Ok(())
}

fn window_floating(app: &AppHandle, enter: bool) -> Result<(), String> {
    if !enter {
        return restore_main_window(app);
    }
    let runtime = app.state::<Runtime>();
    if runtime.snapshot().library.is_none() {
        return Err("先选一个有音频的文件夹".into());
    }
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    let overlay = app
        .get_webview_window("floating")
        .ok_or_else(|| "悬浮字幕暂时不可用".to_string())?;
    let _ = overlay.set_title("幕间 · 悬浮字幕");
    clear_overlay_region(&overlay);
    let _ = overlay.set_size(LogicalSize::new(FLOATING_SIZE.0, FLOATING_SIZE.1));
    position_floating(&overlay, &main);
    overlay.show().map_err(|e| e.to_string())?;
    let _ = overlay.set_always_on_top(true);
    // The transparent native window is click-through until the frontend
    // reports the actual caption boxes for this frame.
    let _ = overlay.set_ignore_cursor_events(true);
    main.hide().map_err(|e| e.to_string())?;
    if let Err(error) = app.global_shortcut().register("ctrl+alt+b") {
        eprintln!("optional shortcut unavailable: {error}");
    }
    runtime.set_window_mode("floating")?;
    runtime.emit(app);
    Ok(())
}

fn window_sill(app: &AppHandle) -> Result<(), String> {
    let runtime = app.state::<Runtime>();
    if runtime.snapshot().library.is_none() {
        return Err("先选一个有音频的文件夹".into());
    }
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    let overlay = app
        .get_webview_window("floating")
        .ok_or_else(|| "窗台暂时不可用".to_string())?;
    let _ = overlay.set_title("幕间 · 窗台");
    clear_overlay_region(&overlay);
    let _ = overlay.set_size(LogicalSize::new(SILL_SIZE.0, SILL_SIZE.1));
    position_sill(&overlay, &main);
    let _ = overlay.set_always_on_top(true);
    overlay.show().map_err(|e| e.to_string())?;
    // Unlike the click-through caption overlay, the sill is a complete card
    // with hover controls. Restore the full rectangular hit region first.
    overlay
        .set_ignore_cursor_events(false)
        .map_err(|error| error.to_string())?;
    main.hide().map_err(|e| e.to_string())?;
    if let Err(error) = app.global_shortcut().register("ctrl+alt+b") {
        eprintln!("optional shortcut unavailable: {error}");
    }
    runtime.set_window_mode("sill")?;
    runtime.emit(app);
    Ok(())
}

fn hide_to_tray(app: &AppHandle) -> Result<(), String> {
    let runtime = app.state::<Runtime>();
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    if let Some(overlay) = app.get_webview_window("floating") {
        let _ = overlay.set_ignore_cursor_events(true);
        let _ = overlay.hide();
        clear_overlay_region(&overlay);
    }
    let _ = app.global_shortcut().unregister("ctrl+alt+b");
    main.hide().map_err(|error| error.to_string())?;
    runtime.set_window_mode("tray")?;
    runtime.emit(app);
    Ok(())
}

fn stop_and_exit(app: &AppHandle) {
    if let Some(runtime) = app.try_state::<Runtime>() {
        if let Err(error) = runtime.shutdown() {
            rfd::MessageDialog::new()
                .set_title("幕间 · 设置没有保存")
                .set_description(format!(
                    "{error}\n\n上一次成功保存的设置仍然保留。请检查磁盘空间或数据目录权限。"
                ))
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
    }
    app.exit(0);
}

#[tauri::command]
fn bootstrap(runtime: State<'_, Runtime>) -> Snapshot {
    runtime.snapshot()
}

#[tauri::command]
fn ready(app: AppHandle, runtime: State<'_, Runtime>) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    main.show().map_err(|e| e.to_string())?;
    let _ = main.set_focus();
    runtime.emit(&app);
    Ok(())
}

#[tauri::command]
fn choose_folder(app: AppHandle, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    if app.state::<ClassicalManager>().is_active() {
        return Err(
            "开放古典正在入馆。等这张唱片落座，或在开放古典唱片册让它停下，再更换聆听文件夹。"
                .into(),
        );
    }
    let snapshot = runtime.choose_folder()?;
    if let Some(root) = snapshot.library.as_ref().map(|l| l.root.clone()) {
        let _ = app.asset_protocol_scope().allow_directory(root, true);
    }
    runtime.emit(&app);
    Ok(snapshot)
}

#[tauri::command]
fn classical_catalog(runtime: State<'_, Runtime>) -> ClassicalCatalog {
    classical::catalog_view(runtime.classical_root().ok().as_deref())
}

#[tauri::command]
fn classical_progress(manager: State<'_, ClassicalManager>) -> Option<ClassicalProgress> {
    manager.progress()
}

#[tauri::command]
fn classical_start(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    manager: State<'_, ClassicalManager>,
    edition_id: String,
) -> Result<ClassicalProgress, String> {
    manager.start(app, runtime.clone_handle(), &edition_id)
}

#[tauri::command]
fn classical_cancel(
    app: AppHandle,
    manager: State<'_, ClassicalManager>,
    edition_id: String,
) -> Result<ClassicalProgress, String> {
    manager.cancel(&app, &edition_id)
}

#[tauri::command]
fn rescan(app: AppHandle, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    let snapshot = runtime.rescan()?;
    if let Some(root) = snapshot.library.as_ref().map(|l| l.root.clone()) {
        let _ = app.asset_protocol_scope().allow_directory(root, true);
    }
    runtime.emit(&app);
    Ok(snapshot)
}

#[tauri::command]
fn select_work(id: String, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.select_work(&id);
    runtime.emit(&app)
}

#[tauri::command]
fn select_track(id: String, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.select_track(&id);
    runtime.emit(&app)
}

#[tauri::command]
fn select_art(
    work_id: String,
    artwork: String,
    app: AppHandle,
    runtime: State<'_, Runtime>,
) -> Result<Snapshot, String> {
    let snapshot = runtime.select_art(&work_id, &artwork)?;
    runtime.emit(&app);
    Ok(snapshot)
}

#[tauri::command]
fn toggle_play(app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.toggle_play();
    runtime.emit(&app)
}

#[tauri::command]
fn step(delta: i32, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.step(delta);
    runtime.emit(&app)
}

#[tauri::command]
fn seek(position_ms: f64, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.seek(position_ms);
    runtime.emit(&app)
}

#[tauri::command]
fn set_volume(value: f32, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    runtime.set_volume(value);
    runtime.emit(&app)
}

#[tauri::command]
fn toggle_mute(app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    runtime.toggle_mute();
    runtime.emit(&app)
}

#[tauri::command]
fn set_tone(tone: String, app: AppHandle, runtime: State<'_, Runtime>) -> PlaybackView {
    let _ = runtime.set_tone(&tone);
    runtime.emit(&app)
}

#[tauri::command]
fn nudge_offset(delta_ms: f64, app: AppHandle, runtime: State<'_, Runtime>) -> Snapshot {
    let _ = runtime.nudge_offset(delta_ms);
    runtime.emit(&app);
    runtime.snapshot()
}

#[tauri::command]
fn reset_offset(app: AppHandle, runtime: State<'_, Runtime>) -> Snapshot {
    let _ = runtime.reset_offset();
    runtime.emit(&app);
    runtime.snapshot()
}

#[tauri::command]
fn choose_subtitle(app: AppHandle, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    if runtime.choose_subtitle()?.is_some() {
        runtime.emit(&app);
    }
    Ok(runtime.snapshot())
}

#[tauri::command]
fn toggle_sentence_loop(
    app: AppHandle,
    runtime: State<'_, Runtime>,
) -> Result<PlaybackView, String> {
    runtime.toggle_sentence_loop()?;
    Ok(runtime.emit(&app))
}

#[tauri::command]
fn sentence_step(
    delta: i32,
    app: AppHandle,
    runtime: State<'_, Runtime>,
) -> Result<PlaybackView, String> {
    runtime.sentence_step(delta)?;
    Ok(runtime.emit(&app))
}

#[tauri::command]
fn set_sentence_settings(
    before_ms: u32,
    after_ms: u32,
    pause_ms: u32,
    repeats: u32,
    app: AppHandle,
    runtime: State<'_, Runtime>,
) -> Snapshot {
    let snapshot = runtime.set_sentence_settings(before_ms, after_ms, pause_ms, repeats);
    runtime.emit(&app);
    snapshot
}

#[tauri::command]
fn set_glow(
    enabled: bool,
    intensity: f32,
    runtime: State<'_, Runtime>,
) -> Result<Snapshot, String> {
    runtime.set_glow(enabled, intensity)
}

#[tauri::command]
fn set_relief(enabled: bool, depth: f32, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.set_relief(enabled, depth)
}

#[tauri::command]
fn set_auto_organize(enabled: bool, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.set_auto_organize(enabled)
}

#[tauri::command]
async fn delete_work(id: String, runtime: State<'_, Runtime>) -> Result<DeleteOutcome, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.delete_work(&id))
        .await
        .map_err(|error| format!("删除任务意外中断：{error}"))?
}

#[tauri::command]
fn add_note(text: String, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.add_note(&text)
}

#[tauri::command]
fn update_note(id: String, text: String, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.update_note(&id, &text)
}

#[tauri::command]
fn delete_note(id: String, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.delete_note(&id)
}

#[tauri::command]
fn jump_to_note(
    id: String,
    app: AppHandle,
    runtime: State<'_, Runtime>,
) -> Result<Snapshot, String> {
    let snapshot = runtime.jump_to_note(&id)?;
    runtime.emit(&app);
    Ok(snapshot)
}

#[tauri::command]
fn delete_journal_day(date: String, runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.delete_journal_day(&date)
}

#[tauri::command]
fn clear_journal(runtime: State<'_, Runtime>) -> Result<Snapshot, String> {
    runtime.clear_journal()
}

const MAX_EXPORT_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_POSTCARD_BYTES: usize = 32 * 1024 * 1024;

#[tauri::command]
fn export_journal(format: String, content: String) -> Result<bool, String> {
    let (label, extension, filter) = match format.as_str() {
        "md" => ("聆听手账", "md", "Markdown 文档"),
        "json" => ("聆听手账", "json", "JSON 数据"),
        _ => return Err("只支持导出 Markdown 或 JSON 手账".into()),
    };
    if content.len() > MAX_EXPORT_TEXT_BYTES {
        return Err("手账内容超过 8 MB，本次没有导出".into());
    }
    let chosen = rfd::FileDialog::new()
        .set_title("导出手账（只写入你选择的位置）")
        .add_filter(filter, &[extension])
        .set_file_name(format!("幕间{label}.{extension}"))
        .save_file();
    let Some(chosen) = chosen else {
        return Ok(false);
    };
    std::fs::write(&chosen, content.as_bytes())
        .map_err(|error| format!("没能写入所选位置：{error}"))?;
    Ok(true)
}

fn validate_png(bytes: &[u8]) -> Result<(), String> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const END: &[u8; 12] = b"\0\0\0\0IEND\xaeB`\x82";
    if bytes.len() < 33
        || bytes.len() > MAX_POSTCARD_BYTES
        || &bytes[..8] != SIGNATURE
        || &bytes[12..16] != b"IHDR"
        || !bytes.ends_with(END)
    {
        return Err("这张明信片没有生成成有效的 PNG，本次没有写入文件。".into());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 || width > 8_000 || height > 8_000 {
        return Err("明信片尺寸无效，本次没有写入文件。".into());
    }
    Ok(())
}

#[tauri::command]
fn export_postcard(png_base64: String) -> Result<bool, String> {
    use base64::Engine;
    let encoded = png_base64
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(&png_base64);
    if encoded.len() > MAX_POSTCARD_BYTES * 4 / 3 + 8 {
        return Err("这张明信片图片过大，本次没有导出".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| "明信片图像数据不完整，本次没有导出".to_string())?;
    validate_png(&bytes)?;
    let chosen = rfd::FileDialog::new()
        .set_title("保存明信片（只写入你选择的位置）")
        .add_filter("PNG 图像", &["png"])
        .set_file_name("幕间明信片.png")
        .save_file();
    let Some(chosen) = chosen else {
        return Ok(false);
    };
    std::fs::write(&chosen, &bytes).map_err(|error| format!("没能写入所选位置：{error}"))?;
    Ok(true)
}

#[tauri::command]
fn enter_floating(app: AppHandle) -> Result<(), String> {
    window_floating(&app, true)
}

#[tauri::command]
fn exit_floating(app: AppHandle) -> Result<(), String> {
    window_floating(&app, false)
}

#[tauri::command]
fn enter_sill(app: AppHandle) -> Result<(), String> {
    window_sill(&app)
}

#[tauri::command]
fn minimize_to_tray(app: AppHandle) -> Result<(), String> {
    hide_to_tray(&app)
}

#[tauri::command]
fn exit_app(app: AppHandle) {
    stop_and_exit(&app);
}

/// Clip the transparent overlay's native hit region to the boxes occupied by
/// caption text. Windows then routes clicks outside those boxes to whatever is
/// behind it. Coordinates arrive in CSS pixels from the rendered <p> elements.
#[tauri::command]
fn set_floating_hit_area(app: AppHandle, bounds: Option<Vec<[f64; 4]>>) -> Result<(), String> {
    let overlay = app
        .get_webview_window("floating")
        .ok_or_else(|| "悬浮字幕暂时不可用".to_string())?;
    let rects = bounds.unwrap_or_default();
    if rects.is_empty() {
        overlay
            .set_ignore_cursor_events(true)
            .map_err(|error| error.to_string())?;
        return Ok(());
    }
    let scale = overlay.scale_factor().unwrap_or(1.0).max(0.5);
    let size = overlay.inner_size().unwrap_or_else(|_| {
        tauri::PhysicalSize::new((940.0 * scale) as u32, (252.0 * scale) as u32)
    });
    let width = size.width as i32;
    let height = size.height as i32;
    let coordinates: Vec<[i32; 4]> = rects
        .into_iter()
        .filter_map(|[left, top, right, bottom]| {
            if !left.is_finite() || !top.is_finite() || !right.is_finite() || !bottom.is_finite() {
                return None;
            }
            let l = ((left * scale).floor() as i32).clamp(0, width);
            let t = ((top * scale).floor() as i32).clamp(0, height);
            let r = ((right * scale).ceil() as i32).clamp(0, width);
            let b = ((bottom * scale).ceil() as i32).clamp(0, height);
            (r > l && b > t).then_some([l, t, r, b])
        })
        .collect();
    if coordinates.is_empty() {
        overlay
            .set_ignore_cursor_events(true)
            .map_err(|error| error.to_string())?;
        return Ok(());
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, SetWindowRgn, ERROR, RGN_OR,
        };
        let hwnd = overlay.hwnd().map_err(|error| error.to_string())?;
        let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
        if region.is_null() {
            return Err("无法准备悬浮字幕的拖动区域".into());
        }
        for [left, top, right, bottom] in coordinates {
            let next = unsafe { CreateRectRgn(left, top, right, bottom) };
            if next.is_null() {
                unsafe {
                    DeleteObject(region);
                }
                return Err("无法准备悬浮字幕的拖动区域".into());
            }
            let combined = unsafe { CombineRgn(region, region, next, RGN_OR) };
            unsafe {
                DeleteObject(next);
            }
            if combined == ERROR {
                unsafe {
                    DeleteObject(region);
                }
                return Err("无法准备悬浮字幕的拖动区域".into());
            }
        }
        // SetWindowRgn owns the region when it succeeds.
        if unsafe { SetWindowRgn(hwnd.0 as *mut core::ffi::c_void, region, 1) } == 0 {
            unsafe {
                DeleteObject(region);
            }
            return Err("无法设置悬浮字幕的拖动区域".into());
        }
        overlay
            .set_ignore_cursor_events(false)
            .map_err(|error| error.to_string())?;
    }
    #[cfg(not(windows))]
    {
        // Other platforms are not release targets; keep the whole overlay
        // interactive rather than pretending the Windows clipping is active.
        let _ = coordinates;
        overlay
            .set_ignore_cursor_events(false)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn minimize_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.minimize();
    }
}

#[tauri::command]
fn toggle_maximize(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_maximized().unwrap_or(false) {
            let _ = window.unmaximize();
        } else {
            let _ = window.maximize();
        }
    }
}

#[tauri::command]
fn close_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.emit("close-requested", ());
    }
}

#[tauri::command]
fn toggle_always_on_top(window: tauri::WebviewWindow) -> Result<bool, String> {
    let next = !window
        .is_always_on_top()
        .map_err(|error| error.to_string())?;
    window
        .set_always_on_top(next)
        .map_err(|error| error.to_string())?;
    Ok(next)
}

#[tauri::command]
async fn download_inspect(
    runtime: State<'_, Runtime>,
    input: String,
) -> Result<TransferInspection, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.inspect_transfer(&input))
        .await
        .map_err(|error| format!("收件台没有及时回答：{error}"))?
}

#[tauri::command]
async fn download_start(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    work_id: String,
    option_id: String,
) -> Result<TransferView, String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let plan = runtime.plan_transfer(&work_id, &option_id)?;
        runtime.begin_transfer(&app, plan)
    })
    .await
    .map_err(|error| format!("收件台没有及时回答：{error}"))?
}

#[tauri::command]
fn downloads(runtime: State<'_, Runtime>) -> Vec<TransferView> {
    runtime.transfers()
}

#[tauri::command]
fn download_pause(runtime: State<'_, Runtime>, id: String) -> Result<(), String> {
    runtime.pause_transfer(&id)
}

#[tauri::command]
fn download_resume(app: AppHandle, runtime: State<'_, Runtime>, id: String) -> Result<(), String> {
    runtime.resume_transfer(&app, &id)
}

#[tauri::command]
async fn download_cancel(runtime: State<'_, Runtime>, id: String) -> Result<(), String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.cancel_transfer(&id))
        .await
        .map_err(|error| format!("收件台没有及时回答：{error}"))?
}

#[tauri::command]
async fn download_dismiss(runtime: State<'_, Runtime>, id: String) -> Result<(), String> {
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.dismiss_transfer(&id))
        .await
        .map_err(|error| format!("收件台没有及时回答：{error}"))?
}

pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let hidden_mode = app
                .try_state::<Runtime>()
                .map(|r| r.snapshot().playback.window_mode != "main")
                .unwrap_or(false);
            if hidden_mode {
                let _ = restore_main_window(app);
            } else if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                if window.is_minimized().unwrap_or(false) {
                    let _ = window.unminimize();
                }
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let app_data = app.path().app_data_dir().ok();
            let runtime = Runtime::new(app_data);
            app.manage(runtime.clone());
            app.manage(ClassicalManager::new());
            if let Some(root) = runtime.snapshot().library.map(|l| l.root) {
                let _ = app.asset_protocol_scope().allow_directory(root, true);
            }

            let main = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("幕间")
            .inner_size(1180.0, 760.0)
            .min_inner_size(720.0, 500.0)
            .transparent(true)
            .decorations(false)
            .shadow(false)
            .visible(false)
            .center()
            // Without this, WebView2 consumes the native CF_HDROP drag and
            // the page never sees the text/uri-list carried by a browser link.
            .disable_drag_drop_handler()
            .build()?;
            let _ = main.set_background_color(Some(tauri::window::Color(18, 9, 14, 255)));

            let overlay = tauri::WebviewWindowBuilder::new(
                app,
                "floating",
                tauri::WebviewUrl::App("index.html?floating=1".into()),
            )
            .title("幕间 · 悬浮字幕")
            .inner_size(940.0, 252.0)
            .transparent(true)
            .decorations(false)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .visible(false)
            .focused(false)
            .build()?;
            let _ = overlay.set_ignore_cursor_events(true);
            position_floating(&overlay, &main);

            let restore = MenuItem::with_id(app, "restore", "返回幕间", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出幕间", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&restore, &quit])?;
            let mut tray = TrayIconBuilder::with_id("muran-tray")
                .tooltip("幕间")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "restore" => {
                        if let Err(error) = restore_main_window(app) {
                            eprintln!("restore failed: {error}");
                        }
                    }
                    "quit" => stop_and_exit(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        let _ = restore_main_window(app);
                    } else if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        // A single left click restores whichever compact mode is
                        // active (caption, sill or tray). The right-click menu
                        // remains the explicit way to quit.
                        let app = tray.app_handle();
                        if app
                            .try_state::<Runtime>()
                            .map(|r| r.snapshot().playback.window_mode != "main")
                            .unwrap_or(false)
                        {
                            let _ = restore_main_window(app);
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            let shortcut_plugin = tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        let compact = app
                            .try_state::<Runtime>()
                            .map(|r| {
                                matches!(
                                    r.snapshot().playback.window_mode.as_str(),
                                    "floating" | "sill"
                                )
                            })
                            .unwrap_or(false);
                        if compact {
                            let _ = restore_main_window(app);
                        }
                    }
                })
                .build();
            app.handle().plugin(shortcut_plugin)?;

            let tick_runtime = runtime;
            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                if tick_runtime.is_stopping() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
                tick_runtime.tick(&handle);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            ready,
            choose_folder,
            rescan,
            classical_catalog,
            classical_progress,
            classical_start,
            classical_cancel,
            select_work,
            select_track,
            select_art,
            toggle_play,
            step,
            seek,
            set_volume,
            toggle_mute,
            set_tone,
            nudge_offset,
            reset_offset,
            choose_subtitle,
            toggle_sentence_loop,
            sentence_step,
            set_sentence_settings,
            set_glow,
            set_relief,
            set_auto_organize,
            delete_work,
            add_note,
            update_note,
            delete_note,
            jump_to_note,
            delete_journal_day,
            clear_journal,
            export_journal,
            export_postcard,
            enter_floating,
            exit_floating,
            enter_sill,
            minimize_to_tray,
            exit_app,
            set_floating_hit_area,
            minimize_window,
            toggle_maximize,
            toggle_always_on_top,
            close_window,
            download_inspect,
            download_start,
            downloads,
            download_pause,
            download_resume,
            download_cancel,
            download_dismiss
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let stopping = window
                        .try_state::<Runtime>()
                        .map(|runtime| runtime.is_stopping())
                        .unwrap_or(false);
                    if !stopping {
                        api.prevent_close();
                        let _ = window.emit("close-requested", ());
                    }
                }
            }
        });
    builder
        .run(tauri::generate_context!())
        .expect("幕间启动失败");
}

#[cfg(test)]
mod export_tests {
    use super::validate_png;

    fn png_envelope(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0_u8; 50];
        bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes[12..16].copy_from_slice(b"IHDR");
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        let end = b"\0\0\0\0IEND\xaeB`\x82";
        let offset = bytes.len() - end.len();
        bytes[offset..].copy_from_slice(end);
        bytes
    }

    #[test]
    fn postcard_export_accepts_only_finite_sized_png_envelopes() {
        assert!(validate_png(&png_envelope(1200, 1500)).is_ok());
        let mut bad_signature = png_envelope(1200, 1500);
        bad_signature[0] = b'<';
        assert!(validate_png(&bad_signature).is_err());
        assert!(validate_png(&png_envelope(0, 1500)).is_err());
        assert!(validate_png(&png_envelope(1200, 8_001)).is_err());
        let mut truncated = png_envelope(1200, 1500);
        truncated.truncate(20);
        assert!(validate_png(&truncated).is_err());
        let mut not_iend = png_envelope(1200, 1500);
        not_iend[49] = 0;
        assert!(validate_png(&not_iend).is_err());
    }
}
