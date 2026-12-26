//! writing files

use crate::{
    audio::BLOCK,
    dsp::Resampler,
    job::{Fail, Tick},
    tags::Tags,
    track::Track,
};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Mp3 { kbps: u32 },
    Wav { bits: u32 },
    Flac { bits: u32 },
    Opus { kbps: u32 },
    M4a { kbps: u32 },
}

impl Format {
    pub fn ending(&self) -> &'static str {
        match self {
            Format::Mp3 { .. } => "mp3",
            Format::Wav { .. } => "wav",
            Format::Flac { .. } => "flac",
            Format::Opus { .. } => "opus",
            Format::M4a { .. } => "m4a",
        }
    }

    pub fn mime(&self) -> &'static str {
        match self {
            Format::Mp3 { .. } => "audio/mpeg",
            Format::Wav { .. } => "audio/wav",
            Format::Flac { .. } => "audio/flac",
            // firefox would call it .ogg if it knew
            Format::Opus { .. } => "application/octet-stream",
            Format::M4a { .. } => "audio/mp4",
        }
    }

    /// roughly how many bytes the file will have
    pub fn size(&self, t: &Track, len: usize) -> f64 {
        let secs = len as f64 / t.rate as f64;
        let raw = |bits: u32| len as f64 * t.channels as f64 * bits as f64 / 8.0;
        match *self {
            Format::Mp3 { kbps } => secs * mp3_kbps(kbps, t.channels) as f64 * 125.0,
            Format::Opus { kbps } => secs * kbps as f64 * 125.0,
            Format::M4a { kbps } => secs * aac_kbps(kbps, t.channels) as f64 * 125.0,
            Format::Wav { bits } => raw(bits) + 44.0,
            Format::Flac { bits } => raw(bits) * 0.6,
        }
    }
}

pub async fn encode(tick: &Tick, t: &Track, r: Range<usize>, f: Format, tags: &Tags) -> Result<Vec<u8>, Fail> {
    if r.is_empty() {
        return Err(Fail::because("there is nothing to save"));
    }
    match f {
        Format::Wav { bits } => wav(tick, t, r, bits).await,
        Format::Flac { bits } => flac(tick, t, r, bits, tags).await,
        Format::Mp3 { kbps } => mp3(tick, t, r, kbps, tags).await,
        Format::Opus { kbps } => opus(tick, t, r, kbps, tags).await,
        Format::M4a { kbps } => Ok(aac(tick, t, r, aac_kbps(kbps, t.channels)).await?.m4a(tags)),
    }
}

/// a little noise below the last bit, so that quiet parts do not turn into buzzing
struct Dither(u32);

impl Dither {
    fn next(&mut self) -> f32 {
        let mut one = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32
        };
        one() - one()
    }

    fn whole(&mut self, s: f32, bits: u32) -> i32 {
        let top = (1i64 << (bits - 1)) as f32;
        // only when the value does not already fit exactly
        let v = s * top;
        let v = if bits > 16 || v == v.round() { v } else { v + self.next() };
        (v.round() as i64).clamp(-(top as i64), top as i64 - 1) as i32
    }
}

/// goes through the range block by block, as interleaved samples
struct Blocks<'a> {
    t: &'a Track,
    r: Range<usize>,
    at: usize,
    one: Vec<f32>,
}

impl<'a> Blocks<'a> {
    fn new(t: &'a Track, r: Range<usize>) -> Self {
        Blocks { t, at: r.start, r, one: vec![0.0; BLOCK] }
    }

    fn done(&self) -> f32 {
        (self.at - self.r.start) as f32 / self.r.len().max(1) as f32
    }

    fn next(&mut self) -> Option<Vec<f32>> {
        let n = BLOCK.min(self.r.end - self.at);
        if n == 0 {
            return None;
        }
        let ch = self.t.channels;
        let mut mixed = vec![0.0; n * ch];
        for c in 0..ch {
            self.t.read(c, self.at, &mut self.one[..n]);
            for (i, s) in self.one[..n].iter().enumerate() {
                mixed[i * ch + c] = *s;
            }
        }
        self.at += n;
        Some(mixed)
    }
}

