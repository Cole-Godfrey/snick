//! writes down what is said. this runs whisper by openai, which is two neural networks: one listens to up to half a minute
//! of sound, and the other writes the words down, one after another. the weights come from the files made for whisper.cpp.

use crate::{
    effects::{pauses_between, quiet_voice},
    job::{Fail, Tick},
    track::Track,
};
use rustfft::{FftPlanner, num_complex::Complex};
use std::{borrow::Cow, collections::HashMap, io::Read, ops::Range};

/// samples per second
pub const RATE: u32 = 16_000;
/// how much sound is looked at together, and how much further the next look is
const LOOK: usize = 400;
const HOP: usize = 160;
const BINS: usize = LOOK / 2 + 1;
/// how much it can listen to at once, in looks. the network makes one step out of two.
const LOOKS: usize = 3000;
const STEPS: usize = LOOKS / 2;
/// seconds per step
const STEP: f64 = 0.02;
/// not more words, or pieces of words, come out of that
const MOST: usize = 220;
/// how many weights share a scale and a smallest value
const GROUP: usize = 32;

/// a word, and when it is said, in seconds
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// with a space in front if the language has them
    pub text: String,
    pub from: f64,
    pub to: f64,
}

pub struct Model {
    heads: usize,
    wide: usize,
    /// which part of the spectrum counts for which of the bands
    bands: Vec<f32>,
    ears: [Mix; 2],
    ear_place: Vec<f32>,
    listen: Vec<Layer>,
    heard: Norm,
    pieces: Pieces,
    words: Mix,
    word_place: Vec<f32>,
    write: Vec<Layer>,
    written: Norm,
    /// the heads of the writer that look at the word being said: layer and number
    pointing: Vec<(usize, usize)>,
    ends: Mix,
}

/// the first language in the list
pub const ENGLISH: usize = 0;

/// the writer believes that this was said before. without it, it leaves out most ums and most of what people say twice.
const BEFORE: &str = " Uh, yeah, so, um, I- I was, uh, I was thinking, um, like, you know, the- the thing is, uh, what if, um, we, uh, do it again? \
                      Hmm, um, okay. Uh, right. Yeah, yeah.";
/// but when words are missing for more steps than this, it goes without
const MISLED: usize = 300;
/// with a lower score than this the writer made it up
const UNSURE: f32 = -2.8;

/// everything that can be written: words, pieces of words, and signs that are no text
struct Pieces {
    text: Vec<Vec<u8>>,
    space: usize,
    end: usize,
    start: usize,
    /// the first language, and how many there are
    language: usize,
    languages: usize,
    transcribe: usize,
    /// what comes after this was said before
    past: usize,
    nothing: usize,
    no_times: usize,
    /// what nobody says, like notes and brackets
    never: Vec<usize>,
}

struct Layer {
    own: (Norm, Attention),
    /// how the writer looks at the sound
    sound: Option<(Norm, Attention)>,
    think: (Norm, Mix, Mix),
}

/// every place looks for others that matter to it: it asks, the others have a key, and what fits is mixed
struct Attention {
    ask: Mix,
    key: Mix,
    value: Mix,
    out: Mix,
}

/// every output is a mix of all inputs. there is one row of weights per output, `wide` of them.
struct Mix {
    wide: usize,
    w: Weights,
    b: Vec<f32>,
}

/// brings numbers back to the size they should have
struct Norm {
    w: Vec<f32>,
    b: Vec<f32>,
}

/// weights, packed the way they are in the file or not
enum Weights {
    Plain(Vec<f32>),
    /// a small number for each, and the scale and the smallest value of every group
    Packed(Vec<u8>, Vec<[f32; 2]>),
}

/// what the writer remembers
struct Memory {
    len: usize,
    own: Vec<[Vec<f32>; 2]>,
    sound: Vec<[Vec<f32>; 2]>,
}

fn add(x: &mut [f32], y: &[f32]) {
    x.iter_mut().zip(y).for_each(|(x, y)| *x += y);
}

/// builds a function twice, the second time for intel and amd processors that do eight numbers at once
macro_rules! quick {
    ($(#[$doc:meta])* fn $name:ident($($x:ident: $t:ty),*) $(-> $r:ty)? $body:block) => {
        $(#[$doc])*
        fn $name($($x: $t),*) $(-> $r)? {
            #[inline(always)]
            fn plain($($x: $t),*) $(-> $r)? $body
            #[cfg(target_arch = "x86_64")]
            if is_x86_feature_detected!("avx2") {
                #[target_feature(enable = "avx2")]
                fn eight($($x: $t),*) $(-> $r)? {
                    plain($($x),*)
                }
                // SAFETY: the processor can do it
                return unsafe { eight($($x),*) };
            }
            plain($($x),*)
        }
    };
}

quick! {
fn dot(a: &[f32], b: &[f32]) -> f32 {
    // the compiler does all of these at once
    let mut sums = [0.0f32; 32];
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<32>(), b.as_chunks::<32>());
    let last: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    for (a, b) in a.iter().zip(b) {
        for i in 0..32 {
            sums[i] += a[i] * b[i];
        }
    }
    sums.iter().sum::<f32>() + last
}
}

quick! {
/// the same with packed weights. `sums` are the sums of every group of `x`.
fn packed_dot(x: &[f32], sums: &[f32], q: &[u8], scales: &[[f32; 2]]) -> f32 {
    let (mut all, mut rest) = ([0.0f32; 8], 0.0);
    let (x, q) = (x.as_chunks::<GROUP>().0, q.as_chunks::<GROUP>().0);
    for (((x, sum), q), [by, least]) in x.iter().zip(sums).zip(q).zip(scales) {
        let mut some = [0.0f32; 8];
        for (x, q) in x.as_chunks::<8>().0.iter().zip(q.as_chunks::<8>().0) {
            for i in 0..8 {
                some[i] += x[i] * q[i] as f32;
            }
        }
        for i in 0..8 {
            all[i] += some[i] * by;
        }
        rest += sum * least;
    }
    all.iter().sum::<f32>() + rest
}
}

/// e to the x, close enough, and without anything that keeps the compiler from doing many at once
#[inline(always)]
fn exp(x: f32) -> f32 {
    let x = (x * std::f32::consts::LOG2_E + 127.0).clamp(0.0, 254.0);
    let whole = x as i32;
    let f = x - whole as f32;
    let part = 1.0 + f * (std::f32::consts::LN_2 + f * (0.240_226_5 + f * (0.055_504_1 + f * (0.009_618_1 + f * 0.001_333_4))));
    f32::from_bits((whole as u32) << 23) * part
}

quick! {
/// lets big numbers through and keeps small ones back
fn gelu(x: &mut [f32]) {
    for x in x {
        let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
        let t = 1.0 / (1.0 + 0.327_591_1 * z);
        let tail = t * (0.254_829_6 + t * (-0.284_496_74 + t * (1.421_413_8 + t * (-1.453_152 + t * 1.061_405_4))));
        *x = x.max(0.0) - x.abs() * 0.5 * tail * exp(-z * z);
    }
}
}

quick! {
/// turns scores into how likely each one is
fn chances(x: &mut [f32]) {
    let top = x.iter().fold(f32::MIN, |a, &b| if b > a { b } else { a });
    x.iter_mut().for_each(|x| *x = exp(*x - top));
    let mut sums = [0.0f32; 16];
    x.chunks(16).for_each(|c| add(&mut sums, c));
    let by = 1.0 / sums.iter().sum::<f32>();
    x.iter_mut().for_each(|x| *x *= by);
}
}

fn best(x: impl Iterator<Item = f32>) -> usize {
    x.enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |b| b.0)
}

