//! the same tools without a window

use crate::{
    decode,
    effects::{self, Effect},
    encode::{self, Format},
    job::{Fail, Tick, wait},
    listen::{self, Choice, News},
    movie::{Bit, Film},
    platform::{self, Input},
    track::{self, Track},
    words::{self, Script, Style},
};
use std::{ffi::OsString, path::PathBuf};

const HELP: &str = "\
snick [file]             opens the window
snick file -o new ...    works without one. the ending of the new file says what it becomes: mp3, m4a, wav,
                         flac or opus. a video can stay one, then the picture is cut along with the sound.
                         srt, vtt and txt write down what is said, as subtitles or as plain text

  --keep 0:10-1:30       only this part. can be given more than once
  --ums                  cuts out every um and uh it hears
  --clean                takes hiss, hum and traffic out of speech
  --pauses [seconds]     makes every pause at most this long, 0.4 if you give no number
  --speed 1.5            leaves the pitch as it is
  --loudness [lufs]      -16 if you give no number, that suits podcasts
  --english              for --ums, srt, vtt and txt: understands only english, but better
  --careful              for the same: gets more words right, but takes four times as long
  --force                writes over a file that is there already
";

struct Wish {
    from: PathBuf,
    to: PathBuf,
    force: bool,
    keep: Vec<(f64, f64)>,
    ums: bool,
    clean: bool,
    pauses: Option<f32>,
    speed: Option<f32>,
    loudness: Option<f32>,
    choice: Choice,
}

/// nothing if the window should open
pub fn run(args: &[OsString]) -> Option<Result<String, String>> {
    let text: Vec<&str> = args.iter().map(|a| a.to_str().unwrap_or("")).collect();
    match text[..] {
        ["-h" | "--help"] => Some(Ok(HELP.trim_end().into())),
        ["-V" | "--version"] => Some(Ok(format!("snick {}", env!("CARGO_PKG_VERSION")))),
        [] => None,
        [one] if !one.starts_with('-') => None,
        _ => Some(read(args, &text).and_then(|w| work(w).map_err(|e| if let Fail::Because(s) = e { s } else { "stopped".into() }))),
    }
}

fn read(args: &[OsString], text: &[&str]) -> Result<Wish, String> {
    let (mut from, mut to) = (None, None);
    let mut w = Wish {
        from: PathBuf::new(),
        to: PathBuf::new(),
        force: false,
        keep: vec![],
        ums: false,
        clean: false,
        pauses: None,
        speed: None,
        loudness: None,
        choice: Choice { english: false, careful: false },
    };
    let mut i = 0;
    while i < args.len() {
        let next = text.get(i + 1).copied().unwrap_or("");
        let number = next.parse::<f32>().ok().filter(|n| n.is_finite());
        let mut used = 1;
        match text[i] {
            "-o" if i + 1 < args.len() => (to, used) = (Some(PathBuf::from(&args[i + 1])), 2),
            "--force" => w.force = true,
            "--clean" => w.clean = true,
            "--ums" => w.ums = true,
            "--english" => w.choice.english = true,
            "--careful" => w.choice.careful = true,
            "--keep" => {
                w.keep.push(span(next).ok_or("--keep needs two times, like 0:10-1:30")?);
                used = 2;
            }
            "--pauses" => (w.pauses, used) = (Some(number.unwrap_or(0.4).max(0.0)), 1 + number.is_some() as usize),
            "--loudness" => (w.loudness, used) = (Some(number.unwrap_or(-16.0)), 1 + number.is_some() as usize),
            "--speed" => {
                w.speed = Some(number.filter(|n| (0.25..=4.0).contains(n)).ok_or("--speed needs a number from 0.25 to 4")?);
                used = 2;
            }
            a if a.starts_with('-') && a.len() > 1 => return Err(format!("{a} means nothing here. snick --help shows what does")),
            _ if from.is_none() => from = Some(PathBuf::from(&args[i])),
            _ => return Err("only one file at a time".into()),
        }
        i += used;
    }
    w.from = from.ok_or("which file? snick --help shows how it works")?;
    w.to = to.ok_or("where to? add -o and a name")?;
    Ok(w)
}

