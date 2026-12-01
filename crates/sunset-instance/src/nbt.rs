// SPDX-License-Identifier: GPL-2.0-or-later
//! As much of NBT as it takes to find a world's data version. It's the user's
//! file, or something they downloaded, so nothing in it is trusted.

use std::io::{self, ErrorKind, Read};

use flate2::read::GzDecoder;

/// What a `level.dat` may be once decompressed. They are far smaller.
const MAX_SIZE: u64 = 64 << 20;
/// As in the game.
const MAX_DEPTH: u32 = 512;

const INT: u8 = 3;
const COMPOUND: u8 = 10;

/// What a `level.dat` says it was last saved with. `None` if it can't be read.
pub fn data_version(level_dat: impl Read) -> Option<i32> {
    let mut nbt = Nbt(io::BufReader::new(GzDecoder::new(level_dat).take(MAX_SIZE)));
    nbt.data_version().ok().flatten()
}

struct Nbt<R>(R);

impl<R: Read> Nbt<R> {
    fn data_version(&mut self) -> io::Result<Option<i32>> {
        if self.u8()? != COMPOUND {
            return Ok(None);
        }
        self.name()?;
        while let Some((tag, name)) = self.next()? {
            if tag == COMPOUND && name == b"Data" {
                return self.in_data();
            }
            self.skip(tag, 1)?;
        }
        Ok(None)
    }

    fn in_data(&mut self) -> io::Result<Option<i32>> {
        let mut is_world = false;
        while let Some((tag, name)) = self.next()? {
            match (tag, &*name) {
                (INT, b"DataVersion") => return self.i32().map(Some),
                // What the format was called before there were data versions.
                (INT, b"version") => is_world = true,
                _ => {}
            }
            self.skip(tag, 2)?;
        }
        // From before 1.9, so every game is newer.
        Ok(is_world.then_some(0))
    }

    /// The type and name of what is next in a compound, until its end.
    fn next(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        match self.u8()? {
            0 => Ok(None),
            tag => Ok(Some((tag, self.name()?))),
        }
    }

    fn skip(&mut self, tag: u8, depth: u32) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(ErrorKind::InvalidData.into());
        }
        if let Some(size) = size(tag) {
            return self.skip_bytes(size);
        }
        match tag {
            7 => self.skip_array(1),
            8 => self.name().map(drop),
            9 => {
                let tag = self.u8()?;
                let count = u64::try_from(self.i32()?).unwrap_or(0);
                match size(tag) {
                    Some(size) => self.skip_bytes(count * size),
                    // Each of them takes up some of what there may be.
                    None => (0..count).try_for_each(|_| self.skip(tag, depth + 1)),
                }
            }
            COMPOUND => {
                while let Some((tag, _)) = self.next()? {
                    self.skip(tag, depth + 1)?;
                }
                Ok(())
            }
            11 => self.skip_array(4),
            12 => self.skip_array(8),
            _ => Err(ErrorKind::InvalidData.into()),
        }
    }

    fn skip_array(&mut self, size: u64) -> io::Result<()> {
        let count = u64::try_from(self.i32()?).map_err(|_| ErrorKind::InvalidData)?;
        self.skip_bytes(count * size)
    }

    fn skip_bytes(&mut self, count: u64) -> io::Result<()> {
        match io::copy(&mut self.0.by_ref().take(count), &mut io::sink())? == count {
            true => Ok(()),
            false => Err(ErrorKind::UnexpectedEof.into()),
        }
    }

    fn name(&mut self) -> io::Result<Vec<u8>> {
        let mut name = vec![0; usize::from(u16::from_be_bytes(self.bytes()?))];
        self.0.read_exact(&mut name)?;
        Ok(name)
    }

    fn u8(&mut self) -> io::Result<u8> {
        self.bytes().map(u8::from_be_bytes)
    }

    fn i32(&mut self) -> io::Result<i32> {
        self.bytes().map(i32::from_be_bytes)
    }

    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.0.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

