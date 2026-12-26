//! what is said, and where. words belong to moments of the file they were heard in,
//! so they stay right whatever is cut, moved or undone.

use crate::track::Track;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// with a space in front if the language has them
    pub text: String,
    /// it is no word, only somebody who thinks out loud
    pub um: bool,
    /// which file, and when in it, in seconds
    pub film: u32,
    pub from: f64,
    pub to: f64,
}

/// a stretch of one file, in seconds, and the words in it
pub struct Part {
    pub film: u32,
    pub from: f64,
    pub to: f64,
    pub words: Vec<Word>,
}

/// a word where it is on the track now, in samples
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub text: String,
    pub um: bool,
    /// the sentence starts here once the um before it is gone
    first: bool,
    /// the comma at the end goes with the um after it
    comma: bool,
    pub at: Range<usize>,
}

/// whether this is only an um. some of them are real words in other languages.
pub fn is_um(text: &str, english: bool) -> bool {
    let bare = text.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
    let everywhere = ["uh", "uhh", "uhm", "umm", "erm", "äh", "ähm", "öh", "öhm", "euh", "ehm"];
    everywhere.contains(&&*bare) || english && ["um", "er"].contains(&&*bare)
}

/// everything that was understood so far, in order
#[derive(Default)]
pub struct Script(Vec<Word>);

