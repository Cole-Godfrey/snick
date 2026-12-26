//! an open file: the track, what is selected, and everything that can be undone

use crate::{movie::Film, tags::Tags, track::Track, wave::View, words::Script};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

/// how much sound may be kept in memory before the oldest steps are forgotten
const ROOM: u64 = if cfg!(target_arch = "wasm32") { 2 << 30 } else { 8 << 30 };

#[derive(Clone)]
struct Step {
    what: &'static str,
    track: Track,
    sel: Option<Range<usize>>,
    cursor: usize,
}

pub struct Doc {
    pub name: String,
    pub tags: Arc<Tags>,
    /// the video this is the sound of
    pub film: Option<Arc<Film>>,
    pub track: Track,
    pub sel: Option<Range<usize>>,
    pub cursor: usize,
    /// nothing while everything is on screen, so that it stays that way
    pub view: Option<View>,
    /// where the view is flying from and to, and since when
    pub flight: Option<(View, View, f64)>,
    pub version: u64,
    /// what is said, as far as it was written down, with a new number whenever that changes
    pub script: Script,
    pub script_version: u64,
    undo: Vec<Step>,
    redo: Vec<Step>,
    saved: Track,
}

impl Doc {
    pub fn new(name: impl Into<String>, track: Track) -> Self {
        let tags = track.sources().next().map(|s| s.tags.clone()).unwrap_or_default();
        Doc {
            name: name.into(),
            tags,
            film: None,
            saved: track.clone(),
            track,
            sel: None,
            cursor: 0,
            view: None,
            flight: None,
            version: next_version(),
            script: Script::default(),
            script_version: 0,
            undo: vec![],
            redo: vec![],
        }
    }

    /// what the effects work on
    pub fn target(&self) -> Range<usize> {
        self.sel.clone().unwrap_or(0..self.track.len())
    }

    pub fn select(&mut self, a: usize, b: usize) {
        let len = self.track.len();
        let (a, b) = (a.min(b).min(len), a.max(b).min(len));
        self.sel = (b > a).then_some(a..b);
        if self.sel.is_some() {
            self.cursor = a;
        }
    }

    fn step(&self, what: &'static str) -> Step {
        Step { what, track: self.track.clone(), sel: self.sel.clone(), cursor: self.cursor }
    }

    pub fn edit(&mut self, what: &'static str, track: Track, sel: Option<Range<usize>>, cursor: usize) {
        // a cut only points at sound that is there already, so there is nothing to count
        let old: HashSet<_> = self.track.sources().map(Arc::as_ptr).collect();
        let more = track.sources().any(|s| !old.contains(&Arc::as_ptr(s)));
        self.undo.push(self.step(what));
        self.redo.clear();
        self.set(Step { what, track, sel, cursor });
        while more && self.undo.len() > 1 && self.bytes() > ROOM {
            self.undo.remove(0);
        }
    }

    fn bytes(&self) -> u64 {
        let all = self.undo.iter().map(|s| &s.track).chain([&self.track, &self.saved]);
        all.flat_map(Track::sources).map(|s| (Arc::as_ptr(s), s.bytes() as u64)).collect::<HashMap<_, _>>().values().sum()
    }

    fn set(&mut self, s: Step) {
        self.track = s.track;
        self.sel = s.sel.filter(|r| r.end <= self.track.len() && !r.is_empty());
        self.cursor = s.cursor.min(self.track.len());
        self.version = next_version();
    }

    pub fn undo(&mut self) -> Option<&'static str> {
        let s = self.undo.pop()?;
        self.redo.push(self.step(s.what));
        let what = s.what;
        self.set(s);
        Some(what)
    }

    pub fn redo(&mut self) -> Option<&'static str> {
        let s = self.redo.pop()?;
        self.undo.push(self.step(s.what));
        let what = s.what;
        self.set(s);
        Some(what)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn changed(&self) -> bool {
        !self.track.same_as(&self.saved)
    }

    /// `track` is on the disk now. there may have been more edits since, or even another file.
    pub fn mark_saved(&mut self, track: Track) {
        let steps = self.undo.iter().chain(&self.redo).map(|s| &s.track);
        if steps.chain([&self.track]).any(|t| t.same_as(&track)) {
            self.saved = track;
        }
    }

    /// the name without its ending
    pub fn stem(&self) -> &str {
        self.name.rsplit_once('.').map_or(&self.name, |(a, b)| if b.len() <= 4 && !a.is_empty() { a } else { &self.name })
    }
}

/// every version of every track gets its own number, so pictures of old ones are never reused
fn next_version() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;

    #[test]
    fn undo_goes_all_the_way_back_and_forward() {
        let t = Track::from_source(Source::new(1000, vec![(0..1000).map(|i| i as f32 / 1000.0).collect()]));
        let mut d = Doc::new("a.long.name.wav", t.clone());
        assert_eq!(d.stem(), "a.long.name");
        d.select(700, 200);
        assert_eq!(d.sel, Some(200..700));
        d.edit("cut", d.track.remove(200..700), None, 200);
        d.edit("cut", d.track.remove(0..100), None, 0);
        assert_eq!((d.track.len(), d.changed()), (400, true));
        assert_eq!(d.undo(), Some("cut"));
        assert_eq!((d.track.len(), d.cursor), (500, 200));
        d.undo();
        assert_eq!((d.track.len(), d.sel.clone(), d.changed(), d.can_undo()), (1000, Some(200..700), false, false));
        d.redo();
        d.redo();
        assert_eq!((d.track.len(), d.can_redo()), (400, false));
        d.undo();
        d.edit("silence", t.clone(), None, 0);
        assert!(!d.can_redo());
    }

    #[test]
    fn only_what_was_saved_counts_as_saved() {
        let t = |n| Track::from_source(Source::new(1000, vec![vec![0.5; n]]));
        let mut d = Doc::new("a.wav", t(1000));
        d.edit("cut", d.track.remove(0..100), None, 0);
        let saving = d.track.clone();
        d.edit("cut", d.track.remove(0..100), None, 0);
        d.mark_saved(saving);
        assert!(d.changed());
        d.undo();
        assert!(!d.changed());
        let mut other = Doc::new("b.wav", t(500));
        other.mark_saved(d.track.clone());
        assert!(!other.changed());
    }
}
