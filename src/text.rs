//! the words of a track as text, for reading and for cutting

use crate::{
    doc::Doc,
    icons,
    listen::{Choice, Listener},
    platform,
    theme::{self, Theme},
    widgets::{self as w, clock, font, hint, mono},
    words::{self, Said},
};
use egui::{
    Align, CursorIcon, FontId, Frame, PointerButton, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, UiKind, UiStackInfo,
    Vec2, pos2,
    scroll_area::{DragScroll, ScrollSource},
    vec2,
};
use std::{collections::HashMap, ops::Range};

const SIZE: f32 = 15.5;
/// how high a line is, and how much more there is between paragraphs
const LINE: f32 = 26.0;
const GAP: f32 = 12.0;

/// what somebody did in it
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Listen,
    Stop,
    Close,
    /// the playhead goes to this sample
    Go(usize),
    Delete,
    Ums,
}

/// where every word is on the page
#[derive(Default)]
struct Page {
    /// the track, the words and the width this was made for
    key: (u64, u64, u32),
    said: Vec<Said>,
    ums: usize,
    places: Vec<Rect>,
    paragraphs: Vec<Range<usize>>,
    tall: f32,
}

pub struct Text {
    pub open: bool,
    pub choice: Choice,
    /// the questions from before the first time come up again
    again: bool,
    page: Page,
    /// how wide words are
    widths: HashMap<String, f32>,
    /// the word where selecting began
    anchor: Option<usize>,
    /// the word it last scrolled to while playing, and until when it should not scroll by itself
    shown: Option<usize>,
    away: f64,
}

impl Default for Text {
    fn default() -> Self {
        let choice = Choice { english: platform::english(), careful: false };
        let (page, widths) = Default::default();
        Text { open: false, choice, again: false, page, widths, anchor: None, shown: None, away: 0.0 }
    }
}

impl Text {
    /// where a word is on the page
    pub fn place(&self, word: usize) -> Rect {
        self.page.places[word]
    }

    /// somebody is selecting words right now
    pub fn selecting(&self) -> bool {
        self.anchor.is_some()
    }

    /// whether it shows the questions instead of the words
    pub fn asks(&self, d: &Doc, listener: Option<&Listener>) -> bool {
        listener.is_none() && (self.again || d.script.is_empty())
    }

    /// `at` is the sample that plays. the words that are found so far come from the document.
    pub fn show(&mut self, ui: &mut Ui, t: &Theme, d: &mut Doc, at: Option<f64>, listener: Option<&Listener>) -> Option<Hit> {
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        let frame = Frame::new().fill(t.panel).corner_radius(7);
        ui.painter().add(frame.paint(full));
        let frame = UiStackInfo::new(UiKind::Frame).with_frame(frame);
        let foot = Rect::from_min_max(pos2(full.left(), full.bottom() - 36.0), full.max);
        let body = Rect::from_min_max(full.min, pos2(full.right(), foot.top()));
        let mut inside = |r: Rect, f: &mut dyn FnMut(&mut Ui) -> Option<Hit>| {
            ui.scope_builder(UiBuilder::new().max_rect(r.shrink2(vec2(14.0, 0.0))).ui_stack_info(frame.clone()), |ui| f(ui)).inner
        };
        if self.asks(d, listener) {
            return inside(full, &mut |ui| self.questions(ui, t, d));
        }
        let hit = inside(body, &mut |ui| self.words(ui, t, d, at, listener.is_some()));
        hit.or(inside(foot, &mut |ui| self.foot(ui, t, d, listener)))
    }

    /// how much room the questions need when they are not next to each other
    pub fn tall(&self) -> f32 {
        if platform::has_model(self.choice) { 225.0 } else { 270.0 }
    }

