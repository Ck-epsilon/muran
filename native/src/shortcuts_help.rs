//! The user-facing keyboard sheet and its small, editable focus model.
//!
//! `keymap` is the only source of listening bindings; the table below is
//! checked against every binding by a test. Rendering is a real modal, but
//! keyboard navigation does not depend on egui focus so a focused background
//! slider cannot redirect Tab, arrows, Enter or Escape.

use crate::keymap::{HelpCommand, HelpTopic};
use crate::theme::{self, alpha};
use crate::widgets::{self, ButtonKind};
use eframe::egui::{
    self, Align2, Color32, Context, Frame, Id, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};

pub struct HelpEntry {
    pub keys: &'static str,
    pub label: &'static str,
    pub topics: &'static [HelpTopic],
}

pub struct HelpSection {
    pub title: &'static str,
    pub entries: &'static [HelpEntry],
    pub note: &'static str,
}

const ROW_HEIGHT: f32 = 30.0;
const LISTEN_NOTES: &str = "先选好聆听文件夹并载入作品。输入文字时，按键先交给输入框；焦点在按钮或其他控件上时，空格仍然播放 / 暂停，Enter 仍激活控件。不记快捷键也可以：移动鼠标，悬停图标会显示名称和快捷键。";
const WINDOW_NOTES: &str = "悬浮字幕没有关闭按钮：按 Ctrl+Alt+B、单击系统托盘里的幕间，或再次打开幕间即可返回主窗；主窗最小化时托盘左键也能恢复。主窗右上角 × 打开关闭提示，可选窗台、托盘或彻底关闭。";

/// Four groups from the old help drawer. Each listening action has a row
/// (numeric parameters included); `Ctrl+Alt+B` and Esc are window-level
/// behavior, not entries in `keymap::BINDINGS`.
pub const HELP_SECTIONS: &[HelpSection] = &[
    HelpSection {
        title: "听",
        entries: &[
            HelpEntry {
                keys: "空格",
                label: "播放 / 暂停",
                topics: &[HelpTopic::TogglePlay],
            },
            HelpEntry {
                keys: "← / →",
                label: "后退 / 前进 5 秒",
                topics: &[HelpTopic::SeekBy],
            },
            HelpEntry {
                keys: "Home / End",
                label: "开头 / 结束前 1.2 秒",
                topics: &[HelpTopic::SeekStart, HelpTopic::SeekBeforeEnd],
            },
            HelpEntry {
                keys: "R",
                label: "从头开始（暂停时也会播放）",
                topics: &[HelpTopic::ReplayFromStart],
            },
            HelpEntry {
                keys: "PageUp / PageDown",
                label: "上一首 / 下一首",
                topics: &[HelpTopic::StepTrack],
            },
            HelpEntry {
                keys: "1 – 9 / 0",
                label: "当前作品第 1–9 首 / 第 10 首",
                topics: &[HelpTopic::SelectTrack],
            },
            HelpEntry {
                keys: "[ / ]",
                label: "上一部 / 下一部作品（不环绕）",
                topics: &[HelpTopic::StepWork],
            },
            HelpEntry {
                keys: "Enter",
                label: "播放出错时重试",
                topics: &[HelpTopic::RetryPlayback],
            },
        ],
        note: LISTEN_NOTES,
    },
    HelpSection {
        title: "声音",
        entries: &[
            HelpEntry {
                keys: "↑ / ↓",
                label: "音量加 / 减 5%",
                topics: &[HelpTopic::VolumeBy],
            },
            HelpEntry {
                keys: "M",
                label: "静音 / 恢复",
                topics: &[HelpTopic::ToggleMute],
            },
            HelpEntry {
                keys: "E",
                label: "原声 / 调音切换",
                topics: &[HelpTopic::CycleTone],
            },
        ],
        note: "音量按整 5% 调整；音色在原声与调音之间切换。",
    },
    HelpSection {
        title: "字幕",
        entries: &[
            HelpEntry {
                keys: ", / .",
                label: "提前 / 延后 0.1 秒",
                topics: &[HelpTopic::NudgeOffset],
            },
            HelpEntry {
                keys: "Shift+, / Shift+.",
                label: "微调：提前 / 延后 0.02 秒",
                topics: &[HelpTopic::NudgeOffset],
            },
            HelpEntry {
                keys: "Backspace",
                label: "恢复正好",
                topics: &[HelpTopic::ResetOffset],
            },
            HelpEntry {
                keys: "V",
                label: "选择字幕…",
                topics: &[HelpTopic::ChooseSubtitle],
            },
            HelpEntry {
                keys: "S",
                label: "循环 / 取消循环当前句",
                topics: &[HelpTopic::ToggleSentenceLoop],
            },
            HelpEntry {
                keys: "Shift+PageUp / Shift+PageDown",
                label: "上一句 / 下一句",
                topics: &[HelpTopic::StepSentence],
            },
        ],
        note: "对齐偏移随当前字幕自动保存。Shift 用于区分逐句与逐首。",
    },
    HelpSection {
        title: "窗口与面板",
        entries: &[
            HelpEntry {
                keys: "T",
                label: "窗口置顶 / 取消置顶",
                topics: &[HelpTopic::TogglePinned],
            },
            HelpEntry {
                keys: "B",
                label: "进入悬浮字幕（进入后主窗隐藏，返回见下行）",
                topics: &[HelpTopic::ToggleFloating],
            },
            HelpEntry {
                keys: "Ctrl+Alt+B",
                label: "从悬浮字幕或窗台返回（全局热键；也可点托盘图标）",
                topics: &[],
            },
            HelpEntry {
                keys: "右上角 ×",
                label: "窗台、托盘、彻底关闭，或取消",
                topics: &[],
            },
            HelpEntry {
                keys: "Ctrl+O",
                label: "选择聆听文件夹…",
                topics: &[HelpTopic::ChooseFolder],
            },
            HelpEntry {
                keys: "F5",
                label: "重新扫描聆听文件夹",
                topics: &[HelpTopic::Rescan],
            },
            HelpEntry {
                keys: "L",
                label: "馆藏：当前作品的曲目",
                topics: &[HelpTopic::OpenTracksDetail],
            },
            HelpEntry {
                keys: "C",
                label: "馆藏：当前作品的插画",
                topics: &[HelpTopic::OpenArtworkDetail],
            },
            HelpEntry {
                keys: "O",
                label: "打开馆藏",
                topics: &[HelpTopic::OpenLibrary],
            },
            HelpEntry {
                keys: "H",
                label: "打开这张快捷键表",
                topics: &[HelpTopic::OpenHelp],
            },
            HelpEntry {
                keys: "Esc",
                label: "关闭快捷键表",
                topics: &[],
            },
        ],
        note: WINDOW_NOTES,
    },
];

