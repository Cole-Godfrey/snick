//! mkv and webm videos. the picture gets described the way an mp4 would do it, with the frames still where they are in
//! the old file, so that everything else can treat it like one. the sound goes into a small mkv of its own.

use crate::{
    cut::times,
    movie::{Bit, Movie, atom, be, edts, offsets, u32_at},
};
use std::ops::Range;

/// everything in these files sits in elements: a number that says what it is, a length, and something inside
const HEAD: u32 = u32::from_be_bytes(FIRST);
pub const FIRST: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK: u32 = 0xAE;
const TAGS: u32 = 0x1254_C367;
/// some seconds of sound and picture, and when they begin
const CLUSTER: u32 = 0x1F43_B675;
const TIME: u32 = 0xE7;
/// a frame, and one with more to say about it. the last says that it builds on another one.
const SIMPLE: u32 = 0xA3;
const GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BUILDS: u32 = 0xFB;

/// the length of something that is still being written
const OPEN: [u8; 8] = [1, 255, 255, 255, 255, 255, 255, 255];

/// steps per second in the new description
const SCALE: f64 = 90_000.0;

#[derive(Default)]
struct Track {
    id: u64,
    kind: u64,
    codec: String,
    setup: Vec<u8>,
    /// changed by the program that wrote it, for example to save some bytes
    altered: bool,
    /// nanoseconds
    delay: f64,
    each: f64,
    size: [u32; 2],
    shown: [u32; 2],
    /// the numbers for its colours, and whether black is 0 instead of 16
    colours: [u16; 3],
    full: bool,
    /// when it begins, in nanoseconds
    first: Option<f64>,
}

impl Track {
    /// whether an mp4 can hold it
    fn fits(&self) -> bool {
        !self.altered && ["V_MPEG4/ISO/AVC", "V_MPEGH/ISO/HEVC", "V_AV1", "V_VP9"].contains(&&self.codec[..])
    }
}

struct Frame {
    bytes: Range<u64>,
    /// in nanoseconds
    shown: f64,
    key: bool,
}

/// a number that says itself how long it is: as many bytes as there are zeros in front, and one more
fn number(b: &[u8], plain: bool) -> Option<(u64, usize)> {
    let n = b.first()?.leading_zeros() as usize + 1;
    let all = b.get(..n).filter(|_| n <= 8)?.iter().fold(0, |all, b| all << 8 | *b as u64);
    Some((if plain { all & !(1 << (7 * n)) } else { all }, n))
}

fn elements(mut b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, n) = number(b, false)?;
        let (len, m) = number(&b[n..], true)?;
        let inside = b[n + m..].get(..usize::try_from(len).ok()?)?;
        b = &b[n + m + inside.len()..];
        Some((id as u32, inside))
    })
}

fn whole(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |all, b| all << 8 | *b as u64)
}

/// what was found while going through a file
pub struct Walk {
    tracks: Vec<Track>,
    frames: Vec<Frame>,
    /// nanoseconds per step, and the step that the times count from
    scale: f64,
    begin: f64,
    /// the first frame that needs no other, and how it begins
    first: Option<(usize, Vec<u8>)>,
    /// the small file with only the sound: what comes before it, and the sound
    front: Vec<Bit>,
    sound: Vec<Bit>,
    /// what it takes from the old one
    pub taken: Vec<Range<u64>>,
}

impl Default for Walk {
    fn default() -> Walk {
        Walk { tracks: vec![], frames: vec![], scale: 1e6, begin: 0.0, first: None, front: vec![], sound: vec![], taken: vec![] }
    }
}

