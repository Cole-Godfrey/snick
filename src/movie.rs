//! mp4 and mov files: which parts of their sound are really played, and new sound for their picture

use crate::{
    cut::{self, Cut, Part},
    encode::{Aac, aac},
    job::{Fail, Tick},
    platform::Input,
    tags::Tags,
    track::{Scene, Track},
};
use std::{
    io::SeekFrom,
    ops::Range,
    sync::atomic::{AtomicU32, Ordering},
};
use symphonia::core::io::MediaSource;

/// everything in these files sits in atoms: a length, a name, and something inside, often more atoms
#[derive(Clone, Copy)]
struct Atom<'a> {
    name: [u8; 4],
    whole: &'a [u8],
    body: &'a [u8],
}

fn atoms(mut b: &[u8]) -> impl Iterator<Item = Atom<'_>> {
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

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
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
    /// the track that was opened, and what the samples of it know the video by
    sound: u32,
    id: u32,
    /// what its picture is known by, and where its key frames are, in seconds
    mark: (usize, u64),
    keys: Vec<f64>,
    /// how many samples of sound it had
    pub len: usize,
    pub ending: &'static str,
}

impl Film {
    pub fn new(input: Input, movie: &Movie, len: usize) -> Option<Film> {
        let name = input.name().to_lowercase();
        let ending = ["mov", "m4v"].into_iter().find(|e| name.ends_with(e)).unwrap_or("mp4");
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Some(Film { input, sound: movie.sound, id, mark: movie.picture_mark()?, keys: movie.keys().unwrap_or_default(), len, ending })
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
        self.mark.1 as f64 * left + t.seconds() * Self::kbps(t.channels) as f64 * 125.0
    }

    fn kbps(channels: usize) -> u32 {
        if channels == 1 { 160 } else { 256 }
    }

    pub async fn with_sound(&self, tick: &Tick, t: &Track) -> Result<Vec<Bit>, Fail> {
        let sound = aac(tick, t, 0..t.len(), Self::kbps(t.channels)).await?;
        let mut file = self.input.open().map_err(|e| Fail::because(format!("could not open the video again: {e}")))?;
        let changed = || Fail::because("the video changed since it was opened");
        let mut movie = Movie::read(&mut *file).filter(|m| m.picture_mark() == Some(self.mark)).ok_or_else(changed)?;
        movie.sound = self.sound;
        let cut = match self.parts(t) {
            Some(parts) => Some(movie.cut(&parts).ok_or_else(|| Fail::because("nothing of the picture is left"))?),
            None => None,
        };
        movie.with_sound(&sound, cut.as_ref()).ok_or_else(changed)
    }
}

pub struct Movie {
    /// the atom that says what kind of file this is
    ftyp: Vec<u8>,
    /// what is in the one that describes everything else
    moov: Vec<u8>,
    size: u64,
    /// the track that was opened
    pub sound: u32,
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

/// chunks are made of these, for a video that is one frame each
pub struct Sample {
    pub chunk: usize,
    pub bytes: Range<u64>,
    /// when it is decoded, in steps of the track
    pub time: i64,
}

impl Movie {
    /// nothing when it is another kind of file
    pub fn read(data: &mut dyn MediaSource) -> Option<Movie> {
        let size = data.byte_len().or_else(|| data.seek(SeekFrom::End(0)).ok())?;
        let (mut at, mut ftyp) = (0u64, vec![]);
        loop {
            let mut head = [0; 16];
            data.seek(SeekFrom::Start(at)).ok()?;
            // the last atom can be shorter than that
            let n = head.len().min(usize::try_from(size.checked_sub(at)?).ok()?);
            data.read_exact(&mut head[..n]).ok()?;
            let len = match u32_at(&head, 0)? as u64 {
                0 => size - at,
                1 => u64_at(&head, 8)?,
                n => n,
            };
            let name = &head[4..8];
            if name == b"ftyp" || name == b"moov" {
                let mut all = vec![0; usize::try_from(len).ok().filter(|n| *n < 1 << 30 && at + len <= size)?];
                data.seek(SeekFrom::Start(at)).ok()?;
                data.read_exact(&mut all).ok()?;
                if name == b"moov" {
                    let moov = atoms(&all).next()?.body.to_vec();
                    return Some(Movie { ftyp, moov, size, sound: 0 });
                }
                ftyp = all;
            } else if !name.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
                return None;
            }
            at = at.checked_add(len).filter(|_| len >= 8)?;
        }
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

