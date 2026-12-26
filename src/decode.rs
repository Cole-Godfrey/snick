//! opening files: wav, mp3, flac, ogg, opus, m4a, aiff, and the sound of mp4, mkv and webm videos

use crate::{
    audio::{Builder, Source},
    job::{Fail, Tick},
    movie::Movie,
    tags::Tags,
    track::{Piece, Track},
};
use std::{io::SeekFrom, sync::Arc};
use symphonia::core::{
    audio::{Channels, Position},
    codecs::audio::{AudioDecoderOptions, well_known::*},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    packet::Packet,
};

pub const ENDINGS: &[&str] =
    &["wav", "mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "aac", "aif", "aiff", "caf", "mp4", "m4v", "mov", "mkv", "mka", "webm"];

/// the sound, and what else is known about it when it comes from an mp4 or mov file
pub async fn open(tick: &Tick, mut data: Box<dyn MediaSource>, name: &str) -> Result<(Track, Option<Movie>), Fail> {
    let mut hint = Hint::new();
    if let Some((_, end)) = name.rsplit_once('.') {
        hint.with_extension(&end.to_lowercase());
    }
    let mut movie = Movie::read(&mut *data);
    if let Some(m) = &movie {
        data = m.only_sound(data);
    }
    data.seek(SeekFrom::Start(0)).map_err(Fail::because)?;
    let stream = MediaSourceStream::new(data, Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| Fail::because("this does not look like a sound file i can read"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| Fail::because("there is no sound in this file"))?;
    let mut params =
        track.codec_params.as_ref().and_then(|c| c.audio()).ok_or_else(|| Fail::because("there is no sound in this file"))?.clone();
    let (id, total) = (track.id, track.num_frames.unwrap_or(0));
    let (delay, padding) = (track.delay, track.padding);
    let step = track.time_base.map_or(0.0, |b| b.numer.get() as f64 / b.denom.get() as f64);
    if let Some(m) = &mut movie {
        m.sound = id;
    }
    let list = movie.as_ref().map(Movie::played).unwrap_or_default();
    if movie.as_ref().is_some_and(Movie::big_end_first) {
        params.codec = match params.codec {
            CODEC_ID_PCM_S24LE => CODEC_ID_PCM_S24BE,
            CODEC_ID_PCM_S32LE => CODEC_ID_PCM_S32BE,
            CODEC_ID_PCM_F32LE => CODEC_ID_PCM_F32BE,
            CODEC_ID_PCM_F64LE => CODEC_ID_PCM_F64BE,
            c => c,
        };
    }

    // these already threw away more than 16 bits would
    let tight = [CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_AAC, CODEC_ID_VORBIS, CODEC_ID_OPUS].contains(&params.codec);
    let mut out: Option<Builder> = None;

    // when a packet is due, in seconds
    let kind = format.format_info().short_name;
    let mut start = (kind != "matroska").then_some(0.0);
    let mut due = |p: &Packet| {
        let time = p.pts.get() as f64 * step;
        time - *start.get_or_insert(time)
    };
    // screen recorders leave out what was silent. how many samples are missing before a packet?
    let gap = |due: f64, rate: u32, have: usize| {
        let (n, rate) = (((due * rate as f64) as usize).saturating_sub(have), rate as usize);
        if ["isomp4", "matroska"].contains(&kind) && (rate / 10..rate * 3600).contains(&n) { n } else { 0 }
    };

    if params.codec == CODEC_ID_OPUS {
        // symphonia finds the packets but cannot decode them
        let ch = params.channels.as_ref().map_or(1, |c| c.count());
        if ch > 2 {
            return Err(Fail::because("i cannot open opus files with more than two channels"));
        }
        let mut dec = opus_rs::OpusDecoder::new(48_000, ch).map_err(Fail::because)?;
        let mut buf = vec![0.0; 5760 * ch];
        let head = params.extra_data.as_deref().unwrap_or(&[]);
        let skip = |head: &[u8]| {
            let two = [*head.get(10)?, *head.get(11)?];
            // in an mp4 it is the other way round
            Some(if head[8] == 0 { u16::from_be_bytes(two) } else { u16::from_le_bytes(two) } as u32)
        };
        let mut skip = delay.or_else(|| skip(head)).unwrap_or(0) as usize;
        if !list.is_empty() {
            // the list takes care of that
            skip = 0;
        }
        let padding = padding.unwrap_or(0) as usize;
        let mut wait: Vec<Vec<f32>> = vec![vec![]; ch];
        let to = out.insert(Builder::new(48_000, ch, tight));
        let mut have = 0;
        while let Ok(Some(p)) = format.next_packet() {
            let due = due(&p);
            if p.track_id != id {
                continue;
            }
            let Ok(n) = dec.decode(&p.data, 5760, &mut buf) else { continue };
            let missing = gap(due, 48_000, have);
            have += missing + n;
            let mut skipped = 0;
            for (c, w) in wait.iter_mut().enumerate() {
                w.resize(w.len() + missing, 0.0);
                w.extend(buf[..n * ch].iter().skip(c).step_by(ch));
                // the last bit has to wait, because it may be padding
                let ready = w.len().saturating_sub(padding);
                skipped = skip.min(ready);
                to.push(c, &w[skipped..ready]);
                w.drain(..ready);
            }
            skip -= skipped;
            tick.at(to.len() as f32 / total.max(1) as f32).await?;
        }
    } else {
        let mut dec = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|_| Fail::because("this file uses a format i cannot decode"))?;
        let mut block: Vec<Vec<f32>> = vec![];
        loop {
            let p = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                // a file that stops early still has everything up to that point
                Err(_) if out.is_some() => break,
                Err(e) => return Err(Fail::because(e)),
            };
            let due = due(&p);
            if p.track_id != id {
                continue;
            }
            match dec.decode(&p) {
                Ok(b) => {
                    b.copy_to_vecs_planar(&mut block);
                    if block.len() > 2 {
                        block = to_stereo(&block, b.spec().channels());
                    }
                    if block.is_empty() || b.spec().rate() == 0 {
                        continue;
                    }
                    let to = out.get_or_insert_with(|| Builder::new(b.spec().rate(), block.len(), tight));
                    let missing = vec![0.0; gap(due, b.spec().rate(), to.len())];
                    for c in 0..to.channels() {
                        to.push(c, &missing);
                        to.push(c, &block[c.min(block.len() - 1)]);
                    }
                    tick.at(to.len() as f32 / total.max(1) as f32).await?;
                }
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                Err(e) => return Err(Fail::because(e)),
            }
        }
    }
    let out = out.filter(|b| !b.is_empty()).ok_or_else(|| Fail::because("there is no sound in this file"))?;
    let mut sound = out.finish();
    sound.tags = Tags::read(format.metadata()).into();
    let list = movie.as_ref().map(Movie::played).unwrap_or_default();
    Ok((played(sound, &list), movie))
}

