// Debug-only end-to-end exercise of the production runtime through the same
// calls the native UI makes. It must only be pointed at a disposable fixture.
use crate::backend::{model::*, runtime::Runtime, NativeEvents};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Serialize)]
struct Evidence {
    check: String,
    passed: bool,
    detail: String,
}

fn ticks(rt: &Runtime, events: &NativeEvents, ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        rt.tick(events);
        std::thread::sleep(Duration::from_millis(80));
    }
    rt.tick(events);
}

fn listened(snapshot: &Snapshot) -> u64 {
    snapshot
        .journal
        .iter()
        .flat_map(|day| day.tracks.iter())
        .map(|track| track.listened_ms)
        .sum()
}

fn track<'a>(snapshot: &'a Snapshot, id: &str) -> Option<&'a TrackView> {
    snapshot
        .library
        .as_ref()?
        .works
        .iter()
        .flat_map(|work| work.tracks.iter())
        .find(|item| item.id == id)
}

fn work<'a>(snapshot: &'a Snapshot, id: &str) -> Option<&'a WorkView> {
    snapshot
        .library
        .as_ref()?
        .works
        .iter()
        .find(|item| item.id == id)
}

fn add(
    evidence: &mut Vec<Evidence>,
    failures: &mut u32,
    check: &str,
    passed: bool,
    detail: String,
) {
    println!(
        "[selftest] {} {check}: {detail}",
        if passed { "PASS" } else { "FAIL" }
    );
    if !passed {
        *failures += 1;
    }
    evidence.push(Evidence {
        check: check.to_string(),
        passed,
        detail,
    });
}

