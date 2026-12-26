//! playing the track

use crate::track::Track;
use std::ops::Range;

#[cfg(not(target_arch = "wasm32"))]
pub use desktop::Player;
#[cfg(target_arch = "wasm32")]
pub use web::Player;

/// a short dropout or a new pair of headphones is no reason to stop
#[cfg(not(target_arch = "wasm32"))]
pub fn fatal(e: &cpal::Error) -> bool {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun)
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use super::*;
    use cpal::{
        FromSample, SampleFormat, SizedSample, Stream,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    };
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    #[derive(Default)]
    struct Shared {
        play: Option<Play>,
        broken: bool,
    }

    struct Play {
        track: Track,
        at: f64,
        range: Range<usize>,
        looped: bool,
        /// goes up at the start and down at the end, so neither one clicks
        gain: f32,
        stopping: bool,
        done: bool,
        /// what will be coming out of the speakers, and when
        heard: Option<(Instant, f64)>,
        /// when the last bit of it has been heard
        over: Option<Instant>,
        taps: Arc<Taps>,
    }

    #[derive(Default)]
    pub struct Player {
        shared: Arc<Mutex<Shared>>,
        out: Option<(Stream, u32)>,
    }

    impl Player {
        pub fn play(&mut self, track: &Track, from: usize, range: Range<usize>, looped: bool) -> Result<(), String> {
            if self.shared.lock().unwrap().broken {
                self.out = None;
            }
            if self.out.is_none() {
                self.out = Some(open(&self.shared).map_err(|e| format!("could not play sound: {e}"))?);
            }
            let (stream, rate) = self.out.as_ref().unwrap();
            let play = Play {
                track: track.clone(),
                at: from as f64,
                range,
                looped,
                gain: 0.0,
                stopping: false,
                done: false,
                heard: None,
                over: None,
                taps: Arc::new(Taps::new(track.rate as f64 / *rate as f64)),
            };
            // the old one is dropped here and not on the audio thread, which must never wait
            let old = self.shared.lock().unwrap().play.replace(play);
            drop(old);
            stream.play().map_err(|e| format!("could not play sound: {e}"))
        }

        pub fn stop(&mut self) {
            if let Some(p) = &mut self.shared.lock().unwrap().play {
                p.stopping = true;
            }
        }

        /// the sample that can be heard right now, or nothing when it is quiet
        pub fn position(&self) -> Option<f64> {
            let s = self.shared.lock().unwrap();
            let p = s.play.as_ref()?;
            if p.stopping || s.broken {
                return None;
            }
            let Some((when, at)) = p.heard else { return Some(p.at) };
            let late = when.elapsed().as_secs_f64() - when.saturating_duration_since(Instant::now()).as_secs_f64();
            let now = at + late * p.track.rate as f64;
            if p.done && now >= p.range.end as f64 {
                return None;
            }
            Some(now.clamp(p.range.start as f64, p.range.end as f64))
        }

        /// lets the sound card sleep. returns false when it is too early for that.
        pub fn rest(&mut self) -> bool {
            let mut s = self.shared.lock().unwrap();
            if s.play.as_ref().is_some_and(|p| p.over.is_none_or(|t| Instant::now() < t)) {
                return false;
            }
            if s.play.take().is_some()
                && let Some((stream, _)) = &self.out
            {
                drop(s);
                let _ = stream.pause();
            }
            true
        }
    }

    fn open(shared: &Arc<Mutex<Shared>>) -> Result<(Stream, u32), cpal::Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| cpal::Error::with_message(cpal::ErrorKind::DeviceNotAvailable, "there are no speakers"))?;
        let cfg = device.default_output_config()?;
        shared.lock().unwrap().broken = false;
        let rate = cfg.sample_rate();
        let s = shared.clone();
        let stream = match cfg.sample_format() {
            SampleFormat::I16 => build::<i16>(&device, cfg.config(), s),
            SampleFormat::I32 => build::<i32>(&device, cfg.config(), s),
            SampleFormat::U16 => build::<u16>(&device, cfg.config(), s),
            SampleFormat::U8 => build::<u8>(&device, cfg.config(), s),
            _ => build::<f32>(&device, cfg.config(), s),
        }?;
        Ok((stream, rate))
    }

    fn build<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        cfg: cpal::StreamConfig,
        shared: Arc<Mutex<Shared>>,
    ) -> Result<Stream, cpal::Error> {
        let (ch, rate) = (cfg.channels as usize, cfg.sample_rate);
        let mut mix = vec![];
        let mut scratch = vec![];
        let errors = shared.clone();
        device.build_output_stream(
            cfg,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                mix.clear();
                mix.resize(out.len(), 0.0f32);
                if let Some(p) = &mut shared.lock().unwrap().play {
                    let t = info.timestamp();
                    let when = Instant::now() + t.playback.duration_since(t.callback);
                    if !p.done {
                        p.heard = Some((when, p.at));
                    }
                    p.fill(&mut mix, ch, rate, &mut scratch);
                    if p.done && p.over.is_none() {
                        p.over = Some(when + Duration::from_millis(80));
                    }
                }
                for (o, s) in out.iter_mut().zip(&mix) {
                    *o = T::from_sample(s.clamp(-1.0, 1.0));
                }
            },
            move |e| {
                if crate::player::fatal(&e) {
                    errors.lock().unwrap().broken = true;
                }
            },
            None,
        )
    }

    impl Play {
        fn fill(&mut self, out: &mut [f32], ch: usize, rate: u32, scratch: &mut Vec<f32>) {
            let step = self.track.rate as f64 / rate as f64;
            let ramp = 1.0 / (rate as f32 * 0.004);
            let mut frames = out.chunks_mut(ch);
            let mut left = frames.len();
            while left > 0 && !self.done {
                let n = left.min((((self.range.end as f64 - self.at) / step).ceil() as usize).max(1));
                let first = self.at.floor() as isize - TAPS as isize + 1;
                let need = (n as f64 * step).ceil() as usize + 2 * TAPS + 2;
                scratch.clear();
                scratch.resize(need * self.track.channels, 0.0);
                for (c, s) in scratch.chunks_mut(need).enumerate() {
                    let skip = (-first).max(0) as usize;
                    self.track.read(c, (first + skip as isize) as usize, &mut s[skip..]);
                }
                for i in 0..n {
                    self.gain = if self.stopping { self.gain - ramp } else { (self.gain + ramp).min(1.0) };
                    if self.gain <= 0.0 {
                        self.done = true;
                        return;
                    }
                    let frame = frames.next().unwrap();
                    let at = self.at + i as f64 * step - first as f64;
                    for (c, o) in frame.iter_mut().enumerate() {
                        // one channel plays on both sides, and nothing goes to extra speakers
                        let from = if self.track.channels == 1 && c < 2 { 0 } else { c };
                        if from < self.track.channels {
                            *o = self.taps.at(&scratch[from * need..(from + 1) * need], at) * self.gain;
                        }
                    }
                }
                self.at += n as f64 * step;
                left -= n;
                if self.at >= self.range.end as f64 {
                    if self.looped {
                        self.at = self.range.start as f64;
                    } else {
                        self.done = true;
                    }
                }
            }
        }
    }

    const TAPS: usize = 12;
    const PHASES: usize = 256;

    /// reads between samples, for when the speakers run at another rate than the file
    struct Taps(Vec<[f32; TAPS * 2]>);

    impl Taps {
        fn new(step: f64) -> Self {
            let cut = if step == 1.0 { 1.0 } else { 0.95 / step.max(1.0) };
            Taps(
                (0..=PHASES)
                    .map(|p| {
                        let mut row = [0.0f64; TAPS * 2];
                        for (i, v) in row.iter_mut().enumerate() {
                            let t = i as f64 - (TAPS - 1) as f64 - p as f64 / PHASES as f64;
                            let x = std::f64::consts::PI * t * cut;
                            let w = (std::f64::consts::FRAC_PI_2 * t / TAPS as f64).cos().max(0.0).powi(2);
                            *v = if t.abs() < 1e-9 { 1.0 } else { x.sin() / x * w };
                        }
                        let sum: f64 = row.iter().sum();
                        row.map(|v| (v / sum) as f32)
                    })
                    .collect(),
            )
        }

        fn at(&self, x: &[f32], at: f64) -> f32 {
            let i = at as usize;
            let p = (at - i as f64) * PHASES as f64;
            let (k, f) = (p as usize, p.fract() as f32);
            let x = &x[i + 1 - TAPS..i + 1 + TAPS];
            let (a, b) = (&self.0[k], &self.0[k + 1]);
            x.iter().zip(a.iter().zip(b)).map(|(x, (a, b))| x * (a + (b - a) * f)).sum()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::audio::Source;

        fn run(track: &Track, range: Range<usize>, looped: bool, rate: u32, frames: usize) -> (Vec<f32>, bool) {
            let taps = Arc::new(Taps::new(track.rate as f64 / rate as f64));
            let mut p = Play {
                track: track.clone(),
                at: range.start as f64,
                range,
                looped,
                gain: 1.0,
                stopping: false,
                done: false,
                heard: None,
                over: None,
                taps,
            };
            let mut out = vec![0.0; frames * 2];
            // blocks of an odd size, like some sound cards use
            for b in out.chunks_mut(2 * 333) {
                p.fill(b, 2, rate, &mut vec![]);
            }
            (out.iter().step_by(2).copied().collect(), p.done)
        }

        fn tone(rate: u32) -> Track {
            Track::from_source(Source::new(rate, vec![(0..rate).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()]))
        }

        #[test]
        fn plays_exactly_what_is_there() {
            let t = tone(48_000);
            let (out, done) = run(&t, 1000..6000, false, 48_000, 8000);
            assert!(done);
            let want = &t.render(1000..6000)[0];
            assert!(out.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-5));
            assert!(out[5000..].iter().all(|s| *s == 0.0));
        }

        #[test]
        fn other_rates_sound_the_same() {
            let t = tone(44_100);
            let (out, _) = run(&t, 0..44_100, false, 48_000, 48_000);
            for (i, s) in out.iter().enumerate().skip(100).take(47_000) {
                let want = (i as f64 * 44_100.0 / 48_000.0 * 0.05).sin() * 0.5;
                assert!((*s as f64 - want).abs() < 2e-3, "sample {i}");
            }
        }

        #[test]
        fn a_loop_goes_round() {
            let t = tone(48_000);
            let (out, done) = run(&t, 0..1000, true, 48_000, 5000);
            assert!(!done);
            assert!((out[2500] - out[500]).abs() < 1e-5);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque, rc::Rc};
    use wasm_bindgen::{JsCast, prelude::*};
    use web_sys::{AudioBufferSourceNode, AudioContext, AudioContextOptions};

    /// the browser is given short pieces a little ahead of time
    struct Play {
        ctx: AudioContext,
        track: Track,
        range: Range<usize>,
        looped: bool,
        next: usize,
        when: f64,
        ended: bool,
        /// when each piece starts, where it is from, how long it is
        queue: VecDeque<(f64, usize, usize, AudioBufferSourceNode)>,
    }

    #[derive(Default)]
    pub struct Player {
        ctx: Option<(AudioContext, u32)>,
        play: Rc<RefCell<Option<Play>>>,
        timer: Option<(i32, Closure<dyn FnMut()>)>,
    }

    impl Player {
        pub fn play(&mut self, track: &Track, from: usize, range: Range<usize>, looped: bool) -> Result<(), String> {
            self.stop();
            if self.ctx.as_ref().is_none_or(|(_, r)| *r != track.rate) {
                if let Some((old, _)) = self.ctx.take() {
                    let _ = old.close();
                }
                let o = AudioContextOptions::new();
                o.set_sample_rate(track.rate as f32);
                let ctx = AudioContext::new_with_context_options(&o)
                    .or_else(|_| AudioContext::new())
                    .map_err(|_| "this browser does not play sound".to_string())?;
                self.ctx = Some((ctx, track.rate));
            }
            let ctx = self.ctx.as_ref().unwrap().0.clone();
            let _ = ctx.resume();
            let when = ctx.current_time() + 0.05;
            let mut p = Play { ctx, track: track.clone(), range, looped, next: from, when, ended: false, queue: VecDeque::new() };
            p.pump();
            *self.play.borrow_mut() = Some(p);
            if self.timer.is_none() {
                let play = self.play.clone();
                // keeps going when the tab is in the background and nothing is drawn
                let f = Closure::<dyn FnMut()>::new(move || {
                    if let Some(p) = play.borrow_mut().as_mut() {
                        p.pump();
                    }
                });
                let id = web_sys::window()
                    .unwrap()
                    .set_interval_with_callback_and_timeout_and_arguments_0(f.as_ref().unchecked_ref(), 200)
                    .unwrap_or(0);
                self.timer = Some((id, f));
            }
            Ok(())
        }

        pub fn stop(&mut self) {
            if let Some(p) = self.play.borrow_mut().take() {
                for (.., node) in p.queue {
                    #[allow(deprecated)]
                    let _ = node.stop();
                }
            }
        }

        pub fn position(&self) -> Option<f64> {
            let play = self.play.borrow();
            let p = play.as_ref()?;
            let late = js_sys::Reflect::get(&p.ctx, &"outputLatency".into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
            let now = p.ctx.current_time() - late;
            let rate = p.track.rate as f64;
            let mut at = None;
            for (when, from, len, _) in &p.queue {
                if *when <= now {
                    at = Some((from, len, (now - when) * rate));
                }
            }
            match at {
                None => p.queue.front().map(|q| q.1 as f64),
                Some((_, len, t)) if p.ended && t > *len as f64 => None,
                Some((from, len, t)) => Some(*from as f64 + t.min(*len as f64)),
            }
        }

        pub fn rest(&mut self) -> bool {
            if self.play.borrow_mut().take().is_some()
                && let Some((ctx, _)) = &self.ctx
            {
                let _ = ctx.suspend();
            }
            true
        }
    }

    impl Play {
        fn pump(&mut self) {
            let now = self.ctx.current_time();
            while self.queue.len() > 1 && self.queue[1].0 < now - 0.5 {
                self.queue.pop_front();
            }
            self.when = self.when.max(now);
            // a tab in the background is only woken once a second
            while !self.ended && self.when < now + 2.5 {
                let n = (self.track.rate as usize / 4).min(self.range.end - self.next.min(self.range.end));
                if n > 0 && self.piece(n).is_err() {
                    self.ended = true;
                    return;
                }
                self.when += n as f64 / self.track.rate as f64;
                self.next += n;
                if self.next >= self.range.end {
                    if self.looped && !self.range.is_empty() {
                        self.next = self.range.start;
                    } else {
                        self.ended = true;
                    }
                }
            }
        }

        fn piece(&mut self, n: usize) -> Result<(), JsValue> {
            let b = self.ctx.create_buffer(self.track.channels as u32, n as u32, self.track.rate as f32)?;
            let mut x = vec![0.0; n];
            for c in 0..self.track.channels {
                self.track.read(c, self.next, &mut x);
                b.copy_to_channel(&x, c as i32)?;
            }
            let node = self.ctx.create_buffer_source()?;
            node.set_buffer(Some(&b));
            node.connect_with_audio_node(&self.ctx.destination())?;
            node.start_with_when(self.when)?;
            self.queue.push_back((self.when, self.next, n, node));
            Ok(())
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.stop();
            if let Some((id, _)) = &self.timer {
                web_sys::window().unwrap().clear_interval_with_handle(*id);
            }
        }
    }
}
