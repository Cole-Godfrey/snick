//! title, artist, cover and so on, which a file should still have after it was saved again

use symphonia::core::meta::{Metadata, StandardTag as Std, StandardVisualKey, Tag};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Tags {
    /// with the names that flac and opus files use
    pub text: Vec<(&'static str, String)>,
    /// what kind of picture it is, and the picture
    pub cover: Option<(String, Vec<u8>)>,
}

/// the names above, and what they are called in mp3 and in m4a files
const NAMES: &[(&str, &str, &[u8; 4])] = &[
    ("TITLE", "TIT2", b"\xa9nam"),
    ("ARTIST", "TPE1", b"\xa9ART"),
    ("ALBUM", "TALB", b"\xa9alb"),
    ("ALBUMARTIST", "TPE2", b"aART"),
    ("TRACKNUMBER", "TRCK", b"trkn"),
    ("DISCNUMBER", "TPOS", b"disk"),
    ("DATE", "TYER", b"\xa9day"),
    ("GENRE", "TCON", b"\xa9gen"),
    ("COMPOSER", "TCOM", b"\xa9wrt"),
    ("COPYRIGHT", "TCOP", b"cprt"),
    ("COMMENT", "COMM", b"\xa9cmt"),
];

fn named(t: &Tag) -> Option<(&'static str, String)> {
    // itunes hides numbers about the old sound in comments that have a name of their own
    let hidden = t.raw.sub_fields.iter().flatten().any(|f| f.field == "SHORT_DESCRIPTION");
    let (name, text) = match t.std.as_ref()? {
        Std::TrackTitle(x) => ("TITLE", x.to_string()),
        Std::Artist(x) => ("ARTIST", x.to_string()),
        Std::Album(x) => ("ALBUM", x.to_string()),
        Std::AlbumArtist(x) => ("ALBUMARTIST", x.to_string()),
        Std::TrackNumber(n) => ("TRACKNUMBER", n.to_string()),
        Std::TrackTotal(n) => ("TRACKTOTAL", n.to_string()),
        Std::DiscNumber(n) => ("DISCNUMBER", n.to_string()),
        Std::DiscTotal(n) => ("DISCTOTAL", n.to_string()),
        Std::ReleaseDate(x) | Std::RecordingDate(x) => ("DATE", x.to_string()),
        Std::ReleaseYear(n) | Std::RecordingYear(n) => ("DATE", n.to_string()),
        Std::Genre(x) => ("GENRE", x.to_string()),
        Std::Composer(x) => ("COMPOSER", x.to_string()),
        Std::Copyright(x) => ("COPYRIGHT", x.to_string()),
        Std::Comment(x) | Std::Description(x) if !hidden => ("COMMENT", x.to_string()),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((name, text))
}

impl Tags {
    pub fn read(mut from: Metadata) -> Tags {
        let mut sets = vec![];
        while let Some(set) = from.current() {
            sets.push(set.clone());
            if from.pop().is_none() {
                break;
            }
        }
        // some files have more than one set. the first here wins, the others fill its gaps.
        sets.sort_by_key(|s| match s.info.short_name {
            "id3v2" => 0,
            // only has room for 30 letters
            "id3v1" => 2,
            _ => 1,
        });
        let mut all = Tags::default();
        for set in sets {
            let known: Vec<_> = all.text.iter().map(|t| t.0).collect();
            for (name, text) in set.media.tags.iter().filter_map(named) {
                let again = all.text.iter().any(|t| t.0 == name && (name == "DATE" || t.1 == text));
                if !known.contains(&name) && !again {
                    all.text.push((name, text));
                }
            }
            let mut pictures = set.media.visuals;
            let front = pictures.iter().position(|v| v.usage == Some(StandardVisualKey::FrontCover)).unwrap_or(0);
            // flac files have no room for more
            if all.cover.is_none() && pictures.get(front).is_some_and(|v| v.data.len() < 16_000_000) {
                let v = pictures.swap_remove(front);
                all.cover = v.media_type.map(|kind| (kind, v.data.into_vec()));
            }
        }
        all
    }

    /// what goes in front of an mp3
    pub fn id3(&self) -> Vec<u8> {
        let utf16 = |s: &str| -> Vec<u8> { std::iter::once(0xfeff).chain(s.encode_utf16()).flat_map(u16::to_le_bytes).collect() };
        let mut o = vec![];
        let mut add = |id: &str, body: &[u8]| {
            o.extend_from_slice(id.as_bytes());
            o.extend_from_slice(&(body.len() as u32).to_be_bytes());
            o.extend_from_slice(&[0, 0]);
            o.extend_from_slice(body);
        };
        for (name, id, _) in NAMES {
            let mut text = self.all(name);
            if let Some(what) = name.strip_suffix("NUMBER")
                && let total = self.all(&format!("{what}TOTAL"))
                && !total.is_empty()
            {
                text = format!("{text}/{total}");
            }
            match *id {
                _ if text.is_empty() => {}
                // the language, and an empty name
                "COMM" => add(id, &[b"\x01eng\xff\xfe\0\0", &utf16(&text)[..]].concat()),
                "TYER" => add(id, &[&[1], &utf16(text.get(..4).unwrap_or(&text))[..]].concat()),
                _ => add(id, &[&[1], &utf16(&text)[..]].concat()),
            }
        }
        if let Some((kind, picture)) = &self.cover {
            add("APIC", &[&[0], kind.as_bytes(), &[0, 3, 0], picture].concat());
        }
        if o.is_empty() {
            return o;
        }
        // seven bits per byte
        let size = [21, 14, 7, 0].map(|by| (o.len() >> by) as u8 & 127);
        [b"ID3\x03\0\0", &size[..], &o].concat()
    }

    /// all that a file says about one thing
    fn all(&self, name: &str) -> String {
        self.text.iter().filter(|t| t.0 == name).map(|t| t.1.as_str()).collect::<Vec<_>>().join("; ")
    }

    /// what m4a files have
    pub fn ilst(&self) -> Vec<u8> {
        let mut o = vec![];
        let mut add = |id: &[u8; 4], kind: u32, body: &[u8]| {
            o.extend_from_slice(&(body.len() as u32 + 24).to_be_bytes());
            o.extend_from_slice(id);
            o.extend_from_slice(&(body.len() as u32 + 16).to_be_bytes());
            o.extend_from_slice(b"data");
            o.extend_from_slice(&kind.to_be_bytes());
            o.extend_from_slice(&[0; 4]);
            o.extend_from_slice(body);
        };
        for (name, _, id) in NAMES {
            let text = self.all(name);
            if text.is_empty() {
                continue;
            }
            let Some(what) = name.strip_suffix("NUMBER") else {
                add(id, 1, text.as_bytes());
                continue;
            };
            let number = |text: String| text.split('/').next().and_then(|n| n.trim().parse::<u16>().ok()).unwrap_or(0).to_be_bytes();
            let (n, of) = (number(text), number(self.all(&format!("{what}TOTAL"))));
            add(id, 0, &[0, 0, n[0], n[1], of[0], of[1], 0, 0]);
        }
        if let Some((kind, picture)) = &self.cover {
            add(b"covr", if kind == "image/png" { 14 } else { 13 }, picture);
        }
        o
    }

    /// what flac and opus files have
    pub fn comments(&self) -> Vec<u8> {
        let mut o = b"\x05\0\0\0snick".to_vec();
        o.extend_from_slice(&(self.text.len() as u32).to_le_bytes());
        for (name, text) in &self.text {
            let one = format!("{name}={text}");
            o.extend_from_slice(&(one.len() as u32).to_le_bytes());
            o.extend_from_slice(one.as_bytes());
        }
        o
    }

    /// the cover for flac files
    pub fn picture(&self) -> Option<Vec<u8>> {
        let (kind, picture) = self.cover.as_ref()?;
        let size = |n: usize| (n as u32).to_be_bytes();
        // no words about it, and its size and colours can be found in the picture itself
        Some([&size(3), &size(kind.len()), kind.as_bytes(), &[0; 20], &size(picture.len()), picture].concat())
    }
}
