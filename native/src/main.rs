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
mod pages;
mod postcard;
mod relief;
mod ripple;
mod ripple_audio;
mod ripple_ui;
#[cfg(debug_assertions)]
mod selftest;
mod shortcuts_help;
mod sill;
mod theme;
mod update;
mod widgets;
mod window_shell;

// The shared backend sources resolve each other through `crate::<module>`.
// Re-export the very same modules at the native crate root as well.
pub(crate) use backend::{
    audio, classical, download, events, library, model, moments, organize, prefs, runtime,
    subtitles,
};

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
    if let Some(directory) = std::env::var_os("MURAN_NATIVE_EXPORT_PROBE") {
        std::process::exit(selftest::export_probe(std::path::Path::new(&directory)));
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
    let _instance = match instance::acquire(&backend::app_data_directory()) {
        Ok(guard) => guard,
        Err(message) => {
            instance::notify(&message);
            return Ok(());
        }
    };
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([860.0, 620.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_title("幕间 · 原生聆听室")
        .with_app_id("studio.muran.listening-room");
    // Isolated screenshot harnesses can request the supported minimum size.
    // This switch is compiled out of release builds.
    #[cfg(debug_assertions)]
    let viewport = {
        let mut viewport = viewport;
        if let Ok(size) = std::env::var("MURAN_NATIVE_TEST_VIEWPORT") {
            if let Some((width, height)) = size.split_once('x') {
                if let (Ok(width), Ok(height)) = (width.parse::<f32>(), height.parse::<f32>()) {
                    if (860.0..=1180.0).contains(&width) && (620.0..=760.0).contains(&height) {
                        viewport = viewport.with_inner_size([width, height]);
                    }
                }
            }
        }
        viewport
    };
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "幕间",
        options,
        Box::new(|cc| Ok(Box::new(app::MuranApp::new(cc)))),
    )
}
