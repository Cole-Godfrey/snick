//! mp4 and mov files: which parts of their sound are really played, and new sound for their picture

use crate::{
    cut::{self, Cut, Part},
    encode::{Aac, aac},
    fragments,
    job::{Fail, Tick},
    mkv,
    platform::Input,
    tags::Tags,
    track::{Scene, Track},
};
use std::{
    io::{Read, Seek, SeekFrom},
    ops::Range,
    sync::atomic::{AtomicU32, Ordering},
};
use symphonia::core::io::MediaSource;

/// everything in these files sits in atoms: a length, a name, and something inside, often more atoms
#[derive(Clone, Copy)]
pub struct Atom<'a> {
    pub name: [u8; 4],
    pub whole: &'a [u8],
    pub body: &'a [u8],
}

pub fn atoms(mut b: &[u8]) -> impl Iterator<Item = Atom<'_>> {
    std::iter::from_fn(move || {
        let (head, size) = match u32_at(b, 0)? {
            0 => (8, b.len()),
            1 => (16, u64_at(b, 8)? as usize),
            n => (8, n as usize),
        };
        let whole = b.get(..size).filter(|_| size >= head)?;
        b = &b[size..];
        Some(Atom { name: *whole[4..].first_chunk()?, whole, body: &whole[head..] })
    })
}

pub fn find<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, name| atoms(b).find(|a| a.name == **name).map(|a| a.body))
}

pub fn atom(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut o = Vec::with_capacity(size);
    o.extend_from_slice(&(size as u32).to_be_bytes());
    o.extend_from_slice(name);
    parts.iter().for_each(|p| o.extend_from_slice(p));
    o
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

pub fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*b.get(at..)?.first_chunk()?))
}

/// numbers in a row
pub fn be(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|n| n.to_be_bytes()).collect()
}

/// a new file is put together from these
pub enum Bit {
    New(Vec<u8>),
    /// copied from the old file
    Old(Range<u64>),
}

impl Bit {
    pub fn size(&self) -> u64 {
        match self {
            Bit::New(b) => b.len() as u64,
            Bit::Old(r) => r.end - r.start,
        }
    }
}

/// a video that is open, so that its sound can go back into it
pub struct Film {
    input: Input,
    movie: Movie,
    /// what the samples of its sound know it by
    id: u32,
    /// what its picture is known by, and where its key frames are, in seconds
    mark: (usize, u64),
    keys: Vec<f64>,
    /// how many samples of sound it had
    pub len: usize,
    pub ending: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    pub reel: Option<std::sync::Arc<Reel>>,
}

/// what the picture has to show at some point of a track
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// the second of the video, and how fast it goes on from there
    pub at: f64,
    pub speed: f64,
    /// seconds of the track until it jumps, and to which second
    pub left: f64,
    pub then: Option<f64>,
}

impl Film {
    pub fn new(input: Input, movie: Movie, len: usize) -> Option<Film> {
        let name = input.name().to_lowercase();
        let ending = ["mov", "m4v"].into_iter().find(|e| name.ends_with(e)).unwrap_or("mp4");
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Some(Film {
            input,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            mark: movie.picture_mark()?,
            keys: movie.keys().unwrap_or_default(),
            len,
            ending,
            #[cfg(not(target_arch = "wasm32"))]
            reel: movie.reel().map(Into::into),
            movie,
        })
    }

    pub fn moment(&self, t: &Track, at: usize) -> Option<Moment> {
        let rate = t.rate as f64;
        let (now, len, then) = t.moment(at, self.id)?;
        Some(Moment { at: now.at, speed: now.step * rate, left: len as f64 / rate, then: then.map(|s| s.at) })
    }

    /// its sound, with every sample knowing where in the video it belongs
    pub fn marked(&self, t: &Track) -> Track {
        t.with_scenes([(t.len(), Some(Scene { film: self.id, at: 0.0, step: 1.0 / t.rate as f64 }))])
    }

    /// what the picture has to become to go with a track. nothing if it can stay as it is.
    pub fn parts(&self, t: &Track) -> Option<Vec<Part>> {
        let rate = t.rate as f64;
        let all = t.scenes(0..t.len());
        let part = |(n, s): &(usize, Option<Scene>)| {
            let s = s.filter(|s| s.film == self.id);
            (*n as f64 / rate, s.map(|s| (s.at, s.step * rate)))
        };
        let parts: Vec<Part> = all.iter().map(part).collect();
        let whole = |p: &Part| p.1.is_some_and(|(from, speed)| from.abs() * rate < 0.5 && (speed - 1.0).abs() < 1e-6);
        (t.len() != self.len || parts.len() != 1 || !whole(&parts[0])).then_some(parts)
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn mime(&self) -> &'static str {
        if self.ending == "mov" { "video/quicktime" } else { "video/mp4" }
    }

    /// roughly how many bytes it will have with a track
    pub fn size(&self, t: &Track) -> f64 {
        let left = self.parts(t).map_or(1.0, |parts| {
            let (mut used, mut last) = (0.0, f64::MAX);
            for (len, (from, speed)) in parts.iter().filter_map(|p| p.1.map(|w| (p.0, w))) {
                // everything since the last key frame has to stay
                let key = self.keys[..self.keys.partition_point(|&k| k <= from)].last().copied().unwrap_or(0.0).min(from);
                let start = if (key..=from).contains(&last) { last } else { key };
                last = from + len * speed;
                used += last - start;
            }
            used * t.rate as f64 / self.len.max(1) as f64
        });
        let sound = if self.no_sound(t) { 0.0 } else { t.seconds() * Self::kbps(t.channels) as f64 * 125.0 };
        self.mark.1 as f64 * left + sound
    }

    /// whether there was no sound, and none was added
    pub fn no_sound(&self, t: &Track) -> bool {
        self.movie.silent && (0..t.channels).map(|c| t.overview(c, 0..t.len())).all(|b| b.lo == 0.0 && b.hi == 0.0)
    }

    fn kbps(channels: usize) -> u32 {
        if channels == 1 { 160 } else { 256 }
    }

    pub async fn with_sound(&self, tick: &Tick, t: &Track) -> Result<Vec<Bit>, Fail> {
        let sound = if self.no_sound(t) { None } else { Some(aac(tick, t, 0..t.len(), Self::kbps(t.channels)).await?) };
        let changed = || Fail::because("the video changed since it was opened");
        #[cfg(target_arch = "wasm32")]
        let movie = &self.movie;
        // the last time it could have been saved in place of the old one
        #[cfg(not(target_arch = "wasm32"))]
        let movie = &{
            let mut file = self.input.data().map_err(|e| Fail::because(format!("could not open the video again: {e}")))?;
            let again = Movie::read(&tick.part(1.0, 1.0), &mut *file).await?.filter(|m| m.picture_mark() == Some(self.mark));
            Movie { sound: self.movie.sound, ..again.ok_or_else(changed)? }
        };
        let cut = match self.parts(t) {
            Some(parts) => Some(movie.cut(&parts).ok_or_else(|| Fail::because("nothing of the picture is left"))?),
            None => None,
        };
        movie.with_sound(sound.as_ref(), t.seconds(), cut.as_ref()).ok_or_else(changed)
    }

