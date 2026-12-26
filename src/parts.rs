//! a file of which only some parts are in memory. a tab cannot hold a video of several gigabytes,
//! but to hear it the sound and the description of the file are enough.

use crate::{
    job::{Fail, Tick},
    movie::{Head, Movie},
};
use std::{
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    sync::Arc,
};
use symphonia::core::io::MediaSource;

/// bytes in a memory that does not have to be ours
pub trait Store: Sized + Send + Sync {
    fn copy(&self, from: usize, to: &mut [u8]);
    /// a new one with only these parts of it, one behind the other
    fn pick(self, parts: &[Range<usize>]) -> Self;
}

/// `start..end` of the file sits in a block, from `at` on
struct Part {
    start: u64,
    end: u64,
    block: usize,
    at: usize,
}

/// whatever is missing reads as zeros
pub struct Parts<S> {
    size: u64,
    at: u64,
    blocks: Arc<Vec<S>>,
    parts: Arc<Vec<Part>>,
}

impl<S> Clone for Parts<S> {
    fn clone(&self) -> Self {
        Parts { size: self.size, at: 0, blocks: self.blocks.clone(), parts: self.parts.clone() }
    }
}

/// how much is read at once, and how much that nobody needs is still read along
const BLOCK: u64 = 16 << 20;
const GAP: u64 = 4 << 20;

impl<S: Store> Parts<S> {
    fn new(size: u64, blocks: Vec<S>, mut parts: Vec<Part>) -> Self {
        parts.sort_by_key(|p| p.start);
        Parts { size, at: 0, blocks: blocks.into(), parts: parts.into() }
    }

    pub fn whole(size: u64, data: S) -> Self {
        Parts::new(size, vec![data], vec![Part { start: 0, end: size, block: 0, at: 0 }])
    }

    /// what it takes to hear a video. nothing if this is something else.
    pub async fn of_video(tick: &Tick, size: u64, get: impl AsyncFn(Range<u64>) -> Option<S>) -> Result<Option<Self>, Fail> {
        let (mut blocks, mut parts, mut tops) = (vec![], vec![], vec![]);
        let mut at = 0;
        while at < size {
            let mut b = [0; 16];
            let n = (size - at).min(16);
            let Some(first) = get(at..at + n).await else { return Ok(None) };
            first.copy(0, &mut b[..n as usize]);
            let Some(head) = Head::read(&b, size - at).filter(|_| tops.len() < 1000) else { return Ok(None) };
            let brief = [b"mdat", b"free", b"skip", b"wide"].contains(&&head.name);
            let end = at + if brief { head.size } else { head.len };
            let Some(data) = get(at..end).await else { return Ok(None) };
            parts.push(Part { start: at, end, block: blocks.len(), at: 0 });
            blocks.push(data);
            tops.push(at);
            at += head.len;
        }
        let mut it = Parts::new(size, blocks, parts);
        let Some(mut places) = Movie::read(&mut it).and_then(|m| m.sound_places()) else { return Ok(None) };
        for p in &mut places {
            // the last one could go on into what comes after the sound
            p.end = tops.get(tops.partition_point(|t| *t <= p.start)).map_or(p.end, |t| p.end.min(*t));
        }
        let all: u64 = places.iter().map(|p| p.end - p.start).sum();
        let (Some(blocks), Some(parts)) = (Arc::get_mut(&mut it.blocks), Arc::get_mut(&mut it.parts)) else { return Ok(None) };
        if all > 1 << 30 {
            return Ok(None);
        }
        let mut rest = &places[..];
        while let Some(first) = rest.first() {
            let near = |w: &&[Range<u64>]| w[1].end - first.start <= BLOCK && w[1].start.saturating_sub(w[0].end) < GAP;
            let n = 1 + rest.windows(2).take_while(near).count();
            let (now, later) = rest.split_at(n);
            let Some(data) = get(first.start..now[n - 1].end).await else { return Ok(None) };
            let mut at = 0;
            for p in now {
                parts.push(Part { start: p.start, end: p.end, block: blocks.len(), at });
                at += (p.end - p.start) as usize;
            }
            let of = |p: &Range<u64>| (p.start - first.start) as usize..(p.end - first.start) as usize;
            blocks.push(data.pick(&now.iter().map(of).collect::<Vec<_>>()));
            tick.at(first.start as f32 / size as f32).await?;
            rest = later;
        }
        parts.sort_by_key(|p| p.start);
        Ok(Some(it))
    }
}

impl<S: Store> Read for Parts<S> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let next = self.parts.partition_point(|p| p.start <= self.at);
        let here = next.checked_sub(1).map(|i| &self.parts[i]).filter(|p| self.at < p.end);
        let end = here.map_or_else(|| self.parts.get(next).map_or(self.size, |p| p.start), |p| p.end).min(self.size);
        let n = end.saturating_sub(self.at).min(to.len() as u64) as usize;
        match here {
            Some(p) => self.blocks[p.block].copy(p.at + (self.at - p.start) as usize, &mut to[..n]),
            None => to[..n].fill(0),
        }
        self.at += n as u64;
        Ok(n)
    }
}

impl<S> Seek for Parts<S> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (from, by) = match to {
            SeekFrom::Start(n) => (n, 0),
            SeekFrom::End(n) => (self.size, n),
            SeekFrom::Current(n) => (self.at, n),
        };
        self.at = from.checked_add_signed(by).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl<S: Store> MediaSource for Parts<S> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, job::wait};
    use std::cell::RefCell;

    impl Store for Vec<u8> {
        fn copy(&self, from: usize, to: &mut [u8]) {
            to.copy_from_slice(&self[from..from + to.len()]);
        }

        fn pick(self, parts: &[Range<usize>]) -> Self {
            parts.iter().flat_map(|p| &self[p.clone()]).copied().collect()
        }
    }

    #[test]
    fn a_video_sounds_the_same_when_only_its_sound_is_read() {
        let mut videos = 0;
        for f in std::fs::read_dir("tests/odd").unwrap() {
            let path = f.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            let whole = std::fs::read(&path).unwrap();
            let read = RefCell::new(0);
            let get = async |r: Range<u64>| {
                *read.borrow_mut() += r.end - r.start;
                Some(whole[r.start as usize..r.end as usize].to_vec())
            };
            let Some(parts) = wait(Parts::of_video(&Tick::quiet(), whole.len() as u64, get)).unwrap() else { continue };
            videos += 1;
            let sound = |data: Box<dyn MediaSource>| {
                let (t, movie) = wait(decode::open(&Tick::quiet(), data, name)).unwrap();
                let samples: Vec<Vec<f32>> = t.render(0..t.len());
                (samples, movie.unwrap().played())
            };
            assert!(sound(Box::new(parts)) == sound(Box::new(io::Cursor::new(whole.clone()))), "{name}");
        }
        assert!(videos >= 5, "{videos}");
    }

    #[test]
    fn what_is_missing_reads_as_zeros() {
        let parts = vec![Part { start: 2, end: 4, block: 0, at: 1 }, Part { start: 6, end: 7, block: 0, at: 0 }];
        let mut it = Parts::new(9, vec![vec![1, 2, 3]], parts);
        let mut all = vec![];
        it.read_to_end(&mut all).unwrap();
        assert_eq!(all, [0, 0, 2, 3, 0, 0, 1, 0, 0]);
        assert_eq!(it.seek(SeekFrom::End(-3)).unwrap(), 6);
        assert_eq!(it.read(&mut [0; 5]).unwrap(), 1);
    }
}