    /// what somebody needs to know and to pick before it starts
    fn questions(&mut self, ui: &mut Ui, t: &Theme, d: &Doc) -> Option<Hit> {
        let mut hit = None;
        // next to each other when there is not enough room below
        let low = ui.available_height() < self.tall() && ui.available_width() > 560.0;
        let wide = ui.available_width().min(if low { 640.0 } else { 330.0 });
        let side = (ui.available_width() - wide) / 2.0;
        ScrollArea::vertical().id_salt("questions").auto_shrink(false).show(ui, |ui| {
            let id = ui.scope_id().with(low);
            let was = ui.ctx().data(|m| m.get_temp::<f32>(id)).unwrap_or(230.0);
            ui.add_space(((ui.available_height() - was) / 2.0).max(10.0));
            let top = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(wide);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if low {
                        ui.spacing_mut().item_spacing.x = 28.0;
                        ui.columns_const(|[left, right]| {
                            left.with_layout(egui::Layout::top_down(Align::LEFT), |ui| {
                                self.about(ui, t, d);
                                self.cost(ui, t);
                            });
                            self.choices(right, t);
                            right.add_space(2.0);
                            hit = self.start(right, t, d);
                        });
                    } else {
                        self.about(ui, t, d);
                        ui.add_space(2.0);
                        self.choices(ui, t);
                        self.cost(ui, t);
                        ui.add_space(2.0);
                        hit = self.start(ui, t, d);
                    }
                });
            });
            let tall = ui.min_rect().bottom() - top;
            if (tall - was).abs() > 0.5 {
                ui.ctx().data_mut(|m| m.insert_temp(id, tall));
                ui.ctx().request_repaint();
            }
        });
        hit
    }

    fn about(&self, ui: &mut Ui, t: &Theme, d: &Doc) {
        ui.label(RichText::new("write down what is said").font(FontId::new(17.0, theme::bold())));
        let what = if d.sel.is_some() { "only what you selected. " } else { "" };
        let text = format!("{what}then you can cut by deleting words, and save the text or subtitles.");
        ui.label(RichText::new(text).size(13.0).color(t.soft));
    }

    fn choices(&mut self, ui: &mut Ui, t: &Theme) {
        w::choose(ui, t, &mut self.choice.english, &[(true, "english"), (false, "another language")]);
        w::choose(ui, t, &mut self.choice.careful, &[(false, "quick"), (true, "more exact")]);
    }

    fn cost(&self, ui: &mut Ui, t: &Theme) {
        if !platform::has_model(self.choice) {
            let mb = self.choice.mb();
            let text =
                format!("this needs a speech model, which comes from hugging face once ({mb} mb). what you opened stays on this computer.");
            ui.label(RichText::new(text).size(12.0).color(t.faint));
        }
    }

    fn start(&mut self, ui: &mut Ui, t: &Theme, d: &Doc) -> Option<Hit> {
        let mut hit = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if w::button(ui, t, icons::CHAT_TEXT, "write it down", true).clicked() {
                self.again = false;
                hit = Some(Hit::Listen);
            }
            if w::button(ui, t, "", "not now", false).clicked() {
                self.again = false;
                hit = d.script.is_empty().then_some(Hit::Close);
            }
        });
        hit
    }

    /// how far it is, or what can be done
    fn foot(&mut self, ui: &mut Ui, t: &Theme, d: &Doc, listener: Option<&Listener>) -> Option<Hit> {
        let mut hit = None;
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let Some(l) = listener else {
                if hint(w::icon(ui, t, icons::X, false, true, "hide the words"), t, "hide the words", "W").clicked() {
                    hit = Some(Hit::Close);
                }
                let again = w::icon(ui, t, icons::ARROW_CLOCKWISE, false, true, "listen again");
                if hint(again, t, "listen again", "").clicked() {
                    self.again = true;
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    if d.sel.as_ref().is_some_and(|s| self.page.said.iter().any(|w| s.contains(&w.at.start))) {
                        let r = w::button(ui, t, icons::TRASH, "cut these words out", false);
                        if hint(r, t, "cut them out", "Del").clicked() {
                            hit = Some(Hit::Delete);
                        }
                        return;
                    }
                    if self.page.ums > 0 {
                        let text = format!("cut out {} um{}", self.page.ums, if self.page.ums == 1 { "" } else { "s" });
                        if hint(w::button(ui, t, icons::SCISSORS, &text, false), t, "every um and uh in the text", "").clicked() {
                            hit = Some(Hit::Ums);
                        }
                        ui.add_space(10.0);
                    }
                    let text = match ui.input(|i| i.has_touch_screen()) {
                        _ if self.page.said.is_empty() => "nothing that was written down is left",
                        true => "tap a word to go there, hold and drag to select",
                        false => "click a word to go there, drag to select",
                    };
                    let wide = ui.painter().layout_no_wrap(text.into(), FontId::proportional(12.0), t.faint).size().x;
                    // half of it next to the button wouldn't help
                    if self.page.ums == 0 || wide <= ui.available_width() {
                        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(t.faint)).truncate());
                    }
                });
                return;
            };
            if hint(w::icon(ui, t, icons::X, false, true, "stop listening"), t, "stop", "").clicked() {
                hit = Some(Hit::Stop);
            }
            let done = l.job.done();
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let mb = self.choice.mb() as f32;
                let text = if l.ready { "listening".into() } else { format!("getting the speech model, {:.0} of {mb:.0} mb", done * mb) };
                ui.label(RichText::new(text).size(12.0).color(t.soft));
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().max(20.0), 4.0), Sense::hover());
                ui.painter().rect_filled(r, 2.0, t.hover);
                ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * done, r.height())), 2.0, t.accent);
            });
        });
        hit
    }

    fn words(&mut self, ui: &mut Ui, t: &Theme, d: &mut Doc, at: Option<f64>, busy: bool) -> Option<Hit> {
        let ctx = ui.ctx().clone();
        // a finger scrolls, and only selects after it was held still. a mouse can do both at once.
        let touch = ctx.input(|i| i.has_touch_screen());
        let source =
            if self.anchor.is_some() { ScrollSource { drag: DragScroll::Never, ..Default::default() } } else { Default::default() };
        let mut hit = None;
        ScrollArea::vertical().id_salt("words").auto_shrink(false).scroll_source(source).show_viewport(ui, |ui, view| {
            let wide = ui.available_width() - 6.0;
            let key = (d.version, d.script_version, wide.to_bits());
            if self.page.key != key {
                self.page = Page::new(ui, d, wide, &mut self.widths);
                self.page.key = key;
            }
            let p = &self.page;
            ui.set_height(p.tall);
            let zero = ui.min_rect().min.to_vec2();
            let area = Rect::from_min_size(zero.to_pos2(), vec2(wide, p.tall.max(view.height()))).intersect(ui.clip_rect());
            let sense = if touch { Sense::click() } else { Sense::click_and_drag() };
            let r = ui.interact(area, ui.scope_id().with("text"), sense);
            if p.said.is_empty() {
                return;
            }

            let word = |q: Pos2| p.word((q - zero).to_vec2());
            let selected = |i: usize| d.sel.as_ref().is_some_and(|s| s.contains(&((p.said[i].at.start + p.said[i].at.end) / 2)));
            let mut select = None;
            let (down, press, pointer) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.interact_pos()));
            if r.long_touched() || r.drag_started_by(PointerButton::Primary) {
                self.anchor = press.map(word);
            }
            if !down {
                self.anchor = None;
            }
            if let (Some(a), Some(q)) = (self.anchor, pointer) {
                let b = word(q);
                select = Some(a.min(b)..a.max(b) + 1);
                // further on when the pointer leaves the text
                let clip = ui.clip_rect();
                let over = (q.y - clip.bottom()).max(0.0) + (q.y - clip.top()).min(0.0);
                if over != 0.0 {
                    ui.scroll_with_delta(vec2(0.0, -over * 0.2));
                    ctx.request_repaint();
                }
            }
            if r.clicked()
                && let Some(q) = r.interact_pointer_pos()
            {
                let i = word(q);
                if r.triple_clicked() {
                    select = Some(words::sentence(&p.said, i));
                } else if r.double_clicked() {
                    select = Some(i..i + 1);
                } else if ctx.input(|i| i.modifiers.shift) {
                    let first = (0..p.said.len()).find(|&i| selected(i)).unwrap_or(i);
                    let last = (0..p.said.len()).rfind(|&i| selected(i)).unwrap_or(i);
                    select = Some(first.min(i)..last.max(i) + 1);
                } else {
                    hit = Some(Hit::Go(p.said[i].at.start));
                }
            }

            // what is being said right now
            let now = at.unwrap_or(d.cursor as f64) as usize;
            let i = p.said.partition_point(|s| s.at.start <= now);
            let now =
                i.checked_sub(1).filter(|&i| now < p.said[i].at.end || p.said.get(i + 1).is_some_and(|n| n.at.start > now) && at.is_some());

            let paint = ui.painter();
            let lines = view.expand(LINE);
            let from = p.places.partition_point(|r| r.bottom() < lines.top());
            let seen = from..p.places[from..].iter().position(|r| r.top() > lines.bottom()).map_or(p.places.len(), |n| from + n);
            let mark = |r: Rect| {
                paint.rect_filled(r.expand2(vec2(3.0, -1.5)), 4.0, t.accent.gamma_multiply(0.35));
            };
            let mut run: Option<Rect> = None;
            for i in seen.clone() {
                let place = p.places[i].translate(zero);
                if selected(i) {
                    match &mut run {
                        Some(r) if r.top() == place.top() => r.max.x = place.right(),
                        _ => run.replace(place).into_iter().for_each(mark),
                    }
                }
            }
            run.into_iter().for_each(mark);
            for i in seen.clone() {
                let place = p.places[i].translate(zero);
                if now == Some(i) && at.is_some() {
                    mark(place);
                } else if now == Some(i) && d.sel.is_none() {
                    let y = place.bottom() - 4.0;
                    paint.line_segment([pos2(place.left(), y), pos2(place.right(), y)], Stroke::new(1.5, t.accent));
                }
                let color = match p.said[i].um {
                    _ if now == Some(i) && at.is_some() => t.text,
                    true => t.faint,
                    false => t.text.lerp_to_gamma(t.soft, 0.35),
                };
                let text = paint.layout_no_wrap(p.said[i].text.trim().into(), font(SIZE), color);
                paint.galley(place.left_center() - vec2(0.0, text.size().y / 2.0), text, color);
            }
            if p.left() > 0.0 {
                for r in p.paragraphs.iter().filter(|r| seen.contains(&r.start)) {
                    let y = p.places[r.start].center().y + zero.y;
                    let text = clock(p.said[r.start].at.start as f64 / d.track.rate as f64, 0);
                    paint.text(pos2(zero.x, y), egui::Align2::LEFT_CENTER, text, mono(11.5), t.faint);
                }
            }

            // it goes along while the track plays, unless someone just looked somewhere else
            let time = ctx.input(|i| i.time);
            if r.contains_pointer() && ctx.input(|i| i.smooth_scroll_delta() != Vec2::ZERO) || self.anchor.is_some() {
                self.away = time + 4.0;
            }
            if let Some(i) = now.filter(|&i| at.is_some() && self.shown != Some(i) && time > self.away) {
                self.shown = Some(i);
                let place = p.places[i];
                if place.top() < view.top() + 4.0 || place.bottom() > view.bottom() - LINE {
                    let ahead = Rect::from_min_size(place.min, vec2(1.0, (view.height() * 0.6).max(LINE)));
                    ui.scroll_to_rect(ahead.translate(zero), Some(Align::Min));
                }
            }
            if let Some(w) = select {
                let r = words::around(&p.said, w, d.track.len());
                if d.sel.as_ref() != Some(&r) {
                    d.select(r.start, r.end);
                    ctx.request_repaint();
                }
            }
            r.widget_info(|| {
                let all: String = p.said[seen.clone()].iter().map(|w| w.text.as_str()).collect();
                egui::WidgetInfo::labeled(egui::Role::Label, true, all.trim())
            });
            r.on_hover_cursor(CursorIcon::Text);
        });
        if self.page.said.is_empty() && !busy {
            ui.painter().text(ui.max_rect().center(), egui::Align2::CENTER_CENTER, "no words here", font(13.5), t.faint);
        }
        hit
    }
}