    /// what has to come in front of the file so that every player takes it for an mp4, if it is none
    pub fn front(&self) -> Option<Vec<u8>> {
        self.movie.front()
    }
}

pub struct Movie {
    /// the atom that says what kind of file this is
    pub ftyp: Vec<u8>,
    /// what is in the one that describes everything else
    pub moov: Vec<u8>,
    pub size: u64,
    /// the track that was opened
    pub sound: u32,
    /// whether that track is only there for sound that may be added later, because the video had none
    pub silent: bool,
    /// only for an mkv: when it begins, and a smaller one with nothing but its sound
    pub zero: Option<f64>,
    pub alone: Vec<Bit>,
}

struct Trak<'a> {
    atom: Atom<'a>,
    id: u32,
    kind: [u8; 4],
    /// steps per second
    scale: f64,
}

/// one chunk of a track: where it is in the file, and when it is needed
pub struct Chunk {
    pub track: usize,
    pub nth: usize,
    pub time: f64,
    pub bit: Bit,
}

/// everything needed to show single frames of a picture
#[cfg(not(target_arch = "wasm32"))]
pub struct Reel {
    /// h265, or h264
    pub newer: bool,
    /// what the decoder has to know before the first frame
    pub setup: Vec<u8>,
    /// in the order they are decoded, and which of them come when they are shown
    pub frames: Vec<cut::Frame>,
    pub order: Vec<usize>,
    scale: f64,
    list: Vec<(Option<f64>, f64)>,
    /// quarter turns to the right. phones do not turn the picture itself.
    pub turns: u8,
    /// how it should look after that
    pub width: f32,
    pub height: f32,
    /// the numbers for its kind of colours, and whether black is 0 instead of 16
    pub colours: Option<(u16, bool)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Reel {
    /// which frame is on the screen at some second, counted in the order they are shown
    pub fn nth(&self, second: f64) -> usize {
        let mut place = second;
        let mut begin = 0.0;
        for &(start, len) in &self.list {
            if let Some(s) = start {
                place = s + (second - begin).clamp(0.0, len);
            }
            begin += len;
            if second < begin {
                break;
            }
        }
        self.order.partition_point(|&i| self.frames[i].shown as f64 / self.scale <= place + 1e-6).saturating_sub(1)
    }
}

/// chunks are made of these, for a video that is one frame each
pub struct Sample {
    pub chunk: usize,
    pub bytes: Range<u64>,
    /// when it is decoded, in steps of the track
    pub time: i64,
}

/// a stretch of the old file, and where it begins in the new one
type Moved = (Range<u64>, u64);

/// a small file made of nothing but the sound of a bigger one. symphonia gives up on a whole file when there is
/// something odd about the video in it, and in a browser it cannot jump further than two gigabytes.
struct Sound {
    data: Box<dyn MediaSource>,
    /// what it is made of, and where that begins
    bits: Vec<(u64, Bit)>,
    len: u64,
    at: u64,
}

impl Sound {
    fn new(data: Box<dyn MediaSource>, bits: Vec<Bit>) -> Sound {
        let mut len = 0;
        let place = |b: Bit| {
            len += b.size();
            (len - b.size(), b)
        };
        let bits = bits.into_iter().map(place).collect();
        Sound { data, bits, len, at: 0 }
    }
}

impl Read for Sound {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some((begin, bit)) = self.bits[..self.bits.partition_point(|b| b.0 <= self.at)].last() else { return Ok(0) };
        let inside = self.at - begin;
        let n = bit.size().saturating_sub(inside).min(buf.len() as u64) as usize;
        let n = match bit {
            Bit::New(b) if n > 0 => {
                buf[..n].copy_from_slice(&b[inside as usize..][..n]);
                n
            }
            Bit::Old(r) if n > 0 => {
                self.data.seek(SeekFrom::Start(r.start + inside))?;
                self.data.read(&mut buf[..n])?
            }
            _ => 0,
        };
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Sound {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let (from, by) = match to {
            SeekFrom::Start(n) => (n, 0),
            SeekFrom::End(n) => (self.len, n),
            SeekFrom::Current(n) => (self.at, n),
        };
        self.at = from.checked_add_signed(by).ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl MediaSource for Sound {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// the beginning of an atom
struct Head {
    name: [u8; 4],
    /// how long this beginning is, and the whole atom
    size: u64,
    len: u64,
}

impl Head {
    /// nothing if it is none. `left` is how much of the file there is from here on.
    fn read(b: &[u8; 16], left: u64) -> Option<Head> {
        let name = *b[4..].first_chunk()?;
        let (size, len) = match u32_at(b, 0)? {
            0 => (8, left),
            1 => (16, u64_at(b, 8)?),
            n => (8, n as u64),
        };
        (len >= size && name.iter().all(|c| c.is_ascii_graphic() || *c == b' ')).then_some(Head { name, size, len: len.min(left) })
    }
}

/// how much is read at once. in a browser only little of the file is at hand
const AHEAD: usize = if cfg!(target_arch = "wasm32") { 1 << 12 } else { 1 << 18 };

/// goes through a file from one thing to the next, and finds out what is in it
pub struct Walk {
    size: u64,
    /// where the next thing begins
    pub at: u64,
    kind: Kind,
}

enum Kind {
    Unknown,
    Mkv(Box<mkv::Walk>),
    /// with the tables of all parts and where they are, if it was written in parts
    Mp4 {
        ftyp: Vec<u8>,
        moov: Vec<u8>,
        parts: Vec<(u64, Vec<u8>)>,
    },
}

impl Walk {
    pub fn new(size: u64) -> Walk {
        Walk { size, at: 0, kind: Kind::Unknown }
    }

    /// looks at everything in `b`, which is the file from `from` on.
    /// gives back how many bytes it needs from `self.at` on, or nothing at the end.
    pub fn go(&mut self, from: u64, b: &[u8]) -> Option<usize> {
        while self.at < self.size {
            let b = usize::try_from(self.at - from).ok().and_then(|at| b.get(at..)).unwrap_or(&[]);
            match self.step(b) {
                Ok(next) => self.at = next,
                Err(n) if n > b.len() => return Some(n),
                // the rest is broken
                Err(_) => self.at = self.size,
            }
        }
        None
    }

    fn step(&mut self, b: &[u8]) -> Result<u64, usize> {
        let (at, left) = (self.at, self.size - self.at);
        let need = |n: u64| {
            let n = n.min(left) as usize;
            b.get(..n).ok_or(n)
        };
        match &mut self.kind {
            Kind::Mkv(w) => w.step(at, self.size, b),
            Kind::Unknown => {
                let known = need(4)? == mkv::FIRST;
                self.kind = if known { Kind::Mkv(Box::default()) } else { Kind::Mp4 { ftyp: vec![], moov: vec![], parts: vec![] } };
                Ok(at)
            }
            Kind::Mp4 { ftyp, moov, parts } => {
                let mut first = [0; 16];
                let b = need(16)?;
                first[..b.len()].copy_from_slice(b);
                let head = Head::read(&first, left).filter(|h| h.len < 1 << 30 || h.name == *b"mdat").ok_or(0usize)?;
                match &head.name {
                    b"ftyp" => *ftyp = need(head.len)?.to_vec(),
                    b"moov" => {
                        *moov = need(head.len)?[head.size as usize..].to_vec();
                        if find(moov, &[b"mvex"]).is_none() {
                            return Ok(self.size);
                        }
                    }
                    b"moof" => parts.push((at, need(head.len)?[head.size as usize..].to_vec())),
                    _ => {}
                }
                Ok(at + head.len)
            }
        }
    }

    /// where there was sound since the last time. for an mp4 this only shows at the end
    pub fn sound(&mut self) -> Vec<Range<u64>> {
        if let Kind::Mkv(w) = &mut self.kind { std::mem::take(&mut w.taken) } else { vec![] }
    }

    /// nothing when it was another kind of file
    pub fn movie(self) -> Option<Movie> {
        let size = self.size;
        let mut movie = match self.kind {
            Kind::Mkv(w) => w.movie(size)?,
            Kind::Mp4 { ftyp, mut moov, parts } if !moov.is_empty() => {
                if find(&moov, &[b"mvex"]).is_some() {
                    moov = fragments::joined(&moov, &parts, size).unwrap_or(moov);
                }
                Movie { ftyp, moov, size, sound: 0, silent: false, zero: None, alone: vec![] }
            }
            _ => return None,
        };
        movie.silent = !movie.traks().any(|t| t.kind == *b"soun") && movie.picture_mark().is_some();
        if movie.silent {
            movie.sound = movie.traks().map(|t| t.id).max()?.checked_add(1)?;
            movie.moov.extend(no_sound(movie.sound, &[]));
        }
        Some(movie)
    }
}

impl Movie {
    /// nothing when it is another kind of file
    pub async fn read(tick: &Tick, data: &mut dyn MediaSource) -> Result<Option<Movie>, Fail> {
        let size = data.byte_len().or_else(|| data.seek(SeekFrom::End(0)).ok()).unwrap_or(0);
        let mut walk = Walk::new(size);
        let (mut b, mut from) = (vec![], 0);
        while let Some(n) = walk.go(from, &b) {
            from = walk.at;
            b.resize((n.max(AHEAD) as u64).min(size - from) as usize, 0);
            if data.seek(SeekFrom::Start(from)).and_then(|_| data.read_exact(&mut b)).is_err() {
                return Ok(None);
            }
            tick.at(from as f32 / size as f32).await?;
        }
        Ok(walk.movie())
    }

    fn traks(&self) -> impl Iterator<Item = Trak<'_>> {
        atoms(&self.moov).filter(|a| a.name == *b"trak").filter_map(|atom| {
            let (tkhd, mdhd) = (find(atom.body, &[b"tkhd"])?, find(atom.body, &[b"mdia", b"mdhd"])?);
            // newer versions have longer dates
            let long = |b: &[u8]| b.first() == Some(&1);
            Some(Trak {
                atom,
                id: u32_at(tkhd, if long(tkhd) { 20 } else { 12 })?,
                kind: *find(atom.body, &[b"mdia", b"hdlr"])?.get(8..)?.first_chunk()?,
                scale: u32_at(mdhd, if long(mdhd) { 20 } else { 12 })?.max(1) as f64,
            })
        })
    }

    /// a file with only the sound
    fn sound_file(&self) -> Option<Vec<Bit>> {
        let mut parts: Vec<Moved> = self.sound_places()?.into_iter().map(|p| (p, 0)).collect();
        let total: u64 = parts.iter().map(|p| p.0.end - p.0.start).sum();
        let long = total > (u32::MAX - (256 << 20)) as u64;
        let describe = |parts: &[Moved]| {
            let moved = |old: u64| {
                let near = parts[..parts.partition_point(|p| p.0.start <= old)].last();
                near.filter(|p| old < p.0.end).map_or(u32::MAX as u64, |(p, new)| new + (old - p.start))
            };
            let kind = |a: &Atom| self.traks().find(|t| std::ptr::eq(t.atom.whole, a.whole)).map(|t| t.kind);
            let kept = atoms(&self.moov).filter(|a| kind(a).is_none_or(|k| k == *b"soun"));
            let moov: Vec<u8> = kept
                .flat_map(|a| {
                    changed(a, &mut |a| match &a.name {
                        b"stsd" => complete(a.body),
                        _ => Some(offsets(&chunk_places(a)?.into_iter().map(moved).collect::<Vec<_>>(), long)),
                    })
                })
                .collect();
            [&self.ftyp[..], &atom(b"moov", &[&moov]), b"\0\0\0\x01mdat", &(total + 16).to_be_bytes()].concat()
        };
        // the first time only shows how long it gets
        let mut at = describe(&parts).len() as u64;
        for (old, new) in &mut parts {
            *new = at;
            at += old.end - old.start;
        }
        Some(std::iter::once(Bit::New(describe(&parts))).chain(parts.into_iter().map(|p| Bit::Old(p.0))).collect())
    }

    /// the file as if there was only sound in it
    pub fn only_sound(&mut self, data: Box<dyn MediaSource>) -> Box<dyn MediaSource> {
        let alone = std::mem::take(&mut self.alone);
        match if alone.is_empty() { self.sound_file() } else { Some(alone) } {
            Some(bits) => Box::new(Sound::new(data, bits)),
            None => data,
        }
    }

    fn front(&self) -> Option<Vec<u8>> {
        self.zero?;
        let silent = |a: &Atom| find(a.body, &[b"mdia", b"hdlr"]).is_none_or(|b| b.get(8..12) != Some(b"soun"));
        let describe = |by: usize| {
            let move_on = &mut |a: Atom<'_>| Some(offsets(&chunk_places(a)?.iter().map(|p| p + by as u64).collect::<Vec<_>>(), true));
            let moov: Vec<u8> = atoms(&self.moov).filter(silent).flat_map(|a| changed(a, move_on)).collect();
            [&self.ftyp[..], &atom(b"moov", &[&moov]), b"\0\0\0\x01mdat", &(self.size + 16).to_be_bytes()].concat()
        };
        // the first time only shows how long it gets
        Some(describe(describe(0).len()))
    }

    pub fn has_picture(&self) -> bool {
        self.traks().any(|t| t.kind == *b"vide")
    }

    /// where in the file the sound is. nothing if there is no telling
    pub fn sound_places(&self) -> Option<Vec<Range<u64>>> {
        if find(&self.moov, &[b"mvex"]).is_some() {
            return None;
        }
        let mut all = vec![];
        for t in self.traks() {
            let places = atoms(find(t.atom.body, &[b"mdia", b"minf", b"stbl"])?).find_map(chunk_places)?;
            all.extend(places.into_iter().map(|p| (p, t.kind == *b"soun")));
        }
        all.sort();
        let mut out: Vec<Range<u64>> = vec![];
        for (i, &(from, sound)) in all.iter().enumerate() {
            // it cannot be longer than up to where the next thing begins
            let to = all.get(i + 1).map_or(self.size, |n| n.0.min(self.size));
            match out.last_mut() {
                _ if !sound || from >= to => {}
                Some(r) if r.end == from => r.end = to,
                _ => out.push(from..to),
            }
        }
        Some(out)
    }

    fn scale(&self) -> Option<f64> {
        let mvhd = find(&self.moov, &[b"mvhd"])?;
        Some(u32_at(mvhd, if mvhd.first() == Some(&1) { 20 } else { 12 })?.max(1) as f64)
    }

    /// which parts of the sound are played, in seconds: from where, or nothing for silence, and for how long.
    /// cutting a video on a phone often only changes this list.
    pub fn played(&self) -> Vec<(Option<f64>, f64)> {
        let Some(trak) = self.traks().find(|t| t.id == self.sound) else { return vec![] };
        let list = self.list(&trak);
        if list.is_empty() { self.without_padding(&trak).into_iter().collect() } else { list }
    }

    /// apple's encoder writes into the tags what it added in front of the sound and behind it
    fn without_padding(&self, trak: &Trak) -> Option<(Option<f64>, f64)> {
        let tags = find(find(&self.moov, &[b"udta", b"meta"])?.get(4..)?, &[b"ilst"])?;
        let note = atoms(tags).find(|a| a.name == *b"----" && find(a.body, &[b"name"]).is_some_and(|n| n.ends_with(b"iTunSMPB")))?;
        let text = std::str::from_utf8(find(note.body, &[b"data"])?.get(8..)?).ok()?;
        let mut numbers = text.split_whitespace().map_while(|n| u64::from_str_radix(n, 16).ok()).map(|n| n as f64 / trak.scale);
        let (front, len) = (numbers.nth(1)?, numbers.nth(1)?);
        (front < 1.0 && len > 0.0).then_some((Some(front), len))
    }

    fn list(&self, trak: &Trak) -> Vec<(Option<f64>, f64)> {
        let look = || {
            let (elst, scale) = (find(trak.atom.body, &[b"edts", b"elst"])?, self.scale()?);
            let long = elst.first() == Some(&1);
            let rows = elst.get(8..)?.chunks_exact(if long { 20 } else { 12 }).take(u32_at(elst, 4)? as usize);
            Some(
                rows.filter_map(|r| {
                    let (len, from) =
                        if long { (u64_at(r, 0)?, u64_at(r, 8)? as i64) } else { (u32_at(r, 0)? as u64, u32_at(r, 4)? as i32 as i64) };
                    let from = (from >= 0).then_some(from as f64 / trak.scale);
                    // a file that was still being written does not know its length
                    let len = if len == 0 && from.is_some() { f64::INFINITY } else { len as f64 / scale };
                    Some((from, len))
                })
                .collect(),
            )
        };
        look().unwrap_or_default()
    }

    /// whether 24 and 32 bit sound is stored with its big end first.
    /// that is so unless a flag says otherwise, and symphonia does not look at it.
    pub fn big_end_first(&self) -> bool {
        let look = || {
            let trak = self.traks().find(|t| t.id == self.sound)?;
            let stsd = find(trak.atom.body, &[b"mdia", b"minf", b"stbl", b"stsd"])?;
            let flag = stsd.windows(6).find(|w| w.starts_with(b"enda"));
            Some([b"in24", b"in32", b"fl32", b"fl64"].contains(&stsd.get(12..)?.first_chunk()?) && flag.is_none_or(|f| f[5] == 0))
        };
        look().unwrap_or(false)
    }

    /// everything but the sound, in the order of the file
    fn picture(&self) -> Option<Vec<Chunk>> {
        let mut all = vec![];
        for (k, t) in self.traks().filter(|t| t.kind != *b"soun").enumerate() {
            let minf = find(t.atom.body, &[b"mdia", b"minf"])?;
            // the data could be in another file
            let away = |b: &[u8]| atoms(b.get(8..).unwrap_or(&[])).any(|a| a.body.get(3).is_none_or(|f| f & 1 == 0));
            // and the positions of extra data for copy protection would no longer be right
            if find(minf, &[b"dinf", b"dref"]).is_none_or(away) || find(minf, &[b"stbl", b"saio"]).is_some() {
                return None;
            }
            all.extend(chunks(k, find(minf, &[b"stbl"])?, t.scale)?);
        }
        let end = all.iter().map(|c| if let Bit::Old(r) = &c.bit { r.end } else { 0 }).max()?;
        all.sort_by_key(|c| if let Bit::Old(r) = &c.bit { r.start } else { 0 });
        (end <= self.size).then_some(all)
    }

    /// something to know the picture by, if there is one that new sound can be put to
    fn picture_mark(&self) -> Option<(usize, u64)> {
        let written_in_parts = find(&self.moov, &[b"mvex"]).is_some();
        if written_in_parts || !self.has_picture() {
            return None;
        }
        let all = self.picture()?;
        Some((all.len(), all.iter().map(|c| c.bit.size()).sum()))
    }

    fn pictures(&self) -> Option<(Trak<'_>, &[u8])> {
        let trak = self.traks().find(|t| t.kind == *b"vide")?;
        let stbl = find(trak.atom.body, &[b"mdia", b"minf", b"stbl"])?;
        Some((trak, stbl))
    }

    /// how long the picture is
    pub fn seconds(&self) -> Option<f64> {
        let (trak, _) = self.pictures()?;
        let list = self.list(&trak);
        let all: f64 = list.iter().map(|r| r.1).sum();
        if all > 0.0 && all.is_finite() {
            return Some(all);
        }
        let mdhd = find(trak.atom.body, &[b"mdia", b"mdhd"])?;
        let len = if mdhd.first() == Some(&1) { u64_at(mdhd, 24)? } else { u32_at(mdhd, 16)? as u64 };
        Some(len as f64 / trak.scale - list.first().and_then(|r| r.0).unwrap_or(0.0))
    }

    /// when the key frames are shown, in seconds
    fn keys(&self) -> Option<Vec<f64>> {
        let (trak, stbl) = self.pictures()?;
        let start = self.list(&trak).iter().find_map(|r| r.0).unwrap_or(0.0);
        Some(cut::keys(stbl)?.into_iter().map(|t| t as f64 / trak.scale - start).collect())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn reel(&self) -> Option<Reel> {
        let (trak, stbl) = self.pictures()?;
        let entry = atoms(find(stbl, &[b"stsd"])?.get(8..)?).next()?;
        let more = entry.body.get(78..)?;
        let (newer, setup) = match find(more, &[b"avcC"]) {
            Some(b) => (false, b),
            None => (true, find(more, &[b"hvcC"])?),
        };
        let colours = find(more, &[b"colr"]).filter(|b| b.starts_with(b"nclx") || b.starts_with(b"nclc")).and_then(|b| {
            let matrix = u16::from_be_bytes(*b.get(8..)?.first_chunk()?);
            (matrix != 2).then_some((matrix, b.get(10).is_some_and(|f| f & 128 != 0)))
        });
        let tkhd = find(trak.atom.body, &[b"tkhd"])?;
        let at = if tkhd.first() == Some(&1) { 52 } else { 40 };
        let number = |k: usize| Some(u32_at(tkhd, at + k * 4)? as i32 as f32 / 65536.0);
        let turns = match (number(0)?.round() as i32, number(1)?.round() as i32) {
            (0, 1) => 1,
            (-1, 0) => 2,
            (0, -1) => 3,
            _ => 0,
        };
        let (mut width, mut height) = (number(9)?, number(10)?);
        if turns % 2 == 1 {
            (width, height) = (height, width);
        }
        let frames = cut::frames(stbl)?;
        let mut order: Vec<usize> = (0..frames.len()).collect();
        order.sort_by_key(|&i| frames[i].shown);
        let fits = !frames.is_empty() && width >= 1.0 && height >= 1.0;
        let (setup, scale, list) = (setup.to_vec(), trak.scale, self.list(&trak));
        fits.then_some(Reel { newer, setup, frames, order, scale, list, turns, width, height, colours })
    }

    /// the picture, cut into other parts
    fn cut(&self, parts: &[Part]) -> Option<Cut> {
        let (trak, stbl) = self.pictures()?;
        // the picture can have been cut before
        let mut list = self.list(&trak);
        if list.is_empty() {
            list.push((Some(0.0), f64::INFINITY));
        }
        let mut all: Vec<Part> = vec![];
        for &(len, what) in parts {
            let Some((from, speed)) = what else {
                all.push((len, None));
                continue;
            };
            let (mut begin, until) = (0.0, from + len * speed);
            for &(start, n) in &list {
                let (a, b) = (from.max(begin), until.min(begin + n));
                if a < b {
                    all.push(((b - a) / speed, start.map(|s| (s + a - begin, speed))));
                }
                begin += n;
            }
            let rest = (until - from.max(begin)) / speed;
            if rest > 0.0 {
                all.push((rest, None));
            }
        }
        Cut::new(stbl, trak.scale, &all)
    }

    /// the same file with other sound or none at all, and with another picture if that was cut. now it is `seconds` long.
    fn with_sound(&self, sound: Option<&Aac>, seconds: f64, cut: Option<&Cut>) -> Option<Vec<Bit>> {
        let mut traks: Vec<Trak> = self.traks().filter(|t| if cut.is_some() { t.kind == *b"vide" } else { t.kind != *b"soun" }).collect();
        let mut list = match cut {
            Some(c) => {
                traks.truncate(1);
                c.chunks(0)
            }
            None => self.picture()?,
        };
        let mut new = sound.into_iter().flat_map(|s| s.chunks(traks.len())).peekable();
        let mut order = vec![];
        for c in list.drain(..) {
            while let Some(s) = new.next_if(|s| s.time <= c.time) {
                order.push(s);
            }
            order.push(c);
        }
        order.extend(new);

        let total: u64 = order.iter().map(|c| c.bit.size()).sum();
        let long = total > (u32::MAX - (64 << 20)) as u64;
        let mut places: Vec<Vec<u64>> = vec![vec![]; traks.len() + 1];
        for c in &order {
            let p = &mut places[c.track];
            p.resize(p.len().max(c.nth + 1), 0);
        }
        // the first time only shows how long it gets
        let mut moov = self.described(&traks, &places, sound, seconds, cut, long)?;
        let mut at = (self.ftyp.len() + moov.len() + 16) as u64;
        for c in &order {
            places[c.track][c.nth] = at;
            at += c.bit.size();
        }
        moov = self.described(&traks, &places, sound, seconds, cut, long)?;

        let mut head = [&self.ftyp[..], &moov].concat();
        head.extend_from_slice(b"\0\0\0\x01mdat");
        head.extend_from_slice(&(total + 16).to_be_bytes());
        let mut bits = vec![Bit::New(head)];
        for c in order {
            match (bits.last_mut(), c.bit) {
                (Some(Bit::Old(a)), Bit::Old(b)) if a.end == b.start => a.end = b.end,
                (_, bit) => bits.push(bit),
            }
        }
        Some(bits)
    }

    fn described(
        &self,
        traks: &[Trak],
        places: &[Vec<u64>],
        sound: Option<&Aac>,
        seconds: f64,
        cut: Option<&Cut>,
        long: bool,
    ) -> Option<Vec<u8>> {
        // apple's own format describes sound a little differently
        let mov = self.ftyp.get(8..12).is_none_or(|brand| brand == b"qt  ");
        let scale = self.scale()?;
        let mut out = vec![];
        for a in atoms(&self.moov) {
            if a.name != *b"trak" {
                if a.name == *b"mvhd" && cut.is_some() {
                    out.extend(with_length(a, 16, seconds * scale));
                } else {
                    out.extend_from_slice(a.whole);
                }
                continue;
            }
            let same = |t: &Trak| std::ptr::eq(t.atom.whole, a.whole);
            if let Some((c, _)) = cut.zip(traks.iter().find(|t| same(t))) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"tkhd" => Some([with_length(a, 20, seconds * scale), edts(0.0, seconds * scale, c.start as u32)].concat()),
                    b"edts" | b"tref" => Some(vec![]),
                    b"mdhd" => with_scale(with_length(a, 16, c.end as f64), c.scale),
                    b"stbl" => c.stbl(a.body, &places[0], long),
                    _ => None,
                }));
            } else if let Some(k) = traks.iter().position(same) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"stco" | b"co64" => Some(offsets(&places[k], long)),
                    _ => None,
                }));
            } else if let Some(sound) = sound.filter(|_| self.traks().any(|t| same(&t) && t.id == self.sound)) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"tkhd" => Some([with_length(a, 20, seconds * scale), sound.edts(scale)].concat()),
                    b"edts" => Some(vec![]),
                    // the others point at sound that is gone
                    b"tref" if cut.is_some() || find(a.body, &[b"chap"]).is_none() => Some(vec![]),
                    b"mdhd" => with_scale(with_length(a, 16, (sound.sizes.len() * Aac::FRAME) as f64), sound.rate),
                    b"stbl" => Some(sound.stbl(&places[traks.len()], long, mov)),
                    _ => None,
                }));
            }
        }
        Some(atom(b"moov", &[&out]))
    }
}

