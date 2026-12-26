//! what can be done to the selection, or to everything when nothing is selected

use crate::{
    audio::{BIN, BLOCK, Builder, Source},
    dsp::{self, Biquad},
    job::{Fail, Tick},
    track::{Piece, Scene, Track},
};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Effect {
    Volume {
        db: f32,
    },
    FadeIn,
    FadeOut,
    Reverse,
    Silence,
    /// removes background noise from speech
    Clean {
        amount: f32,
    },
    /// shortens every pause to at most this many seconds
    Pauses {
        keep: f32,
    },
    /// brings the loudest sample to this level
    Peak {
        db: f32,
    },
    /// makes it sound as loud as this
    Loudness {
        lufs: f32,
    },
    Speed {
        times: f32,
        keep_pitch: bool,
    },
    Pitch {
        steps: f32,
    },
    Tone {
        low_cut: bool,
        bass: f32,
        voice: f32,
        treble: f32,
    },
    Mono,
}

impl Effect {
    pub fn name(&self) -> &'static str {
        match self {
            Effect::Volume { .. } => "volume",
            Effect::FadeIn => "fade in",
            Effect::FadeOut => "fade out",
            Effect::Reverse => "reverse",
            Effect::Silence => "silence",
            Effect::Clean { .. } => "clean voice",
            Effect::Pauses { .. } => "shorten pauses",
            Effect::Peak { .. } | Effect::Loudness { .. } => "even out loudness",
            Effect::Speed { .. } => "speed",
            Effect::Pitch { .. } => "pitch",
            Effect::Tone { .. } => "tone",
            Effect::Mono => "mix to mono",
        }
    }
}

/// the new track, and where the part that changed is now
pub struct Done {
    pub track: Track,
    pub changed: Range<usize>,
    /// something worth telling
    pub note: Option<String>,
}

