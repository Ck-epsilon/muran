mod audio;
mod library;
mod model;
mod prefs;
mod runtime;
mod subtitles;

use model::{PlaybackView, Snapshot};
use runtime::Runtime;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

fn window_floating(app: &AppHandle, enter: bool) -> Result<(), String> {
    let runtime = app.state::<Runtime>();
    if enter && runtime.snapshot().library.is_none() {
        return Err("先选一个有音频的文件夹".into());
    }
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗暂时不可用".to_string())?;
    let overlay = app
        .get_webview_window("floating")
        .ok_or_else(|| "悬浮字幕暂时不可用".to_string())?;
    if enter {
        overlay.show().map_err(|e| e.to_string())?;
        let _ = overlay.set_always_on_top(true);
        // The transparent native window is click-through until the frontend
        // reports the actual caption boxes for this frame.
        let _ = overlay.set_ignore_cursor_events(true);
        main.hide().map_err(|e| e.to_string())?;
        if let Err(error) = app.global_shortcut().register("ctrl+alt+b") {
            eprintln!("optional shortcut unavailable: {error}");
        }
    } else {
        let _ = app.global_shortcut().unregister("ctrl+alt+b");
        let _ = overlay.set_ignore_cursor_events(true);
        overlay.hide().map_err(|e| e.to_string())?;
        main.show().map_err(|e| e.to_string())?;
        if main.is_minimized().unwrap_or(false) {
            let _ = main.unminimize();
        }
        let _ = main.set_focus();
    }
    runtime.set_floating_flag(enter);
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
    let snapshot = runtime.choose_folder()?;
    if let Some(root) = snapshot.library.as_ref().map(|l| l.root.clone()) {
        let _ = app.asset_protocol_scope().allow_directory(root, true);
    }
    runtime.emit(&app);
    Ok(snapshot)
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
fn enter_floating(app: AppHandle) -> Result<(), String> {
    window_floating(&app, true)
}

#[tauri::command]
fn exit_floating(app: AppHandle) -> Result<(), String> {
    window_floating(&app, false)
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
    stop_and_exit(&app);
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

pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let floating = app
                .try_state::<Runtime>()
                .map(|r| r.snapshot().playback.floating)
                .unwrap_or(false);
            if floating {
                let _ = window_floating(app, false);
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
            if let Ok(Some(monitor)) = main.primary_monitor() {
                let scale = monitor.scale_factor();
                let width = (940.0 * scale).round() as i32;
                let height = (252.0 * scale).round() as i32;
                let x = monitor.position().x + (monitor.size().width as i32 - width) / 2;
                let y = monitor.position().y + monitor.size().height as i32
                    - height
                    - (92.0 * scale).round() as i32;
                let _ = overlay
                    .set_position(tauri::PhysicalPosition::new(x, y.max(monitor.position().y)));
            }

            let restore = MenuItem::with_id(app, "restore", "返回幕间", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出幕间", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&restore, &quit])?;
            let mut tray = TrayIconBuilder::with_id("muran-tray")
                .tooltip("幕间")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "restore" => {
                        if let Err(error) = window_floating(app, false) {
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
                        let _ = window_floating(app, false);
                    } else if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        // A single left click brings the window back only in floating mode;
                        // the right-click menu remains the explicit way to quit.
                        let app = tray.app_handle();
                        if app
                            .try_state::<Runtime>()
                            .map(|r| r.snapshot().playback.floating)
                            .unwrap_or(false)
                        {
                            let _ = window_floating(app, false);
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
                        let floating = app
                            .try_state::<Runtime>()
                            .map(|r| r.snapshot().playback.floating)
                            .unwrap_or(false);
                        if floating {
                            let _ = window_floating(app, false);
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
            enter_floating,
            exit_floating,
            set_floating_hit_area,
            minimize_window,
            toggle_maximize,
            toggle_always_on_top,
            close_window
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                if window.label() == "main" {
                    stop_and_exit(window.app_handle());
                }
            }
        });
    builder
        .run(tauri::generate_context!())
        .expect("幕间启动失败");
}
