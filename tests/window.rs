//! uses the app the way a person would

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use snick::app::App;

struct Test(Harness<'static, Option<App>>);

impl Test {
    fn new() -> Self {
        let h = Harness::builder().with_size(vec2(1180.0, 720.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut Option<App>| {
                let ctx = ui.ctx().clone();
                let new = || {
                    // the way it is in a real window
                    ctx.set_theme(egui::ThemePreference::System);
                    App::new(&ctx)
                };
                app.get_or_insert_with(new).show(ui);
            },
            None,
        );
        let mut t = Test(h);
        t.wait();
        t
    }

    fn open() -> Self {
        let mut t = Self::new();
        t.click("try it with neil armstrong");
        assert!((t.seconds() - 12.98).abs() < 0.01);
        t
    }

    fn app(&self) -> &App {
        self.0.state().as_ref().unwrap()
    }

    /// until nothing is being worked on any more
    fn wait(&mut self) {
        self.0.run_steps(2);
        while self.app().busy() {
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.0.step();
        }
        self.0.run_steps(3);
    }

    fn click(&mut self, name: &str) {
        self.0.get_by_label(name).click();
        self.wait();
    }

    fn key(&mut self, m: Modifiers, k: Key) {
        self.0.key_press_modifiers(m, k);
        self.wait();
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        let button = |pos, pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
        for e in [
            Event::PointerMoved(from),
            button(from, true),
            Event::PointerMoved(from + (to - from) * 0.5),
            Event::PointerMoved(to),
            button(to, false),
        ] {
            self.0.event(e);
            self.0.step();
        }
        self.wait();
    }

    fn seconds(&self) -> f64 {
        self.app().doc.as_ref().unwrap().track.seconds()
    }

    fn selected(&self) -> f64 {
        let d = self.app().doc.as_ref().unwrap();
        d.sel.as_ref().map_or(0.0, |s| s.len() as f64 / d.track.rate as f64)
    }
}

const A: Pos2 = pos2(300.0, 300.0);
const B: Pos2 = pos2(500.0, 320.0);

#[test]
fn cut_paste_undo() {
    let mut t = Test::open();
    let all = t.seconds();
    t.drag(A, B);
    let part = t.selected();
    assert!((2.0..2.6).contains(&part), "{part}");

    t.0.event(Event::Cut);
    t.wait();
    assert!((t.seconds() - (all - part)).abs() < 1e-3);
    assert_eq!(t.selected(), 0.0);

    t.0.event(Event::Paste("anything".into()));
    t.wait();
    assert!((t.seconds() - all).abs() < 1e-3);
    // what was pasted is selected, so it can be thrown away again
    assert!((t.selected() - part).abs() < 1e-3);
    t.key(Modifiers::NONE, Key::Delete);
    assert!((t.seconds() - (all - part)).abs() < 1e-3);

    for _ in 0..3 {
        t.key(Modifiers::COMMAND, Key::Z);
    }
    assert!((t.seconds() - all).abs() < 1e-9);
    assert!(!t.app().doc.as_ref().unwrap().changed());
    t.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    assert!((t.seconds() - (all - part)).abs() < 1e-3);
}

#[test]
fn edges_can_be_dragged() {
    let mut t = Test::open();
    t.drag(A, B);
    let before = t.selected();
    t.drag(B, B + vec2(100.0, 0.0));
    assert!((t.selected() / before - 1.5).abs() < 0.02);
    t.drag(A, A + vec2(100.0, 0.0));
    assert!((t.selected() / before - 1.0).abs() < 0.02);
}

#[test]
fn keep_only_a_part() {
    let mut t = Test::open();
    t.drag(A, B);
    let part = t.selected();
    t.click("keep only this");
    assert!((t.seconds() - part).abs() < 1e-3);
}

#[test]
fn shorter_pauses() {
    let mut t = Test::open();
    let all = t.seconds();
    t.click("shorten pauses");
    assert!(t.0.query_by_label_contains("4 pauses").is_some());
    t.click("apply to all");
    assert!((3.0..4.0).contains(&(all - t.seconds())));
    assert!(t.0.query_by_label("apply to all").is_none());
}

#[test]
fn every_tool_opens_and_works() {
    let mut t = Test::open();
    for name in ["clean voice", "loudness", "volume", "speed", "pitch", "tone"] {
        t.click(name);
        t.click("apply to all");
        assert!(t.app().doc.as_ref().unwrap().changed(), "{name} did nothing");
        t.key(Modifiers::COMMAND, Key::Z);
        assert!(!t.app().doc.as_ref().unwrap().changed(), "{name} was not undone");
    }
}

#[test]
fn escape_closes_one_thing_at_a_time() {
    let mut t = Test::open();
    t.drag(A, B);
    t.click("keys and gestures");
    assert!(t.0.query_by_label("move the cursor").is_some());
    t.key(Modifiers::NONE, Key::Escape);
    assert!(t.0.query_by_label("move the cursor").is_none());
    t.click("tone");
    assert!(t.0.query_by_label("treble").is_some());
    t.key(Modifiers::NONE, Key::Escape);
    assert!(t.0.query_by_label("treble").is_none());
    assert!(t.selected() > 0.0);
    t.key(Modifiers::NONE, Key::Escape);
    assert_eq!(t.selected(), 0.0);
}

#[test]
fn enter_does_the_main_thing() {
    let mut t = Test::open();
    t.click("tone");
    t.key(Modifiers::NONE, Key::Enter);
    assert!(t.app().doc.as_ref().unwrap().changed());
    assert!(t.0.query_by_label("treble").is_none());
    t.key(Modifiers::COMMAND, Key::S);
    assert!(t.0.query_by_label_contains("about").is_some());
    t.key(Modifiers::NONE, Key::Enter);
    assert!(t.0.query_by_label_contains("about").is_none());
}

#[test]
fn fits_a_small_window() {
    let mut t = Test::open();
    for size in [vec2(420.0, 420.0), vec2(700.0, 500.0), vec2(2400.0, 1300.0)] {
        t.0.set_size(size);
        t.wait();
        t.drag(pos2(100.0, 200.0), pos2(200.0, 200.0));
        assert!(t.selected() > 0.0, "{size}");
        t.click("save");
        t.key(Modifiers::NONE, Key::Escape);
    }
}

#[derive(Default)]
struct Stored(std::collections::HashMap<String, String>);

impl eframe::Storage for Stored {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }
    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }
    fn flush(&mut self) {}
}

