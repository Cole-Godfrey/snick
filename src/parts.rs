//! a file of which only some parts are in memory. a tab cannot hold a video of several gigabytes,
//! but to hear it the sound and the description of the file are enough.

use crate::{
    job::{Fail, Tick},
    movie::{Movie, Walk},
};
use std::{
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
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
    blocks: Vec<S>,
    parts: Vec<Part>,
}

/// how much is read at once, and how much that nobody needs is still read along
const BLOCK: u64 = 16 << 20;
const GAP: u64 = 4 << 20;

impl<S: Store> Parts<S> {
    fn new(size: u64, blocks: Vec<S>, mut parts: Vec<Part>) -> Self {
        parts.sort_by_key(|p| p.start);
        Parts { size, at: 0, blocks, parts }
    }

    pub fn whole(size: u64, data: S) -> Self {
        Parts::new(size, vec![data], vec![Part { start: 0, end: size, block: 0, at: 0 }])
    }

    /// what it takes to hear a video. nothing if this is something else.
    pub async fn of_video(tick: &Tick, size: u64, get: impl AsyncFn(Range<u64>) -> Option<S>) -> Result<Option<(Self, Movie)>, Fail> {
        let mut it = Parts::new(size, vec![], vec![]);
        let mut walk = Walk::new(size);
        let (mut b, mut from) = (vec![], 0);
        while let Some(n) = walk.go(from, &b) {
            from = walk.at;
            let to = (from + BLOCK.max(n as u64)).min(size);
            let Some(data) = get(from..to).await else { return Ok(None) };
            b.resize((to - from) as usize, 0);
            data.copy(0, &mut b);
            walk.go(from, &b);
            it.add(data, from, &walk.sound());
            tick.at(from as f32 / size as f32).await?;
            if it.full() {
                return Ok(None);
            }
        }
        let Some(movie) = walk.movie().filter(Movie::has_picture) else { return Ok(None) };
        let Some(places) = movie.sound_places() else { return Ok(None) };
        let mut rest = &places[..];
        while let Some(first) = rest.first() {
            let near = |w: &&[Range<u64>]| w[1].end - first.start <= BLOCK && w[1].start.saturating_sub(w[0].end) < GAP;
            let n = 1 + rest.windows(2).take_while(near).count();
            let (now, later) = rest.split_at(n);
            let Some(data) = get(first.start..now[n - 1].end).await else { return Ok(None) };
            it.add(data, first.start, now);
            tick.at(first.start as f32 / size as f32).await?;
            if it.full() {
                return Ok(None);
            }
            rest = later;
        }
        it.parts.sort_by_key(|p| p.start);
        Ok(Some((it, movie)))
    }

    /// keeps some places of the file. `data` is what comes from `from` on.
    fn add(&mut self, data: S, from: u64, places: &[Range<u64>]) {
        let mut at = 0;
        for p in places {
            self.parts.push(Part { start: p.start, end: p.end, block: self.blocks.len(), at });
            at += (p.end - p.start) as usize;
        }
        let inside = |p: &Range<u64>| (p.start - from) as usize..(p.end - from) as usize;
        self.blocks.push(data.pick(&places.iter().map(inside).collect::<Vec<_>>()));
    }

    /// whether there is more sound than a tab could hold
    fn full(&self) -> bool {
        self.parts.iter().map(|p| p.end - p.start).sum::<u64>() > 1 << 30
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
            let Some((parts, movie)) = wait(Parts::of_video(&Tick::quiet(), whole.len() as u64, get)).unwrap() else { continue };
            videos += 1;
            let sound = |data: Box<dyn MediaSource>, movie: Option<Movie>| {
                let (t, movie, _) = wait(decode::open(&Tick::quiet(), data, movie, name)).unwrap();
                let (samples, movie) = (t.render(0..t.len()), movie.unwrap());
                (samples, movie.played(), movie.moov)
            };
            assert!(sound(Box::new(parts), Some(movie)) == sound(Box::new(io::Cursor::new(whole.clone())), None), "{name}");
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