/// chrome leaves out the end of what describes aac, but symphonia does not take it without
fn complete(stsd: &[u8]) -> Option<Vec<u8>> {
    let entry = atoms(stsd.get(8..)?).next()?;
    let (fields, more) = entry.body.split_at_checked(28)?;
    let esds = find(more, &[b"esds"])?;
    let mut at = 4;
    // a number for what it is, and then its length, seven bits at a time
    let mut inside = |kind: u8, skip: usize| {
        let from = at;
        (*esds.get(at)? == kind).then_some(())?;
        let mut len = 0;
        while {
            at += 1;
            len = len << 7 | (*esds.get(at)? & 127) as usize;
            esds[at] > 127
        } {}
        let to = at + 1 + len;
        at += 1 + skip;
        Some(from..to)
    };
    inside(3, 3)?;
    let codec = inside(4, 0)?;
    if esds.get(codec.end) == Some(&6) {
        return None;
    }
    let all = [&[0; 3][..], esds.get(codec)?, &[6, 1, 2]].concat();
    let esds = atom(b"esds", &[&[0, 0, 0, 0, 3, u8::try_from(all.len()).ok().filter(|n| *n < 128)?], &all]);
    Some(atom(b"stsd", &[&stsd[..8], &atom(&entry.name, &[fields, &esds])]))
}

