//! saves a sound in every format, opens it again and compares

use snick::{
    audio::Source,
    decode,
    effects::{Effect, apply},
    encode::{Format, encode},
    job::{Fail, Tick, wait},
    movie::{Bit, Film},
    platform::{Input, write},
    tags::Tags,
    track::Track,
};
use std::io::Cursor;

fn song(rate: u32, channels: usize) -> Track {
    let step = std::f64::consts::TAU / rate as f64;
    let ch = (0..channels)
        .map(|c| {
            (0..rate as usize * 3)
                .map(|i| {
                    let t = i as f64 * step;
                    let swell = 0.5 + 0.5 * (t * 0.7).sin();
                    ((t * (220.0 + 110.0 * c as f64)).sin() * 0.3 + (t * 1330.0).sin() * 0.1 * swell) as f32
                })
                .collect()
        })
        .collect();
    Track::from_source(Source::new(rate, ch))
}

fn open(bytes: Vec<u8>, name: &str) -> Result<Track, Fail> {
    wait(decode::open(&Tick::quiet(), Box::new(Cursor::new(bytes)), None, name)).map(|(t, ..)| t)
}

/// how much stronger the sound is than the difference, in decibels
fn closeness(a: &Track, b: &Track) -> f64 {
    let (x, y) = (a.render(0..a.len()), b.render(0..a.len()));
    let (mut s, mut n) = (0.0f64, 1e-20f64);
    for (x, y) in x.iter().zip(&y) {
        // the first and last moments of lossy formats are always a bit off
        for (x, y) in x.iter().zip(y).skip(3000).take(a.len() - 6000) {
            s += (x * x) as f64;
            n += ((x - y) * (x - y)) as f64;
        }
    }
    10.0 * (s / n).log10()
}

#[test]
fn every_format_survives_a_round_trip() {
    for (rate, channels) in [(44_100, 2), (48_000, 1), (32_000, 2)] {
        let t = song(rate, channels);
        for (f, at_least) in [
            (Format::Wav { bits: 32 }, 140.0),
            (Format::Wav { bits: 24 }, 120.0),
            (Format::Wav { bits: 16 }, 75.0),
            (Format::Flac { bits: 24 }, 120.0),
            (Format::Flac { bits: 16 }, 75.0),
            (Format::Mp3 { kbps: 192 }, 30.0),
            (Format::Opus { kbps: 128 }, 20.0),
            (Format::M4a { kbps: 128 }, 30.0),
        ] {
            let bytes = wait(encode(&Tick::quiet(), &t, 0..t.len(), f, &Tags::default())).unwrap();
            let back = open(bytes, &format!("x.{}", f.ending())).unwrap();
            assert_eq!(back.channels, channels, "{f:?}");
            if back.rate == rate {
                let c = closeness(&t, &back);
                assert!(c > at_least, "{f:?} at {rate}: {c:.1} db");
            }
            // to the sample, even for the formats that add silence of their own
            let want = (t.seconds() * back.rate as f64).round() as usize;
            assert_eq!(back.len(), want, "{f:?} at {rate}");
        }
    }
}

#[test]
fn unusual_rates_can_be_saved_too() {
    for rate in [8_000, 22_050, 96_000] {
        let t = song(rate, 1);
        for f in [Format::Mp3 { kbps: 128 }, Format::Mp3 { kbps: 320 }, Format::Opus { kbps: 64 }, Format::M4a { kbps: 256 }] {
            let bytes = wait(encode(&Tick::quiet(), &t, 0..t.len(), f, &Tags::default())).unwrap();
            let back = open(bytes, "x").unwrap();
            assert_eq!(back.len(), back.rate as usize * 3, "{f:?} at {rate}");
        }
    }
}

#[test]
fn sixteen_bit_files_come_out_exactly_as_they_went_in() {
    let t = song(44_100, 2);
    let first = wait(encode(&Tick::quiet(), &t, 0..t.len(), Format::Wav { bits: 16 }, &Tags::default())).unwrap();
    let again = open(first.clone(), "x.wav").unwrap();
    let second = wait(encode(&Tick::quiet(), &again, 0..again.len(), Format::Wav { bits: 16 }, &Tags::default())).unwrap();
    assert!(first == second);
}

