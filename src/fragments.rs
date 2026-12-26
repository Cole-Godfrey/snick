//! recorders often write an mp4 in parts, so that a crash costs no more than the last second. each part has its own
//! tables. this makes one for the whole file, as if it had been written in one go.

use crate::{
    cut::{self, times},
    movie::{atom, atoms, be, changed, edts, find, offsets, u32_at, u64_at, with_length},
};
use std::collections::HashMap;

struct Sample {
    place: u64,
    size: u32,
    /// when it is decoded and how much later it is shown, in steps of its track
    time: i64,
    later: i32,
    key: bool,
}

#[derive(Default)]
struct Track {
    scale: f64,
    all: Vec<Sample>,
    /// when the last one is over
    end: i64,
    /// what is not said for each sample: how long it lasts, its size, and some flags
    usual: [u32; 3],
    /// which of them comes first in the file's own list, and how long there is nothing before that
    from: i64,
    wait: f64,
}

impl Track {
    /// when it begins, in seconds
    fn begins(&self) -> f64 {
        let first = self.all.first().map_or(0, |s| s.time) + self.lead();
        self.wait + ((first - self.from) as f64 / self.scale).max(0.0)
    }

    /// how much later than it is decoded the first one is shown
    fn lead(&self) -> i64 {
        let first = self.all.first().map_or(0, |s| s.time);
        self.all.iter().take(64).map(|s| s.time + s.later as i64 - first).min().unwrap_or(0)
    }
}

/// the flag for a sample that needs others
const BUILDS: u32 = 1 << 16;

/// `parts` are the tables of the parts, and where in the file they are
pub fn joined(moov: &[u8], parts: &[(u64, Vec<u8>)], size: u64) -> Option<Vec<u8>> {
    let mut tracks = HashMap::new();
    let long = |b: &[u8]| b.first() == Some(&1);
    let scale = |b: &[u8]| Some(u32_at(b, if long(b) { 20 } else { 12 })?.max(1) as f64);
    let movie = scale(find(moov, &[b"mvhd"])?)?;
    let id = |trak: &[u8]| find(trak, &[b"tkhd"]).and_then(|b| u32_at(b, if long(b) { 20 } else { 12 }));
    for trak in atoms(moov).filter(|a| a.name == *b"trak") {
        // the first part can be where it is in every mp4
        let old = cut::frames(find(trak.body, &[b"mdia", b"minf", b"stbl"])?)?.into_iter();
        let size = |f: &cut::Frame| (f.data.bytes.end - f.data.bytes.start) as u32;
        let mut t = Track { scale: scale(find(trak.body, &[b"mdia", b"mdhd"])?)?, ..Default::default() };
        t.all = old
            .map(|f| Sample {
                place: f.data.bytes.start,
                size: size(&f),
                time: f.data.time,
                later: (f.shown - f.data.time) as i32,
                key: f.key,
            })
            .collect();
        if let [.., a, b] = &t.all[..] {
            t.end = 2 * b.time - a.time;
        }
        if let Some(rows) = find(trak.body, &[b"edts", b"elst"]) {
            let row = if long(rows) { 20 } else { 12 };
            for r in rows.get(8..)?.chunks_exact(row) {
                let from = if row == 20 { u64_at(r, 8)? as i64 } else { u32_at(r, 4)? as i32 as i64 };
                if from >= 0 {
                    t.from = from;
                    break;
                }
                t.wait += if row == 20 { u64_at(r, 0)? as f64 } else { u32_at(r, 0)? as f64 } / movie;
            }
        }
        tracks.insert(id(trak.body)?, t);
    }
    for a in atoms(find(moov, &[b"mvex"])?).filter(|a| a.name == *b"trex") {
        if let Some(t) = tracks.get_mut(&u32_at(a.body, 4)?) {
            t.usual = [u32_at(a.body, 12)?, u32_at(a.body, 16)?, u32_at(a.body, 20)?];
        }
    }
    for (place, part) in parts {
        let mut end = *place;
        for a in atoms(part).filter(|a| a.name == *b"traf") {
            // copy protection has more of them
            if find(a.body, &[b"saio"]).is_some() {
                return None;
            }
            read(&mut tracks, a.body, *place, &mut end, size);
        }
    }
    // when the recording was cut off, the last ones are missing
    for t in tracks.values_mut() {
        if let Some(n) = t.all.iter().position(|s| s.place.saturating_add(s.size as u64) > size) {
            t.end = t.all[n].time;
            t.all.truncate(n);
        }
    }

    let zero = tracks.values().filter(|t| !t.all.is_empty()).map(Track::begins).fold(f64::MAX, f64::min);
    let longest = tracks.values().map(|t| t.length(zero)).fold(0.0, f64::max);
    let new = atoms(moov).filter(|a| a.name != *b"mvex").flat_map(|a| {
        if a.name == *b"mvhd" {
            return with_length(a, 16, longest * movie);
        }
        let Some(t) = id(a.body).and_then(|id| tracks.get(&id)).filter(|t| a.name == *b"trak" && !t.all.is_empty()) else {
            return a.whole.to_vec();
        };
        let sound = find(a.body, &[b"mdia", b"hdlr"]).is_some_and(|b| b.get(8..12) == Some(b"soun"));
        changed(a, &mut |a| match &a.name {
            b"tkhd" => Some([with_length(a, 20, t.length(zero) * movie), t.edts(zero, movie, sound)].concat()),
            b"edts" => Some(vec![]),
            b"mdhd" => Some(with_length(a, 16, (t.end - t.all[0].time) as f64)),
            b"stbl" => t.stbl(find(a.body, &[b"stsd"])?),
            _ => None,
        })
    });
    Some(new.collect())
}

