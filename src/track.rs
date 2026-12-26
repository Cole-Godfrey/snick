//! the thing being edited: a list of pieces, each pointing at part of a source.
//! cutting or pasting only changes the list, so it takes no time however long the sound is,
//! and undo is just keeping the old list.

use crate::audio::{Bin, Source, Sum};
use std::{ops::Range, sync::Arc};

/// the moment of a file that a sample comes from, so that its picture and the words in it can be cut like the sound
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scene {
    /// which file
    pub film: u32,
    /// in seconds, and how much later the next sample is
    pub at: f64,
    pub step: f64,
}

/// a number for a file that was just opened
pub fn film() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Scene {
    fn later(self, samples: usize) -> Scene {
        Scene { at: self.at + samples as f64 * self.step, ..self }
    }
}

/// whether `b` goes on where `a` is after some samples
fn goes_on(a: Option<Scene>, samples: usize, b: Option<Scene>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let near = |x: f64, y: f64, by: f64| (x - y).abs() < a.step * by;
            a.film == b.film && near(a.step, b.step, 1e-6) && near(a.later(samples).at, b.at, 0.5)
        }
        (None, None) => true,
        _ => false,
    }
}

#[derive(Clone)]
pub struct Piece {
    /// nothing means silence
    pub src: Option<Arc<Source>>,
    pub from: usize,
    pub len: usize,
    pub scene: Option<Scene>,
}

impl Piece {
    fn end(&self) -> usize {
        self.from + self.len
    }

    fn follows(&self, a: &Piece) -> bool {
        let same = match (&a.src, &self.src) {
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) && a.end() == self.from,
            (None, None) => true,
            _ => false,
        };
        same && goes_on(a.scene, a.len, self.scene)
    }

    /// a sample counted from the start of the piece. it may lie outside of the piece,
    /// because joints are smoothed with the sound around them.
    fn at(&self, ch: usize, i: isize) -> f32 {
        self.src.as_ref().map_or(0.0, |s| s.get(ch, self.from as isize + i))
    }
}

#[derive(Clone)]
pub struct Track {
    pub rate: u32,
    pub channels: usize,
    pieces: Arc<Vec<Piece>>,
    /// where each piece begins, and the total length at the end
    starts: Arc<Vec<usize>>,
}

impl Track {
    pub fn new(rate: u32, channels: usize, pieces: Vec<Piece>) -> Self {
        let mut list: Vec<Piece> = Vec::with_capacity(pieces.len());
        for p in pieces {
            if p.len == 0 {
                continue;
            }
            match list.last_mut() {
                Some(l) if p.follows(l) => l.len += p.len,
                _ => list.push(p),
            }
        }
        let mut starts = Vec::with_capacity(list.len() + 1);
        let mut n = 0;
        for p in &list {
            starts.push(n);
            n += p.len;
        }
        starts.push(n);
        Track { rate, channels, pieces: Arc::new(list), starts: Arc::new(starts) }
    }

    pub fn from_source(src: Source) -> Self {
        let (rate, channels, len) = (src.rate, src.channels(), src.len());
        Track::new(rate, channels, vec![Piece { src: Some(Arc::new(src)), from: 0, len, scene: None }])
    }

    pub fn silence(rate: u32, channels: usize, len: usize) -> Self {
        Track::new(rate, channels, vec![Piece { src: None, from: 0, len, scene: None }])
    }

