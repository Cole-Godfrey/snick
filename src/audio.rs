//! loaded sound. it never changes: edits only point into it, which is why they are instant.

use crate::tags::Tags;
use std::sync::Arc;

/// samples per bin on the finest level of the overview
pub const BIN: usize = 256;
const FAN: usize = 4;
/// long sound is stored, and worked on, this many samples at a time
pub const BLOCK: usize = BIN * 256;

/// what a stretch of sound looks like when drawn
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bin {
    pub lo: f32,
    pub hi: f32,
    /// mean power of the low, middle and high part of the spectrum
    pub pow: [f32; 3],
}

impl Bin {
    pub const SILENT: Bin = Bin { lo: 0.0, hi: 0.0, pow: [0.0; 3] };

    pub fn rms(&self) -> f32 {
        self.pow.iter().sum::<f32>().sqrt()
    }
}

/// adds up bins of different lengths
#[derive(Clone, Copy)]
pub struct Sum {
    lo: f32,
    hi: f32,
    pow: [f32; 3],
    n: f32,
}

impl Default for Sum {
    fn default() -> Self {
        Sum { lo: f32::MAX, hi: f32::MIN, pow: [0.0; 3], n: 0.0 }
    }
}

impl Sum {
    pub fn add(&mut self, b: &Bin, n: usize) {
        self.lo = self.lo.min(b.lo);
        self.hi = self.hi.max(b.hi);
        for i in 0..3 {
            self.pow[i] += b.pow[i] * n as f32;
        }
        self.n += n as f32;
    }

    pub fn bin(&self) -> Bin {
        if self.n == 0.0 {
            return Bin::SILENT;
        }
        Bin { lo: self.lo, hi: self.hi, pow: self.pow.map(|p| p / self.n) }
    }
}

/// samples are kept in blocks
enum Block {
    /// whole numbers, and how much one step of them is worth
    Small(f32, Vec<i16>),
    Full(Vec<f32>),
}

impl Block {
    /// 16 bit sound fits into half the memory as it is. `tight` squeezes everything else in too,
    /// with errors far below what mp3 and the like have already done to it.
    fn new(x: Vec<f32>, tight: bool) -> Self {
        const TOP: f32 = 32_768.0;
        let step = if x.iter().all(|s| s * TOP == (s * TOP).round() && (-1.0..1.0).contains(s)) {
            1.0 / TOP
        } else if tight {
            x.iter().fold(0.0f32, |m, s| m.max(s.abs())) / (TOP - 1.0)
        } else {
            return Block::Full(x);
        };
        Block::Small(step, x.iter().map(|s| (s / step).round() as i16).collect())
    }

    fn copy(&self, from: usize, out: &mut [f32]) {
        match self {
            Block::Small(step, x) => out.iter_mut().zip(&x[from..]).for_each(|(o, s)| *o = *s as f32 * step),
            Block::Full(x) => out.copy_from_slice(&x[from..from + out.len()]),
        }
    }
}

struct Channel {
    blocks: Vec<Block>,
    /// bins, from fine to coarse
    levels: Vec<Vec<Bin>>,
}

pub struct Source {
    pub rate: u32,
    pub tags: Arc<Tags>,
    len: usize,
    ch: Vec<Channel>,
}

