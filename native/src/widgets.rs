use crate::theme::{self, alpha};
use eframe::egui::{
    self, Color32, CornerRadius, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use std::hash::Hash;

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonKind {
    Primary,
    Soft,
    Ghost,
    Danger,
    Active,
}

/// The native shell uses one quiet family of controls: 8 pt corners, a
/// compact label which follows the control's real height, and colour carried
/// by the text/icon and at most a thin warm border. Hit regions stay with the
/// caller so a visual reduction never makes an action hard to press.
pub fn button(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
) -> Response {
    // `Active` is this family's pressed/selected look, so it must not be
    // conveyed by colour alone: expose it as a toggled button as well.
    let selected = (kind == ButtonKind::Active).then_some(true);
    button_with_selected_state(ui, rect, id, label, kind, enabled, selected)
}

/// A button which keeps a pressed/selected state, announced to assistive
/// technology as toggled. Use it for mutually exclusive choices (for example
/// the two tone modes) and on/off actions which keep a button appearance.
pub fn button_toggle(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    label: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    let kind = if selected {
        ButtonKind::Active
    } else {
        ButtonKind::Ghost
    };
    button_with_selected_state(ui, rect, id, label, kind, enabled, Some(selected))
}

#[allow(clippy::too_many_arguments)]
fn button_with_selected_state(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
    selected: Option<bool>,
) -> Response {
    let response = if enabled {
        ui.interact(rect, ui.scope_id().with(id), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(id), Sense::hover())
    };
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let r = compact_height(
        rect.translate(if pressed {
            Vec2::new(0.0, 1.0)
        } else {
            Vec2::ZERO
        }),
        34.0,
    );
    let radius = 8.0;
    let (mut fill, mut fg, mut stroke_color) = match kind {
        ButtonKind::Primary => (
            Color32::from_rgb(238, 216, 179),
            Color32::from_rgb(43, 23, 17),
            Color32::TRANSPARENT,
        ),
        ButtonKind::Soft => (
            alpha(theme::PAPER, 0.065),
            theme::PAPER,
            alpha(theme::PAPER, 0.08),
        ),
        ButtonKind::Ghost => (
            Color32::TRANSPARENT,
            alpha(theme::PAPER, 0.88),
            alpha(theme::PAPER, 0.12),
        ),
        ButtonKind::Danger => (
            alpha(Color32::from_rgb(211, 112, 101), 0.08),
            Color32::from_rgb(238, 161, 145),
            alpha(Color32::from_rgb(211, 112, 101), 0.34),
        ),
        ButtonKind::Active => (
            alpha(theme::COPPER, 0.15),
            theme::COPPER_BRIGHT,
            alpha(theme::COPPER, 0.42),
        ),
    };
    if hovered {
        fill = match kind {
            ButtonKind::Primary => Color32::from_rgb(250, 232, 203),
            ButtonKind::Ghost => alpha(theme::PAPER, 0.08),
            ButtonKind::Danger => alpha(Color32::from_rgb(221, 128, 114), 0.17),
            _ => alpha(theme::COPPER_BRIGHT, 0.15),
        };
        fg = if kind == ButtonKind::Ghost {
            theme::COPPER_BRIGHT
        } else {
            fg
        };
        stroke_color = alpha(theme::COPPER, 0.55);
    }
    if pressed {
        fill = match kind {
            ButtonKind::Primary => Color32::from_rgb(226, 202, 164),
            ButtonKind::Danger => alpha(Color32::from_rgb(221, 128, 114), 0.23),
            ButtonKind::Ghost => alpha(theme::PAPER, 0.095),
            _ => alpha(theme::COPPER_BRIGHT, 0.22),
        };
        stroke_color = alpha(theme::COPPER_BRIGHT, 0.68);
    }
    if !enabled {
        fill = alpha(fill, 0.36);
        fg = alpha(fg, 0.35);
        stroke_color = alpha(stroke_color, 0.35);
    }
    let painter = ui.painter();
    if kind == ButtonKind::Primary && enabled {
        theme::shadow(painter, r.translate(Vec2::new(0.0, 1.0)), radius, 6.0, 0.18);
    }
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(r, radius, fill);
    }
    if stroke_color != Color32::TRANSPARENT {
        painter.rect_stroke(
            r,
            radius,
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
    }
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        label,
        theme::ui((rect.height() * 0.40).clamp(11.5, 13.0)),
        fg,
    );
    if response.has_focus() {
        painter.rect_stroke(
            r.expand(2.5),
            radius + 2.0,
            Stroke::new(1.5, theme::COPPER_BRIGHT),
            StrokeKind::Outside,
        );
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, enabled, label);
        info.selected = selected;
        info
    });
    response
}

/// Keep generous hit regions for accessibility while drawing tall legacy
/// controls at the same quiet 34 pt height as the rest of the family.
fn compact_height(rect: Rect, maximum: f32) -> Rect {
    Rect::from_center_size(
        rect.center(),
        Vec2::new(rect.width(), rect.height().min(maximum)),
    )
}

pub fn icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    icon: &str,
    enabled: bool,
    active: bool,
    tooltip: &str,
) -> Response {
    let response = if enabled {
        ui.interact(rect, ui.scope_id().with(id), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(id), Sense::hover())
    };
    let hover = enabled && response.hovered();
    let visual = compact_height(rect, 34.0);
    if hover || active {
        ui.painter().rect_filled(
            visual,
            8.0,
            alpha(theme::COPPER, if active { 0.15 } else { 0.09 }),
        );
    }
    let color = if !enabled {
        alpha(theme::PAPER, 0.27)
    } else if active {
        theme::COPPER_BRIGHT
    } else if hover {
        theme::PAPER
    } else {
        theme::COPPER
    };
    draw_icon(
        ui.painter(),
        icon,
        visual.center(),
        visual.width().min(visual.height()) * 0.44,
        color,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            visual.expand(1.0),
            8.5,
            Stroke::new(1.5, theme::COPPER_BRIGHT),
            StrokeKind::Outside,
        );
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Button, enabled, tooltip);
        info.selected = Some(active);
        info
    });
    if hover && !tooltip.is_empty() {
        response.clone().on_hover_text(tooltip);
    } else if !tooltip.is_empty()
        && response.has_focus()
        && matches!(
            response.focused_via(),
            Some(egui::FocusDirection::Next | egui::FocusDirection::Previous)
        )
    {
        // The room entry is icon-only. Keyboard navigation gets the same
        // readable name as pointer hover, without making a click keep a
        // tooltip open after focus returns to ordinary pointer use.
        response.show_tooltip_text(tooltip);
    }
    response
}