impl Walk {
    /// looks at the element at `at`. gives back where the next one begins, or how many bytes it needs, or 0 when it is broken.
    pub fn step(&mut self, at: u64, size: u64, b: &[u8]) -> Result<u64, usize> {
        let need = |n: u64| {
            let n = n.min(size - at) as usize;
            b.get(..n).ok_or(n)
        };
        let head = need(12)?;
        let (id, n) = number(head, false).ok_or(0usize)?;
        let (len, m) = number(&head[n..], true).ok_or(0usize)?;
        let (id, n) = (id as u32, (n + m) as u64);
        let from = at + n;
        let open = len == (1 << (7 * m)) - 1;
        let end = if open { size } else { from.checked_add(len).ok_or(0usize)? };
        match id {
            SEGMENT => {
                self.front.push(Bit::New([&SEGMENT.to_be_bytes()[..], &OPEN].concat()));
                return Ok(from);
            }
            CLUSTER => return Ok(from),
            // the last one is missing something when the recording was cut off
            _ if end > size => return Err(0),
            HEAD if at > 0 => return Err(0),
            HEAD | INFO | TAGS if len < 64 << 20 => {
                let all = need(end - at)?;
                if id == INFO {
                    let scale = elements(&all[n as usize..]).find(|e| e.0 == 0x2A_D7B1);
                    self.scale = scale.map_or(self.scale, |e| whole(e.1) as f64);
                }
                self.front.push(Bit::Old(at..end));
                self.taken.push(at..end);
            }
            TRACKS if len < 64 << 20 => {
                let all: Vec<_> = elements(&need(end - at)?[n as usize..]).filter(|e| e.0 == TRACK).map(|e| (track(e.1), e.1)).collect();
                let sound: Vec<u8> = all
                    .iter()
                    .filter(|t| t.0.kind == 2)
                    .flat_map(|t| [&[TRACK as u8, 1][..], &(t.1.len() as u64).to_be_bytes()[1..], t.1].concat())
                    .collect();
                self.front.push(Bit::New([&TRACKS.to_be_bytes()[..], &[1], &(sound.len() as u64).to_be_bytes()[1..], &sound].concat()));
                self.tracks = all.into_iter().map(|t| t.0).collect();
                if self.picture().is_none_or(|k| !self.tracks[k].fits()) {
                    return Err(0);
                }
            }
            TIME => {
                let all = need(end - at)?;
                self.begin = whole(&all[n as usize..]) as f64;
                self.sound.push(Bit::New([&CLUSTER.to_be_bytes()[..], &OPEN, all].concat()));
            }
            SIMPLE | GROUP => {
                let (b, place, builds) = if id == SIMPLE {
                    (&need(n + 28)?[n as usize..], from..end, false)
                } else if len < 256 << 20 {
                    let all = &need(end - at)?[n as usize..];
                    let Some((_, b)) = elements(all).find(|e| e.0 == BLOCK) else { return Ok(end) };
                    let from = from + (b.as_ptr() as usize - all.as_ptr() as usize) as u64;
                    (b, from..from + b.len() as u64, elements(all).any(|e| e.0 == BUILDS))
                } else {
                    return Err(0);
                };
                // it begins with its track, a time and some flags
                let (track, n) = number(b, true).ok_or(0usize)?;
                let &[high, low, flags] = b.get(n..).and_then(|b| b.first_chunk()).ok_or(0usize)?;
                let shown = (self.begin + i16::from_be_bytes([high, low]) as f64) * self.scale;
                let bytes = place.start + n as u64 + 3..place.end;
                let picture = self.picture();
                let Some(k) = self.tracks.iter().position(|t| t.id == track) else { return Ok(end) };
                if self.tracks[k].kind == 2 {
                    need(end - at)?;
                    self.taken.push(at..end);
                    match self.sound.last_mut() {
                        Some(Bit::Old(r)) if r.end == at => r.end = end,
                        _ => self.sound.push(Bit::Old(at..end)),
                    }
                } else if picture == Some(k) && !bytes.is_empty() {
                    // nobody puts several frames of a picture into one. and this is a day of 240 per second.
                    if flags & 6 != 0 || self.frames.len() > 21_000_000 {
                        self.tracks.clear();
                        return Err(0);
                    }
                    let key = if id == SIMPLE { flags & 128 != 0 } else { !builds };
                    if key && self.first.is_none() {
                        self.first = Some((self.frames.len(), b[n + 3..].iter().take(16).copied().collect()));
                    }
                    self.frames.push(Frame { bytes, shown, key });
                }
                self.tracks[k].first.get_or_insert(shown);
            }
            _ => {}
        }
        Ok(end)
    }

    fn picture(&self) -> Option<usize> {
        self.tracks.iter().position(|t| t.kind == 1)
    }