/// a copy in which `new` can swap or drop some of the atoms
pub fn changed(a: Atom, new: &mut dyn FnMut(Atom) -> Option<Vec<u8>>) -> Vec<u8> {
    if let Some(n) = new(a) {
        return n;
    }
    if ![b"trak", b"mdia", b"minf", b"stbl"].contains(&&a.name) {
        return a.whole.to_vec();
    }
    let inside: Vec<u8> = atoms(a.body).flat_map(|b| changed(b, new)).collect();
    atom(&a.name, &[&inside])
}

/// a copy with another length written into it, which sits at `at`.
/// in newer versions that is 8 bytes later, because the two dates in front of it are longer.
pub fn with_length(a: Atom, at: usize, len: f64) -> Vec<u8> {
    let len = len.round();
    let mut b = a.body.to_vec();
    let new = b.first() == Some(&1);
    if !new && len <= u32::MAX as f64 {
        if let Some(to) = b.get_mut(at..at + 4) {
            to.copy_from_slice(&(len as u32).to_be_bytes());
        }
    } else if new {
        if let Some(to) = b.get_mut(at + 8..at + 16) {
            to.copy_from_slice(&(len as u64).to_be_bytes());
        }
    } else if b.len() >= at + 4 {
        // too long for the old version
        let flags = u32_at(&b, 0).unwrap_or(0) | 1 << 24;
        b = [&be(&[flags, 0]), &b[4..8], &[0; 4], &b[8..at], &(len as u64).to_be_bytes(), &b[at + 4..]].concat();
    }
    atom(&a.name, &[&b])
}

