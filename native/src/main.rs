#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod animated;
mod app;
mod art;
mod backend;
mod close_dialog;
mod exports;
mod floating;
mod gravity;
mod instance;
mod keymap;
mod motion;
mod music_shape;
mod ole_drop;
mod pages;
mod postcard;
mod relief;
mod ripple;
mod ripple_audio;
mod ripple_ui;
mod scrub;
#[cfg(debug_assertions)]
mod selftest;
mod shortcuts_help;
mod sill;
mod theme;
mod tuner;
mod update;
mod widgets;
mod window_shell;

// The backend modules resolve each other through `crate::<module>`, so the
// native crate root re-exports those module names.
pub(crate) use backend::{
    audio, classical, download, events, identity, library, model, moments, organize, prefs,
    runtime, subtitles,
};

const DEFAULT_VIEWPORT: [f32; 2] = [1180.0, 760.0];
const MIN_VIEWPORT: [f32; 2] = [720.0, 500.0];
const WORK_AREA_MARGIN: f32 = 24.0;
const STARTUP_LOG_NAME: &str = "startup.log";

/// Centre the initial window inside the desktop work area (which already
/// excludes the taskbar), shrinking it when the default would spill over the
/// bottom. The supported minimum is never undercut; on a desktop smaller than
/// that minimum the window simply starts at its minimum clamped to the work
/// area's top-left.
fn fit_window_to_work_area(
    default: [f32; 2],
    min: [f32; 2],
    work: [f32; 4],
) -> Option<([f32; 2], [f32; 2])> {
    if default
        .iter()
        .chain(min.iter())
        .chain(work.iter())
        .any(|value| !value.is_finite())
    {
        return None;
    }
    let (work_width, work_height) = (work[2] - work[0], work[3] - work[1]);
    if work_width <= 0.0 || work_height <= 0.0 {
        return None;
    }
    let available_width = (work_width - 2.0 * WORK_AREA_MARGIN).max(min[0]);
    let available_height = (work_height - 2.0 * WORK_AREA_MARGIN).max(min[1]);
    let width = default[0].clamp(min[0], available_width);
    let height = default[1].clamp(min[1], available_height);
    let x = work[0] + ((work_width - width) * 0.5).max(0.0);
    let y = work[1] + ((work_height - height) * 0.5).max(0.0);
    Some(([width, height], [x, y]))
}

/// Become per-monitor DPI aware before querying the work area, so Win32
/// reports the primary display's physical pixels and we can convert them to
/// the logical points eframe expects. Winit sets the same mode later; an
/// earlier failure (for example a host that already fixed awareness) is safe
/// to ignore.
#[cfg(windows)]
fn enable_dpi_awareness() {
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(windows))]
fn enable_dpi_awareness() {}

/// The primary display's work area in logical points, or `None` when Win32
/// cannot provide a usable rectangle (the window then falls back to the old
/// centred default).
#[cfg(windows)]
fn logical_work_area() -> Option<[f32; 4]> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut rect = RECT::default();
    let ok =
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut rect as *mut RECT).cast(), 0) };
    if ok == 0 {
        return None;
    }
    let dpi = unsafe { GetDpiForSystem() };
    let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let left = f64::from(rect.left) / scale;
    let top = f64::from(rect.top) / scale;
    let right = f64::from(rect.right) / scale;
    let bottom = f64::from(rect.bottom) / scale;
    let work = [left, top, right, bottom].map(|value| value as f32);
    let usable =
        work.iter().all(|value| value.is_finite()) && work[2] > work[0] && work[3] > work[1];
    usable.then_some(work)
}

#[cfg(not(windows))]
fn logical_work_area() -> Option<[f32; 4]> {
    None
}

/// Plain-language startup failure. Deliberately independent of any internal
/// path so it can be shown in the native dialog and written to the log.
fn startup_failure_message(error: &dyn std::fmt::Display) -> String {
    format!(
        "幕间没能打开主窗口：{error}。请确认显卡驱动和显示会话正常后再试。详细信息已写入启动日志。"
    )
}

/// Best-effort append of the startup failure to the app data directory. A
/// read-only or missing directory leaves the dialog and stderr as the only
/// report; it never blocks the failure dialog.
fn append_startup_log(message: &str) {
    use std::io::Write;
    let directory = backend::app_data_directory();
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let path = directory.join(STARTUP_LOG_NAME);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(file, "{message}");
    }
}