impl Source {
    pub fn new(rate: u32, ch: Vec<Vec<f32>>) -> Self {
        let mut b = Builder::new(rate, ch.len(), false);
        ch.iter().enumerate().for_each(|(i, c)| b.push(i, c));
        b.finish()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn channels(&self) -> usize {
        self.ch.len()
    }

    /// true when all of it is stored in 16 bits
    pub fn tight(&self) -> bool {
        self.ch.iter().flat_map(|c| &c.blocks).all(|b| matches!(b, Block::Small(..)))
    }

    /// roughly how much memory it takes
    pub fn bytes(&self) -> usize {
        self.len * self.ch.len() * if self.tight() { 2 } else { 4 }
    }

    /// one sample. there is silence on both sides of the sound.
    pub fn get(&self, ch: usize, i: isize) -> f32 {
        if i < 0 || i as usize >= self.len {
            return 0.0;
        }
        let mut one = [0.0];
        self.ch[ch].blocks[i as usize / BLOCK].copy(i as usize % BLOCK, &mut one);
        one[0]
    }

    pub fn copy(&self, ch: usize, from: usize, out: &mut [f32]) {
        let mut at = 0;
        while at < out.len() {
            let (block, i) = ((from + at) / BLOCK, (from + at) % BLOCK);
            let n = (BLOCK - i).min(out.len() - at);
            self.ch[ch].blocks[block].copy(i, &mut out[at..at + n]);
            at += n;
        }
    }

    /// adds samples `from..to` of a channel to `sum`, reading as few bins as it can.
    /// unless `exact`, longer ranges are rounded to whole bins, which nobody can see.
    pub fn sum(&self, ch: usize, from: usize, to: usize, exact: bool, sum: &mut Sum) {
        let to = to.min(self.len);
        if from >= to {
            return;
        }
        let levels = &self.ch[ch].levels;
        let fine = &levels[0];
        let raw = |from: usize, to: usize, sum: &mut Sum| {
            if from >= to {
                return;
            }
            let mut x = [0.0; BIN * 2];
            let x = &mut x[..to - from];
            self.copy(ch, from, x);
            let (lo, hi) = x.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &s| (lo.min(s), hi.max(s)));
            // the colour comes from the bin, the shape from the samples
            let near = fine[((from + to) / 2 / BIN).min(fine.len() - 1)];
            sum.add(&Bin { lo, hi, pow: near.pow }, to - from);
        };
        if to - from < BIN * 2 {
            return raw(from, to, sum);
        }
        let (mut a, mut b) = (from / BIN, to.div_ceil(BIN).min(fine.len()));
        if exact {
            (a, b) = (from.div_ceil(BIN), to / BIN);
            raw(from, a * BIN, sum);
            raw(b * BIN, to, sum);
        }
        let mut size = BIN;
        for (i, bins) in levels.iter().enumerate() {
            if i + 1 == levels.len() || b - a < FAN * 2 {
                bins[a..b].iter().for_each(|x| sum.add(x, size));
                break;
            }
            while a % FAN != 0 {
                sum.add(&bins[a], size);
                a += 1;
            }
            while b % FAN != 0 {
                b -= 1;
                sum.add(&bins[b], size);
            }
            (a, b, size) = (a / FAN, b / FAN, size * FAN);
        }
    }
}

/// takes in sound bit by bit, so that a long file never has to be in memory twice
pub struct Builder {
    rate: u32,
    tight: bool,
    ch: Vec<Growing>,
}

struct Growing {
    open: Vec<f32>,
    blocks: Vec<Block>,
    fine: Vec<Bin>,
    bands: Bands,
}

impl Builder {
    /// `tight` is for sound that does not need more than 16 bits
    pub fn new(rate: u32, channels: usize, tight: bool) -> Self {
        let one = || Growing { open: vec![], blocks: vec![], fine: vec![], bands: Bands::new(rate) };
        Builder { rate, tight, ch: (0..channels).map(|_| one()).collect() }
    }

    pub fn channels(&self) -> usize {
        self.ch.len()
    }

    pub fn len(&self) -> usize {
        self.ch.first().map_or(0, |c| c.blocks.len() * BLOCK + c.open.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&mut self, ch: usize, mut x: &[f32]) {
        let g = &mut self.ch[ch];
        while !x.is_empty() {
            let n = x.len().min(BLOCK - g.open.len());
            g.open.extend_from_slice(&x[..n]);
            x = &x[n..];
            if g.open.len() == BLOCK {
                g.close(self.tight);
            }
        }
    }

    pub fn finish(mut self) -> Source {
        let len = self.len();
        debug_assert!(self.ch.iter().all(|c| c.blocks.len() * BLOCK + c.open.len() == len));
        self.ch.iter_mut().for_each(|c| c.close(self.tight));
        let ch = self.ch.into_iter().map(|c| Channel { blocks: c.blocks, levels: levels(c.fine) }).collect();
        Source { rate: self.rate, tags: Default::default(), len, ch }
    }
}

impl Growing {
    fn close(&mut self, tight: bool) {
        if !self.open.is_empty() {
            self.fine.extend(self.open.chunks(BIN).map(|c| self.bands.bin(c)));
            self.blocks.push(Block::new(std::mem::take(&mut self.open), tight));
        }
    }
}

/// two gentle low pass filters split the sound in three
struct Bands {
    low: f32,
    high: f32,
    state: [f32; 4],
}

impl Bands {
    fn new(rate: u32) -> Self {
        let coef = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp();
        Bands { low: coef(250.0), high: coef(2800.0), state: [0.0; 4] }
    }