#[test]
fn title_and_cover_stay_when_saving() {
    let text = vec![
        ("TITLE", "für elise".to_string()),
        ("ARTIST", "a".into()),
        ("TRACKNUMBER", "3".into()),
        ("TRACKTOTAL", "12".into()),
        ("DATE", "1810".into()),
        ("COMMENT", "🎹 x".into()),
    ];
    let tags = Tags { text, cover: Some(("image/png".into(), include_bytes!("../assets/icon.png").to_vec())) };
    let t = song(44_100, 1);
    for f in [Format::Mp3 { kbps: 128 }, Format::Flac { bits: 16 }, Format::Opus { kbps: 64 }, Format::M4a { kbps: 128 }] {
        let bytes = wait(encode(&Tick::quiet(), &t, 0..t.len(), f, &tags)).unwrap();
        let back = open(bytes, &format!("x.{}", f.ending())).unwrap();
        let got = back.sources().next().unwrap().tags.clone();
        assert_eq!(got.text, tags.text, "{f:?}");
        let has_cover = !matches!(f, Format::Opus { .. });
        assert_eq!(got.cover, tags.cover.clone().filter(|_| has_cover), "{f:?}");
        assert_eq!(back.len(), (t.seconds() * back.rate as f64).round() as usize, "{f:?}");
    }
}

/// a quiet tone in kinds of files that are easy to get wrong
#[test]
fn odd_files_open_right() {
    for (name, bytes) in [
        ("big.mov", &include_bytes!("odd/big.mov")[..]),
        ("little.mov", include_bytes!("odd/little.mov")),
        ("opus.mp4", include_bytes!("odd/opus.mp4")),
        ("four.wav", include_bytes!("odd/four.wav")),
        // made with afconvert, with everything above 5 khz made up from what is below
        ("small.m4a", include_bytes!("odd/small.m4a")),
        // six channels, and the one for the bass is much louder
        ("surround.m4a", include_bytes!("odd/surround.m4a")),
    ] {
        let t = open(bytes.to_vec(), name).unwrap();
        assert!((0.1..0.13).contains(&t.seconds()), "{name}: {} s", t.seconds());
        let x = t.render(0..t.len());
        let loud: Vec<f32> = x.iter().map(|c| c.iter().fold(0.0, |m: f32, s| m.max(s.abs()))).collect();
        let want = match name {
            "four.wav" => vec![0.0, 0.125],
            "surround.m4a" => vec![0.125, 0.125],
            _ => vec![0.125],
        };
        assert!(loud.len() == want.len() && loud.iter().zip(&want).all(|(a, b)| (a - b).abs() < 0.02), "{name}: {loud:?}");
    }
}