/// says that a track is played from `start` on, `len` steps of the movie long, after a wait of some more
pub fn edts(wait: f64, len: f64, start: u32) -> Vec<u8> {
    let (wait, len) = (wait.round(), len.round());
    let long = wait.max(len) > u32::MAX as f64;
    let row = |len: f64, start: i32| match long {
        true => [&(len as u64).to_be_bytes()[..], &(start as i64).to_be_bytes(), &be(&[1 << 16])].concat(),
        false => be(&[len as u32, start as u32, 1 << 16]),
    };
    let first = if wait > 0.0 { row(wait, -1) } else { vec![] };
    atom(b"edts", &[&atom(b"elst", &[&be(&[(long as u32) << 24, 1 + (wait > 0.0) as u32]), &first, &row(len, start as i32)])])
}

/// the same for the steps per second of a whole atom
fn with_scale(mut a: Vec<u8>, scale: u32) -> Option<Vec<u8>> {
    let at = if a.get(8) == Some(&1) { 28 } else { 20 };
    a.get_mut(at..at + 4)?.copy_from_slice(&scale.to_be_bytes());
    Some(a)
}

pub fn square() -> Vec<u8> {
    be(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30])
}

/// a whole track
pub fn trak_of(id: u32, kind: &[u8; 4], volume: u32, size: [u32; 2], edts: &[u8], mdhd: &[u8], stbl: &[u8]) -> Vec<u8> {
    let head = if kind == b"vide" { atom(b"vmhd", &[&be(&[1, 0, 0])]) } else { atom(b"smhd", &[&[0; 8]]) };
    let here = atom(b"dref", &[&be(&[0, 1]), &atom(b"url ", &[&be(&[1])])]);
    let minf = [head, atom(b"dinf", &[&here]), atom(b"stbl", &[stbl])].concat();
    let hdlr = atom(b"hdlr", &[&[0; 8], kind, &[0; 13]]);
    let mdia = [atom(b"mdhd", &[mdhd]), hdlr, atom(b"minf", &[&minf])].concat();
    let tkhd = [be(&[3, 0, 0, id, 0, u32_at(mdhd, 16).unwrap_or(0), 0, 0, 0, volume]), square(), be(&size.map(|n| n << 16))].concat();
    atom(b"trak", &[&atom(b"tkhd", &[&tkhd]), edts, &atom(b"mdia", &[&mdia])])
}

