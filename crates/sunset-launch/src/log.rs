// SPDX-License-Identifier: GPL-2.0-or-later
//! What the game prints: hiding the token in it, and reading log4j's XML.

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use jiff::tz::Offset;

use crate::Token;

/// Shorter ones, such as the placeholder's, would be found where they aren't.
const SHORTEST_SECRET: usize = 16;
/// What isn't complete by then is written as it is.
const LONGEST: usize = 1 << 20;

const EVENT: &str = "<log4j:Event ";
const EVENT_END: &str = "</log4j:Event>";

/// Something the game printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Event(LogEvent),
    /// Not from its log: from Java itself, or a library.
    Plain(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    pub time: Timestamp,
    pub level: String,
    pub thread: String,
    pub logger: String,
    pub message: String,
    /// A stack trace.
    pub throwable: Option<String>,
}

impl Line {
    /// As it is in the launcher's log. Times are in UTC.
    pub fn text(&self) -> String {
        match self {
            Self::Plain(text) => text.clone(),
            Self::Event(e) => {
                let time = Offset::UTC.to_datetime(e.time).strftime("%H:%M:%S");
                let throwable = e.throwable.as_ref().map(|t| format!("\n{}", t.trim_end()));
                let LogEvent { level, thread, logger, message, .. } = e;
                let throwable = throwable.unwrap_or_default();
                format!("[{time}] [{thread}/{level}] [{logger}]: {message}{throwable}")
            }
        }
    }
}

type OnLine = Box<dyn FnMut(&Line) + Send>;

/// Where both of the game's outputs end up.
pub(crate) struct Log<W> {
    to: Arc<Mutex<(W, OnLine)>>,
}

impl<W> Clone for Log<W> {
    fn clone(&self) -> Self {
        Self { to: self.to.clone() }
    }
}

impl<W: Write> Log<W> {
    pub fn new(to: W, on_line: OnLine) -> Self {
        Self { to: Arc::new(Mutex::new((to, on_line))) }
    }

    /// A log that can't be written doesn't stop the game.
    fn line(&self, line: &Line) {
        let mut to = self.to.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(to.0, "{}", line.text()).and_then(|()| to.0.flush());
        (to.1)(line);
    }

    /// Reads until there is no more, so that the game is never kept waiting.
    pub fn copy(&self, mut from: impl Read, token: &Token) {
        let mut redactor = Redactor::new(token);
        let mut lines = Lines::default();
        let mut buffer = vec![0; 16 << 10];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => lines.add(&redactor.add(&buffer[..n]), |line| self.line(&line)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        lines.add(&redactor.finish(), |line| self.line(&line));
        lines.finish(|line| self.line(&line));
    }
}

/// Replaces the token in bytes that come in pieces.
struct Redactor {
    secret: Vec<u8>,
    /// What may be the start of one.
    held: Vec<u8>,
}

impl Redactor {
    fn new(token: &Token) -> Self {
        Self { secret: token.reveal().as_bytes().to_vec(), held: Vec::new() }
    }

    fn add(&mut self, bytes: &[u8]) -> Vec<u8> {
        if self.secret.len() < SHORTEST_SECRET {
            return bytes.to_vec();
        }
        self.held.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(self.held.len());
        let mut rest = &self.held[..];
        while !rest.is_empty() {
            if rest.starts_with(&self.secret) {
                out.extend_from_slice(b"***");
                rest = &rest[self.secret.len()..];
            } else if self.secret.starts_with(rest) {
                break;
            } else {
                out.push(rest[0]);
                rest = &rest[1..];
            }
        }
        self.held = rest.to_vec();
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}

/// Splits what comes in into lines and log events.
#[derive(Default)]
struct Lines {
    held: Vec<u8>,
    /// How much of what is held has been searched.
    searched: usize,
}

impl Lines {
    fn add(&mut self, bytes: &[u8], mut on_line: impl FnMut(Line)) {
        self.held.extend_from_slice(bytes);
        while let Some((line, length)) = self.next() {
            self.held.drain(..length);
            self.searched = 0;
            // Between events there are empty lines.
            if line != Line::Plain(String::new()) {
                on_line(line);
            }
        }
    }

    fn finish(&mut self, mut on_line: impl FnMut(Line)) {
        for line in text(&std::mem::take(&mut self.held)).lines() {
            on_line(Line::Plain(line.to_owned()));
        }
    }

