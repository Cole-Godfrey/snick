//! the window

use crate::{
    audio::Source,
    cut::Part,
    decode,
    doc::Doc,
    effects::{self, Done, Effect},
    encode::{self, Format},
    icons,
    job::{Fail, Job, Tick},
    listen::{self, Choice, Listener, News},
    movie::{Bit, Film},
    platform::{self, Input},
    player::Player,
    record::Recorder,
    screen::Screen,
    tags::Tags,
    text::{Hit, Text},
    theme::{self, Theme},
    track::{self, Track},
    wave::{self, Cache, Look, Spectrum, View},
    widgets::{self as w, clock, font, hint, mono, span},
    words::{self, Style},
};
use egui::{
    Align2, Area, Color32, CornerRadius, CursorIcon, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Order, Panel, PointerButton,
    Popup, PopupCloseBehavior, Pos2, Rect, RectAlign, RichText, Sense, Stroke, StrokeKind, Ui, pos2, text::CCursorRange, vec2,
};
use std::{
    future::Future,
    ops::Range,
    sync::{Arc, mpsc},
};

const SAMPLE: &[u8] = include_bytes!("../assets/moon.opus");
const HOME: &str = "https://github.com/Cole-Godfrey/snick";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Open,
    Save,
    Record,
    Play,
    Start,
    Loop,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    Keep,
    SelectAll,
    Clear,
    ZoomIn,
    ZoomOut,
    ZoomAll,
    ZoomSelection,
    Spectrum,
    Words,
    /// cuts all of them out
    Ums,
    Theme,
    Help,
    Do(Effect),
}

const CMD: Modifiers = Modifiers::COMMAND;
const SHIFT: Modifiers = Modifiers::SHIFT;
const NONE: Modifiers = Modifiers::NONE;

/// cut, copy and paste are missing because the system reports those itself
const KEYS: &[(Modifiers, Key, Act)] = &[
    (CMD.plus(SHIFT), Key::Z, Act::Redo),
    (CMD, Key::Y, Act::Redo),
    (CMD, Key::Z, Act::Undo),
    (CMD, Key::O, Act::Open),
    (CMD, Key::S, Act::Save),
    (CMD, Key::A, Act::SelectAll),
    (NONE, Key::Space, Act::Play),
    (NONE, Key::Home, Act::Start),
    (NONE, Key::Delete, Act::Delete),
    (NONE, Key::Backspace, Act::Delete),
    (NONE, Key::K, Act::Keep),
    (NONE, Key::L, Act::Loop),
    (NONE, Key::R, Act::Record),
    (NONE, Key::S, Act::Spectrum),
    (NONE, Key::W, Act::Words),
    (NONE, Key::Escape, Act::Clear),
    (NONE, Key::Plus, Act::ZoomIn),
    (NONE, Key::Equals, Act::ZoomIn),
    (NONE, Key::Minus, Act::ZoomOut),
    (NONE, Key::Num0, Act::ZoomAll),
    (NONE, Key::Z, Act::ZoomSelection),
    (NONE, Key::I, Act::Do(Effect::FadeIn)),
    (NONE, Key::O, Act::Do(Effect::FadeOut)),
    (NONE, Key::M, Act::Do(Effect::Silence)),
    (NONE, Key::Questionmark, Act::Help),
    (SHIFT, Key::Slash, Act::Help),
];

enum Msg {
    Opened(New),
    /// a clip that now fits the track, and the range it replaces
    Fits(Track, Range<usize>),
    Changed(Effect, Done),
    Preview(Track, Range<usize>),
    #[cfg(not(target_arch = "wasm32"))]
    Picked(std::path::PathBuf),
    #[cfg(not(target_arch = "wasm32"))]
    SaveTo(std::path::PathBuf, Wanted),
    Saved(String, Option<Track>),
}

/// what to save
pub struct Wanted {
    pub track: Track,
    pub part: Range<usize>,
    pub to: To,
}

#[derive(Clone)]
pub enum To {
    Sound(Format, Arc<Tags>),
    Film(Arc<Film>),
    Text(Style, String),
}

impl To {
    fn ending(&self) -> &'static str {
        match self {
            To::Sound(f, _) => f.ending(),
            To::Film(f) => f.ending,
            To::Text(s, _) => s.ending(),
        }
    }

    /// the old file that a part of the new one comes from
    fn from(&self) -> Option<&Input> {
        if let To::Film(f) = self { Some(f.input()) } else { None }
    }
}

impl Wanted {
    async fn bits(&self, tick: &Tick) -> Result<Vec<Bit>, Fail> {
        match &self.to {
            To::Sound(f, tags) => Ok(vec![Bit::New(encode::encode(tick, &self.track, self.part.clone(), *f, tags).await?)]),
            To::Film(f) => f.with_sound(tick, &self.track.slice(self.part.clone())).await,
            To::Text(_, text) => Ok(vec![Bit::New(text.clone().into())]),
        }
    }

    /// the track, unless only a part of it was saved
    fn whole(self) -> Option<Track> {
        let all = self.part == (0..self.track.len()) && !matches!(self.to, To::Text(..));
        all.then_some(self.track)
    }
}

/// a dialog of the system
#[cfg(not(target_arch = "wasm32"))]
enum Dialog {
    Open,
    Save(String, Wanted),
}

/// a second file or a recording, until someone says where it should go
struct New {
    name: String,
    track: Track,
    film: Option<Arc<Film>>,
    /// something to know about it
    note: &'static str,
    /// what is said in it, for the samples
    known: &'static str,
    recorded: bool,
}

/// what somebody wants to do although not everything is saved
#[derive(Clone, Copy, PartialEq)]
enum Leave {
    /// show only the file that waits in `ask`
    File,
    #[cfg(not(target_arch = "wasm32"))]
    Window,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Clean,
    Pauses,
    Loudness,
    Volume,
    Speed,
    Pitch,
    Tone,
}

#[derive(Clone, Copy, PartialEq)]
enum Loud {
    Podcast,
    Music,
    Tv,
    Peak,
}

/// how each tool was last set
#[derive(Clone, Copy)]
struct Set {
    clean: f32,
    keep: f32,
    loud: Loud,
    db: f32,
    times: f32,
    keep_pitch: bool,
    steps: f32,
    low_cut: bool,
    bass: f32,
    voice: f32,
    treble: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// back into the video
    Film,
    Mp3,
    M4a,
    Wav,
    Flac,
    Opus,
    /// what is said
    Text,
}

struct Export {
    open: bool,
    /// it just opened, so the name should be ready for typing
    fresh: bool,
    name: String,
    kind: Kind,
    kbps: u32,
    bits: u32,
    style: Style,
    only_sel: bool,
}