/// a sound track with nothing in it, to be filled later
pub fn no_sound(id: u32, edts: &[u8]) -> Vec<u8> {
    let nothing = [b"stts", b"stsc", b"stco"].map(|name| atom(name, &[&[0; 8]])).concat();
    let stbl = [atom(b"stsd", &[&[0; 8]]), nothing, atom(b"stsz", &[&[0; 12]])].concat();
    trak_of(id, b"soun", 0x0100 << 16, [0; 2], edts, &be(&[0, 0, 0, 1_000_000, 0, 0x55c4 << 16]), &stbl)
}

pub fn offsets(places: &[u64], long: bool) -> Vec<u8> {
    let mut b = be(&[0, places.len() as u32]);
    if long {
        places.iter().for_each(|p| b.extend_from_slice(&p.to_be_bytes()));
        atom(b"co64", &[&b])
    } else {
        places.iter().for_each(|p| b.extend_from_slice(&(*p as u32).to_be_bytes()));
        atom(b"stco", &[&b])
    }
}

fn chunks(track: usize, stbl: &[u8], scale: f64) -> Option<Vec<Chunk>> {
    let mut out: Vec<Chunk> = vec![];
    for s in samples(stbl)? {
        match out.last_mut() {
            Some(Chunk { nth, bit: Bit::Old(r), .. }) if *nth == s.chunk => r.end = s.bytes.end,
            _ => out.push(Chunk { track, nth: s.chunk, time: s.time as f64 / scale, bit: Bit::Old(s.bytes) }),
        }
    }
    Some(out)
}

/// where in the file the chunks are, if this is the atom that says so
fn chunk_places(a: Atom) -> Option<Vec<u64>> {
    let rows = a.body.get(8..);
    match &a.name {
        b"stco" => Some(rows?.as_chunks().0.iter().map(|c| u32::from_be_bytes(*c) as u64).collect()),
        b"co64" => Some(rows?.as_chunks().0.iter().map(|c| u64::from_be_bytes(*c)).collect()),
        _ => None,
    }
}