pub const CLOSE_FOCUS: HelpFocus = HelpFocus::Close;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpFocus {
    Close,
    Section(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutsHelp {
    open: bool,
    section: usize,
    focus: HelpFocus,
}

impl Default for ShortcutsHelp {
    fn default() -> Self {
        Self {
            open: false,
            section: 0,
            focus: CLOSE_FOCUS,
        }
    }
}

/// A modal must not leave a text caret or another widget consuming keys
/// underneath it. This also releases a mouse-clicked slider that was still
/// keyboard-focused before the sheet was opened.
fn release_widget_keyboard(ctx: &Context) {
    ctx.memory_mut(|memory| {
        if let Some(focused) = memory.focused() {
            memory.surrender_focus(focused);
        }
        memory.stop_text_input();
    });
}

impl ShortcutsHelp {
    pub const fn is_open(self) -> bool {
        self.open
    }

    pub const fn section(self) -> usize {
        self.section
    }

    pub const fn focus(self) -> HelpFocus {
        self.focus
    }

    /// Open on the first group with the visible close button focused. Reopening
    /// does not remember a stale focus from a widget that no longer exists.
    pub fn open(&mut self, ctx: &Context) {
        if self.open {
            return;
        }
        self.open = true;
        self.section = 0;
        self.focus = CLOSE_FOCUS;
        release_widget_keyboard(ctx);
    }

    pub fn close(&mut self, ctx: &Context) {
        if !self.open {
            return;
        }
        *self = Self::default();
        release_widget_keyboard(ctx);
    }

    /// Pointer selection: the selected tab is also the keyboard-focused tab.
    pub fn select_section(&mut self, index: usize) {
        if !self.open || index >= HELP_SECTIONS.len() {
            return;
        }
        self.section = index;
        self.focus = HelpFocus::Section(index);
    }

    fn next_focus(&mut self) {
        let last = HELP_SECTIONS.len() - 1;
        let next = match self.focus {
            HelpFocus::Section(index) if index < last => index + 1,
            HelpFocus::Section(_) => {
                self.focus = CLOSE_FOCUS;
                return;
            }
            CLOSE_FOCUS => 0,
        };
        self.select_section(next);
    }

    fn previous_focus(&mut self) {
        let next = match self.focus {
            CLOSE_FOCUS => Some(HELP_SECTIONS.len() - 1),
            HelpFocus::Section(index) => index.checked_sub(1),
        };
        match next {
            Some(index) => self.select_section(index),
            None => self.focus = CLOSE_FOCUS,
        }
    }

    fn step_section(&mut self, delta: isize) {
        let count = HELP_SECTIONS.len() as isize;
        let next = (self.section as isize + delta).rem_euclid(count) as usize;
        self.select_section(next);
    }

    /// The only transition entry point for keyboard input. `Close` is the
    /// only command that can change `is_open`; all others are ignored while
    /// the sheet is closed.
    pub fn handle_command(&mut self, ctx: &Context, command: HelpCommand) {
        if !self.open {
            return;
        }
        match command {
            HelpCommand::Close => self.close(ctx),
            HelpCommand::FocusNext => self.next_focus(),
            HelpCommand::FocusPrevious => self.previous_focus(),
            HelpCommand::SectionPrevious => self.step_section(-1),
            HelpCommand::SectionNext => self.step_section(1),
            // The selected section follows focus; Enter/Space activate the
            // focused tab, and the only action with an outside effect is the
            // close button.
            HelpCommand::Activate => {
                if self.focus == CLOSE_FOCUS {
                    self.close(ctx);
                } else if let HelpFocus::Section(index) = self.focus {
                    self.section = index;
                }
            }
        }
    }
}

fn paint_note(ui: &mut Ui, text: &str, width: f32) {
    if text.is_empty() {
        return;
    }
    let painter = ui.painter().clone();
    // Long notes must wrap instead of being clipped by the viewport. Lay the
    // text out first, then reserve exactly the height the galley needs so the
    // scroll area can reach the final wrapped line.
    let galley = painter.layout(text.to_owned(), theme::ui(9.8), theme::MUTED, width);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, galley.size().y), Sense::hover());
    painter.galley(rect.left_top(), galley, theme::MUTED);
}

