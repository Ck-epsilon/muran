//! Native update banner: a one-line, top-centre notice at y=82 px, separate
//! from the window chrome, with the action copy, progress bar and action
//! order. The banner is a pure projection: it returns the action the user
//! chose, never changes controller state.

use super::controller::{FailureStage, Phase, UpdateView};
use super::UpdateFailure;
use crate::theme::{self, alpha};
use crate::widgets::{self, ButtonKind};
use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2};

const BANNER_TOP: f32 = 82.0;
const BANNER_HEIGHT: f32 = 43.0;
const BANNER_LEFT: f32 = 14.0;
const BANNER_RIGHT: f32 = 9.0;
const BANNER_GAP: f32 = 11.0;
const MARK_SIZE: f32 = 26.0;
const COPY_GAP: f32 = 9.0;
const PROGRESS_WIDTH: f32 = 88.0;
const PERCENT_WIDTH: f32 = 34.0;
const ACTION_HEIGHT: f32 = 29.0;
const DISMISS_SIZE: f32 = 25.0;
const TITLE_SIZE: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BannerAction {
    #[default]
    None,
    Dismiss,
    Install,
    Retry,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BannerOutput {
    pub(crate) action: BannerAction,
    pub(crate) rect: Option<Rect>,
}

impl BannerOutput {
    fn hidden() -> Self {
        Self {
            action: BannerAction::None,
            rect: None,
        }
    }
}

struct Plan {
    title: String,
    detail: Option<&'static str>,
    /// Outer `Some` means the progress row is present; the inner value is the
    /// percentage, or `None` while the total length is unknown.
    progress: Option<Option<u8>>,
    primary: Option<(&'static str, BannerAction)>,
    later: bool,
    dismiss_tooltip: Option<&'static str>,
    attention: bool,
}

fn plan(view: &UpdateView) -> Option<Plan> {
    let plan = match &view.phase {
        Phase::Idle => return None,
        Phase::Checking { .. } => Plan {
            title: "正在检查新版本…".to_owned(),
            detail: None,
            progress: None,
            primary: None,
            later: false,
            dismiss_tooltip: Some("收起更新提示"),
            attention: false,
        },
        Phase::Downloading {
            version, percent, ..
        } => Plan {
            title: format!("正在下载新版本 {version}"),
            detail: None,
            progress: Some(*percent),
            primary: None,
            later: false,
            dismiss_tooltip: Some("收起更新提示"),
            attention: true,
        },
        Phase::Ready { version } => Plan {
            title: format!("新版本 {version} 已备好"),
            detail: None,
            progress: None,
            primary: Some(("重启更新", BannerAction::Install)),
            later: true,
            dismiss_tooltip: None,
            attention: true,
        },
        Phase::Installing { version } => Plan {
            title: format!("正在安装新版本 {version}，幕间会自动重新打开。"),
            detail: None,
            progress: None,
            primary: None,
            later: false,
            dismiss_tooltip: None,
            attention: false,
        },
        Phase::Current { .. } => Plan {
            title: "已是最新版本".to_owned(),
            detail: None,
            progress: None,
            primary: None,
            later: false,
            dismiss_tooltip: Some("收起更新提示"),
            attention: false,
        },
        Phase::Failed { stage, version, .. } => {
            let download_title = match version {
                Some(version) => format!("新版本 {version} 下载未完成"),
                None => "新版本下载未完成".to_owned(),
            };
            // The stage says what was interrupted; the reason says why. Only
            // reachable, user-actionable facts appear here (no paths, no
            // internal error strings).
            let (title, detail): (String, &'static str) = match (stage, view.failure) {
                (FailureStage::Check, None | Some(UpdateFailure::Network)) => (
                    "暂时无法检查更新".to_owned(),
                    "网络不可用不影响聆听。",
                ),
                (FailureStage::Check, Some(_)) => (
                    "暂时无法检查更新".to_owned(),
                    "更新源没有返回可用的版本信息，当前版本不受影响，稍后再试。",
                ),
                (FailureStage::Download, Some(UpdateFailure::Network)) => (
                    download_title,
                    "下载时网络中断了，当前版本不受影响，稍后再试。",
                ),
                (FailureStage::Download, Some(UpdateFailure::Verify)) => (
                    download_title,
                    "下载的文件没有通过校验，已丢弃；当前版本不受影响。",
                ),
                (FailureStage::Download, Some(UpdateFailure::Disk)) => (
                    download_title,
                    "无法写入更新文件，请检查磁盘空间或权限后重试。",
                ),
                (FailureStage::Download, _) => (
                    download_title,
                    "当前版本不受影响，稍后再试。",
                ),
                (FailureStage::Install, Some(UpdateFailure::Verify)) => (
                    "新版本没有安装成功".to_owned(),
                    "安装前的校验没有通过，已停止安装；当前版本仍然保留。",
                ),
                (FailureStage::Install, Some(UpdateFailure::Installer)) if view.reinstall => (
                    "新版本没有安装成功".to_owned(),
                    "安装程序没有启动成功，当前版本仍然保留；点「重试」只重新启动安装，不会重新下载。",
                ),
                (FailureStage::Install, _) => (
                    "新版本没有安装成功".to_owned(),
                    "当前版本仍然保留，请稍后再试。",
                ),
            };
            Plan {
                title,
                detail: Some(detail),
                progress: None,
                primary: Some(("重试", BannerAction::Retry)),
                later: false,
                dismiss_tooltip: Some("关闭更新提示"),
                attention: false,
            }
        }
    };
    Some(plan)
}

/// The banner's bottom edge when it is actually painted this frame. The app
/// uses this to keep toasts below the banner; a hidden banner reserves no
/// space.
pub(crate) fn banner_bottom(view: &UpdateView) -> Option<f32> {
    (view.visible && !matches!(view.phase, Phase::Idle)).then_some(BANNER_TOP + BANNER_HEIGHT)
}

pub(crate) fn banner_bottom_value() -> f32 {
    BANNER_TOP + BANNER_HEIGHT
}

fn text_width(ctx: &egui::Context, text: &str, size: f32) -> f32 {
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), theme::ui(size), Color32::WHITE)
            .size()
            .x
    })
}

