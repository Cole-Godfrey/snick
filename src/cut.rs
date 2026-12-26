//! cuts the picture of a video along with its sound, without encoding it again.
//!
//! most frames only say what changed since the one before, so after a jump everything from the last key frame on is
//! still needed. those frames stay in the file, right behind the last one in front of the jump, and last almost no
//! time. so every player decodes them, but none shows them.

use crate::movie::{Bit, Chunk, Sample, atom, be, find, offsets, samples, u32_at};

/// a stretch of the new video: how many seconds, and what it shows: from which second of the old one, and how fast.
/// where nothing is given, the picture before it stays.
pub type Part = (f64, Option<(f64, f64)>);

/// what would be seen for less than this many seconds is left out
const BRIEF: f64 = 0.01;

pub struct Frame {
    pub data: Sample,
    /// when it is shown, in steps of the track. the order can differ from the one they are decoded in.
    pub shown: i64,
    pub key: bool,
}

/// a frame in the new video
struct Shot {
    frame: usize,
    /// what the order is made from: the part it belongs to, before, in or behind what is seen of it, and where
    place: (usize, u8, usize),
    /// nothing if it is only there because others need it
    shown: Option<i64>,
}

/// the new picture track
pub struct Cut {
    /// the bytes of each frame, and when it is decoded and shown
    frames: Vec<(Bit, i64, i64)>,
    /// which of them are key frames, if not all are
    keys: Option<Vec<u32>>,
    /// how many frames sit in one chunk
    groups: Vec<u32>,
    /// steps per second
    pub scale: u32,
    /// where the new video starts, and where it ends
    pub start: i64,
    pub end: i64,
}