impl Weights {
    fn len(&self) -> usize {
        match self {
            Weights::Plain(w) => w.len(),
            Weights::Packed(q, _) => q.len(),
        }
    }

    fn plain(&self, r: Range<usize>) -> Cow<'_, [f32]> {
        match self {
            Weights::Plain(w) => Cow::Borrowed(&w[r]),
            Weights::Packed(q, scales) => {
                let mut out = Vec::with_capacity(r.len());
                for (q, [by, least]) in q[r.clone()].as_chunks::<GROUP>().0.iter().zip(&scales[r.start / GROUP..]) {
                    out.extend(q.iter().map(|&q| q as f32 * by + least));
                }
                Cow::Owned(out)
            }
        }
    }
}

impl Mix {
    fn run(&self, x: &[f32]) -> Vec<f32> {
        if x.len() > 16 * self.wide {
            return self.many(&self.w.plain(0..self.w.len()), x);
        }
        let mut out = vec![];
        for x in x.chunks_exact(self.wide) {
            match &self.w {
                Weights::Plain(w) => out.extend(w.chunks_exact(self.wide).map(|w| dot(x, w))),
                Weights::Packed(q, scales) => {
                    let sums: Vec<f32> = x.as_chunks::<GROUP>().0.iter().map(|x| x.iter().sum()).collect();
                    let rows = q.chunks_exact(self.wide).zip(scales.chunks_exact(self.wide / GROUP));
                    out.extend(rows.map(|(q, scales)| packed_dot(x, &sums, q, scales)));
                }
            }
        }
        self.shift(&mut out);
        out
    }

    fn shift(&self, out: &mut [f32]) {
        if !self.b.is_empty() {
            out.chunks_exact_mut(self.b.len()).for_each(|o| add(o, &self.b));
        }
    }

    /// the same for many inputs. `w` are the weights without their packing.
    fn many(&self, w: &[f32], x: &[f32]) -> Vec<f32> {
        let (rows, n) = (x.len() / self.wide, w.len() / self.wide);
        let mut out = vec![0.0; rows * n];
        multiply([rows, self.wide, n], (x, self.wide), (w, 1, self.wide), (&mut out, n));
        self.shift(&mut out);
        out
    }

    /// and in small steps, because a browser freezes otherwise
    async fn slowly(&self, tick: &Tick, x: &[f32]) -> Result<Vec<f32>, Fail> {
        let w = self.w.plain(0..self.w.len());
        let mut out = Vec::with_capacity(x.len() / self.wide * (w.len() / self.wide));
        for x in x.chunks(self.wide * 128) {
            out.extend(self.many(&w, x));
            tick.rest().await?;
        }
        Ok(out)
    }
}

/// `c` becomes `a` times `b`. the numbers next to them say how far it is to the next row, and for `b` to the next number in a row too.
fn multiply([m, k, n]: [usize; 3], a: (&[f32], usize), b: (&[f32], usize, usize), c: (&mut [f32], usize)) {
    let last = |rows: usize, row: usize, columns: usize, column: usize| (rows - 1) * row + (columns - 1) * column;
    if m == 0 || k == 0 || n == 0 {
        return;
    }
    assert!(last(m, a.1, k, 1) < a.0.len() && last(k, b.1, n, b.2) < b.0.len() && last(m, c.1, n, 1) < c.0.len());
    // SAFETY: nothing outside of the three is touched, as the line above makes sure
    unsafe {
        let (a, b, c) = ((a.0.as_ptr(), a.1 as isize), (b.0.as_ptr(), b.1 as isize, b.2 as isize), (c.0.as_mut_ptr(), c.1 as isize));
        matrixmultiply::sgemm(m, k, n, 1.0, a.0, a.1, 1, b.0, b.1, b.2, 0.0, c.0, c.1, 1);
    }
}

impl Norm {
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let n = self.w.len();
        let mut out = x.to_vec();
        for row in out.chunks_exact_mut(n) {
            let mean = row.iter().sum::<f32>() / n as f32;
            row.iter_mut().for_each(|x| *x -= mean);
            let scale = 1.0 / (dot(row, row) / n as f32 + 1e-5).sqrt();
            row.iter_mut().zip(self.w.iter().zip(&self.b)).for_each(|(x, (w, b))| *x = *x * scale * w + b);
        }
        out
    }
}

impl Attention {
    /// `q` asks, and `k` and `v` are what there is. with `past` every place only sees that many and the ones up to itself.
    /// `watch` is told how much each head looks where.
    fn mix(&self, heads: usize, q: &[f32], [k, v]: &[Vec<f32>; 2], past: Option<usize>, watch: &mut dyn FnMut(usize, &[f32])) -> Vec<f32> {
        let wide = self.ask.wide;
        let (each, rows, all) = (wide / heads, q.len() / wide, k.len() / wide);
        let mut out = vec![0.0; q.len()];
        let mut look = vec![0.0; rows * all];
        let scale = 1.0 / (each as f32).sqrt();
        for h in 0..heads {
            let at = h * each;
            multiply([rows, each, all], (&q[at..], wide), (&k[at..], 1, wide), (&mut look, all));
            for (i, row) in look.chunks_exact_mut(all).enumerate() {
                let seen = past.map_or(all, |p| p + i + 1);
                row[..seen].iter_mut().for_each(|x| *x *= scale);
                chances(&mut row[..seen]);
                row[seen..].fill(0.0);
            }
            watch(h, &look);
            multiply([rows, all, each], (&look, all), (&v[at..], wide, 1), (&mut out[at..], wide));
        }
        self.out.run(&out)
    }
}

impl Memory {
    /// back to where nothing was written yet
    fn forget(&mut self) {
        self.len = 0;
        self.own.iter_mut().flatten().for_each(Vec::clear);
    }
}

impl Model {
    /// how loud every band is at every moment of half a minute
    fn spectrum(&self, sound: &[f32]) -> Vec<f32> {
        let bands = self.bands.len() / BINS;
        let fft = FftPlanner::new().plan_fft_forward(LOOK);
        let window: Vec<f32> = (0..LOOK).map(|i| (std::f32::consts::PI * i as f32 / LOOK as f32).sin().powi(2)).collect();
        let mut out = vec![0.0; bands * LOOKS];
        let mut b = vec![Complex::default(); LOOK];
        let mut top = f32::MIN;
        for (t, out) in out.chunks_exact_mut(bands).enumerate() {
            for (i, (b, w)) in b.iter_mut().zip(&window).enumerate() {
                // the first look begins before the sound does, and sees it mirrored
                let at = (t * HOP + i) as isize - LOOK as isize / 2;
                *b = Complex::new(sound.get(at.unsigned_abs()).copied().unwrap_or(0.0) * w, 0.0);
            }
            fft.process(&mut b);
            let power: Vec<f32> = b[..BINS].iter().map(|c| c.norm_sqr()).collect();
            for (out, band) in out.iter_mut().zip(self.bands.as_chunks::<BINS>().0) {
                *out = dot(band, &power).max(1e-10).log10();
                top = top.max(*out);
            }
        }
        out.iter_mut().for_each(|x| *x = (x.max(top - 8.0) + 4.0) / 4.0);
        out
    }