/// An icon-only playback-order control. The drawn form distinguishes loop,
/// single-track loop, shuffle and straight sequence without repeating a word;
/// the hover/focus help spells out the complete meaning.
pub fn mode_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    icon: &str,
    tooltip: &str,
) -> Response {
    let response = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let hover = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    let r = rect.translate(if pressed {
        Vec2::new(0.0, 1.0)
    } else {
        Vec2::ZERO
    });
    let painter = ui.painter();
    painter.rect_filled(
        r,
        8.0,
        if hover {
            alpha(theme::COPPER_BRIGHT, 0.16)
        } else {
            alpha(theme::COPPER, 0.115)
        },
    );
    painter.rect_stroke(
        r,
        8.0,
        Stroke::new(1.0, alpha(theme::COPPER, if hover { 0.58 } else { 0.34 })),
        StrokeKind::Inside,
    );
    let color = if hover {
        theme::COPPER_BRIGHT
    } else {
        theme::PAPER
    };
    draw_icon(painter, icon, r.center(), 17.0, color);
    if response.has_focus() {
        painter.rect_stroke(
            r.expand(1.0),
            8.5,
            Stroke::new(1.5, theme::COPPER_BRIGHT),
            StrokeKind::Outside,
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tooltip));
    if hover && !tooltip.is_empty() {
        response.clone().on_hover_text(tooltip);
    } else if !tooltip.is_empty()
        && response.has_focus()
        && matches!(
            response.focused_via(),
            Some(egui::FocusDirection::Next | egui::FocusDirection::Previous)
        )
    {
        // The mode control is icon-only as well; keyboard focus needs the
        // same complete explanation that pointer hover provides.
        response.show_tooltip_text(tooltip);
    }
    response
}