pub async fn apply(tick: &Tick, t: &Track, r: Range<usize>, e: Effect) -> Result<Done, Fail> {
    if let Effect::Pauses { keep } = e {
        let cuts = long_pauses(t, r.clone(), keep);
        let gone: usize = cuts.iter().map(Range::len).sum();
        return Ok(Done { track: t.remove_all(&cuts), changed: r.start..r.end - gone, note: None });
    }
    if e == Effect::Silence {
        let quiet = Track::silence(t.rate, t.channels, r.len()).with_scenes(t.scenes(r.clone()));
        return Ok(Done { track: t.replace(r.clone(), &quiet), changed: r, note: None });
    }
    // a little more than asked for is worked on, so that the edges can be blended
    let extra = t.rate as usize / 100;
    let wide = r.start.saturating_sub(extra)..(r.end + extra).min(t.len());
    let (mut lead, len) = (r.start - wide.start, r.len());
    let mut out = Builder::new(t.rate, t.channels, t.tight());
    let to = &mut out;
    let mut scale = 1.0f64;
    let mut note = None;
    let mut ready = None;
    match e {
        Effect::Volume { db } => blocks(tick, t, wide, to, |x, _| gain(x, power(db))).await?,
        Effect::FadeIn | Effect::FadeOut => {
            let fade = |x: &mut [Vec<f32>], at: usize| {
                for c in x {
                    for (i, s) in c.iter_mut().enumerate() {
                        let p = (((at + i) as f64 - lead as f64) / len.max(1) as f64).clamp(0.0, 1.0) as f32;
                        let p = if e == Effect::FadeIn { p } else { 1.0 - p };
                        *s *= (p * std::f32::consts::FRAC_PI_2).sin().powi(2);
                    }
                }
            };
            blocks(tick, t, wide, to, fade).await?
        }
        Effect::Reverse => {
            for end in (wide.start + 1..=wide.end).rev().step_by(BLOCK) {
                let mut x = t.render(end.saturating_sub(BLOCK).max(wide.start)..end);
                x.iter_mut().for_each(|c| c.reverse());
                x.iter().enumerate().for_each(|(c, x)| to.push(c, x));
                tick.at((wide.end - end) as f32 / wide.len() as f32).await?;
            }
            // what was behind it is in front now
            lead = wide.end - r.end;
        }
        Effect::Clean { amount } => dsp::clean(tick, t, wide, amount, to).await?,
        Effect::Peak { db } => {
            let mut p = 0f32;
            for at in r.clone().step_by(BLOCK) {
                p = p.max(dsp::peak(&t.render(at..(at + BLOCK).min(r.end))));
                tick.at(0.4 * (at - r.start) as f32 / len as f32).await?;
            }
            let g = if p > 0.0 { power(db) / p } else { 1.0 };
            blocks(&tick.part(0.4, 1.0), t, wide, to, |x, _| gain(x, g)).await?
        }
        Effect::Loudness { lufs } => {
            let was = dsp::loudness(&tick.part(0.0, 0.25), t, r.clone()).await?.map(|l| l as f32);
            let (mut db, mut now) = (was.map_or(0.0, |was| lufs - was), was);
            // the limiter makes it a little quieter again, so it can take more than one try
            for k in 1..4 {
                let tick = tick.part(0.25 * k as f32, 0.25 * (k + 1) as f32);
                let new = Track::from_source(limited(&tick.part(0.0, 0.7), t, wide.clone(), db).await?);
                now = dsp::loudness(&tick.part(0.7, 1.0), &new, lead..lead + len).await?.map(|l| l as f32);
                ready = new.sources().next().cloned();
                let off = now.map_or(0.0, |now| lufs - now);
                if off.abs() < 0.2 {
                    break;
                }
                db += off;
            }
            note = was.zip(now).map(|(was, now)| format!("was {was:.1} lufs, now {now:.1}"));
        }
        Effect::Speed { times, keep_pitch } => {
            scale = 1.0 / times as f64;
            if keep_pitch {
                dsp::stretch(tick, t, wide, times as f64, to).await?
            } else {
                dsp::resample(tick, t, wide, t.rate as f64 * times as f64, t.rate as f64, to).await?
            }
        }
        Effect::Pitch { steps } => {
            // first longer or shorter, then faster or slower, until it is as long as before
            let up = 2f64.powf(steps as f64 / 12.0);
            let n = wide.len();
            let mut long = Builder::new(t.rate, t.channels, t.tight());
            dsp::stretch(&tick.part(0.0, 0.6), t, wide, 1.0 / up, &mut long).await?;
            let long = Track::from_source(long.finish());
            dsp::resample(&tick.part(0.6, 1.0), &long, 0..long.len(), t.rate as f64 * up, t.rate as f64, to).await?;
            let missing = vec![0.0; n.saturating_sub(to.len())];
            (0..t.channels).for_each(|c| to.push(c, &missing));
        }
        Effect::Tone { low_cut, bass, voice, treble } => {
            let mut filters: Vec<Vec<Biquad>> = (0..t.channels)
                .map(|_| {
                    let mut f = vec![];
                    if low_cut {
                        // two in a row make it steep
                        f.extend([Biquad::low_cut(t.rate, 85.0, 0.541), Biquad::low_cut(t.rate, 85.0, 1.307)]);
                    }
                    f.extend((bass != 0.0).then(|| Biquad::low_shelf(t.rate, 180.0, bass)));
                    f.extend((voice != 0.0).then(|| Biquad::bell(t.rate, 2200.0, 0.7, voice)));
                    f.extend((treble != 0.0).then(|| Biquad::high_shelf(t.rate, 6000.0, treble)));
                    f
                })
                .collect();
            let filter = |x: &mut [Vec<f32>], _| x.iter_mut().zip(&mut filters).for_each(|(c, f)| f.iter_mut().for_each(|f| f.run(c)));
            blocks(tick, t, wide, to, filter).await?
        }
        Effect::Mono => {
            // one side is often empty in voice memos, so the louder side counts for more
            let loud: Vec<f32> = (0..t.channels).map(|c| t.overview(c, wide.clone()).rms().powi(2)).collect();
            let all = loud.iter().sum::<f32>().max(1e-12);
            let mix = |x: &mut [Vec<f32>], _| {
                let mix: Vec<f32> = (0..x[0].len()).map(|i| x.iter().zip(&loud).map(|(c, p)| c[i] * p / all).sum()).collect();
                x.iter_mut().for_each(|c| c.clone_from(&mix));
            };
            blocks(tick, t, wide, to, mix).await?
        }
        Effect::Pauses { .. } | Effect::Silence => unreachable!(),
    }
    let (from, len) = ((lead as f64 * scale).round() as usize, (len as f64 * scale).round() as usize);
    let src = ready.unwrap_or_else(|| Arc::new(out.finish()));
    let len = len.min(src.len() - from.min(src.len()));
    // the picture goes along, faster or slower if the sound does
    let (mut old, mut new) = (0, 0);
    let scenes = t.scenes(r.clone()).into_iter().map(|(n, scene)| {
        old += n;
        let n = (old as f64 * scale).round() as usize - new;
        new += n;
        (n, scene.map(|s| Scene { step: s.step / scale, ..s }))
    });
    let new = Track::new(t.rate, t.channels, vec![Piece { src: Some(src), from, len, scene: None }]).with_scenes(scenes);
    Ok(Done { track: t.replace(r.clone(), &new), changed: r.start..r.start + new.len(), note })
}