    /// what the listening half makes of the sound
    async fn hear(&self, tick: &Tick, sound: &[f32]) -> Result<Vec<f32>, Fail> {
        let mut x = self.spectrum(sound);
        tick.rest().await?;
        for (ear, by) in self.ears.iter().zip([1, 2]) {
            // each place together with the ones next to it
            let wide = ear.wide / 3;
            let len = x.len() / wide;
            let mut near = vec![0.0; len / by * ear.wide];
            for (t, near) in near.chunks_exact_mut(ear.wide).enumerate() {
                for k in 0..3 {
                    let Some(from) = (t * by + k).checked_sub(1).and_then(|at| x.chunks_exact(wide).nth(at)) else { continue };
                    near.iter_mut().skip(k).step_by(3).zip(from).for_each(|(n, x)| *n = *x);
                }
            }
            x = ear.slowly(tick, &near).await?;
            gelu(&mut x);
        }
        add(&mut x, &self.ear_place);
        for layer in &self.listen {
            let (norm, own) = &layer.own;
            let y = norm.run(&x);
            let q = own.ask.slowly(tick, &y).await?;
            let kv = [own.key.slowly(tick, &y).await?, own.value.slowly(tick, &y).await?];
            for (x, q) in x.chunks_mut(128 * self.wide).zip(q.chunks(128 * self.wide)) {
                add(x, &own.mix(self.heads, q, &kv, None, &mut |_, _| ()));
                tick.rest().await?;
            }
            let (norm, up, down) = &layer.think;
            for x in x.chunks_mut(128 * self.wide) {
                let mut y = up.run(&norm.run(x));
                gelu(&mut y);
                add(x, &down.run(&y));
                tick.rest().await?;
            }
            tick.add(0.75 / self.listen.len() as f32);
        }
        Ok(self.heard.run(&x))
    }

    async fn remember(&self, tick: &Tick, heard: &[f32]) -> Result<Memory, Fail> {
        let mut sound = vec![];
        for (_, look) in self.write.iter().filter_map(|l| l.sound.as_ref()) {
            sound.push([look.key.slowly(tick, heard).await?, look.value.slowly(tick, heard).await?]);
        }
        Ok(Memory { len: 0, own: vec![Default::default(); self.write.len()], sound })
    }

    /// takes in what was written, and gives back what it thinks after each of the pieces.
    /// `watch` is told how much each head of each layer looks at which step of the sound.
    fn follow(&self, m: &mut Memory, pieces: &[usize], watch: &mut dyn FnMut(usize, usize, &[f32])) -> Vec<f32> {
        let wide = self.wide;
        let mut x = vec![];
        for (i, &p) in pieces.iter().enumerate() {
            let begin = x.len();
            x.extend_from_slice(&self.words.w.plain(p * wide..(p + 1) * wide));
            add(&mut x[begin..], &self.word_place[(m.len + i) * wide..]);
        }
        for (l, layer) in self.write.iter().enumerate() {
            let (norm, own) = &layer.own;
            let y = norm.run(&x);
            m.own[l][0].extend(own.key.run(&y));
            m.own[l][1].extend(own.value.run(&y));
            add(&mut x, &own.mix(self.heads, &own.ask.run(&y), &m.own[l], Some(m.len), &mut |_, _| ()));
            if let Some((norm, look)) = &layer.sound {
                let q = look.ask.run(&norm.run(&x));
                add(&mut x, &look.mix(self.heads, &q, &m.sound[l], None, &mut |h, w| watch(l, h, w)));
            }
            let (norm, up, down) = &layer.think;
            let mut y = up.run(&norm.run(&x));
            gelu(&mut y);
            add(&mut x, &down.run(&y));
        }
        m.len += pieces.len();
        self.written.run(&x)
    }

    /// the words in up to half a minute of sound. if it does not know the language yet it finds that out too.
    pub async fn listen(&self, tick: &Tick, sound: &[f32], language: &mut Option<usize>) -> Result<Vec<Word>, Fail> {
        self.closely(tick, sound, language, 3).await
    }

    /// sometimes the writer leaves out a sentence. then this listens to what is before and after a pause there on their own.
    /// if a lot is missing or that didn't help, the writer was misled by what it believes was said before, so it goes without.
    async fn closely(&self, tick: &Tick, sound: &[f32], language: &mut Option<usize>, deep: usize) -> Result<Vec<Word>, Fail> {
        let steps = sound.len() / HOP / 2;
        if steps == 0 || steps > STEPS {
            return Ok(vec![]);
        }
        let heard = self.hear(tick, sound).await?;
        let ends = self.ends.run(&heard[..steps * self.wide]);
        // music and engines end here
        if ends.as_chunks::<3>().0.iter().filter(|e| e[2] > 0.0).count() < 5 {
            return Ok(vec![]);
        }
        let mut memory = self.remember(tick, &heard).await?;
        let s = &self.pieces;
        if s.languages > 0 && language.is_none() {
            let score = self.words.run(&self.follow(&mut memory, &[s.start], &mut |_, _, _| ()));
            *language = Some(best(score[s.language..][..s.languages].iter().copied()));
        }
        let spoken = language.unwrap_or(ENGLISH);
        let mut words = self.write(tick, &mut memory, spoken, if spoken == ENGLISH { BEFORE } else { "" }, &ends).await?;
        let mut missing = hole(&words, &ends);
        let mut believes = spoken == ENGLISH;
        if believes && missing.as_ref().is_some_and(|m| m.len() > MISLED || words.is_empty()) {
            words = self.patch(tick, &mut memory, &ends, words).await?;
            missing = hole(&words, &ends);
            believes = false;
        }
        tick.add(0.25);
        if let Some(cut) = missing.filter(|_| deep > 0 && !words.is_empty()).and_then(|m| pause_near(&m, &ends)) {
            let (before, after) = sound.split_at(cut * 2 * HOP);
            let quiet = tick.part(0.0, 0.0);
            let mut more = Box::pin(self.closely(&quiet, before, language, deep - 1)).await?;
            let rest = Box::pin(self.closely(&quiet, after, language, deep - 1)).await?;
            let ago = cut as f64 * STEP;
            more.extend(rest.into_iter().map(|w| Word { from: w.from + ago, to: w.to + ago, ..w }));
            if more.len() > words.len() {
                words = more;
            }
        }
        if believes && hole(&words, &ends).is_some() {
            words = self.patch(tick, &mut memory, &ends, words).await?;
        }
        Ok(words)
    }