impl Cut {
    /// nothing if none of the picture is left
    pub fn new(stbl: &[u8], scale: f64, parts: &[Part]) -> Option<Cut> {
        let old = frames(stbl)?;
        // in the order they are shown
        let mut order: Vec<usize> = (0..old.len()).collect();
        order.sort_by_key(|&i| old[i].shown);
        let mut nth = vec![0; old.len()];
        order.iter().enumerate().for_each(|(n, &i)| nth[i] = n);
        let time = |n: usize| old[order[n]].shown as f64 / scale;

        // steps small enough for hundreds of hidden frames in a thousandth of a second
        let total: f64 = parts.iter().map(|p| p.0).sum();
        let times = (600_000.0 / scale).ceil().min(4e9 / (scale * total)).max(1.0) as i64;
        let fine = scale * times as f64;

        let mut new: Vec<Shot> = vec![];
        // where the frames that build on each other begin, which one would be next, and what was seen of them so far
        let (mut run, mut next, mut seen) = (0, 0, 0);
        let mut at = 0.0;
        for (part, &(len, what)) in parts.iter().enumerate() {
            let begin = at;
            at += len;
            let Some((from, speed)) = what.filter(|_| len >= BRIEF) else { continue };
            let until = from + len * speed;
            let mut a = order.partition_point(|&i| old[i].shown as f64 / scale <= from + 1e-6).saturating_sub(1);
            let mut b = order.partition_point(|&i| (old[i].shown as f64) / scale < until - 1e-6);
            let brief = |n: usize, left: f64| {
                let usual = if n + 1 < order.len() { time(n + 1) - time(n) } else { f64::MAX };
                left / speed < BRIEF.min(usual / speed / 2.0)
            };
            if a + 1 < b && brief(a, time(a + 1) - from.max(time(a))) {
                a += 1;
            }
            if a + 1 < b && brief(b - 1, until - time(b - 1)) {
                b -= 1;
            }
            if a >= b {
                continue;
            }
            let (lead, last) = (order[a], *order[a..b].iter().max()?);
            let key = (0..=lead).rev().find(|&i| old[i].key && old[i].shown <= old[lead].shown).unwrap_or(0);
            if key >= next || a < seen || new.get(run).is_none_or(|s| s.frame > key) {
                (run, next) = (new.len(), key);
            }
            seen = b;
            for i in next..=last {
                // frames that come after a key frame but are shown before it need the ones in front of it
                if old[i].shown >= old[new.get(run).map_or(key, |s| s.frame)].shown {
                    new.push(Shot { frame: i, place: (part, if nth[i] < a { 0 } else { 2 }, nth[i]), shown: None });
                }
            }
            next = next.max(last + 1);
            let first = *order[a..b].iter().min()?;
            for s in new[run..].iter_mut().rev().take_while(|s| s.frame >= first) {
                if (a..b).contains(&nth[s.frame]) {
                    let t = begin + (time(nth[s.frame]) - from).max(0.0) / speed;
                    s.shown = Some((t * fine).round() as i64);
                    s.place = (part, 1, nth[s.frame]);
                }
            }
        }

        // now everything gets its time
        let mut turn: Vec<usize> = (0..new.len()).collect();
        turn.sort_by_key(|&i| new[i].place);
        let first = turn.iter().position(|&i| new[i].shown.is_some())?;
        let lead = old[new[turn[first]].frame].shown;
        let mut shown = vec![0; new.len()];
        for n in (0..first).rev() {
            let usual = (old[new[turn[n]].frame].shown - lead) * times;
            shown[n] = usual.min(shown[n + 1] - 1);
        }
        let end = (total * fine).round() as i64;
        let steps = |seconds: f64| (seconds * fine) as i64;
        let usual = {
            let mut all: Vec<i64> = order.windows(2).map(|w| old[w[1]].shown - old[w[0]].shown).collect();
            all.sort();
            all.get(all.len() / 2).map_or(0, |d| d * times)
        };
        let long = steps(0.1).max(usual * 3 / 2);
        let mut n = first + 1;
        while n < turn.len() {
            let hidden = turn[n..].iter().take_while(|&&i| new[i].shown.is_none()).count();
            let then = turn.get(n + hidden).and_then(|&i| new[i].shown);
            // hidden frames go right behind the last one that is seen. players that only show the first of them are
            // right then, and in the others the cut comes one frame early.
            let mut from = shown[n - 1] + 1;
            if let Some(t) = then.filter(|t| hidden > 0 && t - shown[n - 1] > long) {
                let behind = nth[new[turn[n - 1]].frame] + 1;
                let lasts = order.get(behind).map_or(0, |&i| (old[i].shown - old[order[behind - 1]].shown) * times);
                if lasts <= long && n >= first + 2 && new[turn[n - 2]].shown.is_some() {
                    // if that one has to stay for long, the one before it can do so as well
                    shown[n - 1] = t - steps(0.04);
                    from = shown[n - 1] + 1;
                } else {
                    from = t - steps(0.0012).max(hidden as i64 + 1);
                }
            } else if then.is_none() {
                from = end;
            }
            for k in 0..hidden {
                shown[n + k] = (from + k as i64).max(shown[n + k - 1] + 1);
            }
            n += hidden;
            if let Some(t) = then {
                shown[n] = t.max(shown[n - 1] + 1);
                n += 1;
            }
        }
        let end = end.max(shown.last()? + 1);
        turn.iter().zip(&shown).for_each(|(&i, &t)| new[i].shown = Some(t));

        // a frame has to be decoded before it and all that follow are shown, but not much earlier than it used to be
        let least = old.iter().map(|f| f.shown).min()?;
        let ahead = old.iter().map(|f| f.data.time - (f.shown - least)).max()? * times;
        let (mut soonest, mut after) = (i64::MAX - ahead, i64::MAX);
        let mut decoded = vec![0; new.len()];
        for (n, s) in new.iter().enumerate().rev() {
            soonest = soonest.min(s.shown?);
            after = shown[n].min(soonest + ahead).min(after - 1);
            decoded[n] = after;
        }
        let late = new.iter().zip(&decoded).map(|(s, d)| d - s.shown.unwrap_or(0)).max()?.max(0);
        let zero = decoded[0];

        let keys = (new.iter().zip(1..)).filter(|(s, _)| old[s.frame].key).map(|(_, n)| n).collect();
        let frames: Vec<(Bit, i64, i64)> = (new.iter().zip(decoded))
            .map(|(s, d)| (Bit::Old(old[s.frame].data.bytes.clone()), d - zero, s.shown.unwrap_or(0) - zero + late))
            .collect();
        let mut groups: Vec<u32> = vec![];
        let mut since = 0;
        for (n, (s, f)) in new.iter().zip(&frames).enumerate() {
            let follows = n > 0 && old[new[n - 1].frame].data.bytes.end == old[s.frame].data.bytes.start;
            match groups.last_mut() {
                Some(g) if follows && f.1 - since < fine as i64 / 2 => *g += 1,
                _ => {
                    groups.push(1);
                    since = f.1;
                }
            }
        }
        let keys = old.iter().any(|f| !f.key).then_some(keys);
        Some(Cut { frames, keys, groups, scale: fine as u32, start: late - zero, end: end - zero })
    }