    /// The first one that is complete, and how long it is.
    fn next(&mut self) -> Option<(Line, usize)> {
        let full = self.held.len() >= LONGEST;
        // Events are indented.
        if self.held.trim_ascii_start().starts_with(EVENT.as_bytes()) {
            if let Some(end) = self.find(EVENT_END.as_bytes()) {
                let length = end + EVENT_END.len();
                let event = text(&self.held[..length]);
                return Some((
                    parse(event.trim_start()).map_or(Line::Plain(event), Line::Event),
                    length,
                ));
            }
            if !full {
                return None;
            }
        } else if let Some(end) = self.find(b"\n") {
            return Some((Line::Plain(text(&self.held[..end])), end + 1));
        }
        full.then(|| (Line::Plain(text(&self.held)), self.held.len()))
    }

    fn find(&mut self, what: &[u8]) -> Option<usize> {
        let from = self.searched.saturating_sub(what.len());
        self.searched = self.held.len();
        let found = self.held[from..].windows(what.len()).position(|w| w == what);
        found.map(|at| from + at)
    }
}

fn text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_suffix('\r').unwrap_or(&text).to_owned()
}

/// What log4j's `LegacyXMLLayout` writes, and nothing else. `None` if it's
/// anything else, which is then shown as it is.
fn parse(event: &str) -> Option<LogEvent> {
    let inside = event.strip_prefix(EVENT)?.strip_suffix(EVENT_END)?;
    let (attributes, mut inside) = inside.split_once('>')?;
    let mut e = LogEvent {
        time: Timestamp::UNIX_EPOCH,
        level: String::new(),
        thread: String::new(),
        logger: String::new(),
        message: String::new(),
        throwable: None,
    };
    let mut rest = attributes.trim();
    let mut time = None;
    while !rest.is_empty() {
        let (name, after) = rest.split_once("=\"")?;
        let (value, after) = after.split_once('"')?;
        if !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let value = unescape(value)?;
        match name {
            "timestamp" => time = Timestamp::from_millisecond(value.parse().ok()?).ok(),
            "level" => e.level = value,
            "thread" => e.thread = value,
            "logger" => e.logger = value,
            _ => {}
        }
        rest = after.trim_start();
    }
    e.time = time?;
    let mut message = None;
    loop {
        inside = inside.trim_start();
        if inside.is_empty() {
            break;
        }
        let (name, after) = inside.strip_prefix('<')?.split_once('>')?;
        let (value, after) = contents(after)?;
        inside = after.strip_prefix("</")?.strip_prefix(name)?.strip_prefix('>')?;
        match name {
            "log4j:Message" => message = Some(value),
            "log4j:Throwable" => e.throwable = Some(value),
            _ => {}
        }
    }
    e.message = message?;
    Some(e)
}

/// Text and CDATA up to the next tag, which is what is left over.
fn contents(mut rest: &str) -> Option<(String, &str)> {
    let mut contents = String::new();
    loop {
        let (text, after) = rest.split_at(rest.find('<')?);
        contents.push_str(&unescape(text)?);
        let Some(data) = after.strip_prefix("<![CDATA[") else {
            return Some((contents, after));
        };
        let (data, after) = data.split_once("]]>")?;
        contents.push_str(data);
        rest = after;
    }
}

fn unescape(text: &str) -> Option<String> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        let (name, after) = after.split_once(';')?;
        plain.push_str(before);
        plain.push(match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(code.ok()?)?
            }
        });
        rest = after;
    }
    plain.push_str(rest);
    Some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "eyJhbGciOiJub25lIn0.c2VjcmV0";

    /// What ends up in the log, and the lines, when it comes in pieces this long.
    fn run(input: &[u8], size: usize, token: &str) -> (String, Vec<Line>) {
        struct Pieces<'a>(&'a [u8], usize);
        impl Read for Pieces<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let n = self.1.min(self.0.len()).min(buffer.len());
                buffer[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let lines: Arc<Mutex<Vec<Line>>> = Arc::default();
        let seen = lines.clone();
        let on_line = Box::new(move |line: &Line| seen.lock().unwrap().push(line.clone()));
        let log = Log::new(Vec::new(), on_line);
        log.copy(Pieces(input, size), &Token::new(token.into()));
        let written = String::from_utf8(log.to.lock().unwrap().0.clone()).unwrap();
        let lines = lines.lock().unwrap().clone();
        (written, lines)
    }

    /// The same, whatever the pieces are.
    #[track_caller]
    fn written(input: &str) -> String {
        let whole = run(input.as_bytes(), usize::MAX, TOKEN);
        for size in [1, 2, 3, 7, 16, 29] {
            assert_eq!(run(input.as_bytes(), size, TOKEN), whole, "{size}");
        }
        whole.0
    }

    /// Recorded, but for the user's name.
    const EVENT: &str = "  <log4j:Event logger=\"net.minecraft.client.Minecraft\" \
        timestamp=\"1764547200123\" level=\"INFO\" thread=\"Render thread\">\n    \
        <log4j:Message><![CDATA[Setting user: Alex]]></log4j:Message>\n  </log4j:Event>\n";

    #[test]
    fn events() {
        let expected = "[00:00:00] [Render thread/INFO] [net.minecraft.client.Minecraft]: \
                        Setting user: Alex\n";
        assert_eq!(written(EVENT), expected);
        assert_eq!(written(&EVENT.repeat(3)), expected.repeat(3));
        assert_eq!(written(&EVENT.replace('\n', "\r\n")), expected);
        assert_eq!(written(EVENT.trim_start()), expected);
        let (_, lines) = run(EVENT.as_bytes(), 5, TOKEN);
        let [Line::Event(event)] = &lines[..] else { panic!("{lines:?}") };
        assert_eq!(event.time.as_millisecond(), 1_764_547_200_123);
        assert_eq!((&*event.level, &event.throwable), ("INFO", &None));
    }

    #[test]
    fn stack_traces() {
        let throwable = "<log4j:Throwable><![CDATA[java.lang.Error: x\n\tat A.b(A.java:1)\n]]>\
                         </log4j:Throwable>\n</log4j:Event>";
        let text = written(&EVENT.replace("</log4j:Event>", throwable));
        assert!(text.ends_with("Setting user: Alex\njava.lang.Error: x\n\tat A.b(A.java:1)\n"));
    }

    #[test]
    fn what_is_escaped() {
        // How log4j writes a "]]>" in a message.
        let message = "a ]]>]]&gt;<![CDATA[ <b> &amp; c";
        let text = written(&EVENT.replace("Setting user: Alex", message));
        assert!(text.ends_with(": a ]]> <b> &amp; c\n"), "{text}");
        let text = written(&EVENT.replace("Alex", "[PROD]"));
        assert!(text.ends_with(": Setting user: [PROD]\n"), "{text}");
        let text = written(&EVENT.replace("Render thread", "&lt;&quot;&#65;&#x42;&amp;"));
        assert!(text.contains("[<\"AB&/INFO]"), "{text}");
    }

    #[test]
    fn plain_lines() {
        let text = format!("Picked up x\r\n\n{EVENT}Exception in thread\n\tat A\nno end");
        let written = written(&text);
        assert!(written.starts_with("Picked up x\n[00:00:00]"), "{written}");
        assert!(written.ends_with("Alex\nException in thread\n\tat A\nno end\n"), "{written}");
    }

    #[test]
    fn what_can_not_be_read_is_shown_as_it_is() {
        for (from, to) in [
            ("1764547200123", "now"),
            ("level=\"INFO\"", "level=INFO"),
            ("log4j:Message>", "log4j:Text>"),
            ("<![CDATA[", "&nbsp;<![CDATA["),
            ("</log4j:Message>", "<b></b></log4j:Message>"),
        ] {
            let event = EVENT.replace(from, to);
            assert_eq!(written(&event).trim_end(), event.trim_end(), "{to}");
        }
        let cut = &EVENT[..EVENT.len() - 10];
        assert_eq!(written(cut), cut.to_owned() + "\n");
        let (text, _) = run(b"\xff\n", 1, TOKEN);
        assert_eq!(text, "\u{fffd}\n");
    }

    #[test]
    fn an_event_that_never_ends() {
        let start = "<log4j:Event ".to_owned() + &"x".repeat(LONGEST) + "\nnext\n";
        let (text, lines) = run(start.as_bytes(), 16 << 10, TOKEN);
        assert!(lines.len() >= 2 && text.ends_with("next\n"));
        let kept = text.bytes().filter(|b| *b == b'x').count();
        assert_eq!(kept, LONGEST + 1, "and the one in \"next\"");
    }

    #[test]
    fn the_token_is_never_written() {
        for text in [
            format!("token:{TOKEN}:uuid\n"),
            format!("{TOKEN}{TOKEN}\n"),
            format!("eyJhbGeyJhbGciOi{TOKEN}\n"),
            EVENT.replace("Alex", TOKEN),
            format!("no end {TOKEN}"),
        ] {
            let written = written(&text);
            assert!(written.contains("***") && !written.contains("c2VjcmV0"), "{written}");
        }
        // Across where a line that is too long is cut.
        let long = "x".repeat(LONGEST - 10) + TOKEN + "\n";
        let (text, _) = run(long.as_bytes(), 4096, TOKEN);
        assert!(text.contains("***") && !text.contains("c2Vj"));
        // Only a part of it isn't it.
        assert_eq!(written("eyJhbGciOiJub25l\n"), "eyJhbGciOiJub25l\n");
    }

    #[test]
    fn a_placeholder_is_not_looked_for() {
        assert_eq!(run(b"10 of 100\n", 1, "0").0, "10 of 100\n");
        assert_eq!(run(b"x\n", 1, "").0, "x\n");
    }
}