    /// writes everything down again without believing that something was said before, and takes what is missing from there
    async fn patch(&self, tick: &Tick, memory: &mut Memory, ends: &[f32], mut words: Vec<Word>) -> Result<Vec<Word>, Fail> {
        let other = self.write(tick, memory, ENGLISH, "", ends).await?;
        while let Some(missing) = hole(&words, ends) {
            let filled = fill(&words, &other, &missing);
            if filled.len() <= words.len() {
                break;
            }
            words = filled;
        }
        Ok(words)
    }

    /// `ends` is what `when` needs to know about every step
    async fn write(&self, tick: &Tick, memory: &mut Memory, language: usize, before: &str, ends: &[f32]) -> Result<Vec<Word>, Fail> {
        let s = &self.pieces;
        let steps = ends.len() / 3;
        let mut begin = if before.is_empty() { vec![] } else { [vec![s.past], s.find(before)].concat() };
        let head = begin.len();
        begin.push(s.start);
        if s.languages > 0 {
            begin.extend([s.language + language, s.transcribe]);
        }
        begin.push(s.no_times);

        let mut good: Option<(f32, Vec<usize>, Vec<Vec<f32>>)> = None;
        let mut random = 1u32;
        // when something is wrong with the text it tries again, and is a bit more daring every time
        for heat in [0.0, 0.2, 0.4, 0.6, 0.8] {
            memory.forget();
            let mut looks = vec![vec![]; self.pointing.len()];
            let mut watch = |l: usize, h: usize, look: &[f32]| {
                if let Some(k) = self.pointing.iter().position(|x| *x == (l, h)) {
                    looks[k].extend(look.as_chunks::<STEPS>().0.iter().flat_map(|r| &r[..steps]));
                }
            };
            let thought = self.follow(memory, &begin, &mut watch);
            let mut first = self.words.run(&thought[head * self.wide..][..self.wide]);
            chances(&mut first);
            let mut last = thought[thought.len() - self.wide..].to_vec();
            let (mut text, mut sum) = (vec![], 0.0);
            // nobody says more than ten pieces a second
            while text.len() < MOST.min(20 + steps / 5) && !goes_in_circles(&text) {
                let mut next = self.words.run(&last);
                s.never.iter().for_each(|&i| next[i] = f32::MIN);
                if text.is_empty() {
                    (next[s.end], next[s.space]) = (f32::MIN, f32::MIN);
                }
                let mut pick = best(next.iter().copied());
                if heat > 0.0 {
                    let mut warm: Vec<f32> = next.iter().map(|x| x / heat).collect();
                    chances(&mut warm);
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let mut left = random as f32 / u32::MAX as f32;
                    let hit = |x: &f32| {
                        left -= x;
                        left < 0.0
                    };
                    pick = warm.iter().position(hit).unwrap_or(pick);
                }
                chances(&mut next);
                sum += next[pick].max(1e-10).ln();
                if pick == s.end {
                    break;
                }
                text.push(pick);
                last = self.follow(memory, &[pick], &mut watch);
                tick.rest().await?;
            }
            let score = sum / (text.len() + 1) as f32;
            if first[s.nothing] > 0.6 && score < -1.0 {
                good = None;
                break;
            }
            if !goes_in_circles(&text) && good.as_ref().is_none_or(|b| score > b.0) {
                looks.iter_mut().for_each(|l| drop(l.drain(..(begin.len() - 1) * steps)));
                good = Some((score, text, looks));
                if score > -1.0 {
                    break;
                }
            }
        }
        let Some((score, text, looks)) = good else { return Ok(vec![]) };
        // it finds words in every sound, but where no word begins it isn't sure of them
        let begins = ends.iter().step_by(3).copied().fold(f32::MIN, f32::max);
        if begins + 2.0 * score < UNSURE {
            return Ok(vec![]);
        }
        let words = s.words(&text, language);
        let times = when(&words, &pointed(&looks, steps), ends);
        let mut out: Vec<Word> = words.into_iter().zip(times).map(|((text, _), (from, to))| Word { text, from, to }).collect();
        out.retain(|w| somebody_talks(w, ends));
        Ok(out)
    }
}

/// whether it says the same over and over, all the time or now
fn goes_in_circles(x: &[usize]) -> bool {
    [x, &x[x.len().saturating_sub(40)..]].into_iter().any(|x| {
        let mut seen: Vec<&[usize]> = x.windows(3).collect();
        let all = seen.len();
        seen.sort();
        seen.dedup();
        all > 20 && seen.len() * 2 < all
    })
}

/// how much the writer looked at each step while writing each piece, compared with how much it did for the other pieces
fn pointed(looks: &[Vec<f32>], steps: usize) -> Vec<f32> {
    let mut out = vec![0.0; looks.first().map_or(0, Vec::len)];
    for look in looks {
        let mut look = look.clone();
        for r in look.chunks_exact_mut(steps) {
            let by = 1.0 / r.iter().sum::<f32>().max(1e-20);
            r.iter_mut().for_each(|x| *x *= by);
        }
        let n = (look.len() / steps) as f32;
        let (mut mean, mut spread) = (vec![0.0; steps], vec![0.0; steps]);
        look.chunks_exact(steps).for_each(|r| add(&mut mean, r));
        mean.iter_mut().for_each(|x| *x /= n);
        for r in look.chunks_exact(steps) {
            (0..steps).for_each(|t| spread[t] += (r[t] - mean[t]).powi(2) / n);
        }
        for (r, out) in look.chunks_exact_mut(steps).zip(out.chunks_exact_mut(steps)) {
            (0..steps).for_each(|t| r[t] = (r[t] - mean[t]) / spread[t].sqrt().max(1e-20));
            for (t, out) in out.iter_mut().enumerate() {
                let mut near: [f32; 7] = std::array::from_fn(|k| r[(t + k).saturating_sub(3).min(steps - 1)]);
                near.sort_by(f32::total_cmp);
                *out += near[3] / looks.len() as f32;
            }
        }
    }
    out
}

