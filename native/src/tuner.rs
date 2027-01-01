//! The tuned-sound page: real two-channel waveform, frequency bands and
//! interaural readouts, plus the near-ear spatial amount. It never reads media
//! itself; the audio callback publishes the latest analysis window.

use crate::app::MuranApp;
use crate::backend::audio::{AudioAnalysis, SPECTRUM_BANDS, WAVE_POINTS};
use crate::theme;
use crate::widgets;
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::time::Duration;

const LEFT: Color32 = Color32::from_rgb(111, 196, 207);
const RIGHT: Color32 = Color32::from_rgb(239, 171, 125);
const SPATIAL_LABEL: &str = "颅内凝聚";
/// The spatial amount only exists in the binaural tuning path. Say so both
/// beside the control and in its disabled tooltip/accessible name.
const SPATIAL_DISABLED_HINT: &str = "先切到调音";

fn spatial_slider_state(tone: &str) -> (bool, &'static str) {
    let enabled = tone == "tuned";
    (enabled, if enabled { "" } else { SPATIAL_DISABLED_HINT })
}

fn card_color() -> Color32 {
    Color32::from_rgba_unmultiplied(31, 18, 26, 226)
}

fn track_color() -> Color32 {
    Color32::from_rgba_unmultiplied(10, 6, 10, 125)
}

fn format_hz(hz: f32) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        "—".into()
    } else if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{:.0} Hz", hz)
    }
}

fn format_db(rms: f32) -> String {
    if !rms.is_finite() || rms < 0.00005 {
        "静默".into()
    } else {
        format!("{:+.1} dBFS", 20.0 * rms.max(1.0e-9).log10())
    }
}

fn balance_text(analysis: &AudioAnalysis) -> String {
    if analysis.left_rms + analysis.right_rms < 0.00005 {
        "—".into()
    } else if analysis.balance.abs() < 0.035 {
        "居中".into()
    } else if analysis.balance < 0.0 {
        format!("偏左 {:.0}%", -analysis.balance * 100.0)
    } else {
        format!("偏右 {:.0}%", analysis.balance * 100.0)
    }
}

fn draw_legend(painter: &egui::Painter, right: f32, y: f32) {
    let color_r = painter.text(
        Pos2::new(right, y),
        Align2::RIGHT_TOP,
        "右耳 R",
        theme::ui(10.5),
        theme::MUTED,
    );
    painter.circle_filled(Pos2::new(color_r.left() - 12.0, y + 8.0), 3.2, RIGHT);
    let left_text = painter.text(
        Pos2::new(color_r.left() - 72.0, y),
        Align2::RIGHT_TOP,
        "左耳 L",
        theme::ui(10.5),
        theme::MUTED,
    );
    painter.circle_filled(Pos2::new(left_text.left() - 12.0, y + 8.0), 3.2, LEFT);
}

fn draw_wave_lane(
    painter: &egui::Painter,
    rect: Rect,
    wave: &[f32; WAVE_POINTS],
    shared_peak: f32,
    rms: f32,
    hz: f32,
    color: Color32,
    title: &str,
) {
    painter.rect_filled(rect, 10.0, track_color());
    painter.rect_stroke(
        rect,
        10.0,
        Stroke::new(1.0, theme::alpha(color, 0.15)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        Pos2::new(rect.left() + 14.0, rect.top() + 9.0),
        Align2::LEFT_TOP,
        title,
        theme::ui(11.0),
        color,
    );
    painter.text(
        Pos2::new(rect.right() - 14.0, rect.top() + 9.0),
        Align2::RIGHT_TOP,
        format!("{}  ·  {}", format_hz(hz), format_db(rms)),
        theme::ui(10.5),
        theme::MUTED,
    );
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 14.0, rect.top() + 31.0),
        Pos2::new(rect.right() - 14.0, rect.bottom() - 8.0),
    );
    let mid = plot.center().y;
    painter.line_segment(
        [Pos2::new(plot.left(), mid), Pos2::new(plot.right(), mid)],
        Stroke::new(1.0, theme::alpha(theme::PAPER, 0.075)),
    );
    for ratio in [0.25, 0.75] {
        let y = plot.top() + plot.height() * ratio;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, theme::alpha(theme::PAPER, 0.035)),
        );
    }
    // Both channels use the same reference, so the two lanes are directly
    // comparable; a quiet side is visibly shorter instead of being stretched
    // to fill its own lane.
    let reference = shared_peak * 1.05;
    if reference < 1.0e-5 || wave.iter().all(|value| value.abs() < 1.0e-6) {
        return;
    }
    let half = plot.height() * 0.44;
    let points: Vec<Pos2> = wave
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = plot.left()
                + plot.width() * index as f32 / (WAVE_POINTS.saturating_sub(1).max(1)) as f32;
            let y = (mid - value / reference * half).clamp(plot.top(), plot.bottom());
            Pos2::new(x, y)
        })
        .collect();
    // A faint filled area gives the trace a lens-like density without hiding
    // the second channel or adding a solid backdrop.
    let mut fill = points.clone();
    fill.push(Pos2::new(plot.right(), mid));
    fill.push(Pos2::new(plot.left(), mid));
    painter.add(egui::Shape::convex_polygon(
        fill,
        theme::alpha(color, 0.045),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));
}