pub fn samples(stbl: &[u8]) -> Option<Vec<Sample>> {
    let table = |name| find(stbl, &[name]);
    let places = atoms(stbl).find_map(chunk_places)?;
    let (stsz, stsc, stts) = (table(b"stsz")?, table(b"stsc")?, table(b"stts")?);
    let (each, count) = (u32_at(stsz, 4)?, u32_at(stsz, 8)? as usize);
    let runs: Vec<(usize, usize)> =
        stsc.get(8..)?.as_chunks::<12>().0.iter().filter_map(|r| Some((u32_at(r, 0)? as usize, u32_at(r, 4)? as usize))).collect();
    let mut steps = stts.get(8..)?.as_chunks::<8>().0.iter().filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, 4)?)));
    let (mut left, mut step) = (0, 0);
    let (mut run, mut time) = (0, 0);
    let mut out = vec![];
    for (chunk, mut at) in places.into_iter().enumerate() {
        while runs.get(run + 1).is_some_and(|r| r.0 <= chunk + 1) {
            run += 1;
        }
        for _ in 0..runs.get(run)?.1.min(count - out.len()) {
            let end = at.checked_add(if each > 0 { each } else { u32_at(stsz, 12 + out.len() * 4)? } as u64)?;
            while left == 0 {
                (left, step) = steps.next()?;
            }
            // a day of 240 frames per second
            if out.len() > 21_000_000 {
                return None;
            }
            out.push(Sample { chunk, bytes: at..end, time });
            (left, time, at) = (left - 1, time + step as i64, end);
        }
    }
    Some(out)
}

impl Aac {
    /// samples per frame
    pub const FRAME: usize = 1024;

    /// frames per chunk, about half a second
    fn per(&self) -> usize {
        self.rate as usize / 2 / Self::FRAME
    }

    fn chunks(&self, track: usize) -> impl Iterator<Item = Chunk> {
        let mut at = 0;
        self.sizes.chunks(self.per()).enumerate().map(move |(nth, sizes)| {
            let from = at;
            at += sizes.iter().sum::<u32>() as usize;
            let time = (nth * self.per() * Self::FRAME) as f64 / self.rate as f64;
            Chunk { track, nth, time, bit: Bit::New(self.data[from..at].to_vec()) }
        })
    }

    /// skips what the encoder put in front, and what it needed to fill the last frame
    fn edts(&self, scale: f64) -> Vec<u8> {
        edts(0.0, self.len as f64 * scale / self.rate as f64, self.skip as u32)
    }

    fn stbl(&self, places: &[u64], long: bool, mov: bool) -> Vec<u8> {
        let (n, per) = (self.sizes.len() as u32, self.per() as u32);
        let peak = self.sizes.iter().max().copied().unwrap_or(0) * 8 * (self.rate / Self::FRAME as u32 + 1);
        let mean = (self.data.len() as u64 * 8 * self.rate as u64 / (n as u64 * Self::FRAME as u64).max(1)) as u32;
        let head = &self.head[..];
        let codec = [&[0x40, 0x15, 0, 0x18, 0][..], &be(&[peak.max(mean), mean]), &[5, head.len() as u8], head].concat();
        let stream = [&[0, 0, 0, 4, codec.len() as u8][..], &codec, &[6, 1, 2]].concat();
        let esds = atom(b"esds", &[&[0, 0, 0, 0, 3, stream.len() as u8], &stream]);

        let mut mp4a = be(&[0, 1, if mov { 1 << 16 } else { 0 }, 0, (self.channels as u32) << 16 | 16]);
        mp4a.extend(be(&[if mov { 0xfffe_0000 } else { 0 }, self.rate << 16]));
        if mov {
            mp4a.extend(be(&[Self::FRAME as u32, 0, 0, 2]));
            let wave = [&atom(b"frma", &[b"mp4a"])[..], &atom(b"mp4a", &[&[0; 4]]), &esds, &be(&[8, 0])].concat();
            mp4a.extend(atom(b"wave", &[&wave]));
        } else {
            mp4a.extend(esds);
        }
        // full chunks, and then the rest
        let mut rows = vec![];
        if n >= per {
            rows.extend([1, per, 1]);
        }
        if n % per > 0 {
            rows.extend([n / per + 1, n % per, 1]);
        }
        let parts = [
            atom(b"stsd", &[&be(&[0, 1]), &atom(b"mp4a", &[&mp4a])]),
            atom(b"stts", &[&be(&[0, 1, n, Self::FRAME as u32])]),
            atom(b"stsc", &[&be(&[0, rows.len() as u32 / 3]), &be(&rows)]),
            atom(b"stsz", &[&be(&[0, 0, n]), &be(&self.sizes)]),
            // without these two apple guesses how much to skip at the start, and guesses wrong
            atom(b"sgpd", &[&be(&[1 << 24]), b"roll", &be(&[2, 1]), &[0xff; 2]]),
            atom(b"sbgp", &[&be(&[0]), b"roll", &be(&[1, n, 1])]),
            offsets(places, long),
        ];
        atom(b"stbl", &[&parts.concat()])
    }

    /// a file with nothing but this
    pub fn m4a(&self, tags: &Tags) -> Vec<u8> {
        let ftyp = atom(b"ftyp", &[b"M4A \0\0\x02\0M4A mp42isom"]);
        let rate = self.rate as f64;
        let hdlr = |kind: &[u8; 4], maker: &[u8; 4]| atom(b"hdlr", &[&[0; 8], kind, maker, &[0; 9]]);
        let mut places: Vec<u64> = self.chunks(0).map(|c| c.bit.size()).collect();
        let describe = |places: &[u64]| {
            let url = atom(b"dref", &[&be(&[0, 1]), &atom(b"url ", &[&be(&[1])])]);
            let minf = [atom(b"smhd", &[&[0; 8]]), atom(b"dinf", &[&url]), self.stbl(places, false, false)].concat();
            let mdhd = be(&[0, 0, 0, self.rate, (self.sizes.len() * Self::FRAME) as u32, 0x55c4 << 16]);
            let mdia = [atom(b"mdhd", &[&mdhd]), hdlr(b"soun", &[0; 4]), atom(b"minf", &[&minf])].concat();
            let tkhd = [be(&[3, 0, 0, 1, 0, self.len as u32, 0, 0, 0, 0x0100 << 16]), square(), be(&[0, 0])].concat();
            let trak = [atom(b"tkhd", &[&tkhd]), self.edts(rate), atom(b"mdia", &[&mdia])].concat();
            let mvhd = [&be(&[0, 0, 0, self.rate, self.len as u32, 1 << 16, 0x0100 << 16, 0, 0]), &square(), &[0; 24][..], &be(&[2])];
            let meta = [&[0; 4][..], &hdlr(b"mdir", b"appl"), &atom(b"ilst", &[&tags.ilst()])].concat();
            let all = [atom(b"mvhd", &[&mvhd.concat()]), atom(b"trak", &[&trak]), atom(b"udta", &[&atom(b"meta", &[&meta])])];
            atom(b"moov", &[&all.concat()])
        };
        let mut at = (ftyp.len() + describe(&places).len() + 8) as u64;
        for p in &mut places {
            (*p, at) = (at, at + *p);
        }
        [ftyp, describe(&places), atom(b"mdat", &[&self.data])].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Source, job::wait};