/// Of the types that are always the same size.
fn size(tag: u8) -> Option<u64> {
    match tag {
        0 => Some(0),
        1 => Some(1),
        2 => Some(2),
        INT | 5 => Some(4),
        4 | 6 => Some(8),
        _ => None,
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn tag(tag: u8, name: &str, value: &[u8]) -> Vec<u8> {
        let mut bytes = vec![tag];
        bytes.extend(u16::try_from(name.len()).unwrap().to_be_bytes());
        bytes.extend(name.as_bytes());
        bytes.extend(value);
        bytes
    }

    fn compound(name: &str, parts: &[Vec<u8>]) -> Vec<u8> {
        let mut value = parts.concat();
        value.push(0);
        tag(COMPOUND, name, &value)
    }

    fn int(name: &str, value: i32) -> Vec<u8> {
        tag(INT, name, &value.to_be_bytes())
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// A `level.dat` with everything a real one could have before its version.
    pub fn level_dat(version: i32) -> Vec<u8> {
        let list =
            |of: u8, count: i32, rest: &[u8]| [&[of][..], &count.to_be_bytes(), rest].concat();
        let array = |size: usize| [&2i32.to_be_bytes()[..], &vec![7; 2 * size]].concat();
        let before = [
            tag(1, "byte", &[1]),
            tag(2, "short", &[0; 2]),
            tag(4, "long", &[0; 8]),
            tag(5, "float", &[0; 4]),
            tag(6, "double", &[0; 8]),
            tag(7, "bytes", &array(1)),
            tag(8, "LevelName", b"\0\x03abc"),
            tag(9, "empty", &list(0, 0, &[])),
            tag(9, "longs", &list(4, 2, &[0; 16])),
            tag(9, "strings", &list(8, 2, b"\0\x01a\0\0")),
            tag(9, "lists", &list(9, 1, &list(1, 3, &[1, 2, 3]))),
            tag(9, "compounds", &list(COMPOUND, 2, &[int("a", 1), vec![0, 0]].concat())),
            tag(11, "ints", &array(4)),
            tag(12, "longs", &array(8)),
            // Not the one that counts.
            compound("Version", &[int("DataVersion", -5)]),
            int("version", 19133),
        ];
        let data = compound("Data", &[before.concat(), int("DataVersion", version)]);
        gzip(&compound("", &[compound("other", &[]), data]))
    }

    #[test]
    fn versions_are_found() {
        assert_eq!(data_version(&*level_dat(4671)), Some(4671));
    }

    #[test]
    fn worlds_from_before_data_versions_are_the_oldest() {
        let old = compound("", &[compound("Data", &[int("version", 19133)])]);
        assert_eq!(data_version(&*gzip(&old)), Some(0));
    }

    #[test]
    fn what_isnt_a_level_dat_has_none() {
        let no_world = compound("", &[compound("Data", &[int("x", 1)])]);
        for bytes in [&b""[..], b"\0", &[0; 100], &no_world, &compound("", &[]), &int("", 1)] {
            assert_eq!(data_version(&*gzip(bytes)), None);
            assert_eq!(data_version(bytes), None);
        }
    }

    #[test]
    fn half_a_level_dat_has_none() {
        let whole = level_dat(1);
        for len in 0..whole.len() / 2 {
            assert_eq!(data_version(&whole[..len]), None);
        }
    }

    #[test]
    fn nothing_makes_it_run_away() {
        let evil = |tag_: u8, value: &[u8]| {
            let data = [tag(tag_, "x", value), vec![0; 64]].concat();
            data_version(&*gzip(&compound("", &[compound("Data", &[data])])))
        };
        // Nothing, two billion times.
        evil(9, b"\0\x7f\xff\xff\xff");
        evil(9, b"\x0c\x7f\xff\xff\xff");
        assert_eq!(evil(12, b"\x7f\xff\xff\xff"), None);
        assert_eq!(evil(12, b"\xff\xff\xff\xff"), None);
        assert_eq!(evil(99, b""), None);
        // Lists in lists.
        assert_eq!(evil(9, &b"\x09\0\0\0\x01".repeat(1_000_000)), None);
        // A gigabyte of zeros.
        assert_eq!(evil(7, &[&(1i32 << 30).to_be_bytes()[..], &vec![0; 65 << 20]].concat()), None);
    }
}