    /// nothing when there is no picture in it that can go into an mp4
    pub fn movie(mut self, size: u64) -> Option<Movie> {
        let picture = &self.tracks[self.picture()?];
        // a decoder cannot begin anywhere else
        let (first, start) = self.first?;
        self.frames.drain(..first);
        let entry = entry(picture, &start, &self.frames)?;

        let earliest = self.frames.iter().map(|f| f.shown).fold(f64::MAX, f64::min);
        let sounds: Vec<&Track> = self.tracks.iter().filter(|t| t.kind == 2).collect();
        let zero = sounds.iter().filter_map(|t| t.first).fold(earliest, f64::min);
        let (trak, len) = describe(picture, &entry, &self.frames, earliest - zero)?;
        let mvhd = [&be(&[0, 0, 0, SCALE as u32, len, 1 << 16, 0x0100 << 16, 0, 0])[..], &square(), &[0; 24], &be(&[u32::MAX])];
        let mut moov = atom(b"mvhd", &mvhd);
        moov.extend(trak);
        for t in sounds {
            // a place for the new sound. only the list says something: what the encoder put in front is not played
            let nothing = [b"stts", b"stsc", b"stco"].map(|name| atom(name, &[&[0; 8]])).concat();
            let stbl = [atom(b"stsd", &[&[0; 8]]), nothing, atom(b"stsz", &[&[0; 12]])].concat();
            let edts = if t.delay > 0.0 { edts(0.0, 0.0, (t.delay / 1e3).min(2e9) as u32) } else { vec![] };
            moov.extend(trak_of(t.id as u32, b"soun", 0x0100 << 16, [0; 2], &edts, &be(&[0, 0, 0, 1_000_000, 0, 0x55c4 << 16]), &stbl));
        }
        let ftyp = atom(b"ftyp", &[b"isom\0\0\x02\0isomiso2mp41"]);
        self.front.append(&mut self.sound);
        Some(Movie { ftyp, moov, size, sound: 0, zero: Some(zero / 1e9), alone: self.front })
    }
}

fn track(b: &[u8]) -> Track {
    let mut t = Track { colours: [2; 3], ..Default::default() };
    for (id, b) in elements(b) {
        match id {
            0xD7 => t.id = whole(b),
            0x83 => t.kind = whole(b),
            0x86 => t.codec = String::from_utf8_lossy(b).trim_end_matches('\0').into(),
            0x63A2 => t.setup = b.to_vec(),
            0x6D80 => t.altered = true,
            0x56AA => t.delay = whole(b) as f64,
            0x23_E383 => t.each = whole(b) as f64,
            0xE0 => {
                for (id, b) in elements(b) {
                    let n = whole(b);
                    match id {
                        0xB0 => t.size[0] = n as u32,
                        0xBA => t.size[1] = n as u32,
                        0x54B0 => t.shown[0] = n as u32,
                        0x54BA => t.shown[1] = n as u32,
                        0x55B0 => {
                            for (id, b) in elements(b) {
                                let n = whole(b) as u16;
                                match id {
                                    0x55BB => t.colours[0] = n,
                                    0x55BA => t.colours[1] = n,
                                    0x55B1 => t.colours[2] = n,
                                    0x55B9 => t.full = n == 2,
                                    _ => (),
                                }
                            }
                        }
                        _ => (),
                    }
                }
            }
            _ => (),
        }
    }
    t
}