/// when each word begins and ends. `look` says how much the writer looked at each step for each piece, but that is only roughly right.
/// `ends` has three scores per step: whether a word begins there, whether one ends, and whether somebody is talking.
fn when(words: &[(String, usize)], look: &[f32], ends: &[f32]) -> Vec<(f64, f64)> {
    let steps = ends.len() / 3;
    // each word takes a few steps at least, and before, between and after them there can be nothing
    let letters = |w: &(String, usize)| w.0.chars().filter(|c| c.is_alphanumeric()).count();
    let mut least: Vec<usize> = words.iter().map(|w| 3 + letters(w)).collect();
    if least.iter().sum::<usize>() > steps {
        least.fill(1);
    }
    if words.is_empty() || words.len() > steps {
        return vec![(0.0, 0.0); words.len()];
    }
    let mut rows = vec![None];
    let mut looks = vec![0.0; words.len() * steps];
    let mut piece = 0;
    for (i, (_, n)) in words.iter().enumerate() {
        for t in 0..steps {
            // it looks a bit ahead
            let of = (piece..piece + n).map(|p| look[p * steps + t.saturating_sub(2)]);
            looks[i * steps + t] = of.fold(f32::MIN, f32::max);
        }
        piece += n;
        rows.extend(vec![Some(i); least[i]]);
        rows.push(None);
    }
    // the best way through all rows. at each step it stays in its row, goes to the next one, or jumps over a pause.
    let all = rows.len();
    let mut score = vec![f32::MIN; all];
    score[0] = 0.0;
    let mut way = vec![0u8; all * steps];
    for (t, e) in ends.as_chunks::<3>().0.iter().enumerate() {
        let (begin, end, inside) = (e[0] * 0.11, e[1] * 0.1, e[2] * 0.29);
        let before = std::mem::replace(&mut score, vec![f32::MIN; all]);
        for r in 0..all {
            let mut from = [before[r], f32::MIN, f32::MIN];
            let here = match rows[r] {
                None => {
                    if r > 0 {
                        from[1] = before[r - 1] + end;
                    }
                    -inside
                }
                Some(i) => {
                    let first = rows[r - 1].is_none();
                    from[1] = before[r - 1] + if first { begin } else { 0.0 };
                    if first && r > 1 {
                        from[2] = before[r - 2] + begin + end;
                    }
                    inside + 0.0115 * looks[i * steps + t]
                }
            };
            let k = best(from.into_iter());
            way[t * all + r] = k as u8;
            score[r] = (from[k] + here).max(f32::MIN);
        }
    }
    let mut spans = vec![(steps, 0); words.len()];
    let mut r = if score[all - 1] > score[all - 2] { all - 1 } else { all - 2 };
    for t in (0..steps).rev() {
        if let Some(i) = rows[r] {
            spans[i] = (t, spans[i].1.max(t + 1));
        }
        r = r.saturating_sub(way[t * all + r] as usize);
    }
    // the scores around a step tell where in between it is
    let exact = |t: usize, k: usize| {
        let chance = |t: usize| 1.0 / (1.0 + (-ends[t.min(steps - 1) * 3 + k] as f64).exp());
        let (a, b, c) = (chance(t.saturating_sub(1)), chance(t), chance(t + 1));
        (t as f64 + (c - a) / (a + b + c).max(1e-9)) * STEP
    };
    let mut out: Vec<(f64, f64)> = spans.iter().map(|s| (exact(s.0, 0), exact(s.1, 1))).collect();
    for i in 1..out.len() {
        if spans[i - 1].1 >= spans[i].0 {
            let middle = (out[i - 1].1 + out[i].0) / 2.0;
            (out[i - 1].1, out[i].0) = (middle, middle);
        }
    }
    out
}

/// whether anybody talks while this is said. if not, the writer made it up.
fn somebody_talks(w: &Word, ends: &[f32]) -> bool {
    let ends = ends.as_chunks::<3>().0;
    let to = ((w.to / STEP).ceil() as usize).min(ends.len());
    ends[((w.from / STEP) as usize).min(to)..to].iter().any(|e| e[2] > 0.0)
}

/// where somebody talks for longer than the words there can take
fn hole(words: &[Word], ends: &[f32]) -> Option<Range<usize>> {
    let ends = ends.as_chunks::<3>().0;
    let steps = ends.len();
    let step = |secs: f64| ((secs / STEP).round() as usize).min(steps);
    let talk = |from: usize, to: usize| ends[from..to.max(from)].iter().filter(|e| e[2] > 0.0).count();
    // how much talking is too much, and where that is. a digit takes as long to say as about five letters.
    let mut worst = (0, 0, 0);
    let mut at = 0;
    for i in 0..=words.len() {
        let (from, to, letters) = words.get(i).map_or((steps, steps, 0), |w| {
            (step(w.from), step(w.to), w.text.chars().map(|c| if c.is_numeric() { 5 } else { c.is_alphabetic() as usize }).sum())
        });
        worst = worst.max((talk(at, from).saturating_sub(35), at, from)).max((talk(from, to).saturating_sub(45 + 5 * letters), from, to));
        at = to;
    }
    (worst.0 > 0).then_some(worst.1..worst.2)
}

/// the words, and in the hole those from another text
fn fill(words: &[Word], other: &[Word], hole: &Range<usize>) -> Vec<Word> {
    let hole = hole.start as f64 * STEP..hole.end as f64 * STEP;
    let inside = |w: &&Word| hole.contains(&((w.from + w.to) / 2.0));
    let at = words.partition_point(|w| w.from + w.to < 2.0 * hole.start);
    let (before, after) = words.split_at(at);
    before.iter().chain(other.iter().filter(inside)).chain(after.iter().filter(|w| !inside(w))).cloned().collect()
}

/// where it is most quiet in or next to a hole, but not too close to an end
fn pause_near(hole: &Range<usize>, ends: &[f32]) -> Option<usize> {
    let ends = ends.as_chunks::<3>().0;
    let loud = |t: &usize| ends[t - 10..=t + 10].iter().map(|e| e[2]).sum::<f32>();
    let near = hole.start.saturating_sub(75).max(50)..(hole.end + 75).min(ends.len().saturating_sub(50));
    near.min_by(|a, b| loud(a).total_cmp(&loud(b)))
}

impl Pieces {
    /// the longest pieces that make up a text
    fn find(&self, text: &str) -> Vec<usize> {
        let (mut out, mut rest) = (vec![], text.as_bytes());
        while let Some((i, p)) =
            self.text.iter().enumerate().filter(|(_, p)| !p.is_empty() && rest.starts_with(p)).max_by_key(|(_, p)| p.len())
        {
            out.push(i);
            rest = &rest[p.len()..];
        }
        out
    }

    /// puts pieces together to words, and says how many pieces each one has
    fn words(&self, text: &[usize], language: usize) -> Vec<(String, usize)> {
        // chinese, japanese, thai, lao, burmese and cantonese go without
        let spaces = ![1, 7, 30, 77, 87, 99].contains(&language);
        let mut out: Vec<(String, usize)> = vec![];
        let (mut bytes, mut n) = (vec![], 0);
        for &p in text {
            bytes.extend(self.text.get(p).into_iter().flatten());
            n += 1;
            // some letters take more than one piece
            let Ok(new) = std::str::from_utf8(&bytes) else {
                if bytes.len() > 16 {
                    bytes.clear();
                }
                continue;
            };
            let only = |s: &str, of: &str| !s.trim().is_empty() && s.trim().chars().all(|c| of.contains(c));
            let closes = !new.starts_with(' ') && only(new, "\"'.。,，!！?？:：”)]}、…%");
            match out.last_mut() {
                Some((t, k)) if closes || spaces && !new.starts_with(' ') || only(t, "\"'“¿([{-") => {
                    t.push_str(new);
                    *k += n;
                }
                _ => out.push((new.into(), n)),
            }
            bytes.clear();
            n = 0;
        }
        if let Some(w) = out.last_mut() {
            w.1 += n;
        }
        out
    }
}

