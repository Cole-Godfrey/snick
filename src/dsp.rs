//! the parts that change the sound itself. all of them go through it a bit at a time,
//! because an hour of sound does not fit into a browser tab twice.

use crate::{
    audio::{BLOCK, Builder},
    job::{Fail, Tick},
    track::Track,
};
use std::ops::Range;

/// changes the sample rate, which is also how pitch and tape speed are changed
pub struct Resampler {
    table: Vec<f32>,
    half: f64,
    step: f64,
}

impl Resampler {
    const FINE: usize = 512;

    pub fn new(from: f64, to: f64) -> Self {
        // when going down, everything above the new limit has to go
        let cut = (to / from).min(1.0) * 0.97;
        let half = (32.0 / cut).ceil();
        let bessel = |v: f64| {
            let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
            while term > sum * 1e-12 {
                term *= (v / (2.0 * k)).powi(2);
                sum += term;
                k += 1.0;
            }
            sum
        };
        let table = (0..=half as usize * Self::FINE + 1)
            .map(|i| {
                let t = i as f64 / Self::FINE as f64;
                let sinc = if t == 0.0 { 1.0 } else { (std::f64::consts::PI * cut * t).sin() / (std::f64::consts::PI * cut * t) };
                let w = (1.0 - (t / half).powi(2)).max(0.0).sqrt();
                (cut * sinc * bessel(9.0 * w) / bessel(9.0)) as f32
            })
            .collect();
        Resampler { table, half, step: from / to }
    }

    /// how many samples `n` samples become
    pub fn len(&self, n: usize) -> usize {
        (n as f64 / self.step).round() as usize
    }

    /// the new samples from `at` on. `read` hands over the old ones, of which there are `n`.
    pub fn run(&self, at: usize, out: &mut [f32], n: usize, read: impl Fn(usize, &mut [f32])) {
        if self.step == 1.0 {
            return read(at, out);
        }
        let first = |at: f64| (at - self.half).ceil().max(0.0) as usize;
        let last = |at: f64| ((at + self.half).floor() as usize + 1).min(n);
        let begin = first(at as f64 * self.step).min(n);
        let mut x = vec![0.0; last((at + out.len()) as f64 * self.step) - begin];
        read(begin, &mut x);
        for (i, o) in out.iter_mut().enumerate() {
            let at = (at + i) as f64 * self.step;
            let hi = last(at);
            let lo = first(at).min(hi);
            let mut s = 0.0;
            for (j, v) in x[lo - begin..hi - begin].iter().enumerate() {
                let t = ((lo + j) as f64 - at).abs() * Self::FINE as f64;
                let k = t as usize;
                let f = (t - k as f64) as f32;
                s += v * (self.table[k] + (self.table[k + 1] - self.table[k]) * f);
            }
            *o = s;
        }
    }
}

pub async fn resample(tick: &Tick, t: &Track, r: Range<usize>, from: f64, to: f64, out: &mut Builder) -> Result<(), Fail> {
    let re = Resampler::new(from, to);
    let n = re.len(r.len());
    let mut x = vec![0.0; BLOCK / 4];
    for c in 0..t.channels {
        for at in (0..n).step_by(x.len()) {
            let x = &mut x[..(BLOCK / 4).min(n - at)];
            re.run(at, x, r.len(), |from, x| t.read(c, r.start + from, x));
            out.push(c, x);
            tick.at((c as f32 + at as f32 / n as f32) / t.channels as f32).await?;
        }
    }
    Ok(())
}