pub struct App {
    pub doc: Option<Doc>,
    pub theme: Theme,
    /// the theme of the desktop, on systems where there is one
    desktop: Option<(Theme, mpsc::Receiver<Theme>)>,
    follow: bool,
    player: Player,
    /// playing something other than the track itself
    preview: bool,
    looped: bool,
    rec: Option<Recorder>,
    pub screen: Option<Screen>,
    picture_width: f32,
    pub text: Text,
    /// they came up by themselves with a sample, so they go with it too
    lent: bool,
    /// writes the words down
    listener: Option<Listener>,
    job: Option<Job<Msg>>,
    /// the job writes a file
    saving: bool,
    picks: (mpsc::Sender<Input>, mpsc::Receiver<Input>),
    clip: Option<Track>,
    ask: Option<New>,
    leave: Option<Leave>,
    /// a short message, whether it is bad news, and when it was first shown
    toast: Option<(String, bool, Option<f64>)>,
    help: bool,
    tool: Option<Tool>,
    set: Set,
    export: Export,
    anchor: Option<usize>,
    /// what was selected before that, and where the cursor was
    before: (Option<Range<usize>>, usize),
    spectrum: bool,
    /// of the waveform on screen, and where it begins
    width: f32,
    top: f32,
    pics: (Cache, Cache, Spectrum),
    /// when the first screen came up
    born: Option<f64>,
    /// pauses that would go, for the version and setting they were found with
    cuts: (u64, u32, Option<Range<usize>>, Vec<Range<usize>>),
    /// the dialog that should come up, and the one that is up
    #[cfg(not(target_arch = "wasm32"))]
    dialog: (Option<Dialog>, Option<Job<Msg>>),
    #[cfg(not(target_arch = "wasm32"))]
    may_close: bool,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        ctx.set_fonts(theme::fonts());
        let desktop = Theme::omarchy().map(|t| (t, t.follow(ctx.clone())));
        let theme = desktop.as_ref().map_or(theme::DARK, |d| d.0);
        theme.apply(ctx);
        App {
            doc: None,
            theme,
            follow: desktop.is_some(),
            desktop,
            player: Player::default(),
            preview: false,
            looped: false,
            rec: None,
            screen: None,
            picture_width: 640.0,
            text: Text::default(),
            lent: false,
            listener: None,
            job: None,
            saving: false,
            picks: mpsc::channel(),
            clip: None,
            ask: None,
            leave: None,
            toast: None,
            help: false,
            tool: None,
            set: Set {
                clean: 1.0,
                keep: 0.4,
                loud: Loud::Podcast,
                db: 3.0,
                times: 1.25,
                keep_pitch: true,
                steps: 2.0,
                low_cut: true,
                bass: 0.0,
                voice: 0.0,
                treble: 0.0,
            },
            export: Export {
                open: false,
                fresh: false,
                name: String::new(),
                kind: Kind::Mp3,
                kbps: 192,
                bits: 16,
                style: Style::Srt,
                only_sel: false,
            },
            anchor: None,
            before: (None, 0),
            spectrum: false,
            width: 1000.0,
            top: 0.0,
            pics: Default::default(),
            born: None,
            cuts: (0, 0, None, vec![]),
            #[cfg(not(target_arch = "wasm32"))]
            dialog: (None, None),
            #[cfg(not(target_arch = "wasm32"))]
            may_close: false,
        }
    }

    /// brings back the colours that were picked last time
    pub fn restore(&mut self, ctx: &egui::Context, storage: Option<&dyn eframe::Storage>) {
        if let Some(model) = storage.and_then(|s| s.get_string("model")) {
            let all = [true, false].map(|english| [true, false].map(|careful| Choice { english, careful }));
            self.text.choice = all.into_iter().flatten().find(|c| c.name() == model).unwrap_or(self.text.choice);
        }
        self.theme = match storage.and_then(|s| s.get_string("colours")).as_deref() {
            Some("dark") => theme::DARK,
            Some("light") => theme::LIGHT,
            _ => return,
        };
        self.follow = false;
        self.theme.apply(ctx);
    }

    pub fn load(&mut self, ctx: &egui::Context, input: Input) {
        self.load_known(ctx, input, "");
    }

    /// the samples come with their words, so everybody can try to cut with those right away
    fn load_known(&mut self, ctx: &egui::Context, mut input: Input, known: &'static str) {
        let name = input.name();
        self.start(ctx, format!("opening {name}"), move |tick| async move {
            let (data, movie, tick) = input.open(tick).await?;
            let (track, movie, picture) = decode::open(&tick, data, movie, &name).await?;
            let film = movie.and_then(|m| Film::new(input, m, track.len())).map(Arc::new);
            let track = film.as_ref().map_or_else(|| track.marked(track::film()), |f| f.marked(&track));
            let note = match &film {
                None if picture => "i can only take the sound from this video",
                Some(f) if f.no_sound(&track) => "this video has no sound, but you can cut it",
                _ => "",
            };
            Ok(Msg::Opened(New { name, track, film, note, known, recorded: false }))
        });
    }

    pub fn load_sample(&mut self, ctx: &egui::Context) {
        self.load_known(ctx, Input::Bytes("one small step.opus".into(), SAMPLE.into()), include_str!("../assets/moon.txt"));
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start<F, Fut>(&mut self, ctx: &egui::Context, name: String, work: F)
    where
        F: FnOnce(Tick) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Msg, Fail>> + 'static,
    {
        if self.job.is_none() {
            self.job = Some(Job::start(ctx, name, work));
            self.saving = false;
        }
    }

    fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.toast = Some((text.into(), bad, None));
    }

    fn receive(&mut self, ctx: &egui::Context) {
        if let Some(l) = &mut self.listener {
            let done = l.job.poll();
            for n in l.news.try_iter() {
                match (n, &mut self.doc) {
                    (News::Ready, _) => l.ready = true,
                    (News::Heard(parts), Some(d)) => {
                        parts.into_iter().for_each(|p| d.script.add(p));
                        d.script_version += 1;
                    }
                    _ => {}
                }
            }
            if let Some(end) = done {
                self.listener = None;
                match end {
                    Err(Fail::Because(why)) => self.say(why, true),
                    Ok(()) if self.doc.as_ref().is_some_and(|d| d.script.is_empty()) => self.say("i heard no words in this", false),
                    _ => {}
                }
            }
        }
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            self.finish(ctx, result);
        }
        if self.job.is_some() || self.ask.is_some() || self.rec.is_some() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(answer) = self.dialog.1.as_ref().and_then(Job::poll) {
            self.dialog.1 = None;
            return self.finish(ctx, answer);
        }
        if let Ok(input) = self.picks.1.try_recv() {
            self.load(ctx, input);
        }
    }

    fn finish(&mut self, ctx: &egui::Context, result: Result<Msg, Fail>) {
        match result {
            Err(Fail::Stopped) => {}
            Err(Fail::Because(why)) => self.say(why, true),
            Ok(Msg::Opened(new)) => self.arrive(ctx, new),
            Ok(Msg::Fits(clip, r)) => {
                if let Some(d) = &mut self.doc {
                    let at = r.start;
                    let t = d.track.replace(r, &clip);
                    d.edit("paste", t, Some(at..at + clip.len()), at);
                    self.stop();
                }
            }
            Ok(Msg::Changed(e, done)) => {
                if let Some(d) = &mut self.doc {
                    let gone = d.track.seconds() - done.track.seconds();
                    let pauses = matches!(e, Effect::Pauses { .. });
                    if pauses && gone < 0.005 {
                        return self.say("no pause was that long", false);
                    }
                    let sel = d.sel.is_some().then(|| done.changed.clone());
                    let cursor = if sel.is_some() { done.changed.start } else { d.cursor };
                    d.edit(e.name(), done.track, sel, cursor);
                    if pauses {
                        self.say(format!("{} shorter", span(gone)), false);
                    } else if let Some(n) = done.note {
                        self.say(n, false);
                    }
                    self.stop();
                }
            }
            Ok(Msg::Preview(t, r)) => {
                if let Err(e) = self.player.play(&t, r.start, r, false) {
                    self.say(e, true);
                }
                self.preview = true;
            }
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Msg::Picked(path)) => self.load(ctx, Input::Path(path)),
            #[cfg(not(target_arch = "wasm32"))]
            Ok(Msg::SaveTo(path, what)) => self.write(ctx, path, what),
            Ok(Msg::Saved(name, t)) => {
                if let (Some(d), Some(t)) = (&mut self.doc, t) {
                    d.mark_saved(t);
                }
                self.say(format!("saved {name}"), false);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn write(&mut self, ctx: &egui::Context, path: std::path::PathBuf, what: Wanted) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let (To::Film(f), Some(Input::Path(old))) = (&what.to, what.to.from()) {
            let same =
                |a: &std::path::Path, b: &std::path::Path| a == b || a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b));
            if same(old, &path) && f.parts(&what.track.slice(what.part.clone())).is_some() {
                return self.say("that is the video you opened, and what you cut out would be lost. please pick another name.", true);
            }
        }
        self.start(ctx, format!("saving {name}"), move |tick| async move {
            let bits = what.bits(&tick).await?;
            platform::write(&path, what.to.from(), &bits).map_err(|e| Fail::because(format!("could not save: {e}")))?;
            Ok(Msg::Saved(name, what.whole()))
        });
        self.saving = true;
    }

    fn arrive(&mut self, ctx: &egui::Context, new: New) {
        match &self.doc {
            Some(d) if !d.track.is_empty() => self.ask = Some(new),
            _ => self.show_new(ctx, new),
        }
    }

    fn show_new(&mut self, ctx: &egui::Context, New { name, track, film, note, known, recorded }: New) {
        self.stop();
        self.listener = None;
        self.text.open = !known.is_empty() || self.text.open && !self.lent;
        self.lent = !known.is_empty();
        if !note.is_empty() {
            self.say(note, false);
        }
        self.screen = film.as_ref().and_then(|f| Screen::new(ctx, f));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} - snick")));
        self.export.name.clear();
        self.export.kind = match name.to_lowercase().rsplit('.').next().unwrap_or("") {
            "wav" | "aif" | "aiff" => Kind::Wav,
            "flac" => Kind::Flac,
            "opus" => Kind::Opus,
            "m4a" | "m4b" | "aac" => Kind::M4a,
            _ if film.is_some() => Kind::Film,
            _ => Kind::Mp3,
        };
        if recorded {
            // so that it counts as unsaved
            let mut d = Doc::new(name, Track::silence(track.rate, track.channels, 0));
            d.edit("record", track, None, 0);
            self.doc = Some(d);
        } else {
            let mut d = Doc::new(name, track);
            d.film = film;
            listen::known(&d.track, known).into_iter().for_each(|p| d.script.add(p));
            self.doc = Some(d);
        }
    }

    fn stop(&mut self) {
        self.player.stop();
        self.preview = false;
    }

    fn play_from(&mut self, at: usize) {
        let Some(d) = &self.doc else { return };
        let len = d.track.len();
        let range = match &d.sel {
            Some(r) if r.contains(&at) => r.clone(),
            _ => 0..len,
        };
        let at = if at + 1 >= range.end { range.start } else { at };
        // without a loop the range only sets where to stop
        let range = if self.looped { range } else { at..range.end };
        self.preview = false;
        if let Err(e) = self.player.play(&d.track, at, range, self.looped) {
            self.say(e, true);
        }
    }

    pub fn act(&mut self, ctx: &egui::Context, a: Act) {
        // nobody can see the track while recording, so nothing may change it
        if self.rec.is_some() && !matches!(a, Act::Record | Act::Play | Act::Help | Act::Theme | Act::Clear) {
            return;
        }
        match a {
            #[cfg(not(target_arch = "wasm32"))]
            Act::Open => return self.dialog.0 = Some(Dialog::Open),
            #[cfg(target_arch = "wasm32")]
            Act::Open => return platform::pick(ctx, self.picks.0.clone()),
            Act::Help => return self.help = !self.help,
            Act::Theme => {
                self.follow = !self.follow && self.desktop.is_some();
                self.theme = match &self.desktop {
                    Some((t, _)) if self.follow => *t,
                    _ if self.theme.dark => theme::LIGHT,
                    _ => theme::DARK,
                };
                return self.theme.apply(ctx);
            }
            Act::Record => return self.record(ctx),
            Act::Play if self.rec.is_some() => return self.record(ctx),
            // escape closes whatever is on top first
            Act::Clear if self.job.is_some() => return self.job = None,
            Act::Clear if self.help => return self.help = false,
            Act::Clear if self.export.open => return self.export.open = false,
            Act::Clear if self.tool.is_some() => return self.tool = None,
            _ => {}
        }
        let Some(d) = &mut self.doc else { return };
        let free = self.job.is_none();
        match a {
            Act::Play => match self.player.position() {
                Some(p) if !self.preview => {
                    if d.sel.is_none() {
                        d.cursor = p as usize;
                    }
                    self.stop();
                }
                Some(_) => self.stop(),
                None => {
                    let at = d.sel.as_ref().map_or(d.cursor, |s| s.start);
                    self.play_from(at);
                }
            },
            Act::Start => {
                d.cursor = 0;
                d.sel = None;
                if let Some(v) = &mut d.view {
                    v.start = 0.0;
                }
                if self.player.position().is_some() {
                    self.play_from(0);
                }
            }
            Act::Loop => {
                self.looped = !self.looped;
                if let Some(p) = self.player.position().filter(|_| !self.preview) {
                    self.play_from(p as usize);
                }
            }
            Act::Save => {
                // a video that was cut should not end up in place of the whole one
                let cut = d.film.as_ref().is_some_and(|f| f.parts(&d.track).is_some());
                let names = [d.stem().to_string(), format!("{} cut", d.stem())];
                if self.export.name.is_empty() || names.contains(&self.export.name) {
                    self.export.name = names[cut as usize].clone();
                }
                self.export.only_sel = false;
                (self.export.open, self.export.fresh) = (true, true);
            }
            Act::SelectAll => d.select(0, d.track.len()),
            Act::Clear => d.sel = None,
            Act::Undo if free => {
                if let Some(what) = d.undo() {
                    self.stop();
                    self.say(format!("undid {what}"), false);
                }
            }
            Act::Redo if free => {
                if let Some(what) = d.redo() {
                    self.stop();
                    self.say(format!("did {what} again"), false);
                }
            }
            Act::Copy | Act::Cut => {
                let Some(r) = d.sel.clone() else { return };
                let clip = d.track.slice(r.clone());
                // the text is what other programs get, and it makes the system report pasting
                ctx.copy_text(format!("{} of sound", span(clip.seconds())));
                self.clip = Some(clip);
                if a == Act::Cut && free {
                    d.edit("cut", d.track.remove(r.clone()), None, r.start);
                    self.stop();
                }
            }
            Act::Paste if free => {
                if let Some(clip) = self.clip.clone() {
                    let at = d.sel.clone().unwrap_or(d.cursor..d.cursor);
                    self.insert(ctx, clip, at);
                }
            }
            Act::Delete if free => {
                let Some(r) = d.sel.clone() else { return };
                d.edit("delete", d.track.remove(r.clone()), None, r.start);
                self.stop();
            }
            Act::Ums if free => {
                let cuts = words::ums(&d.script.on(&d.track), d.track.len());
                let gone = |to: usize| cuts.iter().map(|c| c.end.min(to).saturating_sub(c.start)).sum::<usize>();
                let (before, cursor) = (d.track.seconds(), d.cursor - gone(d.cursor));
                d.edit("cut out the ums", d.track.remove_all(&cuts), None, cursor);
                let gone = before - d.track.seconds();
                self.say(format!("{} shorter", span(gone)), false);
                self.stop();
            }
            Act::Keep if free => {
                let Some(r) = d.sel.clone() else { return };
                d.edit("keep only this", d.track.slice(r), None, 0);
                d.view = None;
                self.stop();
            }
            Act::Do(e) if free => {
                // fading a whole file by accident is never what someone wants
                if matches!(e, Effect::FadeIn | Effect::FadeOut | Effect::Silence) && d.sel.is_none() {
                    return self.say("select the part first", false);
                }
                self.apply(ctx, e, false);
            }
            Act::ZoomIn | Act::ZoomOut | Act::ZoomAll | Act::ZoomSelection => self.zoom(ctx, a),
            Act::Spectrum => self.spectrum = !self.spectrum,
            Act::Words => self.text.open = !self.text.open,
            _ => {}
        }
    }

    fn zoom(&mut self, ctx: &egui::Context, a: Act) {
        let width = self.width;
        let playing = self.player.position().filter(|_| !self.preview);
        let Some(d) = &mut self.doc else { return };
        let now = d.view.unwrap_or_else(|| View::fit(0..d.track.len(), width));
        let mut to = now;
        match a {
            Act::ZoomAll => to = View::fit(0..d.track.len(), width),
            Act::ZoomSelection => {
                let Some(r) = d.sel.clone() else { return };
                to = View::fit(r, width);
                to.zoom(1.12, width / 2.0);
            }
            _ => {
                let spot = playing.or(d.sel.as_ref().map(|s| (s.start + s.end) as f64 / 2.0)).unwrap_or(d.cursor as f64);
                let x = (spot - now.start) / now.scale;
                let x = if (0.0..width as f64).contains(&x) { x as f32 } else { width / 2.0 };
                to.zoom(if a == Act::ZoomIn { 0.5 } else { 2.0 }, x);
            }
        }
        to.keep_inside(d.track.len(), width);
        d.flight = Some((now, to, ctx.input(|i| i.time)));
        ctx.request_repaint();
    }

    fn apply(&mut self, ctx: &egui::Context, e: Effect, listen: bool) {
        let Some(d) = &self.doc else { return };
        let (t, mut r) = (d.track.clone(), d.target());
        if listen {
            let from = if d.sel.is_some() { r.start } else { d.cursor };
            let from = if from + t.rate as usize > r.end { r.start } else { from };
            r = from..r.end.min(from + t.rate as usize * 10);
        }
        if r.is_empty() {
            return;
        }
        self.stop();
        self.start(ctx, e.name().into(), move |tick| async move {
            let done = effects::apply(&tick, &t, r, e).await?;
            Ok(if listen { Msg::Preview(done.track, done.changed) } else { Msg::Changed(e, done) })
        });
    }

    fn insert(&mut self, ctx: &egui::Context, clip: Track, at: Range<usize>) {
        let Some(d) = &self.doc else { return };
        let (rate, channels) = (d.track.rate, d.track.channels);
        self.start(ctx, "pasting".into(), move |tick| async move { Ok(Msg::Fits(effects::fit(&tick, clip, rate, channels).await?, at)) });
    }

    fn record(&mut self, ctx: &egui::Context) {
        let Some(r) = self.rec.take() else {
            // whatever is running would end up in the wrong place
            if self.job.is_none() {
                self.stop();
                match Recorder::start() {
                    Ok(r) => (self.rec, self.tool, self.export.open) = (Some(r), None, false),
                    Err(e) => self.say(e, true),
                }
            }
            return;
        };
        match r.finish() {
            Some(s) => self.recorded(ctx, s),
            None => self.say("nothing was recorded", true),
        }
    }

    pub fn recorded(&mut self, ctx: &egui::Context, s: Source) {
        self.arrive(
            ctx,
            New {
                name: "recording".into(),
                track: Track::from_source(s).marked(track::film()),
                film: None,
                note: "",
                known: "",
                recorded: true,
            },
        );
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
    fn save(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.doc else { return };
        let x = &self.export;
        let part = if x.only_sel { d.target() } else { 0..d.track.len() };
        let to = match (x.kind, &d.film) {
            (Kind::Film, Some(f)) => To::Film(f.clone()),
            (Kind::Text, _) => To::Text(x.style, x.style.write(&d.script.on(&d.track.slice(part.clone())), d.track.rate)),
            _ => To::Sound(self.format(), d.tags.clone()),
        };
        let what = Wanted { track: d.track.clone(), part, to };
        let name = if x.name.trim().is_empty() { "sound".into() } else { x.name.trim().replace(['/', '\\', ':'], "-") };
        self.export.open = false;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.dialog.0 = Some(Dialog::Save(name, what));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let shown = format!("{name}.{}", what.to.ending());
            self.start(ctx, format!("saving {shown}"), move |tick| async move {
                let bits = what.bits(&tick.part(0.0, 0.9)).await?;
                let mime = match &what.to {
                    To::Sound(f, _) => f.mime(),
                    To::Film(f) => f.mime(),
                    To::Text(..) => "text/plain",
                };
                platform::download(&tick.part(0.9, 1.0), &shown, mime, what.to.from(), bits).await?;
                Ok(Msg::Saved(shown, what.whole()))
            });
            self.saving = true;
        }
    }

    fn format(&self) -> Format {
        let x = &self.export;
        match x.kind {
            Kind::Mp3 | Kind::Film | Kind::Text => Format::Mp3 { kbps: x.kbps.max(96) },
            Kind::M4a => Format::M4a { kbps: x.kbps.clamp(96, 256) },
            Kind::Wav => Format::Wav { bits: x.bits },
            Kind::Flac => Format::Flac { bits: x.bits.min(24) },
            Kind::Opus => Format::Opus { kbps: x.kbps.min(192) },
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused() || self.ask.is_some() || self.leave.is_some() {
            return;
        }
        // nobody can see what would change behind these
        let covered = self.help || self.export.open;
        // the tab key can hand the plain keys to a button
        let taken = ctx.egui_wants_keyboard_input();
        let mut acts = vec![];
        for e in ctx.input(|i| i.events.clone()) {
            match e {
                egui::Event::Copy => acts.push(Act::Copy),
                egui::Event::Cut => acts.push(Act::Cut),
                egui::Event::Paste(_) => acts.push(Act::Paste),
                _ => {}
            }
        }
        for (m, k, a) in KEYS {
            if !(taken && *m == NONE) && ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(*m, *k))) {
                acts.push(*a);
            }
        }
        for a in acts {
            if !covered || matches!(a, Act::Clear | Act::Help | Act::Play) {
                self.act(ctx, a);
            }
        }
        if covered || taken {
            return;
        }
        // the arrows move the cursor, or the end of the selection with shift
        let (left, right, shift) = ctx.input(|i| (i.num_presses(Key::ArrowLeft), i.num_presses(Key::ArrowRight), i.modifiers.shift));
        if (left > 0 || right > 0)
            && self.tool.is_none()
            && let Some(d) = &mut self.doc
        {
            let scale = d.view.unwrap_or_else(|| View::fit(0..d.track.len(), self.width)).scale;
            let step = (scale * 8.0).max(1.0) as isize * (right as isize - left as isize);
            let go = |p: usize| (p as isize + step).clamp(0, d.track.len() as isize) as usize;
            if shift {
                let r = d.sel.clone().unwrap_or(d.cursor..d.cursor);
                let end = go(r.end);
                d.select(r.start, end.max(r.start + 1));
            } else {
                d.cursor = go(d.cursor);
                d.sel = None;
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        self.keys(&ctx);
        for f in ctx.input(|i| i.raw.dropped_files.clone()) {
            platform::dropped(&ctx, f, self.picks.0.clone());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ctx.input(|i| i.viewport().close_requested()) && !self.may_close && self.unsaved() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.leave = Some(Leave::Window);
        }
        platform::guard(self.unsaved());
        if let Some((theirs, changes)) = &mut self.desktop
            && let Some(t) = changes.try_iter().last()
        {
            *theirs = t;
            if self.follow {
                self.theme = t;
                t.apply(&ctx);
            }
        }

        let t = self.theme;
        let bar = |fill: Color32| Frame::new().fill(fill).inner_margin(Margin::symmetric(12, 0));
        ui.painter().rect_filled(ui.max_rect(), 0.0, t.bg);
        Panel::top("top").exact_size(50.0).frame(bar(t.panel)).show_separator_line(false).show(ui, |ui| self.top(ui));
        if self.rec.is_some() {
            self.recording(ui);
        } else if self.doc.is_some() {
            Panel::bottom("tools").exact_size(68.0).frame(bar(t.panel)).show_separator_line(false).show(ui, |ui| self.tools(ui));
            Panel::bottom("transport").exact_size(50.0).frame(bar(t.panel)).show_separator_line(false).show(ui, |ui| self.transport(ui));
            if !low(&ctx) {
                Panel::top("overview").exact_size(58.0).frame(bar(t.bg)).show_separator_line(false).show(ui, |ui| self.overview(ui));
            }
            let room = ui.available_size();
            if room.y > 240.0 {
                self.follow_picture(&ctx);
                let shape = self.screen.as_ref().and_then(Screen::shape);
                let words = self.text.open;
                let asks = words && self.asks();
                if shape.is_some() || words {
                    let most = shape.filter(|_| !words).map_or(f32::MAX, |s| (room.x - 24.0) / s + 14.0);
                    let most = most.min(room.y - if asks { 60.0 } else { 120.0 });
                    let tall = match (asks, words) {
                        (true, _) if room.x < 620.0 => (room.y * 0.6).max(290.0),
                        (_, true) => room.y * 0.6,
                        _ => room.y * 0.54,
                    };
                    Panel::top(if asks {
                        "questions"
                    } else if words {
                        "words"
                    } else {
                        "picture"
                    })
                    .resizable(true)
                    .default_size(tall.min(most))
                    .size_range(60f32.min(most)..=most)
                    .frame(bar(t.bg))
                    .show_separator_line(false)
                    .show(ui, |ui| self.stage(ui, shape));
                }
            }
            if room.y <= 240.0 && self.text.open {
                Frame::new().inner_margin(Margin::symmetric(12, 0)).show(ui, |ui| self.words(ui));
            } else {
                self.wave(ui);
            }
        } else {
            self.welcome(ui);
        }
        self.over(&ctx);
        if self.player.position().is_some() || self.rec.is_some() {
            ctx.request_repaint();
        } else if !self.player.rest() {
            ctx.request_repaint_after_secs(0.05);
        }
    }

    fn unsaved(&self) -> bool {
        self.rec.is_some()
            || self.saving && self.job.is_some()
            || self.ask.as_ref().is_some_and(|new| new.recorded)
            || self.doc.as_ref().is_some_and(Doc::changed)
    }

    fn top(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let (narrow, tiny) = (ui.available_width() < 560.0, ui.available_width() < 350.0);
        let ready = self.rec.is_none();
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !tiny || self.doc.is_none() || !ready {
                let (r, _) = ui.allocate_exact_size(vec2(26.0, 22.0), Sense::hover());
                logo(ui.painter(), r, &t);
                ui.add_space(4.0);
            }
            if !narrow || self.doc.is_none() || !ready {
                ui.label(RichText::new("snick").font(egui::FontId::new(17.0, theme::bold())));
            }
            if let Some(d) = self.doc.as_ref().filter(|_| !narrow && ready) {
                ui.add_space(10.0);
                let dot = if d.changed() { "  •" } else { "" };
                ui.add(egui::Label::new(RichText::new(format!("{}{dot}", d.name)).size(13.5).color(t.soft)).truncate());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if self.doc.is_some() && ready {
                    let r = w::button(ui, &t, icons::DOWNLOAD_SIMPLE, "save", true);
                    if r.clicked() {
                        if self.export.open {
                            self.export.open = false;
                        } else {
                            self.act(&ctx, Act::Save);
                        }
                    }
                    self.export_panel(&ctx, &r);
                    ui.add_space(6.0);
                }
                if cfg!(target_arch = "wasm32") && (!narrow || self.doc.is_none()) {
                    let name = "the code, on github";
                    if hint(w::icon(ui, &t, icons::GITHUB_LOGO, false, true, name), &t, name, "").clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(HOME));
                    }
                }
                let mut hit = None;
                let mut one = |ui: &mut Ui, glyph: &str, name: &str, key: &str, on: bool, enabled: bool, a: Act| {
                    if hint(w::icon(ui, &t, glyph, on, enabled, name), &t, name, key).clicked() {
                        hit = Some(a);
                    }
                };
                one(ui, icons::QUESTION, "keys and gestures", "?", self.help, true, Act::Help);
                if !tiny {
                    let (sun, name) = if t.dark { (icons::SUN, "light colours") } else { (icons::MOON, "dark colours") };
                    one(ui, sun, name, "", false, true, Act::Theme);
                }
                one(ui, icons::FOLDER_OPEN, "open a file", &keys("O"), false, ready, Act::Open);
                if let Some(d) = self.doc.as_ref().filter(|_| ready) {
                    one(ui, icons::CHART_BAR, "show the spectrum", "S", self.spectrum, true, Act::Spectrum);
                    ui.add_space(8.0);
                    one(ui, icons::ARROW_U_UP_RIGHT, "redo", &keys("\u{21e7} Z"), false, d.can_redo(), Act::Redo);
                    one(ui, icons::ARROW_U_UP_LEFT, "undo", &keys("Z"), false, d.can_undo(), Act::Undo);
                }
                if let Some(a) = hit {
                    self.act(&ctx, a);
                }
            });
        });
    }

    fn export_panel(&mut self, ctx: &egui::Context, r: &egui::Response) {
        let (t, format) = (self.theme, self.format());
        let Some(d) = &self.doc else { return };
        let (track, sel, film) = (d.track.clone(), d.sel.clone(), d.film.clone());
        let written = !d.script.is_empty();
        let x = &mut self.export;
        let mut open = x.open;
        let mut go = false;
        panel(&t, r, &mut open, RectAlign::BOTTOM_END, 300.0, |ui| {
            let name = egui::TextEdit::singleline(&mut x.name)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7))
                .font(font(14.0))
                .show(ui);
            // on a phone this would bring up the keyboard
            if std::mem::take(&mut x.fresh) && !ui.input(|i| i.has_touch_screen()) {
                name.response.request_focus();
                let mut all = name.state;
                all.cursor.set_char_range(Some(CCursorRange::select_all(&name.galley)));
                all.store(ui.ctx(), name.response.id);
            }
            ui.add_space(2.0);
            let kinds = [
                (Kind::Film, "video"),
                (Kind::Mp3, "mp3"),
                (Kind::M4a, "m4a"),
                (Kind::Wav, "wav"),
                (Kind::Flac, "flac"),
                (Kind::Opus, "opus"),
                (Kind::Text, "text"),
            ];
            w::choose(ui, &t, &mut x.kind, &kinds[film.is_none() as usize..kinds.len() - !written as usize]);
            match x.kind {
                Kind::Film => false,
                Kind::M4a => {
                    x.kbps = x.kbps.clamp(96, 256);
                    w::choose(ui, &t, &mut x.kbps, &[(96, "small"), (128, "good"), (192, "better"), (256, "best")])
                }
                Kind::Mp3 => {
                    x.kbps = x.kbps.max(128);
                    w::choose(ui, &t, &mut x.kbps, &[(128, "small"), (192, "good"), (256, "better"), (320, "best")])
                }
                Kind::Opus => {
                    x.kbps = x.kbps.min(192);
                    w::choose(ui, &t, &mut x.kbps, &[(48, "voice"), (96, "small"), (128, "good"), (192, "best")])
                }
                Kind::Wav => w::choose(ui, &t, &mut x.bits, &[(16, "16 bit"), (24, "24 bit"), (32, "32 bit float")]),
                Kind::Flac => {
                    x.bits = x.bits.min(24);
                    w::choose(ui, &t, &mut x.bits, &[(16, "16 bit"), (24, "24 bit")])
                }
                Kind::Text => {
                    let all = [(Style::Srt, "subtitles, srt"), (Style::Vtt, "vtt"), (Style::Plain, "plain text")];
                    w::choose(ui, &t, &mut x.style, &all)
                }
            };
            let film = film.filter(|_| x.kind == Kind::Film);
            if let Some(s) = &sel {
                w::check(ui, &t, &mut x.only_sel, &format!("only the selection, {}", span(s.len() as f64 / track.rate as f64)));
            }
            let part = sel.filter(|_| x.only_sel).unwrap_or(0..track.len());
            let peak = (0..track.channels).map(|c| track.overview(c, part.clone())).map(|b| b.hi.max(-b.lo)).fold(0.0, f32::max);
            if peak > 1.001 && x.kind != Kind::Text && format != (Format::Wav { bits: 32 }) {
                ui.label(RichText::new("this is too loud and will crackle. loudness fixes that.").size(12.5).color(t.accent));
            }
            let mut empty = false;
            let size = match &film {
                Some(f) => {
                    let now = track.slice(part);
                    let parts = f.parts(&now);
                    let seen = |p: &Part| p.1.is_some();
                    empty = parts.as_ref().is_some_and(|p| !p.iter().any(seen));
                    let text = match &parts {
                        None => "only the sound changes. the picture stays exactly as it is.",
                        Some(_) if empty => "nothing of the picture is left. save it as a sound file.",
                        Some(p) if p.iter().all(seen) => {
                            "the picture is cut without encoding it again. some of the frames you cut out stay in the file, hidden."
                        }
                        Some(_) => {
                            "the picture is cut without encoding it again, and stands still where you added sound. some of the frames you cut out stay in the file, hidden."
                        }
                    };
                    ui.label(RichText::new(text).size(12.5).color(if empty { t.accent } else { t.soft }));
                    f.size(&now)
                }
                None => format.size(&track, part.len()),
            };
            let size = if size < 1e6 { format!("{:.0} kb", size / 1e3) } else { format!("{:.1} mb", size / 1e6) };
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!empty, |ui| go = w::button(ui, &t, icons::DOWNLOAD_SIMPLE, "save", true).clicked() || enter(ui));
                if x.kind != Kind::Text {
                    ui.label(RichText::new(format!("about {size}")).size(12.5).color(t.faint));
                }
            });
        });
        x.open = open;
        if go {
            self.save(ctx);
        }
    }

    fn transport(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let at = self.player.position();
        let playing = at.is_some();
        let Some(d) = &self.doc else { return };
        let rate = d.track.rate as f64;
        let now = at.filter(|_| !self.preview).unwrap_or(d.cursor as f64) / rate;
        let total = d.track.seconds();
        let sel = d.sel.clone();
        let free = self.job.is_none();
        let (wide, narrow, tiny) = (ui.available_width() > 760.0, ui.available_width() < 480.0, ui.available_width() < 350.0);
        let mut hit = None;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let mut one = |ui: &mut Ui, glyph: &str, name: &str, key: &str, on: bool, a: Act| {
                if hint(w::icon(ui, &t, glyph, on, true, name), &t, name, key).clicked() {
                    hit = Some(a);
                }
            };
            one(ui, icons::SKIP_BACK, "back to the start", "home", false, Act::Start);
            let (r, b) = ui.allocate_exact_size(egui::Vec2::splat(38.0), Sense::click());
            b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "play"));
            ui.painter().circle_filled(r.center(), 18.0, if b.hovered() { t.accent.lerp_to_gamma(t.text, 0.18) } else { t.accent });
            let (glyph, nudge) = if playing { (icons::PAUSE, 0.0) } else { (icons::PLAY, 1.0) };
            ui.painter().text(r.center() + vec2(nudge, 0.0), Align2::CENTER_CENTER, glyph, theme::filled(17.0), t.on_accent);
            if hint(b, &t, if playing { "pause" } else { "play" }, "space").on_hover_cursor(CursorIcon::PointingHand).clicked() {
                hit = Some(Act::Play);
            }
            let mut one = |ui: &mut Ui, glyph: &str, name: &str, key: &str, on: bool, a: Act| {
                if hint(w::icon(ui, &t, glyph, on, true, name), &t, name, key).clicked() {
                    hit = Some(a);
                }
            };
            one(ui, icons::REPEAT, "play in a loop", "L", self.looped, Act::Loop);
            ui.add_enabled_ui(free, |ui| one(ui, icons::MICROPHONE, "record", "R", false, Act::Record));
            ui.add_space(8.0);
            ui.label(RichText::new(clock(now, 2)).font(mono(19.0)));
            if !narrow {
                ui.label(RichText::new(format!("/ {}", clock(total, 2))).font(mono(12.5)).color(t.faint));
            }
            if wide {
                ui.add_space(14.0);
                let text = match &sel {
                    Some(s) => format!("{} selected", span(s.len() as f64 / rate)),
                    None => {
                        let click = if ui.input(|i| i.has_touch_screen()) { "tap" } else { "click" };
                        format!("drag to select. double {click} takes a whole phrase.")
                    }
                };
                ui.label(RichText::new(text).size(12.5).color(if sel.is_some() { t.soft } else { t.faint }));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                one(ui, icons::ARROWS_OUT_LINE_HORIZONTAL, "show everything", "0", false, Act::ZoomAll);
                if !tiny {
                    one(ui, icons::MAGNIFYING_GLASS_PLUS, "zoom in", "+", false, Act::ZoomIn);
                    one(ui, icons::MAGNIFYING_GLASS_MINUS, "zoom out", "-", false, Act::ZoomOut);
                }
            });
        });
        if let Some(a) = hit {
            self.act(&ctx, a);
        }
    }

    fn tools(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let free = self.job.is_none();
        let Some(d) = &self.doc else { return };
        let stereo = d.track.channels > 1;
        let everything = d.sel.is_none();
        let mut act = None;
        let mut run = None;
        let mut open = self.tool;
        let mut s = self.set;
        egui::ScrollArea::horizontal().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let width = ctx.data(|m| m.get_temp::<f32>(Id::unique("tools width"))).unwrap_or(0.0);
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                let from = ui.cursor().left();
                let mut group = |ui: &mut Ui,
                                 tool: Tool,
                                 glyph: &str,
                                 label: &str,
                                 about: &str,
                                 inside: &mut dyn FnMut(&mut Ui) -> Option<(Effect, bool)>| {
                    let r = w::tool(ui, &t, glyph, label, open == Some(tool), free);
                    if r.clicked() {
                        open = if open == Some(tool) { None } else { Some(tool) };
                    }
                    let mut shown = open == Some(tool);
                    if shown {
                        panel(&t, &r, &mut shown, RectAlign::TOP, 290.0, |ui| {
                            ui.label(RichText::new(about).size(12.5).color(t.soft));
                            if let Some(e) = inside(ui) {
                                run = Some(e);
                            }
                        });
                        if !shown {
                            open = None;
                        }
                    }
                };
                group(
                    ui,
                    Tool::Clean,
                    icons::SPARKLE,
                    "clean voice",
                    "takes hiss, hum and traffic out of speech. not meant for music.",
                    &mut |ui| {
                        w::slide(ui, &t, "how much", &mut s.clean, 0.0..=1.0, 1.0, |v| format!("{:.0}%", v * 100.0));
                        apply_row(ui, &t, everything, true).map(|l| (Effect::Clean { amount: s.clean }, l))
                    },
                );
                let r = w::tool(ui, &t, icons::CHAT_TEXT, "words", self.text.open, true);
                if hint(r, &t, "write down what is said, and cut by deleting words", "W").clicked() {
                    act = Some(Act::Words);
                }
                line(ui, &t);
                let cuts = &self.cuts.3;
                let saved = cuts.iter().map(Range::len).sum::<usize>() as f64 / d.track.rate as f64;
                group(
                    ui,
                    Tool::Pauses,
                    icons::ARROWS_IN_LINE_HORIZONTAL,
                    "shorten pauses",
                    "makes long pauses shorter. the words are not touched.",
                    &mut |ui| {
                        w::slide(ui, &t, "longest pause to keep", &mut s.keep, 0.05..=2.0, 0.4, |v| format!("{v:.2} s"));
                        let n = cuts.len();
                        let text = match n {
                            0 => "no pause is longer than that".into(),
                            _ => format!("{n} pause{}, {} less", if n == 1 { "" } else { "s" }, span(saved)),
                        };
                        ui.label(RichText::new(text).size(12.5).color(if n == 0 { t.faint } else { t.accent }));
                        apply_row(ui, &t, everything, false).map(|l| (Effect::Pauses { keep: s.keep }, l))
                    },
                );
                group(
                    ui,
                    Tool::Loudness,
                    icons::GAUGE,
                    "loudness",
                    "makes it as loud as other things people listen to, without distortion.",
                    &mut |ui| {
                        w::choose(
                            ui,
                            &t,
                            &mut s.loud,
                            &[(Loud::Podcast, "podcast"), (Loud::Music, "music"), (Loud::Tv, "tv"), (Loud::Peak, "peak")],
                        );
                        let (e, text) = match s.loud {
                            Loud::Podcast => (Effect::Loudness { lufs: -16.0 }, "-16 lufs, what podcast apps ask for"),
                            Loud::Music => (Effect::Loudness { lufs: -14.0 }, "-14 lufs, what music streaming uses"),
                            Loud::Tv => (Effect::Loudness { lufs: -23.0 }, "-23 lufs, for television"),
                            Loud::Peak => (Effect::Peak { db: -1.0 }, "the loudest moment lands just under the limit"),
                        };
                        ui.label(RichText::new(text).size(12.5).color(t.faint));
                        apply_row(ui, &t, everything, false).map(|l| (e, l))
                    },
                );
                line(ui, &t);
                group(ui, Tool::Volume, icons::SPEAKER_HIGH, "volume", "turns it up or down.", &mut |ui| {
                    w::slide(ui, &t, "volume", &mut s.db, -30.0..=30.0, 0.0, |v| format!("{v:+.1} db"));
                    apply_row(ui, &t, everything, true).map(|l| (Effect::Volume { db: s.db }, l))
                });
                for (glyph, e, key) in [
                    (icons::TREND_UP, Effect::FadeIn, "I"),
                    (icons::TREND_DOWN, Effect::FadeOut, "O"),
                    (icons::SPEAKER_X, Effect::Silence, "M"),
                    (icons::REWIND, Effect::Reverse, ""),
                ] {
                    if hint(w::tool(ui, &t, glyph, e.name(), false, free), &t, e.name(), key).clicked() {
                        act = Some(Act::Do(e));
                    }
                }
                line(ui, &t);
                group(ui, Tool::Speed, icons::FAST_FORWARD, "speed", "faster or slower.", &mut |ui| {
                    w::slide(ui, &t, "speed", &mut s.times, 0.5..=2.5, 1.0, |v| format!("{v:.2} x"));
                    w::check(ui, &t, &mut s.keep_pitch, "keep the pitch");
                    apply_row(ui, &t, everything, true).map(|l| (Effect::Speed { times: s.times, keep_pitch: s.keep_pitch }, l))
                });
                group(ui, Tool::Pitch, icons::MUSIC_NOTES, "pitch", "higher or lower, at the same speed.", &mut |ui| {
                    w::slide(ui, &t, "pitch", &mut s.steps, -12.0..=12.0, 0.0, |v| format!("{:+.0} half steps", v.round()));
                    apply_row(ui, &t, everything, true).map(|l| (Effect::Pitch { steps: s.steps.round() }, l))
                });
                group(ui, Tool::Tone, icons::SLIDERS_HORIZONTAL, "tone", "bass, voice and treble.", &mut |ui| {
                    let db = |v: f32| if v.abs() < 0.05 { "0 db".into() } else { format!("{v:+.1} db") };
                    w::slide(ui, &t, "bass", &mut s.bass, -15.0..=15.0, 0.0, db);
                    w::slide(ui, &t, "voice", &mut s.voice, -15.0..=15.0, 0.0, db);
                    w::slide(ui, &t, "treble", &mut s.treble, -15.0..=15.0, 0.0, db);
                    w::check(ui, &t, &mut s.low_cut, "remove rumble");
                    apply_row(ui, &t, everything, true)
                        .map(|l| (Effect::Tone { low_cut: s.low_cut, bass: s.bass, voice: s.voice, treble: s.treble }, l))
                });
                if stereo
                    && hint(w::tool(ui, &t, icons::ARROWS_MERGE, "to mono", false, free), &t, "the same sound on both sides", "").clicked()
                {
                    act = Some(Act::Do(Effect::Mono));
                }
                let now = ui.min_rect().right() - from;
                if (now - width).abs() > 0.5 {
                    ctx.data_mut(|m| m.insert_temp(Id::unique("tools width"), now));
                    ctx.request_repaint();
                }
            });
        });
        (self.tool, self.set) = (open, s);
        if let Some(a) = act {
            self.act(&ctx, a);
        }
        if let Some((e, listen)) = run {
            if !listen {
                self.tool = None;
            }
            if listen && self.player.position().is_some() {
                self.stop();
            } else {
                self.apply(&ctx, e, listen);
            }
        }
    }

    fn overview(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let at = self.player.position().filter(|_| !self.preview);
        let r = ui.available_rect_before_wrap().shrink2(vec2(2.0, 8.0));
        let resp = ui.interact(r, ui.scope_id().with("overview"), Sense::click_and_drag());
        let Some(d) = &mut self.doc else { return };
        let p = ui.painter_at(r.expand(2.0));
        p.rect_filled(r, CornerRadius::same(7), t.panel);
        let all = View { start: 0.0, scale: (d.track.len().max(1)) as f64 / r.width() as f64 };
        let look = Look { theme: &t, version: d.version, sel: None, tall: 0.95 };
        wave::paint(&p, r, &d.track, &all, &look, &mut self.pics.1);
        if let Some(s) = &d.sel {
            let b =
                Rect::from_x_y_ranges(all.x(r, s.start as f64)..=all.x(r, s.end as f64).max(all.x(r, s.start as f64) + 1.0), r.y_range());
            p.rect_filled(b, 2.0, t.accent.gamma_multiply(0.28));
        }
        let width = self.width;
        if let Some(v) = &mut d.view {
            if let Some(q) = resp.interact_pointer_pos() {
                v.start = all.sample(r, q.x) - v.span(width) / 2.0;
                v.keep_inside(d.track.len(), width);
                d.flight = None;
            }
            let (a, b) = (all.x(r, v.start).max(r.left()), all.x(r, v.start + v.span(width)).min(r.right()));
            if b - a < r.width() - 4.0 {
                let shade = t.bg.gamma_multiply(0.6);
                p.rect_filled(Rect::from_min_max(r.min, pos2(a, r.bottom())), CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, shade);
                p.rect_filled(Rect::from_min_max(pos2(b, r.top()), r.max), CornerRadius { ne: 7, se: 7, nw: 0, sw: 0 }, shade);
                let b = Rect::from_min_max(pos2(a, r.top()), pos2(b.max(a + 3.0), r.bottom()));
                p.rect_stroke(b, CornerRadius::same(6), Stroke::new(1.5, t.soft), StrokeKind::Inside);
            }
        }
        let x = all.x(r, at.unwrap_or(d.cursor as f64));
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, t.text));
        resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    /// the picture goes to what the video shows at the playhead
    fn follow_picture(&mut self, ctx: &egui::Context) {
        let playing = self.player.position().filter(|_| !self.preview);
        let (Some(d), Some(screen)) = (&self.doc, &mut self.screen) else { return };
        let at = match (&d.sel, self.anchor) {
            _ if playing.is_some() => playing.unwrap_or(0.0) as usize,
            // while selecting it shows the end that moves
            (Some(s), Some(a)) if a == s.start => s.end,
            (Some(s), _) => s.start,
            _ => d.cursor,
        };
        if let Some(m) = d.film.as_ref().and_then(|f| f.moment(&d.track, at)) {
            screen.follow(ctx, m, playing.is_some(), self.picture_width * ctx.pixels_per_point());
        }
    }

    /// it needs to know something before it can write down what is said
    fn asks(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| self.text.asks(d, self.listener.as_ref()))
    }

    /// the picture, the words, or both
    fn stage(&mut self, ui: &mut Ui, shape: Option<f32>) {
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        // the edge below can be moved
        let grip = Rect::from_center_size(pos2(full.center().x, full.bottom() - 6.0), vec2(34.0, 3.0));
        ui.painter().rect_filled(grip, 2.0, self.theme.line);
        let room = Rect::from_min_max(full.min, full.max - vec2(0.0, 14.0));
        let (mut left, mut right) = (room, room);
        let wide = room.width() > 600.0;
        let beside = |shape: f32| (room.height() * shape).min(room.width() * 0.5);
        // the questions need the room more than the picture does
        let fits = |shape: f32| wide && (room.height() > self.text.tall() || room.width() - beside(shape) > 600.0);
        if let Some(shape) = shape.filter(|s| !self.text.open || !self.asks() || fits(*s)) {
            if self.text.open && wide {
                left.max.x = left.left() + beside(shape);
                right.min.x = left.right() + 12.0;
            } else if self.text.open {
                left.max.y = left.top() + (room.width() / shape).min(room.height() * 0.45);
                right.min.y = left.bottom() + 10.0;
            }
            self.picture(ui, left, shape);
        }
        if self.text.open {
            ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| self.words(ui));
        }
    }

    fn words(&mut self, ui: &mut Ui) {
        let at = self.player.position().filter(|_| !self.preview);
        let Some(d) = &mut self.doc else { return };
        let was = (d.sel.clone(), d.cursor);
        match self.text.show(ui, &self.theme, d, at, self.listener.as_ref()) {
            Some(Hit::Listen) => self.listener = Some(Listener::start(ui.ctx(), d.track.clone(), d.target(), self.text.choice)),
            Some(Hit::Stop) => self.listener = None,
            Some(Hit::Close) => self.text.open = false,
            Some(Hit::Delete) => return self.act(ui.ctx(), Act::Delete),
            Some(Hit::Ums) => return self.act(ui.ctx(), Act::Ums),
            Some(Hit::Go(s)) => {
                (d.sel, d.cursor) = (None, s);
                if at.is_some() {
                    self.play_from(s);
                }
            }
            None => {}
        }
        // the waveform goes along if that is not on it
        let width = self.width;
        if let Some(d) = self.doc.as_mut().filter(|d| (d.sel.clone(), d.cursor) != was)
            && let Some(v) = &mut d.view
        {
            let r = d.sel.clone().unwrap_or(d.cursor..d.cursor);
            let (a, b, span) = (r.start as f64, r.end as f64, v.span(width));
            if a < v.start || b > v.start + span {
                v.start = if b - a > span * 0.9 { a - span * 0.05 } else { (a + b - span) / 2.0 };
                v.keep_inside(d.track.len(), width);
                d.flight = None;
            }
        }
    }

    fn picture(&mut self, ui: &mut Ui, room: Rect, shape: f32) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let size = vec2(room.width().min(room.height() * shape), room.height().min(room.width() / shape));
        let r = Rect::from_center_size(room.center(), size);
        self.picture_width = size.x;
        let p = ui.painter();
        let round = CornerRadius::same(7);
        match self.screen.as_ref().and_then(Screen::image) {
            Some(i) => {
                let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                p.add(egui::epaint::RectShape::filled(r, round, Color32::WHITE).with_texture(i, uv));
            }
            None => {
                p.rect_filled(r, round, t.panel);
            }
        }
        let b = ui.interact(r, ui.scope_id().with("picture"), Sense::click());
        b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "picture"));
        if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.act(&ctx, Act::Play);
        }
    }

    fn wave(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let at = self.player.position().filter(|_| !self.preview);
        let full = ui.available_rect_before_wrap();
        let resp = ui.interact(full, ui.scope_id().with("wave"), Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "waveform"));
        let ruler = Rect::from_min_max(full.min, pos2(full.right(), full.top() + 24.0));
        let r = Rect::from_min_max(pos2(full.left(), ruler.bottom()), full.max);
        let width = r.width();
        (self.width, self.top) = (width, full.top());
        let Some(d) = &mut self.doc else { return };
        let len = d.track.len();
        let mut v = d.view.unwrap_or_else(|| View::fit(0..len, width));

        if let Some((a, b, since)) = d.flight {
            let k = ((ctx.input(|i| i.time) - since) / 0.22).clamp(0.0, 1.0);
            v = View::mix(&a, &b, 1.0 - (1.0 - k).powi(3));
            if k < 1.0 {
                ctx.request_repaint();
            } else {
                d.flight = None;
            }
        }
        if resp.contains_pointer() {
            let (scroll, zoom, hover) = ctx.input(|i| (i.smooth_scroll_delta(), i.zoom_delta(), i.pointer.hover_pos()));
            let x = hover.map_or(width / 2.0, |p| p.x - r.left());
            let by = (-scroll.y as f64 * 0.005).exp() / zoom as f64;
            if by != 1.0 {
                v.zoom(by, x);
                d.flight = None;
            }
            if scroll.x != 0.0 {
                v.start -= scroll.x as f64 * v.scale;
                d.flight = None;
            }
        }

        // selecting
        let reach = if ctx.input(|i| i.any_touches()) { 18.0 } else { 7.0 };
        let spot = |v: &View, x: f32| v.sample(r, x).round().clamp(0.0, len as f64) as usize;
        let edge = |v: &View, x: f32, sel: &Option<Range<usize>>| {
            let s = sel.as_ref()?;
            let (a, b) = ((v.x(r, s.start as f64) - x).abs(), (v.x(r, s.end as f64) - x).abs());
            // the far end stays where it is
            (a.min(b) < reach).then_some(if a < b { s.end } else { s.start })
        };
        let mut seek = None;
        let shift = ctx.input(|i| i.modifiers.shift);
        if resp.drag_started_by(PointerButton::Primary)
            && let Some(p) = ctx.input(|i| i.pointer.press_origin())
        {
            let far = d.sel.as_ref().map_or(d.cursor, |s| s.start);
            self.anchor = Some(edge(&v, p.x, &d.sel).unwrap_or(if shift { far } else { spot(&v, p.x) }));
            self.before = (d.sel.clone(), d.cursor);
        }
        // a second finger means that the first one was not selecting anything
        if self.anchor.is_some() && ctx.input(|i| i.multi_touch().is_some()) {
            self.anchor = None;
            (d.sel, d.cursor) = self.before.clone();
        }
        if let (Some(a), Some(p)) = (self.anchor, resp.interact_pointer_pos()) {
            let over = (p.x - r.right()).max(0.0) + (p.x - r.left()).min(0.0);
            if over != 0.0 {
                v.start += over as f64 * v.scale * 0.15;
                ctx.request_repaint();
            }
            d.select(a, spot(&v, p.x));
        }
        if resp.drag_stopped() {
            self.anchor = None;
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let s = spot(&v, p.x);
            if resp.triple_clicked() {
                d.select(0, len);
            } else if resp.double_clicked() {
                let f = effects::phrase(&d.track, s.min(len.saturating_sub(1)));
                d.select(f.start, f.end);
            } else if shift {
                let from = d.sel.as_ref().map_or(d.cursor, |x| if s < x.start { x.end } else { x.start });
                d.select(from, s);
            } else {
                d.sel = None;
                d.cursor = s;
                seek = at.is_some().then_some(s);
            }
        }
        // turn the page when the playhead leaves the screen
        if let Some(p) = at
            && self.anchor.is_none()
            && d.flight.is_none()
            && !(v.start..v.start + v.span(width)).contains(&p)
        {
            v.start = p - v.span(width) * 0.05;
        }
        v.keep_inside(len, width);
        d.view = (v != View::fit(0..len, width)).then_some(v);

        // drawing
        let p = ui.painter_at(full);
        wave::ruler(&p, ruler, r, &d.track, &v, &t);
        let lanes = Rect::from_min_max(r.min + vec2(0.0, 4.0), r.max - vec2(0.0, 8.0));
        if let Some(s) = &d.sel {
            let b = Rect::from_x_y_ranges(v.x(r, s.start as f64)..=v.x(r, s.end as f64), r.y_range());
            p.rect_filled(b, 0.0, t.accent.gamma_multiply(if t.dark { 0.11 } else { 0.13 }));
        }
        let look = Look { theme: &t, version: d.version, sel: d.sel.clone(), tall: 1.0 };
        if self.spectrum {
            self.pics.2.paint(&p, lanes, &d.track, &v, &look);
        } else {
            for l in wave::lanes(lanes, d.track.channels) {
                p.line_segment([pos2(r.left(), l.center().y), pos2(r.right(), l.center().y)], Stroke::new(1.0, t.line));
            }
            wave::paint(&p, lanes, &d.track, &v, &look, &mut self.pics.0);
        }
        // what the pause tool would take away
        if self.tool == Some(Tool::Pauses) {
            let want = (d.version, self.set.keep.to_bits(), d.sel.clone());
            if (self.cuts.0, self.cuts.1, self.cuts.2.clone()) != want {
                self.cuts = (want.0, want.1, want.2, effects::long_pauses(&d.track, d.target(), self.set.keep));
                ctx.request_repaint();
            }
            for c in &self.cuts.3 {
                let b = Rect::from_x_y_ranges(v.x(r, c.start as f64)..=v.x(r, c.end as f64), r.y_range()).intersect(r);
                if b.width() > 0.0 {
                    p.rect_filled(b, 0.0, t.bg.gamma_multiply(0.72));
                    let mut x = b.left() - b.left() % 9.0;
                    let q = p.with_clip_rect(b);
                    while x < b.right() + r.height() {
                        q.line_segment(
                            [pos2(x, b.top()), pos2(x - b.height(), b.bottom())],
                            Stroke::new(1.0, t.accent.gamma_multiply(0.3)),
                        );
                        x += 9.0;
                    }
                }
            }
        }
        if let Some(s) = &d.sel {
            for x in [v.x(r, s.start as f64), v.x(r, s.end as f64)] {
                p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.5, t.accent));
                let grip = Rect::from_center_size(pos2(x, r.top() + 13.0), vec2(7.0, 22.0));
                p.rect(grip, CornerRadius::same(4), t.accent, Stroke::new(1.5, t.bg), StrokeKind::Outside);
            }
        } else {
            let x = v.x(r, d.cursor as f64);
            p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, t.soft));
        }
        if let Some(a) = at {
            let x = v.x(r, a);
            p.line_segment([pos2(x, ruler.top() + 12.0), pos2(x, r.bottom())], Stroke::new(1.5, t.text));
            p.circle_filled(pos2(x, ruler.top() + 12.0), 4.0, t.text);
        }
        if let Some(q) = resp.hover_pos()
            && edge(&v, q.x, &d.sel).is_some()
        {
            ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }

        let sel = d.sel.clone();
        let mut hit = None;
        resp.context_menu(|ui| {
            for (label, key, a, needs) in [
                ("cut", keys("X"), Act::Cut, true),
                ("copy", keys("C"), Act::Copy, true),
                ("paste", keys("V"), Act::Paste, false),
                ("delete", "del".into(), Act::Delete, true),
                ("keep only this", "K".into(), Act::Keep, true),
                ("zoom to selection", "Z".into(), Act::ZoomSelection, true),
                ("select all", keys("A"), Act::SelectAll, false),
            ] {
                let on = if a == Act::Paste { self.clip.is_some() } else { !needs || sel.is_some() };
                if ui.add_enabled(on, egui::Button::new(label).shortcut_text(key).frame(false)).clicked() {
                    hit = Some(a);
                    ui.close();
                }
            }
        });
        if let Some(s) = sel.filter(|_| self.anchor.is_none() && !self.text.selecting() && self.job.is_none() && self.tool.is_none()) {
            let (a, b) = (v.x(r, s.start as f64).max(r.left()), v.x(r, s.end as f64).min(r.right()));
            if b > a {
                hit = hit.or(self.bubble(
                    &ctx,
                    pos2(((a + b) / 2.0).clamp(r.left() + 150.0, (r.right() - 150.0).max(r.left() + 150.0)), r.bottom() - 14.0),
                ));
            }
        }
        if let Some(a) = hit {
            self.act(&ctx, a);
        }
        if let Some(s) = seek {
            self.play_from(s);
        }
    }

    /// the most useful things, right next to the selection
    fn bubble(&self, ctx: &egui::Context, at: Pos2) -> Option<Act> {
        let t = self.theme;
        let mut hit = None;
        Area::new(Id::unique("bubble")).order(Order::Middle).pivot(Align2::CENTER_BOTTOM).fixed_pos(at).show(ctx, |ui| {
            Frame::new()
                .fill(t.panel)
                .stroke(Stroke::new(1.0, t.line))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(4))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (glyph, name, key, a) in [
                            (icons::SCISSORS, "cut", keys("X"), Act::Cut),
                            (icons::COPY, "copy", keys("C"), Act::Copy),
                            (icons::TRASH, "delete", "del".into(), Act::Delete),
                            (icons::CROP, "keep only this", "K".into(), Act::Keep),
                            (icons::SPEAKER_X, "silence", "M".into(), Act::Do(Effect::Silence)),
                            (icons::TREND_UP, "fade in", "I".into(), Act::Do(Effect::FadeIn)),
                            (icons::TREND_DOWN, "fade out", "O".into(), Act::Do(Effect::FadeOut)),
                            (icons::MAGNIFYING_GLASS_PLUS, "zoom to it", "Z".into(), Act::ZoomSelection),
                        ] {
                            if hint(w::icon(ui, &t, glyph, false, true, name), &t, name, &key).clicked() {
                                hit = Some(a);
                            }
                        }
                    });
                });
        });
        hit
    }

    fn welcome(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let r = ui.available_rect_before_wrap();
        let tall = (r.height() * 0.42).clamp(60.0, 190.0);
        let mut c = r.center() + vec2(0.0, (tall - 190.0) * 0.5);
        // a phone held sideways has just enough room for what is below the picture
        c.y = c.y.min(r.bottom() - 248.0);
        let tall = tall.min(c.y - r.top() - 9.0);
        let wide = r.width().min(720.0) - 40.0;
        if tall > 24.0 {
            self.poster(ui, Rect::from_center_size(pos2(c.x, c.y + 3.0 - tall / 2.0), vec2(wide, tall)));
        }
        let p = ui.painter();
        let title = if platform::can_drop() { "drop a sound here" } else { "open a sound" };
        p.text(pos2(c.x, c.y + 50.0), Align2::CENTER_CENTER, title, egui::FontId::new(26.0, theme::bold()), t.text);
        p.text(pos2(c.x, c.y + 80.0), Align2::CENTER_CENTER, "or a video, and cut it by deleting words", font(14.0), t.soft);
        let busy = self.busy();
        let row = Rect::from_center_size(pos2(c.x, c.y + 126.0), vec2(300.0, 36.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space(32.0);
                if w::button(ui, &t, icons::FOLDER_OPEN, "open a file", true).clicked() && !busy {
                    self.act(&ctx, Act::Open);
                }
                if w::button(ui, &t, icons::MICROPHONE, "record", false).clicked() && !busy {
                    self.act(&ctx, Act::Record);
                }
            });
        });
        let link = |down: f32, text: &str, name: &str| {
            let row = Rect::from_center_size(pos2(c.x, c.y + down), vec2(320.0, 24.0));
            let link = ui.interact(row, ui.scope_id().with(name), Sense::click());
            link.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, name));
            let color = if link.hovered() { t.text } else { t.accent };
            ui.painter().text(row.center(), Align2::CENTER_CENTER, text, font(13.5), color);
            link.on_hover_cursor(CursorIcon::PointingHand).clicked() && !busy
        };
        if link(174.0, "nothing at hand? try neil armstrong, 1969", "try it with neil armstrong") {
            self.load_sample(&ctx);
        }
        if link(198.0, "or a video from the moon, 1971", "try it with a video") {
            let name = "hammer and feather.mp4".into();
            #[cfg(target_arch = "wasm32")]
            let file = Input::File(name, platform::File::There("hammer.mp4"));
            #[cfg(not(target_arch = "wasm32"))]
            let file = Input::Bytes(name, include_bytes!("../assets/hammer.mp4")[..].into());
            self.load_known(&ctx, file, include_str!("../assets/hammer.txt"));
        }
        if cfg!(target_arch = "wasm32") {
            let row = Rect::from_center_size(pos2(c.x, r.bottom() - 26.0), vec2(r.width(), 20.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
                ui.vertical_centered(|ui| {
                    let text = match r.width() > 460.0 {
                        true => "runs in this tab, nothing is uploaded. the desktop version is on github.",
                        false => "runs in this tab, nothing is uploaded.",
                    };
                    ui.hyperlink_to(RichText::new(text).size(12.5).color(t.faint), HOME);
                });
            });
        }
    }

    /// a waveform that grows, and then gets its cut
    fn poster(&mut self, ui: &Ui, r: Rect) {
        let now = ui.input(|i| i.time);
        let age = (now - *self.born.get_or_insert(now)) as f32;
        let ease = |from: f32, long: f32| 1.0 - (1.0 - ((age - from) / long).clamp(0.0, 1.0)).powi(4);
        let near = ui.input(|i| i.pointer.hover_pos()).filter(|q| r.expand(30.0).contains(*q));
        let lift = ui.ctx().animate_bool(Id::unique("lift"), near.is_some());
        let n = (r.width() / 8.0) as usize;
        let h: Vec<f32> = (0..n)
            .map(|i| {
                let x = i as f32 / n as f32;
                let word = (x * 21.0).sin().abs().powf(0.6) * (x * 6.3 + 0.6).sin().abs().powf(0.5);
                let grain = 0.72 + 0.28 * ((i * 7919) % 97) as f32 / 97.0;
                let tall = word * grain * (x * std::f32::consts::PI).sin().powf(0.35);
                let away = near.map_or(1e3, |q| (q.x - r.left() - r.width() * x) / 34.0);
                (tall * ease(x * 0.35, 0.5) * (1.0 + 0.3 * lift * (-away * away).exp())).max(0.035)
            })
            .collect();
        let open = ease(0.78, 0.4);
        let cut = Cut { at: 0.585, lean: 0.36, gap: 9.0 * open, slip: 16.0 * open };
        bars(ui.painter(), r, &self.theme, &h, 4.0, &cut);
        if age < 1.3 {
            ui.ctx().request_repaint();
        }
    }

    fn recording(&mut self, ui: &mut Ui) {
        let (t, ctx) = (self.theme, ui.ctx().clone());
        let Some(rec) = &self.rec else { return };
        if let Some(e) = rec.error() {
            // keeps what there is
            self.record(&ctx);
            return self.say(e, true);
        }
        let r = ui.available_rect_before_wrap();
        let area = Rect::from_min_max(r.min + vec2(24.0, 40.0), r.max - vec2(24.0, 150.0));
        let n = (area.width() / 4.0) as usize;
        let bars = rec.bars(n);
        let p = ui.painter();
        p.line_segment([area.left_center(), area.right_center()], Stroke::new(1.0, t.line));
        for (i, b) in bars.iter().enumerate() {
            let x = area.right() - (bars.len() - i) as f32 * 4.0;
            let h = (b.sqrt() * area.height() * 0.5).max(1.0);
            let age = 1.0 - (bars.len() - i) as f32 / n as f32 * 0.6;
            p.line_segment([pos2(x, area.center().y - h), pos2(x, area.center().y + h)], Stroke::new(2.5, t.wave[0].gamma_multiply(age)));
        }
        let secs = rec.seconds() as f64;
        let c = pos2(r.center().x, r.bottom() - 92.0);
        p.text(c - vec2(0.0, 34.0), Align2::CENTER_CENTER, clock(secs, 1), mono(26.0), t.text);
        let b =
            ui.interact(Rect::from_center_size(c + vec2(0.0, 26.0), egui::Vec2::splat(56.0)), ui.scope_id().with("stop"), Sense::click());
        b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "stop recording"));
        let beat = 0.5 + 0.5 * (ctx.input(|i| i.time) * 4.0).sin() as f32;
        p.circle_filled(b.rect.center(), 28.0 + beat * 3.0, t.wave[0].gamma_multiply(0.25));
        p.circle_filled(b.rect.center(), 24.0, t.wave[0]);
        p.rect_filled(Rect::from_center_size(b.rect.center(), egui::Vec2::splat(16.0)), CornerRadius::same(3), t.on_accent);
        if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.act(&ctx, Act::Record);
        }
    }

    /// everything that floats on top
    fn over(&mut self, ctx: &egui::Context) {
        let t = self.theme;
        let screen = ctx.content_rect();
        let high = if self.doc.is_some() && self.rec.is_none() && !low(ctx) { self.top + 36.0 } else { screen.top() + 66.0 };
        let card = |ui: &Ui| {
            Frame::new()
                .fill(t.panel)
                .stroke(Stroke::new(1.0, t.line))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(16, 8))
                .shadow(ui.visuals().popup_shadow)
        };
        if let Some(j) = &self.job {
            let wait = 0.15 - j.since.elapsed().as_secs_f32();
            if wait > 0.0 {
                ctx.request_repaint_after_secs(wait);
            } else {
                let mut stop = false;
                let at = pos2(screen.center().x, high);
                Area::new(Id::unique("job")).order(Order::Foreground).pivot(Align2::CENTER_TOP).fixed_pos(at).show(ctx, |ui| {
                    card(ui).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_min_height(32.0);
                            ui.spacing_mut().item_spacing.x = 12.0;
                            ui.label(RichText::new(&j.name).size(13.5));
                            let (r, _) = ui.allocate_exact_size(vec2(150.0, 5.0), Sense::hover());
                            ui.painter().rect_filled(r, 3.0, t.hover);
                            let full = Rect::from_min_size(r.min, vec2(r.width() * j.done(), r.height()));
                            ui.painter().rect_filled(full, 3.0, t.accent);
                            stop = w::icon(ui, &t, icons::X, false, true, "stop").clicked();
                        });
                    });
                });
                ctx.request_repaint_after_secs(0.05);
                if stop {
                    self.job = None;
                }
            }
        } else if let Some((text, bad, since)) = &mut self.toast {
            let now = ctx.input(|i| i.time);
            let age = (now - *since.get_or_insert(now)) as f32;
            let life = if *bad { 6.0 } else { 2.6 };
            if age < life {
                let show = ((age / 0.12).min((life - age) / 0.25)).clamp(0.0, 1.0);
                let at = pos2(screen.center().x, high - 8.0 * (1.0 - show));
                Area::new(Id::unique("toast")).order(Order::Foreground).interactable(false).pivot(Align2::CENTER_TOP).fixed_pos(at).show(
                    ctx,
                    |ui| {
                        ui.set_opacity(show);
                        card(ui).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if *bad {
                                    ui.label(RichText::new(icons::WARNING).size(16.0).color(t.wave[0]));
                                }
                                ui.label(RichText::new(&*text).size(13.5));
                            });
                        });
                    },
                );
                ctx.request_repaint_after_secs(if age < 0.15 || age > life - 0.3 { 0.0 } else { life - 0.3 - age });
            } else {
                self.toast = None;
            }
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let p = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::unique("drop")));
            p.rect_filled(screen, 0.0, t.bg.gamma_multiply(0.8));
            p.rect_stroke(screen.shrink(18.0), CornerRadius::same(16), Stroke::new(2.0, t.accent), StrokeKind::Inside);
            p.text(screen.center(), Align2::CENTER_CENTER, "let go to open it", egui::FontId::new(26.0, theme::bold()), t.text);
        }
        self.questions(ctx);
        if self.help {
            let m = egui::Modal::new(Id::unique("help")).frame(card_frame(&t)).show(ctx, |ui| help(ui, &t));
            if m.should_close() {
                self.help = false;
            }
        }
    }

    fn questions(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.leave == Some(Leave::Window) && !self.unsaved() {
            // it only had to wait for the file
            return self.close(ctx);
        }
        let t = self.theme;
        let recorded = self.ask.as_ref().is_some_and(|new| new.recorded);
        let (title, text, answers) = match (self.leave, &self.ask) {
            (Some(_), _) => {
                let text =
                    if self.saving && self.job.is_some() { "a file is still being saved." } else { "your changes are not saved yet." };
                ("close without saving?", text.to_string(), vec!["keep editing", "close anyway"])
            }
            (None, Some(new)) => {
                let selected = self.doc.as_ref().is_some_and(|d| d.sel.is_some());
                let here = if selected { "after the selection" } else { "at the cursor" };
                let no = if recorded { "throw it away" } else { "cancel" };
                let text = format!("{}, {}", new.name, span(new.track.seconds()));
                ("where should it go?", text, vec![here, "at the end", "on its own", no])
            }
            _ => return,
        };
        let mut pick = None;
        let m = egui::Modal::new(Id::unique("ask")).frame(card_frame(&t)).show(ctx, |ui| {
            ui.set_max_width(ctx.content_rect().width() - 64.0);
            ui.label(RichText::new(title).font(egui::FontId::new(18.0, theme::bold())));
            ui.add_space(2.0);
            ui.label(RichText::new(text).size(13.5).color(t.soft));
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                for (i, label) in answers.iter().enumerate() {
                    if w::button(ui, &t, "", label, i == 0).clicked() || i == 0 && enter(ui) {
                        pick = Some(i);
                    }
                }
            });
        });
        // a click next to the question means no, but nobody should lose a recording that way
        let no = answers.len() - 1;
        if pick.is_none() && m.should_close() && self.leave.is_none() && !recorded {
            pick = Some(no);
        }
        match (self.leave, pick) {
            (Some(_), None) if m.should_close() => self.leave = None,
            (_, None) => {}
            (Some(_), Some(0)) => self.leave = None,
            (Some(Leave::File), _) => {
                self.leave = None;
                if let Some(new) = self.ask.take() {
                    self.show_new(ctx, new);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            (Some(Leave::Window), _) => self.close(ctx),
            (None, Some(2)) if self.doc.as_ref().is_some_and(Doc::changed) => self.leave = Some(Leave::File),
            (None, Some(i)) => {
                let (Some(new), Some(d)) = (self.ask.take(), &self.doc) else { return };
                let at = match i {
                    0 => d.sel.as_ref().map_or(d.cursor, |s| s.end),
                    1 => d.track.len(),
                    2 => return self.show_new(ctx, new),
                    _ => return,
                };
                self.insert(ctx, new.track, at..at);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn close(&mut self, ctx: &egui::Context) {
        self.leave = None;
        self.may_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for App {
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    fn ui(&mut self, ui: &mut Ui, window: &mut eframe::Frame) {
        self.show(ui);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = self.dialog.0.take() {
            self.dialog.1 = Some(match d {
                Dialog::Open => {
                    let answer = platform::pick(window);
                    Job::start(ui.ctx(), "", |_| async { Ok(Msg::Picked(answer.await.ok_or(Fail::Stopped)?.into())) })
                }
                Dialog::Save(name, what) => {
                    let answer = platform::ask_where(window, &name, what.to.ending());
                    Job::start(ui.ctx(), "", |_| async { Ok(Msg::SaveTo(answer.await.ok_or(Fail::Stopped)?.into(), what)) })
                }
            });
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let colours = match self.theme.dark {
            // nobody picked these
            _ if self.follow => "",
            true if self.desktop.is_none() => "",
            true => "dark",
            false => "light",
        };
        storage.set_string("colours", colours.into());
        storage.set_string("model", self.text.choice.name().into());
    }

    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(&mut *self)
    }
}

/// a phone on its side, for example. there the sound needs all the room.
fn low(ctx: &egui::Context) -> bool {
    ctx.content_rect().height() < 360.0
}

fn card_frame(t: &Theme) -> Frame {
    Frame::new().fill(t.panel).stroke(Stroke::new(1.0, t.line)).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(20))
}

/// a small window hanging off a button
fn panel(t: &Theme, r: &egui::Response, open: &mut bool, side: RectAlign, width: f32, inside: impl FnOnce(&mut Ui)) {
    Popup::from_response(r)
        .open_bool(open)
        .align(side)
        .gap(10.0)
        .width(width)
        .frame(card_frame(t).inner_margin(Margin::same(14)))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.set_width(width - 28.0);
            inside(ui);
        });
}

/// enter does the main thing, unless the tab key went to another one
fn enter(ui: &Ui) -> bool {
    ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(Key::Enter))
}

/// `true` means only listen to it
fn apply_row(ui: &mut Ui, t: &Theme, everything: bool, listen: bool) -> Option<bool> {
    let mut hit = None;
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if w::button(ui, t, "", if everything { "apply to all" } else { "apply" }, true).clicked() || enter(ui) {
            hit = Some(false);
        }
        if listen && w::button(ui, t, icons::HEADPHONES, "listen", false).clicked() {
            hit = Some(true);
        }
    });
    hit
}