    pub fn len(&self) -> usize {
        *self.starts.last().unwrap()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn seconds(&self) -> f64 {
        self.len() as f64 / self.rate as f64
    }

    pub fn pieces(&self) -> usize {
        self.pieces.len()
    }

    pub fn sources(&self) -> impl Iterator<Item = &Arc<Source>> {
        self.pieces.iter().filter_map(|p| p.src.as_ref())
    }

    /// true when 16 bits are enough for everything in it
    pub fn tight(&self) -> bool {
        self.sources().all(|s| s.tight())
    }

    /// true when nothing was edited, so there is nothing to lose
    pub fn same_as(&self, other: &Track) -> bool {
        Arc::ptr_eq(&self.pieces, &other.pieces)
    }

    fn piece_at(&self, pos: usize) -> usize {
        self.starts.partition_point(|&s| s <= pos).saturating_sub(1)
    }

    fn cut_pieces(&self, r: Range<usize>, out: &mut Vec<Piece>) {
        let r = r.start.min(self.len())..r.end.min(self.len());
        if r.is_empty() {
            return;
        }
        for i in self.piece_at(r.start)..self.pieces.len() {
            let (p, at) = (&self.pieces[i], self.starts[i]);
            if at >= r.end {
                break;
            }
            let a = r.start.max(at) - at;
            let b = r.end.min(at + p.len) - at;
            out.push(Piece { src: p.src.clone(), from: p.from + a, len: b - a, scene: p.scene.map(|s| s.later(a)) });
        }
    }

    /// what is left of the piece a sample is in and all that follow: how long they are, and which moment they start with
    fn scenes_from(&self, at: usize) -> impl Iterator<Item = (usize, Option<Scene>)> {
        let list = self.pieces.iter().zip(self.starts.iter()).skip(self.piece_at(at));
        list.map(move |(p, &start)| {
            let gone = at.saturating_sub(start).min(p.len);
            (p.len - gone, p.scene.map(|s| s.later(gone)))
        })
    }

    /// what a video shows at some sample: the moment, for how many samples it goes on from there,
    /// and where it jumps to then. where the track has nothing of the video, the picture before it stays.
    pub fn moment(&self, at: usize, film: u32) -> Option<(Scene, usize, Option<Scene>)> {
        let at = at.min(self.len().checked_sub(1)?);
        let mine = |s: Option<Scene>| s.filter(|s| s.film == film);
        let mut all = self.scenes_from(at);
        let (mut len, now) = all.next()?;
        let mut then = None;
        for (n, scene) in all {
            if !goes_on(mine(now), len, mine(scene)) {
                then = mine(scene);
                break;
            }
            len += n;
        }
        let still = |s: Scene| Scene { step: 0.0, ..s };
        let before = || self.pieces[..self.piece_at(at)].iter().rev().find_map(|p| Some(still(mine(p.scene)?.later(p.len - 1))));
        Some((mine(now).or_else(before).or(then.map(still))?, len, then))
    }

    /// which moments of a video a range belongs to: for how many samples, and from where
    pub fn scenes(&self, r: Range<usize>) -> Vec<(usize, Option<Scene>)> {
        let (mut pieces, mut out) = (vec![], Vec::<(usize, Option<Scene>)>::new());
        self.cut_pieces(r, &mut pieces);
        for p in pieces {
            match out.last_mut() {
                Some((n, scene)) if goes_on(*scene, *n, p.scene) => *n += p.len,
                _ => out.push((p.len, p.scene)),
            }
        }
        out
    }

    /// the sound of a whole file, with every sample knowing where in it that was
    pub fn marked(&self, film: u32) -> Track {
        self.with_scenes([(self.len(), Some(Scene { film, at: 0.0, step: 1.0 / self.rate as f64 }))])
    }

    /// the same sound, belonging to other moments
    pub fn with_scenes(&self, scenes: impl IntoIterator<Item = (usize, Option<Scene>)>) -> Track {
        let (mut list, mut at) = (vec![], 0);
        for (n, scene) in scenes {
            let begin = list.len();
            self.cut_pieces(at..at + n, &mut list);
            let mut done = 0;
            for p in &mut list[begin..] {
                p.scene = scene.map(|s| s.later(done));
                done += p.len;
            }
            at += n;
        }
        self.cut_pieces(at..self.len(), &mut list);
        Track::new(self.rate, self.channels, list)
    }

    pub fn slice(&self, r: Range<usize>) -> Track {
        self.join(&[(self, r)])
    }

    /// `r` swapped for another track. with an empty `r` this inserts, with an empty track it removes.
    pub fn replace(&self, r: Range<usize>, with: &Track) -> Track {
        self.join(&[(self, 0..r.start), (with, 0..with.len()), (self, r.end..self.len())])
    }

    pub fn remove(&self, r: Range<usize>) -> Track {
        self.join(&[(self, 0..r.start), (self, r.end..self.len())])
    }

    /// `ranges` must be in order and must not overlap
    pub fn remove_all(&self, ranges: &[Range<usize>]) -> Track {
        let mut keep = vec![];
        let mut at = 0;
        for r in ranges {
            keep.push((self, at..r.start));
            at = r.end;
        }
        keep.push((self, at..self.len()));
        self.join(&keep)
    }

    fn join(&self, parts: &[(&Track, Range<usize>)]) -> Track {
        let mut list = vec![];
        for (t, r) in parts {
            t.cut_pieces(r.clone(), &mut list);
        }
        Track::new(self.rate, self.channels, list)
    }

    /// how many samples on each side of a joint are blended, so that cuts do not click
    fn blend(&self, a: &Piece, b: &Piece) -> usize {
        (self.rate as usize / 350).min(a.len / 2).min(b.len / 2)
    }

    /// copies samples starting at `at`. past the end it gives silence.
    pub fn read(&self, ch: usize, at: usize, out: &mut [f32]) {
        out.fill(0.0);
        let end = (at + out.len()).min(self.len());
        if at >= end {
            return;
        }
        let ch = ch.min(self.channels - 1);
        let first = self.piece_at(at);
        for i in first..self.pieces.len() {
            let (p, begin) = (&self.pieces[i], self.starts[i]);
            if begin >= end {
                break;
            }
            let (a, b) = (at.max(begin), end.min(begin + p.len));
            if let Some(s) = &p.src {
                s.copy(ch, p.from + (a - begin), &mut out[a - at..b - at]);
            }
        }
        // go over the joints that touch this stretch
        for j in first..=self.pieces.len() {
            let joint = if j < self.pieces.len() { self.starts[j] } else { self.len() };
            if joint > end + self.rate as usize {
                break;
            }
            self.smooth(ch, j, at, &mut out[..end - at]);
        }
    }

    fn smooth(&self, ch: usize, j: usize, at: usize, out: &mut [f32]) {
        let joint = self.starts[j];
        let mut each = |half: usize, f: &dyn Fn(isize, f32) -> Option<f32>| {
            let lo = joint.saturating_sub(half).max(at);
            let hi = (joint + half).min(at + out.len());
            for i in lo..hi {
                let t = i as isize - joint as isize;
                if let Some(v) = f(t, (t as f32 + half as f32 + 0.5) / (2.0 * half as f32)) {
                    out[i - at] = v;
                }
            }
        };
        let left = j.checked_sub(1).map(|i| &self.pieces[i]);
        let right = self.pieces.get(j);
        match (left, right) {
            (Some(a), Some(b)) => each(self.blend(a, b), &|t, w| Some(a.at(ch, a.len as isize + t) * (1.0 - w) + b.at(ch, t) * w)),
            // the very start and end fade when they were cut out of the middle of something
            (None, Some(b)) if b.src.is_some() && b.from > 0 => {
                let half = (self.rate as usize / 500).min(b.len);
                each(half, &|t, _| (t >= 0).then(|| b.at(ch, t) * t as f32 / half as f32));
            }
            (Some(a), None) if a.src.as_ref().is_some_and(|s| a.end() < s.len()) => {
                let half = (self.rate as usize / 500).min(a.len);
                each(half, &|t, _| (t < 0).then(|| a.at(ch, a.len as isize + t) * -t as f32 / half as f32));
            }
            _ => {}
        }
    }

    /// all channels of a range, as plain lists
    pub fn render(&self, r: Range<usize>) -> Vec<Vec<f32>> {
        (0..self.channels)
            .map(|c| {
                let mut v = vec![0.0; r.len()];
                self.read(c, r.start, &mut v);
                v
            })
            .collect()
    }

    pub fn overview(&self, ch: usize, r: Range<usize>) -> Bin {
        let mut sum = Sum::default();
        self.sum(ch, r, &mut sum);
        sum.bin()
    }

    fn sum(&self, ch: usize, r: Range<usize>, sum: &mut Sum) {
        let end = r.end.min(self.len());
        if r.start >= end {
            return;
        }
        for i in self.piece_at(r.start)..self.pieces.len() {
            let (p, begin) = (&self.pieces[i], self.starts[i]);
            if begin >= end {
                break;
            }
            let (a, b) = (r.start.max(begin), end.min(begin + p.len));
            match &p.src {
                Some(s) => {
                    let edge = a == begin || b == begin + p.len;
                    s.sum(ch, p.from + a - begin, p.from + b - begin, edge, sum);
                }
                None => sum.add(&Bin::SILENT, b - a),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(from: usize, n: usize) -> Track {
        Track::from_source(Source::new(1000, vec![(from..from + n).map(|i| i as f32).collect()]))
    }

    /// samples far enough from joints to be untouched by the blending
    fn check(t: &Track, want: &[f32]) {
        assert_eq!(t.len(), want.len());
        let got = &t.render(0..t.len())[0];
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            let near = t.starts.iter().any(|&s| s.abs_diff(i) <= 3);
            assert!(near || g == w, "sample {i}: {g} instead of {w}");
        }
    }

    #[test]
    fn edits_match_a_plain_list() {
        let mut t = ramp(0, 5000);
        let mut v: Vec<f32> = (0..5000).map(|i| i as f32).collect();
        let mut seed = 7usize;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
            seed / 7 % n.max(1)
        };
        for step in 0..300 {
            let a = rnd(v.len());
            let b = (a + rnd(200)).min(v.len());
            match rnd(4) {
                0 => {
                    t = t.remove(a..b);
                    v.drain(a..b);
                }
                1 => {
                    let new = ramp(step * 10_000, 50 + rnd(100));
                    v.splice(a..a, new.render(0..new.len())[0].iter().copied());
                    t = t.replace(a..a, &new);
                }
                2 => {
                    let clip = t.slice(a..b);
                    let at = rnd(v.len());
                    let copy: Vec<f32> = v[a..b].to_vec();
                    v.splice(at..at, copy);
                    t = t.replace(at..at, &clip);
                }
                _ => {
                    t = t.replace(a..b, &Track::silence(1000, 1, b - a));
                    v[a..b].fill(0.0);
                }
            }
            assert_eq!(t.len(), v.len(), "step {step}");
        }
        check(&t, &v);
    }

    #[test]
    fn untouched_sound_reads_back_exactly() {
        let t = ramp(5, 4000);
        assert_eq!(t.render(0..4000)[0], (5..4005).map(|i| i as f32).collect::<Vec<_>>());
        // cutting and putting the same part back leaves no trace
        let again = t.remove(1000..2000).replace(1000..1000, &t.slice(1000..2000));
        assert_eq!(again.pieces(), 1);
        assert_eq!(again.render(0..4000), t.render(0..4000));
    }

    #[test]
    fn reading_in_blocks_gives_the_same_as_reading_at_once() {
        let t = ramp(0, 3000).remove(500..900).remove(1200..1250).slice(100..2400);
        let whole = t.render(0..t.len());
        let mut parts = vec![];
        for at in (0..t.len()).step_by(77) {
            parts.extend_from_slice(&t.render(at..(at + 77).min(t.len()))[0]);
        }
        assert_eq!(whole[0], parts);
    }

    #[test]
    fn cuts_do_not_click() {
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.02).sin() * 0.8).collect();
        let t = Track::from_source(Source::new(48_000, vec![tone]));
        let cut = t.remove(10_000..20_078).slice(3_000..30_000);
        let x = &cut.render(0..cut.len())[0];
        let jump = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        // the tone itself moves by up to 0.016 per sample
        assert!(jump < 0.03, "biggest jump {jump}");
        assert!(x[0].abs() < 0.02 && x[x.len() - 1].abs() < 0.02);
    }

    #[test]
    fn overview_follows_edits() {
        let mut x = vec![0.1f32; 40_000];
        x[20_000] = 1.0;
        let t = Track::from_source(Source::new(1000, vec![x]));
        assert_eq!(t.overview(0, 0..40_000).hi, 1.0);
        assert_eq!(t.remove(19_000..21_000).overview(0, 0..38_000).hi, 0.1);
        assert_eq!(t.replace(0..40_000, &Track::silence(1000, 1, 40_000)).overview(0, 0..40_000), Bin::SILENT);
    }
}