async fn wav(tick: &Tick, t: &Track, r: Range<usize>, bits: u32) -> Result<Vec<u8>, Fail> {
    let ch = t.channels as u32;
    let bytes = r.len() as u64 * ch as u64 * bits as u64 / 8;
    let size = u32::try_from(bytes).map_err(|_| Fail::because("a wav file cannot be larger than 4 gb. pick flac instead"))?;
    let mut o = vec![];
    o.try_reserve_exact(bytes as usize + 44).map_err(|_| Fail::because("there is not enough memory for this. pick flac instead"))?;
    let step = ch * bits / 8;
    o.extend_from_slice(b"RIFF");
    o.extend_from_slice(&(36 + size).to_le_bytes());
    o.extend_from_slice(b"WAVEfmt ");
    o.extend_from_slice(&16u32.to_le_bytes());
    o.extend_from_slice(&(if bits == 32 { 3u16 } else { 1 }).to_le_bytes());
    o.extend_from_slice(&(ch as u16).to_le_bytes());
    o.extend_from_slice(&t.rate.to_le_bytes());
    o.extend_from_slice(&(t.rate * step).to_le_bytes());
    o.extend_from_slice(&(step as u16).to_le_bytes());
    o.extend_from_slice(&(bits as u16).to_le_bytes());
    o.extend_from_slice(b"data");
    o.extend_from_slice(&size.to_le_bytes());
    let (mut b, mut d) = (Blocks::new(t, r), Dither(1));
    while let Some(x) = b.next() {
        match bits {
            32 => x.iter().for_each(|s| o.extend_from_slice(&s.to_le_bytes())),
            24 => x.iter().for_each(|&s| o.extend_from_slice(&d.whole(s, 24).to_le_bytes()[..3])),
            _ => x.iter().for_each(|&s| o.extend_from_slice(&(d.whole(s, 16) as i16).to_le_bytes())),
        }
        tick.at(b.done()).await?;
    }
    Ok(o)
}

async fn flac(tick: &Tick, t: &Track, r: Range<usize>, bits: u32, tags: &Tags) -> Result<Vec<u8>, Fail> {
    use flacenc::{
        bitsink::ByteSink,
        component::{BitRepr, MetadataBlockData, Stream},
        error::Verify,
        source::{Context, Fill, FrameBuf},
    };
    fn fail(e: impl std::fmt::Debug) -> Fail {
        Fail::because(format!("could not write flac: {e:?}"))
    }
    if t.rate > 96_000 {
        return Err(Fail::because("flac only goes up to 96 khz here. pick wav instead"));
    }
    const SIZE: usize = 4096;
    let (ch, n) = (t.channels, r.len());
    let settings = |small: bool| {
        let mut c = flacenc::config::Encoder::default();
        (c.subframe_coding.use_fixed, c.subframe_coding.use_lpc) = (small, small);
        c.into_verified().map_err(|_| Fail::because("flac settings"))
    };
    let (small, plain) = (settings(true)?, settings(false)?);
    let mut stream = Stream::new(t.rate as usize, ch, bits as usize).map_err(fail)?;
    let mut sum = Context::new(bits as usize, ch);
    let mut frames = vec![];
    let (mut b, mut d) = (Blocks::new(t, r), Dither(1));
    let mut k = 0;
    while let Some(x) = b.next() {
        let x: Vec<i32> = x.iter().map(|&s| d.whole(s, bits)).collect();
        for x in x.chunks(SIZE * ch) {
            let mut buf = FrameBuf::with_size(ch, SIZE).map_err(fail)?;
            buf.fill_interleaved(x).map_err(fail)?;
            sum.fill_interleaved(x).map_err(fail)?;
            let mut f = flacenc::encode_fixed_size_frame(&small, &buf, k, stream.stream_info()).map_err(fail)?;
            // some 24 bit sound would end up many times larger than it was
            if f.count_bits() > x.len() * bits as usize {
                f = flacenc::encode_fixed_size_frame(&plain, &buf, k, stream.stream_info()).map_err(fail)?;
            }
            stream.stream_info_mut().update_frame_info(&f);
            let mut one = ByteSink::new();
            f.write(&mut one).map_err(fail)?;
            frames.extend_from_slice(one.as_slice());
            k += 1;
            tick.at((k * SIZE) as f32 / n as f32).await?;
        }
    }
    let info = stream.stream_info_mut();
    // the last block may be shorter, but that must not count, or some players think the size varies
    info.set_block_sizes(SIZE, SIZE).map_err(fail)?;
    info.set_total_samples(n);
    info.set_md5_digest(&sum.md5_digest());
    for (kind, data) in [(4, Some(tags.comments())), (6, tags.picture())] {
        if let Some(data) = data {
            stream.add_metadata_block(MetadataBlockData::new_unknown(kind, &data).map_err(fail)?);
        }
    }
    let mut o = ByteSink::new();
    stream.write(&mut o).map_err(fail)?;
    let mut o = o.into_inner();
    o.append(&mut frames);
    Ok(o)
}

/// reads a range at a rate the format allows
struct Feed<'a> {
    t: &'a Track,
    r: Range<usize>,
    change: Resampler,
    len: usize,
}