    fn bin(&mut self, x: &[f32]) -> Bin {
        let (mut lo, mut hi, mut pow) = (f32::MAX, f32::MIN, [0.0f32; 3]);
        let [mut l1, mut l2, mut h1, mut h2] = self.state;
        for &s in x {
            lo = lo.min(s);
            hi = hi.max(s);
            l1 += self.low * (s - l1);
            l2 += self.low * (l1 - l2);
            h1 += self.high * (s - h1);
            h2 += self.high * (h1 - h2);
            let (low, high) = (l2, s - h2);
            let mid = h2 - l2;
            pow[0] += low * low;
            pow[1] += mid * mid;
            pow[2] += high * high;
        }
        self.state = [l1, l2, h1, h2];
        Bin { lo, hi, pow: pow.map(|p| p / x.len() as f32) }
    }
}

fn levels(mut fine: Vec<Bin>) -> Vec<Vec<Bin>> {
    if fine.is_empty() {
        fine.push(Bin::SILENT);
    }
    let mut levels = vec![fine];
    while levels.last().unwrap().len() > FAN {
        let up = |c: &[Bin]| {
            let mut s = Sum::default();
            c.iter().for_each(|b| s.add(b, 1));
            s.bin()
        };
        levels.push(levels.last().unwrap().chunks(FAN).map(up).collect());
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_are_never_missed() {
        let mut x = vec![0.0f32; 100_000];
        x[41_234] = 0.9;
        x[77_001] = -0.7;
        let s = Source::new(44_100, vec![x]);
        for (from, to) in [(0, 100_000), (41_000, 41_500), (30_000, 80_000), (41_234, 41_235)] {
            let mut sum = Sum::default();
            s.sum(0, from, to, true, &mut sum);
            assert_eq!(sum.bin().hi, 0.9, "{from}..{to}");
        }
        let mut sum = Sum::default();
        s.sum(0, 70_000, 90_000, true, &mut sum);
        assert_eq!(sum.bin().lo, -0.7);
    }

    #[test]
    fn exact_sums_do_not_see_past_their_edges() {
        let mut x = vec![0.1f32; 60_000];
        x[29_999] = 1.0;
        x[50_000] = 1.0;
        let s = Source::new(44_100, vec![x]);
        let mut sum = Sum::default();
        s.sum(0, 30_000, 50_000, true, &mut sum);
        assert_eq!((sum.bin().lo, sum.bin().hi), (0.1, 0.1));
    }

    #[test]
    fn low_and_high_sounds_land_in_their_own_band() {
        let tone = |hz: f32| -> Vec<f32> { (0..44_100).map(|i| (i as f32 * std::f32::consts::TAU * hz / 44_100.0).sin()).collect() };
        let band = |hz: f32| {
            let s = Source::new(44_100, vec![tone(hz)]);
            let mut sum = Sum::default();
            s.sum(0, 0, 44_100, false, &mut sum);
            let p = sum.bin().pow;
            (0..3).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap()
        };
        assert_eq!((band(80.0), band(900.0), band(9000.0)), (0, 1, 2));
    }

    #[test]
    fn samples_come_back() {
        let wave = |i: usize, size: f32| (i as f32 * 0.013).sin() * size;
        let n = BLOCK * 2 + 777;
        let short: Vec<f32> = (0..n).map(|i| wave(i, 32_767.0).round() / 32_768.0).collect();
        let long: Vec<f32> = (0..n).map(|i| wave(i, 1.4)).collect();
        for (x, tight, small, error) in [(&short, false, true, 0.0), (&long, false, false, 0.0), (&long, true, true, 0.00003)] {
            let mut b = Builder::new(48_000, 1, tight);
            x.chunks(1000).for_each(|c| b.push(0, c));
            let s = b.finish();
            assert_eq!((s.len(), s.tight()), (n, small));
            let mut y = vec![0.0; n - 5];
            s.copy(0, 3, &mut y);
            let worst = x[3..].iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst <= error, "off by {worst}");
            assert_eq!((s.get(0, -1), s.get(0, n as isize)), (0.0, 0.0));
            assert_eq!(s.get(0, BLOCK as isize + 9), y[BLOCK + 6]);
        }
    }
}
