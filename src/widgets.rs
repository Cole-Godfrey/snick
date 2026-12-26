//! the few controls the app is made of

use crate::theme::{self, Theme};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// adds the name and the shortcut when the pointer rests on something
pub fn hint(r: Response, t: &Theme, text: &str, key: &str) -> Response {
    r.on_hover_ui(|ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(egui::RichText::new(text).size(12.5));
            if !key.is_empty() {
                ui.label(egui::RichText::new(key).size(12.0).monospace().color(t.faint));
            }
        });
    })
}

pub fn icon(ui: &mut Ui, t: &Theme, glyph: &str, on: bool, enabled: bool, name: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(32.0), if enabled { Sense::click() } else { Sense::hover() });
    named(&r, name);
    let lit = enabled && r.hovered();
    if lit || on {
        ui.painter().rect_filled(rect, CornerRadius::same(8), if on { t.raised } else { t.hover });
    }
    let color = if !enabled {
        t.faint.gamma_multiply(0.6)
    } else if on {
        t.accent
    } else if lit {
        t.text
    } else {
        t.soft
    };
    ui.painter().text(rect.center() + vec2(0.0, 1.0), Align2::CENTER_CENTER, glyph, font(18.0), color);
    if enabled { r.on_hover_cursor(CursorIcon::PointingHand) } else { r }
}

/// an icon with its name underneath
pub fn tool(ui: &mut Ui, t: &Theme, glyph: &str, label: &str, on: bool, enabled: bool) -> Response {
    let text = ui.painter().layout_no_wrap(label.into(), font(11.5), Color32::PLACEHOLDER);
    let size = vec2((text.size().x + 18.0).max(58.0), 50.0);
    let (rect, r) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    named(&r, label);
    let lit = enabled && r.hovered();
    if on || lit {
        ui.painter().rect_filled(rect, CornerRadius::same(9), if on { t.raised } else { t.hover.gamma_multiply(0.7) });
    }
    let (a, b) = if !enabled {
        (t.faint.gamma_multiply(0.55), t.faint.gamma_multiply(0.55))
    } else if on {
        (t.accent, t.text)
    } else {
        (t.text, t.soft)
    };
    ui.painter().text(rect.center_top() + vec2(0.0, 17.0), Align2::CENTER_CENTER, glyph, font(19.0), a);
    ui.painter().galley_with_override_text_color(rect.center_bottom() - vec2(text.size().x / 2.0, 6.0 + text.size().y), text, b);
    if enabled { r.on_hover_cursor(CursorIcon::PointingHand) } else { r }
}

pub fn button(ui: &mut Ui, t: &Theme, glyph: &str, label: &str, strong: bool) -> Response {
    let ink = if strong { t.on_accent } else { t.text };
    let text = ui.painter().layout_no_wrap(label.into(), FontId::new(13.5, theme::bold()), ink);
    let left = if glyph.is_empty() { 0.0 } else { 22.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(text.size().x + left + 26.0, 34.0), Sense::click());
    named(&r, label);
    let fill = match (strong, r.hovered()) {
        (true, false) => t.accent,
        (true, true) => t.accent.lerp_to_gamma(t.text, 0.18),
        (false, false) => t.raised,
        (false, true) => t.hover,
    };
    ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
    if !glyph.is_empty() {
        ui.painter().text(rect.left_center() + vec2(13.0, 1.0), Align2::LEFT_CENTER, glyph, font(17.0), ink);
    }
    ui.painter().galley(rect.left_center() + vec2(13.0 + left, -text.size().y / 2.0), text, ink);
    r.on_hover_cursor(CursorIcon::PointingHand)
}

