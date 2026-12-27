//! uses the app the way a person would

use egui::{Event, Key, Modifiers, PointerButton, Pos2, ViewportCommand, ViewportEvent, ViewportId, accesskit::Role, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use snick::{
    app::{App, To, Wanted},
    audio::Source,
    doc::Doc,
    encode, job,
    listen::Choice,
    platform::Input,
    tags::Tags,
    track::Track,
    words::{Part, Word, is_um},
};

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
        // its words take half of the window
        t.key(Modifiers::NONE, Key::W);
        t
    }

    fn app(&self) -> &App {
        self.0.state().as_ref().unwrap()
    }

    fn doc(&self) -> &Doc {
        self.app().doc.as_ref().unwrap()
    }

    fn change(&mut self, f: impl FnOnce(&mut App, &egui::Context)) {
        let ctx = self.0.ctx.clone();
        f(self.0.state_mut().as_mut().unwrap(), &ctx);
    }

    /// the way a dropped file comes in
    fn load(&mut self, name: &str, seconds: usize) {
        let t = Track::from_source(tone(seconds));
        let wav = encode::Format::Wav { bits: 16 };
        let bytes = job::wait(encode::encode(&job::Tick::quiet(), &t, 0..t.len(), wav, &Tags::default())).unwrap();
        self.change(|app, ctx| app.load(ctx, Input::Bytes(name.into(), bytes.into())));
        self.wait();
    }

    fn recorded(&mut self, seconds: usize) {
        self.change(|app, ctx| app.recorded(ctx, tone(seconds)));
        self.wait();
    }

    fn sees(&self, text: &str) -> bool {
        self.0.query_all_by_label_contains(text).next().is_some()
    }

    fn told(&self, c: ViewportCommand) -> bool {
        self.0.output().viewport_output.values().any(|v| v.commands.contains(&c))
    }

    /// clicks the cross of the window. says whether it went away.
    fn closes(&mut self) -> bool {
        self.0.input_mut().viewports.get_mut(&ViewportId::ROOT).unwrap().events.push(ViewportEvent::Close);
        self.0.step();
        !self.told(ViewportCommand::CancelClose)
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

fn tone(seconds: usize) -> Source {
    Source::new(8000, vec![(0..seconds * 8000).map(|i| (i as f32 * 0.2).sin() * 0.5).collect()])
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
    // nothing is left to shorten now
    t.click("shorten pauses");
    t.click("apply to all");
    assert!(t.sees("no pause was that long"));
    t.key(Modifiers::COMMAND, Key::Z);
    assert_eq!(t.seconds(), all);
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
fn what_was_picked_comes_back() {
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
    t.load("talk.wav", 3);
    t.key(Modifiers::NONE, Key::W);
    t.click("another language");
    t.click("more exact");
    eframe::App::save(t.0.state_mut().as_mut().unwrap(), &mut stored);
    let t = start(&stored);
    assert_eq!(t.app().theme, first);
    assert_eq!(t.app().text.choice, Choice { english: false, careful: true });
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

#[test]
fn a_recording_is_not_lost_by_accident() {
    let mut t = Test::new();
    t.load("a.wav", 5);
    t.recorded(60);
    let beside = pos2(100.0, 600.0);
    t.drag(beside, beside);
    t.key(Modifiers::NONE, Key::Escape);
    assert!(t.sees("where should it go?"));
    assert!(!t.closes());
    t.wait();
    t.click("keep editing");
    t.click("on its own");
    assert_eq!((t.seconds(), t.doc().changed()), (60.0, true));
    assert!(!t.closes());
}

#[test]
fn a_new_file_does_not_throw_changes_away() {
    let mut t = Test::new();
    t.load("a.wav", 5);
    t.drag(A, B);
    t.key(Modifiers::NONE, Key::Delete);
    let left = t.seconds();
    t.load("b.wav", 3);
    t.click("on its own");
    assert!(t.sees("close without saving?"));
    t.click("keep editing");
    assert_eq!((t.doc().name.as_str(), t.seconds()), ("a.wav", left));
    t.click("on its own");
    t.click("close anyway");
    assert_eq!((t.doc().name.as_str(), t.seconds()), ("b.wav", 3.0));
    assert!(t.closes());
}

#[test]
fn files_can_be_added_one_after_another() {
    let mut t = Test::new();
    t.load("a.wav", 5);
    for (more, all) in [(60, 65.0), (7, 72.0)] {
        t.load("more.wav", more);
        t.key(Modifiers::NONE, Key::Enter);
        assert_eq!(t.seconds(), all);
    }
}

#[test]
fn letters_go_into_the_name_and_not_into_the_sound() {
    let mut t = Test::open();
    t.drag(A, B);
    t.key(Modifiers::COMMAND, Key::S);
    t.0.event(Event::Text("k".into()));
    t.key(Modifiers::NONE, Key::K);
    t.click("wav");
    t.key(Modifiers::NONE, Key::M);
    t.key(Modifiers::NONE, Key::Escape);
    t.click("keys and gestures");
    t.key(Modifiers::NONE, Key::K);
    assert!(!t.doc().changed());
    t.key(Modifiers::NONE, Key::Escape);
    // the tab key may not get in the way of the shortcuts
    t.key(Modifiers::NONE, Key::Delete);
    t.key(Modifiers::NONE, Key::Tab);
    assert!(t.doc().changed());
    t.key(Modifiers::COMMAND, Key::Z);
    assert!(!t.doc().changed());
}

#[test]
fn a_low_window_works_too() {
    let mut t = Test::open();
    for high in [400.0, 360.0, 300.0, 280.0, 260.0, 230.0, 200.0, 120.0, 50.0] {
        t.0.set_size(vec2(844.0, high));
        t.wait();
        t.key(Modifiers::NONE, Key::S);
        t.key(Modifiers::NONE, Key::S);
    }
}

#[test]
fn the_picture_follows_the_cursor() {
    let mut t = Test::new();
    let film = include_bytes!("odd/numbers.mp4");
    t.change(|app, ctx| app.load(ctx, Input::Bytes("numbers.mp4".into(), film[..].into())));
    t.wait();
    // waits until the picture shows a frame, there are 30 in a second
    let shows = |t: &mut Test, frame: f64| {
        for _ in 0..3000 {
            t.0.step();
            if t.app().screen.as_ref().unwrap().shown() == Some(frame as usize) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        false
    };
    assert!(shows(&mut t, 0.0));
    let click = |t: &mut Test, x: f32| {
        t.drag(pos2(x, 500.0), pos2(x, 500.0));
        t.doc().cursor as f64 / t.doc().track.rate as f64
    };
    for x in [1000.0, 200.0, 640.0] {
        let at = click(&mut t, x);
        assert!(at > 0.5 && shows(&mut t, at * 30.0), "{at}");
    }
    // while selecting it shows the end that moves, then the start
    t.drag(pos2(300.0, 500.0), pos2(500.0, 500.0));
    let r = t.doc().sel.clone().unwrap();
    let rate = t.doc().track.rate as f64;
    assert!(shows(&mut t, r.start as f64 / rate * 30.0));
    t.key(Modifiers::NONE, Key::Delete);
    let at = click(&mut t, 800.0);
    assert!(at * rate > r.start as f64 && shows(&mut t, (at + r.len() as f64 / rate) * 30.0));
    // a file without a picture takes its place
    t.load("a.wav", 2);
    t.click("on its own");
    t.click("close anyway");
    assert!(t.app().screen.is_none());
}

#[test]
fn a_video_is_cut_along_with_its_sound() {
    let folder = std::env::temp_dir().join(format!("snick-cut-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("film.mp4");
    std::fs::write(&path, include_bytes!("odd/film.mp4")).unwrap();
    let mut t = Test::new();
    t.change(|app, ctx| app.load(ctx, Input::Path(path.clone())));
    t.wait();
    t.key(Modifiers::COMMAND, Key::S);
    assert!(t.sees("the picture stays exactly as it is"));
    t.key(Modifiers::NONE, Key::Escape);
    t.drag(pos2(300.0, 500.0), pos2(400.0, 500.0));
    t.key(Modifiers::NONE, Key::M);
    t.key(Modifiers::COMMAND, Key::S);
    assert!(t.sees("the picture stays exactly as it is"));
    t.0.get_by_label_contains("only the selection").click();
    t.wait();
    assert!(t.sees("the picture is cut without encoding it again"));
    t.key(Modifiers::NONE, Key::Escape);
    t.key(Modifiers::NONE, Key::Delete);
    t.key(Modifiers::COMMAND, Key::S);
    assert!(t.sees("the picture is cut without encoding it again"));
    t.click("m4a");
    assert!(!t.sees("the picture"));
    t.key(Modifiers::NONE, Key::Escape);

    let save = |t: &mut Test, path: &std::path::Path| {
        let (track, film) = (t.doc().track.clone(), t.doc().film.clone().unwrap());
        let what = Wanted { part: 0..track.len(), track, to: To::Film(film) };
        t.change(|app, ctx| app.write(ctx, path.into(), what));
        t.wait();
    };
    save(&mut t, &path);
    assert!(t.sees("pick another name"));
    assert_eq!(std::fs::read(&path).unwrap(), include_bytes!("odd/film.mp4"));
    save(&mut t, &folder.join("film cut.mp4"));
    assert!(t.sees("saved film cut.mp4"));
    let (len, seconds) = (t.doc().track.len(), t.doc().track.seconds());
    t.change(|app, ctx| app.load(ctx, Input::Path(folder.join("film cut.mp4"))));
    t.wait();
    t.click("on its own");
    assert_eq!(t.doc().track.len(), len);
    assert!(seconds < 2.9);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn buttons_never_cover_each_other() {
    let mut t = Test::open();
    for wide in [320.0, 349.0, 351.0, 360.0, 390.0, 480.0, 560.0, 700.0, 844.0, 1180.0] {
        t.0.set_size(vec2(wide, 640.0));
        t.wait();
        t.drag(pos2(100.0, 200.0), pos2(150.0, 200.0));
        let all: Vec<_> = t.0.query_all_by_role(Role::Button).map(|b| (b.accesskit_node().label(), b.rect())).collect();
        assert!(all.len() > 15);
        for (i, (a, r)) in all.iter().enumerate() {
            for (b, q) in &all[i + 1..] {
                assert!(!r.shrink(1.0).intersects(q.shrink(1.0)), "{wide}: {a:?} and {b:?}");
            }
        }
        assert!(t.0.get_by_label("undo").rect().left() >= 0.0, "{wide}: undo is cut off");
        let time = t.0.get_by_label_contains("0:0").rect();
        assert!(all.iter().all(|(_, r)| !r.shrink(1.0).intersects(time)), "{wide}: the time");
    }
}

#[test]
fn closing_waits_for_a_file_that_is_being_saved() {
    let folder = std::env::temp_dir().join(format!("snick-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("a.mp3");
    std::fs::write(&path, "old").unwrap();
    let mut t = Test::new();
    t.load("a.wav", 60);
    let track = t.doc().track.clone();
    let what = Wanted { part: 0..track.len(), track, to: To::Sound(encode::Format::Mp3 { kbps: 192 }, Default::default()) };
    t.change(|app, ctx| app.write(ctx, path.clone(), what));
    assert!(!t.closes());
    let mut closed = false;
    while t.app().busy() || !closed {
        t.0.step();
        closed |= t.told(ViewportCommand::Close);
    }
    assert!(std::fs::read(&path).unwrap().len() > 1_000_000);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    std::fs::remove_dir_all(&folder).unwrap();
}

/// as if it had been written down already
fn with_words(t: &mut Test, text: &str) {
    t.change(|app, _| {
        let d = app.doc.as_mut().unwrap();
        let film = d.track.scenes(0..1)[0].1.unwrap().film;
        let word = |i: usize, w: &str| Word { text: format!(" {w}"), um: is_um(w, true), film, from: i as f64 + 0.2, to: i as f64 + 0.9 };
        let words = text.split(' ').enumerate().map(|(i, w)| word(i, w)).collect();
        d.script.add(Part { film, from: 0.0, to: 8.0, words });
        d.script_version += 1;
    });
    t.0.run_steps(2);
}

#[test]
fn questions_fit_into_small_windows() {
    for (x, y) in [(1180.0, 720.0), (1000.0, 525.0), (760.0, 560.0), (560.0, 560.0), (390.0, 700.0)] {
        let mut t = Test::new();
        t.0.set_size(vec2(x, y));
        t.load("talk.wav", 8);
        t.key(Modifiers::NONE, Key::W);
        t.0.run_steps(30);
        let start = t.0.get_by_label("write it down").rect();
        let play = t.0.get_by_label("play").rect();
        assert!(start.top() > 100.0 && start.bottom() < play.top() - 50.0, "{x} {y}: {start:?} {play:?}");
    }
}

#[test]
fn words_can_be_cut_like_text() {
    let mut t = Test::new();
    t.load("talk.wav", 8);
    t.key(Modifiers::NONE, Key::W);
    assert!(t.sees("write it down"));
    with_words(&mut t, "one two three. four five six. seven eight");
    assert!(t.sees("one two three. four five six. seven eight"));
    let text = t.0.query_all_by_label_contains("one two three.").next().unwrap().rect();
    // the second word, then up to the fourth
    let at = |t: &Test, i: usize| text.min + t.app().text.place(i).center().to_vec2();
    let (two, four) = (at(&t, 1), at(&t, 3));
    t.0.hover_at(two);
    t.0.step();
    for pressed in [true, false] {
        t.0.event(Event::PointerButton { pos: two, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        t.0.step();
    }
    t.0.run_steps(2);
    assert_eq!((t.doc().cursor as f64 / t.doc().track.rate as f64 * 10.0).round(), 12.0);
    t.drag(two, four);
    assert!(t.selected() > 2.7 && t.selected() < 3.3, "{}", t.selected());
    t.click("cut these words out");
    assert!(t.sees("one five six. seven eight"));
    assert!((t.seconds() - 5.0).abs() < 0.3, "{}", t.seconds());
    t.key(Modifiers::COMMAND, Key::Z);
    assert!(t.sees("one two three. four five six. seven eight"));
    // three clicks take a sentence
    let five = at(&t, 4);
    for _ in 0..3 {
        for pressed in [true, false] {
            t.0.event(Event::PointerButton { pos: five, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            t.0.step();
        }
    }
    t.0.run_steps(2);
    t.key(Modifiers::NONE, Key::Delete);
    assert!(t.sees("one two three. seven eight"));
}

#[test]
fn samples_know_their_words() {
    let mut t = Test::open();
    t.key(Modifiers::NONE, Key::W);
    assert!(t.sees("one small step for man. One giant leap") && !t.sees("write it down"));
    // the text has the words where they are heard
    let text = t.0.query_all_by_label_contains("step off the LM").next().unwrap().rect();
    let at = |t: &Test, i: usize| text.min + t.app().text.place(i).center().to_vec2();
    let (one, mankind) = (at(&t, 13), at(&t, 17));
    t.drag(one, mankind);
    // with the pause after them
    assert!((t.selected() - 3.52).abs() < 0.01, "{}", t.selected());
    t.key(Modifiers::NONE, Key::Delete);
    assert!(t.sees("one small step for man.") && !t.sees("mankind"));
    t.key(Modifiers::COMMAND, Key::Z);
    // the next file has none, and nobody asked for them
    t.load("talk.wav", 8);
    t.click("on its own");
    assert!(t.sees("talk.wav") && !t.sees("one small step") && !t.sees("write it down"));

    let mut t = Test::new();
    t.click("try it with a video");
    let before = t.seconds();
    assert!(t.sees("in my left hand, I have a feather") && t.doc().film.is_some());
    t.click("cut out 5 ums");
    assert!(before - t.seconds() > 1.0 && t.sees("one of the reasons we got here today"));
}

#[test]
fn one_click_cuts_out_every_um() {
    let mut t = Test::new();
    t.load("talk.wav", 8);
    t.key(Modifiers::NONE, Key::W);
    with_words(&mut t, "So, um, this works. Uh, um, very well.");
    t.click("cut out 3 ums");
    assert!(t.sees("So this works. Very well."));
    assert!((t.seconds() - 5.0).abs() < 0.4, "{}", t.seconds());
    t.key(Modifiers::COMMAND, Key::Z);
    assert!(t.sees("cut out 3 ums") && t.seconds() == 8.0);
}