/// Draw the open sheet at the top of the app's modal layer. Keyboard state is
/// advanced in `App::global_keys`; this function renders and handles pointer
/// selection, the X, the footer close and the backdrop/Escape fallback.
pub fn show(ctx: &Context, state: &mut ShortcutsHelp) {
    if !state.open {
        return;
    }
    let screen = ctx.content_rect();
    let width = (screen.width() - 100.0).clamp(620.0, 760.0);
    // The fixed chrome around the scroll area (inner margins, header, tabs,
    // rule and footer) is about 228 px. Keeping a further ~21 px of breathing
    // room above and below leaves the frame inside a 500 px tall window with
    // an explicit safe margin instead of nearly touching both screen edges.
    let max_content_height = (screen.height() - 270.0).clamp(120.0, 420.0);
    let frame = Frame::NONE
        .fill(Color32::from_rgb(34, 20, 28))
        .stroke(Stroke::new(1.0, alpha(theme::COPPER, 0.42)))
        .corner_radius(19.0)
        .inner_margin(Margin {
            left: 28,
            right: 28,
            top: 19,
            bottom: 15,
        });
    let mut close_clicked = false;
    let modal = egui::Modal::new(Id::new("muran-shortcuts-help"))
        .frame(frame)
        .backdrop_color(Color32::from_rgba_unmultiplied(8, 4, 8, 190))
        .show(ctx, |ui| {
            ui.set_width(width);
            // Every row and section uses an explicit rectangle and gap below.
            // Keep egui's implicit item spacing out of that geometry, otherwise
            // the last row of the longest tab is pushed under the footer.
            ui.spacing_mut().item_spacing.y = 0.0;
            let painter = ui.painter().clone();

            // Kicker and a small pointer dismiss X share the first row.
            let (kicker_rect, _) = ui.allocate_exact_size(Vec2::new(width, 16.0), Sense::hover());
            painter.text(
                kicker_rect.left_center(),
                Align2::LEFT_CENTER,
                "幕间 · 听音的键与手",
                theme::ui(10.6),
                alpha(theme::COPPER_BRIGHT, 0.86),
            );
            let x_rect = Rect::from_center_size(
                Pos2::new(kicker_rect.right() - 2.0, kicker_rect.center().y),
                Vec2::splat(27.0),
            );
            let x_response = ui.interact(x_rect, ui.id().with("shortcuts-help-x"), Sense::click());
            if x_response.hovered() {
                painter.circle_filled(x_rect.center(), 12.5, alpha(theme::PAPER, 0.08));
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            widgets::draw_icon(
                &painter,
                "close",
                x_rect.center(),
                13.0,
                alpha(theme::PAPER, if x_response.hovered() { 0.95 } else { 0.62 }),
            );
            if x_response.clicked() {
                close_clicked = true;
            }

            ui.add_space(4.0);
            let (title_rect, _) = ui.allocate_exact_size(Vec2::new(width, 43.0), Sense::hover());
            painter.text(
                title_rect.left_center(),
                Align2::LEFT_CENTER,
                "快捷键",
                theme::display(30.0),
                theme::PAPER,
            );
            let (subtitle_rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
            painter.text(
                subtitle_rect.left_center(),
                Align2::LEFT_CENTER,
                "让下一句、下一步和下一张画，都留在手边。",
                theme::ui(11.4),
                theme::MUTED,
            );
            ui.add_space(11.0);

            let (tabs_rect, _) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::hover());
            let gap = 8.0;
            let tab_width = (width - gap * 3.0) / 4.0;
            let mut clicked_tab = None;
            for index in 0..HELP_SECTIONS.len() {
                let rect = Rect::from_min_size(
                    Pos2::new(
                        tabs_rect.left() + index as f32 * (tab_width + gap),
                        tabs_rect.top(),
                    ),
                    Vec2::new(tab_width, 34.0),
                );
                // Paint first, then let the returned choice take effect next
                // frame; this keeps the borrow of `state` in this loop simple.
                let selected = state.section == index;
                let focused = state.focus == HelpFocus::Section(index);
                let response = ui.interact(
                    rect,
                    ui.id().with(("shortcuts-help-tab-paint", index)),
                    Sense::click(),
                );
                let hovered = response.hovered();
                let fill = if selected {
                    alpha(theme::COPPER, 0.16)
                } else if hovered {
                    alpha(theme::PAPER, 0.07)
                } else {
                    alpha(theme::PAPER, 0.035)
                };
                painter.rect_filled(rect, 8.0, fill);
                painter.rect_stroke(
                    rect,
                    8.0,
                    Stroke::new(
                        if focused { 1.5 } else { 0.8 },
                        if focused {
                            alpha(theme::COPPER_BRIGHT, 0.95)
                        } else if selected {
                            alpha(theme::COPPER, 0.55)
                        } else {
                            alpha(theme::PAPER, 0.12)
                        },
                    ),
                    StrokeKind::Inside,
                );
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    HELP_SECTIONS[index].title,
                    theme::ui(11.5),
                    if selected || focused {
                        theme::COPPER_BRIGHT
                    } else {
                        theme::PAPER
                    },
                );
                if hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if response.clicked() {
                    clicked_tab = Some(index);
                }
            }
            if let Some(index) = clicked_tab {
                state.select_section(index);
            }

            ui.add_space(11.0);
            let section = &HELP_SECTIONS[state.section];
            egui::ScrollArea::vertical()
                .id_salt(("shortcuts-help-scroll", state.section))
                .max_height(max_content_height)
                .auto_shrink([false, true])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    // Once content overflows, the scroll bar reserves a strip
                    // inside the viewport. Wrap rows and notes to the space
                    // that is actually left so the right edge stays unclipped.
                    let content_width = ui.available_width().min(width);
                    ui.set_width(content_width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let painter = ui.painter().clone();
                    for entry in section.entries {
                        let (row, _) = ui.allocate_exact_size(
                            Vec2::new(content_width, ROW_HEIGHT),
                            Sense::hover(),
                        );
                        let key_galley = painter.layout_no_wrap(
                            entry.keys.to_owned(),
                            theme::ui(10.2),
                            theme::COPPER_BRIGHT,
                        );
                        let pill_width = key_galley.size().x + 20.0;
                        let pill = Rect::from_min_size(
                            Pos2::new(row.right() - pill_width, row.center().y - 11.0),
                            Vec2::new(pill_width, 22.0),
                        );
                        painter.rect_filled(pill, 6.5, alpha(theme::PAPER, 0.055));
                        painter.rect_stroke(
                            pill,
                            6.5,
                            Stroke::new(0.8, alpha(theme::COPPER, 0.28)),
                            StrokeKind::Inside,
                        );
                        painter.galley(
                            Pos2::new(
                                pill.left() + 10.0,
                                pill.center().y - key_galley.size().y / 2.0,
                            ),
                            key_galley,
                            theme::COPPER_BRIGHT,
                        );
                        painter.text(
                            Pos2::new(row.left() + 2.0, row.center().y),
                            Align2::LEFT_CENTER,
                            entry.label,
                            theme::ui(12.0),
                            theme::PAPER,
                        );
                    }
                    paint_note(ui, section.note, content_width);
                });

            ui.add_space(9.0);
            let (rule_rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
            painter.line_segment(
                [rule_rect.left_center(), rule_rect.right_center()],
                Stroke::new(1.0, alpha(theme::PAPER, 0.09)),
            );
            ui.add_space(9.0);
            let (footer_rect, _) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::hover());
            painter.text(
                footer_rect.left_center(),
                Align2::LEFT_CENTER,
                "Tab / Shift+Tab 切换焦点 · ← / → 切换栏目 · Enter / 空格 激活 · Esc 关闭",
                theme::ui(9.8),
                theme::MUTED,
            );
            let close_rect = Rect::from_min_size(
                Pos2::new(footer_rect.right() - 92.0, footer_rect.top()),
                Vec2::new(92.0, 34.0),
            );
            let close_response = widgets::button(
                ui,
                close_rect,
                ui.id().with("shortcuts-help-close"),
                "关闭",
                ButtonKind::Soft,
                true,
            );
            if state.focus == CLOSE_FOCUS {
                painter.rect_stroke(
                    close_rect.expand(2.0),
                    10.0,
                    Stroke::new(1.4, alpha(theme::COPPER_BRIGHT, 0.88)),
                    StrokeKind::Outside,
                );
            }
            if close_response.clicked() {
                close_clicked = true;
            }
        });

    if close_clicked || modal.should_close() {
        state.close(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{route, Chord, HelpCommand, InputMode, Modifier, UiCommand};
    use eframe::egui::epaint::{ClippedShape, Shape};
    use eframe::egui::{
        Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase,
    };

    #[test]
    fn starts_closed_and_opens_on_listen_with_close_focused() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        assert!(!help.is_open());
        help.handle_command(&ctx, HelpCommand::FocusNext);
        assert_eq!(
            help,
            ShortcutsHelp::default(),
            "commands are ignored while closed"
        );
        help.open(&ctx);
        assert!(help.is_open());
        assert_eq!(help.section(), 0);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        assert_eq!(HELP_SECTIONS[help.section()].title, "听");
    }

    #[test]
    fn tab_and_shift_tab_cycle_all_tabs_and_close_without_escape() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        help.handle_command(&ctx, HelpCommand::FocusNext);
        assert_eq!(help.focus(), HelpFocus::Section(0));
        assert_eq!(help.section(), 0);
        for index in 1..HELP_SECTIONS.len() {
            help.handle_command(&ctx, HelpCommand::FocusNext);
            assert_eq!(help.focus(), HelpFocus::Section(index));
            assert_eq!(help.section(), index);
        }
        help.handle_command(&ctx, HelpCommand::FocusNext);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        assert!(help.is_open());
        help.handle_command(&ctx, HelpCommand::FocusPrevious);
        assert_eq!(help.focus(), HelpFocus::Section(3));
        assert_eq!(help.section(), 3);
        for index in (0..3).rev() {
            help.handle_command(&ctx, HelpCommand::FocusPrevious);
            assert_eq!(help.focus(), HelpFocus::Section(index));
            assert_eq!(help.section(), index);
        }
        help.handle_command(&ctx, HelpCommand::FocusPrevious);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        assert!(help.is_open());
    }

    #[test]
    fn arrow_keys_wrap_sections_and_select_the_focused_tab() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        help.handle_command(&ctx, HelpCommand::SectionPrevious);
        assert_eq!(help.section(), 3);
        assert_eq!(help.focus(), HelpFocus::Section(3));
        help.handle_command(&ctx, HelpCommand::SectionNext);
        assert_eq!(help.section(), 0);
        for expected in 1..4 {
            help.handle_command(&ctx, HelpCommand::SectionNext);
            assert_eq!(help.section(), expected);
            assert_eq!(help.focus(), HelpFocus::Section(expected));
        }
        help.handle_command(&ctx, HelpCommand::FocusNext);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        help.handle_command(&ctx, HelpCommand::SectionNext);
        assert_eq!(help.section(), 0);
        assert_eq!(help.focus(), HelpFocus::Section(0));
    }

    #[test]
    fn activate_on_section_keeps_it_open_and_close_commands_close() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        help.handle_command(&ctx, HelpCommand::Activate);
        assert!(
            !help.is_open(),
            "Enter or Space on the focused close button closes"
        );
        help.open(&ctx);
        help.handle_command(&ctx, HelpCommand::FocusNext);
        help.handle_command(&ctx, HelpCommand::SectionNext);
        assert_eq!(help.section(), 1);
        help.handle_command(&ctx, HelpCommand::Activate);
        assert!(help.is_open());
        assert_eq!(help.section(), 1);
        help.handle_command(&ctx, HelpCommand::Close);
        assert!(!help.is_open());
        assert_eq!(help.focus(), CLOSE_FOCUS);
        assert_eq!(help.section(), 0);
        // Closed state ignores everything including another Close.
        help.handle_command(&ctx, HelpCommand::FocusNext);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        help.handle_command(&ctx, HelpCommand::Close);
        assert!(!help.is_open());
    }

    #[test]
    fn pointer_selection_updates_focus_and_reopen_resets_the_sheet() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        help.select_section(2);
        assert_eq!(help.focus(), HelpFocus::Section(2));
        assert_eq!(HELP_SECTIONS[help.section()].title, "字幕");
        help.select_section(99);
        assert_eq!(
            help.section(),
            2,
            "out of range pointer selections are ignored"
        );
        help.close(&ctx);
        help.open(&ctx);
        assert_eq!(help.section(), 0);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        help.close(&ctx);
        help.select_section(3);
        assert_eq!(help.focus(), CLOSE_FOCUS);
        assert!(!help.is_open());
    }

    #[test]
    fn every_help_command_from_the_shared_router_updates_the_modal_state() {
        let ctx = Context::default();
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        for (key, modifier, expected) in [
            (Key::Tab, Modifier::None, HelpCommand::FocusNext),
            (Key::Tab, Modifier::Shift, HelpCommand::FocusPrevious),
            (Key::ArrowLeft, Modifier::None, HelpCommand::SectionPrevious),
            (Key::ArrowRight, Modifier::None, HelpCommand::SectionNext),
            (Key::Enter, Modifier::None, HelpCommand::Activate),
            (Key::Space, Modifier::None, HelpCommand::Activate),
            (Key::Escape, Modifier::None, HelpCommand::Close),
        ] {
            assert_eq!(
                route(InputMode::Help, Chord { key, modifier }),
                Some(UiCommand::Help(expected))
            );
            let before = help;
            help.handle_command(&ctx, expected);
            if expected == HelpCommand::Close {
                assert!(!help.is_open());
                help.open(&ctx);
            } else {
                assert!(help.is_open());
                if expected != HelpCommand::Activate {
                    assert_ne!(help, before, "{expected:?} must have a visible effect");
                }
            }
        }
    }

    #[test]
    fn old_help_copy_is_preserved_in_the_four_groups_and_parameters() {
        let all: Vec<&HelpEntry> = HELP_SECTIONS
            .iter()
            .flat_map(|section| section.entries)
            .collect();
        let titles: Vec<&str> = HELP_SECTIONS.iter().map(|section| section.title).collect();
        assert_eq!(titles, vec!["听", "声音", "字幕", "窗口与面板"]);
        let text: Vec<(String, String)> = all
            .iter()
            .map(|entry| (entry.keys.to_owned(), entry.label.to_owned()))
            .collect();
        let has = |keys: &str, label_part: &str| {
            text.iter()
                .any(|(row_keys, row_label)| row_keys == keys && row_label.contains(label_part))
        };
        assert!(has("空格", "播放 / 暂停"));
        assert!(has("← / →", "5 秒"));
        assert!(has("Home / End", "1.2 秒"));
        assert!(has("PageUp / PageDown", "上一首 / 下一首"));
        assert!(has("1 – 9 / 0", "第 10 首"));
        assert!(has("[ / ]", "不环绕"));
        assert!(has("↑ / ↓", "5%"));
        assert!(has("E", "原声 / 调音切换"));
        assert!(has("Shift+PageUp / Shift+PageDown", "上一句 / 下一句"));
        assert!(has("Shift+, / Shift+.", "0.02 秒"));
        assert!(has("Ctrl+Alt+B", "从悬浮字幕或窗台返回"));
        assert!(has("B", "进入悬浮字幕"));
        assert!(has("右上角 ×", "窗台、托盘、彻底关闭"));
        assert!(
            !WINDOW_NOTES.contains("悬浮字幕的右上角"),
            "the floating overlay has no close button"
        );
        assert!(WINDOW_NOTES.contains("Ctrl+Alt+B") && WINDOW_NOTES.contains("托盘"));
        assert!(LISTEN_NOTES.contains("空格仍然播放"));
        assert!(has("Ctrl+O", "选择聆听文件夹"));
        assert!(has("F5", "重新扫描"));
        assert!(has("L", "曲目"));
        assert!(has("C", "插画"));
        assert!(has("O", "馆藏"));
        assert!(has("H", "快捷键表"));
        assert!(all
            .iter()
            .any(|entry| entry.keys == "Esc" && entry.label.contains("关闭")));
    }

    #[test]
    fn opening_and_closing_the_sheet_releases_a_focused_text_widget() {
        use crate::keymap::key_input_available;
        let ctx = Context::default();
        let mut input = eframe::egui::RawInput::default();
        input.screen_rect = Some(eframe::egui::Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(640.0, 480.0),
        ));
        let mut text = "草稿".to_owned();
        let mut edit_id = None;
        let output = ctx.run_ui(input, |ui| {
            edit_id = Some(ui.text_edit_singleline(&mut text).id);
        });
        output.drop_without_applying_deltas();
        let id = edit_id.expect("text field should have an id");
        ctx.memory_mut(|memory| memory.request_focus(id));
        assert!(ctx.egui_wants_keyboard_input());
        assert!(!key_input_available(&ctx, false));

        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        assert!(help.is_open());
        assert!(ctx.memory(|memory| memory.focused()).is_none());
        assert!(key_input_available(&ctx, false));
        assert!(
            !key_input_available(&ctx, true),
            "the modal gate still applies"
        );

        ctx.memory_mut(|memory| memory.request_focus(id));
        help.close(&ctx);
        assert!(!help.is_open());
        assert!(ctx.memory(|memory| memory.focused()).is_none());
        assert!(key_input_available(&ctx, false));
    }

    const MODAL_FILL: Color32 = Color32::from_rgb(34, 20, 28);

    #[derive(Clone, Debug)]
    struct PaintedRect {
        rect: Rect,
        fill: Color32,
    }

    #[derive(Clone, Debug)]
    struct PaintedText {
        text: String,
        pos: Pos2,
        size: Vec2,
        clip: Rect,
    }

    fn help_screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0))
    }

    fn help_input(time: f64) -> RawInput {
        RawInput {
            screen_rect: Some(help_screen()),
            time: Some(time),
            ..Default::default()
        }
    }

    fn run_help_frame(
        ctx: &Context,
        help: &mut ShortcutsHelp,
        input: RawInput,
    ) -> Vec<ClippedShape> {
        let output = ctx.run_pass(input, |ctx| show(ctx, help));
        let shapes = output.shapes.clone();
        output.drop_without_applying_deltas();
        shapes
    }

    /// The modal area centres itself from the size it measured last frame, and
    /// the scroll bar only reserves its strip after content was found too tall.
    /// Run a few frames with advancing time so fade-in, centring and the bar
    /// have all settled before inspecting the painted shapes.
    fn settle_help(ctx: &Context, help: &mut ShortcutsHelp) -> Vec<ClippedShape> {
        let mut shapes = Vec::new();
        for frame in 0..4 {
            shapes = run_help_frame(ctx, help, help_input(100.0 + frame as f64));
        }
        shapes
    }

    fn collect_painted(shapes: &[ClippedShape]) -> (Vec<PaintedRect>, Vec<PaintedText>) {
        fn walk(
            shape: &Shape,
            clip: Rect,
            rects: &mut Vec<PaintedRect>,
            texts: &mut Vec<PaintedText>,
        ) {
            match shape {
                Shape::Rect(rect) => rects.push(PaintedRect {
                    rect: rect.rect,
                    fill: rect.fill,
                }),
                Shape::Text(text) => texts.push(PaintedText {
                    text: text.galley.text().to_owned(),
                    pos: text.pos,
                    size: text.galley.size(),
                    clip,
                }),
                Shape::Vec(inner) => {
                    for shape in inner {
                        walk(shape, clip, rects, texts);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        let mut texts = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, clipped.clip_rect, &mut rects, &mut texts);
        }
        (rects, texts)
    }

    fn modal_frame_rect(rects: &[PaintedRect]) -> Rect {
        rects
            .iter()
            .filter(|painted| painted.fill == MODAL_FILL)
            .max_by(|a, b| {
                (a.rect.width() * a.rect.height()).total_cmp(&(b.rect.width() * b.rect.height()))
            })
            .map(|painted| painted.rect)
            .expect("the modal frame fill should be painted")
    }

    fn painted_text<'a>(texts: &'a [PaintedText], exact: &str) -> &'a PaintedText {
        texts
            .iter()
            .find(|painted| painted.text == exact)
            .unwrap_or_else(|| panic!("expected painted text {exact:?}"))
    }

    #[test]
    fn help_modal_fits_720_by_500_with_safe_margins_and_wrapped_notes() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut help = ShortcutsHelp::default();
        help.open(&ctx);
        let shapes = settle_help(&ctx, &mut help);
        assert!(help.is_open());
        let (rects, texts) = collect_painted(&shapes);
        let screen = help_screen();

        let frame = modal_frame_rect(&rects);
        assert!(
            frame.min.x >= screen.min.x + 12.0
                && frame.max.x <= screen.max.x - 12.0
                && frame.min.y >= screen.min.y + 12.0
                && frame.max.y <= screen.max.y - 12.0,
            "modal frame {frame:?} must keep a safe margin inside {screen:?}"
        );

        // The long listening note must be a real multi-line galley and stay
        // inside the width the scroll content actually offers.
        let note = painted_text(&texts, LISTEN_NOTES);
        assert!(
            note.size.y >= 22.0,
            "the long listening note should wrap onto multiple lines, got height {}",
            note.size.y
        );
        assert!(
            note.size.x <= note.clip.width() + 0.5,
            "note width {} exceeds the available content width {}",
            note.size.x,
            note.clip.width()
        );
        let note_rect = Rect::from_min_size(note.pos, note.size);
        assert!(
            note_rect.right() <= note.clip.right() + 0.5,
            "note rect {note_rect:?} is clipped by {:?}",
            note.clip
        );

        // The close button label must be fully on screen and clear of the
        // bottom edge, not squeezed against it.
        let close = painted_text(&texts, "关闭");
        let close_rect = Rect::from_min_size(close.pos, close.size);
        assert!(
            screen.contains_rect(close_rect),
            "close label {close_rect:?} must be inside {screen:?}"
        );
        assert!(
            close_rect.bottom() <= screen.max.y - 12.0,
            "close label {close_rect:?} is too close to the bottom edge"
        );
    }

    #[test]
    fn long_notes_wrap_and_scroll_fully_into_view() {
        for (section, note, prefix) in [
            (0usize, LISTEN_NOTES, "先选好聆听文件夹"),
            (3usize, WINDOW_NOTES, "悬浮字幕没有关闭按钮"),
        ] {
            let ctx = Context::default();
            theme::install(&ctx);
            let mut help = ShortcutsHelp::default();
            help.open(&ctx);
            help.select_section(section);
            let shapes = settle_help(&ctx, &mut help);
            let (rects, texts) = collect_painted(&shapes);
            let frame = modal_frame_rect(&rects);

            let initial = painted_text(&texts, note).clone();
            assert!(
                initial.text.starts_with(prefix),
                "unexpected note text {:?}",
                initial.text
            );
            assert!(
                initial.size.y >= 22.0,
                "section {section} note should wrap, got height {}",
                initial.size.y
            );
            assert!(
                initial.size.x <= initial.clip.width() + 0.5,
                "section {section} note width {} exceeds content width {}",
                initial.size.x,
                initial.clip.width()
            );
            let initial_rect = Rect::from_min_size(initial.pos, initial.size);
            assert!(
                initial_rect.bottom() > initial.clip.bottom() + 0.5,
                "section {section} note {initial_rect:?} should start below the scroll viewport {:?}",
                initial.clip
            );

            // Scroll with the wheel over the modal until the last wrapped line
            // is fully visible; the whole galley must fit inside the viewport.
            let pointer = frame.center();
            let mut time = 200.0;
            let mut reached = None;
            for _ in 0..120 {
                time += 1.0 / 60.0;
                let input = RawInput {
                    screen_rect: Some(help_screen()),
                    time: Some(time),
                    events: vec![
                        Event::PointerMoved(pointer),
                        Event::MouseWheel {
                            unit: MouseWheelUnit::Point,
                            delta: Vec2::new(0.0, -120.0),
                            phase: TouchPhase::Move,
                            source: MouseWheelSource::Unknown,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let shapes = run_help_frame(&ctx, &mut help, input);
                let (_, texts) = collect_painted(&shapes);
                let Some(current) = texts.into_iter().find(|painted| painted.text == note) else {
                    continue;
                };
                let rect = Rect::from_min_size(current.pos, current.size);
                if rect.top() >= current.clip.top() - 0.5
                    && rect.bottom() <= current.clip.bottom() + 0.5
                {
                    reached = Some((rect, current.clip));
                    break;
                }
            }
            let (rect, clip) = reached.unwrap_or_else(|| {
                panic!(
                    "section {section} note should scroll fully into view inside {:?}",
                    initial.clip
                )
            });
            assert!(
                clip.contains_rect(rect),
                "section {section} note {rect:?} should sit inside viewport {clip:?}"
            );
        }
    }
}