/// what a player would play, not everything that is still in the file
#[test]
fn videos_open_the_way_they_were_cut() {
    let whole = open(include_bytes!("odd/film.mp4").to_vec(), "film.mp4").unwrap();
    assert_eq!(whole.len(), 44_100 * 3);
    let cut = open(include_bytes!("odd/trimmed.mov").to_vec(), "trimmed.mov").unwrap();
    assert_eq!(cut.len(), 44_100 * 3 / 2);
    assert!(closeness(&cut, &whole.slice(33_075..33_075 + cut.len())) > 60.0);
    // this one starts late, and nothing was recorded for a second in the middle
    let gaps = open(include_bytes!("odd/gaps.mp4").to_vec(), "gaps.mp4").unwrap();
    let loud = |from: f64, to: f64| {
        gaps.render((from * 44_100.0) as usize..(to * 44_100.0) as usize)[0].iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    assert!((gaps.seconds() - 3.0).abs() < 0.8, "{}", gaps.seconds());
    assert_eq!(loud(0.0, 0.6), 0.0);
    assert!(loud(0.8, 1.4) > 0.1 && loud(1.7, 2.4) < 0.01 && loud(2.7, 2.9) > 0.1);
}

#[test]
fn new_sound_goes_back_into_a_video() {
    let folder = std::env::temp_dir().join(format!("snick-film-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for (name, bytes) in [
        ("film.mp4", &include_bytes!("odd/film.mp4")[..]),
        ("trimmed.mov", include_bytes!("odd/trimmed.mov")),
        ("gaps.mp4", include_bytes!("odd/gaps.mp4")),
        ("numbers.mkv", include_bytes!("odd/numbers.mkv")),
        ("parts.mp4", include_bytes!("odd/parts.mp4")),
        // these two are from chrome
        ("recorded.webm", include_bytes!("odd/recorded.webm")),
        ("recorded.mp4", include_bytes!("odd/recorded.mp4")),
    ] {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        let input = Input::Path(path.clone());
        let (t, movie, _) = wait(decode::open(&Tick::quiet(), input.data().unwrap(), None, name)).unwrap();
        let film = Film::new(input, movie.unwrap(), t.len()).unwrap();
        let t = film.marked(&t);
        let quiet = wait(apply(&Tick::quiet(), &t, 0..t.len(), Effect::Volume { db: -6.0 })).unwrap().track;
        // the second time it is written over itself
        for _ in 0..2 {
            let bits = wait(film.with_sound(&Tick::quiet(), &quiet)).unwrap();
            write(&path, Some(film.input()), &bits).unwrap();
            let back = open(std::fs::read(&path).unwrap(), name).unwrap();
            assert_eq!(back.len(), t.len(), "{name}");
            assert!(closeness(&quiet, &back) > 15.0, "{name}: {}", closeness(&quiet, &back));
        }
        // and now without the second in the middle
        let cut = quiet.remove(t.len() / 3..t.len() * 2 / 3);
        let other = folder.join(format!("cut {name}"));
        let bits = wait(film.with_sound(&Tick::quiet(), &cut)).unwrap();
        write(&other, Some(film.input()), &bits).unwrap();
        let back = open(std::fs::read(&other).unwrap(), name).unwrap();
        // some files count in thousandths of a second
        assert!(back.len().abs_diff(cut.len()) <= t.rate as usize / 1000, "{name}");
        assert!(closeness(&cut, &back) > 15.0, "{name}: {}", closeness(&cut, &back));
        std::fs::remove_file(&other).unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        std::fs::write(&path, include_bytes!("odd/four.wav")).unwrap();
        assert!(wait(film.with_sound(&Tick::quiet(), &quiet)).is_err());
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_video_without_sound_can_be_cut() {
    let (name, old) = ("silent.mp4", &include_bytes!("odd/silent.mp4")[..]);
    let input = Input::Bytes(name.into(), old.into());
    let (t, movie, _) = wait(decode::open(&Tick::quiet(), input.data().unwrap(), None, name)).unwrap();
    let film = Film::new(input, movie.unwrap(), t.len()).unwrap();
    let t = film.marked(&t);
    assert!((t.seconds() - 4.0).abs() < 1e-6 && film.no_sound(&t));
    let half = t.remove(0..t.len() / 2);
    let song = song(t.rate, 1).slice(0..t.len() / 4).with_scenes(half.scenes(0..t.len() / 4));
    for new in [half.clone(), half.replace(0..song.len(), &song)] {
        let bits = wait(film.with_sound(&Tick::quiet(), &new)).unwrap().into_iter();
        let bytes = bits.flat_map(|b| match b {
            Bit::New(b) => b,
            Bit::Old(r) => old[r.start as usize..r.end as usize].to_vec(),
        });
        let bytes = bytes.collect::<Vec<_>>();
        let (back, movie, _) = wait(decode::open(&Tick::quiet(), Box::new(Cursor::new(bytes)), None, name)).unwrap();
        assert_eq!((back.len(), movie.unwrap().silent), (new.len(), film.no_sound(&new)));
        assert!(film.no_sound(&new) || closeness(&new, &back) > 15.0);
    }
}

/// some sound does not get smaller as 24 bit flac, but it may not grow either
#[test]
fn loud_noise_does_not_blow_up_a_flac() {
    let mut seed = 3u32;
    let noise = (0..96_000).map(|i| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // bursts between silence are the worst
        if i / 1000 % 5 == 0 { seed as f32 / u32::MAX as f32 * 1.8 - 0.9 } else { 0.0 }
    });
    let t = Track::from_source(Source::new(96_000, vec![noise.collect()]));
    let bytes = wait(encode(&Tick::quiet(), &t, 0..t.len(), Format::Flac { bits: 24 }, &Tags::default())).unwrap();
    assert!(bytes.len() < t.len() * 3 + 3000, "{} bytes for {} samples", bytes.len(), t.len());
    let back = open(bytes, "x.flac").unwrap();
    assert_eq!(back.len(), t.len());
    assert!(closeness(&t, &back) > 120.0);
}

#[test]
fn junk_is_refused_politely() {
    for junk in [vec![], vec![7; 5000], b"just some text, not music at all".repeat(40)] {
        assert!(matches!(open(junk, "song.mp3"), Err(Fail::Because(_))));
    }
}

#[test]
fn a_file_that_was_cut_off_opens_as_far_as_it_goes() {
    let t = song(44_100, 2);
    for f in [Format::Flac { bits: 16 }, Format::Mp3 { kbps: 192 }, Format::Wav { bits: 16 }] {
        let mut bytes = wait(encode(&Tick::quiet(), &t, 0..t.len(), f, &Tags::default())).unwrap();
        bytes.truncate(bytes.len() / 2);
        let back = open(bytes, &format!("x.{}", f.ending())).unwrap();
        assert!(back.seconds() > 1.2, "{f:?}: {}", back.seconds());
    }
}