impl Script {
    /// adds the words of a part, and forgets what was there before
    pub fn add(&mut self, p: Part) {
        self.0.retain(|w| w.film != p.film || !(p.from..p.to).contains(&((w.from + w.to) / 2.0)));
        self.0.extend(p.words);
        self.0.sort_by(|a, b| a.film.cmp(&b.film).then(a.from.total_cmp(&b.from)));
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// the words that are left on a track, in the order they are heard now
    pub fn on(&self, t: &Track) -> Vec<Said> {
        let (mut out, mut at): (Vec<Said>, _) = (vec![], 0);
        let mut which = vec![];
        for (len, scene) in t.scenes(0..t.len()) {
            if let Some(s) = scene.filter(|s| s.step > 0.0) {
                let end = s.at + len as f64 * s.step;
                let first = self.0.partition_point(|w| (w.film, w.to) < (s.film, s.at));
                for (i, w) in self.0.iter().enumerate().skip(first).take_while(|(_, w)| w.film == s.film && w.from < end) {
                    // a word that was cut in two stays where most of it is
                    if (s.at..end).contains(&((w.from + w.to) / 2.0)) {
                        let place = |t: f64| at + (((t - s.at) / s.step).round().max(0.0) as usize).min(len);
                        let (first, comma) = if w.um { (false, false) } else { self.beside(i) };
                        out.push(Said { text: w.text.clone(), um: w.um, first, comma, at: place(w.from)..place(w.to) });
                        which.push(i);
                    }
                }
            }
            at += len;
        }
        for k in 0..out.len() {
            let gone = |a: Option<usize>, b: Option<usize>| a.zip(b).is_none_or(|(a, b)| a + 1 != b);
            let before = gone(k.checked_sub(1).map(|b| which[b]), Some(which[k]));
            let after = gone(Some(which[k]), which.get(k + 1).copied());
            out[k].text = out[k].without(before, after);
        }
        out
    }

    /// whether a sentence starts with the ums before this word, and whether its comma is only there for the ums after it
    fn beside(&self, i: usize) -> (bool, bool) {
        let um = |u: &&Word| u.um && u.film == self.0[i].film;
        let first = self.0[..i].iter().rev().take_while(um).any(|u| u.text.trim_start().starts_with(char::is_uppercase));
        let after = self.0[i + 1..].iter().take_while(um).last();
        (first, self.0[i].text.ends_with(',') && after.is_some_and(|u| u.text.ends_with(',')))
    }
}

impl Said {
    /// how it is written when the ums before and after it are gone
    fn without(&self, before: bool, after: bool) -> String {
        let text = if self.comma && after { self.text.trim_end_matches(',') } else { &self.text };
        let bare = text.trim_start();
        let mut chars = bare.chars();
        match chars.next().filter(|_| self.first && before) {
            Some(c) => text[..text.len() - bare.len()].chars().chain(c.to_uppercase()).chain(chars).collect(),
            None => text.into(),
        }
    }
}

/// what to take away with some words so that what is left sounds natural.
/// of the pauses before and after them the longer one stays.
pub fn around(all: &[Said], r: Range<usize>, len: usize) -> Range<usize> {
    let (Some(first), Some(last)) = (all.get(r.start), all.get(r.end.wrapping_sub(1))) else { return 0..0 };
    let before = r.start.checked_sub(1).map_or(0, |i| all[i].at.end.min(first.at.start));
    let after = all.get(r.end).map_or(len, |w| w.at.start.max(last.at.end));
    if first.at.start - before >= after - last.at.end { first.at.start..after } else { before..last.at.end }
}

/// what to take away so that every um is gone
pub fn ums(all: &[Said], len: usize) -> Vec<Range<usize>> {
    let mut at = 0;
    let runs = all.chunk_by(|a, b| a.um == b.um).filter_map(|run| {
        at += run.len();
        run[0].um.then(|| around(all, at - run.len()..at, len))
    });
    runs.collect()
}

fn ends(text: &str) -> bool {
    text.trim_end_matches(['"', '\'', '”', '’', ')']).ends_with(['.', '!', '?', '。', '！', '？', '…'])
}

/// the sentence a word is in
pub fn sentence(all: &[Said], i: usize) -> Range<usize> {
    let from = all[..i].iter().rposition(|w| ends(&w.text)).map_or(0, |k| k + 1);
    from..all[i..].iter().position(|w| ends(&w.text)).map_or(all.len(), |k| i + k + 1)
}

/// words that belong together
pub fn paragraphs(all: &[Said], rate: u32) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = vec![];
    for (i, w) in all.iter().enumerate() {
        let new = i.checked_sub(1).is_none_or(|b| {
            let gap = w.at.start.saturating_sub(all[b].at.end) as f64 / rate as f64;
            let long = i - out.last().map_or(0, |r| r.start);
            gap > 2.5 || ends(&all[b].text) && (gap > 1.0 || long > 60)
        });
        match out.last_mut() {
            Some(r) if !new => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

fn text(all: &[Said]) -> String {
    all.iter().map(|w| w.text.as_str()).collect::<String>().trim().into()
}

/// lines to show below a video: from, to and what they say
fn captions(all: &[Said], rate: u32) -> Vec<(f64, f64, String)> {
    const WIDE: usize = 42;
    let secs = |s: usize| s as f64 / rate as f64;
    let letters = |r: Range<usize>| all[r].iter().map(|w| w.text.chars().count()).sum::<usize>();
    let gap = |i: usize| all.get(i + 1).map_or(f64::MAX, |n| secs(n.at.start.saturating_sub(all[i].at.end)));
    let mut parts = vec![];
    let mut from = 0;
    for i in 0..all.len() {
        // short sentences without a pause in between stay together
        let short = i + 1 < all.len() && gap(i) < 0.4 && letters(from..i + 2) < WIDE;
        if gap(i) < 1.0 && (!ends(&all[i].text) || short) {
            continue;
        }
        // long ones are cut into parts of about the same length, best after a comma or a pause
        while from <= i {
            let left = letters(from..i + 1);
            let long = secs(all[i].at.end - all[from].at.start);
            let n = left.div_ceil(2 * WIDE).max((long / 7.0).ceil() as usize).max(1);
            let want = (left / n) as f32;
            let cost = |k: &usize| {
                let comma = all[*k].text.ends_with([',', ';', ':', '，', '、']);
                (letters(from..k + 1) as f32 - want).abs() - if comma { 14.0 } else { 0.0 } - (gap(*k) as f32 * 30.0).min(14.0)
            };
            let to = if n == 1 { i } else { (from..i).min_by(|a, b| cost(a).total_cmp(&cost(b))).unwrap_or(i) };
            parts.push(from..to + 1);
            from = to + 1;
        }
    }
    let show = |r: &Range<usize>| {
        let mut lines = text(&all[r.clone()]);
        let half = lines.len() / 2;
        if lines.chars().count() > WIDE
            && let Some((at, _)) = lines.char_indices().filter(|c| c.1 == ' ').min_by_key(|c| c.0.abs_diff(half))
        {
            lines.replace_range(at..=at, "\n");
        }
        // short ones stay a little longer if there is time
        let (begin, end) = (secs(all[r.start].at.start), secs(all[r.end - 1].at.end));
        (begin, end.max((begin + 1.0).min(end + gap(r.end - 1))), lines)
    };
    parts.iter().map(show).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    /// for video players and youtube
    Srt,
    /// for web pages
    Vtt,
    Plain,
}

impl Style {
    pub fn ending(self) -> &'static str {
        match self {
            Style::Srt => "srt",
            Style::Vtt => "vtt",
            Style::Plain => "txt",
        }
    }

    pub fn from_ending(s: &str) -> Option<Style> {
        [Style::Srt, Style::Vtt, Style::Plain].into_iter().find(|x| x.ending() == s)
    }

    pub fn write(self, all: &[Said], rate: u32) -> String {
        // nobody wants to read those
        let words = all.iter().filter(|w| !w.um);
        let all: &[Said] = &words.map(|w| Said { text: w.without(true, true), ..w.clone() }).collect::<Vec<_>>();
        if self == Style::Plain {
            let all: Vec<String> = paragraphs(all, rate).into_iter().map(|r| text(&all[r])).collect();
            return all.join("\n\n") + "\n";
        }
        let dot = if self == Style::Srt { ',' } else { '.' };
        let time = |s: f64| {
            let ms = (s * 1000.0).round() as u64;
            format!("{:02}:{:02}:{:02}{dot}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
        };
        let mut out = if self == Style::Vtt { "WEBVTT\n\n".to_string() } else { String::new() };
        for (i, (from, to, text)) in captions(all, rate).into_iter().enumerate() {
            if self == Style::Srt {
                out += &format!("{}\n", i + 1);
            }
            out += &format!("{} --> {}\n{text}\n\n", time(from), time(to));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;

    const RATE: usize = 1000;

    /// one word per second, half a second long
    fn talk(words: &str) -> (Track, Script) {
        let n = words.split(' ').count();
        let t = Track::from_source(Source::new(RATE as u32, vec![vec![0.5; n * RATE]]));
        let t = t.marked(7);
        let word = |(i, w): (usize, &str)| Word { text: format!(" {w}"), um: is_um(w, true), film: 7, from: i as f64, to: i as f64 + 0.5 };
        let words = words.split(' ').enumerate().map(word);
        let mut s = Script::default();
        s.add(Part { film: 7, from: 0.0, to: n as f64, words: words.collect() });
        (t, s)
    }

    fn read(s: &Script, t: &Track) -> String {
        text(&s.on(t))
    }

    #[test]
    fn words_go_where_their_sound_goes() {
        let (t, s) = talk("a b c d e f");
        assert_eq!(read(&s, &t), "a b c d e f");
        let cut = t.remove(2000..4000);
        assert_eq!(read(&s, &cut), "a b e f");
        assert_eq!(s.on(&cut)[2].at, 2000..2500);
        // twice, somewhere else, and with silence in between
        let twice = cut.replace(0..0, &t.slice(3000..4000)).replace(1000..1000, &Track::silence(RATE as u32, 1, 500));
        assert_eq!(read(&s, &twice), "d a b e f");
        assert_eq!(s.on(&twice)[1].at, 1500..2000);
        // a word goes with the part that has its middle
        assert_eq!(read(&s, &t.remove(1100..1200)), "a b c d e f");
        assert_eq!(read(&s, &t.remove(1200..1300)), "a c d e f");
    }

    #[test]
    fn listening_again_replaces_the_words() {
        let (t, mut s) = talk("a b c");
        let part = |film, from, to, text: &str| Part {
            film,
            from,
            to,
            words: vec![Word { text: text.into(), um: false, film, from: 1.1, to: 1.4 }],
        };
        s.add(part(7, 1.0, 2.0, " x"));
        assert_eq!(read(&s, &t), "a x c");
        s.add(part(8, 0.0, 9.0, " other"));
        assert_eq!(read(&s, &t), "a x c");
    }

    #[test]
    fn the_longer_pause_stays() {
        let said = |a: usize, b: usize| Said { text: " w".into(), um: false, first: false, comma: false, at: a..b };
        let all = [said(100, 200), said(300, 400), said(900, 1000)];
        // a short pause before it and a long one after it
        assert_eq!(around(&all, 1..2, 2000), 200..400);
        assert_eq!(around(&all, 2..3, 1100), 900..1100);
        assert_eq!(around(&all, 0..1, 2000), 100..300);
        assert_eq!(around(&all, 0..3, 2000), 0..1000);
        assert_eq!(around(&all, 5..6, 2000), 0..0);
    }

    #[test]
    fn ums_can_go() {
        for (word, english, anywhere) in [(" Um,", true, false), (" uh", true, true), ("er...", true, false), (" ähm", true, true)] {
            assert_eq!((is_um(word, true), is_um(word, false)), (english, anywhere), "{word}");
        }
        assert!(!is_um(" uh-huh.", true) && !is_um(" umbrella", true) && !is_um(" -", true) && !is_um("", true));

        let (t, s) = talk("Um, uh, so, um, it works. Er, very well.");
        let cuts = ums(&s.on(&t), t.len());
        assert_eq!(cuts, [0..1500, 3000..4000, 6000..7000]);
        let short = t.remove_all(&cuts);
        // a sentence still starts with a big letter
        assert_eq!(read(&s, &short), "So it works. Very well.");
        assert!(ums(&s.on(&short), short.len()).is_empty());
        // only one of them
        assert_eq!(read(&s, &t.remove(3000..4000)), "Um, uh, so it works. Er, very well.");
        // and nobody reads them
        assert_eq!(read(&s, &t), "Um, uh, so, um, it works. Er, very well.");
        assert_eq!(Style::Plain.write(&s.on(&t), t.rate), "So it works.\n\nVery well.\n");
        assert!(Style::Srt.write(&s.on(&t), t.rate).starts_with("1\n00:00:02,000 --> "));
    }

    #[test]
    fn captions_are_short_and_in_time() {
        let (t, s) = talk("this is one. and here comes a much longer sentence that does not fit into a single line, so it is cut.");
        let all = s.on(&t);
        let srt = Style::Srt.write(&all, t.rate);
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:02,500\nthis is one.\n\n2\n00:00:03,000 --> "), "{srt}");
        assert!(srt.lines().all(|l| l.len() <= 60), "{srt}");
        let vtt = Style::Vtt.write(&all, t.rate);
        assert!(vtt.starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:02.500\nthis is one.\n\n00:00:03.000"), "{vtt}");
        assert_eq!(Style::Plain.write(&all, t.rate).split_whitespace().count(), 22);
        assert_eq!(captions(&all, t.rate).iter().map(|c| c.2.split_whitespace().count()).sum::<usize>(), 22);
        assert_eq!(Style::Srt.write(&[], 1000), "");
    }

    #[test]
    fn a_long_pause_starts_a_new_paragraph() {
        let said = |text: &str, a: usize, b: usize| Said { text: text.into(), um: false, first: false, comma: false, at: a..b };
        let all = [said(" one.", 0, 500), said(" two", 1900, 2000), said(" three", 3000, 3100), said(" four", 6000, 6100)];
        assert_eq!(paragraphs(&all, 1000), [0..1, 1..3, 3..4]);
        assert_eq!(Style::Plain.write(&all, 1000), "one.\n\ntwo three\n\nfour\n");
    }
}