impl Page {
    fn new(ui: &Ui, d: &Doc, wide: f32, widths: &mut HashMap<String, f32>) -> Page {
        let said = d.script.on(&d.track);
        let paragraphs = words::paragraphs(&said, d.track.rate);
        let ums = said.iter().filter(|w| w.um).count();
        let mut page = Page { said, ums, paragraphs, ..Page::default() };
        // there is a column with times if there is room for it
        let left = if wide > 380.0 { 52.0 } else { 0.0 };
        let width = |s: &str| ui.painter().layout_no_wrap(s.into(), font(SIZE), egui::Color32::WHITE).size().x;
        let space = width("a a") - width("aa");
        let mut y = 12.0;
        for r in &page.paragraphs {
            let mut x = left;
            for w in &page.said[r.clone()] {
                let n = *widths.entry(w.text.trim().into()).or_insert_with_key(|s| width(s));
                let gap = if x > left && w.text.starts_with(' ') { space } else { 0.0 };
                if x > left && x + gap + n > wide {
                    (x, y) = (left, y + LINE);
                } else {
                    x += gap;
                }
                page.places.push(Rect::from_min_size(pos2(x, y), vec2(n, LINE)));
                x += n;
            }
            y += LINE + GAP;
        }
        page.tall = y;
        page
    }

    fn left(&self) -> f32 {
        self.places.first().map_or(0.0, |p| p.left())
    }

    /// the word at a place, or the one next to it
    fn word(&self, at: Vec2) -> usize {
        let first = self.places.partition_point(|r| r.bottom() < at.y).min(self.places.len() - 1);
        let line = self.places[first].top();
        let same = self.places[first..].iter().take_while(|r| r.top() == line).filter(|r| r.left() <= at.x).count();
        first + same.saturating_sub(1)
    }
}