/// only the parts that a player would play. an empty list means everything.
fn played(src: Source, list: &[(Option<f64>, f64)]) -> Track {
    let (rate, channels, len) = (src.rate, src.channels(), src.len());
    let src = Arc::new(src);
    let n = |seconds: f64| (seconds * rate as f64).round() as usize;
    let mut pieces: Vec<Piece> = list
        .iter()
        .map(|&(from, seconds)| match from {
            Some(from) => {
                let from = n(from).min(len);
                Piece { src: Some(src.clone()), from, len: n(seconds).min(len - from), scene: None }
            }
            None => Piece { src: None, from: 0, len: n(seconds.min(3600.0)), scene: None },
        })
        .collect();
    while pieces.last().is_some_and(|p| p.src.is_none() || p.len == 0) {
        pieces.pop();
    }
    if pieces.is_empty() {
        pieces.push(Piece { src: Some(src), from: 0, len, scene: None });
    }
    Track::new(rate, channels, pieces)
}

/// folds surround sound into two sides
fn to_stereo(ch: &[Vec<f32>], places: &Channels) -> Vec<Vec<f32>> {
    let left = Position::REAR_LEFT | Position::SIDE_LEFT | Position::FRONT_LEFT_CENTER | Position::TOP_FRONT_LEFT | Position::TOP_REAR_LEFT;
    let right =
        Position::REAR_RIGHT | Position::SIDE_RIGHT | Position::FRONT_RIGHT_CENTER | Position::TOP_FRONT_RIGHT | Position::TOP_REAR_RIGHT;
    let places: Vec<Position> = match places {
        // recorders with four microphones often say that the last one is for the bass
        Channels::Positioned(p) if !(ch.len() == 4 && p.contains(Position::LFE1)) => p.iter().collect(),
        _ => vec![],
    };
    let share = |i: usize| match places.get(i).copied() {
        Some(Position::FRONT_LEFT) => [1.0, 0.0],
        Some(Position::FRONT_RIGHT) => [0.0, 1.0],
        Some(Position::LFE1 | Position::LFE2) => [0.0, 0.0],
        Some(p) if left.contains(p) => [0.707, 0.0],
        Some(p) if right.contains(p) => [0.0, 0.707],
        Some(_) => [0.707, 0.707],
        None => [(i + 1) as f32 % 2.0, i as f32 % 2.0],
    };
    let shares: Vec<[f32; 2]> = (0..ch.len()).map(share).collect();
    let most = (0..2).map(|side| shares.iter().map(|s| s[side]).sum::<f32>()).fold(1e-3, f32::max);
    (0..2).map(|side| (0..ch[0].len()).map(|i| ch.iter().zip(&shares).map(|(c, s)| c[i] * s[side]).sum::<f32>() / most).collect()).collect()
}
