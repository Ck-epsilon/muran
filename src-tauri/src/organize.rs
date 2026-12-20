//! 入馆前最后一步：把已经逐首校验的音频整理成幕间认得的有序馆藏。
//!
//! The downloaded bytes stay in `work/` until the new tree is complete. Files
//! are hard-linked into `ready/音频/…`, so arranging never rewrites an audio
//! payload and an interrupted attempt can be rebuilt without re-downloading.
//! Only the app-created staging tree is touched; existing library folders are
//! never renamed or reorganized.

use crate::download::TransferFilePlan;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path};

pub(crate) const AUDIO_DIRECTORY: &str = "音频";
pub(crate) const LAYOUT_MARKER: &str = ".illustration-player-layout";
const LAYOUT_VERSION: &[u8] = b"illustration-player-layout=1\n";
const COPY_BUFFER: usize = 1024 * 1024;

fn safe_relative(path: &str) -> bool {
    let mut components = Path::new(path).components();
    components
        .next()
        .is_some_and(|first| matches!(first, Component::Normal(_)))
        && components.all(|part| matches!(part, Component::Normal(_)))
}

fn clear_directory(directory: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(directory) {
        if !meta.is_dir() || meta.file_type().is_symlink() {
            fs::remove_file(directory).map_err(|error| error.to_string())?;
        }
    }
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() && !kind.is_symlink() {
            fs::remove_dir_all(&path).map_err(|error| error.to_string())?;
        } else {
            // Never follow a link that happens to sit in app-owned staging.
            fs::remove_file(&path).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn copy_file(
    source: &Path,
    target: &Path,
    expected: u64,
    interrupted: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut input = File::open(source).map_err(|error| error.to_string())?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| error.to_string())?;
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut copied = 0u64;
    loop {
        if interrupted() {
            return Err("paused".into());
        }
        let count = input.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .map_err(|error| error.to_string())?;
        copied = copied.saturating_add(count as u64);
        if copied > expected {
            return Err("复制出的音频比已校验的长度更长".into());
        }
    }
    if copied != expected {
        return Err(format!("复制出的音频长度不符（应有 {expected} bytes）"));
    }
    output.sync_all().map_err(|error| error.to_string())?;
    Ok(())
}

/// Build the organized version of a fully downloaded work inside its staging
/// area. A pre-existing `ready` tree is always discarded and rebuilt from the
/// intact raw downloads, which makes retry idempotent even after a crash.
pub(crate) fn organize_received_work(
    raw: &Path,
    ready: &Path,
    files: &[TransferFilePlan],
    interrupted: impl Fn() -> bool,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("没有可整理的音频".into());
    }
    if interrupted() {
        return Err("paused".into());
    }
    clear_directory(ready).map_err(|error| format!("没能准备整理位置（{error}）"))?;
    for file in files {
        if interrupted() {
            return Err("paused".into());
        }
        if !safe_relative(&file.relative_path) {
            return Err("目录里有不安全的文件名，不能整理入馆".into());
        }
        let source = raw.join(&file.relative_path);
        let length = fs::metadata(&source)
            .map(|meta| meta.is_file().then_some(meta.len()))
            .ok()
            .flatten();
        if length != Some(file.size) {
            return Err(format!(
                "已收好的「{}」不见了或长度变了",
                file.relative_path
            ));
        }
        let target = ready.join(AUDIO_DIRECTORY).join(&file.relative_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("没能准备「{}」的位置（{error}）", file.relative_path))?;
        }
        match fs::hard_link(&source, &target) {
            Ok(()) => {}
            Err(link_error) => {
                copy_file(&source, &target, file.size, &interrupted).map_err(|copy_error| {
                    if copy_error == "paused" {
                        copy_error
                    } else {
                        format!(
                            "没能安放「{}」（链接：{link_error}；复制：{copy_error}）",
                            file.relative_path
                        )
                    }
                })?;
            }
        }
    }
    if interrupted() {
        return Err("paused".into());
    }
    // The marker is the commit point of the organized tree. `worker_main`
    // publishes this private directory with one rename only after it succeeds.
    let marker = ready.join(LAYOUT_MARKER);
    let mut output = File::create(&marker).map_err(|error| error.to_string())?;
    output
        .write_all(LAYOUT_VERSION)
        .map_err(|error| error.to_string())?;
    output.sync_all().map_err(|error| error.to_string())?;
    drop(output);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "muran-organize-test-{name}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn files() -> Vec<TransferFilePlan> {
        vec![
            TransferFilePlan {
                relative_path: "01_原音/序.wav".into(),
                url: "https://example.invalid/unused".into(),
                size: 5,
            },
            TransferFilePlan {
                relative_path: "附/二.wav".into(),
                url: "https://example.invalid/unused".into(),
                size: 3,
            },
        ]
    }

    fn raw(scratch: &Scratch) -> std::path::PathBuf {
        let raw = scratch.0.join("work");
        fs::create_dir_all(raw.join("01_原音")).unwrap();
        fs::create_dir_all(raw.join("附")).unwrap();
        fs::write(raw.join("01_原音/序.wav"), b"first").unwrap();
        fs::write(raw.join("附/二.wav"), b"two").unwrap();
        raw
    }

    #[test]
    fn arranges_verified_audio_into_the_organized_role_without_moving_the_source() {
        let scratch = Scratch::new("layout");
        let raw = raw(&scratch);
        let ready = scratch.0.join("ready");
        fs::create_dir_all(&ready).unwrap();
        fs::write(ready.join("old-incomplete"), b"stale").unwrap();
        organize_received_work(&raw, &ready, &files(), || false).unwrap();
        assert_eq!(
            fs::read(ready.join("音频/01_原音/序.wav")).unwrap(),
            b"first"
        );
        assert_eq!(fs::read(ready.join("音频/附/二.wav")).unwrap(), b"two");
        assert_eq!(
            fs::read_to_string(ready.join(LAYOUT_MARKER)).unwrap(),
            "illustration-player-layout=1\n"
        );
        assert_eq!(fs::read(raw.join("01_原音/序.wav")).unwrap(), b"first");
        assert!(!ready.join("old-incomplete").exists());
        assert!(!ready.join("work").exists());

        // A second call is a rebuild from raw, never a link into itself or a
        // duplicate tree. This is the retry path after a failed promotion.
        organize_received_work(&raw, &ready, &files(), || false).unwrap();
        assert_eq!(
            fs::read(ready.join("音频/01_原音/序.wav")).unwrap(),
            b"first"
        );
    }

    #[test]
    fn interruption_before_the_marker_never_claims_a_finished_layout() {
        let scratch = Scratch::new("interrupt");
        let raw = raw(&scratch);
        let ready = scratch.0.join("ready");
        fs::create_dir_all(&ready).unwrap();
        let calls = Cell::new(0);
        let result = organize_received_work(&raw, &ready, &files(), || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        });
        assert_eq!(result.unwrap_err(), "paused");
        assert!(!ready.join(LAYOUT_MARKER).exists());
        organize_received_work(&raw, &ready, &files(), || false).unwrap();
        assert_eq!(fs::read(ready.join("音频/附/二.wav")).unwrap(), b"two");
    }

    #[test]
    fn refuses_missing_or_traversing_inputs_without_publishing_marker() {
        let scratch = Scratch::new("invalid");
        let raw = raw(&scratch);
        let ready = scratch.0.join("ready");
        fs::create_dir_all(&ready).unwrap();
        let mut wrong = files();
        wrong[1].relative_path = "../outside.wav".into();
        assert!(organize_received_work(&raw, &ready, &wrong, || false).is_err());
        assert!(!ready.join(LAYOUT_MARKER).exists());
        let mut missing = files();
        missing[1].size = 8;
        assert!(organize_received_work(&raw, &ready, &missing, || false).is_err());
        assert!(!ready.join(LAYOUT_MARKER).exists());
    }
}