/// like 1:02:03.5-1:10:00
fn span(s: &str) -> Option<(f64, f64)> {
    let time = |s: &str| s.split(':').try_fold(0.0, |t, part| Some(t * 60.0 + part.parse::<f64>().ok().filter(|n| *n >= 0.0)?));
    let (a, b) = s.split_once('-')?;
    let (a, b) = (time(a)?, time(b)?);
    (a < b).then_some((a, b))
}

fn say(what: &str) {
    eprintln!("{what}");
}

fn listen(tick: &Tick, t: &Track, c: Choice, script: &mut Script) -> Result<(), Fail> {
    if !platform::has_model(c) {
        say(&format!("getting a speech model from hugging face, {} mb", c.size() / 1_000_000));
    }
    let mut tell = |n| match n {
        News::Ready => say("listening"),
        News::Heard(parts) => parts.into_iter().for_each(|p| script.add(p)),
    };
    wait(listen::run(tick, t, 0..t.len(), c, &mut tell))
}

fn work(w: Wish) -> Result<String, Fail> {
    let tick = Tick::quiet();
    let (from, to) = (w.from.display(), w.to.display());
    if w.to.exists() && !w.force {
        return Err(Fail::because(format!("{to} is there already. --force writes over it")));
    }
    let input = Input::Path(w.from.clone());
    let data = input.data().map_err(|e| Fail::because(format!("could not open {from}: {e}")))?;
    let (mut t, movie, _) = wait(decode::open(&tick, data, None, &input.name()))?;
    let film = movie.and_then(|m| Film::new(input, m, t.len()));

    let ending = w.to.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let format = match &ending[..] {
        "mp3" => Some(Format::Mp3 { kbps: 192 }),
        "m4a" => Some(Format::M4a { kbps: 128 }),
        "wav" => Some(Format::Wav { bits: 16 }),
        "flac" => Some(Format::Flac { bits: 24 }),
        "opus" => Some(Format::Opus { kbps: 128 }),
        "mp4" | "mov" | "m4v" | "srt" | "vtt" | "txt" => None,
        _ => return Err(Fail::because(format!("{to} has to end in mp3, m4a, wav, flac, opus, mp4, mov, srt, vtt or txt"))),
    };
    let text = Style::from_ending(&ending);
    if (format.is_some() || text.is_some()) && film.as_ref().is_some_and(|f| f.no_sound(&t)) {
        return Err(Fail::because(format!("there is no sound in {from}")));
    }
    let film = match film.filter(|_| format.is_none() && text.is_none()) {
        Some(f) if f.ending != ending => {
            return Err(Fail::because(format!("the picture is copied as it is, so the new file has to end in .{}", f.ending)));
        }
        None if format.is_none() && text.is_none() => return Err(Fail::because(format!("{from} has no picture that could go into {to}"))),
        f => f,
    };
    t = film.as_ref().map_or_else(|| t.marked(track::film()), |f| f.marked(&t));

    let tags = t.sources().next().map(|s| s.tags.clone()).unwrap_or_default();
    let before = t.seconds();
    if !w.keep.is_empty() {
        let all = t.clone();
        let at = |s: f64| ((s * all.rate as f64).round() as usize).min(all.len());
        t = all.slice(0..0);
        for (a, b) in &w.keep {
            t = t.replace(t.len()..t.len(), &all.slice(at(*a)..at(*b)));
        }
    }
    let mut script = Script::default();
    if w.ums && !t.is_empty() {
        listen(&tick, &t, w.choice, &mut script)?;
        let said = script.on(&t);
        say(&format!("cutting out {} ums", said.iter().filter(|w| w.um).count()));
        t = t.remove_all(&words::ums(&said, t.len()));
    }
    let steps = [
        (w.clean.then_some(Effect::Clean { amount: 1.0 }), "cleaning the voice"),
        (w.pauses.map(|keep| Effect::Pauses { keep }), "shortening pauses"),
        (w.speed.map(|times| Effect::Speed { times, keep_pitch: true }), "changing the speed"),
        (w.loudness.map(|lufs| Effect::Loudness { lufs }), "evening out the loudness"),
    ];
    for (effect, what) in steps {
        if let Some(e) = effect.filter(|_| !t.is_empty()) {
            say(what);
            t = wait(effects::apply(&tick, &t, 0..t.len(), e))?.track;
        }
    }
    if t.is_empty() {
        return Err(Fail::because("nothing would be left"));
    }

    if text.is_none() {
        say("writing");
    }
    let mut count = 0;
    let bits = match (&film, format) {
        (Some(f), _) => wait(f.with_sound(&tick, &t))?,
        (None, Some(f)) => vec![Bit::New(wait(encode::encode(&tick, &t, 0..t.len(), f, &tags))?)],
        (None, None) => {
            if !w.ums {
                listen(&tick, &t, w.choice, &mut script)?;
            }
            let said = script.on(&t);
            if said.is_empty() {
                return Err(Fail::because(format!("i heard no words in {from}")));
            }
            count = said.len();
            vec![Bit::New(text.unwrap_or(Style::Plain).write(&said, t.rate).into())]
        }
    };
    platform::write(&w.to, film.as_ref().map(Film::input), &bits).map_err(|e| Fail::because(format!("could not write {to}: {e}")))?;
    if text.is_some() {
        return Ok(format!("{to} has {count} word{}", if count == 1 { "" } else { "s" }));
    }
    let clock = |s: f64| format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0);
    Ok(format!("{to} is {} long, {from} was {}", clock(t.seconds()), clock(before)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(line: &str) -> Option<Result<String, String>> {
        run(&line.split(' ').filter(|a| !a.is_empty()).map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn times_are_read_the_way_people_write_them() {
        assert_eq!(span("0:10-1:30"), Some((10.0, 90.0)));
        assert_eq!(span("1.5-2"), Some((1.5, 2.0)));
        assert_eq!(span("1:02:03.5-1:10:00"), Some((3723.5, 4200.0)));
        for bad in ["", "3", "2-1", "a-b", "-1-2", "1:-2-3"] {
            assert_eq!(span(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_window_opens_unless_there_is_something_to_write() {
        assert!(ask("").is_none() && ask("a.mp3").is_none());
        assert!(ask("--help").unwrap().unwrap().contains("--pauses"));
        for bad in ["a.mp3 --clean", "-o b.mp3", "a.mp3 b.mp3 -o c.mp3", "a.mp3 -o b.mp3 --speed 9", "a.mp3 -o b.mp3 --what", "a.mp3 -o"] {
            assert!(ask(bad).unwrap().is_err(), "{bad}");
        }
    }

    #[test]
    fn it_does_the_whole_job() {
        let folder = std::env::temp_dir().join(format!("snick-cli-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (film, new) = (folder.join("a.mp4"), folder.join("b.mp4"));
        std::fs::write(&film, include_bytes!("../tests/odd/film.mp4")).unwrap();
        let args = |more: &str| format!("{} -o {} --keep 0-1 --keep 0:02-0:03 {more}", film.display(), new.display());
        let said = ask(&args("--loudness -20")).unwrap().unwrap();
        assert!(said.contains("is 0:02.0 long") && said.contains("was 0:03.0"), "{said}");
        assert!(ask(&args("")).unwrap().unwrap_err().contains("--force"));
        assert!(ask(&args("--force --speed 2")).unwrap().unwrap().contains("is 0:01.0 long"));
        let wrong = format!("{} -o {}/c.mov", film.display(), folder.display());
        assert!(ask(&wrong).unwrap().unwrap_err().contains(".mp4"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