pub fn draw_icon(painter: &egui::Painter, icon: &str, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new((s * 0.11).clamp(1.35, 2.2), color);
    let tri = |pts: [Pos2; 3]| egui::Shape::convex_polygon(pts.to_vec(), color, Stroke::NONE);
    match icon {
        "play" => {
            painter.add(tri([
                c + Vec2::new(-s * 0.35, -s * 0.52),
                c + Vec2::new(s * 0.56, 0.0),
                c + Vec2::new(-s * 0.35, s * 0.52),
            ]));
        }
        "pause" => {
            painter.rect_filled(
                Rect::from_center_size(
                    c + Vec2::new(-s * 0.27, 0.0),
                    Vec2::new(s * 0.25, s * 0.88),
                ),
                2.0,
                color,
            );
            painter.rect_filled(
                Rect::from_center_size(c + Vec2::new(s * 0.27, 0.0), Vec2::new(s * 0.25, s * 0.88)),
                2.0,
                color,
            );
        }
        "previous" => {
            painter.rect_filled(
                Rect::from_center_size(
                    c + Vec2::new(-s * 0.46, 0.0),
                    Vec2::new(s * 0.16, s * 0.72),
                ),
                1.5,
                color,
            );
            painter.add(tri([
                c + Vec2::new(s * 0.34, -s * 0.38),
                c + Vec2::new(s * 0.34, s * 0.38),
                c + Vec2::new(-s * 0.27, 0.0),
            ]));
        }
        "next" => {
            painter.rect_filled(
                Rect::from_center_size(c + Vec2::new(s * 0.46, 0.0), Vec2::new(s * 0.16, s * 0.72)),
                1.5,
                color,
            );
            painter.add(tri([
                c + Vec2::new(-s * 0.34, -s * 0.38),
                c + Vec2::new(-s * 0.34, s * 0.38),
                c + Vec2::new(s * 0.27, 0.0),
            ]));
        }
        "volume" => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-s * 0.55, -s * 0.18),
                    c + Vec2::new(-s * 0.30, -s * 0.18),
                    c + Vec2::new(0.0, -s * 0.48),
                    c + Vec2::new(0.0, s * 0.48),
                    c + Vec2::new(-s * 0.30, s * 0.18),
                    c + Vec2::new(-s * 0.55, s * 0.18),
                ],
                color,
                Stroke::NONE,
            ));
            for factor in [0.35, 0.65] {
                let pts: Vec<Pos2> = (0..13)
                    .map(|i| {
                        let a = -0.95 + i as f32 / 12.0 * 1.9;
                        c + Vec2::new(s * factor * a.cos() + s * 0.02, s * factor * a.sin())
                    })
                    .collect();
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
        "minimize" => {
            painter.line_segment(
                [c + Vec2::new(-s * 0.42, 0.0), c + Vec2::new(s * 0.42, 0.0)],
                stroke,
            );
        }
        "maximize" => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(s * 0.76)),
                2.0,
                stroke,
                StrokeKind::Inside,
            );
        }
        "close" => {
            let d = s * 0.38;
            painter.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], stroke);
            painter.line_segment([c + Vec2::new(d, -d), c + Vec2::new(-d, d)], stroke);
        }
        // Downloads and the updater share the arrow-into-tray mark; the
        // receiving shelf uses its own open-tray icon below so the two top-bar
        // entries never read as the same action.
        "download" | "update" => {
            painter.line_segment(
                [c + Vec2::new(0.0, -s * 0.55), c + Vec2::new(0.0, s * 0.2)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.30, -s * 0.05),
                    c + Vec2::new(0.0, s * 0.25),
                    c + Vec2::new(s * 0.30, -s * 0.05),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.48, s * 0.28),
                    c + Vec2::new(-s * 0.48, s * 0.53),
                    c + Vec2::new(s * 0.48, s * 0.53),
                    c + Vec2::new(s * 0.48, s * 0.28),
                ],
                stroke,
            ));
        }
        "check" => {
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.50, 0.0),
                    c + Vec2::new(-s * 0.12, s * 0.34),
                    c + Vec2::new(s * 0.54, -s * 0.37),
                ],
                stroke,
            ));
        }
        "inbox" => {
            // An open receiving tray: two raised side walls and the U-shaped
            // mouth lead into a flat tray floor. It deliberately has no arrow.
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.52, -s * 0.43),
                    c + Vec2::new(-s * 0.37, s * 0.10),
                    c + Vec2::new(-s * 0.24, s * 0.42),
                    c + Vec2::new(s * 0.24, s * 0.42),
                    c + Vec2::new(s * 0.37, s * 0.10),
                    c + Vec2::new(s * 0.52, -s * 0.43),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.37, s * 0.10),
                    c + Vec2::new(-s * 0.12, s * 0.10),
                    c + Vec2::new(-s * 0.04, s * 0.24),
                    c + Vec2::new(s * 0.04, s * 0.24),
                    c + Vec2::new(s * 0.12, s * 0.10),
                    c + Vec2::new(s * 0.37, s * 0.10),
                ],
                stroke,
            ));
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.28, -s * 0.21),
                    c + Vec2::new(s * 0.28, -s * 0.21),
                ],
                stroke,
            );
        }
        "captions" => {
            let bubble = Rect::from_center_size(
                c + Vec2::new(0.0, -s * 0.10),
                Vec2::new(s * 1.18, s * 0.86),
            );
            painter.rect_stroke(bubble, s * 0.20, stroke, StrokeKind::Inside);
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.30, s * 0.33),
                    c + Vec2::new(-s * 0.36, s * 0.56),
                    c + Vec2::new(-s * 0.05, s * 0.33),
                ],
                stroke,
            ));
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.32, -s * 0.20),
                    c + Vec2::new(s * 0.32, -s * 0.20),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.32, s * 0.03),
                    c + Vec2::new(s * 0.12, s * 0.03),
                ],
                stroke,
            );
        }
        "floating" => {
            let screen = Rect::from_center_size(
                c + Vec2::new(-s * 0.05, s * 0.0),
                Vec2::new(s * 1.12, s * 0.78),
            );
            painter.rect_stroke(screen, 3.0, stroke, StrokeKind::Inside);
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(screen.right() - s * 0.62, screen.bottom() - s * 0.37),
                    Vec2::new(s * 0.54, s * 0.29),
                ),
                1.5,
                color,
            );
        }
        "sill" => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(s * 1.08, s * 0.82)),
                3.0,
                stroke,
                StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.36, s * 0.20),
                    c + Vec2::new(s * 0.36, s * 0.20),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.36, -s * 0.06),
                    c + Vec2::new(0.0, -s * 0.06),
                ],
                stroke,
            );
        }
        "back" => {
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(s * 0.15, -s * 0.46),
                    c + Vec2::new(-s * 0.32, 0.0),
                    c + Vec2::new(s * 0.15, s * 0.46),
                ],
                stroke,
            ));
        }
        "search" => {
            painter.circle_stroke(c + Vec2::new(-s * 0.12, -s * 0.12), s * 0.36, stroke);
            painter.line_segment(
                [
                    c + Vec2::new(s * 0.16, s * 0.16),
                    c + Vec2::new(s * 0.50, s * 0.50),
                ],
                stroke,
            );
        }
        "folder" => {
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.53, -s * 0.32),
                    c + Vec2::new(-s * 0.15, -s * 0.32),
                    c + Vec2::new(-s * 0.03, -s * 0.16),
                    c + Vec2::new(s * 0.53, -s * 0.16),
                    c + Vec2::new(s * 0.53, s * 0.43),
                    c + Vec2::new(-s * 0.53, s * 0.43),
                    c + Vec2::new(-s * 0.53, -s * 0.32),
                ],
                stroke,
            ));
        }
        "note" => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(s * 0.8, s * 1.05)),
                3.0,
                stroke,
                StrokeKind::Inside,
            );
            for y in [-0.16, 0.12] {
                painter.line_segment(
                    [
                        c + Vec2::new(-s * 0.25, s * y),
                        c + Vec2::new(s * 0.25, s * y),
                    ],
                    stroke,
                );
            }
        }
        "picture" => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(s, s * 0.78)),
                2.0,
                stroke,
                StrokeKind::Inside,
            );
            painter.circle_stroke(c + Vec2::new(-s * 0.20, -s * 0.13), s * 0.085, stroke);
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.39, s * 0.25),
                    c + Vec2::new(-s * 0.09, -s * 0.02),
                    c + Vec2::new(s * 0.07, s * 0.15),
                    c + Vec2::new(s * 0.21, s * 0.05),
                    c + Vec2::new(s * 0.40, s * 0.26),
                ],
                stroke,
            ));
        }
        // The top rail uses drawn forms rather than repeating the six page titles.
        "nav-room" => {
            for (i, h) in [0.24, 0.56, 0.86, 0.48, 0.28].into_iter().enumerate() {
                let x = c.x + (i as f32 - 2.0) * s * 0.19;
                painter.line_segment(
                    [
                        Pos2::new(x, c.y - s * h * 0.5),
                        Pos2::new(x, c.y + s * h * 0.5),
                    ],
                    Stroke::new((s * 0.11).clamp(1.5, 2.4), color),
                );
            }
        }
        "nav-ripples" => {
            // Three off-centre rings: a note just touched the water.
            for (radius, opacity) in [(s * 0.44, 0.34), (s * 0.29, 0.60), (s * 0.14, 0.90)] {
                painter.circle_stroke(
                    c + Vec2::new(0.0, s * 0.04),
                    radius,
                    Stroke::new((s * 0.075).clamp(1.1, 1.8), color.gamma_multiply(opacity)),
                );
            }
            painter.circle_filled(c + Vec2::new(0.0, s * 0.04), (s * 0.045).max(1.2), color);
        }
        "tune" => {
            // Two opposed wave traces: the upper one is left and lower is
            // right, matching the two-channel view on the tuning page.
            for (side, color) in [(-1.0, color), (1.0, color)] {
                let points: Vec<Pos2> = (0..17)
                    .map(|index| {
                        let t = index as f32 / 16.0;
                        let amplitude = (t * std::f32::consts::TAU * 2.0).sin()
                            * (std::f32::consts::PI * t).sin();
                        c + Vec2::new((t - 0.5) * s * 1.15, side * s * 0.20 + amplitude * s * 0.17)
                    })
                    .collect();
                painter.add(egui::Shape::line(points, stroke));
            }
        }
        "nav-scores" => {
            for dx in [-s * 0.25, s * 0.25] {
                painter.add(egui::Shape::line(
                    vec![
                        c + Vec2::new(dx, -s * 0.38),
                        c + Vec2::new(dx, s * 0.40),
                        c + Vec2::new(dx + dx.signum() * s * 0.33, s * 0.28),
                        c + Vec2::new(dx + dx.signum() * s * 0.33, -s * 0.48),
                        c + Vec2::new(dx, -s * 0.38),
                    ],
                    stroke,
                ));
            }
        }
        "nav-library" => {
            for dx in [-s * 0.38, 0.0, s * 0.38] {
                let h = if dx == 0.0 { 0.80 } else { 0.68 };
                painter.rect_stroke(
                    Rect::from_center_size(c + Vec2::new(dx, s * 0.04), Vec2::new(s * 0.25, s * h)),
                    1.5,
                    stroke,
                    StrokeKind::Inside,
                );
            }
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.55, s * 0.50),
                    c + Vec2::new(s * 0.55, s * 0.50),
                ],
                stroke,
            );
        }
        "pin" => {
            // A pushpin standing straight: level cap, waisted grip,
            // collar, and the needle dropping vertically from its centre.
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.30, -s * 0.42),
                    c + Vec2::new(s * 0.30, -s * 0.42),
                    c + Vec2::new(s * 0.23, -s * 0.30),
                    c + Vec2::new(s * 0.11, -s * 0.22),
                    c + Vec2::new(s * 0.11, -s * 0.02),
                    c + Vec2::new(s * 0.26, -s * 0.02),
                    c + Vec2::new(s * 0.26, s * 0.12),
                    c + Vec2::new(s * 0.07, s * 0.12),
                    c + Vec2::new(0.0, s * 0.50),
                    c + Vec2::new(-s * 0.07, s * 0.12),
                    c + Vec2::new(-s * 0.26, s * 0.12),
                    c + Vec2::new(-s * 0.26, -s * 0.02),
                    c + Vec2::new(-s * 0.11, -s * 0.02),
                    c + Vec2::new(-s * 0.11, -s * 0.22),
                    c + Vec2::new(-s * 0.23, -s * 0.30),
                    c + Vec2::new(-s * 0.30, -s * 0.42),
                ],
                stroke,
            ));
        }
        "keys" => {
            // A small keyboard outline with two key rows and a space bar.
            let body = Rect::from_center_size(c, Vec2::new(s * 1.20, s * 0.84));
            painter.rect_stroke(body, (s * 0.16).max(2.0), stroke, StrokeKind::Inside);
            let key_size = Vec2::splat((s * 0.092).max(1.4));
            for x in [-0.36, -0.12, 0.12, 0.36] {
                painter.rect_filled(
                    Rect::from_center_size(c + Vec2::new(s * x, -s * 0.15), key_size),
                    1.0,
                    color,
                );
                painter.rect_filled(
                    Rect::from_center_size(c + Vec2::new(s * x, s * 0.07), key_size),
                    1.0,
                    color,
                );
            }
            painter.rect_filled(
                Rect::from_center_size(
                    c + Vec2::new(0.0, s * 0.27),
                    Vec2::new(s * 0.50, s * 0.085),
                ),
                1.5,
                color,
            );
        }
        "settings" => {
            for (i, y) in [-0.34, 0.0, 0.34].into_iter().enumerate() {
                let cy = c.y + s * y;
                painter.line_segment(
                    [Pos2::new(c.x - s * 0.52, cy), Pos2::new(c.x + s * 0.52, cy)],
                    stroke,
                );
                let kx = c.x + s * if i == 1 { -0.23 } else { 0.23 };
                painter.circle_filled(Pos2::new(kx, cy), (s * 0.135).max(2.5), color);
            }
        }
        "sequence" => {
            painter.line_segment(
                [c + Vec2::new(-s * 0.45, 0.0), c + Vec2::new(s * 0.38, 0.0)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(s * 0.14, -s * 0.25),
                    c + Vec2::new(s * 0.39, 0.0),
                    c + Vec2::new(s * 0.14, s * 0.25),
                ],
                stroke,
            ));
        }
        "repeat" | "repeat_one" => {
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.12, -s * 0.27),
                    c + Vec2::new(-s * 0.32, -s * 0.27),
                    c + Vec2::new(-s * 0.45, -s * 0.15),
                    c + Vec2::new(-s * 0.45, s * 0.07),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(s * 0.23, -s * 0.42),
                    c + Vec2::new(s * 0.43, -s * 0.27),
                    c + Vec2::new(s * 0.23, -s * 0.12),
                ],
                stroke,
            ));
            painter.line_segment(
                [
                    c + Vec2::new(s * 0.22, -s * 0.27),
                    c + Vec2::new(s * 0.42, -s * 0.27),
                ],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(s * 0.12, s * 0.27),
                    c + Vec2::new(s * 0.32, s * 0.27),
                    c + Vec2::new(s * 0.45, s * 0.15),
                    c + Vec2::new(s * 0.45, -s * 0.07),
                ],
                stroke,
            ));
            painter.line_segment(
                [
                    c + Vec2::new(-s * 0.43, s * 0.27),
                    c + Vec2::new(-s * 0.23, s * 0.27),
                ],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-s * 0.23, s * 0.12),
                    c + Vec2::new(-s * 0.43, s * 0.27),
                    c + Vec2::new(-s * 0.23, s * 0.42),
                ],
                stroke,
            ));
            if icon == "repeat_one" {
                painter.text(
                    c + Vec2::new(0.0, s * 0.015),
                    egui::Align2::CENTER_CENTER,
                    "1",
                    egui::FontId::proportional((s * 0.58).max(7.0)),
                    color,
                );
            }
        }
        "shuffle" => {
            for direction in [-1.0, 1.0] {
                painter.add(egui::Shape::line(
                    vec![
                        c + Vec2::new(-s * 0.48, -s * 0.27 * direction),
                        c + Vec2::new(-s * 0.30, -s * 0.27 * direction),
                        c + Vec2::new(-s * 0.08, -s * 0.08 * direction),
                        c + Vec2::new(s * 0.10, s * 0.12 * direction),
                        c + Vec2::new(s * 0.27, s * 0.27 * direction),
                        c + Vec2::new(s * 0.44, s * 0.27 * direction),
                    ],
                    stroke,
                ));
                painter.add(egui::Shape::line(
                    vec![
                        c + Vec2::new(s * 0.25, (s * 0.27 * direction) - s * 0.16),
                        c + Vec2::new(s * 0.45, s * 0.27 * direction),
                        c + Vec2::new(s * 0.25, (s * 0.27 * direction) + s * 0.16),
                    ],
                    stroke,
                ));
            }
        }
        _ => {}
    }
}