/// signs for music, for someone else talking and the like. nobody says those.
fn is_note(piece: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(piece) else { return piece.trim_ascii_start().starts_with(&[0xe2, 0x99]) };
    let bare = text.strip_prefix(' ').unwrap_or(text);
    let mut chars = bare.chars();
    match (chars.next(), chars.next()) {
        (Some('\u{2640}'..='\u{267f}'), _) => true,
        (Some(c), None) => "\"#()*+/:;<=>@[\\]^_`{|}~「」『』".contains(c) || text == " -" || text == " '",
        _ => ["<<", ">>", ">>>", "--", "---", "-(", "-[", "('", "(\"", "((", "))", ")))", "[[", "]]", "{{", "}}"].contains(&bare),
    }
}

/// a number with 16 bits
fn half(b: &[u8; 2]) -> f32 {
    let bits = u16::from_le_bytes([b[0], b[1]]) as u32;
    let (sign, up, rest) = (bits >> 15 << 31, bits >> 10 & 31, bits & 1023);
    let size = if up == 0 { rest as f32 * 2f32.powi(-24) } else { f32::from_bits((up + 112) << 23 | rest << 13) };
    if sign > 0 { -size } else { size }
}

fn bytes(r: &mut dyn Read, n: usize) -> Option<Vec<u8>> {
    let mut b = vec![0; n];
    r.read_exact(&mut b).ok()?;
    Some(b)
}

fn number(r: &mut dyn Read) -> Option<usize> {
    usize::try_from(i32::from_le_bytes(bytes(r, 4)?.try_into().ok()?)).ok()
}

fn weights(r: &mut dyn Read, kind: usize, count: usize) -> Option<Weights> {
    Some(match kind {
        0 => Weights::Plain(bytes(r, count * 4)?.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect()),
        1 => Weights::Plain(bytes(r, count * 2)?.as_chunks().0.iter().map(half).collect()),
        // 5 bits each. a group has its scale and its smallest value in front, then the highest bit of each, then the others in pairs.
        7 => {
            let (mut q, mut scales) = (Vec::with_capacity(count), Vec::with_capacity(count / GROUP));
            for _ in 0..count.div_ceil(GROUP * 4096) {
                for b in bytes(r, 24 * (count - q.len()).min(GROUP * 4096) / GROUP)?.as_chunks::<24>().0 {
                    scales.push([half(&[b[0], b[1]]), half(&[b[2], b[3]])]);
                    let high = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                    let low = |i: usize| if i < 16 { b[8 + i] & 15 } else { b[8 + i - 16] >> 4 };
                    q.extend((0..GROUP).map(|i| low(i) | ((high >> i & 1) as u8) << 4));
                }
            }
            Weights::Packed(q, scales)
        }
        _ => return None,
    })
}

/// everything in the file, by its name
struct Parts(HashMap<String, Weights>);

impl Parts {
    fn take(&mut self, name: &str, count: usize) -> Option<Vec<f32>> {
        let Weights::Plain(w) = self.0.remove(name)? else { return None };
        (w.len() == count).then_some(w)
    }

    fn mix(&mut self, name: &str, from: usize, to: usize) -> Option<Mix> {
        let w = self.0.remove(&format!("{name}.weight")).filter(|w| w.len() == from * to)?;
        // the keys go without
        let b = self.take(&format!("{name}.bias"), to).unwrap_or_default();
        Some(Mix { wide: from, w, b })
    }

    fn norm(&mut self, name: &str, wide: usize) -> Option<Norm> {
        Some(Norm { w: self.take(&format!("{name}.weight"), wide)?, b: self.take(&format!("{name}.bias"), wide)? })
    }

    fn attention(&mut self, name: &str, wide: usize) -> Option<(Norm, Attention)> {
        let norm = self.norm(&format!("{name}_ln"), wide)?;
        let mut mix = |part: &str| self.mix(&format!("{name}.{part}"), wide, wide);
        Some((norm, Attention { ask: mix("query")?, key: mix("key")?, value: mix("value")?, out: mix("out")? }))
    }

    fn layer(&mut self, name: &str, wide: usize, writes: bool) -> Option<Layer> {
        let own = self.attention(&format!("{name}.attn"), wide)?;
        let sound = if writes { Some(self.attention(&format!("{name}.cross_attn"), wide)?) } else { None };
        let think = self.norm(&format!("{name}.mlp_ln"), wide)?;
        let (up, down) = (self.mix(&format!("{name}.mlp.0"), wide, 4 * wide)?, self.mix(&format!("{name}.mlp.2"), 4 * wide, wide)?);
        Some(Layer { own, sound, think: (think, up, down) })
    }
}

impl Model {
    /// nothing if it is not a file it knows
    pub fn read(r: &mut dyn Read) -> Option<Model> {
        if bytes(r, 4)? != b"lmgg" {
            return None;
        }
        let mut sizes = [0; 13];
        for s in &mut sizes {
            *s = number(r)?;
        }
        let [count, steps, wide, heads, layers, most, _, _, write_layers, bands, _, _, bins] = sizes;
        let known = steps == STEPS && most >= 2 * MOST && bins == BINS && (1..=16).contains(&heads) && count > 50_000 && count < 60_000;
        if !known || wide % (heads * GROUP) != 0 || wide > 1024 || bands > 128 || layers.max(write_layers) > 32 {
            return None;
        }
        let Weights::Plain(bands) = weights(r, 0, bands * BINS)? else { return None };
        let mut text = vec![];
        for _ in 0..number(r)?.min(count) {
            let n = number(r).filter(|n| *n < 1000)?;
            text.push(bytes(r, n)?);
        }
        let mut all = Parts(HashMap::new());
        while let Some(n) = number(r) {
            let (len, kind) = (number(r)?, number(r)?);
            let sizes = (0..n.min(4)).map(|_| number(r)).collect::<Option<Vec<_>>>()?;
            let name = String::from_utf8(bytes(r, len.min(200))?).ok()?;
            let count = sizes.iter().try_fold(1usize, |a, &b| a.checked_mul(b)).filter(|n| *n <= 60_000 * 1024)?;
            all.0.insert(name, weights(r, kind, count)?);
        }

        // the ones for english have no signs for other languages
        let many = count > 51_864;
        let end = 50_256 + many as usize;
        let after = end + 2 + if many { count - 51_766 } else { 99 };
        let pieces = Pieces {
            space: text.iter().position(|p| p == b" ")?,
            end,
            start: end + 1,
            language: end + 2,
            languages: if many { count - 51_766 } else { 0 },
            transcribe: after + 1,
            past: after + 3,
            nothing: after + 4,
            no_times: after + 5,
            never: (0..text.len().min(end)).filter(|&i| is_note(&text[i])).chain(end + 1..count).collect(),
            text,
        };
        // these were found by the people who made the models: layers, and the heads in them
        let pointing: &[(usize, &[usize])] = match (write_layers, many) {
            (6, true) => &[(3, &[1]), (4, &[2, 3, 7]), (5, &[1, 2, 4, 6])],
            (6, false) => &[(3, &[3]), (4, &[7]), (5, &[1, 5, 7])],
            (12, true) => &[(5, &[3, 9]), (8, &[0, 4, 7, 8]), (9, &[0, 7, 9]), (10, &[5])],
            (12, false) => &[(6, &[6]), (7, &[0, 3, 8]), (8, &[2, 5, 7]), (9, &[0, 4, 8, 10]), (10, &[0, 1, 2, 3, 6, 11]), (11, &[2, 4])],
            _ => return None,
        };
        Some(Model {
            heads,
            wide,
            ears: [all.mix("encoder.conv1", 3 * bands.len() / BINS, wide)?, all.mix("encoder.conv2", 3 * wide, wide)?],
            bands,
            ear_place: all.take("encoder.positional_embedding", STEPS * wide)?,
            listen: (0..layers).map(|i| all.layer(&format!("encoder.blocks.{i}"), wide, false)).collect::<Option<_>>()?,
            heard: all.norm("encoder.ln_post", wide)?,
            pieces,
            words: all.mix("decoder.token_embedding", wide, count)?,
            word_place: all.take("decoder.positional_embedding", most * wide)?,
            write: (0..write_layers).map(|i| all.layer(&format!("decoder.blocks.{i}"), wide, true)).collect::<Option<_>>()?,
            written: all.norm("decoder.ln", wide)?,
            pointing: pointing.iter().flat_map(|(l, heads)| heads.iter().map(|h| (*l, *h))).collect(),
            ends: ends(wide, many)?,
        })
    }
}