fn main() -> eframe::Result {
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_SELFTEST") {
        std::process::exit(selftest::run(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_NETTEST") {
        std::process::exit(selftest::network(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_INBOX_PROBE") {
        std::process::exit(selftest::inbox_probe(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_INBOX_TEST") {
        std::process::exit(selftest::inbox_roundtrip(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_INBOX_CONTINUE") {
        std::process::exit(selftest::inbox_continue(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_INBOX_VERIFY") {
        std::process::exit(selftest::inbox_final_verify(std::path::Path::new(
            &directory,
        )));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_POSTCARD_PROBE") {
        std::process::exit(selftest::postcard_probe(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_PLAY_MODE_PROBE") {
        std::process::exit(selftest::playmode_probe(std::path::Path::new(&directory)));
    }
    #[cfg(debug_assertions)]
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_RIPPLE_AUDIO_PROBE") {
        std::process::exit(ripple_audio::audio_probe(std::path::Path::new(&directory)));
    }
    let instance_guard = match instance::acquire(&backend::app_data_directory()) {
        Ok(guard) => guard,
        Err(message) => {
            if !instance::request_activation() {
                instance::notify(&message);
            }
            return Ok(());
        }
    };
    let activation = instance_guard.activation_watch();
    enable_dpi_awareness();
    let mut desired = DEFAULT_VIEWPORT;
    // Isolated screenshot harnesses can request a supported window size.
    // This switch is compiled out of release builds.
    #[cfg(debug_assertions)]
    if let Ok(size) = std::env::var("MURAN_NATIVE_TEST_VIEWPORT") {
        if let Some((width, height)) = size.split_once('x') {
            if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                if (MIN_VIEWPORT[0]..=DEFAULT_VIEWPORT[0]).contains(&width)
                    && (MIN_VIEWPORT[1]..=DEFAULT_VIEWPORT[1]).contains(&height)
                {
                    desired = [width, height];
                }
            }
        }
    }
    let base = eframe::egui::ViewportBuilder::default()
        .with_min_inner_size(MIN_VIEWPORT)
        .with_decorations(false)
        .with_transparent(true)
        .with_title("幕间 · 原生聆听室")
        .with_app_id("studio.muran.listening-room");
    let placement =
        logical_work_area().and_then(|work| fit_window_to_work_area(desired, MIN_VIEWPORT, work));
    let (viewport, centered) = match placement {
        Some((size, position)) => (base.with_inner_size(size).with_position(position), false),
        None => (base.with_inner_size(desired), true),
    };
    let options = eframe::NativeOptions {
        viewport,
        centered,
        ..Default::default()
    };
    let result = eframe::run_native(
        "幕间",
        options,
        Box::new(move |cc| Ok(Box::new(app::MuranApp::new(cc, activation)))),
    );
    if let Err(error) = &result {
        // A release build has no console. Surface the failure through the
        // same native dialog the single-instance refusal uses and leave a
        // local startup log for support, instead of exiting silently.
        let message = startup_failure_message(error);
        eprintln!("[muran-startup] {message}");
        append_startup_log(&message);
        instance::notify(&message);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_150_percent_laptop_work_area_shrinks_the_default_height_inside_the_taskbar() {
        // 1920x1080 at 150% gives a 1280x688 logical work area.
        let (size, position) =
            fit_window_to_work_area([1180.0, 760.0], [720.0, 500.0], [0.0, 0.0, 1280.0, 688.0])
                .unwrap();
        assert_eq!(size, [1180.0, 640.0]);
        assert_eq!(position, [50.0, 24.0]);
        assert!(position[1] >= 24.0);
        assert!(position[1] + size[1] <= 688.0 - 24.0 + 0.01);
    }

    #[test]
    fn a_1366x768_desktop_fits_the_height_above_the_taskbar() {
        let (size, position) =
            fit_window_to_work_area([1180.0, 760.0], [720.0, 500.0], [0.0, 0.0, 1366.0, 728.0])
                .unwrap();
        assert_eq!(size, [1180.0, 680.0]);
        assert_eq!(position, [93.0, 24.0]);
        assert!(position[1] + size[1] <= 728.0);
    }

    #[test]
    fn a_small_work_area_keeps_the_supported_minimum_size() {
        let (size, position) =
            fit_window_to_work_area([1180.0, 760.0], [720.0, 500.0], [0.0, 0.0, 760.0, 560.0])
                .unwrap();
        assert_eq!(size, [720.0, 512.0]);
        assert_eq!(position, [20.0, 24.0]);
        assert!(size[0] >= 720.0 && size[1] >= 500.0);
    }

    #[test]
    fn tiny_or_invalid_work_areas_fall_back_and_defaults_never_undercut_the_minimum() {
        assert!(
            fit_window_to_work_area([1180.0, 760.0], [720.0, 500.0], [0.0, 0.0, 0.0, 0.0])
                .is_none()
        );
        assert!(fit_window_to_work_area(
            [1180.0, 760.0],
            [720.0, 500.0],
            [0.0, 0.0, f32::INFINITY, 1080.0]
        )
        .is_none());
        let (size, position) =
            fit_window_to_work_area([600.0, 400.0], [720.0, 500.0], [0.0, 0.0, 1920.0, 1080.0])
                .unwrap();
        assert_eq!(size, [720.0, 500.0]);
        assert_eq!(position, [600.0, 290.0]);
        // A work area smaller than the supported minimum still reports the
        // minimum dimensions rather than panicking in clamp.
        let (size, position) =
            fit_window_to_work_area([1180.0, 760.0], [720.0, 500.0], [0.0, 0.0, 700.0, 400.0])
                .unwrap();
        assert_eq!(size, [720.0, 500.0]);
        assert_eq!(position, [0.0, 0.0]);
    }

    #[test]
    fn a_non_primary_origin_is_respected() {
        let (size, position) = fit_window_to_work_area(
            [1180.0, 760.0],
            [720.0, 500.0],
            [1920.0, 0.0, 3200.0, 1080.0],
        )
        .unwrap();
        assert_eq!(size, [1180.0, 760.0]);
        assert_eq!(position, [1970.0, 160.0]);
    }

    #[test]
    fn startup_failure_message_names_the_window_and_the_reason_without_paths() {
        let message = startup_failure_message(&"没有可用的显示适配器");
        assert!(message.contains("幕间没能打开主窗口"));
        assert!(message.contains("没有可用的显示适配器"));
        assert!(message.contains("显卡驱动和显示会话"));
        assert!(!message.contains("C:\\") && !message.contains("startup.log"));
    }
}
