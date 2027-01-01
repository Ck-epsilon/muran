//! The three-way close prompt. Painting is kept in its own file so the
//! compact-window shell does not have to know about fonts or layout, and so
//! `caption_ui` in `floating.rs` remains untouched.

use crate::theme::{self, alpha};
use crate::widgets;
use crate::window_shell::{CloseChoice, CloseDialog};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};

pub const DIALOG_WIDTH: f32 = 660.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogDecision {
    Choose(CloseChoice),
    Cancel,
}

/// Which compact surfaces the dialog can honestly offer right now. A tray
/// that never came up or a library with no works must not be presented as a
/// working way out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseDialogAvailability {
    pub tray_available: bool,
    pub sill_available: bool,
}

struct ChoiceCopy {
    title: &'static str,
    note: &'static str,
    detail: &'static str,
}

fn copy(choice: CloseChoice, availability: CloseDialogAvailability) -> ChoiceCopy {
    match choice {
        CloseChoice::Sill if availability.sill_available => ChoiceCopy {
                title: "窗台模式",
                note: "推荐 · 留一扇小窗",
                detail: "主窗收起，桌面右下角留下一张置顶小画窗：插画、字幕与进度一直在。鼠标移上去，才浮出播放、上一句、下一句和返回主窗。",
            },
        CloseChoice::Sill => ChoiceCopy {
                title: "窗台模式",
                note: "暂时打不开",
                detail: "书库还是空的，暂时不能打开窗台。请先放入一张作品，再回来；也可以先取消，放好作品后再收起。",
            },
        CloseChoice::Tray if availability.tray_available => ChoiceCopy {
                title: "最小化到托盘",
                note: "安静地听",
                detail: "从任务栏收起，声音继续。单击系统托盘里的幕间，随时回到主窗。",
            },
        CloseChoice::Tray => ChoiceCopy {
                title: "最小化到托盘",
                note: "暂时不可用",
                detail: "系统托盘当前不可用，主窗暂时不能收进托盘。可以改用窗台模式或彻底关闭，也可以取消后稍后再试。",
            },
        CloseChoice::Exit => ChoiceCopy {
            title: "彻底关闭幕间",
            note: "结束这段聆听",
            detail: "停止播放并退出应用。最后的播放位置和聆听时间会先保存。",
        },
    }
}

fn icon_for(choice: CloseChoice) -> &'static str {
    match choice {
        CloseChoice::Sill => "sill",
        CloseChoice::Tray => "captions",
        CloseChoice::Exit => "close",
    }
}

/// Paint one left-aligned wrapped paragraph and return the height it used.
fn paragraph(
    painter: &egui::Painter,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> f32 {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = usize::MAX;
    let galley = painter.layout_job(job);
    let height = galley.size().y;
    painter.galley(pos, galley, color);
    height
}

fn decision_from_focus(focus: usize) -> DialogDecision {
    match focus {
        0 => DialogDecision::Choose(CloseChoice::Sill),
        1 => DialogDecision::Choose(CloseChoice::Tray),
        2 => DialogDecision::Choose(CloseChoice::Exit),
        _ => DialogDecision::Cancel,
    }
}

fn activate_by_keyboard(ui: &Ui) -> Option<bool> {
    let (tab_forward, tab_backward) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::Tab),
            input.consume_key(Modifiers::SHIFT, Key::Tab),
        )
    });
    if tab_backward {
        Some(true)
    } else if tab_forward {
        Some(false)
    } else {
        None
    }
}