fn power(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn gain(x: &mut [Vec<f32>], g: f32) {
    x.iter_mut().flatten().for_each(|s| *s *= g);
}

/// goes through a range block by block. `f` changes each one and is told where it starts.
async fn blocks(tick: &Tick, t: &Track, r: Range<usize>, out: &mut Builder, mut f: impl FnMut(&mut [Vec<f32>], usize)) -> Result<(), Fail> {
    for at in r.clone().step_by(BLOCK) {
        let mut x = t.render(at..(at + BLOCK).min(r.end));
        f(&mut x, at - r.start);
        x.iter().enumerate().for_each(|(c, x)| out.push(c, x));
        tick.at((at - r.start) as f32 / r.len() as f32).await?;
    }
    Ok(())
}

/// a range made louder, but never too loud
async fn limited(tick: &Tick, t: &Track, r: Range<usize>, db: f32) -> Result<Source, Fail> {
    let mut out = Builder::new(t.rate, t.channels, t.tight());
    let mut limiter = dsp::Limiter::new(t.rate, 0.891);
    for at in r.clone().step_by(BLOCK) {
        let n = BLOCK.min(r.end - at);
        let mut x = t.render(at..(at + n + limiter.ahead).min(r.end));
        gain(&mut x, power(db));
        limiter.run(&mut x, n);
        x.iter().enumerate().for_each(|(c, x)| out.push(c, &x[..n]));
        tick.at((at - r.start) as f32 / r.len() as f32).await?;
    }
    Ok(out.finish())
}

/// makes a clip fit the track it is pasted into
pub async fn fit(tick: &Tick, mut clip: Track, rate: u32, channels: usize) -> Result<Track, Fail> {
    if clip.channels != channels {
        let mut out = Builder::new(clip.rate, channels, clip.tight());
        for at in (0..clip.len()).step_by(BLOCK) {
            let x = clip.render(at..(at + BLOCK).min(clip.len()));
            let mix: Vec<f32> = (0..x[0].len()).map(|i| x.iter().map(|c| c[i]).sum::<f32>() / x.len() as f32).collect();
            (0..channels).for_each(|c| out.push(c, &mix));
            tick.at(0.3 * at as f32 / clip.len() as f32).await?;
        }
        clip = Track::from_source(out.finish());
    }
    if clip.rate != rate {
        let mut out = Builder::new(rate, channels, clip.tight());
        dsp::resample(&tick.part(0.3, 1.0), &clip, 0..clip.len(), clip.rate as f64, rate as f64, &mut out).await?;
        clip = Track::from_source(out.finish());
    }
    Ok(clip)
}

/// how loud it is, in decibels, every `step` samples
fn levels(t: &Track, r: Range<usize>, step: usize) -> Vec<f32> {
    let level = |at: usize| (0..t.channels).map(|c| t.overview(c, at..at + step).rms()).fold(0.0, f32::max);
    (0..r.len() / step).map(|i| 20.0 * level(r.start + i * step).max(1e-5).log10()).collect()
}

/// how loud the noise and the voices are
fn floor_and_voice(level: &[f32]) -> (f32, f32) {
    let mut sorted = level.to_vec();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    (sorted[n / 12], sorted[n - 1 - n / 12])
}

/// what a voice in `r` has at least, even if it is a quiet one
pub fn quiet_voice(t: &Track, r: Range<usize>) -> f32 {
    let level = levels(t, r, BIN.max(t.rate as usize / 100));
    if level.is_empty() { -70.0 } else { (floor_and_voice(&level).1 - 25.0).max(-70.0) }
}

/// the parts of `r` where nobody is talking. what counts as quiet depends on the recording:
/// it is measured against its own noise and its own voice.
pub fn pauses(t: &Track, r: Range<usize>) -> Vec<Range<usize>> {
    pauses_between(t, r, f32::MIN)
}

/// the same for a part of a recording in which maybe nobody says anything. then all of it is a pause if it is not as loud as `voice`.
pub fn pauses_between(t: &Track, r: Range<usize>, voice: f32) -> Vec<Range<usize>> {
    let step = BIN.max(t.rate as usize / 100);
    let level = levels(t, r.clone(), step);
    let n = level.len();
    if n < 8 {
        return vec![];
    }
    let (floor, loud) = floor_and_voice(&level);
    let voice = loud.max(voice);
    if voice - floor < 6.0 {
        return vec![];
    }
    let line = (floor + (voice - floor) * 0.42).max(floor + 3.0);
    // leave a bit of room around words, more after them because they ring out
    let (before, after) = (t.rate as usize * 6 / 100 / step + 1, t.rate as usize * 9 / 100 / step + 1);
    let shortest = t.rate as usize * 22 / 100 / step;
    let mut out = vec![];
    let mut i = 0;
    while i < n {
        if level[i] > line {
            i += 1;
            continue;
        }
        let begin = i;
        // a click inside of a pause does not end it
        while i < n && (level[i] <= line || level[i..(i + 4).min(n)].iter().any(|&l| l <= line)) {
            i += 1;
        }
        let a = if begin == 0 { 0 } else { begin + after };
        let b = if i == n { n } else { i.saturating_sub(before) };
        if b > a && b - a >= shortest.min(12) && i - begin >= shortest {
            out.push(r.start + a * step..if i == n { r.end } else { r.start + b * step });
        }
    }
    out
}

/// what has to go so that no pause is longer than `keep` seconds
pub fn long_pauses(t: &Track, r: Range<usize>, keep: f32) -> Vec<Range<usize>> {
    let keep = (keep * t.rate as f32) as usize;
    pauses(t, r)
        .into_iter()
        .filter(|p| p.len() > keep + t.rate as usize / 50)
        .map(|p| p.start + keep / 2..p.end - (keep - keep / 2))
        .collect()
}

/// the phrase around a position, or the pause if that is what is there
pub fn phrase(t: &Track, at: usize) -> Range<usize> {
    // looking at half a minute around the spot is enough, and keeps it quick
    let near = t.rate as usize * 15;
    let r = at.saturating_sub(near)..(at + near).min(t.len());
    let gaps = pauses(t, r.clone());
    if let Some(p) = gaps.iter().find(|p| p.contains(&at)) {
        return p.clone();
    }
    let a = gaps.iter().rev().find(|p| p.end <= at).map_or(r.start, |p| p.end);
    let b = gaps.iter().find(|p| p.start > at).map_or(r.end, |p| p.start);
    a..b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Source, job::wait};

    const RATE: usize = 44_100;

    /// three words with hissing pauses of 1.2 and 0.8 seconds
    fn talk() -> Track {
        let mut x = vec![0.0f32; RATE * 5];
        for (from, to) in [(0.4, 1.0), (2.2, 3.0), (3.8, 4.6)] {
            let (from, to) = ((from * RATE as f32) as usize, (to * RATE as f32) as usize);
            for (i, s) in x[from..to].iter_mut().enumerate() {
                *s = (i as f32 * 0.03).sin() * 0.4;
            }
        }
        let mut seed = 9u32;
        for s in &mut x {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *s += (seed as f32 / u32::MAX as f32 - 0.5) * 0.02;
        }
        Track::from_source(Source::new(RATE as u32, vec![x]))
    }

    fn secs(r: &Range<usize>) -> (f32, f32) {
        (r.start as f32 / RATE as f32, r.end as f32 / RATE as f32)
    }

    #[test]
    fn finds_pauses_between_words() {
        let t = talk();
        let p = pauses(&t, 0..t.len());
        assert_eq!(p.len(), 4, "{:?}", p.iter().map(secs).collect::<Vec<_>>());
        let (a, b) = secs(&p[1]);
        assert!((1.0..1.25).contains(&a) && (2.0..2.2).contains(&b), "{a} {b}");
    }

    #[test]
    fn a_double_click_takes_one_word() {
        let t = talk();
        let (a, b) = secs(&phrase(&t, RATE * 26 / 10));
        assert!((2.0..2.2).contains(&a) && (3.0..3.25).contains(&b), "{a} {b}");
    }

    #[test]
    fn long_pauses_shrink_and_words_stay() {
        let t = talk();
        let d = wait(apply(&Tick::quiet(), &t, 0..t.len(), Effect::Pauses { keep: 0.3 })).unwrap();
        assert!(d.track.seconds() < 4.1, "{}", d.track.seconds());
        assert!(long_pauses(&d.track, 0..d.track.len(), 0.35).is_empty());
        let sum = |t: &Track| t.render(0..t.len())[0].iter().map(|s| s.abs()).sum::<f32>();
        assert!(sum(&d.track) > sum(&t) * 0.98);
    }

    #[test]
    fn effects_only_touch_the_selection() {
        let t = talk();
        let r = RATE..RATE * 3;
        let before = &t.render(0..t.len())[0];
        for e in [
            Effect::Volume { db: -6.0 },
            Effect::FadeIn,
            Effect::FadeOut,
            Effect::Reverse,
            Effect::Silence,
            Effect::Clean { amount: 1.0 },
            Effect::Peak { db: -1.0 },
            Effect::Loudness { lufs: -16.0 },
            Effect::Pitch { steps: 3.0 },
            Effect::Tone { low_cut: true, bass: 3.0, voice: 2.0, treble: -4.0 },
            Effect::Mono,
        ] {
            let d = wait(apply(&Tick::quiet(), &t, r.clone(), e)).unwrap();
            let after = &d.track.render(0..d.track.len())[0];
            assert_eq!(after.len(), before.len(), "{e:?}");
            assert_eq!(after[..r.start - 200], before[..r.start - 200], "{e:?}");
            assert_eq!(after[r.end + 200..], before[r.end + 200..], "{e:?}");
        }
    }

    #[test]
    fn speed_changes_the_length() {
        let t = talk();
        for keep_pitch in [true, false] {
            let d = wait(apply(&Tick::quiet(), &t, RATE..RATE * 3, Effect::Speed { times: 2.0, keep_pitch })).unwrap();
            assert_eq!(d.changed.len(), RATE);
            assert_eq!(d.track.len(), t.len() - RATE);
        }
    }

    #[test]
    fn loudness_lands_where_it_should() {
        // the second one has peaks in the way
        let peaks = |i: usize| (i as f32 * 0.05).sin() * if i % 9000 < 90 { 0.8 } else { 0.05 };
        let spiky = Track::from_source(Source::new(RATE as u32, vec![(0..RATE * 4).map(peaks).collect()]));
        for (t, lufs) in [(talk(), -18.0), (spiky, -14.0)] {
            let d = wait(apply(&Tick::quiet(), &t, 0..t.len(), Effect::Loudness { lufs })).unwrap();
            let now = wait(dsp::loudness(&Tick::quiet(), &d.track, 0..d.track.len())).unwrap().unwrap() as f32;
            assert!((now - lufs).abs() < 0.4, "{now}");
            assert!(d.note.unwrap().ends_with(&format!("now {now:.1}")));
        }
    }

    #[test]
    fn no_clicks_and_no_holes_at_the_edges() {
        let t = Track::from_source(Source::new(RATE as u32, vec![(0..RATE * 4).map(|i| (i as f32 * 0.03).sin() * 0.5).collect()]));
        for e in [
            Effect::Reverse,
            Effect::Speed { times: 0.5, keep_pitch: true },
            Effect::Speed { times: 0.8, keep_pitch: true },
            Effect::Speed { times: 2.0, keep_pitch: true },
            Effect::Pitch { steps: -7.0 },
            Effect::Pitch { steps: 7.0 },
        ] {
            for r in [RATE..RATE * 2 + 57, 0..t.len()] {
                let d = wait(apply(&Tick::quiet(), &t, r.clone(), e)).unwrap();
                let x = &d.track.render(0..d.track.len())[0];
                let step = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
                assert!(step < 0.05, "{e:?} {r:?}: a step of {step}");
                // the last bits fade, and that is fine
                let quietest = x[..x.len() - 200].as_chunks::<300>().0.iter().map(|c| c.iter().fold(0.0f32, |m, s| m.max(s.abs())));
                let quietest = quietest.fold(1.0, f32::min);
                assert!(quietest > 0.3, "{e:?} {r:?}: down to {quietest}");
            }
        }
    }
}