/// The accessible name of a control, with the disabled explanation included
/// when it cannot currently be used. `Response::widget_info` has no separate
/// description field, so a screen reader receives the reason through the
/// name rather than losing it.
fn accessible_name(label: &str, enabled: bool, disabled_reason: &str) -> String {
    if enabled || disabled_reason.is_empty() {
        label.to_owned()
    } else if label.is_empty() {
        disabled_reason.to_owned()
    } else {
        format!("{label}（{disabled_reason}）")
    }
}

/// The hint a disabled custom control shows when no caller-specific reason
/// was supplied, so even legacy call sites never leave a dead control silent.
fn disabled_reason<'a>(enabled: bool, hint: &'a str) -> &'a str {
    if enabled {
        ""
    } else if hint.trim().is_empty() {
        "当前不可用"
    } else {
        hint
    }
}

/// A slim slider with a warm filled track, custom draw and immediate response.
pub fn slider(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    value: f32,
    min: f32,
    max: f32,
    enabled: bool,
    color: Color32,
) -> (Response, Option<f32>) {
    slider_labeled(ui, rect, id, value, min, max, enabled, color, "", "")
}

/// [`slider`] with an accessible name and an explanation for the disabled
/// state. When `enabled` is false the track, fill and thumb are clearly muted,
/// hovering shows `disabled_hint`, and the reason is appended to the
/// accessible name. An empty hint falls back to "当前不可用"; callers should
/// pass the specific condition whenever they know it.
#[allow(clippy::too_many_arguments)]
pub fn slider_labeled(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    value: f32,
    min: f32,
    max: f32,
    enabled: bool,
    color: Color32,
    label: &str,
    disabled_hint: &str,
) -> (Response, Option<f32>) {
    let reason = disabled_reason(enabled, disabled_hint);
    let response = if enabled {
        ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
    } else {
        ui.interact(rect, ui.scope_id().with(id), Sense::hover())
    };
    let t = ((value - min) / (max - min)).clamp(0.0, 1.0);
    let x = rect.left() + rect.width() * t;
    let center = Pos2::new(x, rect.center().y);
    let hover = enabled && (response.hovered() || response.dragged());
    // Disabled controls need to read as disabled before they are touched:
    // the track keeps only a ghost of its line, the filled part and thumb
    // lose most of their colour, and no hover halo is drawn.
    let track_color = if enabled {
        alpha(theme::PAPER, 0.18)
    } else {
        alpha(theme::PAPER, 0.07)
    };
    ui.painter().rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.center().y - 1.3),
            Pos2::new(rect.right(), rect.center().y + 1.3),
        ),
        2.0,
        track_color,
    );
    if x > rect.left() {
        ui.painter().rect_filled(
            Rect::from_min_max(
                Pos2::new(rect.left(), rect.center().y - 1.3),
                Pos2::new(x, rect.center().y + 1.3),
            ),
            2.0,
            if enabled { color } else { alpha(color, 0.28) },
        );
    }
    if hover {
        ui.painter()
            .circle_filled(center, 9.0, alpha(theme::COPPER, 0.15));
    }
    ui.painter().circle_filled(
        center,
        if hover { 6.0 } else { 5.0 },
        if enabled {
            Color32::from_rgb(255, 241, 222)
        } else {
            alpha(theme::PAPER, 0.30)
        },
    );
    ui.painter().circle_stroke(
        center,
        if hover { 6.7 } else { 5.7 },
        Stroke::new(1.5, if enabled { color } else { alpha(color, 0.32) }),
    );
    if response.has_focus() {
        ui.painter()
            .circle_stroke(center, 10.0, Stroke::new(1.5, theme::COPPER_BRIGHT));
    }
    let name = accessible_name(label, enabled, reason);
    response.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(value), name.as_str()));
    if !enabled && !reason.is_empty() && response.hovered() {
        response.clone().on_hover_text(reason);
    }
    let mut next = None;
    if enabled {
        if response.has_focus() {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
        }
        let new_t = if response.dragged() || response.clicked() {
            ui.input(|input| input.pointer.interact_pos())
                .map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0))
        } else if response.has_focus() {
            ui.input(|input| {
                let step = if input.modifiers.shift { 0.10 } else { 0.025 };
                if input.key_pressed(egui::Key::ArrowLeft)
                    || input.key_pressed(egui::Key::ArrowDown)
                {
                    Some((t - step).clamp(0.0, 1.0))
                } else if input.key_pressed(egui::Key::ArrowRight)
                    || input.key_pressed(egui::Key::ArrowUp)
                {
                    Some((t + step).clamp(0.0, 1.0))
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(nt) = new_t {
            let candidate = min + (max - min) * nt;
            if (candidate - value).abs() > f32::EPSILON {
                next = Some(candidate);
            }
        }
    }
    (response, next)
}

/// The room timeline's pointer/keyboard facts for one frame. The slider itself
/// cannot seek: it reports a held pointer separately from the single release
/// frame (and from one keyboard step), so scrubbing can stay local until the
/// caller has decided to commit.
pub struct ScrubSliderOutput {
    // The room consumes only `input`; focus and id remain available for widget
    // tests and for callers which need to inspect the underlying response.
    #[allow(dead_code)]
    pub response: Response,
    pub input: crate::scrub::ScrubInput,
}

pub fn scrub_slider(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    value: f32,
    min: f32,
    max: f32,
    enabled: bool,
    color: Color32,
) -> ScrubSliderOutput {
    scrub_slider_labeled(ui, rect, id, value, min, max, enabled, color, "", "")
}

/// [`scrub_slider`] with an accessible name and a disabled explanation passed
/// through to the underlying slider.
#[allow(clippy::too_many_arguments)]
pub fn scrub_slider_labeled(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    value: f32,
    min: f32,
    max: f32,
    enabled: bool,
    color: Color32,
    label: &str,
    disabled_hint: &str,
) -> ScrubSliderOutput {
    let (response, changed) = slider_labeled(
        ui,
        rect,
        id,
        value,
        min,
        max,
        enabled,
        color,
        label,
        disabled_hint,
    );
    let pointer_down = response.is_pointer_button_down_on();
    let ended = response.clicked() || response.drag_stopped();
    let pointer_fraction = if pointer_down || ended {
        response.interact_pointer_pos().map(|pos| {
            if rect.width() > 0.0 {
                ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
    } else {
        None
    };
    let pointer_commit = ended.then_some(pointer_fraction).flatten();

    // Remember whether the previous frame still held this slider. A release
    // frame has `is_pointer_button_down_on() == false`, while a press-and-
    // release batched into one frame has neither a held frame nor a click
    // threshold to infer a fresh gesture from. The frame either became held or
    // ended this frame is the beginning of a new gesture in both cases.
    let was_down_key = response.id.with("scrub-pointer-was-down");
    let was_down = ui
        .memory(|memory| memory.data.get_temp::<bool>(was_down_key))
        .unwrap_or(false);
    let pressed = !was_down && (pointer_down || ended);
    ui.memory_mut(|memory| {
        memory.data.insert_temp(was_down_key, pointer_down);
    });

    let span = max - min;
    let keyboard_commit = if !pointer_down && pointer_commit.is_none() && span > 0.0 {
        changed.map(|candidate| ((candidate - min) / span).clamp(0.0, 1.0))
    } else {
        None
    };
    ScrubSliderOutput {
        response,
        input: crate::scrub::ScrubInput {
            pressed,
            pointer_down,
            pointer_fraction,
            pointer_commit,
            keyboard_commit,
        },
    }
}

pub fn toggle(ui: &mut Ui, rect: Rect, id: impl Hash + std::fmt::Debug, on: bool) -> Response {
    toggle_labeled(ui, rect, id, on, true, "", "")
}

/// [`toggle`] with an accessible name, an enabled flag and a disabled
/// explanation. The report is a switch whose checked state is `on`; a
/// disabled toggle is clearly muted and explains itself on hover.
pub fn toggle_labeled(
    ui: &mut Ui,
    rect: Rect,
    id: impl Hash + std::fmt::Debug,
    on: bool,
    enabled: bool,
    label: &str,
    disabled_hint: &str,
) -> Response {
    let reason = disabled_reason(enabled, disabled_hint);
    let response = if enabled {
        ui.interact(rect, ui.scope_id().with(id), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(id), Sense::hover())
    };
    let track = Rect::from_center_size(rect.center(), Vec2::new(38.0, 22.0));
    let fill = match (enabled, on) {
        (false, true) => alpha(theme::COPPER, 0.26),
        (false, false) => alpha(theme::PAPER, 0.06),
        (true, true) => theme::COPPER,
        (true, false) => alpha(theme::PAPER, 0.13),
    };
    ui.painter().rect_filled(
        track,
        11.0,
        if enabled && response.hovered() && on {
            theme::COPPER_BRIGHT
        } else {
            fill
        },
    );
    let x = if on {
        track.right() - 11.0
    } else {
        track.left() + 11.0
    };
    ui.painter().circle_filled(
        Pos2::new(x, track.center().y),
        8.0,
        if !enabled {
            alpha(theme::PAPER, 0.34)
        } else if on {
            Color32::from_rgb(39, 22, 17)
        } else {
            theme::PAPER
        },
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            11.0,
            Stroke::new(1.5, theme::COPPER_BRIGHT),
            StrokeKind::Outside,
        );
    }
    let name = accessible_name(label, enabled, reason);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, on, name.as_str()));
    if !enabled && !reason.is_empty() && response.hovered() {
        response.clone().on_hover_text(reason);
    }
    response
}

/// Single-line text with clipping. Returns the laid out rectangle.
pub fn clipped_text(
    painter: &egui::Painter,
    pos: Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let mut galley = painter.layout(text.to_owned(), font.clone(), color, f32::INFINITY);
    if galley.size().x > max_width {
        // Truncate on a real character boundary and keep a visible ellipsis.
        // This is only done for overflowing labels, so ordinary rows do not pay
        // for repeated shaping.
        let mut end = text.len();
        loop {
            end = text[..end]
                .char_indices()
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0);
            let shortened = format!("{}…", &text[..end]);
            galley = painter.layout(shortened, font.clone(), color, f32::INFINITY);
            if galley.size().x <= max_width || end == 0 {
                break;
            }
        }
    }
    let width = galley.size().x.min(max_width);
    let rect = Rect::from_min_size(pos, Vec2::new(width, galley.size().y));
    painter.with_clip_rect(rect).galley(pos, galley, color);
    rect
}

pub fn divider(painter: &egui::Painter, y: f32, left: f32, right: f32) {
    theme::hairline(painter, Pos2::new(left, y), Pos2::new(right, y), 0.105);
}

pub fn card(painter: &egui::Painter, rect: Rect, fill: Color32, radius: f32) {
    painter.rect_filled(rect, CornerRadius::same(radius as u8), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(1.0, alpha(theme::PAPER, 0.085)),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Toggled;
    use egui::{Context, Event, Key, Modifiers, RawInput};

    #[test]
    fn focused_slider_keeps_horizontal_and_vertical_arrows_for_repeated_adjustments() {
        let ctx = Context::default();
        let mut value = 0.5_f32;
        let mut slider_id = None;

        let frame = |value: &mut f32, slider_id: &mut Option<egui::Id>, key: Option<Key>| {
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0)));
            if let Some(key) = key {
                input.events.push(Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut next = None;
            let mut response_id = None;
            let output = ctx.run_ui(input, |ui| {
                let _ = ui.button("before");
                let _ = button(
                    ui,
                    Rect::from_min_size(Pos2::new(260.0, 80.0), Vec2::new(90.0, 24.0)),
                    "right-neighbor",
                    "right",
                    ButtonKind::Soft,
                    true,
                );
                let (response, changed) = slider(
                    ui,
                    Rect::from_min_size(Pos2::new(20.0, 80.0), Vec2::new(200.0, 24.0)),
                    "arrow-focus-regression",
                    *value,
                    0.0,
                    1.0,
                    true,
                    Color32::WHITE,
                );
                response_id = Some(response.id);
                next = changed;
                let _ = ui.button("after");
                let below = Rect::from_min_size(Pos2::new(20.0, 130.0), Vec2::new(90.0, 24.0));
                let _ = ui.interact(below, ui.id().with("below-neighbor"), Sense::click());
            });
            output.drop_without_applying_deltas();
            *slider_id = response_id;
            if let Some(next) = next {
                *value = next;
            }
        };

        frame(&mut value, &mut slider_id, None);
        let id = slider_id.expect("slider should have an id");
        ctx.memory_mut(|memory| memory.request_focus(id));
        frame(&mut value, &mut slider_id, None);
        assert!(ctx.memory(|memory| memory.has_focus(id)));

        for (key, expected) in [
            (Key::ArrowRight, 0.525),
            (Key::ArrowLeft, 0.5),
            (Key::ArrowUp, 0.525),
            (Key::ArrowDown, 0.5),
        ] {
            frame(&mut value, &mut slider_id, Some(key));
            assert!(
                (value - expected).abs() < 0.00001,
                "{key:?} should adjust the still-focused slider: {value}"
            );
            assert!(
                ctx.memory(|memory| memory.has_focus(id)),
                "{key:?} must not move focus away from the slider"
            );
        }
    }

    #[derive(Debug)]
    struct AccessNode {
        role: egui::Role,
        label: Option<String>,
        disabled: bool,
        numeric_value: Option<f64>,
        toggled: Option<Toggled>,
    }

    fn access_node(ctx: &Context, id: egui::Id) -> AccessNode {
        ctx.accesskit_node_builder(id, |node| AccessNode {
            role: node.role(),
            label: node.label().map(str::to_owned),
            disabled: node.is_disabled(),
            numeric_value: node.numeric_value(),
            toggled: node.toggled(),
        })
        .expect("the custom control should publish an AccessKit node")
    }

    #[test]
    fn custom_controls_report_accessible_roles_names_states_and_enabled() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut input = RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 320.0)));
        let mut found: Vec<(&str, AccessNode)> = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(140.0, 34.0));
            let button_on = button(ui, rect, "probe-button", "再试一次", ButtonKind::Soft, true);
            let button_off = button(
                ui,
                rect,
                "probe-button-off",
                "不可用按钮",
                ButtonKind::Ghost,
                false,
            );
            let button_active = button(
                ui,
                rect,
                "probe-button-active",
                "跟读中",
                ButtonKind::Active,
                true,
            );
            let button_toggle_on =
                button_toggle(ui, rect, "probe-button-toggle-on", "调音", true, true);
            let button_toggle_off =
                button_toggle(ui, rect, "probe-button-toggle-off", "原声", false, true);
            let icon = icon_button(ui, rect, "probe-icon", "play", true, false, "播放");
            let icon_active = icon_button(
                ui,
                rect,
                "probe-icon-active",
                "volume",
                true,
                true,
                "取消静音",
            );
            let mode = mode_button(
                ui,
                rect,
                "probe-mode",
                "shuffle",
                "播放顺序：随机播放（点击切换）",
            );
            let (slider_on, _) = slider_labeled(
                ui,
                rect,
                "probe-slider",
                0.25,
                0.0,
                1.0,
                true,
                theme::COPPER,
                "颅内凝聚",
                "先切到调音",
            );
            let (slider_off, _) = slider_labeled(
                ui,
                rect,
                "probe-slider-off",
                0.40,
                0.0,
                1.0,
                false,
                theme::COPPER,
                "颅内凝聚",
                "先切到调音",
            );
            let (slider_plain_off, _) = slider(
                ui,
                rect,
                "probe-slider-plain-off",
                0.50,
                0.0,
                1.0,
                false,
                theme::COPPER,
            );
            let toggle_on = toggle_labeled(ui, rect, "probe-toggle", true, true, "随声微光", "");
            let toggle_off = toggle_labeled(
                ui,
                rect,
                "probe-toggle-off",
                true,
                false,
                "随声微光",
                "先打开随声微光",
            );
            let toggle_plain = toggle(ui, rect, "probe-toggle-plain", false);
            for (name, response) in [
                ("button", button_on),
                ("button-off", button_off),
                ("button-active", button_active),
                ("button-toggle-on", button_toggle_on),
                ("button-toggle-off", button_toggle_off),
                ("icon", icon),
                ("icon-active", icon_active),
                ("mode", mode),
                ("slider", slider_on),
                ("slider-off", slider_off),
                ("slider-plain-off", slider_plain_off),
                ("toggle", toggle_on),
                ("toggle-off", toggle_off),
                ("toggle-plain", toggle_plain),
            ] {
                found.push((name, access_node(ui.ctx(), response.id)));
            }
        });
        output.drop_without_applying_deltas();
        let get = |name: &str| -> &AccessNode {
            &found
                .iter()
                .find(|(candidate, _)| *candidate == name)
                .unwrap_or_else(|| panic!("missing probe {name}"))
                .1
        };

        let button = get("button");
        assert_eq!(button.role, egui::Role::Button);
        assert_eq!(button.label.as_deref(), Some("再试一次"));
        assert!(!button.disabled);
        assert_eq!(
            button.toggled, None,
            "ordinary action buttons do not claim a pressed state"
        );
        let button_off = get("button-off");
        assert_eq!(button_off.role, egui::Role::Button);
        assert_eq!(button_off.label.as_deref(), Some("不可用按钮"));
        assert!(button_off.disabled);
        let button_active = get("button-active");
        assert_eq!(button_active.label.as_deref(), Some("跟读中"));
        assert_eq!(
            button_active.toggled,
            Some(Toggled::True),
            "the Active look is the pressed state and must not be colour-only"
        );
        let button_toggle_on = get("button-toggle-on");
        assert_eq!(button_toggle_on.role, egui::Role::Button);
        assert_eq!(button_toggle_on.label.as_deref(), Some("调音"));
        assert_eq!(button_toggle_on.toggled, Some(Toggled::True));
        let button_toggle_off = get("button-toggle-off");
        assert_eq!(button_toggle_off.label.as_deref(), Some("原声"));
        assert_eq!(
            button_toggle_off.toggled,
            Some(Toggled::False),
            "the unselected half of a two-way choice must also report its state"
        );

        let icon = get("icon");
        assert_eq!(icon.role, egui::Role::Button);
        assert_eq!(icon.label.as_deref(), Some("播放"));
        assert!(!icon.disabled);
        let icon_active = get("icon-active");
        assert_eq!(icon_active.label.as_deref(), Some("取消静音"));
        assert_eq!(icon_active.toggled, Some(Toggled::True));

        let mode = get("mode");
        assert_eq!(mode.role, egui::Role::Button);
        assert_eq!(
            mode.label.as_deref(),
            Some("播放顺序：随机播放（点击切换）")
        );
        assert!(!mode.disabled);

        let slider = get("slider");
        assert_eq!(slider.role, egui::Role::Slider);
        assert_eq!(slider.label.as_deref(), Some("颅内凝聚"));
        assert_eq!(slider.numeric_value, Some(0.25));
        assert!(!slider.disabled);
        let slider_off = get("slider-off");
        assert_eq!(slider_off.role, egui::Role::Slider);
        assert_eq!(
            slider_off.label.as_deref(),
            Some("颅内凝聚（先切到调音）"),
            "the disabled reason must reach assistive technology"
        );
        assert!(
            (slider_off.numeric_value.expect("disabled slider value") - 0.40).abs() < 1e-6,
            "the slider value stays readable while disabled"
        );
        assert!(slider_off.disabled);
        let slider_plain_off = get("slider-plain-off");
        assert_eq!(slider_plain_off.role, egui::Role::Slider);
        assert_eq!(slider_plain_off.label.as_deref(), Some("当前不可用"));
        assert!(slider_plain_off.disabled);

        let toggle = get("toggle");
        assert_eq!(toggle.role, egui::Role::Switch);
        assert_eq!(toggle.label.as_deref(), Some("随声微光"));
        assert_eq!(toggle.toggled, Some(Toggled::True));
        assert!(!toggle.disabled);
        let toggle_off = get("toggle-off");
        assert_eq!(toggle_off.role, egui::Role::Switch);
        assert_eq!(
            toggle_off.label.as_deref(),
            Some("随声微光（先打开随声微光）")
        );
        assert_eq!(toggle_off.toggled, Some(Toggled::True));
        assert!(toggle_off.disabled);
        let toggle_plain = get("toggle-plain");
        assert_eq!(toggle_plain.role, egui::Role::Switch);
        assert_eq!(toggle_plain.toggled, Some(Toggled::False));
        assert!(!toggle_plain.disabled);
    }

    #[test]
    fn manifest_and_lock_keep_system_clipboard_and_accesskit_enabled() {
        let manifest = include_str!("../Cargo.toml");
        let eframe = manifest
            .lines()
            .find(|line| line.trim_start().starts_with("eframe ="))
            .expect("eframe dependency line");
        for feature in ["glow", "clipboard", "accesskit"] {
            assert!(
                eframe.contains(&format!("\"{feature}\"")),
                "eframe must keep the {feature} feature: {eframe}"
            );
        }
        let lock = include_str!("../Cargo.lock");
        for package in ["arboard", "accesskit_winit"] {
            assert!(
                lock.contains(&format!("name = \"{package}\"")),
                "Cargo.lock should resolve {package} so Ctrl+V / AccessKit can compile"
            );
        }
    }
}