    pub fn chunks(&self, track: usize) -> Vec<Chunk> {
        let mut rest = &self.frames[..];
        let all = self.groups.iter().enumerate().map(|(nth, &n)| {
            let (now, later) = rest.split_at(n as usize);
            rest = later;
            let (Bit::Old(a), Bit::Old(b)) = (&now[0].0, &now[now.len() - 1].0) else { unreachable!() };
            let time = (now[0].1 - self.start) as f64 / self.scale as f64;
            Chunk { track, nth, time, bit: Bit::Old(a.start..b.end) }
        });
        all.collect()
    }

    /// everything about it that `old` says about the picture as it was
    pub fn stbl(&self, old: &[u8], places: &[u64], long: bool) -> Option<Vec<u8>> {
        let table = |name, rows: Vec<[u32; 2]>| {
            let mut short: Vec<[u32; 2]> = vec![];
            for r in rows {
                match short.last_mut() {
                    Some(s) if s[1] == r[1] => s[0] += r[0],
                    _ => short.push(r),
                }
            }
            atom(name, &[&be(&[0, short.len() as u32]), &be(short.as_flattened())])
        };
        let f = &self.frames;
        let until = f.iter().skip(1).map(|f| f.1).chain([self.end.max(f.last()?.1 + 1)]);
        let steps = f.iter().zip(until).map(|(f, t)| [1, (t - f.1) as u32]).collect();
        let later: Vec<[u32; 2]> = f.iter().map(|f| [1, (f.2 - f.1) as u32]).collect();
        let sizes: Vec<u32> = f.iter().map(|f| f.0.size() as u32).collect();
        let mut runs: Vec<[u32; 3]> = vec![];
        for (&n, k) in self.groups.iter().zip(1..) {
            if runs.last().is_none_or(|r| r[1] != n) {
                runs.push([k, n, 1]);
            }
        }
        let mut all = atom(b"stsd", &[find(old, &[b"stsd"])?]);
        all.extend(table(b"stts", steps));
        if later.iter().any(|l| l[1] > 0) {
            all.extend(table(b"ctts", later));
        }
        if let Some(k) = &self.keys {
            all.extend(atom(b"stss", &[&be(&[0, k.len() as u32]), &be(k)]));
        }
        all.extend(atom(b"stsc", &[&be(&[0, runs.len() as u32]), &be(runs.as_flattened())]));
        all.extend(atom(b"stsz", &[&be(&[0, 0, sizes.len() as u32]), &be(&sizes)]));
        all.extend(offsets(places, long));
        Some(atom(b"stbl", &[&all]))
    }
}

/// when the key frames are shown, in steps of the track
pub fn keys(stbl: &[u8]) -> Option<Vec<i64>> {
    Some(frames(stbl)?.iter().filter(|f| f.key).map(|f| f.shown).collect())
}