/// makes sound longer or shorter without changing its pitch. it is cut into overlapping
/// slices, and each slice is moved a little to where it lines up best with the one before.
pub async fn stretch(tick: &Tick, t: &Track, r: Range<usize>, speed: f64, out: &mut Builder) -> Result<(), Fail> {
    const C: isize = 4;
    let n = (r.len() as f64 / speed).round() as usize;
    let hop = (t.rate as f64 * 0.022) as usize / C as usize * C as usize;
    let reach = (t.rate as f64 * 0.012) as isize;
    // the part around `from`, with silence outside of the range
    let read = |c: usize, from: isize, x: &mut [f32]| {
        x.fill(0.0);
        let skip = (-from).max(0) as usize;
        let from = from.max(0) as usize;
        if skip < x.len() && from < r.len() {
            let n = (x.len() - skip).min(r.len() - from);
            t.read(c, r.start + from, &mut x[skip..skip + n]);
        }
    };
    let mono = |from: isize, x: &mut Vec<f32>, len: usize| {
        x.clear();
        x.resize(len, 0.0);
        let mut one = vec![0.0; len];
        for c in 0..t.channels {
            read(c, from, &mut one);
            x.iter_mut().zip(&one).for_each(|(x, s)| *x += s);
        }
    };
    let coarse = |x: &[f32]| -> Vec<f32> { x.chunks(C as usize).map(|c| c.iter().sum()).collect() };
    let alike = |a: &[f32], b: &[f32], skip: usize| -> f32 {
        let (mut ab, mut bb) = (0.0f32, 1e-9f32);
        for (p, q) in a.iter().zip(b).step_by(skip) {
            ab += p * q;
            bb += q * q;
        }
        ab / bb.sqrt()
    };
    let window: Vec<f32> = (0..hop).map(|i| 0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / hop as f32).cos()).collect();
    let mut tail = vec![vec![0.0; hop]; t.channels];
    let (mut old, mut new, mut slice) = (vec![], vec![], vec![0.0; hop * 2]);
    let mut prev = 0isize;
    for (k, at) in (0..n).step_by(hop).enumerate() {
        let want = (at as f64 * speed) as isize;
        // where the slice before would have gone on
        let natural = prev + hop as isize;
        let from = if k == 0 {
            0
        } else if speed == 1.0 && (natural - want).abs() <= reach {
            natural
        } else {
            let begin = (want / C - reach / C - 1) * C;
            let steps = reach / C * 2 + 1;
            mono(natural / C * C, &mut old, hop + C as usize);
            mono(begin, &mut new, (steps * C) as usize + hop + 3 * C as usize);
            let (small_old, small_new) = (coarse(&old[..hop]), coarse(&new));
            let best = |list: std::ops::RangeInclusive<isize>, f: &dyn Fn(isize) -> f32| {
                list.map(|i| (i, f(i))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap().0
            };
            let near = best(1..=steps, &|i| alike(&small_old, &small_new[i as usize..], 1)) * C;
            let old = &old[(natural % C) as usize..][..hop];
            begin + best(near - C..=near + C, &|i| alike(old, &new[i as usize..], 2))
        };
        for (c, tail) in tail.iter_mut().enumerate() {
            read(c, from, &mut slice);
            let (head, rest) = slice.split_at_mut(hop);
            for i in 0..hop {
                head[i] = tail[i] + head[i] * if k == 0 { 1.0 } else { window[i] };
                tail[i] = rest[i] * (1.0 - window[i]);
            }
            out.push(c, &head[..hop.min(n - at)]);
        }
        prev = from;
        tick.at(at as f32 / n as f32).await?;
    }
    Ok(())
}

/// takes background noise out of speech. `amount` says how much of the cleaned sound to use.
pub async fn clean(tick: &Tick, t: &Track, r: Range<usize>, amount: f32, out: &mut Builder) -> Result<(), Fail> {
    const N: usize = nnnoiseless::FRAME_SIZE;
    const LOUD: f32 = 32_767.0;
    // the same voice on both sides only has to be cleaned once
    let same = t.channels == 2
        && r.clone().step_by(BLOCK).all(|at| {
            let x = t.render(at..(at + BLOCK).min(r.end));
            x[0] == x[1]
        });
    let times = if same { 1 } else { t.channels };
    // it was made for this rate and no other
    let up = Resampler::new(t.rate as f64, 48_000.0);
    let n = up.len(r.len());
    for c in 0..times {
        let tick = tick.part(c as f32 / times as f32, (c + 1) as f32 / times as f32);
        let mut done = Builder::new(48_000, 1, true);
        let mut state = nnnoiseless::DenoiseState::new();
        let (mut x, mut before) = (vec![0.0f32; N * 32], [0.0f32; N]);
        let (mut a, mut b) = ([0.0f32; N], [0.0f32; N]);
        for at in (0..n + N).step_by(x.len()) {
            let have = x.len().min(n.saturating_sub(at));
            x.fill(0.0);
            up.run(at, &mut x[..have], r.len(), |from, x| t.read(c, r.start + from, x));
            for (k, f) in x.as_chunks::<N>().0.iter().enumerate() {
                a.iter_mut().zip(f).for_each(|(a, s)| *a = s * LOUD);
                state.process_frame(&mut b, &a);
                // the result is one frame late
                if at + k > 0 {
                    b.iter_mut().zip(&before).for_each(|(b, s)| *b = s + (*b / LOUD - s) * amount);
                    done.push(0, &b);
                }
                before = *f;
                tick.at(0.85 * (at + k * N) as f32 / n as f32).await?;
            }
        }
        let done = Track::from_source(done.finish());
        let down = Resampler::new(48_000.0, t.rate as f64);
        let mut x = vec![0.0; BLOCK / 4];
        for at in (0..r.len()).step_by(x.len()) {
            let x = &mut x[..(BLOCK / 4).min(r.len() - at)];
            down.run(at, x, n, |from, x| done.read(0, from, x));
            (c..if same { 2 } else { c + 1 }).for_each(|c| out.push(c, x));
            tick.at(0.85 + 0.15 * at as f32 / r.len() as f32).await?;
        }
    }
    Ok(())
}