pub(crate) fn banner(ctx: &egui::Context, window: Rect, view: &UpdateView) -> BannerOutput {
    if !view.visible || matches!(view.phase, Phase::Idle) {
        return BannerOutput::hidden();
    }
    let Some(plan) = plan(view) else {
        return BannerOutput::hidden();
    };

    // The banner is drawn from absolute rectangles inside a fixed-position
    // Area. Measuring first keeps the rounded rectangle intrinsic-width and
    // perfectly centred on the very first frame, without two-frame anchoring.
    let title_font = theme::ui(TITLE_SIZE);
    let title_width = text_width(ctx, &plan.title, TITLE_SIZE);
    let detail_width = plan
        .detail
        .map(|detail| text_width(ctx, detail, TITLE_SIZE))
        .unwrap_or(0.0);
    let primary_width = plan
        .primary
        .map(|(label, _)| text_width(ctx, label, 11.5) + 24.0)
        .unwrap_or(0.0);
    let later_width = if plan.later {
        text_width(ctx, "稍后", 11.5) + 16.0
    } else {
        0.0
    };
    // All banner text lives on one line.
    let mut width = BANNER_LEFT + MARK_SIZE + BANNER_GAP + title_width;
    if plan.detail.is_some() {
        width += COPY_GAP + detail_width;
    }
    if plan.progress.is_some() {
        width += COPY_GAP + PROGRESS_WIDTH + COPY_GAP + PERCENT_WIDTH;
    }
    if plan.primary.is_some() {
        width += BANNER_GAP + primary_width;
    }
    if plan.later {
        width += 3.0 + later_width;
    }
    if plan.dismiss_tooltip.is_some() {
        width += BANNER_GAP + DISMISS_SIZE;
    }
    width += BANNER_RIGHT;

    let available = (window.width() - 44.0).max(220.0);
    let width = width.min(available);
    let origin = Pos2::new(window.center().x - width / 2.0, BANNER_TOP);
    let rect = Rect::from_min_size(origin, Vec2::new(width, BANNER_HEIGHT));
    let mut action = BannerAction::None;

    egui::Area::new(egui::Id::new("muran-update-banner"))
        .order(egui::Order::Foreground)
        .fixed_pos(origin)
        .interactable(true)
        .movable(false)
        .show(ctx, |ui| {
            let (rect, _background) = ui.allocate_exact_size(rect.size(), egui::Sense::hover());
            let painter = ui.painter().clone();
            let background = Color32::from_rgba_unmultiplied(34, 19, 26, 246);
            theme::shadow(&painter, rect, 13.0, 18.0, 0.42);
            painter.rect_filled(rect, CornerRadius::same(13), background);
            painter.rect_stroke(
                rect,
                CornerRadius::same(13),
                Stroke::new(1.0, alpha(theme::PAPER, 0.16)),
                StrokeKind::Inside,
            );

            let center_y = rect.center().y;
            let mut x = rect.left() + BANNER_LEFT;

            let mark_center = Pos2::new(x + MARK_SIZE / 2.0, center_y);
            painter.circle_filled(
                mark_center,
                MARK_SIZE / 2.0,
                alpha(theme::COPPER, if plan.attention { 0.12 } else { 0.07 }),
            );
            widgets::draw_icon(
                &painter,
                "update",
                mark_center,
                17.0,
                if plan.attention {
                    Color32::from_rgb(245, 212, 177)
                } else {
                    alpha(Color32::from_rgb(239, 207, 173), 0.78)
                },
            );
            x += MARK_SIZE + BANNER_GAP;

            painter.text(
                Pos2::new(x, center_y),
                Align2::LEFT_CENTER,
                &plan.title,
                title_font,
                Color32::from_rgb(255, 241, 223),
            );
            x += title_width;

            if let Some(detail) = plan.detail {
                x += COPY_GAP;
                painter.text(
                    Pos2::new(x, center_y),
                    Align2::LEFT_CENTER,
                    detail,
                    theme::ui(TITLE_SIZE),
                    alpha(theme::PAPER, 0.54),
                );
                x += detail_width;
            }

            if let Some(percent) = plan.progress {
                x += COPY_GAP;
                let track = Rect::from_min_size(
                    Pos2::new(x, center_y - 1.5),
                    Vec2::new(PROGRESS_WIDTH, 3.0),
                );
                painter.rect_filled(track, CornerRadius::same(2), alpha(theme::PAPER, 0.12));
                let fraction = percent
                    .map(|value| f32::from(value.min(100)) / 100.0)
                    .unwrap_or(0.26);
                if fraction > 0.0 {
                    let fill = Rect::from_min_size(
                        track.min,
                        Vec2::new(PROGRESS_WIDTH * fraction, track.height()),
                    );
                    painter.rect_filled(
                        fill,
                        CornerRadius::same(2),
                        Color32::from_rgb(226, 181, 139),
                    );
                }
                x += PROGRESS_WIDTH + COPY_GAP;
                let label = percent
                    .map(|value| format!("{}%", value.min(100)))
                    .unwrap_or_else(|| "…".to_owned());
                painter.text(
                    Pos2::new(x + PERCENT_WIDTH, center_y),
                    Align2::RIGHT_CENTER,
                    label,
                    theme::ui(10.5),
                    alpha(theme::PAPER, 0.58),
                );
                x += PERCENT_WIDTH;
            }

            if let Some((label, chosen)) = plan.primary {
                x += BANNER_GAP;
                let button_rect = Rect::from_min_size(
                    Pos2::new(x, center_y - ACTION_HEIGHT / 2.0),
                    Vec2::new(primary_width, ACTION_HEIGHT),
                );
                let response = widgets::button(
                    ui,
                    button_rect,
                    ("update-banner", "primary"),
                    label,
                    ButtonKind::Primary,
                    view.enabled,
                );
                if response.clicked() {
                    action = chosen;
                }
                x += primary_width;

                if plan.later {
                    x += 3.0;
                    let later_rect = Rect::from_min_size(
                        Pos2::new(x, center_y - ACTION_HEIGHT / 2.0),
                        Vec2::new(later_width, ACTION_HEIGHT),
                    );
                    let response = widgets::button(
                        ui,
                        later_rect,
                        ("update-banner", "later"),
                        "稍后",
                        ButtonKind::Ghost,
                        view.enabled,
                    );
                    if response.clicked() {
                        action = BannerAction::Dismiss;
                    }
                    x += later_width;
                }
            }

            if let Some(tooltip) = plan.dismiss_tooltip {
                x += BANNER_GAP;
                let dismiss_rect = Rect::from_center_size(
                    Pos2::new(x + DISMISS_SIZE / 2.0, center_y),
                    Vec2::new(DISMISS_SIZE, DISMISS_SIZE),
                );
                let response = widgets::icon_button(
                    ui,
                    dismiss_rect,
                    ("update-banner", "dismiss"),
                    "close",
                    view.enabled,
                    false,
                    tooltip,
                );
                if response.clicked() {
                    action = BannerAction::Dismiss;
                }
                x += DISMISS_SIZE;
            }
            let _ = x;
        });

    BannerOutput {
        action,
        rect: Some(rect),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(phase: Phase) -> UpdateView {
        UpdateView {
            phase,
            visible: true,
            enabled: true,
            failure: None,
            reinstall: false,
        }
    }

    fn failed(
        stage: FailureStage,
        version: Option<&str>,
        failure: Option<UpdateFailure>,
        reinstall: bool,
    ) -> UpdateView {
        UpdateView {
            phase: Phase::Failed {
                stage,
                version: version.map(str::to_owned),
                manual: true,
            },
            visible: true,
            enabled: true,
            failure,
            reinstall,
        }
    }

    fn failed_copy(view: &UpdateView) -> (String, &'static str) {
        let plan = plan(view).expect("a failed phase always has a plan");
        (
            plan.title,
            plan.detail
                .expect("failure plans always explain themselves"),
        )
    }

    fn visible_phases() -> Vec<Phase> {
        vec![
            Phase::Checking { manual: true },
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 42,
                total: Some(100),
                percent: Some(42),
            },
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 42,
                total: None,
                percent: None,
            },
            Phase::Ready {
                version: "1.21.0".to_owned(),
            },
            Phase::Installing {
                version: "1.21.0".to_owned(),
            },
            Phase::Current { manual: true },
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: true,
            },
            Phase::Failed {
                stage: FailureStage::Download,
                version: Some("1.21.0".to_owned()),
                manual: true,
            },
            Phase::Failed {
                stage: FailureStage::Install,
                version: Some("1.21.0".to_owned()),
                manual: true,
            },
        ]
    }

    fn run(ctx: &egui::Context, view: &UpdateView, width: f32, height: f32) -> BannerOutput {
        run_events(ctx, view, width, height, Vec::new())
    }

    fn run_events(
        ctx: &egui::Context,
        view: &UpdateView,
        width: f32,
        height: f32,
        events: Vec<egui::Event>,
    ) -> BannerOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height))),
            events,
            ..Default::default()
        };
        let mut output = None;
        let mut frame = ctx.run_pass(input, |ctx| {
            output = Some(banner(
                ctx,
                Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)),
                view,
            ));
        });
        // The test has no renderer to consume a newly created font texture.
        // Dropping a pending texture delta would trip epaint's drop guard.
        frame.textures_delta.clear();
        output.unwrap()
    }

    fn click(
        ctx: &egui::Context,
        view: &UpdateView,
        width: f32,
        height: f32,
        at: Pos2,
    ) -> BannerOutput {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Hover first, then press and release, matching egui's own click tests.
        run_events(
            ctx,
            view,
            width,
            height,
            vec![egui::Event::PointerMoved(at)],
        );
        let down = run_events(ctx, view, width, height, vec![button(true)]);
        assert_eq!(down.action, BannerAction::None, "down alone is not a click");
        run_events(ctx, view, width, height, vec![button(false)])
    }

    fn dismiss_center(rect: Rect) -> Pos2 {
        Pos2::new(
            rect.right() - BANNER_RIGHT - DISMISS_SIZE / 2.0,
            rect.center().y,
        )
    }

    fn ready_button_centers(ctx: &egui::Context, rect: Rect) -> (Pos2, Pos2) {
        let primary_width = text_width(ctx, "重启更新", 11.5) + 24.0;
        let later_width = text_width(ctx, "稍后", 11.5) + 16.0;
        let later = Pos2::new(
            rect.right() - BANNER_RIGHT - later_width / 2.0,
            rect.center().y,
        );
        let primary = Pos2::new(
            later.x - later_width / 2.0 - 3.0 - primary_width / 2.0,
            rect.center().y,
        );
        (primary, later)
    }

    #[test]
    fn hidden_and_idle_views_draw_nothing() {
        let ctx = egui::Context::default();
        let mut hidden = view(Phase::Ready {
            version: "1.21.0".to_owned(),
        });
        hidden.visible = false;
        let out = run(&ctx, &hidden, 860.0, 620.0);
        assert_eq!(out.action, BannerAction::None);
        assert!(out.rect.is_none());

        let idle = view(Phase::Idle);
        let out = run(&ctx, &idle, 860.0, 620.0);
        assert_eq!(out.action, BannerAction::None);
        assert!(out.rect.is_none());
    }

    #[test]
    fn every_visible_phase_is_a_centred_top_banner_inside_the_window() {
        for phase in visible_phases() {
            let ctx = egui::Context::default();
            let out = run(&ctx, &view(phase.clone()), 860.0, 620.0);
            let rect = out
                .rect
                .unwrap_or_else(|| panic!("no banner for {phase:?}"));
            assert!((rect.top() - 82.0).abs() < 0.01, "{phase:?}");
            assert!((rect.height() - 43.0).abs() < 0.01, "{phase:?}");
            assert!((rect.center().x - 430.0).abs() < 0.01, "{phase:?} {rect:?}");
            assert!(rect.width() <= 860.0 - 44.0 + 0.01, "{phase:?} {rect:?}");
            assert!(rect.left() >= 22.0 - 0.01, "{phase:?} {rect:?}");
            assert!(rect.right() <= 838.0 + 0.01, "{phase:?} {rect:?}");
            assert_eq!(out.action, BannerAction::None);
        }
    }

    #[test]
    fn the_banner_follows_the_window_centre_at_other_supported_widths() {
        for width in [960.0, 1040.0, 1280.0, 1600.0] {
            for phase in visible_phases() {
                let ctx = egui::Context::default();
                let out = run(&ctx, &view(phase.clone()), width, 720.0);
                let rect = out.rect.unwrap();
                assert!(
                    (rect.center().x - width / 2.0).abs() < 0.01,
                    "{phase:?} at {width}: {rect:?}"
                );
                assert!(rect.left() >= 22.0, "{phase:?} at {width}");
                assert!(rect.right() <= width - 22.0 + 0.01, "{phase:?} at {width}");
            }
        }
    }

    #[test]
    fn disabled_previews_still_draw_but_have_no_enabled_copy() {
        for phase in visible_phases() {
            let ctx = egui::Context::default();
            let mut disabled = view(phase.clone());
            disabled.enabled = false;
            let out = run(&ctx, &disabled, 860.0, 620.0);
            assert!(out.rect.is_some(), "{phase:?}");
            assert_eq!(out.action, BannerAction::None, "{phase:?}");
        }
    }

    #[test]
    fn a_download_failure_without_a_version_still_draws_clean_copy() {
        let ctx = egui::Context::default();
        let phase = Phase::Failed {
            stage: FailureStage::Download,
            version: None,
            manual: true,
        };
        let out = run(&ctx, &view(phase), 860.0, 620.0);
        assert!(out.rect.is_some());
    }

    #[test]
    fn dismiss_buttons_report_dismiss_for_every_phase_that_has_them() {
        for phase in [
            Phase::Checking { manual: true },
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 42,
                total: Some(100),
                percent: Some(42),
            },
            Phase::Current { manual: true },
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: true,
            },
        ] {
            let ctx = egui::Context::default();
            let view = view(phase.clone());
            let rect = run(&ctx, &view, 860.0, 620.0).rect.unwrap();
            let out = click(&ctx, &view, 860.0, 620.0, dismiss_center(rect));
            assert_eq!(out.action, BannerAction::Dismiss, "{phase:?}");
            assert_eq!(out.rect, Some(rect), "the visual banner is unchanged");
        }
    }

    #[test]
    fn ready_banner_buttons_install_or_dismiss_and_disabled_preview_does_nothing() {
        let view_ready = view(Phase::Ready {
            version: "1.21.0".to_owned(),
        });

        let ctx = egui::Context::default();
        let rect = run(&ctx, &view_ready, 860.0, 620.0).rect.unwrap();
        let (primary, later) = ready_button_centers(&ctx, rect);
        assert_eq!(
            click(&ctx, &view_ready, 860.0, 620.0, primary).action,
            BannerAction::Install
        );
        assert_eq!(
            click(&ctx, &view_ready, 860.0, 620.0, later).action,
            BannerAction::Dismiss,
            "稍后 only hides the banner"
        );
        assert_eq!(
            click(
                &ctx,
                &view_ready,
                860.0,
                620.0,
                Pos2::new(rect.left() + 20.0, rect.center().y)
            )
            .action,
            BannerAction::None,
            "clicking the banner copy is not an action"
        );

        let disabled_ctx = egui::Context::default();
        let mut disabled = view_ready;
        disabled.enabled = false;
        let rect = run(&disabled_ctx, &disabled, 860.0, 620.0).rect.unwrap();
        let (primary, later) = ready_button_centers(&disabled_ctx, rect);
        assert_eq!(
            click(&disabled_ctx, &disabled, 860.0, 620.0, primary).action,
            BannerAction::None
        );
        assert_eq!(
            click(&disabled_ctx, &disabled, 860.0, 620.0, later).action,
            BannerAction::None
        );
    }

    #[test]
    fn failed_banners_retry_or_dismiss() {
        let ctx = egui::Context::default();
        let view_failed = view(Phase::Failed {
            stage: FailureStage::Download,
            version: Some("1.21.0".to_owned()),
            manual: true,
        });
        let rect = run(&ctx, &view_failed, 860.0, 620.0).rect.unwrap();
        let retry_width = text_width(&ctx, "重试", 11.5) + 24.0;
        let retry_right = rect.right() - BANNER_RIGHT - DISMISS_SIZE - BANNER_GAP;
        let retry = Pos2::new(retry_right - retry_width / 2.0, rect.center().y);
        assert_eq!(
            click(&ctx, &view_failed, 860.0, 620.0, retry).action,
            BannerAction::Retry
        );
        assert_eq!(
            click(&ctx, &view_failed, 860.0, 620.0, dismiss_center(rect)).action,
            BannerAction::Dismiss
        );
    }

    #[test]
    fn failure_copy_distinguishes_network_checksum_manifest_disk_and_installer() {
        // Check: offline keeps the calm line; a bad manifest says the source
        // did not return usable version data.
        let (_, offline) = failed_copy(&failed(FailureStage::Check, None, None, false));
        assert!(offline.contains("网络不可用不影响聆听"));
        let (_, network) = failed_copy(&failed(
            FailureStage::Check,
            None,
            Some(UpdateFailure::Network),
            false,
        ));
        assert_eq!(network, offline);
        let (_, manifest) = failed_copy(&failed(
            FailureStage::Check,
            None,
            Some(UpdateFailure::Manifest),
            false,
        ));
        assert!(manifest.contains("更新源没有返回可用的版本信息"));
        assert_ne!(manifest, offline);

        // Download: each cause gets its own sentence, and none leaks a path
        // or an internal identifier.
        let download = |failure: Option<UpdateFailure>| {
            failed_copy(&failed(
                FailureStage::Download,
                Some("1.21.0"),
                failure,
                false,
            ))
        };
        let (title, network) = download(Some(UpdateFailure::Network));
        assert_eq!(title, "新版本 1.21.0 下载未完成");
        assert!(network.contains("下载时网络中断了"));
        let (_, verify) = download(Some(UpdateFailure::Verify));
        assert!(verify.contains("没有通过校验"));
        let (_, disk) = download(Some(UpdateFailure::Disk));
        assert!(disk.contains("无法写入更新文件"));
        let (_, fallback) = download(Some(UpdateFailure::Manifest));
        assert!(fallback.contains("当前版本不受影响"));
        for (_, detail) in [
            download(Some(UpdateFailure::Network)),
            download(Some(UpdateFailure::Verify)),
            download(Some(UpdateFailure::Disk)),
            download(Some(UpdateFailure::Manifest)),
        ] {
            assert!(!detail.contains("staging") && !detail.contains("setup.exe"));
            assert!(!detail.contains('/') && !detail.contains('\\'));
        }
        assert_ne!(network, verify);
        assert_ne!(verify, disk);

        // Install: a retained installer says retry only relaunches it; a
        // drained failure does not make that promise.
        let (_, relaunch) = failed_copy(&failed(
            FailureStage::Install,
            Some("1.21.0"),
            Some(UpdateFailure::Installer),
            true,
        ));
        assert!(relaunch.contains("不会重新下载"));
        let (_, launch_no_installer) = failed_copy(&failed(
            FailureStage::Install,
            Some("1.21.0"),
            Some(UpdateFailure::Installer),
            false,
        ));
        assert!(!launch_no_installer.contains("不会重新下载"));
        assert!(launch_no_installer.contains("当前版本仍然保留"));
        let (_, verify_install) = failed_copy(&failed(
            FailureStage::Install,
            Some("1.21.0"),
            Some(UpdateFailure::Verify),
            false,
        ));
        assert!(verify_install.contains("安装前的校验没有通过"));
        assert_ne!(relaunch, verify_install);
    }

    #[test]
    fn banner_bottom_matches_what_is_actually_painted() {
        let visible = view(Phase::Failed {
            stage: FailureStage::Check,
            version: None,
            manual: true,
        });
        assert_eq!(banner_bottom(&visible), Some(BANNER_TOP + BANNER_HEIGHT));
        let mut hidden = visible;
        hidden.visible = false;
        assert_eq!(banner_bottom(&hidden), None);
        let idle = view(Phase::Idle);
        assert_eq!(banner_bottom(&idle), None);
        assert_eq!(banner_bottom_value(), BANNER_TOP + BANNER_HEIGHT);
    }
}