/// weights that tell from what the listening half heard whether a word begins or ends, or somebody is talking at all. they are not
/// part of whisper. i trained them on the dev-clean part of librispeech, where it is known when each word is said, and on ums from
/// the ami meetings, because nobody says those while reading.
fn ends(wide: usize, many: bool) -> Option<Mix> {
    const ALL: &[u8] = include_bytes!("../assets/ends.bin");
    let mut at = 0;
    for kind in [(512, true), (512, false), (768, true), (768, false)] {
        let len = 3 * (kind.0 + 1) * 2;
        if kind == (wide, many) {
            let all: Vec<f32> = ALL.get(at..at + len)?.as_chunks().0.iter().map(half).collect();
            let (w, b) = all.split_at(3 * wide);
            return Some(Mix { wide, w: Weights::Plain(w.into()), b: b.into() });
        }
        at += len;
    }
    None
}

/// parts that are short enough to be listened to at once, without the long pauses between them
pub fn portions(t: &Track, r: Range<usize>) -> Vec<Range<usize>> {
    let secs = |s: f64| (s * t.rate as f64) as usize;
    let (mut out, mut at) = (vec![], r.start);
    let voice = quiet_voice(t, r.clone());
    while r.end.saturating_sub(at) > secs(0.2) {
        let far = r.end.min(at + secs(28.0));
        let gaps = pauses_between(t, at..far, voice);
        if let Some(g) = gaps.first().filter(|g| g.start == at && g.len() > secs(0.5)) {
            // words begin quietly, so a bit of it stays
            at = if g.end == r.end { r.end } else { g.end - secs(0.1) };
            continue;
        }
        let long = gaps.iter().find(|g| g.len() > secs(3.0));
        let longest = || gaps.iter().filter(|g| far < r.end && g.start > at + secs(10.0)).max_by_key(|g| g.len());
        let cut = match long.or_else(longest) {
            Some(g) => g.clone(),
            None if far == r.end => far..far,
            // nobody stops talking, so it takes the quietest moment
            None => {
                let step = secs(0.02);
                let loud = |a: &usize| t.overview(0, *a..*a + step).rms();
                let a = (at + secs(20.0)..far - step).step_by(step).min_by(|a, b| loud(a).total_cmp(&loud(b))).unwrap_or(far);
                a..a
            }
        };
        out.push(at..cut.start);
        at = cut.end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;

    /// numbers that look random but are always the same
    fn noise(n: usize) -> Vec<f32> {
        let mut x = 1u32;
        let mut next = || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        (0..n).map(|_| next()).collect()
    }

    #[test]
    fn the_quick_ways_give_the_same_numbers() {
        for i in -400..=200 {
            let x = i as f32 / 10.0;
            assert!((exp(x) - x.exp()).abs() <= x.exp() * 2e-4, "e to the {x}");
        }
        // values from a table
        let mut x = [-3.0, -1.0, 0.0, 0.5, 2.0];
        gelu(&mut x);
        for (x, y) in x.iter().zip([-0.004_05, -0.158_66, 0.0, 0.345_73, 1.954_5]) {
            assert!((x - y).abs() < 1e-3, "{x} {y}");
        }
        let mut x = [1.0, 2.0, 3.0];
        chances(&mut x);
        assert!((x.iter().sum::<f32>() - 1.0).abs() < 1e-6 && (x[2] - 0.665_24).abs() < 1e-3);
        for (b, y) in [([0, 0x3c], 1.0), ([0, 0xc0], -2.0), ([0xff, 0x7b], 65504.0), ([1, 0], 5.960_464_5e-8)] {
            assert_eq!(half(&b), y);
        }
    }

    #[test]
    fn packed_weights_do_the_same_as_plain_ones() {
        let (from, to) = (64, 10);
        let q: Vec<u8> = noise(from * to).iter().map(|x| ((x + 1.0) * 15.9) as u8).collect();
        let scales: Vec<[f32; 2]> = noise(from / GROUP * to * 2).as_chunks().0.to_vec();
        let packed = Weights::Packed(q, scales);
        let plain = Weights::Plain(packed.plain(0..from * to).into_owned());
        let b = noise(to);
        let [packed, plain] = [packed, plain].map(|w| Mix { wide: from, w, b: b.clone() });
        // few inputs take another way than many
        let x = noise(from * 40);
        let slow: Vec<f32> = x
            .chunks(from)
            .flat_map(|x| (0..to).map(move |k| (k, x)))
            .map(|(k, x)| b[k] + x.iter().zip(plain.w.plain(k * from..(k + 1) * from).iter()).map(|(a, b)| a * b).sum::<f32>())
            .collect();
        for (n, m) in [(3, &packed), (3, &plain), (40, &packed), (40, &plain)] {
            let out = m.run(&x[..n * from]);
            assert_eq!(out.len(), n * to);
            assert!(out.iter().zip(&slow).all(|(a, b)| (a - b).abs() < 1e-3));
        }
    }

    #[test]
    fn pieces_become_words() {
        let all = [" I", "'m", " in", " \"", "Par", "is", ".\"", " na", "\u{ef}ve", " 5", "%", "\u{4f60}", "\u{597d}", "\u{3002}"];
        let mut text: Vec<Vec<u8>> = all.iter().map(|s| s.as_bytes().to_vec()).collect();
        // a letter in two pieces
        text.extend([vec![b' ', 0xc3], vec![0xa9]]);
        let p = Pieces {
            text,
            space: 0,
            end: 99,
            start: 0,
            language: 0,
            languages: 0,
            transcribe: 0,
            past: 0,
            nothing: 0,
            no_times: 0,
            never: vec![],
        };
        let words = |of: &[usize], language| p.words(of, language).into_iter().collect::<Vec<_>>();
        let want = |all: &[(&str, usize)]| all.iter().map(|(s, n)| (s.to_string(), *n)).collect::<Vec<_>>();
        assert_eq!(words(&[0, 1, 2, 3, 4, 5, 6], 0), want(&[(" I'm", 2), (" in", 1), (" \"Paris.\"", 4)]));
        assert_eq!(words(&[7, 8, 14, 15, 9, 10], 0), want(&[(" na\u{ef}ve", 2), (" \u{e9}", 2), (" 5%", 2)]));
        assert_eq!(p.find(" I'm in Paris."), [0, 1, 2]);
        // chinese has no spaces
        assert_eq!(words(&[11, 12, 13], 1), want(&[("\u{4f60}", 1), ("\u{597d}\u{3002}", 2)]));
        assert!(is_note("\u{266a}".as_bytes()) && is_note(b" [") && !is_note(b" a") && !is_note(b"."));
    }

    #[test]
    fn words_are_found_where_they_sound() {
        // two words from 0.2 to 0.6 and from 0.6 to 0.9, and one from 1.5 to 2 seconds
        let spans = [(10, 30), (30, 45), (75, 100)];
        let steps = 120;
        let mut ends = vec![-4.0; steps * 3];
        for (a, b) in spans {
            (ends[a * 3], ends[b * 3 + 1]) = (4.0, 4.0);
            (a..b).for_each(|t| ends[t * 3 + 2] = 4.0);
        }
        let words: Vec<_> = [" one", " two", " three"].iter().map(|w| (w.to_string(), 1)).collect();
        // the writer looks at about the right place
        let mut look = vec![0.0; 3 * steps];
        spans.iter().enumerate().for_each(|(i, (a, b))| look[i * steps..][a + 3..b + 3].fill(5.0));
        let times = when(&words, &look, &ends);
        for ((from, to), (a, b)) in times.iter().zip(spans) {
            assert!((from - a as f64 * STEP).abs() < 0.011 && (to - b as f64 * STEP).abs() < 0.011, "{times:?}");
        }
        assert_eq!(times[0].1, times[1].0);
        // more words than there is time for
        assert_eq!(when(&vec![(" a".into(), 1); 9], &[0.0; 45], &[0.0; 15]).len(), 9);
        let times = when(&vec![(" a".into(), 1); 5], &[0.0; 25], &[0.0; 15]);
        assert!(times.iter().all(|t| t.0 <= t.1) && times.is_sorted_by(|a, b| a.1 <= b.0), "{times:?}");
    }

    #[test]
    fn missing_sentences_are_noticed() {
        // somebody talks from 0.2 to 4, from 4.5 to 9 and from 9.6 to 12 seconds
        let mut ends = vec![-4.0; 610 * 3];
        [10..200, 225..450, 480..600].into_iter().flatten().for_each(|t| ends[t * 3 + 2] = 4.0);
        let word = |text: &str, from: f64, to: f64| Word { text: text.into(), from, to };
        let mut words: Vec<Word> = (0..8).map(|i| word(" word", 0.2 + i as f64 * 0.475, 0.2 + (i + 1) as f64 * 0.475)).collect();
        words.extend((0..5).map(|i| word(" word", 9.6 + i as f64 * 0.48, 9.6 + (i + 1) as f64 * 0.48)));
        // the middle one is missing, so it cuts in one of the pauses around it
        let missing = hole(&words, &ends).unwrap();
        let cut = pause_near(&missing, &ends).unwrap();
        assert!((200..=225).contains(&cut) || (450..=480).contains(&cut), "{cut}");
        // another text has it
        let other: Vec<Word> = (0..24).map(|i| word(" other", i as f64 / 2.0, (i + 1) as f64 / 2.0)).collect();
        let filled = fill(&words, &other, &missing);
        assert_eq!(hole(&filled, &ends), None);
        assert_eq!(filled.iter().filter(|w| w.text == " word").count(), 13);
        assert!(filled.is_sorted_by(|a, b| a.from < b.from));
        // or the words next to it are said to take as long
        words[7].to = 9.0;
        let filled = fill(&words, &other, &hole(&words, &ends).unwrap());
        assert_eq!((hole(&filled, &ends), filled.iter().filter(|w| w.text == " word").count()), (None, 12));
        words[7].to = 4.0;
        words.splice(8..8, (0..9).map(|i| word(" word", 4.5 + i as f64 * 0.5, 5.0 + i as f64 * 0.5)));
        assert_eq!(hole(&words, &ends), None);
        // years take long to say
        words.splice(8..17, [word(" 1734", 4.5, 6.8), word(" 1735.", 6.8, 9.0)]);
        assert_eq!(hole(&words, &ends), None);
        // nobody says anything, or it is too short to be cut
        assert_eq!(hole(&[], &[-4.0; 900]), None);
        assert_eq!(pause_near(&hole(&[], &[4.0; 120]).unwrap(), &[4.0; 120]), None);
    }

    #[test]
    fn long_talks_are_divided_in_their_pauses() {
        // half a minute of nothing, then 50 sentences of 4 seconds with half a second between them, then nothing again
        let rate = 8000;
        let mut x = vec![0.0; 30 * rate];
        for _ in 0..50 {
            x.extend(noise(4 * rate).iter().map(|x| x * 0.3));
            x.extend(vec![0.0; rate / 2]);
        }
        x.extend(vec![0.0; 40 * rate]);
        let t = Track::from_source(Source::new(rate as u32, vec![x]));
        let parts = portions(&t, 0..t.len());
        assert!(parts[0].start as f64 / rate as f64 > 29.0);
        assert!(parts.iter().all(|p| p.len() <= 28 * rate));
        assert!(parts.is_sorted_by(|a, b| a.end <= b.start));
        assert!(parts.last().unwrap().end < 260 * rate);
        // nothing that was said is missing, and nobody is interrupted
        for i in 0..50 {
            let from = 30 * rate + i * (4 * rate + rate / 2);
            assert!(parts.iter().any(|p| p.start <= from && from + 4 * rate <= p.end), "sentence {i}");
        }
        assert_eq!(portions(&Track::silence(8000, 1, 80_000), 0..80_000), []);
    }

    #[test]
    fn other_files_are_not_models() {
        let read = |b: &[u8]| Model::read(&mut &b[..]).is_some();
        assert!(!read(b"") && !read(b"lmgg") && !read(b"RIFF1234WAVEfmt "));
        // the head of a real one, and then nothing or nonsense
        let head = [51865, 1500, 512, 8, 6, 448, 512, 8, 6, 80, 9, 80, 201];
        let mut b = b"lmgg".to_vec();
        head.iter().for_each(|n: &i32| b.extend(n.to_le_bytes()));
        assert!(!read(&b));
        b.extend(noise(200_000).iter().flat_map(|x| x.to_bits().to_le_bytes()));
        assert!(!read(&b));
        let sizes = b.len() - 200_000 * 4;
        b[sizes - 13 * 4..sizes].fill(0xff);
        assert!(!read(&b));
    }

    #[test]
    fn repeating_is_noticed() {
        assert!(goes_in_circles(&[1, 2, 3, 4].repeat(8)));
        assert!(goes_in_circles(&(0..100).chain([1, 2, 3].repeat(14)).collect::<Vec<_>>()));
        assert!(!goes_in_circles(&(0..40).collect::<Vec<_>>()));
        assert!(!goes_in_circles(&[1, 1, 1]));
    }
}
