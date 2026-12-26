//! opening files: wav, mp3, flac, ogg, opus, m4a, aiff, and the sound of mp4, mkv and webm videos

use crate::{
    audio::{Builder, Source},
    job::{Fail, Tick},
    tags::Tags,
};
use std::io::{Read, SeekFrom};
use symphonia::core::{
    audio::{Channels, Position},
    codecs::audio::{AudioDecoderOptions, well_known::*},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
};

pub const ENDINGS: &[&str] =
    &["wav", "mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "aac", "aif", "aiff", "caf", "mp4", "m4v", "mov", "mkv", "mka", "webm"];

pub async fn open(tick: &Tick, mut data: Box<dyn MediaSource>, name: &str) -> Result<Source, Fail> {
    let mut hint = Hint::new();
    if let Some((_, end)) = name.rsplit_once('.') {
        hint.with_extension(&end.to_lowercase());
    }
    let swapped = big_end_first(&mut *data);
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
    if swapped {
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
        let padding = padding.unwrap_or(0) as usize;
        let mut wait: Vec<Vec<f32>> = vec![vec![]; ch];
        let to = out.insert(Builder::new(48_000, ch, tight));
        while let Ok(Some(p)) = format.next_packet() {
            if p.track_id != id {
                continue;
            }
            let Ok(n) = dec.decode(&p.data, 5760, &mut buf) else { continue };
            let mut skipped = 0;
            for (c, w) in wait.iter_mut().enumerate() {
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
                    for c in 0..to.channels() {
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
    Ok(sound)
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

/// whether 24 and 32 bit sound in a movie is stored with its big end first.
/// that is so unless a flag says otherwise, and symphonia does not look at it.
fn big_end_first(data: &mut dyn MediaSource) -> bool {
    let mut look = || -> Option<bool> {
        let mut at = 0u64;
        loop {
            let mut head = [0; 16];
            data.seek(SeekFrom::Start(at)).ok()?;
            data.read_exact(&mut head).ok()?;
            let size = match u32::from_be_bytes(head[..4].try_into().ok()?) as u64 {
                1 => u64::from_be_bytes(head[8..].try_into().ok()?),
                n => n,
            };
            if &head[4..8] == b"moov" {
                let mut all = vec![];
                Read::take(&mut *data, size.min(64 << 20)).read_to_end(&mut all).ok()?;
                let kind = all.windows(4).position(|w| [b"in24", b"in32", b"fl32", b"fl64"].iter().any(|k| w == *k))?;
                let flag = all[kind..].windows(6).take(300).find(|w| w.starts_with(b"enda"));
                return Some(flag.is_none_or(|f| f[5] == 0));
            }
            at = at.checked_add(size).filter(|_| size >= 8)?;
        }
    };
    look().unwrap_or(false)
}
