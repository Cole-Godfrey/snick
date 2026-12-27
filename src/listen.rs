//! writes down a track in the background, one part after another

use crate::{
    audio::Builder,
    dsp,
    helpers::Helpers,
    job::{Fail, Job, Tick},
    speech,
    track::Track,
    words::{Part, Word, is_um},
};
use std::{ops::Range, sync::mpsc};

/// always the same version of the models
const FROM: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/";

/// which model
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Choice {
    /// one that only knows english does that better
    pub english: bool,
    /// a bigger one, which gets more words right but takes four times as long
    pub careful: bool,
}

impl Choice {
    pub fn name(self) -> &'static str {
        match (self.english, self.careful) {
            (true, false) => "ggml-base.en-q5_1.bin",
            (false, false) => "ggml-base-q5_1.bin",
            (true, true) => "ggml-small.en-q5_1.bin",
            (false, true) => "ggml-small-q5_1.bin",
        }
    }

    pub fn address(self) -> String {
        format!("{FROM}{}", self.name())
    }

    /// in bytes
    pub fn size(self) -> u64 {
        match (self.english, self.careful) {
            (true, false) => 59_721_011,
            (false, false) => 59_707_625,
            (true, true) => 190_098_681,
            (false, true) => 190_085_487,
        }
    }

    pub fn mb(self) -> u64 {
        (self.size() + 500_000) / 1_000_000
    }
}

pub enum News {
    /// the model is there
    Ready,
    Heard(Vec<Part>),
}

pub struct Listener {
    pub job: Job<()>,
    pub news: mpsc::Receiver<News>,
    /// the model is there
    pub ready: bool,
}

impl Listener {
    pub fn start(ctx: &egui::Context, t: Track, r: Range<usize>, c: Choice) -> Self {
        let (send, news) = mpsc::channel();
        let job = Job::start(ctx, "", move |tick| async move {
            run(&tick, &t, r, c, &mut |n| {
                let _ = send.send(n);
            })
            .await
        });
        Listener { job, news, ready: false }
    }
}

/// `tell` gets the words of every part as soon as they are there. the parts are in no special order.
pub async fn run(tick: &Tick, t: &Track, r: Range<usize>, c: Choice, tell: &mut dyn FnMut(News)) -> Result<(), Fail> {
    let parts = speech::portions(t, r);
    let mut helpers = Helpers::new(tick, c, parts.len()).await?;
    tell(News::Ready);
    tick.at(0.0).await?;
    let total = parts.iter().map(Range::len).sum::<usize>().max(1) as f32;
    let mut parts = parts.into_iter();
    let mut busy = vec![None; helpers.count()];
    // the first part with words in it tells the language, so the others wait for that
    let (mut language, mut known) = (None, c.english);
    loop {
        for who in 0..busy.len() {
            if busy[who].is_none()
                && (known || busy.iter().all(Option::is_none))
                && let Some(p) = parts.next()
            {
                helpers.give(who, tick.part(0.0, p.len() as f32 / total), sound(tick, t, p.clone()).await?, language);
                busy[who] = Some(p);
            }
        }
        if busy.iter().all(Option::is_none) {
            return Ok(());
        }
        let heard = helpers.next().await?;
        if !known && !heard.words.is_empty() {
            (language, known) = (heard.language, true);
        }
        if let Some(p) = busy[heard.who].take() {
            tell(News::Heard(belong(t, p, heard.words, c.english || heard.language == Some(speech::ENGLISH))));
        }
    }
}

/// a part of the track the way the model wants it
async fn sound(tick: &Tick, t: &Track, r: Range<usize>) -> Result<Vec<f32>, Fail> {
    let mut out = Builder::new(speech::RATE, t.channels, false);
    dsp::resample(&tick.part(0.0, 0.0), t, r, t.rate as f64, speech::RATE as f64, &mut out).await?;
    let part = Track::from_source(out.finish());
    let all = part.render(0..part.len());
    Ok((0..part.len()).map(|i| all.iter().map(|c| c[i]).sum::<f32>() / all.len() as f32).collect())
}

/// words that were written down before: when each of them begins and ends, in seconds, and the word itself
pub fn known(t: &Track, text: &str) -> Vec<Part> {
    let word = |l: &str| {
        let mut l = l.splitn(3, ' ');
        let (from, to) = (l.next()?.parse().ok()?, l.next()?.parse().ok()?);
        Some(speech::Word { from, to, text: format!(" {}", l.next()?) })
    };
    belong(t, 0..t.len(), text.lines().filter_map(word).collect(), true)
}

/// says which files the words of a stretch of the track come from, and where they are in there
fn belong(t: &Track, r: Range<usize>, words: Vec<speech::Word>, english: bool) -> Vec<Part> {
    let mut out = vec![];
    let mut at = 0.0;
    let mut words = words.into_iter().peekable();
    for (len, scene) in t.scenes(r) {
        let end = at + len as f64 / t.rate as f64;
        let mut mine = vec![];
        while let Some(w) = words.next_if(|w| (w.from + w.to) / 2.0 < end) {
            mine.push(w);
        }
        if let Some(s) = scene {
            let speed = s.step * t.rate as f64;
            let place = |secs: f64| s.at + (secs.clamp(at, end) - at) * speed;
            let word =
                |w: speech::Word| Word { um: is_um(&w.text, english), from: place(w.from), to: place(w.to), text: w.text, film: s.film };
            out.push(Part { film: s.film, from: s.at, to: place(end), words: mine.into_iter().map(word).collect() });
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Source, track::Scene};

    #[test]
    fn words_find_their_file() {
        let scene = |film, at| Some(Scene { film, at, step: 0.001 });
        let t = Track::from_source(Source::new(1000, vec![vec![0.5; 4000]]));
        // two seconds of one file, half a second of silence, and the rest of another file at double speed
        let fast = Some(Scene { film: 2, at: 30.0, step: 0.002 });
        let t = t.with_scenes([(2000, scene(1, 10.0)), (500, None), (1500, fast)]);
        let word = |text: &str, from, to| speech::Word { text: text.into(), from, to };
        let all = vec![word(" a", 0.0, 0.4), word(" lost", 1.4, 1.9), word(" c", 2.9, 3.0)];
        // the part begins half a second into the track
        let parts = belong(&t, 500..4000, all, true);
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0].film, parts[0].from, parts[0].to), (1, 10.5, 12.0));
        assert_eq!(parts[0].words.len(), 1);
        assert_eq!((parts[1].film, parts[1].from, parts[1].to), (2, 30.0, 33.0));
        assert_eq!(parts[1].words[0].text, " c");
        assert!((parts[1].words[0].from - 31.8).abs() < 1e-9);
    }
}