/// what a decoder has to know. `start` is the beginning of the first frame.
fn entry(t: &Track, start: &[u8], frames: &[Frame]) -> Option<Vec<u8>> {
    let [width, height] = t.size;
    if ![width, height].iter().all(|n| (1..1 << 16).contains(n)) {
        return None;
    }
    let setup = &t.setup[..];
    let (name, setup) = match &t.codec[..] {
        "V_MPEG4/ISO/AVC" if setup.len() > 6 => (b"avc1", atom(b"avcC", &[setup])),
        "V_MPEGH/ISO/HEVC" if setup.len() > 22 => (b"hvc1", atom(b"hvcC", &[setup])),
        "V_AV1" if setup.len() >= 4 => (b"av01", atom(b"av1C", &[setup])),
        "V_VP9" => {
            // two bits that are always the same, the profile, four flags, three fixed bytes, and then the colours
            let bits =
                |at: usize, n: usize| (at..at + n).try_fold(0, |all, i| Some(all << 1 | (start.get(i / 8)? >> (7 - i % 8) & 1) as u32));
            let profile = bits(2, 1)? | bits(3, 1)? << 1;
            let at = if profile == 3 { 5 } else { 4 } + 4;
            if bits(0, 2)? != 2 || bits(at, 24)? != 0x49_8342 {
                return None;
            }
            let (deep, at) = if profile > 1 { (10 + 2 * bits(at + 24, 1)?, at + 25) } else { (8, at + 24) };
            let kind = match (profile % 2, bits(at, 3)?) {
                (0, _) => 1,
                (_, 7) => 3,
                _ => [4, 4, 2, 3][3 - (bits(at + 4, 1)? | bits(at + 5, 1)? << 1) as usize],
            };
            let seconds = frames.last()?.shown - frames[0].shown;
            let speed = if seconds > 0.0 { frames.len() as f64 * 1e9 / seconds } else { 30.0 };
            let [p, c, m] = t.colours.map(|n| n as u8);
            let level = level(width as f64 * height as f64, speed);
            let how = (deep << 4 | kind << 1) as u8 | t.full as u8;
            (b"vp09", atom(b"vpcC", &[&[1, 0, 0, 0, profile as u8, level, how, p, c, m, 0, 0]]))
        }
        _ => return None,
    };
    let mut b = be(&[0, 1, 0, 0, 0, 0, width << 16 | height, 72 << 16, 72 << 16, 0]);
    b.extend([0, 1]);
    b.extend([0; 32]);
    b.extend([0, 24, 0xff, 0xff]);
    b.extend(setup);
    if t.colours != [2; 3] {
        let c = t.colours.map(u16::to_be_bytes);
        b.extend(atom(b"colr", &[b"nclx", c.as_flattened(), &[(t.full as u8) << 7]]));
    }
    let [w, h] = stretch(t);
    if w != h {
        b.extend(atom(b"pasp", &[&be(&[w, h])]));
    }
    Some(atom(name, &[&b]))
}

/// the levels of vp9: how many pixels a frame has at most, and how many there are in a second
fn level(size: f64, speed: f64) -> u8 {
    const LEVELS: [(u8, f64, f64); 13] = [
        (10, 36_864.0, 829_440.0),
        (11, 73_728.0, 2_764_800.0),
        (20, 122_880.0, 4_608_000.0),
        (21, 245_760.0, 9_216_000.0),
        (30, 552_960.0, 20_736_000.0),
        (31, 983_040.0, 36_864_000.0),
        (40, 2_228_224.0, 83_558_400.0),
        (41, 2_228_224.0, 160_432_128.0),
        (50, 8_912_896.0, 311_951_360.0),
        (51, 8_912_896.0, 588_251_136.0),
        (52, 8_912_896.0, 1_176_502_272.0),
        (60, 35_651_584.0, 1_176_502_272.0),
        (61, 35_651_584.0, 2_353_004_544.0),
    ];
    LEVELS.iter().find(|l| size <= l.1 && size * speed <= l.2).map_or(62, |l| l.0)
}

/// how much wider a pixel is than it is high, as a fraction
fn stretch(t: &Track) -> [u32; 2] {
    let ([w, h], [sw, sh]) = (t.size.map(u64::from), t.shown.map(u64::from));
    let (mut a, mut b) = (sw * h, sh * w);
    if a == 0 || b == 0 || (a as f64 / b as f64 - 1.0).abs() < 0.01 {
        return [1, 1];
    }
    let (over, under) = (a, b);
    while b > 0 {
        (a, b) = (b, a % b);
    }
    [over / a, under / a].map(|n| n.min(u32::MAX as u64) as u32)
}

fn square() -> Vec<u8> {
    be(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30])
}