fn line(ui: &mut Ui, t: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(13.0, 30.0), Sense::hover());
    ui.painter().line_segment([r.center_top(), r.center_bottom()], Stroke::new(1.0, t.line));
}

fn keys(k: &str) -> String {
    if cfg!(target_os = "macos") { format!("{} {k}", icons::COMMAND) } else { format!("ctrl {k}") }
}

fn help(ui: &mut Ui, t: &Theme) {
    ui.set_width(580.0_f32.min(ui.ctx().content_rect().width() - 60.0));
    ui.label(RichText::new("keys and gestures").font(egui::FontId::new(18.0, theme::bold())));
    ui.add_space(10.0);
    let all: Vec<(String, &str)> = [
        ("drag", "select"),
        ("double click", "select a phrase"),
        ("scroll", "zoom"),
        ("swipe sideways", "move along"),
        ("space", "play or pause"),
        ("L", "loop"),
        ("R", "record"),
        ("home", "back to the start"),
        ("del", "delete"),
        ("K", "keep only this part"),
        ("M", "silence"),
        ("I  O", "fade in, fade out"),
        ("+  -  0", "zoom in, out, all"),
        ("Z", "zoom to the selection"),
        ("S", "spectrum"),
        ("W", "write down what is said"),
        ("arrows", "move the cursor"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), *b))
    .chain([(keys("X C V"), "cut, copy, paste"), (keys("Z"), "undo"), (keys("O"), "open"), (keys("S"), "save")])
    .collect();
    let half = all.len().div_ceil(2);
    ui.columns(2, |cols| {
        for (i, (k, what)) in all.iter().enumerate() {
            let ui = &mut cols[i / half];
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(122.0, 22.0), Sense::hover());
                ui.painter().text(r.left_center(), Align2::LEFT_CENTER, k, mono(12.5), t.accent);
                ui.label(RichText::new(*what).size(13.5).color(t.text));
            });
        }
    });
    ui.add_space(12.0);
    let text = format!("{}  version {}, the code is on github", icons::GITHUB_LOGO, env!("CARGO_PKG_VERSION"));
    ui.hyperlink_to(RichText::new(text).size(12.5).color(t.soft), HOME);
}