    fn read(b: &[u8]) -> Movie {
        wait(Movie::read(&Tick::quiet(), &mut std::io::Cursor::new(b.to_vec()))).unwrap().unwrap()
    }

    /// the chunks of every track but the sound
    fn picture(b: &[u8]) -> Vec<(usize, usize, Vec<u8>)> {
        let all = read(b).picture().unwrap();
        let mut all: Vec<_> = all
            .into_iter()
            .map(|c| {
                let Bit::Old(r) = c.bit else { panic!() };
                (c.track, c.nth, b[r.start as usize..r.end as usize].to_vec())
            })
            .collect();
        all.sort();
        all
    }

    /// the same video as an mkv, and as an mp4 that was written in parts
    #[test]
    fn other_files_have_the_same_picture() {
        let look = |b: &[u8]| {
            let r = read(b).reel().unwrap();
            let zero = r.frames[r.order[0]].shown;
            let frame = |f: &cut::Frame| {
                let time = ((f.shown - zero) as f64 / r.scale * 30.0 * 100.0).round();
                (time, f.key, b[f.data.bytes.start as usize..f.data.bytes.end as usize].to_vec())
            };
            (r.frames.iter().map(frame).collect::<Vec<_>>(), r.nth(1.01), r.setup)
        };
        let want = look(include_bytes!("../tests/odd/numbers.mp4"));
        assert!(want.0.len() == 120 && want.0[1].0 == 300.0 && want.1 == 30);
        for other in [&include_bytes!("../tests/odd/numbers.mkv")[..], include_bytes!("../tests/odd/parts.mp4")] {
            assert!(look(other) == want);
        }
    }

    #[test]
    fn the_picture_stays_exactly_as_it_is() {
        for old in [
            &include_bytes!("../tests/odd/film.mp4")[..],
            include_bytes!("../tests/odd/trimmed.mov"),
            include_bytes!("../tests/odd/numbers.mkv"),
            include_bytes!("../tests/odd/parts.mp4"),
        ] {
            let mut m = read(old);
            let id = m.traks().find(|t| t.kind == *b"soun").unwrap().id;
            m.sound = id;
            let t = Track::from_source(Source::new(48_000, vec![vec![0.1; 48_000 * 3]; 2]));
            let sound = wait(aac(&Tick::quiet(), &t, 0..t.len(), 128)).unwrap();
            let new: Vec<u8> = m
                .with_sound(Some(&sound), 3.0, None)
                .unwrap()
                .into_iter()
                .flat_map(|b| match b {
                    Bit::New(b) => b,
                    Bit::Old(r) => old[r.start as usize..r.end as usize].to_vec(),
                })
                .collect();
            assert!(picture(old).len() > 1 && picture(old) == picture(&new));
            // nothing of the old sound may be left in it
            let used: usize = picture(&new).iter().map(|c| c.2.len()).sum::<usize>() + sound.data.len();
            let mdat = atoms(&new).find(|a| a.name == *b"mdat").unwrap();
            assert_eq!(mdat.body.len(), used);
            assert_eq!(atoms(&new).map(|a| a.whole.len()).sum::<usize>(), new.len());
        }
    }

    /// ffmpeg counts in very small steps, and then a quarter of an hour is more of them than fit into 32 bits
    #[test]
    fn long_videos_keep_their_length() {
        let mut old = include_bytes!("../tests/odd/film.mp4").to_vec();
        let mvhd = old.windows(4).position(|w| w == b"mvhd").unwrap();
        old[mvhd + 16..mvhd + 20].copy_from_slice(&2_000_000_000u32.to_be_bytes());
        let mut m = read(&old);
        let id = m.traks().find(|t| t.kind == *b"soun").unwrap().id;
        m.sound = id;
        let t = Track::from_source(Source::new(48_000, vec![vec![0.1; 48_000 * 3]; 2]));
        let sound = wait(aac(&Tick::quiet(), &t, 0..t.len(), 128)).unwrap();
        for cut in [None, m.cut(&[(1.0, Some((0.5, 1.0))), (2.0, Some((0.5, 0.5)))])] {
            let Bit::New(head) = m.with_sound(Some(&sound), 3.0, cut.as_ref()).unwrap().swap_remove(0) else { panic!() };
            let mut new = read(&head);
            for t in new.traks().filter(|t| cut.is_some() || t.kind == *b"soun") {
                let tkhd = find(t.atom.body, &[b"tkhd"]).unwrap();
                assert_eq!((tkhd[0], u64_at(tkhd, 28)), (1, Some(6_000_000_000)));
                assert_eq!(new.list(&t).iter().map(|l| l.1).collect::<Vec<_>>(), [3.0]);
            }
            new.sound = m.sound;
            assert_eq!(new.played()[0].0, Some(sound.skip as f64 / 48_000.0));
            let mvhd = find(&new.moov, &[b"mvhd"]).unwrap();
            assert!(cut.is_none() || (new.scale(), u64_at(mvhd, 24)) == (Some(2e9), Some(6_000_000_000)));
            // the size of the picture sits behind the part that got longer
            assert_eq!(find(new.pictures().unwrap().0.atom.body, &[b"tkhd"]).unwrap().last_chunk::<8>(), {
                find(m.pictures().unwrap().0.atom.body, &[b"tkhd"]).unwrap().last_chunk::<8>()
            });
        }
    }

    #[test]
    fn broken_files_do_no_harm() {
        let t = Track::from_source(Source::new(48_000, vec![vec![0.1; 48_000]]));
        let sound = wait(aac(&Tick::quiet(), &t, 0..t.len(), 128)).unwrap();
        let parts = [(0.4, Some((0.1, 1.0))), (0.3, None), (0.3, Some((1.2, 2.0)))];
        for whole in [&include_bytes!("../tests/odd/film.mp4")[..], include_bytes!("../tests/odd/numbers.mp4")] {
            let (moov, end) = {
                let at = whole.windows(4).position(|w| w == b"moov").unwrap() - 4;
                (at, at + u32_at(whole, at).unwrap() as usize)
            };
            let mut seed = 7u32;
            for _ in 0..3000 {
                let mut b = whole.to_vec();
                for _ in 0..3 {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = moov + 8 + (seed >> 8) as usize % (end - moov - 8);
                    b[at] = (seed >> 3) as u8;
                }
                if let Some(mut m) = wait(Movie::read(&Tick::quiet(), &mut std::io::Cursor::new(b))).unwrap() {
                    m.sound = 2;
                    m.played();
                    m.keys();
                    m.reel();
                    if m.picture_mark().is_some() {
                        let cut = m.cut(&parts);
                        m.with_sound(Some(&sound), 1.0, cut.as_ref());
                    }
                }
            }
        }
    }
}