/// the picture track, and how long it is. it begins `late` nanoseconds after the rest.
fn describe(t: &Track, entry: &[u8], frames: &[Frame], late: f64) -> Option<(Vec<u8>, u32)> {
    let mut order: Vec<f64> = frames.iter().map(|f| f.shown).collect();
    order.sort_by(f64::total_cmp);
    let first = order[0];
    // half a day is all that fits
    if (order[order.len() - 1] - first + late) * SCALE / 1e9 > 4e9 {
        return None;
    }
    // times are often rounded to a thousandth of a second. most files also say how long a frame really lasts.
    let real = |time: f64| ((time - first) / t.each).round() * t.each;
    let even = t.each > 1e5 && order.iter().all(|&s| (first + real(s) - s).abs() < 1.1e6);
    let steps = |time: f64| (if even { real(time) } else { time - first } * SCALE / 1e9).round() as i64;
    let order: Vec<i64> = order.into_iter().map(steps).collect();
    let shown: Vec<i64> = frames.iter().map(|f| steps(f.shown)).collect();

    // the file only says when a frame is shown. they are decoded in the same rhythm, early enough for all of them.
    let ahead = order.iter().zip(&shown).map(|(o, s)| o - s).max().unwrap_or(0);
    let usual = {
        let mut all: Vec<i64> = order.windows(2).map(|w| w[1] - w[0]).collect();
        all.sort();
        all.get(all.len() / 2).copied().filter(|n| *n > 0).unwrap_or(3000)
    };
    let len = order[order.len() - 1] + usual;
    let late = (late * SCALE / 1e9).round();
    let end = u32::try_from(len + late as i64).ok()?;
    let lasts = order.iter().zip(order[1..].iter().chain([&len])).map(|(a, b)| (b - a) as u32);
    let later = order.iter().zip(&shown).map(|(o, s)| (s + ahead - o) as u32);
    let keys: Vec<u32> = frames.iter().zip(1..).filter(|(f, _)| f.key).map(|(_, n)| n).collect();
    let sizes: Vec<u32> = frames.iter().map(|f| (f.bytes.end - f.bytes.start) as u32).collect();
    let places: Vec<u64> = frames.iter().map(|f| f.bytes.start).collect();
    let stbl = [
        atom(b"stsd", &[&be(&[0, 1]), entry]),
        times(b"stts", lasts),
        times(b"ctts", later),
        atom(b"stss", &[&be(&[0, keys.len() as u32]), &be(&keys)]),
        atom(b"stsc", &[&be(&[0, 1, 1, 1, 1])]),
        atom(b"stsz", &[&be(&[0, 0, sizes.len() as u32]), &be(&sizes)]),
        offsets(&places, true),
    ]
    .concat();

    let [w, h] = stretch(t);
    let size = [(t.size[0] as f64 * w as f64 / h as f64).round().min(65535.0) as u32, t.size[1]];
    let edts = edts(late, len as f64, ahead as u32);
    let mdhd = be(&[0, 0, 0, SCALE as u32, len as u32, 0x55c4 << 16]);
    Some((trak_of(t.id as u32, b"vide", 0, size, &edts, &mdhd, &stbl), end))
}

fn trak_of(id: u32, kind: &[u8; 4], volume: u32, size: [u32; 2], edts: &[u8], mdhd: &[u8], stbl: &[u8]) -> Vec<u8> {
    let head = if kind == b"vide" { atom(b"vmhd", &[&be(&[1, 0, 0])]) } else { atom(b"smhd", &[&[0; 8]]) };
    let here = atom(b"dref", &[&be(&[0, 1]), &atom(b"url ", &[&be(&[1])])]);
    let minf = [head, atom(b"dinf", &[&here]), atom(b"stbl", &[stbl])].concat();
    let hdlr = atom(b"hdlr", &[&[0; 8], kind, &[0; 13]]);
    let mdia = [atom(b"mdhd", &[mdhd]), hdlr, atom(b"minf", &[&minf])].concat();
    let tkhd = [be(&[3, 0, 0, id, 0, u32_at(mdhd, 16).unwrap_or(0), 0, 0, 0, volume]), square(), be(&size.map(|n| n << 16))].concat();
    atom(b"trak", &[&atom(b"tkhd", &[&tkhd]), edts, &atom(b"mdia", &[&mdia])])
}