    fn scale(&self) -> Option<f64> {
        let mvhd = find(&self.moov, &[b"mvhd"])?;
        Some(u32_at(mvhd, if mvhd.first() == Some(&1) { 20 } else { 12 })?.max(1) as f64)
    }

    /// which parts of the sound are played, in seconds: from where, or nothing for silence, and for how long.
    /// cutting a video on a phone often only changes this list.
    pub fn played(&self) -> Vec<(Option<f64>, f64)> {
        self.traks().find(|t| t.id == self.sound).map(|t| self.list(&t)).unwrap_or_default()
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
        if written_in_parts || !self.traks().any(|t| t.kind == *b"vide") {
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

    /// when the key frames are shown, in seconds
    fn keys(&self) -> Option<Vec<f64>> {
        let (trak, stbl) = self.pictures()?;
        let start = self.list(&trak).iter().find_map(|r| r.0).unwrap_or(0.0);
        Some(cut::keys(stbl)?.into_iter().map(|t| t as f64 / trak.scale - start).collect())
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

    /// the same file with other sound, and with another picture if that was cut
    fn with_sound(&self, sound: &Aac, cut: Option<&Cut>) -> Option<Vec<Bit>> {
        let mut traks: Vec<Trak> = self.traks().filter(|t| if cut.is_some() { t.kind == *b"vide" } else { t.kind != *b"soun" }).collect();
        let mut list = match cut {
            Some(c) => {
                traks.truncate(1);
                c.chunks(0)
            }
            None => self.picture()?,
        };
        let mut new = sound.chunks(traks.len()).peekable();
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
        let mut moov = self.described(&traks, &places, sound, cut, long)?;
        let mut at = (self.ftyp.len() + moov.len() + 16) as u64;
        for c in &order {
            places[c.track][c.nth] = at;
            at += c.bit.size();
        }
        moov = self.described(&traks, &places, sound, cut, long)?;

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

    fn described(&self, traks: &[Trak], places: &[Vec<u64>], sound: &Aac, cut: Option<&Cut>, long: bool) -> Option<Vec<u8>> {
        // apple's own format describes sound a little differently
        let mov = self.ftyp.get(8..12).is_none_or(|brand| brand == b"qt  ");
        let scale = self.scale()?;
        let seconds = sound.len as f64 / sound.rate as f64;
        let mut out = vec![];
        for a in atoms(&self.moov) {
            if a.name != *b"trak" {
                if a.name == *b"mvhd" && cut.is_some() {
                    out.extend(with_length(a, 16, 24, seconds * scale));
                } else {
                    out.extend_from_slice(a.whole);
                }
                continue;
            }
            let same = |t: &Trak| std::ptr::eq(t.atom.whole, a.whole);
            if let Some((c, _)) = cut.zip(traks.iter().find(|t| same(t))) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"tkhd" => {
                        let elst = be(&[0, 1, (seconds * scale).round() as u32, c.start as u32, 1 << 16]);
                        Some([with_length(a, 20, 28, seconds * scale), atom(b"edts", &[&atom(b"elst", &[&elst])])].concat())
                    }
                    b"edts" | b"tref" => Some(vec![]),
                    b"mdhd" => with_scale(with_length(a, 16, 24, c.end as f64), c.scale),
                    b"stbl" => c.stbl(a.body, &places[0], long),
                    _ => None,
                }));
            } else if let Some(k) = traks.iter().position(same) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"stco" | b"co64" => Some(offsets(&places[k], long)),
                    _ => None,
                }));
            } else if self.traks().any(|t| same(&t) && t.id == self.sound) {
                out.extend(changed(a, &mut |a| match &a.name {
                    b"tkhd" => Some([with_length(a, 20, 28, seconds * scale), sound.edts(scale)].concat()),
                    b"edts" => Some(vec![]),
                    // the others point at sound that is gone
                    b"tref" if cut.is_some() || find(a.body, &[b"chap"]).is_none() => Some(vec![]),
                    b"mdhd" => with_scale(with_length(a, 16, 24, (sound.sizes.len() * Aac::FRAME) as f64), sound.rate),
                    b"stbl" => Some(sound.stbl(&places[traks.len()], long, mov)),
                    _ => None,
                }));
            }
        }
        Some(atom(b"moov", &[&out]))
    }
}