impl<'a> Feed<'a> {
    fn new(t: &'a Track, r: Range<usize>, rate: u32) -> Self {
        let change = Resampler::new(t.rate as f64, rate as f64);
        Feed { t, len: change.len(r.len()), r, change }
    }

    /// interleaved, with silence after the end
    fn read(&self, at: usize, out: &mut [f32]) {
        let ch = self.t.channels;
        let mut one = vec![0.0; out.len() / ch];
        let n = one.len().min(self.len.saturating_sub(at));
        for c in 0..ch {
            self.change.run(at, &mut one[..n], self.r.len(), |from, x| self.t.read(c, self.r.start + from, x));
            out.iter_mut().skip(c).step_by(ch).zip(&one).for_each(|(o, s)| *o = *s);
        }
    }
}

/// the rate that mp3 and aac files get
fn usual(rate: u32) -> u32 {
    match rate {
        r @ (44_100 | 48_000) => r,
        r if r % 11_025 == 0 => 44_100,
        _ => 48_000,
    }
}

/// a single channel cannot fill more than this, and some players stumble over the rest
fn mp3_kbps(kbps: u32, channels: usize) -> u32 {
    if channels == 1 { kbps.min(256) } else { kbps }
}

async fn mp3(tick: &Tick, t: &Track, r: Range<usize>, kbps: u32, tags: &Tags) -> Result<Vec<u8>, Fail> {
    use shine_rs::{Mp3Encoder, Mp3EncoderConfig, StereoMode};
    let rate = usual(t.rate);
    let x = Feed::new(t, r, rate);
    let ch = t.channels;
    let kbps = mp3_kbps(kbps, ch);
    let cfg = Mp3EncoderConfig::new().sample_rate(rate).bitrate(kbps).channels(ch as u8).stereo_mode(if ch == 1 {
        StereoMode::Mono
    } else {
        StereoMode::Stereo
    });
    let mut e = Mp3Encoder::new(cfg).map_err(Fail::because)?;
    // this encoder comes out a sixth of an octave step too loud
    let fix = 2f32.powf(-1.0 / 6.0);
    let mut d = Dither(1);
    let mut o = vec![];
    // encoding and decoding each delay the sound a little, so there has to be room after the end
    const DELAY: usize = 528;
    let frames = (x.len + DELAY + 529).div_ceil(1152);
    let mut frame = vec![0.0; 1152 * ch];
    for k in 0..frames {
        x.read(k * 1152, &mut frame);
        let pcm: Vec<i16> = frame.iter().map(|s| d.whole(s * fix, 16) as i16).collect();
        for f in e.encode_interleaved(&pcm).map_err(Fail::because)? {
            o.extend_from_slice(&f);
        }
        tick.at(k as f32 / frames as f32).await?;
    }
    o.extend_from_slice(&e.finish().map_err(Fail::because)?);
    let mut all = tags.id3();
    all.extend(mp3_info(&o, ch, rate, kbps, frames, DELAY, frames * 1152 - DELAY - x.len));
    all.extend_from_slice(&o);
    Ok(all)
}

/// a silent first frame that tells players how much to skip at both ends,
/// so the file starts and stops exactly where the selection did
fn mp3_info(sound: &[u8], ch: usize, rate: u32, kbps: u32, frames: usize, delay: usize, padding: usize) -> Vec<u8> {
    let mut f = vec![0u8; (144_000 * kbps / rate) as usize];
    f[..4].copy_from_slice(&sound[..4]);
    f[2] &= !2;
    let at = if ch == 1 { 21 } else { 36 };
    let mut tag = b"Info\0\0\0\x0f".to_vec();
    tag.extend_from_slice(&(frames as u32).to_be_bytes());
    tag.extend_from_slice(&((sound.len() + f.len()) as u32).to_be_bytes());
    tag.extend((0..100).map(|i| (i * 256 / 100) as u8));
    tag.extend_from_slice(&[0; 4]);
    // players only believe the numbers below when the encoder's name starts like this
    tag.extend_from_slice(b"LAMEsnick");
    tag.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, kbps.min(255) as u8]);
    tag.extend_from_slice(&((delay << 12 | padding) as u32).to_be_bytes()[1..]);
    tag.extend_from_slice(&[0; 4]);
    tag.extend_from_slice(&((sound.len() + f.len()) as u32).to_be_bytes());
    tag.extend_from_slice(&[0; 2]);
    f[at..at + tag.len()].copy_from_slice(&tag);
    let end = at + tag.len();
    let crc = f[..end].iter().fold(0u16, |mut crc, &b| {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xa001 } else { 0 };
        }
        crc
    });
    f[end..end + 2].copy_from_slice(&crc.to_be_bytes());
    f
}

