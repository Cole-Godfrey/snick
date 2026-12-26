//! opening files: wav, mp3, flac, ogg, opus, m4a, aiff, and the sound of mp4, mkv and webm videos

use crate::{
    audio::{Builder, Source},
    job::{Fail, Tick},
    tags::Tags,
};
use symphonia::core::{
    codecs::audio::{AudioDecoderOptions, well_known::*},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
};

pub const ENDINGS: &[&str] =
    &["wav", "mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "aac", "aif", "aiff", "caf", "mp4", "m4v", "mov", "mkv", "mka", "webm"];

pub async fn open(tick: &Tick, data: Box<dyn MediaSource>, name: &str) -> Result<Source, Fail> {
    let mut hint = Hint::new();
    if let Some((_, end)) = name.rsplit_once('.') {
        hint.with_extension(&end.to_lowercase());
    }
    let stream = MediaSourceStream::new(data, Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| Fail::because("this does not look like a sound file i can read"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| Fail::because("there is no sound in this file"))?;
    let params =
        track.codec_params.as_ref().and_then(|c| c.audio()).ok_or_else(|| Fail::because("there is no sound in this file"))?.clone();
    let (id, total) = (track.id, track.num_frames.unwrap_or(0));
    let (delay, padding) = (track.delay, track.padding);

    // these already threw away more than 16 bits would
    let tight = [CODEC_ID_MP1, CODEC_ID_MP2, CODEC_ID_MP3, CODEC_ID_AAC, CODEC_ID_VORBIS, CODEC_ID_OPUS].contains(&params.codec);
    let mut out: Option<Builder> = None;

    if params.codec == CODEC_ID_OPUS {
        // symphonia finds the packets but cannot decode them
        let ch = params.channels.as_ref().map_or(1, |c| c.count()).clamp(1, 2);
        let mut dec = opus_rs::OpusDecoder::new(48_000, ch).map_err(Fail::because)?;
        let mut buf = vec![0.0; 5760 * ch];
        let head = params.extra_data.as_deref().unwrap_or(&[]);
        let mut skip = delay.or_else(|| Some(u16::from_le_bytes([*head.get(10)?, *head.get(11)?]) as u32)).unwrap_or(0) as usize;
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
                        block = to_stereo(&block);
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

fn to_stereo(ch: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let n = ch.len();
    // front left, front right, centre, bass, then the surrounds in pairs
    let mix = |side: usize| -> Vec<f32> {
        (0..ch[0].len())
            .map(|i| {
                let around: f32 = (4..n).filter(|c| c % 2 == side).map(|c| ch[c][i]).sum();
                (ch[side][i] + 0.707 * (ch[2][i] + around)) * 0.414
            })
            .collect()
    };
    vec![mix(0), mix(1)]
}