/// a copy in which `new` can swap or drop some of the atoms
fn changed(a: Atom, new: &mut dyn FnMut(Atom) -> Option<Vec<u8>>) -> Vec<u8> {
    if let Some(n) = new(a) {
        return n;
    }
    if ![b"trak", b"mdia", b"minf", b"stbl"].contains(&&a.name) {
        return a.whole.to_vec();
    }
    let inside: Vec<u8> = atoms(a.body).flat_map(|b| changed(b, new)).collect();
    atom(&a.name, &[&inside])
}

/// a copy with another length written into it. where that is depends on the version.
fn with_length(a: Atom, short: usize, long: usize, len: f64) -> Vec<u8> {
    let mut b = a.body.to_vec();
    if b.first() == Some(&1) {
        if let Some(to) = b.get_mut(long..long + 8) {
            to.copy_from_slice(&(len.round() as u64).to_be_bytes());
        }
    } else if let Some(to) = b.get_mut(short..short + 4) {
        to.copy_from_slice(&(len.round() as u32).to_be_bytes());
    }
    atom(&a.name, &[&b])
}

/// the same for the steps per second of a whole atom
fn with_scale(mut a: Vec<u8>, scale: u32) -> Option<Vec<u8>> {
    let at = if a.get(8) == Some(&1) { 28 } else { 20 };
    a.get_mut(at..at + 4)?.copy_from_slice(&scale.to_be_bytes());
    Some(a)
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

pub fn samples(stbl: &[u8]) -> Option<Vec<Sample>> {
    let table = |name| find(stbl, &[name]);
    let places: Vec<u64> = match table(b"stco") {
        Some(b) => b.get(8..)?.as_chunks().0.iter().map(|c| u32::from_be_bytes(*c) as u64).collect(),
        None => table(b"co64")?.get(8..)?.as_chunks().0.iter().map(|c| u64::from_be_bytes(*c)).collect(),
    };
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
            // a day of a thousand frames per second
            if out.len() > 100_000_000 {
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
        let len = self.len as f64 * scale / self.rate as f64;
        atom(b"edts", &[&atom(b"elst", &[&be(&[0, 1, len.round() as u32, self.skip as u32, 1 << 16])])])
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
        let square = [1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30];
        let hdlr = |kind: &[u8; 4], maker: &[u8; 4]| atom(b"hdlr", &[&[0; 8], kind, maker, &[0; 9]]);
        let mut places: Vec<u64> = self.chunks(0).map(|c| c.bit.size()).collect();
        let describe = |places: &[u64]| {
            let url = atom(b"dref", &[&be(&[0, 1]), &atom(b"url ", &[&be(&[1])])]);
            let minf = [atom(b"smhd", &[&[0; 8]]), atom(b"dinf", &[&url]), self.stbl(places, false, false)].concat();
            let mdhd = be(&[0, 0, 0, self.rate, (self.sizes.len() * Self::FRAME) as u32, 0x55c4 << 16]);
            let mdia = [atom(b"mdhd", &[&mdhd]), hdlr(b"soun", &[0; 4]), atom(b"minf", &[&minf])].concat();
            let tkhd = [be(&[3, 0, 0, 1, 0, self.len as u32, 0, 0, 0, 0x0100 << 16]), be(&square), be(&[0, 0])].concat();
            let trak = [atom(b"tkhd", &[&tkhd]), self.edts(rate), atom(b"mdia", &[&mdia])].concat();
            let mvhd = [&be(&[0, 0, 0, self.rate, self.len as u32, 1 << 16, 0x0100 << 16, 0, 0]), &be(&square), &[0; 24][..], &be(&[2])];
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
        Movie::read(&mut std::io::Cursor::new(b.to_vec())).unwrap()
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

    #[test]
    fn the_picture_stays_exactly_as_it_is() {
        for old in [&include_bytes!("../tests/odd/film.mp4")[..], include_bytes!("../tests/odd/trimmed.mov")] {
            let mut m = read(old);
            let id = m.traks().find(|t| t.kind == *b"soun").unwrap().id;
            m.sound = id;
            let t = Track::from_source(Source::new(48_000, vec![vec![0.1; 48_000 * 3]; 2]));
            let sound = wait(aac(&Tick::quiet(), &t, 0..t.len(), 128)).unwrap();
            let new: Vec<u8> = m
                .with_sound(&sound, None)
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

    #[test]
    fn broken_files_do_no_harm() {
        let whole = include_bytes!("../tests/odd/film.mp4");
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
            if let Some(mut m) = Movie::read(&mut std::io::Cursor::new(b)) {
                m.sound = 2;
                m.played();
                m.picture_mark();
            }
        }
    }
}