pub fn peak(ch: &[Vec<f32>]) -> f32 {
    ch.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))
}

/// how loud it sounds to people, in lufs. nothing if there is only silence.
pub async fn loudness(tick: &Tick, t: &Track, r: Range<usize>) -> Result<Option<f64>, Fail> {
    let mut m = ebur128::EbuR128::new(t.channels as u32, t.rate, ebur128::Mode::I).map_err(Fail::because)?;
    // short clips are repeated, because the measurement needs at least 0.4 seconds
    for _ in 0..(t.rate as usize / 2).div_ceil(r.len().max(1)).max(1) {
        for at in r.clone().step_by(BLOCK) {
            let x = t.render(at..(at + BLOCK).min(r.end));
            let x: Vec<&[f32]> = x.iter().map(Vec::as_slice).collect();
            m.add_frames_planar_f32(&x).map_err(Fail::because)?;
            tick.at((at - r.start) as f32 / r.len() as f32).await?;
        }
    }
    Ok(m.loudness_global().ok().filter(|l| l.is_finite()))
}

/// keeps every sample under `top`, turning down smoothly just before a peak arrives
pub struct Limiter {
    top: f32,
    /// how many samples it has to see in advance
    pub ahead: usize,
    back: f32,
    gain: f32,
    /// the last few gains and their sum
    recent: std::collections::VecDeque<f32>,
    sum: f64,
}

impl Limiter {
    pub fn new(rate: u32, top: f32) -> Self {
        let ahead = (rate as usize / 250).max(1);
        Limiter {
            top,
            ahead,
            back: (-1.0 / (rate as f32 * 0.08)).exp(),
            gain: 1.0,
            recent: std::iter::repeat_n(1.0, ahead).collect(),
            sum: ahead as f64,
        }
    }

    /// changes the first `n` samples. the ones after them only show what is coming.
    pub fn run(&mut self, ch: &mut [Vec<f32>], n: usize) {
        let need: Vec<f32> = (0..ch[0].len())
            .map(|i| {
                let p = ch.iter().fold(0.0f32, |m, c| m.max(c[i].abs()));
                if p > self.top { self.top / p } else { 1.0 }
            })
            .collect();
        // the smallest gain needed within the next few milliseconds
        let mut low = vec![1.0f32; n];
        let mut q = std::collections::VecDeque::<usize>::new();
        for i in (0..need.len()).rev() {
            while q.back().is_some_and(|&j| need[j] >= need[i]) {
                q.pop_back();
            }
            q.push_back(i);
            while q.front().is_some_and(|&j| j > i + self.ahead) {
                q.pop_front();
            }
            if i < n {
                low[i] = need[q[0]];
            }
        }
        for (i, low) in low.into_iter().enumerate() {
            self.gain = if low < self.gain { low } else { low + (self.gain - low) * self.back };
            // averaging over the same few milliseconds removes corners without going over the top
            self.recent.push_back(self.gain);
            self.sum += self.gain as f64 - self.recent.pop_front().unwrap() as f64;
            let g = (self.sum / self.ahead as f64) as f32;
            for c in ch.iter_mut() {
                c[i] = (c[i] * g).clamp(-self.top, self.top);
            }
        }
    }
}

pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn make(b: [f32; 3], a: [f32; 3]) -> Self {
        Biquad { b: b.map(|v| v / a[0]), a: [a[1] / a[0], a[2] / a[0]], z: [0.0; 2] }
    }

    pub fn low_cut(rate: u32, hz: f32, q: f32) -> Self {
        let w = std::f32::consts::TAU * hz / rate as f32;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q);
        Self::make([(1.0 + c) / 2.0, -1.0 - c, (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al])
    }

    pub fn bell(rate: u32, hz: f32, q: f32, db: f32) -> Self {
        let a = 10f32.powf(db / 40.0);
        let (s, c) = (std::f32::consts::TAU * hz / rate as f32).sin_cos();
        let al = s / (2.0 * q);
        Self::make([1.0 + al * a, -2.0 * c, 1.0 - al * a], [1.0 + al / a, -2.0 * c, 1.0 - al / a])
    }

    pub fn low_shelf(rate: u32, hz: f32, db: f32) -> Self {
        Self::shelf(rate, hz, db, 1.0)
    }

    pub fn high_shelf(rate: u32, hz: f32, db: f32) -> Self {
        Self::shelf(rate, hz, db, -1.0)
    }

    fn shelf(rate: u32, hz: f32, db: f32, side: f32) -> Self {
        let a = 10f32.powf(db / 40.0);
        let (s, c) = (std::f32::consts::TAU * hz.min(rate as f32 * 0.45) / rate as f32).sin_cos();
        let c = c * side;
        let r = s * std::f32::consts::SQRT_2 * a.sqrt();
        Self::make(
            [a * ((a + 1.0) - (a - 1.0) * c + r), side * 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - r)],
            [(a + 1.0) + (a - 1.0) * c + r, side * -2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - r],
        )
    }

    pub fn run(&mut self, x: &mut [f32]) {
        for s in x {
            let v = self.b[0] * *s + self.z[0];
            self.z[0] = self.b[1] * *s - self.a[0] * v + self.z[1];
            self.z[1] = self.b[2] * *s - self.a[1] * v;
            *s = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Source, job::wait};

    const RATE: u32 = 44_100;

    fn track(ch: &[Vec<f32>]) -> Track {
        Track::from_source(Source::new(RATE, ch.to_vec()))
    }

    fn taken(b: Builder) -> Vec<f32> {
        let t = Track::from_source(b.finish());
        t.render(0..t.len()).remove(0)
    }

    fn resampled(x: &[f32], from: f64, to: f64) -> Vec<f32> {
        let mut b = Builder::new(RATE, 1, false);
        wait(resample(&Tick::quiet(), &track(&[x.to_vec()]), 0..x.len(), from, to, &mut b)).unwrap();
        taken(b)
    }

    fn stretched(x: &[f32], speed: f64) -> Vec<f32> {
        let mut b = Builder::new(RATE, 1, false);
        wait(stretch(&Tick::quiet(), &track(&[x.to_vec()]), 0..x.len(), speed, &mut b)).unwrap();
        taken(b)
    }

    fn cleaned(x: &[f32], amount: f32) -> Vec<f32> {
        let mut b = Builder::new(RATE, 1, false);
        wait(clean(&Tick::quiet(), &track(&[x.to_vec()]), 0..x.len(), amount, &mut b)).unwrap();
        taken(b)
    }

    pub fn tone(hz: f32, secs: f32, rate: u32) -> Vec<f32> {
        let step = std::f64::consts::TAU * hz as f64 / rate as f64;
        (0..(secs * rate as f32) as usize).map(|i| (i as f64 * step).sin() as f32 * 0.5).collect()
    }

    /// how strong one frequency is
    fn at(x: &[f32], hz: f32, rate: u32) -> f32 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, s) in x.iter().enumerate() {
            let p = i as f64 * std::f64::consts::TAU * hz as f64 / rate as f64;
            re += *s as f64 * p.cos();
            im += *s as f64 * p.sin();
        }
        ((re * re + im * im).sqrt() * 2.0 / x.len() as f64) as f32
    }

    #[test]
    fn changing_the_rate_keeps_the_sound() {
        let x = tone(1000.0, 1.0, RATE);
        let up = resampled(&x, 44_100.0, 48_000.0);
        assert_eq!(up.len(), 48_000);
        let back = resampled(&up, 48_000.0, 44_100.0);
        assert_eq!(back.len(), x.len());
        let worst = x.iter().zip(&back).skip(500).take(43_000).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.0005, "off by {worst}");
    }

    #[test]
    fn going_down_in_rate_does_not_fold_high_sounds_back() {
        let x = tone(15_000.0, 1.0, 48_000);
        let low = resampled(&x, 48_000.0, 16_000.0);
        assert!(peak(&[low[200..15_800].to_vec()]) < 0.001);
    }

    #[test]
    fn stretching_changes_the_length_but_not_the_pitch() {
        for speed in [0.5, 0.8, 1.25, 2.0] {
            let x = tone(220.0, 2.0, RATE);
            let y = stretched(&x, speed);
            assert_eq!(y.len(), (x.len() as f64 / speed).round() as usize);
            for part in y.as_chunks::<6000>().0 {
                let level = at(part, 220.0, RATE);
                assert!(level > 0.48, "speed {speed}: {level}");
            }
        }
        let x = tone(220.0, 1.0, RATE);
        assert!(x.iter().zip(&stretched(&x, 1.0)).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn the_limiter_never_lets_anything_over() {
        let mut x = vec![tone(100.0, 1.0, RATE), tone(3000.0, 1.0, RATE)];
        x[0][20_000] = 1.7;
        x[1].iter_mut().skip(30_000).take(500).for_each(|s| *s *= 3.0);
        let quiet = x[0][5000];
        let whole = {
            let mut y = x.clone();
            Limiter::new(RATE, 0.89).run(&mut y, x[0].len());
            y
        };
        assert!(peak(&whole) <= 0.89);
        assert_eq!(whole[0][5000], quiet);
        // the same again in small steps
        let mut l = Limiter::new(RATE, 0.89);
        for at in (0..x[0].len()).step_by(997) {
            let n = 997.min(x[0].len() - at);
            let mut y: Vec<Vec<f32>> = x.iter().map(|c| c[at..(at + n + l.ahead).min(c.len())].to_vec()).collect();
            l.run(&mut y, n);
            for (y, w) in y.iter().zip(&whole) {
                assert!(y[..n].iter().zip(&w[at..]).all(|(a, b)| (a - b).abs() < 1e-5), "from {at}");
            }
        }
    }

    #[test]
    fn filters_do_what_they_say() {
        let run = |mut f: Biquad, hz: f32| {
            let mut x = tone(hz, 1.0, RATE);
            f.run(&mut x);
            20.0 * (at(&x[4000..], hz, RATE) / 0.5).log10()
        };
        assert!(run(Biquad::low_cut(RATE, 80.0, 0.707), 20.0) < -20.0);
        assert!(run(Biquad::low_cut(RATE, 80.0, 0.707), 1000.0).abs() < 0.1);
        assert!((run(Biquad::low_shelf(RATE, 200.0, 6.0), 30.0) - 6.0).abs() < 0.4);
        assert!(run(Biquad::low_shelf(RATE, 200.0, 6.0), 5000.0).abs() < 0.2);
        assert!((run(Biquad::high_shelf(RATE, 5000.0, -9.0), 16_000.0) + 9.0).abs() < 0.6);
        assert!(run(Biquad::high_shelf(RATE, 5000.0, -9.0), 200.0).abs() < 0.2);
        assert!((run(Biquad::bell(RATE, 2000.0, 0.8, 5.0), 2000.0) - 5.0).abs() < 0.1);
    }

    #[test]
    fn cleaning_keeps_length_and_removes_hiss() {
        let mut seed = 3u32;
        let hiss: Vec<f32> = (0..RATE as usize * 3)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.05
            })
            .collect();
        let y = cleaned(&hiss, 1.0);
        assert_eq!(y.len(), hiss.len());
        let level = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        assert!(level(&y[RATE as usize..]) < level(&hiss) * 0.1);
        let same = cleaned(&hiss, 0.0);
        let worst = hiss.iter().zip(&same).skip(2000).take(120_000).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.02, "off by {worst}");
    }
}