/// Show the modal if it is open. The caller owns all state transitions; this
/// function only returns the user's intent and never starts a close itself.
pub fn show(
    ctx: &egui::Context,
    dialog: &mut CloseDialog,
    availability: CloseDialogAvailability,
) -> Option<DialogDecision> {
    if !dialog.is_open() {
        return None;
    }
    let idle = dialog.busy().is_none();
    let mut chosen: Option<DialogDecision> = None;
    let mut tab: Option<bool> = None;
    let focus = dialog.focus();
    let frame = Frame::NONE
        .fill(Color32::from_rgb(35, 21, 29))
        .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.42)))
        .corner_radius(19.0)
        .inner_margin(Margin {
            left: 30,
            right: 30,
            top: 29,
            bottom: 20,
        });
    let modal = egui::Modal::new(egui::Id::new("muran-close-prompt"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 190))
        .show(ctx, |ui| {
            // The old dialog is 660 px wide including its 30 px side padding.
            let width = DIALOG_WIDTH - 60.0;
            ui.set_width(width);
            let painter = ui.painter().clone();

            if idle {
                tab = activate_by_keyboard(ui);
                if tab.is_none() {
                    let activated = ui.input(|input| {
                        input.key_pressed(Key::Enter) || input.key_pressed(Key::Space)
                    });
                    if activated {
                        chosen = Some(decision_from_focus(focus));
                    }
                }
            }

            // Kicker and the small dismiss X share the first row.
            let (kicker_rect, _) = ui.allocate_exact_size(Vec2::new(width, 15.0), Sense::hover());
            painter.text(
                kicker_rect.left_center(),
                Align2::LEFT_CENTER,
                "幕间 · 先把声音留住",
                theme::ui(10.8),
                alpha(theme::COPPER_BRIGHT, 0.86),
            );
            let x_rect = Rect::from_center_size(
                Pos2::new(kicker_rect.right() - 2.5, kicker_rect.top() + 3.5),
                Vec2::splat(28.0),
            );
            let x_response = ui.interact(
                x_rect,
                ui.make_persistent_id("muran-close-x"),
                if idle { Sense::click() } else { Sense::hover() },
            );
            x_response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, idle, "取消并继续聆听")
            });
            let x_hover = idle && x_response.hovered();
            if x_hover {
                painter.circle_filled(x_rect.center(), 13.0, alpha(theme::PAPER, 0.07));
            }
            widgets::draw_icon(
                &painter,
                "close",
                x_rect.center(),
                14.0,
                if idle {
                    alpha(theme::PAPER, if x_hover { 0.95 } else { 0.62 })
                } else {
                    alpha(theme::PAPER, 0.25)
                },
            );
            if x_hover {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if idle && x_response.clicked() {
                chosen = Some(DialogDecision::Cancel);
            }

            ui.add_space(8.0);
            let (title_rect, _) = ui.allocate_exact_size(Vec2::new(width, 45.0), Sense::hover());
            painter.text(
                title_rect.left_top(),
                Align2::LEFT_TOP,
                "要怎样收起幕间？",
                theme::display(32.0),
                theme::PAPER,
            );
            ui.add_space(8.0);
            let (desc_rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
            paragraph(
                &painter,
                desc_rect.left_top(),
                "你还在听。前两种只是把窗口收起来，当前曲目、位置和循环都会继续。",
                theme::ui(12.0),
                alpha(theme::PAPER, 0.61),
                width.min(520.0),
            );
            ui.add_space(19.0);

            for choice in CloseChoice::ALL {
                let index = choice.index();
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 69.0), Sense::hover());
                let response = ui.interact(
                    rect,
                    ui.make_persistent_id(("muran-close-choice", index)),
                    if idle { Sense::click() } else { Sense::hover() },
                );
                let hover = idle && response.hovered();
                let focused = idle && focus == index;
                if hover {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                if idle && response.clicked() {
                    chosen = Some(DialogDecision::Choose(choice));
                }
                let copy = copy(choice, availability);
                let accessible = format!("{}，{}。{}", copy.title, copy.note, copy.detail);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, idle, accessible.as_str())
                });
                let available = match choice {
                    CloseChoice::Sill => availability.sill_available,
                    CloseChoice::Tray => availability.tray_available,
                    CloseChoice::Exit => true,
                };
                let fill = if hover {
                    Color32::from_rgb(57, 34, 43)
                } else if choice == CloseChoice::Sill && available {
                    Color32::from_rgb(45, 29, 37)
                } else {
                    Color32::from_rgb(40, 25, 33)
                };
                let outline = if focused {
                    alpha(theme::COPPER_BRIGHT, 0.90)
                } else if hover {
                    alpha(theme::COPPER, 0.52)
                } else {
                    alpha(theme::COPPER, 0.19)
                };
                painter.rect_filled(rect, 12.0, fill);
                painter.rect_stroke(
                    rect,
                    12.0,
                    Stroke::new(if focused { 1.6 } else { 1.0 }, outline),
                    StrokeKind::Inside,
                );
                if focused {
                    painter.rect_stroke(
                        rect.expand(2.0),
                        14.0,
                        Stroke::new(1.0, alpha(theme::COPPER_BRIGHT, 0.35)),
                        StrokeKind::Outside,
                    );
                }
                let icon_rect = Rect::from_center_size(
                    rect.left_center() + Vec2::new(32.0, 0.0),
                    Vec2::splat(38.0),
                );
                painter.rect_filled(
                    icon_rect,
                    11.0,
                    if hover {
                        alpha(theme::COPPER_BRIGHT, 0.14)
                    } else {
                        alpha(theme::PAPER, 0.055)
                    },
                );
                widgets::draw_icon(
                    &painter,
                    icon_for(choice),
                    icon_rect.center(),
                    18.0,
                    alpha(
                        theme::COPPER_BRIGHT,
                        if idle && available { 0.94 } else { 0.45 },
                    ),
                );
                let text_x = rect.left() + 63.0;
                let title_color = alpha(theme::PAPER, if idle { 0.96 } else { 0.50 });
                painter.text(
                    Pos2::new(text_x, rect.top() + 13.0),
                    Align2::LEFT_TOP,
                    copy.title,
                    theme::ui(14.0),
                    title_color,
                );
                let title_width = painter
                    .layout_no_wrap(copy.title.to_owned(), theme::ui(14.0), title_color)
                    .size()
                    .x;
                painter.text(
                    Pos2::new(text_x + title_width + 9.0, rect.top() + 15.0),
                    Align2::LEFT_TOP,
                    copy.note,
                    theme::ui(10.0),
                    alpha(theme::COPPER, if idle { 0.86 } else { 0.42 }),
                );
                paragraph(
                    &painter,
                    Pos2::new(text_x, rect.top() + 37.0),
                    copy.detail,
                    theme::ui(10.8),
                    alpha(theme::PAPER, if idle { 0.64 } else { 0.34 }),
                    width - 63.0 - 43.0,
                );
                painter.text(
                    Pos2::new(rect.right() - 22.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    "→",
                    theme::ui(16.0),
                    alpha(theme::COPPER, if idle { 0.68 } else { 0.28 }),
                );
                if choice != CloseChoice::Exit {
                    ui.add_space(8.0);
                }
            }

            if let Some(problem) = dialog.problem_text() {
                ui.add_space(10.0);
                let problem_color = Color32::from_rgb(255, 224, 210);
                let galley = painter.layout_job(LayoutJob::simple(
                    problem,
                    theme::ui(10.7),
                    problem_color,
                    width - 22.0,
                ));
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(width, (galley.size().y + 14.0).max(36.0)),
                    Sense::hover(),
                );
                painter.rect_filled(rect, 9.0, alpha(Color32::from_rgb(68, 26, 30), 0.76));
                painter.rect_stroke(
                    rect,
                    9.0,
                    Stroke::new(1.0, alpha(Color32::from_rgb(238, 154, 136), 0.42)),
                    StrokeKind::Inside,
                );
                painter.galley(
                    Pos2::new(rect.left() + 11.0, rect.top() + 7.0),
                    galley,
                    problem_color,
                );
            }

            ui.add_space(15.0);
            let (footer, _) = ui.allocate_exact_size(Vec2::new(width, 49.0), Sense::hover());
            painter.line_segment(
                [footer.left_top(), footer.right_top()],
                Stroke::new(1.0, alpha(theme::PAPER, 0.09)),
            );
            let footer_center_y = footer.top() + 32.0;
            painter.text(
                Pos2::new(footer.left(), footer_center_y),
                Align2::LEFT_CENTER,
                dialog.status_text(),
                theme::ui(10.7),
                if idle {
                    alpha(theme::PAPER, 0.47)
                } else {
                    alpha(theme::COPPER_BRIGHT, 0.82)
                },
            );
            let cancel_rect = Rect::from_min_size(
                Pos2::new(footer.right() - 128.0, footer.top() + 15.0),
                Vec2::new(128.0, 34.0),
            );
            let cancel_response = ui.interact(
                cancel_rect,
                ui.make_persistent_id("muran-close-cancel"),
                if idle { Sense::click() } else { Sense::hover() },
            );
            cancel_response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, idle, "取消，继续聆听")
            });
            let cancel_hover = idle && cancel_response.hovered();
            let cancel_focus = idle && focus == CloseDialog::FOCUS_CANCEL;
            if cancel_hover {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if idle && cancel_response.clicked() {
                chosen = Some(DialogDecision::Cancel);
            }
            painter.rect_filled(
                cancel_rect,
                10.0,
                if cancel_hover {
                    Color32::from_rgb(63, 39, 47)
                } else {
                    Color32::from_rgb(46, 29, 37)
                },
            );
            painter.rect_stroke(
                cancel_rect,
                10.0,
                Stroke::new(
                    if cancel_focus { 1.6 } else { 1.0 },
                    if cancel_focus {
                        alpha(theme::COPPER_BRIGHT, 0.88)
                    } else {
                        alpha(theme::COPPER, 0.24)
                    },
                ),
                StrokeKind::Inside,
            );
            painter.text(
                cancel_rect.center(),
                Align2::CENTER_CENTER,
                "取消，继续聆听",
                theme::ui(11.6),
                alpha(theme::PAPER, if idle { 0.91 } else { 0.38 }),
            );
        });

    if let Some(backwards) = tab {
        dialog.tab(backwards);
        ctx.request_repaint();
        return None;
    }
    if let Some(decision) = chosen {
        return Some(decision);
    }
    if modal.should_close() && idle {
        return Some(DialogDecision::Cancel);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{copy, CloseDialogAvailability};
    use crate::window_shell::CloseChoice;

    #[test]
    fn unavailable_choices_never_claim_to_work_or_recommend_themselves() {
        let none = CloseDialogAvailability {
            tray_available: false,
            sill_available: false,
        };
        let sill = copy(CloseChoice::Sill, none);
        assert_eq!(sill.note, "暂时打不开");
        assert!(!sill.note.contains("推荐"));
        assert!(!sill.detail.contains("推荐"));
        assert!(sill.detail.contains("书库还是空的"));

        let tray = copy(CloseChoice::Tray, none);
        assert_eq!(tray.note, "暂时不可用");
        assert!(tray.detail.contains("系统托盘当前不可用"));
        // The detail must never promise that choosing it will work.
        assert!(!tray.detail.contains("随时回到主窗"));

        let all = CloseDialogAvailability {
            tray_available: true,
            sill_available: true,
        };
        assert!(copy(CloseChoice::Sill, all).note.contains("推荐"));
        assert!(copy(CloseChoice::Tray, all).detail.contains("随时回到主窗"));
        // Exit is always honest, regardless of compact-surface availability.
        assert_eq!(copy(CloseChoice::Exit, none).title, "彻底关闭幕间");
    }
}