/// one track in one part. `end` is where the data before it ended, and `size` how long the file is.
fn read(tracks: &mut HashMap<u32, Track>, traf: &[u8], place: u64, end: &mut u64, size: u64) -> Option<()> {
    let head = find(traf, &[b"tfhd"])?;
    let flags = u32_at(head, 0)?;
    let t = tracks.get_mut(&u32_at(head, 4)?)?;
    let mut at = 8;
    let mut next = |bit: u32| {
        let n = u32_at(head, at).filter(|_| flags & bit != 0);
        at += if n.is_some() { 4 } else { 0 };
        n
    };
    let base = match (next(1), if flags & 1 != 0 { next(1) } else { None }) {
        (Some(high), Some(low)) => (high as u64) << 32 | low as u64,
        // counted from the start of the part, or in old files from where the last track ended
        _ if flags & 0x2_0000 != 0 => place,
        _ => *end,
    };
    next(2);
    let usual = [next(8).unwrap_or(t.usual[0]), next(16).unwrap_or(t.usual[1]), next(32).unwrap_or(t.usual[2])];
    if let Some(b) = find(traf, &[b"tfdt"]) {
        let time = if b.first() == Some(&1) { u64_at(b, 4)? as i64 } else { u32_at(b, 4)? as i64 };
        t.end = t.all.last().map_or(time, |s| time.max(s.time + 1));
    }
    *end = base;
    for run in atoms(traf).filter(|a| a.name == *b"trun").map(|a| a.body) {
        let flags = u32_at(run, 0)?;
        let mut at = 8;
        let mut next = |bit: u32| {
            let n = u32_at(run, at).filter(|_| flags & bit != 0);
            at += if n.is_some() { 4 } else { 0 };
            n
        };
        if let Some(by) = next(1) {
            *end = base.checked_add_signed(by as i32 as i64)?;
        }
        let mut first = next(4);
        for _ in 0..u32_at(run, 4)? {
            let lasts = next(0x100).unwrap_or(usual[0]);
            let bytes = next(0x200).unwrap_or(usual[1]);
            let how = next(0x400).unwrap_or(first.take().unwrap_or(usual[2]));
            let later = next(0x800).unwrap_or(0) as i32;
            t.all.push(Sample { place: *end, size: bytes, time: t.end, later, key: how & BUILDS == 0 });
            *end += bytes as u64;
            t.end += lasts as i64;
            // cut off, or broken. and that would be a day of 240 frames per second
            if *end > size || t.all.len() > 21_000_000 {
                return None;
            }
        }
    }
    Some(())
}

impl Track {
    /// how long the movie goes on because of it, in seconds
    fn length(&self, zero: f64) -> f64 {
        if self.all.is_empty() { 0.0 } else { ((self.end + self.lead() - self.from) as f64 / self.scale + self.wait - zero).max(0.0) }
    }

    fn edts(&self, zero: f64, movie: f64, sound: bool) -> Vec<u8> {
        let first = self.all.first().map_or(0, |s| s.time);
        // counted from the first one, because the new tables begin at 0
        let shown = (first - self.from) as f64 / self.scale + self.wait - zero;
        let lead = self.lead();
        let begin = shown + lead as f64 / self.scale;
        let (wait, from) = if begin > 0.0 { (begin, lead) } else { (0.0, (-shown * self.scale).round() as i64) };
        // no length means all of it. recorders often say too little for the last bit of sound
        let len = if sound { 0.0 } else { (self.length(zero) - wait).max(0.0) };
        edts(wait * movie, len * movie, from.max(0) as u32)
    }

    fn stbl(&self, stsd: &[u8]) -> Option<Vec<u8>> {
        let all = &self.all;
        let lasts = all.iter().zip(all[1..].iter().map(|s| s.time).chain([self.end])).map(|(s, end)| (end - s.time).max(0) as u32);
        let mut out = [atom(b"stsd", &[stsd]), times(b"stts", lasts)].concat();
        if all.iter().any(|s| s.later != 0) {
            let mut later = times(b"ctts", all.iter().map(|s| s.later as u32));
            // the newer version allows less than nothing
            later[8] = all.iter().any(|s| s.later < 0) as u8;
            out.extend(later);
        }
        if all.iter().any(|s| !s.key) {
            let keys: Vec<u32> = all.iter().zip(1..).filter(|(s, _)| s.key).map(|(_, n)| n).collect();
            out.extend(atom(b"stss", &[&be(&[0, keys.len() as u32]), &be(&keys)]));
        }
        // what lies together becomes a chunk of up to half a second
        let (mut chunks, mut since): (Vec<(u64, u32)>, i64) = (vec![], 0);
        let mut end = 0;
        for s in all {
            match chunks.last_mut() {
                Some(c) if s.place == end && ((s.time - since) as f64) < self.scale / 2.0 => c.1 += 1,
                _ => {
                    chunks.push((s.place, 1));
                    since = s.time;
                }
            }
            end = s.place.saturating_add(s.size as u64);
        }
        let mut runs: Vec<[u32; 3]> = vec![];
        for (c, k) in chunks.iter().zip(1..) {
            if runs.last().is_none_or(|r| r[1] != c.1) {
                runs.push([k, c.1, 1]);
            }
        }
        let sizes: Vec<u32> = all.iter().map(|s| s.size).collect();
        out.extend(atom(b"stsc", &[&be(&[0, runs.len() as u32]), &be(runs.as_flattened())]));
        out.extend(atom(b"stsz", &[&be(&[0, 0, sizes.len() as u32]), &be(&sizes)]));
        out.extend(offsets(&chunks.iter().map(|c| c.0).collect::<Vec<_>>(), true));
        Some(atom(b"stbl", &[&out]))
    }
}
