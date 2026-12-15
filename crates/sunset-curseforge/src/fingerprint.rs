// SPDX-License-Identifier: GPL-2.0-or-later
//! How CurseForge tells files apart: MurmurHash2 (32 bits, seed 1) of a file
//! with its tabs, line feeds, carriage returns and spaces left out.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};

const M: u32 = 0x5bd1_e995;
const SEED: u32 = 1;

fn counts(byte: u8) -> bool {
    !matches!(byte, b'\t' | b'\n' | b'\r' | b' ')
}

/// A file's fingerprint, from where `file` is to its end. It's read twice:
/// the hash starts from how many bytes it has.
pub fn fingerprint<R: Read + Seek>(mut file: R) -> io::Result<u32> {
    let start = file.stream_position()?;
    let mut len: u32 = 0;
    each_chunk(&mut file, |chunk| {
        // CurseForge's count is 32 bits, so a file of 4 GiB or more wraps.
        let n = chunk.iter().filter(|b| counts(**b)).count();
        len = len.wrapping_add(n as u32);
    })?;
    file.seek(SeekFrom::Start(start))?;
    let mut hash = Murmur2::new(len);
    each_chunk(&mut file, |chunk| {
        chunk.iter().filter(|b| counts(**b)).for_each(|b| hash.push(*b))
    })?;
    Ok(hash.finish())
}

fn each_chunk(file: &mut impl Read, mut each: impl FnMut(&[u8])) -> io::Result<()> {
    let mut buf = vec![0; 64 << 10];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => each(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// MurmurHash2, a byte at a time.
struct Murmur2 {
    hash: u32,
    /// The bytes since the last whole word, the first lowest.
    word: u32,
    filled: u32,
}

impl Murmur2 {
    fn new(len: u32) -> Self {
        Self { hash: SEED ^ len, word: 0, filled: 0 }
    }

    fn push(&mut self, byte: u8) {
        self.word |= u32::from(byte) << (8 * self.filled);
        self.filled += 1;
        if self.filled == 4 {
            let mut k = self.word.wrapping_mul(M);
            k ^= k >> 24;
            k = k.wrapping_mul(M);
            self.hash = self.hash.wrapping_mul(M) ^ k;
            (self.word, self.filled) = (0, 0);
        }
    }

    fn finish(self) -> u32 {
        let mut h = self.hash;
        if self.filled > 0 {
            h = (h ^ self.word).wrapping_mul(M);
        }
        h ^= h >> 13;
        h = h.wrapping_mul(M);
        h ^ (h >> 15)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn of(text: &str) -> u32 {
        fingerprint(Cursor::new(text)).unwrap()
    }

    /// Worked out with another implementation, which gives Fabric API
    /// 0.169.4+26.4.1's jar the fingerprint CurseForge lists for it.
    #[test]
    fn as_curseforge_works_it_out() {
        for (text, fingerprint) in [
            ("", 1_540_447_798),
            ("a", 626_045_324),
            ("ab", 1_692_487_918),
            ("abc", 1_621_425_345),
            ("abcd", 3_376_380_438),
            ("hello world", 2_824_650_221),
            ("Sunset Launcher", 688_893_398),
        ] {
            assert_eq!(of(text), fingerprint, "{text:?}");
        }
    }

    #[test]
    fn whitespace_doesnt_count() {
        assert_eq!(of("hello\tworld\n"), of("helloworld"));
        assert_eq!(of(" \r\n\t"), of(""));
        assert_ne!(of("hello\x0bworld"), of("helloworld"));
    }

    #[test]
    fn from_where_the_file_is() {
        let mut file = Cursor::new("xyzabc");
        file.set_position(3);
        assert_eq!(fingerprint(file).unwrap(), of("abc"));
    }

    #[test]
    fn across_chunks() {
        let long: String = (0..200_003).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        assert_eq!(of(&long), 3_322_756_039);
        let spaced: String = long.chars().flat_map(|c| [c, ' ']).collect();
        assert_eq!(of(&spaced), 3_322_756_039);
    }
}