async fn opus(tick: &Tick, t: &Track, r: Range<usize>, kbps: u32, tags: &Tags) -> Result<Vec<u8>, Fail> {
    let x = Feed::new(t, r, 48_000);
    let ch = t.channels;
    let mut e = opus_rs::OpusEncoder::new(48_000, ch, opus_rs::Application::Audio).map_err(Fail::because)?;
    e.bitrate_bps = kbps as i32 * 1000;
    let skip = e.lookahead();

    let mut o = Ogg { out: vec![], page: 0, serial: 0x736e6963 };
    let mut head = b"OpusHead\x01".to_vec();
    head.push(ch as u8);
    head.extend_from_slice(&(skip as u16).to_le_bytes());
    head.extend_from_slice(&t.rate.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    o.page(&[head], 0, 2);
    o.page(&[[b"OpusTags", &tags.comments()[..]].concat()], 0, 0);

    let total = x.len + skip;
    let mut frame = vec![0.0; 960 * ch];
    let mut packet = [0u8; 4000];
    let mut list = vec![];
    for at in (0..total).step_by(960) {
        x.read(at, &mut frame);
        frame.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
        let len = e.encode(&frame, 960, &mut packet).map_err(Fail::because)?;
        list.push(packet[..len].to_vec());
        let last = at + 960 >= total;
        if list.len() == 50 || last {
            // the position tells players where the padding at the end begins
            o.page(&list, (at + 960).min(total) as u64, if last { 4 } else { 0 });
            list.clear();
            tick.at(at as f32 / total as f32).await?;
        }
    }
    Ok(o.out)
}

fn aac_kbps(kbps: u32, channels: usize) -> u32 {
    if channels == 1 { kbps / 2 } else { kbps }
}

/// sound for mp4 and m4a files, which still has to be put into one
pub struct Aac {
    pub rate: u32,
    pub channels: usize,
    /// what a decoder has to know
    pub head: Vec<u8>,
    /// how many samples to throw away at the start
    pub skip: usize,
    /// how many are left to be played
    pub len: usize,
    /// all frames, and how long each of them is
    pub data: Vec<u8>,
    pub sizes: Vec<u32>,
}

pub async fn aac(tick: &Tick, t: &Track, r: Range<usize>, kbps: u32) -> Result<Aac, Fail> {
    let (rate, ch) = (usual(t.rate), t.channels);
    let x = Feed::new(t, r, rate);
    let mut e = ruaac::AacEncoder::new(&ruaac::EncoderOptions::new(rate, ch).bitrate(kbps * 1000)).map_err(Fail::because)?;
    let (mut data, mut sizes, mut one) = (vec![], vec![], vec![]);
    let mut frame = vec![0.0; Aac::FRAME * ch];
    for at in (0..x.len).step_by(Aac::FRAME) {
        x.read(at, &mut frame);
        let apart: Vec<f32> = (0..ch).flat_map(|c| frame.iter().skip(c).step_by(ch).copied()).collect();
        if e.encode(&apart, &mut one).map_err(Fail::because)? {
            data.extend_from_slice(&one);
            sizes.push(one.len() as u32);
        }
        tick.at(at as f32 / x.len as f32).await?;
    }
    while e.finish(&mut one).map_err(Fail::because)? {
        data.extend_from_slice(&one);
        sizes.push(one.len() as u32);
    }
    Ok(Aac { rate, channels: ch, head: e.config().to_bytes().to_vec(), skip: e.priming(), len: x.len, data, sizes })
}

struct Ogg {
    out: Vec<u8>,
    page: u32,
    serial: u32,
}

impl Ogg {
    fn page(&mut self, packets: &[Vec<u8>], position: u64, flags: u8) {
        let begin = self.out.len();
        let mut lens = vec![];
        for p in packets {
            lens.extend(std::iter::repeat_n(255u8, p.len() / 255));
            lens.push((p.len() % 255) as u8);
        }
        self.out.extend_from_slice(b"OggS\0");
        self.out.push(flags);
        self.out.extend_from_slice(&position.to_le_bytes());
        self.out.extend_from_slice(&self.serial.to_le_bytes());
        self.out.extend_from_slice(&self.page.to_le_bytes());
        self.out.extend_from_slice(&[0; 4]);
        self.out.push(lens.len() as u8);
        self.out.extend_from_slice(&lens);
        packets.iter().for_each(|p| self.out.extend_from_slice(p));
        self.page += 1;
        let crc = self.out[begin..].iter().fold(0u32, |mut crc, &b| {
            crc ^= (b as u32) << 24;
            for _ in 0..8 {
                crc = (crc << 1) ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 };
            }
            crc
        });
        self.out[begin + 22..begin + 26].copy_from_slice(&crc.to_le_bytes());
    }
}