#[test]
fn the_picked_colours_come_back() {
    let mut stored = Stored::default();
    let start = |stored: &Stored| {
        let mut t = Test::new();
        let ctx = t.0.ctx.clone();
        t.0.state_mut().as_mut().unwrap().restore(&ctx, Some(stored));
        t.wait();
        t
    };
    let mut t = start(&stored);
    let first = t.app().theme;
    t.click("light colours");
    let picked = t.app().theme;
    assert_ne!(first, picked);
    eframe::App::save(t.0.state_mut().as_mut().unwrap(), &mut stored);

    let mut t = start(&stored);
    assert_eq!(t.app().theme, picked);
    t.click("dark colours");
    eframe::App::save(t.0.state_mut().as_mut().unwrap(), &mut stored);
    assert_eq!(start(&stored).app().theme, first);
}

/// the colours are ours, whatever the computer is set to
#[test]
fn a_light_desktop_does_not_mix_with_dark_colours() {
    let mut t = Test::new();
    for system in [egui::Theme::Light, egui::Theme::Dark] {
        for _ in 0..3 {
            t.0.input_mut().system_theme = Some(system);
            t.0.step();
        }
        let want = t.app().theme;
        let v = t.0.ctx.global_style().visuals.clone();
        assert_eq!((v.dark_mode, v.override_text_color, v.window_fill), (want.dark, Some(want.text), want.panel), "{system:?}");
    }
}