/// a few bars of a waveform with a clean cut through them
pub fn logo(p: &egui::Painter, r: Rect, t: &Theme) {
    let h = [0.34, 0.74, 1.0, 0.86, 0.52];
    let step = r.width() / h.len() as f32;
    let cut = Cut { at: 0.56, lean: 0.62, gap: step * 0.42, slip: step * 0.5 };
    bars(p, r, t, &h, step * 0.66, &cut);
}

struct Cut {
    /// where it goes through the middle, from 0 to 1
    at: f32,
    lean: f32,
    gap: f32,
    /// how far one side has slid along the cut
    slip: f32,
}

fn bars(p: &egui::Painter, r: Rect, t: &Theme, h: &[f32], thick: f32, cut: &Cut) {
    let step = r.width() / h.len() as f32;
    let (mid, round) = (r.center().y, thick / 2.0);
    let through = pos2(r.left() + r.width() * cut.at, mid);
    let along = vec2(cut.lean.sin(), -cut.lean.cos());
    let across = vec2(cut.lean.cos(), cut.lean.sin());
    for (i, v) in h.iter().enumerate() {
        let x = r.left() + step * (i as f32 + 0.5);
        let half = (v * r.height() / 2.0 - round).max(0.0);
        let n = (round * 1.5).clamp(5.0, 48.0) as usize;
        let cap = |y: f32, from: f32| {
            (0..=n).map(move |k| {
                let a = std::f32::consts::PI * (from + k as f32 / n as f32);
                pos2(x + round * a.cos(), y + round * a.sin())
            })
        };
        let bar: Vec<Pos2> = cap(mid - half, 1.0).chain(cap(mid + half, 0.0)).collect();
        let color = t.along(i as f32 / (h.len() - 1).max(1) as f32);
        for side in [-1.0, 1.0] {
            let part = keep(&bar, through + across * (cut.gap / 2.0 * side), across * side);
            let (lo, hi) = part.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q.y), b.max(q.y)));
            // crumbs would only look like dirt
            if hi - lo > thick * 0.8 {
                let move_by = along * (-side * cut.slip / 2.0);
                p.add(egui::Shape::convex_polygon(part.iter().map(|q| *q + move_by).collect(), color, Stroke::NONE));
            }
        }
    }
}

/// the part of a shape on one side of a line
fn keep(shape: &[Pos2], at: Pos2, side: egui::Vec2) -> Vec<Pos2> {
    let depth = |q: Pos2| (q - at).dot(side);
    let mut out = vec![];
    for (i, a) in shape.iter().enumerate() {
        let b = &shape[(i + 1) % shape.len()];
        let (da, db) = (depth(*a), depth(*b));
        if da >= 0.0 {
            out.push(*a);
        }
        if (da < 0.0) != (db < 0.0) {
            out.push(*a + (*b - *a) * (da / (da - db)));
        }
    }
    out
}