/// Debug-only playback-order exercise against a disposable library of three
/// real WAV tracks in one work. It starts the actual audio engine, waits for
/// track ends to be observed by `Runtime::tick`, and records what the public
/// snapshot exposed after each ending. Release builds contain none of this.
pub fn playmode_probe(directory: &Path) -> i32 {
    let library = directory.join("library");
    let mut failures = 0u32;
    let mut evidence = Vec::new();
    let events = NativeEvents::new(eframe::egui::Context::default());

    let prepare = |name: &str, mode: &str| -> Runtime {
        let profile = directory.join("profiles").join(name);
        let _ = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(&profile).unwrap();
        let state = serde_json::json!({
            "root": library.to_string_lossy(),
            "playMode": mode,
        });
        std::fs::write(profile.join("state.json"), state.to_string()).unwrap();
        let runtime = Runtime::new(Some(profile));
        // A brand-new profile opens its first work in the player's ordinary
        // autoplay state. Pause it before staging a position in these checks.
        if runtime.snapshot().playback.playing {
            runtime.toggle_play().unwrap();
        }
        runtime.tick(&events);
        // Let rodio's paused seek settle before the play assertion, as in the
        // existing real-audio selftest.
        runtime.seek(0.0).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        runtime.tick(&events);
        runtime
    };
    let record = |evidence: &mut Vec<Evidence>,
                  failures: &mut u32,
                  check: &str,
                  passed: bool,
                  detail: String| {
        println!(
            "[playmode-probe] {} {check}: {detail}",
            if passed { "PASS" } else { "FAIL" }
        );
        if !passed {
            *failures += 1;
        }
        evidence.push(Evidence {
            check: check.into(),
            passed,
            detail,
        });
    };
    let wait = |runtime: &Runtime,
                events: &NativeEvents,
                limit_ms: u64,
                predicate: &dyn Fn(&Snapshot) -> bool|
     -> (bool, Snapshot) {
        let start = Instant::now();
        loop {
            runtime.tick(events);
            let snapshot = runtime.snapshot();
            if predicate(&snapshot) {
                return (true, snapshot);
            }
            if start.elapsed() >= Duration::from_millis(limit_ms) {
                return (false, snapshot);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let playback = |snapshot: &Snapshot| {
        let p = &snapshot.playback;
        format!(
            "track={:?} playing={} position_ms={:.0} duration_ms={:.0} mode={} error={:?}",
            p.track_id, p.playing, p.position_ms, p.duration_ms, p.play_mode, p.error
        )
    };

    let runtime = prepare("list-loop", "list_loop");
    let initial = runtime.snapshot();
    let tracks: Vec<(String, String, String)> = initial
        .library
        .as_ref()
        .map(|library| {
            library
                .works
                .iter()
                .flat_map(|work| {
                    work.tracks
                        .iter()
                        .map(move |track| (work.id.clone(), track.id.clone(), track.title.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    record(
        &mut evidence,
        &mut failures,
        "fixture-scanned",
        tracks.len() == 3
            && initial
                .library
                .as_ref()
                .map_or(false, |l| l.works.len() == 1),
        format!(
            "works={} tracks={:?}",
            initial.library.as_ref().map_or(0, |l| l.works.len()),
            tracks.iter().map(|t| &t.2).collect::<Vec<_>>()
        ),
    );
    if tracks.len() != 3 {
        return 2;
    }
    let durations: Vec<f64> = tracks
        .iter()
        .map(|(_, id, _)| {
            let probe = runtime.snapshot();
            if probe.playback.track_id.as_deref() == Some(id) {
                probe.playback.duration_ms as f64
            } else {
                // Load each track at zero without playing; duration is then in
                // the next snapshot. Probe state is disposable.
                runtime.select_track(id).unwrap();
                runtime.snapshot().playback.duration_ms as f64
            }
        })
        .collect();
    record(
        &mut evidence,
        &mut failures,
        "real-wav-durations",
        durations == [24000.0, 28000.0, 32000.0],
        format!("{durations:?}"),
    );

    // List loop: the final track ends, the first track of the work resumes.
    // The duration probe has already loaded the third track and left it paused.
    assert_eq!(
        runtime.snapshot().playback.track_id.as_deref(),
        Some(tracks[2].1.as_str())
    );
    runtime.seek(durations[2] - 500.0).unwrap();
    ticks(&runtime, &events, 160);
    runtime.toggle_play().unwrap();
    let target = tracks[0].1.clone();
    let (ok, after) = wait(&runtime, &events, 5000, &|s| {
        s.playback.track_id.as_deref() == Some(&target) && s.playback.playing
    });
    record(
        &mut evidence,
        &mut failures,
        "list-loop-last-track-wraps-to-first-and-plays",
        ok && after.playback.play_mode == "list_loop" && after.playback.position_ms < 3500,
        playback(&after),
    );
    runtime.shutdown().unwrap();
    drop(runtime);

    // Repeat one: the track finishes and restarts from its own beginning.
    let runtime = prepare("repeat-one", "repeat_one");
    runtime.select_track(&tracks[1].1).unwrap();
    runtime.seek(durations[1] - 500.0).unwrap();
    ticks(&runtime, &events, 160);
    runtime.toggle_play().unwrap();
    let target = tracks[1].1.clone();
    let (ok, after) = wait(&runtime, &events, 5000, &|s| {
        s.playback.track_id.as_deref() == Some(&target)
            && s.playback.playing
            && s.playback.position_ms < 3500
    });
    record(
        &mut evidence,
        &mut failures,
        "repeat-one-restarts-the-same-track",
        ok && after.playback.play_mode == "repeat_one" && after.playback.position_ms < 3500,
        playback(&after),
    );
    runtime.shutdown().unwrap();
    drop(runtime);

    // Sequence: the final track stops at zero, ready for another play.
    let runtime = prepare("sequence", "sequence");
    runtime.select_track(&tracks[2].1).unwrap();
    runtime.seek(durations[2] - 500.0).unwrap();
    ticks(&runtime, &events, 160);
    runtime.toggle_play().unwrap();
    let target = tracks[2].1.clone();
    let (ok, after) = wait(&runtime, &events, 5000, &|s| {
        s.playback.track_id.as_deref() == Some(&target) && !s.playback.playing
    });
    record(
        &mut evidence,
        &mut failures,
        "sequence-last-track-stops-rewound",
        ok && after.playback.position_ms < 100 && after.playback.error.is_none(),
        playback(&after),
    );
    runtime.toggle_play().unwrap();
    let (replayed, after) = wait(&runtime, &events, 2500, &|s| {
        s.playback.playing && s.playback.position_ms > 250
    });
    record(
        &mut evidence,
        &mut failures,
        "sequence-stopped-track-can-be-played-again",
        replayed
            && after.playback.track_id.as_deref() == Some(&target)
            && after.playback.error.is_none(),
        playback(&after),
    );
    runtime.shutdown().unwrap();
    drop(runtime);

    // Shuffle: cross four real endings. The first three post-ending tracks
    // must be each of the three works once; the fourth begins the next round
    // and must not immediately repeat the just-finished track.
    let runtime = prepare("shuffle", "shuffle");
    let (started, first_snapshot) = wait(&runtime, &events, 2000, &|s| {
        s.playback.play_mode == "shuffle" && !s.playback.playing
    });
    record(
        &mut evidence,
        &mut failures,
        "shuffle-starts-paused-with-order-restored",
        started && first_snapshot.playback.track_id.is_some(),
        playback(&first_snapshot),
    );
    runtime.toggle_play().unwrap();
    let (playing, live) = wait(&runtime, &events, 2500, &|s| {
        s.playback.playing && s.playback.position_ms > 250
    });
    record(
        &mut evidence,
        &mut failures,
        "shuffle-actually-plays",
        playing && live.playback.error.is_none(),
        playback(&live),
    );
    let mut before = live.playback.track_id.clone().unwrap_or_default();
    let mut sequence = vec![before.clone()];
    for ending in 0..4 {
        let duration = runtime.snapshot().playback.duration_ms as f64;
        runtime.seek((duration - 500.0).max(0.0)).unwrap();
        ticks(&runtime, &events, 160);
        let previous = before.clone();
        let (ok, after) = wait(&runtime, &events, 5000, &|s| {
            s.playback.track_id.as_deref() != Some(&previous) && s.playback.playing
        });
        record(
            &mut evidence,
            &mut failures,
            &format!("shuffle-natural-ending-{}", ending + 1),
            ok && after.playback.error.is_none() && after.playback.position_ms < 4000,
            playback(&after),
        );
        if !ok {
            break;
        }
        before = after.playback.track_id.clone().unwrap_or_default();
        sequence.push(before.clone());
    }
    let first_round: std::collections::HashSet<&String> = sequence.iter().skip(1).take(3).collect();
    let all_tracks: std::collections::HashSet<&String> =
        tracks.iter().map(|(_, id, _)| id).collect();
    record(
        &mut evidence,
        &mut failures,
        "shuffle-three-real-endings-cover-every-track-once",
        sequence.len() >= 4 && first_round == all_tracks && sequence[3] != sequence[1],
        format!("observed_track_ids={sequence:?}"),
    );
    record(
        &mut evidence,
        &mut failures,
        "shuffle-wrap-does-not-immediately-repeat-the-finished-track",
        sequence.len() >= 5 && sequence.windows(2).all(|pair| pair[0] != pair[1]),
        format!(
            "post_wrap_sequence={:?}",
            sequence.iter().skip(3).collect::<Vec<_>>()
        ),
    );
    // Persist only in the disposable profile, then read it back on a new
    // Runtime to check the mode survives process-style restart.
    runtime.shutdown().unwrap();
    drop(runtime);
    let reopened = Runtime::new(Some(directory.join("profiles").join("shuffle")));
    record(
        &mut evidence,
        &mut failures,
        "shuffle-mode-survives-runtime-restart",
        reopened.snapshot().playback.play_mode == "shuffle",
        format!("mode={}", reopened.snapshot().playback.play_mode),
    );
    reopened.shutdown().unwrap();
    drop(reopened);

    let report = directory.join("playmode-probe.json");
    std::fs::write(
        &report,
        serde_json::to_string_pretty(&serde_json::json!({
            "failures": failures,
            "checks": evidence,
        }))
        .unwrap(),
    )
    .unwrap();
    println!(
        "[playmode-probe] DONE failures={failures} report={}",
        report.display()
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

/// Debug-only check against a disposable copy of real app state: use the same
/// Runtime snapshot that the Journal page renders, generate both formats and
/// write them through the tested replacement path. Never invokes a dialog.
pub fn export_probe(directory: &Path) -> i32 {
    let events = NativeEvents::new(eframe::egui::Context::default());
    let runtime = Runtime::new(Some(directory.to_path_buf()));
    let snapshot = runtime.snapshot();
    let now = std::time::SystemTime::now();
    let markdown = crate::exports::journal_to_markdown(&snapshot.journal, &snapshot.notes, now);
    let json = match crate::exports::journal_to_json(&snapshot.journal, &snapshot.notes, now) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("[export-probe] JSON generation failed: {error}");
            runtime.shutdown();
            return 1;
        }
    };
    let output = directory.join("native-exports");
    if let Err(error) = std::fs::create_dir_all(&output) {
        eprintln!("[export-probe] output directory: {error}");
        runtime.shutdown();
        return 1;
    }
    let md_path = output.join("journal.md");
    let json_path = output.join("journal.json");
    let written = crate::exports::write_export(&md_path, &markdown)
        .and_then(|_| crate::exports::write_export(&json_path, &json));
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&json);
    let value = parsed.as_ref().ok();
    let days = value
        .and_then(|v| v["days"].as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let tracks = value
        .and_then(|v| v["days"].as_array())
        .map(|a| {
            a.iter()
                .map(|d| d["tracks"].as_array().map(|t| t.len()).unwrap_or(0))
                .sum::<usize>()
        })
        .unwrap_or(0);
    let notes = value
        .and_then(|v| v["days"].as_array())
        .map(|a| {
            a.iter()
                .map(|d| d["notes"].as_array().map(|n| n.len()).unwrap_or(0))
                .sum::<usize>()
        })
        .unwrap_or(0);
    let ok = written.is_ok()
        && days == snapshot.journal.len()
        && tracks >= 1
        && notes >= 1
        && markdown.contains("# 幕间 · 聆听手账")
        && value
            .map(|v| v["format"] == "muran-listening-journal" && v["version"] == 1)
            .unwrap_or(false);
    println!("[export-probe] {} snapshotDays={} exportedDays={} exportedTracks={} exportedNotes={} markdownBytes={} jsonBytes={} paths={} / {}", if ok { "PASS" } else { "FAIL" }, snapshot.journal.len(), days, tracks, notes, markdown.len(), json.len(), md_path.display(), json_path.display());
    if let Err(error) = written {
        eprintln!("[export-probe] write failed: {error}");
    }
    runtime.shutdown();
    if ok {
        0
    } else {
        1
    }
}

/// Debug-only, against a disposable copy of real app state. Exercises the
/// production renderer on every saved note plus a no-illustration variant,
/// writes each PNG through the atomic saver, then decodes the actual files and
/// compares them with the in-memory raster used for the preview.
pub fn postcard_probe(directory: &Path) -> i32 {
    use sha2::Digest;
    let events = NativeEvents::new(eframe::egui::Context::default());
    let runtime = Runtime::new(Some(directory.to_path_buf()));
    let snapshot = runtime.snapshot();
    let output = directory.join("native-postcards");
    let mut entries = Vec::new();
    let mut ok = !snapshot.notes.is_empty();
    let mut failures = 0u32;
    if let Err(error) = std::fs::create_dir_all(&output) {
        eprintln!("[postcard-probe] output directory: {error}");
        let _ = runtime.shutdown();
        return 1;
    }
    let mut samples: Vec<(String, Annotation, bool)> = snapshot
        .notes
        .iter()
        .enumerate()
        .map(|(index, note)| {
            let had_artwork = note.artwork.as_deref().is_some_and(|path| !path.is_empty());
            (
                format!(
                    "note-{:02}-{}.png",
                    index + 1,
                    if had_artwork { "artwork" } else { "monogram" }
                ),
                note.clone(),
                had_artwork,
            )
        })
        .collect();
    if let Some(first) = snapshot.notes.first() {
        let mut fallback = first.clone();
        fallback.artwork = None;
        samples.push(("note-fallback-monogram.png".to_owned(), fallback, false));
        let mut missing = first.clone();
        missing.artwork = Some(
            directory
                .join("this-illustration-does-not-exist.png")
                .to_string_lossy()
                .into_owned(),
        );
        let rejected = crate::postcard::render_postcard(&missing).is_err();
        println!(
            "[postcard-probe] {} missingArtworkRejected={rejected}",
            if rejected { "PASS" } else { "FAIL" }
        );
        if !rejected {
            failures += 1;
        }
    }
    for (file, note, had_artwork) in samples {
        let result = crate::postcard::render_postcard(&note).and_then(|rendered| {
            let path = output.join(&file);
            crate::postcard::write_postcard(&path, &rendered.png)?;
            let on_disk = std::fs::read(&path).map_err(|error| error.to_string())?;
            let decoded = image::load_from_memory(&on_disk).map_err(|error| error.to_string())?.to_rgba8();
            let dimensions_match = decoded.width() == rendered.width && decoded.height() == rendered.height && rendered.width == 1200 && (900..=8000).contains(&rendered.height);
            let decoded_pixels_equal = decoded.as_raw() == &rendered.rgba;
            let opaque = decoded.as_raw().chunks_exact(4).all(|pixel| pixel[3] == 255);
            let preview_matches = decoded_pixels_equal && opaque;
            let valid = crate::postcard::validate_png(&on_disk).is_ok();
            let png_sha256 = format!("{:x}", sha2::Sha256::digest(&on_disk));
            let entry = serde_json::json!({
                "file": file, "noteId": note.id, "workTitle": note.work_title, "trackTitle": note.track_title,
                "hadArtwork": had_artwork, "width": rendered.width, "height": rendered.height,
                "rgbaBytes": rendered.rgba.len(), "pngBytes": on_disk.len(), "pngSha256": png_sha256,
                "validPngEnvelope": valid, "decodedDimensionsMatch": dimensions_match,
                "decodedPixelsEqualPreview": decoded_pixels_equal, "opaque": opaque
            });
            println!("[postcard-probe] {} {file} pixels={}x{} pngBytes={} pngSha256={png_sha256}", if dimensions_match && preview_matches && valid { "PASS" } else { "FAIL" }, rendered.width, rendered.height, on_disk.len());
            entries.push(entry);
            Ok(dimensions_match && preview_matches && valid)
        });
        match result {
            Ok(pass) => {
                if !pass {
                    failures += 1;
                }
            }
            Err(error) => {
                eprintln!("[postcard-probe] FAIL {file}: {error}");
                failures += 1;
            }
        }
    }
    ok &= failures == 0
        && entries.iter().any(|entry| entry["hadArtwork"] == true)
        && entries.iter().any(|entry| entry["hadArtwork"] == false);
    let manifest = serde_json::json!({ "passed": ok, "rendered": entries.len(), "failures": failures, "entries": entries });
    let manifest_path = output.join("probe.json");
    if let Err(error) = std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    ) {
        eprintln!("[postcard-probe] manifest write: {error}");
        ok = false;
    }
    println!(
        "[postcard-probe] {} notes={} rendered={} failures={} manifest={}",
        if ok { "PASS" } else { "FAIL" },
        snapshot.notes.len(),
        entries.len(),
        failures,
        manifest_path.display()
    );
    let _ = runtime.shutdown();
    if ok {
        0
    } else {
        1
    }
}

pub fn run(directory: &Path) -> i32 {
    let directory = PathBuf::from(directory);
    let events = NativeEvents::new(eframe::egui::Context::default());
    let mut evidence = Vec::new();
    let mut failures = 0u32;

    let mut rt = Runtime::new(Some(directory.clone()));
    let s0 = rt.snapshot();
    let all_tracks: Vec<&TrackView> = s0
        .library
        .as_ref()
        .map(|library| {
            library
                .works
                .iter()
                .flat_map(|work| work.tracks.iter())
                .collect()
        })
        .unwrap_or_default();
    add(
        &mut evidence,
        &mut failures,
        "scan finds two works and four real tracks",
        all_tracks.len() == 4 && s0.library.as_ref().map(|library| library.works.len()) == Some(2),
        format!(
            "tracks={} works={:?}",
            all_tracks.len(),
            s0.library.as_ref().map(|library| library
                .works
                .iter()
                .map(|work| work.title.clone())
                .collect::<Vec<_>>())
        ),
    );
    let original_id = s0.playback.track_id.clone().unwrap_or_default();
    let original = track(&s0, &original_id).expect("resumed original track should be in scan");
    let work_id = s0.playback.work_id.clone().unwrap_or_default();
    add(
        &mut evidence,
        &mut failures,
        "text subtitle sidecar is parsed automatically",
        original.cues.len() == 8 && original.subtitle_name.is_some(),
        format!(
            "cues={} subtitle={:?}",
            original.cues.len(),
            original.subtitle_name
        ),
    );
    let start_playing = s0.playback.playing && s0.playback.error.is_none();
    add(
        &mut evidence,
        &mut failures,
        "resume opens audio without an error",
        start_playing && s0.playback.duration_ms > 400_000,
        format!(
            "playing={} durationMs={} error={:?}",
            s0.playback.playing, s0.playback.duration_ms, s0.playback.error
        ),
    );

    let position_a = s0.playback.position_ms;
    let listen_a = listened(&s0);
    ticks(&rt, &events, 2100);
    let s1 = rt.snapshot();
    let position_b = s1.playback.position_ms;
    let listen_b = listened(&s1);
    add(
        &mut evidence,
        &mut failures,
        "real playback clock advances the position",
        position_b > position_a + 1200 && position_b < position_a + 5000,
        format!("{position_a} -> {position_b} ms over about 2.1 s"),
    );
    add(
        &mut evidence,
        &mut failures,
        "listening time is accumulated while audio runs",
        listen_b > listen_a + 1200,
        format!("{listen_a} -> {listen_b} ms"),
    );
    let caption_ok = s1
        .playback
        .caption
        .as_ref()
        .map(|caption| {
            caption.lines.iter().any(|line| line.contains("第三句"))
                && caption.start_ms == 8500
                && caption.end_ms == 14000
        })
        .unwrap_or(false);
    add(
        &mut evidence,
        &mut failures,
        "caption follows the playback position",
        caption_ok,
        format!(
            "position={} caption={:?}",
            s1.playback.position_ms, s1.playback.caption
        ),
    );

    rt.toggle_play().expect("pause");
    let paused = rt.snapshot();
    let paused_listen = listened(&paused);
    ticks(&rt, &events, 700);
    let paused_after = rt.snapshot();
    add(
        &mut evidence,
        &mut failures,
        "pause stops the clock and listening accumulation",
        !paused.playback.playing
            && !paused_after.playback.playing
            && paused_after
                .playback
                .position_ms
                .abs_diff(paused.playback.position_ms)
                < 100
            && listened(&paused_after) <= paused_listen + 20,
        format!(
            "position {} -> {}; listened {} -> {}; playing={}",
            paused.playback.position_ms,
            paused_after.playback.position_ms,
            paused_listen,
            listened(&paused_after),
            paused_after.playback.playing
        ),
    );

    rt.seek(5000.0).expect("seek");
    ticks(&rt, &events, 100);
    let seeked = rt.snapshot();
    let cue_second = seeked
        .playback
        .caption
        .as_ref()
        .map(|caption| caption.lines.iter().any(|line| line.contains("风从很远")))
        .unwrap_or(false);
    add(
        &mut evidence,
        &mut failures,
        "paused seek selects the second subtitle cue",
        cue_second && (4900..5300).contains(&seeked.playback.position_ms),
        format!(
            "position={} caption={:?}",
            seeked.playback.position_ms, seeked.playback.caption
        ),
    );
    rt.toggle_play().expect("resume after seek");
    ticks(&rt, &events, 650);
    let resumed = rt.snapshot();
    add(
        &mut evidence,
        &mut failures,
        "resume continues from the new position",
        resumed.playback.playing
            && resumed.playback.error.is_none()
            && resumed.playback.position_ms > 5100
            && resumed.playback.position_ms < 7000,
        format!(
            "position={} error={:?}",
            resumed.playback.position_ms, resumed.playback.error
        ),
    );

    if seeked.playback.caption.is_some() {
        rt.toggle_sentence_loop().expect("enable sentence loop");
        let looping = rt.snapshot();
        let lp = &looping.playback.sentence_loop;
        add(
            &mut evidence,
            &mut failures,
            "sentence loop activates the current cue from its lead-in",
            lp.active
                && lp.cue_index == Some(1)
                && lp.repeats == 2
                && looping.playback.position_ms >= 3500
                && looping.playback.position_ms <= 4300,
            format!(
                "loop={lp:?} position={} preferences={:?}",
                looping.playback.position_ms, looping.preferences.sentence
            ),
        );
        rt.sentence_step(1).expect("next sentence");
        ticks(&rt, &events, 100);
        let next_cue = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "next sentence moves and keeps the loop on the new cue",
            next_cue.playback.sentence_loop.active
                && next_cue.playback.sentence_loop.cue_index == Some(2)
                && next_cue.playback.position_ms >= 8200
                && next_cue.playback.position_ms <= 9100,
            format!(
                "loop={:?} position={} caption={:?}",
                next_cue.playback.sentence_loop,
                next_cue.playback.position_ms,
                next_cue.playback.caption
            ),
        );
        let changed = rt.set_sentence_settings(300, 450, 200, 3);
        let after_change = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "sentence settings clamp/record and re-anchor an active loop",
            changed.preferences.sentence.before_ms == 300
                && changed.preferences.sentence.after_ms == 450
                && changed.preferences.sentence.pause_ms == 200
                && changed.preferences.sentence.repeats == 3
                && after_change.playback.sentence_loop.active
                && after_change.playback.sentence_loop.cue_index == Some(2)
                && after_change.playback.sentence_loop.repeats == 3,
            format!(
                "settings={:?} loop={:?} changed_snapshot={}",
                after_change.preferences.sentence,
                after_change.playback.sentence_loop,
                changed.playback.sentence_loop.active
            ),
        );
        rt.toggle_sentence_loop().expect("disable sentence loop");
        let unlooped = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "sentence loop can be turned off",
            !unlooped.playback.sentence_loop.active && unlooped.playback.playing,
            format!(
                "loop={:?} playing={}",
                unlooped.playback.sentence_loop, unlooped.playback.playing
            ),
        );
    }

    rt.seek(5000.0).expect("seek for note");
    ticks(&rt, &events, 80);
    let offset_set = rt.nudge_offset(250.0);
    let offset_on = rt.snapshot();
    add(
        &mut evidence,
        &mut failures,
        "subtitle offset nudges and reports +250 ms",
        offset_set.is_ok()
            && track(&offset_on, &original_id)
                .map(|item| item.offset_ms == 250.0)
                .unwrap_or(false),
        format!(
            "trackOffset={:?}",
            track(&offset_on, &original_id).map(|item| item.offset_ms)
        ),
    );
    let reset = rt.reset_offset();
    let zero = track(&rt.snapshot(), &original_id)
        .map(|item| item.offset_ms == 0.0)
        .unwrap_or(false);
    rt.nudge_offset(250.0).expect("persist offset");
    add(
        &mut evidence,
        &mut failures,
        "subtitle offset resets and can be changed again",
        reset.is_ok()
            && zero
            && track(&rt.snapshot(), &original_id)
                .map(|item| item.offset_ms == 250.0)
                .unwrap_or(false),
        "0 -> +250, reset to 0, +250 again".into(),
    );

    let created = rt.add_note("自测旁注：风从远处来。").expect("add note");
    let new_id = created
        .notes
        .iter()
        .rev()
        .find(|note| note.note == "自测旁注：风从远处来。")
        .map(|note| note.id.clone())
        .unwrap_or_default();
    let created_note = created.notes.iter().find(|note| note.id == new_id).cloned();
    let note_line_anchored = created_note
        .as_ref()
        .map(|note| {
            note.line.contains("风从很远")
                && note.track_id == original_id
                && note.position_ms >= 4900.0
                && note.position_ms < 9000.0
        })
        .unwrap_or(false);
    add(
        &mut evidence,
        &mut failures,
        "a new note captures the playing moment and its subtitle line",
        created.notes.len() == 3 && note_line_anchored,
        format!(
            "count={} newId={new_id} line={:?} position={:?}",
            created.notes.len(),
            created_note.as_ref().map(|note| note.line.clone()),
            created_note.as_ref().map(|note| note.position_ms)
        ),
    );
    let edited = rt
        .update_note(&new_id, "自测旁注：已修改，仍回到这一句。")
        .expect("edit note");
    let edited_ok = edited
        .notes
        .iter()
        .any(|note| note.id == new_id && note.note == "自测旁注：已修改，仍回到这一句。");
    add(
        &mut evidence,
        &mut failures,
        "an existing note is edited in place",
        edited_ok && edited.notes.len() == 3,
        format!(
            "count={} newNote={:?}",
            edited.notes.len(),
            edited
                .notes
                .iter()
                .find(|note| note.id == new_id)
                .map(|note| note.note.clone())
        ),
    );

    rt.set_volume(0.31);
    rt.toggle_mute();
    rt.set_tone("original").expect("tone original");
    let _ = rt.set_glow(false, 0.31).expect("glow settings");
    let _ = rt.set_relief(false, 42.0).expect("relief settings");
    let _ = rt
        .set_auto_organize(false)
        .expect("auto organize preference");
    let prefs = rt.snapshot();
    let preferences_ok = (prefs.preferences.glow_intensity - 0.31).abs() < 0.001
        && !prefs.preferences.glow_enabled
        && (prefs.preferences.relief_depth - 42.0).abs() < 0.001
        && !prefs.preferences.relief_enabled
        && !prefs.preferences.auto_organize
        && (prefs.playback.volume - 0.31).abs() < 0.001
        && prefs.playback.muted
        && prefs.playback.tone == "original";
    add(
        &mut evidence,
        &mut failures,
        "audio, tone and visual preferences update live",
        preferences_ok,
        format!(
            "playback volume={} muted={} tone={}; preferences={:?}",
            prefs.playback.volume, prefs.playback.muted, prefs.playback.tone, prefs.preferences
        ),
    );

    let mut synth_art: Option<String> = None;
    let synth = s0.library.as_ref().and_then(|library| {
        library
            .works
            .iter()
            .find(|item| item.title.contains("风的练习"))
            .cloned()
    });
    if let Some(synth_work) = synth {
        let synth_id = synth_work.id.clone();
        let synth_tracks = synth_work.tracks.clone();
        let mut chosen_art = None;
        if synth_work.artworks.len() >= 2 {
            let chosen = synth_work
                .artworks
                .iter()
                .find(|art| synth_work.selected_art.as_deref() != Some(art.as_str()))
                .cloned();
            if let Some(chosen) = chosen {
                let result = rt.select_art(&synth_id, &chosen).expect("select artwork");
                let art_ok = work(&result, &synth_id)
                    .map(|item| item.selected_art.as_deref() == Some(chosen.as_str()))
                    .unwrap_or(false);
                add(
                    &mut evidence,
                    &mut failures,
                    "a second artwork can be selected for a work",
                    art_ok,
                    format!(
                        "artworks={} chosen={}",
                        synth_work.artworks.len(),
                        Path::new(&chosen)
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("?")
                    ),
                );
                chosen_art = Some(chosen);
            }
        }
        rt.select_work(&synth_id)
            .expect("select synthesized WAV work");
        let wav_a = rt.snapshot();
        ticks(&rt, &events, 1400);
        let wav_b = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "synthesized WAV decodes, plays and advances",
            wav_b.playback.work_id.as_deref() == Some(synth_id.as_str())
                && wav_b.playback.track_id.as_deref() == Some(synth_tracks[0].id.as_str())
                && wav_b.playback.duration_ms >= 23_900
                && wav_b.playback.duration_ms <= 24_100
                && wav_b.playback.position_ms > wav_a.playback.position_ms + 700
                && wav_b.playback.error.is_none(),
            format!(
                "work={:?} track={:?} duration={} position {} -> {} error={:?}",
                wav_b.playback.work_id,
                wav_b.playback.track_id,
                wav_b.playback.duration_ms,
                wav_a.playback.position_ms,
                wav_b.playback.position_ms,
                wav_b.playback.error
            ),
        );
        if synth_tracks.len() >= 2 {
            rt.select_track(&synth_tracks[1].id)
                .expect("switch WAV track");
            ticks(&rt, &events, 500);
            let second = rt.snapshot();
            add(
                &mut evidence,
                &mut failures,
                "switching tracks opens the next WAV at its own duration",
                second.playback.track_id.as_deref() == Some(synth_tracks[1].id.as_str())
                    && second.playback.duration_ms >= 27_900
                    && second.playback.duration_ms <= 28_100
                    && second.playback.position_ms < 5000
                    && second.playback.error.is_none(),
                format!(
                    "track={:?} duration={} position={} error={:?}",
                    second.playback.track_id,
                    second.playback.duration_ms,
                    second.playback.position_ms,
                    second.playback.error
                ),
            );
        }
        rt.select_work(&work_id).expect("return to original work");
        ticks(&rt, &events, 300);
        let back = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "selecting the original work returns to its MP3",
            back.playback.track_id.as_deref() == Some(original_id.as_str())
                && back.playback.playing
                && back.playback.error.is_none(),
            format!(
                "track={:?} playing={} position={}",
                back.playback.track_id, back.playback.playing, back.playback.position_ms
            ),
        );
        synth_art = chosen_art.clone();
        if rt.snapshot().playback.playing {
            rt.toggle_play().expect("pause before journal edits");
        }
        let before_delete = rt.snapshot();
        let remaining_seed = before_delete
            .journal
            .iter()
            .any(|day| day.date == "2026-12-20");
        let delete_day = rt
            .delete_journal_day("2026-12-20")
            .expect("delete one journal day");
        let after_delete = rt.snapshot();
        add(
            &mut evidence,
            &mut failures,
            "deleting one journal day keeps the other day and all notes",
            remaining_seed
                && delete_day
                    .journal
                    .iter()
                    .all(|day| day.date != "2026-12-20")
                && !delete_day.journal.is_empty()
                && delete_day.notes.len() == 3,
            format!(
                "datesBefore={:?} datesAfter={:?} notes={}",
                before_delete
                    .journal
                    .iter()
                    .map(|day| day.date.clone())
                    .collect::<Vec<_>>(),
                delete_day
                    .journal
                    .iter()
                    .map(|day| day.date.clone())
                    .collect::<Vec<_>>(),
                delete_day.notes.len()
            ),
        );
        let _ = after_delete;
    }

    rt.shutdown().expect("shutdown first runtime");
    drop(rt);

    let mut rt = Runtime::new(Some(directory.clone()));
    let reloaded = rt.snapshot();
    let prefs = &reloaded.preferences;
    let pref_roundtrip = (reloaded.playback.volume - 0.31).abs() < 0.001
        && reloaded.playback.muted
        && reloaded.playback.tone == "original"
        && !prefs.glow_enabled
        && (prefs.glow_intensity - 0.31).abs() < 0.001
        && !prefs.relief_enabled
        && (prefs.relief_depth - 42.0).abs() < 0.001
        && !prefs.auto_organize
        && prefs.sentence.before_ms == 300
        && prefs.sentence.after_ms == 450
        && prefs.sentence.pause_ms == 200
        && prefs.sentence.repeats == 3;
    add(
        &mut evidence,
        &mut failures,
        "after runtime shutdown and reload preferences match the saved state",
        pref_roundtrip,
        format!(
            "playback volume={} muted={} tone={}; preferences={prefs:?}",
            reloaded.playback.volume, reloaded.playback.muted, reloaded.playback.tone
        ),
    );
    let restored_note = reloaded
        .notes
        .iter()
        .find(|note| note.id == new_id)
        .cloned();
    add(
        &mut evidence,
        &mut failures,
        "edited note and removed journal day survive reload",
        restored_note
            .as_ref()
            .map(|note| note.note == "自测旁注：已修改，仍回到这一句。")
            .unwrap_or(false)
            && reloaded.journal.iter().all(|day| day.date != "2026-12-20")
            && reloaded.journal.iter().any(|day| day.date == "2026-12-21"),
        format!(
            "note={:?} dates={:?}",
            restored_note.as_ref().map(|note| note.note.clone()),
            reloaded
                .journal
                .iter()
                .map(|day| day.date.clone())
                .collect::<Vec<_>>()
        ),
    );
    add(
        &mut evidence,
        &mut failures,
        "the chosen subtitle offset survives reload",
        track(&reloaded, &original_id)
            .map(|item| item.offset_ms == 250.0)
            .unwrap_or(false),
        format!(
            "offset={:?}",
            track(&reloaded, &original_id).map(|item| item.offset_ms)
        ),
    );
    if let Some(chosen) = synth_art.as_ref() {
        add(
            &mut evidence,
            &mut failures,
            "the selected artwork survives reload",
            reloaded
                .library
                .as_ref()
                .and_then(|library| {
                    library
                        .works
                        .iter()
                        .find(|item| item.title.contains("风的练习"))
                })
                .map(|item| item.selected_art.as_deref() == Some(chosen.as_str()))
                .unwrap_or(false),
            format!("selected={:?}", chosen),
        );
    }
    let rescanned = rt.rescan();
    add(
        &mut evidence,
        &mut failures,
        "rescan succeeds without dropping the collection",
        rescanned
            .as_ref()
            .map(|snapshot| snapshot.library.as_ref().map(|library| library.works.len()) == Some(2))
            .unwrap_or(false),
        match &rescanned {
            Ok(snapshot) => format!(
                "works={}",
                snapshot
                    .library
                    .as_ref()
                    .map(|library| library.works.len())
                    .unwrap_or(0)
            ),
            Err(error) => error.clone(),
        },
    );
    let jump = rt.jump_to_note(&new_id);
    if let Ok(jump) = &jump {
        let wanted = restored_note
            .as_ref()
            .map(|note| note.position_ms)
            .unwrap_or(0.0);
        let distance = (jump.playback.position_ms as f64 - wanted).abs();
        add(
            &mut evidence,
            &mut failures,
            "jump to note returns to its track and moment",
            jump.playback.track_id.as_deref() == Some(original_id.as_str()) && distance < 1500.0,
            format!(
                "position={} noteAt={} distance={distance}",
                jump.playback.position_ms, wanted
            ),
        );
    } else {
        add(
            &mut evidence,
            &mut failures,
            "jump to note returns to its track and moment",
            false,
            format!("{:?}", jump.err()),
        );
    }
    if rt.snapshot().playback.playing {
        rt.toggle_play().expect("pause after jump");
    }
    let removed = rt.delete_note(&new_id).expect("delete note");
    add(
        &mut evidence,
        &mut failures,
        "deleting a note removes only that note",
        removed.notes.len() == 2 && removed.notes.iter().all(|note| note.id != new_id),
        format!(
            "count={} remainingIds={:?}",
            removed.notes.len(),
            removed
                .notes
                .iter()
                .map(|note| note.id.clone())
                .collect::<Vec<_>>()
        ),
    );
    rt.shutdown().expect("shutdown second runtime");
    drop(rt);

    let mut rt = Runtime::new(Some(directory.clone()));
    let after_delete = rt.snapshot();
    add(
        &mut evidence,
        &mut failures,
        "deleted note stays removed after reload",
        after_delete.notes.iter().all(|note| note.id != new_id) && after_delete.notes.len() == 2,
        format!("count={}", after_delete.notes.len()),
    );
    if rt.snapshot().playback.playing {
        rt.toggle_play().expect("pause before clearing journal");
    }
    let cleared = rt.clear_journal().expect("clear journal");
    add(
        &mut evidence,
        &mut failures,
        "clear journal empties diary entries but not notes",
        cleared.journal.is_empty() && cleared.notes.len() == 2,
        format!(
            "days={} notes={}",
            cleared.journal.len(),
            cleared.notes.len()
        ),
    );
    rt.shutdown().expect("shutdown third runtime");
    drop(rt);

    let mut rt = Runtime::new(Some(directory.clone()));
    let final_snapshot = rt.snapshot();
    add(
        &mut evidence,
        &mut failures,
        "cleared journal stays empty after reload",
        final_snapshot.journal.is_empty(),
        format!("days={}", final_snapshot.journal.len()),
    );
    if final_snapshot.playback.playing {
        rt.toggle_play().expect("pause before deletion");
    }
    if let Some(synth) = final_snapshot
        .library
        .as_ref()
        .and_then(|library| {
            library
                .works
                .iter()
                .find(|item| item.title.contains("风的练习"))
        })
        .cloned()
    {
        let target_dir = PathBuf::from(&synth.directory);
        let intact_audio = original.audio_path.clone();
        let original_exists_before = Path::new(&intact_audio).exists();
        let outcome = rt.delete_work(&synth.id);
        match outcome {
            Ok(outcome) => {
                let left = outcome
                    .snapshot
                    .library
                    .as_ref()
                    .map(|library| library.works.len())
                    .unwrap_or(0);
                add(&mut evidence, &mut failures, "confirmed move-out removes only the chosen work folder", left == 1 && !target_dir.exists() && original_exists_before && Path::new(&intact_audio).exists() && outcome.snapshot.notes.len() == 2, format!("worksLeft={left} removedFolder={} originalAudioIntact={} cleanupWarning={:?}", !target_dir.exists(), Path::new(&intact_audio).exists(), outcome.cleanup_warning));
                let playing = outcome.snapshot.playback.track_id.as_deref()
                    == Some(original_id.as_str())
                    && outcome.snapshot.playback.error.is_none();
                add(
                    &mut evidence,
                    &mut failures,
                    "the surviving playing track is still selected without error",
                    playing,
                    format!(
                        "track={:?} error={:?}",
                        outcome.snapshot.playback.track_id, outcome.snapshot.playback.error
                    ),
                );
            }
            Err(error) => add(
                &mut evidence,
                &mut failures,
                "confirmed move-out removes only the chosen work folder",
                false,
                error,
            ),
        }
        rt.shutdown().expect("shutdown fourth runtime");
        drop(rt);
        let final_check = Runtime::new(Some(directory.clone())).snapshot();
        add(
            &mut evidence,
            &mut failures,
            "after reload only the untouched work remains",
            final_check
                .library
                .as_ref()
                .map(|library| library.works.len())
                == Some(1)
                && !target_dir.exists(),
            format!(
                "works={} removedFolder={}",
                final_check
                    .library
                    .as_ref()
                    .map(|library| library.works.len())
                    .unwrap_or(0),
                !target_dir.exists()
            ),
        );
    }

    #[derive(Serialize)]
    struct Report<'a> {
        passed: u32,
        failed: u32,
        checks: &'a [Evidence],
    }
    let report = Report {
        passed: evidence.len() as u32 - failures,
        failed: failures,
        checks: &evidence,
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        let _ = std::fs::write(directory.join("selftest-report.json"), json);
    }
    println!(
        "[selftest] SUMMARY passed={} failed={}",
        evidence.len() as u32 - failures,
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

/// Debug-only real-network exercise of the catalogue import, pointed at a
/// disposable library with no user files. The download URL and every byte
/// checked here are the production catalogue and production worker.
pub fn network(directory: &Path) -> i32 {
    use crate::backend::classical::{self, ClassicalManager};
    use sha2::{Digest, Sha256};

    let directory = PathBuf::from(directory);
    let events = NativeEvents::new(eframe::egui::Context::default());
    let mut evidence = Vec::new();
    let mut failures = 0u32;
    let mut rt = Runtime::new(Some(directory.clone()));
    let root = match rt.classical_root() {
        Ok(root) => root,
        Err(error) => {
            add(
                &mut evidence,
                &mut failures,
                "network fixture has its own empty library",
                false,
                error,
            );
            return write_network_report(&directory, &evidence, failures);
        }
    };
    let initial_count = rt
        .snapshot()
        .library
        .as_ref()
        .map(|library| library.works.len())
        .unwrap_or(0);
    let fixtures = std::fs::canonicalize("E:\\muran-native-fixtures").unwrap_or_default();
    add(
        &mut evidence,
        &mut failures,
        "network checks start from an empty disposable library",
        initial_count == 0 && root.starts_with(&fixtures) && root != fixtures,
        format!("root={} works={initial_count}", root.display()),
    );

    let manager = ClassicalManager::new();
    let catalogue = classical::catalog();
    let cancelled_edition = catalogue
        .editions
        .iter()
        .find(|edition| edition.id == "goldberg")
        .expect("cancellable edition");
    let cancellation_start = manager.start(events.clone(), rt.clone(), &cancelled_edition.id);
    add(
        &mut evidence,
        &mut failures,
        "a real classical import starts in its own worker",
        cancellation_start
            .as_ref()
            .is_ok_and(|progress| progress.phase == "downloading"),
        format!(
            "start={:?}",
            cancellation_start.as_ref().map(|progress| (
                &progress.phase,
                progress.bytes_done,
                progress.total_bytes
            ))
        ),
    );

    // Wait until real network bytes have arrived; cancelling at zero bytes
    // would not prove that a partially received album is cleaned up.
    let before_cancel_deadline = Instant::now() + Duration::from_secs(15);
    let mut before_cancel = 0u64;
    while Instant::now() < before_cancel_deadline {
        rt.tick(&events);
        let Some(progress) = manager.progress() else {
            break;
        };
        before_cancel = progress.bytes_done;
        if progress.bytes_done >= 131_072 || !manager.is_active() {
            break;
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    let cancel_call = manager.cancel(&events, &cancelled_edition.id);
    let mut cancelled = None;
    let cancel_deadline = Instant::now() + Duration::from_secs(40);
    while Instant::now() < cancel_deadline {
        rt.tick(&events);
        if !manager.is_active() {
            cancelled = manager.progress();
            break;
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    let cancel_clean = cancelled
        .as_ref()
        .is_some_and(|progress| progress.phase == "cancelled" && progress.error.is_none());
    let targets_clean = !root.join(&cancelled_edition.folder).exists()
        && !root
            .join(classical::STAGING_DIR)
            .join(&cancelled_edition.id)
            .exists();
    add(&mut evidence, &mut failures, "cancelling a partial network album removes only its staging", cancel_call.is_ok() && before_cancel > 0 && cancel_clean && targets_clean && rt.snapshot().library.as_ref().map(|library| library.works.len()).unwrap_or(0) == 0, format!("receivedBeforeCancel={before_cancel} cancelCall={:?} terminal={:?} albumFolderRemoved={} stagingRemoved={} works=0", cancel_call.as_ref().map(|progress| progress.phase.clone()).map_err(|error| error.clone()), cancelled.as_ref().map(|progress| (&progress.phase, progress.bytes_done, &progress.error)), !root.join(&cancelled_edition.folder).exists(), !root.join(classical::STAGING_DIR).join(&cancelled_edition.id).exists()));

    let edition = catalogue
        .editions
        .iter()
        .find(|edition| edition.id == "steppes")
        .cloned()
        .expect("small real album");
    let target = root.join(&edition.folder);
    let started = Instant::now();
    let mut last_phase = String::new();
    let mut phase_trace = Vec::<String>::new();
    let mut peak_bytes = 0u64;
    let mut partial_was_hidden = false;
    let mut partial_staging_seen = false;
    let started_result = manager.start(events.clone(), rt.clone(), &edition.id);
    add(
        &mut evidence,
        &mut failures,
        "the smallest real album begins downloading",
        started_result
            .as_ref()
            .is_ok_and(|progress| progress.phase == "downloading")
            && edition.total_bytes == 10_682_880,
        format!(
            "bytes={} tracks={} start={:?}",
            edition.total_bytes,
            edition.tracks.len(),
            started_result
                .as_ref()
                .map(|progress| (&progress.phase, progress.total_bytes))
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(210);
    while Instant::now() < deadline && manager.is_active() {
        rt.tick(&events);
        if let Some(progress) = manager.progress() {
            peak_bytes = peak_bytes.max(progress.bytes_done);
            if progress.phase != last_phase {
                last_phase = progress.phase.clone();
                let line = format!(
                    "{} {}/{} bytes tracks {}/{}",
                    progress.phase,
                    progress.bytes_done,
                    progress.total_bytes,
                    progress.tracks_done,
                    progress.total_tracks
                );
                println!(
                    "[selftest-net] {:>6.1}s {line}",
                    started.elapsed().as_secs_f64()
                );
                phase_trace.push(line);
            }
            if progress.phase == "downloading"
                && progress.bytes_done > 0
                && progress.bytes_done < progress.total_bytes
            {
                let works = rt
                    .snapshot()
                    .library
                    .as_ref()
                    .map(|library| library.works.len())
                    .unwrap_or(0);
                if works == 0 && !target.exists() {
                    partial_was_hidden = true;
                }
                if root.join(classical::STAGING_DIR).join(&edition.id).is_dir() {
                    partial_staging_seen = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    rt.tick(&events);
    let elapsed = started.elapsed().as_secs_f64();
    let downloaded = manager.progress();
    let done = downloaded.as_ref().is_some_and(|progress| {
        progress.phase == "done"
            && progress.error.is_none()
            && progress.bytes_done == edition.total_bytes
            && progress.tracks_done == edition.tracks.len()
            && progress.work_id.is_some()
    });
    add(&mut evidence, &mut failures, "real album download reaches the validated installed state", done, format!("elapsed={elapsed:.1}s peakReportedBytes={peak_bytes} terminal={:?} trace={phase_trace:?}", downloaded.as_ref().map(|progress| (&progress.phase, progress.bytes_done, progress.total_bytes, progress.tracks_done, progress.total_tracks, &progress.work_id, &progress.error))));
    add(&mut evidence, &mut failures, "partial data stays hidden in staging until the album is complete", partial_was_hidden && partial_staging_seen && !root.join(classical::STAGING_DIR).exists(), format!("hiddenPartialSeen={partial_was_hidden} stagingWithPartialSeen={partial_staging_seen} stagingRemoved={} targetExists={}", !root.join(classical::STAGING_DIR).exists(), target.exists()));

    let audio_path = target.join(&edition.tracks[0].filename);
    let disk_audio = std::fs::read(&audio_path).unwrap_or_default();
    let disk_digest = format!("{:x}", Sha256::digest(&disk_audio));
    let names: Vec<String> = std::fs::read_dir(&target)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    let files_present = disk_audio.len() as u64 == edition.tracks[0].bytes
        && disk_digest == edition.tracks[0].sha256
        && names.iter().any(|name| name == "cover.png")
        && names.iter().any(|name| name == "OPEN-CLASSICAL.txt")
        && names
            .iter()
            .any(|name| name == ".muran-open-classical.json");
    add(
        &mut evidence,
        &mut failures,
        "on-disk audio matches the catalogue length and SHA-256 with attribution and sleeve",
        files_present,
        format!(
            "audioBytes={} expected={} sha256={} expected={} files={names:?}",
            disk_audio.len(),
            edition.tracks[0].bytes,
            disk_digest,
            edition.tracks[0].sha256
        ),
    );

    let work_id = downloaded
        .as_ref()
        .and_then(|progress| progress.work_id.clone())
        .unwrap_or_default();
    let after_download = rt.snapshot();
    let catalogue_after = classical::catalog_view(Some(&root));
    let marked_installed = catalogue_after
        .editions
        .iter()
        .find(|item| item.id == edition.id)
        .and_then(|item| item.installed_work_id.as_ref())
        == Some(&work_id);
    add(
        &mut evidence,
        &mut failures,
        "the completed album enters the real library and catalogue as installed",
        after_download
            .library
            .as_ref()
            .map(|library| library.works.len())
            == Some(1)
            && work(&after_download, &work_id).is_some_and(|work| work.tracks.len() == 1)
            && marked_installed,
        format!(
            "works={:?} installedWorkId={:?} markedInstalled={marked_installed}",
            after_download.library.as_ref().map(|library| library
                .works
                .iter()
                .map(|work| (&work.id, &work.title, work.tracks.len()))
                .collect::<Vec<_>>()),
            work_id
        ),
    );

    let mut playback_ok = false;
    let mut playback_detail = String::new();
    match rt.select_work(&work_id) {
        Ok(_) => {
            if !rt.snapshot().playback.playing {
                let _ = rt.toggle_play();
            }
            let before = rt.snapshot();
            let before_listened = listened(&before);
            ticks(&rt, &events, 1700);
            let playing = rt.snapshot();
            let after_listened = listened(&playing);
            playback_ok = playing.playback.playing
                && playing.playback.error.is_none()
                && playing.playback.position_ms > before.playback.position_ms + 900
                && playing.playback.duration_ms > 400_000
                && after_listened > before_listened + 900;
            playback_detail = format!(
                "track={:?} position={} -> {} duration={} error={:?} listened={} -> {}",
                before.playback.track_id,
                before.playback.position_ms,
                playing.playback.position_ms,
                playing.playback.duration_ms,
                playing.playback.error,
                before_listened,
                after_listened
            );
            if playing.playback.playing {
                let _ = rt.toggle_play();
            }
        }
        Err(error) => playback_detail = error,
    }
    add(
        &mut evidence,
        &mut failures,
        "the downloaded MP3 opens and really plays for 1.7 seconds",
        playback_ok,
        playback_detail,
    );
    let duplicate = manager.start(events.clone(), rt.clone(), &edition.id);
    add(
        &mut evidence,
        &mut failures,
        "an installed album is not downloaded twice",
        duplicate.is_err(),
        format!("secondStart={duplicate:?}"),
    );
    if let Err(error) = rt.shutdown() {
        add(
            &mut evidence,
            &mut failures,
            "network runtime shuts down cleanly",
            false,
            error,
        );
    }
    drop(rt);
    drop(manager);

    let mut restarted = Runtime::new(Some(directory.clone()));
    let reloaded = restarted.snapshot();
    let reloaded_works = reloaded
        .library
        .as_ref()
        .map(|library| library.works.len())
        .unwrap_or(0);
    add(
        &mut evidence,
        &mut failures,
        "the downloaded album is still in the library after a fresh runtime load",
        reloaded_works == 1 && work(&reloaded, &work_id).is_some(),
        format!(
            "works={reloaded_works} work={:?} error={:?}",
            work(&reloaded, &work_id).map(|work| (&work.id, &work.title, work.tracks.len())),
            reloaded.playback.error
        ),
    );
    if reloaded.playback.playing {
        let _ = restarted.toggle_play();
    }
    let _ = restarted.shutdown();
    drop(restarted);
    write_network_report(&directory, &evidence, failures)
}

/// Exercises the same shared inbox functions the native window calls. No
/// synthetic directory or CDN is involved: both responses come from asmr.one.
fn directory_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let Ok(kind) = entry.file_type() else {
                return 0;
            };
            if kind.is_dir() {
                directory_bytes(&entry.path())
            } else {
                entry.metadata().map(|value| value.len()).unwrap_or(0)
            }
        })
        .sum()
}

fn partial_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                partial_bytes(&path)
            } else if path
                .extension()
                .is_some_and(|extension| extension == "part")
            {
                entry.metadata().map(|value| value.len()).unwrap_or(0)
            } else {
                0
            }
        })
        .sum()
}

/// A real inbox round trip: anonymous directory lookup, choosing the MP3
/// edition, starting a huge WAV task only to cancel it, then pausing the MP3,
/// resuming it, validating its files, entering the library and playing it.
pub fn inbox_roundtrip(directory: &Path) -> i32 {
    let rt = Runtime::new(Some(directory.to_path_buf()));
    let events = NativeEvents::new(egui::Context::default());
    let mut evidence = Vec::new();
    let mut failures = 0u32;
    let initial = rt.snapshot();
    let root = PathBuf::from(initial.root.clone().unwrap_or_default());
    let expected_root = directory
        .parent()
        .map(|parent| parent.join("root"))
        .unwrap_or_default();
    let fixtures = std::fs::canonicalize("E:\\muran-native-fixtures").unwrap_or_default();
    let canonical_root = std::fs::canonicalize(&root).unwrap_or_default();
    let root_ok = std::fs::canonicalize(&expected_root).ok() == Some(canonical_root.clone())
        && canonical_root.starts_with(&fixtures);
    add(
        &mut evidence,
        &mut failures,
        "real inbox test uses a separate empty library",
        root_ok
            && initial
                .library
                .as_ref()
                .map(|library| library.works.is_empty())
                .unwrap_or(false)
            && rt.transfers().is_empty(),
        format!(
            "root={} works={}",
            root.display(),
            initial
                .library
                .as_ref()
                .map(|library| library.works.len())
                .unwrap_or(0)
        ),
    );
    let reference = "RJ01717220";
    let inspection = rt.inspect_transfer(reference);
    let mut inspection_ok = false;
    let mut selected_option = None;
    let mut huge_option = None;
    if let Ok(value) = &inspection {
        inspection_ok = value.work_id == reference
            && value.options.len() == 4
            && value.options.iter().any(|option| option.format == "MP3");
        selected_option = value
            .options
            .iter()
            .find(|option| option.format == "MP3")
            .map(|option| option.id.clone());
        huge_option = value
            .options
            .iter()
            .max_by_key(|option| option.total_bytes)
            .map(|option| option.id.clone());
        println!(
            "[inbox-roundtrip] inspect work={} options={} mp3Bytes={} wavBytes={}",
            value.work_id,
            value.options.len(),
            value
                .options
                .iter()
                .find(|option| option.format == "MP3")
                .map(|option| option.total_bytes)
                .unwrap_or(0),
            value
                .options
                .iter()
                .max_by_key(|option| option.total_bytes)
                .map(|option| option.total_bytes)
                .unwrap_or(0)
        );
    }
    add(
        &mut evidence,
        &mut failures,
        "real guest directory returns the work, four quality choices and cover extras",
        inspection_ok,
        match &inspection {
            Ok(value) => format!(
                "work={} options={} formats={:?} extraImages={:?}",
                value.work_id,
                value.options.len(),
                value
                    .options
                    .iter()
                    .map(|option| option.format.clone())
                    .collect::<Vec<_>>(),
                value
                    .options
                    .iter()
                    .map(|option| option.extras.images)
                    .collect::<Vec<_>>()
            ),
            Err(error) => error.clone(),
        },
    );

    // A very large WAV selection lets us stop a real incoming body quickly.
    let cancellation = (|| -> Result<(String, u64, bool, String, bool), String> {
        let option_id = huge_option
            .clone()
            .ok_or_else(|| "没有大文件方案".to_string())?;
        let plan = rt.plan_transfer(reference, &option_id)?;
        if plan.total_bytes < 1_500_000_000 {
            return Err("没有选择到足够大的测试计划".into());
        }
        let started = rt.begin_transfer(&events, plan.clone())?;
        let mut seen = 0u64;
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut terminal = String::new();
        while Instant::now() < deadline {
            rt.tick(&events);
            if let Some(view) = rt
                .transfers()
                .into_iter()
                .find(|view| view.id == started.id)
            {
                seen = seen.max(view.done_bytes);
                if view.status == "failed" {
                    terminal = format!("failed: {:?}", view.error);
                    break;
                }
                if view.status == "downloading" && viewed_done(&view) && view.error.is_none() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        let before = rt
            .transfers()
            .into_iter()
            .find(|view| view.id == started.id)
            .ok_or_else(|| "任务视图消失".to_string())?;
        let cancel_sent = if before.status == "downloading" && seen > 0 {
            rt.cancel_transfer(&before.id)?;
            true
        } else {
            false
        };
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut final_view = before.clone();
        while Instant::now() < deadline {
            rt.tick(&events);
            if let Some(view) = rt
                .transfers()
                .into_iter()
                .find(|view| view.id == started.id)
            {
                final_view = view;
                if final_view.status == "cancelled" || final_view.status == "failed" {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        let staging = root.join(crate::download::INCOMING_DIR).join(&started.id);
        let folder = root.join(&plan.folder_name);
        let cleaned = !staging.exists() && !folder.exists();
        let detail = format!("planBytes={} label={} peakBytes={} status={} error={:?} cancelSent={cancel_sent} stagingExists={} folderExists={} cleaned={cleaned} {terminal}", plan.total_bytes, plan.option_label, seen, final_view.status, final_view.error, staging.exists(), folder.exists());
        println!("[inbox-roundtrip] cancel {detail}");
        let dismissed = rt.dismiss_transfer(&started.id).is_ok() && rt.transfers().is_empty();
        let ok = cancel_sent
            && final_view.status == "cancelled"
            && final_view.error.is_none()
            && seen > 0
            && cleaned
            && dismissed;
        Ok((
            detail.clone(),
            seen,
            ok,
            format!("cancel detail {detail} dismissed={dismissed}"),
            cleaned,
        ))
    })();
    match cancellation {
        Ok((_, _, ok, detail, _)) => add(
            &mut evidence,
            &mut failures,
            "cancelling a real partial WAV removes hidden staging and leaves no work folder",
            ok,
            detail,
        ),
        Err(error) => add(
            &mut evidence,
            &mut failures,
            "cancelling a real partial WAV removes hidden staging and leaves no work folder",
            false,
            error,
        ),
    }

    let option_id = selected_option.unwrap_or_default();
    let plan = match rt.plan_transfer(reference, &option_id) {
        Ok(plan) => plan,
        Err(error) => {
            add(
                &mut evidence,
                &mut failures,
                "MP3 plan matches the real directory",
                false,
                error,
            );
            return write_inbox_report(directory, &evidence, failures);
        }
    };
    let sum: u64 = plan.files.iter().map(|file| file.size).sum();
    let audio = plan
        .files
        .iter()
        .filter(|file| file.relative_path.starts_with("音频/"))
        .count();
    let plan_ok = plan.folder_name == reference
        && plan.total_bytes == sum
        && audio == plan.audio_file_count as usize
        && audio == 6
        && plan.files.len() == 8
        && plan
            .files
            .iter()
            .all(|file| file.size > 0 && !file.url.contains('?'));
    add(
        &mut evidence,
        &mut failures,
        "MP3 plan contains six audio files and two sleeves with exact total size",
        plan_ok,
        format!(
            "folder={} audio={} extras={} files={} bytes={}",
            plan.folder_name,
            audio,
            plan.files.len() - audio,
            plan.files.len(),
            plan.total_bytes
        ),
    );
    let receive_started = Instant::now();
    let started = match rt.begin_transfer(&events, plan.clone()) {
        Ok(view) => view,
        Err(error) => {
            add(
                &mut evidence,
                &mut failures,
                "a real MP3 transfer begins",
                false,
                error,
            );
            return write_inbox_report(directory, &evidence, failures);
        }
    };
    let id = started.id.clone();
    let target = root.join(&plan.folder_name);
    let staging = root.join(crate::download::INCOMING_DIR).join(&id);
    let mut peak = 0u64;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut pause_sent = false;
    while Instant::now() < deadline {
        rt.tick(&events);
        if let Some(view) = rt.transfers().into_iter().find(|view| view.id == id) {
            peak = peak.max(view.done_bytes);
            if view.error.is_some() {
                println!(
                    "[inbox-roundtrip] transfer error before pause: {:?}",
                    view.error
                );
                break;
            }
            if view.status == "downloading"
                && view.done_bytes >= 262_144
                && view.done_bytes < view.total_bytes
                && view.connections > 0
            {
                pause_sent = rt.pause_transfer(&id).is_ok();
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    let mut paused = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while pause_sent && Instant::now() < deadline {
        rt.tick(&events);
        if let Some(view) = rt.transfers().into_iter().find(|view| view.id == id) {
            if view.status == "paused" || view.status == "failed" {
                paused = Some(view);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let paused_bytes = paused.as_ref().map(|view| view.done_bytes).unwrap_or(0);
    let parts_bytes = partial_bytes(&staging.join("parts"));
    let settled_bytes = parts_bytes + directory_bytes(&staging.join("work"));
    let pause_ok = pause_sent
        && paused.as_ref().is_some_and(|view| {
            view.status == "paused"
                && view.error.is_none()
                && view.done_bytes > 0
                && view.done_bytes < view.total_bytes
                && view.connections == 0
        });
    add(&mut evidence, &mut failures, "pause stops a real MP3 body with exact settled bytes on disk", pause_ok && settled_bytes == paused_bytes && staging.exists() && !target.exists() && rt.snapshot().library.as_ref().map(|library| library.works.is_empty()).unwrap_or(false), format!("pauseSent={pause_sent} status={:?} error={:?} done={} reportedPeak={peak} partsOnDisk={parts_bytes} settledWork={} staging={} target={}", paused.as_ref().map(|view| view.status.as_str()), paused.as_ref().and_then(|view| view.error.as_deref()), paused_bytes, directory_bytes(&staging.join("work")), staging.exists(), target.exists()));
    std::thread::sleep(Duration::from_millis(1300));
    let rested = rt.transfers().into_iter().find(|view| view.id == id);
    let pause_stable = rested
        .as_ref()
        .is_some_and(|view| view.status == "paused" && view.done_bytes == paused_bytes);
    add(
        &mut evidence,
        &mut failures,
        "a paused real transfer stays paused without idle network growth",
        pause_stable,
        format!(
            "after1.3s status={:?} done={} earlier={paused_bytes}",
            rested.as_ref().map(|view| view.status.as_str()),
            rested.as_ref().map(|view| view.done_bytes).unwrap_or(0)
        ),
    );
    let resumed = rt.resume_transfer(&events, &id);
    let resumed_to = Instant::now() + Duration::from_secs(90);
    let mut grew = false;
    while resumed.is_ok() && Instant::now() < resumed_to {
        rt.tick(&events);
        if let Some(view) = rt.transfers().into_iter().find(|view| view.id == id) {
            peak = peak.max(view.done_bytes);
            if view.done_bytes > paused_bytes && view.status == "downloading" {
                grew = true;
            }
            if grew || view.error.is_some() || view.status == "done" || view.status == "failed" {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    add(
        &mut evidence,
        &mut failures,
        "resume really receives more bytes into the same task",
        grew,
        format!(
            "resume={:?} pausedAt={paused_bytes} peakAfterResume={peak}",
            resumed.as_ref().map_err(|error| error.clone())
        ),
    );
    let finish_deadline = Instant::now() + Duration::from_secs(300);
    let mut final_view = rt
        .transfers()
        .into_iter()
        .find(|view| view.id == id)
        .unwrap_or_else(|| started.clone());
    let mut stalled_at = Instant::now();
    let mut last_done = final_view.done_bytes;
    let mut last_phase = final_view.phase.clone();
    while Instant::now() < finish_deadline {
        rt.tick(&events);
        if let Some(view) = rt.transfers().into_iter().find(|view| view.id == id) {
            final_view = view;
            peak = peak.max(final_view.done_bytes);
            if final_view.done_bytes != last_done || final_view.phase != last_phase {
                last_done = final_view.done_bytes;
                last_phase = final_view.phase.clone();
                stalled_at = Instant::now();
                println!(
                    "[inbox-roundtrip] progress {} {}/{} files {}/{} phase={} speed={}",
                    final_view.status,
                    final_view.done_bytes,
                    final_view.total_bytes,
                    final_view.files_done,
                    final_view.files_total,
                    final_view.phase,
                    final_view.speed_bps
                );
            } else if stalled_at.elapsed() > Duration::from_secs(55) {
                println!(
                    "[inbox-roundtrip] no progress for 55s at {} bytes",
                    final_view.done_bytes
                );
                break;
            }
            if matches!(final_view.status.as_str(), "done" | "failed" | "cancelled") {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    rt.tick(&events);
    let done = final_view.status == "done"
        && final_view.error.is_none()
        && final_view.done_bytes == plan.total_bytes
        && final_view.total_bytes == plan.total_bytes
        && final_view.files_done == plan.files.len() as u32
        && final_view.files_total == plan.files.len() as u32;
    add(
        &mut evidence,
        &mut failures,
        "the real MP3 transfer finishes every byte and both sleeves",
        done,
        format!(
            "status={} error={:?} done={}/{} files={}/{} secondsSinceStart={:.1} peak={}",
            final_view.status,
            final_view.error,
            final_view.done_bytes,
            final_view.total_bytes,
            final_view.files_done,
            final_view.files_total,
            receive_started.elapsed().as_secs_f64(),
            peak
        ),
    );
    let file_checks: Vec<(String, bool, u64, u64)> = plan
        .files
        .iter()
        .map(|file| {
            let full = target.join(
                file.relative_path
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            let len = std::fs::metadata(&full)
                .map(|value| value.len())
                .unwrap_or(0);
            (file.relative_path.clone(), len == file.size, len, file.size)
        })
        .collect();
    let all_files = !file_checks.is_empty() && file_checks.iter().all(|check| check.1);
    add(&mut evidence, &mut failures, "all six audio files and two sleeves exist at full validated lengths", done && all_files && target.is_dir() && !staging.exists() && directory_bytes(&target) == plan.total_bytes + 29, format!("filesChecked={} mismatches={:?} bytesOnDisk={} expectedPayload={} layoutMarkerBytes=29 stagingExists={} targetExists={}", file_checks.len(), file_checks.iter().filter(|check| !check.1).collect::<Vec<_>>(), directory_bytes(&target), plan.total_bytes, staging.exists(), target.exists()));
    let after = rt.snapshot();
    let found = after
        .library
        .as_ref()
        .and_then(|library| {
            library
                .works
                .iter()
                .find(|work| Path::new(&work.directory) == target.as_path())
        })
        .cloned();
    add(
        &mut evidence,
        &mut failures,
        "completion automatically rescans the real library and exposes the received work",
        done && found.is_some() && rt.snapshot().playback.error.is_none(),
        format!(
            "works={} found={:?} playbackError={:?}",
            after
                .library
                .as_ref()
                .map(|library| library.works.len())
                .unwrap_or(0),
            found
                .as_ref()
                .map(|work| (&work.id, &work.title, work.tracks.len())),
            after.playback.error
        ),
    );
    if let Some(work) = &found {
        let before_play = rt.snapshot();
        let selected = rt.select_work(&work.id);
        if selected.is_ok() && !rt.snapshot().playback.playing {
            let _ = rt.toggle_play();
        }
        let playing_before = rt.snapshot();
        ticks(&rt, &events, 1600);
        let playing_after = rt.snapshot();
        let played = selected.is_ok()
            && playing_after.playback.playing
            && playing_after.playback.error.is_none()
            && playing_after.playback.position_ms > playing_before.playback.position_ms + 800
            && playing_after.playback.duration_ms > 0
            && playing_after.playback.track_id.is_some();
        add(&mut evidence, &mut failures, "the received audio opens in the player and advances for 1.6 seconds", played, format!("workTracks={} selected={:?} position={} -> {} duration={} playing={} error={:?} beforeWorks={}", work.tracks.len(), selected.as_ref().map_err(|error| error.clone()), playing_before.playback.position_ms, playing_after.playback.position_ms, playing_after.playback.duration_ms, playing_after.playback.playing, playing_after.playback.error, before_play.library.as_ref().map(|library| library.works.len()).unwrap_or(0)));
        if rt.snapshot().playback.playing {
            let _ = rt.toggle_play();
        }
    } else {
        add(
            &mut evidence,
            &mut failures,
            "the received audio opens in the player and advances for 1.6 seconds",
            false,
            "work not found".into(),
        );
    }
    if rt.snapshot().playback.playing {
        let _ = rt.toggle_play();
    }
    if let Err(error) = rt.shutdown() {
        add(
            &mut evidence,
            &mut failures,
            "inbox runtime shuts down cleanly",
            false,
            error,
        );
    }
    drop(rt);
    let reloaded = Runtime::new(Some(directory.to_path_buf()));
    let after_reload = reloaded.snapshot();
    let persisted = after_reload
        .library
        .as_ref()
        .map(|library| {
            library
                .works
                .iter()
                .any(|work| Path::new(&work.directory) == target.as_path())
        })
        .unwrap_or(false);
    add(
        &mut evidence,
        &mut failures,
        "the received work and all its files remain after runtime reload",
        persisted && directory_bytes(&target) == plan.total_bytes + 29,
        format!(
            "persisted={persisted} bytesOnDisk={} expectedPayload={} layoutMarkerBytes=29",
            directory_bytes(&target),
            plan.total_bytes
        ),
    );
    if after_reload.playback.playing {
        let _ = reloaded.toggle_play();
    }
    let _ = reloaded.shutdown();
    write_inbox_report(directory, &evidence, failures)
}

fn viewed_done(view: &crate::download::TransferView) -> bool {
    view.done_bytes >= 131_072
}

fn write_inbox_report(directory: &Path, evidence: &[Evidence], failures: u32) -> i32 {
    #[derive(Serialize)]
    struct Report<'a> {
        passed: u32,
        failed: u32,
        checks: &'a [Evidence],
    }
    let report = Report {
        passed: evidence.len() as u32 - failures,
        failed: failures,
        checks: evidence,
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        let _ = std::fs::write(directory.join("inbox-transfer-report.json"), json);
    }
    println!(
        "[inbox-roundtrip] SUMMARY passed={} failed={}",
        evidence.len() as u32 - failures,
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

/// Continues the persisted task after the previous test process was terminated
/// at its inspection deadline. This exercises recovery of a real interrupted
/// transfer, not a newly fabricated task, and waits for the full delivery.
pub fn inbox_continue(directory: &Path) -> i32 {
    let rt = Runtime::new(Some(directory.to_path_buf()));
    let events = NativeEvents::new(egui::Context::default());
    let mut evidence = Vec::new();
    let mut failures = 0u32;
    let initial = rt.snapshot();
    let root = PathBuf::from(initial.root.clone().unwrap_or_default());
    let reference = "RJ01717220";
    let target = root.join(reference);
    let recovered = rt.transfers();
    println!(
        "[inbox-continue] recovered tasks={:?}",
        recovered
            .iter()
            .map(|view| (
                &view.id,
                &view.status,
                view.done_bytes,
                view.total_bytes,
                &view.error
            ))
            .collect::<Vec<_>>()
    );
    let Some(task) = recovered
        .iter()
        .find(|view| view.work_id == reference)
        .cloned()
    else {
        add(
            &mut evidence,
            &mut failures,
            "previous real process left a recoverable task",
            false,
            "no task was restored".into(),
        );
        return write_continue_report(directory, &evidence, failures);
    };
    let fresh_option = rt
        .inspect_transfer(reference)
        .ok()
        .and_then(|inspection| {
            inspection
                .options
                .into_iter()
                .find(|option| option.format == "MP3" && option.label == "01_mp3")
        })
        .map(|option| option.id);
    let plan = match fresh_option.map(|option_id| rt.plan_transfer(reference, &option_id)) {
        Some(Ok(value)) => value,
        Some(Err(error)) => {
            add(
                &mut evidence,
                &mut failures,
                "recovered task has a fresh real plan to check against",
                false,
                error,
            );
            return write_continue_report(directory, &evidence, failures);
        }
        None => {
            add(
                &mut evidence,
                &mut failures,
                "recovered task has a fresh real plan to check against",
                false,
                "fresh inspection returned no main MP3 choice".into(),
            );
            return write_continue_report(directory, &evidence, failures);
        }
    };
    let recovery_notice = task.error.as_deref().unwrap_or("");
    let recovered_staging = root.join(crate::download::INCOMING_DIR).join(&task.id);
    let recovered_parts = partial_bytes(&recovered_staging.join("parts"));
    let recovered_settled = recovered_parts + directory_bytes(&recovered_staging.join("work"));
    add(
        &mut evidence,
        &mut failures,
        "new process restores the interrupted real task and accounts for every settled byte",
        task.id == recovered[0].id
            && task.status == "paused"
            && task.done_bytes > 329422
            && task.done_bytes < task.total_bytes
            && (recovery_notice.is_empty() || recovery_notice.contains("上次离开时还没收完"))
            && recovered_settled == task.done_bytes
            && !target.exists()
            && rt
                .snapshot()
                .library
                .as_ref()
                .is_some_and(|library| library.works.is_empty()),
        format!(
            "status={} notice={:?} done={}/{} rawParts={} completeWorkingFiles={} targetExists={}",
            task.status,
            task.error,
            task.done_bytes,
            task.total_bytes,
            recovered_parts,
            directory_bytes(&recovered_staging.join("work")),
            target.exists()
        ),
    );
    let began = Instant::now();
    let resumed = rt.resume_transfer(&events, &task.id);
    println!(
        "[inbox-continue] resume={:?} starting at {} bytes",
        resumed.as_ref().map_err(|error| error.clone()),
        task.done_bytes
    );
    if let Err(error) = resumed {
        add(
            &mut evidence,
            &mut failures,
            "interrupted real task resumes in the new process",
            false,
            error,
        );
        return write_continue_report(directory, &evidence, failures);
    }
    let mut view = task.clone();
    let mut last_log = Instant::now() - Duration::from_secs(16);
    let mut last_bytes = view.done_bytes;
    let mut last_change = Instant::now();
    let dead_line = Instant::now() + Duration::from_secs(1500);
    let mut grew = false;
    while Instant::now() < dead_line {
        rt.tick(&events);
        if let Some(next) = rt.transfers().into_iter().find(|value| value.id == task.id) {
            view = next;
            if view.done_bytes > last_bytes {
                last_bytes = view.done_bytes;
                last_change = Instant::now();
            }
            if view.done_bytes > task.done_bytes && view.status == "downloading" {
                grew = true;
            }
            if last_log.elapsed() >= Duration::from_secs(15) {
                last_log = Instant::now();
                println!(
                    "[inbox-continue] {} {}/{} files {}/{} phase={} elapsed={:.0}s speed={}",
                    view.status,
                    view.done_bytes,
                    view.total_bytes,
                    view.files_done,
                    view.files_total,
                    view.phase,
                    began.elapsed().as_secs_f64(),
                    view.speed_bps
                );
            }
            if view.error.is_some()
                || matches!(view.status.as_str(), "done" | "failed" | "cancelled")
            {
                break;
            }
            if last_change.elapsed() > Duration::from_secs(65) {
                println!(
                    "[inbox-continue] no byte progress for 65s at {}",
                    view.done_bytes
                );
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    rt.tick(&events);
    add(
        &mut evidence,
        &mut failures,
        "recovered task actually resumes downloading in the new process",
        grew && view.done_bytes > task.done_bytes,
        format!(
            "from={} to={} status={} error={:?}",
            task.done_bytes, view.done_bytes, view.status, view.error
        ),
    );
    let done = view.status == "done"
        && view.error.is_none()
        && view.done_bytes == plan.total_bytes
        && view.total_bytes == plan.total_bytes
        && view.files_done == plan.files.len() as u32
        && view.files_total == plan.files.len() as u32;
    add(
        &mut evidence,
        &mut failures,
        "the recovered real MP3 transfer finishes every byte and both sleeves",
        done,
        format!(
            "status={} error={:?} done={}/{} files={}/{} elapsed={:.1}s",
            view.status,
            view.error,
            view.done_bytes,
            view.total_bytes,
            view.files_done,
            view.files_total,
            began.elapsed().as_secs_f64()
        ),
    );
    let file_checks: Vec<(String, bool, u64, u64)> = plan
        .files
        .iter()
        .map(|file| {
            let full = target.join(
                file.relative_path
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            let len = std::fs::metadata(&full)
                .map(|value| value.len())
                .unwrap_or(0);
            (file.relative_path.clone(), len == file.size, len, file.size)
        })
        .collect();
    let all_files = !file_checks.is_empty() && file_checks.iter().all(|check| check.1);
    let staging = root.join(crate::download::INCOMING_DIR).join(&task.id);
    add(&mut evidence, &mut failures, "all six audio files and two sleeves exist at full validated lengths", done && all_files && target.is_dir() && !staging.exists() && directory_bytes(&target) == plan.total_bytes + 29, format!("filesChecked={} mismatches={:?} bytesOnDisk={} expectedPayload={} layoutMarkerBytes=29 stagingExists={} targetExists={}", file_checks.len(), file_checks.iter().filter(|check| !check.1).collect::<Vec<_>>(), directory_bytes(&target), plan.total_bytes, staging.exists(), target.exists()));
    let after = rt.snapshot();
    let found = after
        .library
        .as_ref()
        .and_then(|library| {
            library
                .works
                .iter()
                .find(|work| Path::new(&work.directory) == target.as_path())
        })
        .cloned();
    add(
        &mut evidence,
        &mut failures,
        "completion automatically rescans the real library and exposes the received work",
        done && found.is_some() && after.playback.error.is_none(),
        format!(
            "works={} found={:?} playbackError={:?}",
            after
                .library
                .as_ref()
                .map(|library| library.works.len())
                .unwrap_or(0),
            found
                .as_ref()
                .map(|work| (&work.id, &work.title, work.tracks.len())),
            after.playback.error
        ),
    );
    if let Some(work) = &found {
        let selected = rt.select_work(&work.id);
        if selected.is_ok() && !rt.snapshot().playback.playing {
            let _ = rt.toggle_play();
        }
        let playing_before = rt.snapshot();
        ticks(&rt, &events, 1600);
        let playing_after = rt.snapshot();
        let played = selected.is_ok()
            && playing_after.playback.playing
            && playing_after.playback.error.is_none()
            && playing_after.playback.position_ms > playing_before.playback.position_ms + 800
            && playing_after.playback.duration_ms > 0
            && playing_after.playback.track_id.is_some();
        add(
            &mut evidence,
            &mut failures,
            "the received audio opens in the player and advances for 1.6 seconds",
            played,
            format!(
                "workTracks={} selected={:?} position={} -> {} duration={} playing={} error={:?}",
                work.tracks.len(),
                selected.as_ref().map_err(|error| error.clone()),
                playing_before.playback.position_ms,
                playing_after.playback.position_ms,
                playing_after.playback.duration_ms,
                playing_after.playback.playing,
                playing_after.playback.error
            ),
        );
    } else {
        add(
            &mut evidence,
            &mut failures,
            "the received audio opens in the player and advances for 1.6 seconds",
            false,
            "work not found".into(),
        );
    }
    if rt.snapshot().playback.playing {
        let _ = rt.toggle_play();
    }
    if let Err(error) = rt.shutdown() {
        add(
            &mut evidence,
            &mut failures,
            "inbox runtime shuts down cleanly",
            false,
            error,
        );
    }
    drop(rt);
    let reloaded = Runtime::new(Some(directory.to_path_buf()));
    let after_reload = reloaded.snapshot();
    let persisted = after_reload
        .library
        .as_ref()
        .map(|library| {
            library
                .works
                .iter()
                .any(|work| Path::new(&work.directory) == target.as_path())
        })
        .unwrap_or(false);
    add(
        &mut evidence,
        &mut failures,
        "the received work and all its files remain after runtime reload",
        persisted && directory_bytes(&target) == plan.total_bytes + 29,
        format!(
            "persisted={persisted} bytesOnDisk={} expectedPayload={} layoutMarkerBytes=29",
            directory_bytes(&target),
            plan.total_bytes
        ),
    );
    if after_reload.playback.playing {
        let _ = reloaded.toggle_play();
    }
    let _ = reloaded.shutdown();
    write_continue_report(directory, &evidence, failures)
}

fn write_continue_report(directory: &Path, evidence: &[Evidence], failures: u32) -> i32 {
    #[derive(Serialize)]
    struct Report<'a> {
        passed: u32,
        failed: u32,
        checks: &'a [Evidence],
    }
    let report = Report {
        passed: evidence.len() as u32 - failures,
        failed: failures,
        checks: evidence,
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        let _ = std::fs::write(directory.join("inbox-continue-report.json"), json);
    }
    println!(
        "[inbox-continue] SUMMARY passed={} failed={}",
        evidence.len() as u32 - failures,
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

/// Final, fresh-process acceptance of the delivered 171.8 MB work. The raw
/// continuation report is retained separately; this run starts from completed
/// state and applies the corrected accounting for finalized files and the
/// product's own 29-byte hidden layout marker.
pub fn inbox_final_verify(directory: &Path) -> i32 {
    let rt = Runtime::new(Some(directory.to_path_buf()));
    let events = NativeEvents::new(egui::Context::default());
    let mut evidence = Vec::new();
    let mut failures = 0u32;
    let inspection: serde_json::Value =
        std::fs::read_to_string(directory.join("inbox-inspection.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(serde_json::Value::Null);
    let expected: Vec<(String, u64)> = inspection
        .pointer("/plan/paths")
        .and_then(|value| value.as_array())
        .map(|paths| {
            paths
                .iter()
                .filter_map(|item| {
                    Some((item.get(0)?.as_str()?.to_string(), item.get(1)?.as_u64()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let expected_total: u64 = expected.iter().map(|item| item.1).sum();
    let expected_total_from_catalog = inspection
        .pointer("/plan/totalBytes")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let before = rt.snapshot();
    let root = PathBuf::from(before.root.clone().unwrap_or_default());
    let target = root.join("RJ01717220");
    let staging = root
        .join(crate::download::INCOMING_DIR)
        .join("receive-1a298a250971");
    let found = before
        .library
        .as_ref()
        .and_then(|library| {
            library
                .works
                .iter()
                .find(|work| Path::new(&work.directory) == target.as_path())
        })
        .cloned();
    add(&mut evidence, &mut failures, "a brand-new process discovers the completed real work in the isolate library", expected.len() == 8 && expected_total == 171_797_407 && expected_total_from_catalog == expected_total && before.library.as_ref().is_some_and(|library| library.works.len() == 1) && found.as_ref().is_some_and(|work| work.tracks.len() == 6 && Path::new(&work.directory) == target) && before.playback.error.is_none(), format!("works={} foundTracks={:?} rootTitleIsLibraryName={} expectedFiles={} expectedPayload={expected_total}", before.library.as_ref().map(|library| library.works.len()).unwrap_or(0), found.as_ref().map(|work| work.tracks.len()), found.as_ref().is_some_and(|work| work.title == "root"), expected.len()));
    let resolved_from_folder = before
        .library
        .as_ref()
        .and_then(|library| crate::pages::received_work_id(library, "RJ01717220"));
    add(&mut evidence, &mut failures, "a completed receive card resolves its RJ folder to the real hashed library work and selects it", resolved_from_folder.is_some() && resolved_from_folder == found.as_ref().map(|work| work.id.clone()) && resolved_from_folder.as_ref().is_some_and(|id| id != "RJ01717220" && rt.select_work(id).is_ok()), format!("mapped={:?} differsFromFolder=true selection={:?}", resolved_from_folder.as_ref().map(|id| id.get(..12).unwrap_or(id)), resolved_from_folder.as_ref().map(|id| rt.select_work(id).is_ok())));
    let file_checks: Vec<(String, bool, u64, u64)> = expected
        .iter()
        .map(|(relative, size)| {
            let full = target.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
            let len = std::fs::metadata(&full)
                .map(|value| value.len())
                .unwrap_or(0);
            (relative.clone(), len == *size, len, *size)
        })
        .collect();
    let marker = std::fs::read(target.join(".illustration-player-layout")).ok();
    let marker_ok = marker.as_deref() == Some(b"illustration-player-layout=1\n");
    add(&mut evidence, &mut failures, "all eight files match the real catalog sizes and the hidden layout marker is intact", !file_checks.is_empty() && file_checks.iter().all(|check| check.1) && marker_ok && directory_bytes(&target) == expected_total + 29 && !staging.exists(), format!("filesChecked={} mismatches={:?} payloadAndMarkerBytes={} expectedPayload={} markerBytes={:?} stagingExists={}", file_checks.len(), file_checks.iter().filter(|check| !check.1).collect::<Vec<_>>(), directory_bytes(&target), expected_total, marker.as_ref().map(|bytes| bytes.len()), staging.exists()));
    if let Some(work) = &found {
        let selected = rt.select_work(&work.id);
        if selected.is_ok() && !rt.snapshot().playback.playing {
            let _ = rt.toggle_play();
        }
        let playing_before = rt.snapshot();
        ticks(&rt, &events, 1600);
        let playing_after = rt.snapshot();
        let played = selected.is_ok()
            && playing_after.playback.playing
            && playing_after.playback.error.is_none()
            && playing_after.playback.position_ms > playing_before.playback.position_ms + 800
            && playing_after.playback.duration_ms > 0
            && playing_after.playback.track_id.is_some();
        add(
            &mut evidence,
            &mut failures,
            "the audio delivered by the real transfer opens and advances for 1.6 seconds",
            played,
            format!(
                "selected={:?} position={} -> {} duration={} playing={} error={:?}",
                selected.as_ref().map_err(|error| error.clone()),
                playing_before.playback.position_ms,
                playing_after.playback.position_ms,
                playing_after.playback.duration_ms,
                playing_after.playback.playing,
                playing_after.playback.error
            ),
        );
    } else {
        add(
            &mut evidence,
            &mut failures,
            "the audio delivered by the real transfer opens and advances for 1.6 seconds",
            false,
            "work not found".into(),
        );
    }
    if rt.snapshot().playback.playing {
        let _ = rt.toggle_play();
    }
    if let Err(error) = rt.shutdown() {
        add(
            &mut evidence,
            &mut failures,
            "runtime shuts down cleanly",
            false,
            error,
        );
    }
    drop(rt);
    let reloaded = Runtime::new(Some(directory.to_path_buf()));
    let after_reload = reloaded.snapshot();
    let persisted = after_reload.library.as_ref().is_some_and(|library| {
        library
            .works
            .iter()
            .any(|work| Path::new(&work.directory) == target && work.tracks.len() == 6)
    });
    add(
        &mut evidence,
        &mut failures,
        "shutdown and a second new process preserve the work, its eight files and marker",
        persisted
            && directory_bytes(&target) == expected_total + 29
            && file_checks.iter().all(|check| check.1)
            && !staging.exists(),
        format!(
            "persisted={persisted} payloadAndMarkerBytes={} expectedPayload={} expectedMarker=29",
            directory_bytes(&target),
            expected_total
        ),
    );
    if after_reload.playback.playing {
        let _ = reloaded.toggle_play();
    }
    let _ = reloaded.shutdown();
    #[derive(Serialize)]
    struct Report<'a> {
        passed: u32,
        failed: u32,
        checks: &'a [Evidence],
    }
    let report = Report {
        passed: evidence.len() as u32 - failures,
        failed: failures,
        checks: &evidence,
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        let _ = std::fs::write(directory.join("inbox-final-verification.json"), json);
    }
    println!(
        "[inbox-final-verify] SUMMARY passed={} failed={}",
        evidence.len() as u32 - failures,
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}

pub fn inbox_probe(directory: &Path) -> i32 {
    let Some(root) = directory.parent().map(|parent| parent.join("root")) else {
        return 1;
    };
    let reference = "RJ01717220";
    let inspected = crate::download::inspect_work(&root, reference);
    let (passed, detail) = match &inspected {
        Ok(value) => {
            let options: Vec<String> = value
                .options
                .iter()
                .map(|option| {
                    format!(
                        "{} [{}] {} files {} bytes, extras {:?}",
                        option.label,
                        option.format,
                        option.file_count,
                        option.total_bytes,
                        option.extras
                    )
                })
                .collect();
            println!(
                "[inbox-probe] work={} title={} options={}",
                value.work_id,
                value.title,
                options.join(" | ")
            );
            (
                value.work_id == reference
                    && value.suggested_folder == reference
                    && !value.options.is_empty()
                    && value
                        .options
                        .iter()
                        .all(|option| option.file_count > 0 && option.total_bytes > 0),
                format!(
                    "work={} title={} suggestedFolder={} existing={} options={options:?}",
                    value.work_id, value.title, value.suggested_folder, value.existing_folder
                ),
            )
        }
        Err(error) => {
            println!("[inbox-probe] INSPECT ERROR {error}");
            (false, error.clone())
        }
    };
    let planned = inspected
        .as_ref()
        .ok()
        .and_then(|value| value.options.first())
        .map(|option| crate::download::plan_work(&root, reference, &option.id, true));
    let plan_ok = match &planned {
        Some(Ok(plan)) => {
            let sum: u64 = plan.files.iter().map(|file| file.size).sum();
            let audio = plan
                .files
                .iter()
                .filter(|file| file.relative_path.starts_with("音频/"))
                .count();
            let extras = plan
                .files
                .iter()
                .filter(|file| !file.relative_path.starts_with("音频/"))
                .count();
            println!("[inbox-probe] plan work={} folder={} option={} files={} audio={} extras={} total={} sum={} layout={} audioCount={} firstPaths={:?}", plan.work_id, plan.folder_name, plan.option_label, plan.files.len(), audio, extras, plan.total_bytes, sum, plan.layout_version, plan.audio_file_count, plan.files.iter().take(3).map(|file| (&file.relative_path, file.size)).collect::<Vec<_>>());
            plan.work_id == reference
                && plan.folder_name == reference
                && plan.total_bytes == sum
                && plan.audio_file_count as usize == audio
                && audio > 0
                && plan.files.iter().all(|file| !file.url.contains('?'))
        }
        Some(Err(error)) => {
            println!("[inbox-probe] PLAN ERROR {error}");
            false
        }
        None => false,
    };
    let report = serde_json::json!({
        "reference": reference,
        "inspectionPassed": passed,
        "planPassed": plan_ok,
        "inspection": inspected.as_ref().ok(),
        "plan": planned.as_ref().and_then(|result| result.as_ref().ok()).map(|plan| serde_json::json!({
            "folderName": plan.folder_name, "optionLabel": plan.option_label,
            "fileCount": plan.files.len(), "audioFileCount": plan.audio_file_count,
            "totalBytes": plan.total_bytes, "layoutVersion": plan.layout_version,
            "paths": plan.files.iter().map(|file| (&file.relative_path, file.size)).collect::<Vec<_>>()
        })),
        "inspectError": inspected.as_ref().err(),
        "planError": planned.as_ref().and_then(|result| result.as_ref().err())
    });
    let _ = std::fs::write(
        directory.join("inbox-inspection.json"),
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    );
    println!(
        "[inbox-probe] SUMMARY inspectionPassed={passed} planPassed={plan_ok} detail={detail}"
    );
    if passed && plan_ok {
        0
    } else {
        1
    }
}

fn write_network_report(directory: &Path, evidence: &[Evidence], failures: u32) -> i32 {
    #[derive(Serialize)]
    struct Report<'a> {
        passed: u32,
        failed: u32,
        checks: &'a [Evidence],
    }
    let report = Report {
        passed: evidence.len() as u32 - failures,
        failed: failures,
        checks: evidence,
    };
    if let Ok(json) = serde_json::to_string_pretty(&report) {
        let _ = std::fs::write(directory.join("network-classical-report.json"), json);
    }
    println!(
        "[selftest-net] SUMMARY passed={} failed={}",
        evidence.len() as u32 - failures,
        failures
    );
    if failures == 0 {
        0
    } else {
        1
    }
}