/// a slider with its name on the left and its value on the right. double click puts it back.
pub fn slide(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    usual: f32,
    show: impl Fn(f32) -> String,
) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click_and_drag());
    let (lo, hi) = (*range.start(), *range.end());
    r.widget_info(|| egui::WidgetInfo::slider(true, *v as f64, label));
    let before = *v;
    let track = Rect::from_min_max(rect.left_bottom() + vec2(8.0, -14.0), rect.right_bottom() + vec2(-8.0, -10.0));
    if let Some(p) = r.interact_pointer_pos() {
        *v = lo + (hi - lo) * ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
    }
    if r.double_clicked() {
        *v = usual;
    }
    if r.has_focus() {
        let step = (hi - lo) / 50.0;
        ui.input(|i| {
            *v += step * (i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32);
        });
        *v = v.clamp(lo, hi);
    }
    let p = ui.painter();
    p.text(rect.left_top() + vec2(0.0, 2.0), Align2::LEFT_TOP, label, font(13.0), t.soft);
    p.text(rect.right_top() + vec2(0.0, 2.0), Align2::RIGHT_TOP, show(*v), mono(12.5), t.text);
    p.rect_filled(track, CornerRadius::same(2), t.hover);
    let at = |v: f32| track.left() + track.width() * (v - lo) / (hi - lo);
    let zero = if lo < 0.0 && hi > 0.0 { at(0.0) } else { track.left() };
    let x = at(*v);
    p.rect_filled(
        Rect::from_min_max(Pos2::new(zero.min(x), track.top()), Pos2::new(zero.max(x), track.bottom())),
        CornerRadius::same(2),
        t.accent,
    );
    let big = r.hovered() || r.dragged();
    p.circle(Pos2::new(x, track.center().y), if big { 8.0 } else { 7.0 }, t.text, Stroke::new(3.0, t.panel));
    r.on_hover_cursor(CursorIcon::PointingHand);
    *v != before
}

/// a row where one of a few things is picked
pub fn choose<T: PartialEq + Copy>(ui: &mut Ui, t: &Theme, v: &mut T, all: &[(T, &str)]) -> bool {
    let w = ui.available_width() / all.len() as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), t.raised);
    let mut changed = false;
    for (i, (value, label)) in all.iter().enumerate() {
        let cell = Rect::from_min_size(rect.min + vec2(w * i as f32, 0.0), vec2(w, 32.0));
        let r = ui.interact(cell, ui.scope_id().with(("choose", *label, i)), Sense::click());
        named(&r, label);
        let on = *v == *value;
        if on {
            let c = cell.shrink(3.0);
            ui.painter().rect(c, CornerRadius::same(7), t.bg, Stroke::new(1.0, t.line), StrokeKind::Inside);
        }
        let color = if on || r.hovered() { t.text } else { t.soft };
        ui.painter().text(cell.center(), Align2::CENTER_CENTER, label, font(12.5), color);
        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
            *v = *value;
            changed = true;
        }
    }
    changed
}

pub fn check(ui: &mut Ui, t: &Theme, v: &mut bool, label: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *v, label));
    let b = Rect::from_center_size(rect.left_center() + vec2(9.0, 0.0), Vec2::splat(18.0));
    let fill = if *v { t.accent } else { t.raised };
    ui.painter().rect(b, CornerRadius::same(5), fill, Stroke::new(1.0, if *v { t.accent } else { t.hover }), StrokeKind::Inside);
    if *v {
        ui.painter().text(b.center() + vec2(0.0, 1.0), Align2::CENTER_CENTER, crate::icons::CHECK, font(13.0), t.on_accent);
    }
    ui.painter().text(rect.left_center() + vec2(27.0, 0.0), Align2::LEFT_CENTER, label, font(13.0), t.text);
    let hit = r.on_hover_cursor(CursorIcon::PointingHand).clicked();
    if hit {
        *v = !*v;
    }
    hit
}

fn named(r: &Response, name: &str) {
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
}

/// 3:07.25
pub fn clock(secs: f64, digits: usize) -> String {
    let unit = 10f64.powi(digits as i32);
    let all = (secs.max(0.0) * unit).round();
    let (whole, part) = ((all / unit).floor(), all % unit);
    let (h, m, s) = ((whole / 3600.0) as u64, (whole / 60.0) as u64 % 60, whole as u64 % 60);
    let mut o = if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") };
    if digits > 0 {
        o += &format!(".{:0digits$}", part as u64);
    }
    o
}

/// how long something is, in the way people say it
pub fn span(secs: f64) -> String {
    if secs < 1.0 {
        format!("{:.0} ms", secs * 1000.0)
    } else if secs < 60.0 {
        format!("{secs:.2} s")
    } else {
        clock(secs, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_well() {
        assert_eq!(clock(0.0, 0), "0:00");
        assert_eq!(clock(187.254, 2), "3:07.25");
        assert_eq!(clock(59.999, 2), "1:00.00");
        assert_eq!(clock(3_723.0, 0), "1:02:03");
        assert_eq!(span(0.25), "250 ms");
        assert_eq!(span(2.314), "2.31 s");
    }
}
