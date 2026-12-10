// SPDX-License-Identifier: GPL-2.0-or-later
//! Reading one value from a Java properties file, such as a server's
//! `server.properties`, the way `java.util.Properties` reads it.

/// The value of `key`: the last one, as later lines replace earlier ones.
pub fn get(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in lines(text) {
        let (k, v) = split(&line);
        if k == key {
            found = Some(v);
        }
    }
    found
}

/// Server files are read as UTF-8, or as Latin-1 if they aren't that.
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0c')
}

/// Logical lines, with comments and blank lines left out. A line ending in an
/// odd number of backslashes goes on in the next, whose leading blanks don't
/// count. Escapes stay, as they matter when the key is split from the value.
fn lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current: Option<String> = None;
    // `\r\n` is one end of a line, not two.
    for natural in text.split("\r\n").flat_map(|l| l.split(['\n', '\r'])) {
        let natural = natural.trim_start_matches(is_blank);
        let line = match current.take() {
            Some(mut line) => {
                line.push_str(natural);
                line
            }
            None if natural.is_empty() || natural.starts_with(['#', '!']) => continue,
            None => natural.to_owned(),
        };
        let backslashes = line.chars().rev().take_while(|&c| c == '\\').count();
        match backslashes % 2 {
            1 => current = Some(line[..line.len() - 1].to_owned()),
            _ => lines.push(line),
        }
    }
    lines.extend(current);
    lines
}

/// A line's key and value, unescaped. The key ends at the first `=`, `:` or
/// blank that isn't escaped, and blanks and one `=` or `:` after it don't count.
fn split(line: &str) -> (String, String) {
    let mut chars = line.chars().peekable();
    let mut key = String::new();
    let mut ended_by_blank = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => unescape(&mut chars, &mut key),
            '=' | ':' => break,
            c if is_blank(c) => {
                ended_by_blank = true;
                break;
            }
            c => key.push(c),
        }
    }
    if ended_by_blank {
        while chars.next_if(|&c| is_blank(c)).is_some() {}
        chars.next_if(|&c| c == '=' || c == ':');
    }
    while chars.next_if(|&c| is_blank(c)).is_some() {}
    let mut value = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => unescape(&mut chars, &mut value),
            c => value.push(c),
        }
    }
    (key, value)
}

fn unescape(chars: &mut std::iter::Peekable<std::str::Chars>, to: &mut String) {
    match chars.next() {
        Some('t') => to.push('\t'),
        Some('n') => to.push('\n'),
        Some('r') => to.push('\r'),
        Some('f') => to.push('\x0c'),
        Some('u') => {
            let hex: String = chars.by_ref().take(4).collect();
            // Java refuses the file; a lone half of a pair can't be a char.
            let c = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
            to.push(c.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        Some(c) => to.push(c),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_like_java() {
        let text = "#Minecraft server properties\n\
                    ! also a comment\n\
                    motd=A Minecraft Server\n\
                    level-name=world\n\
                    \tlevel-name = My World \n\
                    level-seed\n\
                    a\\=b:c\n\
                    spaced   :  x\n\
                    long=one, \\\n    two\r\n\
                    slash=ends\\\\\n\
                    escaped=\\u00e9t\\u00E9\\n\\q\n\
                    #level-name=commented\n";
        assert_eq!(get(text, "level-name").as_deref(), Some("My World "));
        assert_eq!(get(text, "motd").as_deref(), Some("A Minecraft Server"));
        assert_eq!(get(text, "level-seed").as_deref(), Some(""));
        assert_eq!(get(text, "a=b").as_deref(), Some("c"));
        assert_eq!(get(text, "spaced").as_deref(), Some("x"));
        assert_eq!(get(text, "long").as_deref(), Some("one, two"));
        assert_eq!(get(text, "slash").as_deref(), Some("ends\\"));
        assert_eq!(get(text, "escaped").as_deref(), Some("été\nq"));
        assert_eq!(get(text, "missing"), None);
        assert_eq!(get("level-name=a\\", "level-name").as_deref(), Some("a"));
    }

    #[test]
    fn latin_1_when_not_utf_8() {
        assert_eq!(decode(b"level-name=\xe9t\xe9"), "level-name=été");
        assert_eq!(decode("level-name=été".as_bytes()), "level-name=été");
    }
}