pub fn frames(stbl: &[u8]) -> Option<Vec<Frame>> {
    let rows = |name| Some(find(stbl, &[name])?.get(8..)?.as_chunks::<4>().0);
    let mut later = match find(stbl, &[b"ctts"]) {
        Some(b) => b.get(8..)?.as_chunks::<8>().0.iter().map(|r| (u32_at(r, 0).unwrap_or(0), u32_at(r, 4).unwrap_or(0) as i32)).collect(),
        None => vec![],
    }
    .into_iter();
    let mut keys = rows(b"stss").map(|k| k.iter().map(|k| u32::from_be_bytes(*k) as usize).peekable());
    let (mut left, mut by) = (0, 0);
    let mut out = vec![];
    for (n, data) in samples(stbl)?.into_iter().enumerate() {
        while left == 0 {
            (left, by) = later.next().unwrap_or((u32::MAX, 0));
        }
        left -= 1;
        let key = keys.as_mut().is_none_or(|k| {
            while k.next_if(|&k| k < n + 1).is_some() {}
            k.peek() == Some(&(n + 1))
        });
        out.push(Frame { shown: data.time + by as i64, data, key });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPS: f64 = 30.0;

    /// a made up video. every frame is as many bytes long as its place in the file, so it can be told apart
    fn video(frames: u32, gop: u32, swapped: bool) -> Vec<u8> {
        // with swapped frames it goes i p b b p b b
        let shown = |n: u32| {
            let k = n % gop;
            let last = gop.min(frames - n / gop * gop) - 1;
            let moved = if !swapped || k == 0 {
                k
            } else if k % 3 == 1 {
                (k + 2).min(last)
            } else {
                k - 1
            };
            n / gop * gop + moved
        };
        let later: Vec<u32> = (0..frames).flat_map(|n| [1, (shown(n) + 1 - n) * 20]).collect();
        let sizes: Vec<u32> = (1..=frames).collect();
        let keys: Vec<u32> = (1..=frames).step_by(gop as usize).collect();
        [
            atom(b"stsd", &[&be(&[0, 0])]),
            atom(b"stts", &[&be(&[0, 1, frames, 20])]),
            atom(b"ctts", &[&be(&[0, frames]), &be(&later)]),
            atom(b"stss", &[&be(&[0, keys.len() as u32]), &be(&keys)]),
            atom(b"stsc", &[&be(&[0, 1, 1, frames, 1])]),
            atom(b"stsz", &[&be(&[0, 0, frames]), &be(&sizes)]),
            offsets(&[100], false),
        ]
        .concat()
    }

    /// which frame is on the screen after some seconds, counted in the order they were shown at first
    fn seen(old: &[Frame], cut: &Cut, seconds: f64) -> Option<i64> {
        let t = cut.start + (seconds * cut.scale as f64) as i64;
        let (bit, ..) = cut.frames.iter().filter(|f| f.2 <= t).max_by_key(|f| f.2)?;
        Some(old[bit.size() as usize - 1].shown / 20 - 1)
    }

    fn check(stbl: &[u8], gop: usize, parts: &[Part]) {
        let old = frames(stbl).unwrap();
        // the first picture of a video is shown one step late here
        let parts: Vec<Part> = parts.iter().map(|p| (p.0, p.1.map(|(from, speed)| (from + 1.0 / FPS, speed)))).collect();
        let Some(cut) = Cut::new(stbl, 600.0, &parts) else {
            return assert!(parts.iter().all(|p| p.1.is_none() || p.0 < BRIEF));
        };
        let f = &cut.frames;
        assert!(f.windows(2).all(|w| w[0].1 < w[1].1) && f.iter().all(|f| f.1 <= f.2) && f[0].1 == 0);
        let mut times: Vec<i64> = f.iter().map(|f| f.2).collect();
        times.sort();
        assert!(times.windows(2).all(|w| w[0] < w[1]));
        // nothing is missing that a frame builds on
        let nth: Vec<usize> = f.iter().map(|f| f.0.size() as usize - 1).collect();
        assert!(nth[0].is_multiple_of(gop) && nth.windows(2).all(|w| w[1] == w[0] + 1 || w[1].is_multiple_of(gop)), "{nth:?}");
        assert_eq!(cut.groups.iter().sum::<u32>() as usize, f.len());

        let mut begin = 0.0;
        for (len, what) in &parts {
            if let Some((from, speed)) = what {
                // near the edges it may be off by the frame that is there
                let edge = 3.1 / FPS / speed.min(1.0);
                let mut t = begin + edge;
                while t < begin + len - edge {
                    let want = ((from + (t - begin) * speed) * FPS - 1.0).min(old.len() as f64 - 1.0);
                    let got = seen(&old, &cut, t).unwrap() as f64;
                    assert!((want - 1.01..=want + 0.01).contains(&got), "{got} instead of {want} at {t}, {parts:?}");
                    t += 0.7 / FPS;
                }
            }
            begin += len;
        }
        assert!(cut.end as f64 / cut.scale as f64 + 0.001 > begin);
    }

    #[test]
    fn the_right_frame_is_seen_at_every_moment() {
        let mut seed = 5u32;
        let mut random = |n: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % n
        };
        for (gop, swapped) in [(60, true), (60, false), (7, true), (1, false), (300, true)] {
            let stbl = video(300, gop, swapped);
            for _ in 0..200 {
                let parts: Vec<Part> = (0..1 + random(6))
                    .map(|_| {
                        let speed = [1.0, 1.0, 1.0, 2.0, 0.5][random(5) as usize];
                        let what = (random(6) > 0).then(|| (random(9000) as f64 / 1000.0, speed));
                        (random(1500) as f64 / 1000.0, what)
                    })
                    .collect();
                check(&stbl, gop as usize, &parts);
            }
        }
    }

    #[test]
    fn frames_that_are_not_needed_are_gone() {
        let stbl = video(300, 60, true);
        let sizes = |parts: &[Part]| Cut::new(&stbl, 600.0, parts).unwrap().frames.len();
        assert_eq!(sizes(&[(10.0, Some((1.0 / FPS, 1.0)))]), 300);
        // from the key frame at 2 s up to 5 s, and nothing of what is around it
        assert!((90..95).contains(&sizes(&[(2.0, Some((3.0, 1.0)))])));
        // a short jump goes on where it was, a long one starts again
        assert!((60..65).contains(&sizes(&[(0.5, Some((0.04, 1.0))), (0.5, Some((1.5, 1.0)))])));
        assert!((30..40).contains(&sizes(&[(0.5, Some((0.04, 1.0))), (0.5, Some((8.04, 1.0)))])));
    }
}