fn draw_spectrum(painter: &egui::Painter, rect: Rect, analysis: &AudioAnalysis) {
    painter.rect_filled(rect, 10.0, track_color());
    painter.rect_stroke(
        rect,
        10.0,
        Stroke::new(1.0, theme::alpha(theme::PAPER, 0.08)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        Pos2::new(rect.left() + 14.0, rect.top() + 9.0),
        Align2::LEFT_TOP,
        "双耳频谱 · 32 Hz → 12 kHz",
        theme::ui(11.0),
        theme::COPPER,
    );
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + 15.0, rect.top() + 36.0),
        Pos2::new(rect.right() - 15.0, rect.bottom() - 24.0),
    );
    for ratio in [0.25, 0.5, 0.75] {
        let y = plot.top() + plot.height() * ratio;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, theme::alpha(theme::PAPER, 0.045)),
        );
    }
    let cell = plot.width() / SPECTRUM_BANDS as f32;
    let bar_width = (cell * 0.22).clamp(4.0, 10.0);
    for index in 0..SPECTRUM_BANDS {
        let center = plot.left() + cell * (index as f32 + 0.5);
        for (offset, value, color) in [
            (-bar_width * 0.62, analysis.left_bands[index], LEFT),
            (bar_width * 0.62, analysis.right_bands[index], RIGHT),
        ] {
            // Map band amplitude onto a −72…0 dB scale. Raw linear band
            // energy makes ordinary music look almost empty on a dark panel.
            let amount = if value > 1.0e-6 {
                ((20.0 * value.log10() + 72.0) / 72.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let height =
                (plot.height() * amount).max(if analysis.left_rms + analysis.right_rms > 0.00005 {
                    1.5
                } else {
                    0.0
                });
            if height > 0.0 {
                let bar = Rect::from_min_max(
                    Pos2::new(center + offset - bar_width * 0.5, plot.bottom() - height),
                    Pos2::new(center + offset + bar_width * 0.5, plot.bottom()),
                );
                painter.rect_filled(bar, 2.0, theme::alpha(color, 0.86));
            }
        }
    }
    for (index, label) in [
        (0usize, "32"),
        (3, "250"),
        (6, "1k"),
        (9, "4k"),
        (11, "12k"),
    ] {
        let x = plot.left() + cell * (index as f32 + 0.5);
        painter.text(
            Pos2::new(x, rect.bottom() - 13.0),
            Align2::CENTER_CENTER,
            label,
            theme::ui(8.5),
            theme::DIM,
        );
    }
}

fn draw_stat(painter: &egui::Painter, rect: Rect, label: &str, value: String, note: &str) {
    painter.rect_filled(rect, 9.0, theme::alpha(theme::PAPER, 0.035));
    painter.text(
        Pos2::new(rect.left() + 11.0, rect.top() + 8.0),
        Align2::LEFT_TOP,
        label,
        theme::ui(9.5),
        theme::MUTED,
    );
    painter.text(
        Pos2::new(rect.left() + 11.0, rect.top() + 24.0),
        Align2::LEFT_TOP,
        value,
        theme::ui(15.0),
        theme::PAPER,
    );
    painter.text(
        Pos2::new(rect.left() + 11.0, rect.bottom() - 6.0),
        Align2::LEFT_BOTTOM,
        note,
        theme::ui(8.5),
        theme::DIM,
    );
}

/// Draw the tuner screen into the native content area below the chrome.
pub(crate) fn page(app: &mut MuranApp, ui: &mut Ui, rect: Rect) {
    let preferences = app.snapshot.preferences.clone();
    let tone = app.snapshot.playback.tone.clone();
    let (spatial_enabled, spatial_hint) = spatial_slider_state(&tone);
    let analysis = app.runtime.audio_analysis();
    if app.snapshot.playback.playing {
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    let w = rect.width();
    let left = 48.0;
    let right = w - 48.0;
    let usable = (right - left).max(1.0);
    let painter = ui.painter().clone();
    painter.text(
        Pos2::new(left, 96.0),
        Align2::LEFT_TOP,
        "调音",
        theme::display(32.0),
        theme::PAPER,
    );
    painter.text(
        Pos2::new(left, 143.0),
        Align2::LEFT_TOP,
        "双耳声场 · 看清左右，再把声音请回颅内",
        theme::ui(12.0),
        theme::MUTED,
    );

    // Tone selection lives here as well as in the transport; both call one
    // runtime method and persist the same setting.
    let original = Rect::from_min_size(Pos2::new(right - 244.0, 102.0), Vec2::new(108.0, 36.0));
    if widgets::button_toggle(
        ui,
        original,
        "tuner-original",
        "原声直通",
        tone != "tuned",
        true,
    )
    .clicked()
    {
        match app.runtime.set_tone("original") {
            Ok(()) => app.refresh(),
            Err(error) => app.error(error),
        }
    }
    let tuned = Rect::from_min_size(Pos2::new(right - 128.0, 102.0), Vec2::new(128.0, 36.0));
    if widgets::button_toggle(
        ui,
        tuned,
        "tuner-tuned",
        "调音 · 颅内",
        tone == "tuned",
        true,
    )
    .clicked()
    {
        match app.runtime.set_tone("tuned") {
            Ok(()) => app.refresh(),
            Err(error) => app.error(error),
        }
    }

    let area = Rect::from_min_max(
        Pos2::new(left, 184.0),
        Pos2::new(right, rect.bottom() - 16.0),
    );
    let content_height = 560.0;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    egui::ScrollArea::vertical()
        .id_salt("tuner-scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.set_width(usable);
            let (content, _) = ui.allocate_exact_size(Vec2::new(usable, content_height), Sense::hover());
            let p = ui.painter().clone();
            let x = content.left();
            let y = content.top();
            let panel = Rect::from_min_size(Pos2::new(x, y), Vec2::new(usable, 430.0));
            widgets::card(&p, panel, card_color(), 16.0);
            let inner_left = panel.left() + 24.0;
            let inner_right = panel.right() - 24.0;
            p.text(
                Pos2::new(inner_left, panel.top() + 17.0),
                Align2::LEFT_TOP,
                "双耳听诊",
                theme::display(22.0),
                theme::PAPER,
            );
            p.text(
                Pos2::new(inner_left, panel.top() + 45.0),
                Align2::LEFT_TOP,
                "以下数值来自送往输出设备的处理后的左右声道；暂停或未播放时归零。",
                theme::ui(10.5),
                theme::MUTED,
            );
            draw_legend(&p, inner_right, panel.top() + 20.0);

            let lane_left = inner_left + 78.0;
            let lane_right = inner_right;
            let lane_w = (lane_right - lane_left).max(80.0);
            let first = Rect::from_min_size(Pos2::new(lane_left, panel.top() + 72.0), Vec2::new(lane_w, 78.0));
            let second = Rect::from_min_size(Pos2::new(lane_left, first.bottom() + 8.0), Vec2::new(lane_w, 78.0));
            p.text(
                Pos2::new(inner_left, first.center().y),
                Align2::LEFT_CENTER,
                "左耳 L",
                theme::ui(12.0),
                LEFT,
            );
            p.text(
                Pos2::new(inner_left, second.center().y),
                Align2::LEFT_CENTER,
                "右耳 R",
                theme::ui(12.0),
                RIGHT,
            );
            let shared_peak = analysis.left_peak.max(analysis.right_peak);
            draw_wave_lane(
                &p,
                first,
                &analysis.left_wave,
                shared_peak,
                analysis.left_rms,
                analysis.left_hz,
                LEFT,
                "实时波形 · 峰值包络",
            );
            draw_wave_lane(
                &p,
                second,
                &analysis.right_wave,
                shared_peak,
                analysis.right_rms,
                analysis.right_hz,
                RIGHT,
                "实时波形 · 峰值包络",
            );

            let spectrum = Rect::from_min_size(Pos2::new(inner_left, second.bottom() + 16.0), Vec2::new(inner_right - inner_left, 118.0));
            draw_spectrum(&p, spectrum, &analysis);

            let stat_top = spectrum.bottom() + 12.0;
            let gap = 8.0;
            let cell_w = ((inner_right - inner_left) - gap * 3.0) / 4.0;
            let correlations = if analysis.left_rms + analysis.right_rms < 0.00005 {
                "—".into()
            } else {
                format!("{:+.2}", analysis.correlation)
            };
            let width = if analysis.left_rms + analysis.right_rms < 0.00005 {
                "—".into()
            } else {
                format!("{:.2}", analysis.width)
            };
            let stats = [
                ("声像偏置", balance_text(&analysis), "R − L / R + L"),
                ("侧 / 中声宽", width, "Side ÷ Mid"),
                ("双耳相关", correlations, "1 = 同相"),
                ("颅内凝聚", format!("{:.0}%", preferences.spatial_amount * 100.0), "只作用于调音"),
            ];
            for (index, (label, value, note)) in stats.iter().enumerate() {
                let cell = Rect::from_min_size(
                    Pos2::new(inner_left + index as f32 * (cell_w + gap), stat_top),
                    Vec2::new(cell_w, 62.0),
                );
                draw_stat(&p, cell, label, value.clone(), note);
            }

            let control = Rect::from_min_size(Pos2::new(x, y + 442.0), Vec2::new(usable, 96.0));
            widgets::card(&p, control, Color32::from_rgba_unmultiplied(30, 17, 25, 214), 14.0);
            p.text(
                Pos2::new(control.left() + 22.0, control.top() + 13.0),
                Align2::LEFT_TOP,
                "颅内凝聚",
                theme::display(19.0),
                theme::PAPER,
            );
            let current = app
                .pages
                .tuner_spatial_pending
                .unwrap_or(preferences.spatial_amount)
                .clamp(0.0, 1.0);
            p.text(
                Pos2::new(control.right() - 22.0, control.top() + 17.0),
                Align2::RIGHT_TOP,
                format!("{:.0}%", current * 100.0),
                theme::ui(12.0),
                if spatial_enabled { theme::COPPER_BRIGHT } else { theme::DIM },
            );
            if !spatial_enabled {
                // Tooltips are easy to miss; the reason also sits beside the
                // title with the same wording as the hover/accessible hint.
                p.text(
                    Pos2::new(control.left() + 112.0, control.top() + 24.0),
                    Align2::LEFT_CENTER,
                    format!("{SPATIAL_DISABLED_HINT}后可用"),
                    theme::ui(10.5),
                    theme::COPPER,
                );
            }
            p.text(
                Pos2::new(control.left() + 22.0, control.top() + 45.0),
                Align2::LEFT_TOP,
                "0.25 ms 耳间延迟 + 1.8 kHz 低通的对侧串扰；0% 只保留近耳均衡，原声始终逐样本直通。",
                theme::ui(10.5),
                theme::MUTED,
            );
            let slider_rect = Rect::from_min_size(
                Pos2::new(control.left() + 22.0, control.bottom() - 30.0),
                Vec2::new(control.width() - 44.0, 24.0),
            );
            let (response, next) = widgets::slider_labeled(
                ui,
                slider_rect,
                "tuner-spatial",
                current,
                0.0,
                1.0,
                spatial_enabled,
                theme::COPPER,
                SPATIAL_LABEL,
                spatial_hint,
            );
            let mut commit = None;
            if let Some(value) = next {
                let quantized = ((value * 100.0).round() / 100.0).clamp(0.0, 1.0);
                app.pages.tuner_spatial_pending = Some(quantized);
                if !response.dragged() {
                    commit = Some(quantized);
                }
            }
            if response.drag_stopped() {
                commit = app.pages.tuner_spatial_pending;
            }
            if let Some(value) = commit {
                match app.runtime.set_spatial_amount(value) {
                    Ok(snapshot) => {
                        app.snapshot = snapshot;
                        app.pages.tuner_spatial_pending = None;
                    }
                    Err(error) => {
                        app.pages.tuner_spatial_pending = None;
                        app.error(error);
                    }
                }
            }
            p.text(
                Pos2::new(x, control.bottom() + 7.0),
                Align2::LEFT_TOP,
                "串扰与延迟是简化的双耳声学提示，不是个性化 HRTF；实际颅内感会随录音、耳机和佩戴方式变化。",
                theme::ui(10.0),
                theme::DIM,
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_slider_explains_that_it_needs_the_tuned_tone() {
        assert_eq!(
            spatial_slider_state("original"),
            (false, "先切到调音"),
            "the original pass-through must say how to enable the control"
        );
        assert_eq!(spatial_slider_state("tuned"), (true, ""));
        assert_eq!(spatial_slider_state(""), (false, "先切到调音"));
    }
}
