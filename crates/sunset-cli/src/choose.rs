// SPDX-License-Identifier: GPL-2.0-or-later
//! A list to tick things in, on stderr: arrows move, space ticks, `a` ticks all
//! or none, enter is done and escape stops.

use std::io::{self, IsTerminal, Write};

use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::{execute, queue};

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub on: bool,
}

/// Whether there is somebody to ask: both stdin and stderr are a terminal.
pub fn can_ask() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Which are ticked once the user is done, in the same order. `None` if they
/// stopped. The list is cleared afterwards; `title` stays.
pub fn choose(title: &str, choices: Vec<Choice>) -> io::Result<Option<Vec<bool>>> {
    let mut list = List::new(choices);
    let mut err = io::stderr();
    writeln!(err, "{title}")?;
    let raw = Raw::start()?;
    let mut drawn = 0;
    let done = loop {
        let (width, height) = terminal::size().unwrap_or((80, 24));
        list.fit(rows(height));
        let lines = list.lines(rows(height), usize::from(width));
        drawn = draw(&mut err, drawn, &lines)?;
        // Anything else, such as a new size, draws it again.
        if let Event::Key(key) = event::read()?
            && let Some(done) = list.press(to_key(key))
        {
            break done;
        }
    };
    draw(&mut err, drawn, &[])?;
    drop(raw);
    Ok(done.then(|| list.choices.into_iter().map(|c| c.on).collect()))
}

/// How many of the list's lines fit, leaving room for the title, the help line
/// and a line to spare.
fn rows(height: u16) -> usize {
    usize::from(height).saturating_sub(3).max(1)
}

/// Raw mode, without a cursor, until dropped.
struct Raw;

impl Raw {
    fn start() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let raw = Self;
        execute!(io::stderr(), Hide)?;
        Ok(raw)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = execute!(io::stderr(), Show);
        let _ = terminal::disable_raw_mode();
    }
}

/// Puts `lines` where the `drawn` lines before them were. The cursor stays at
/// the end of the last one. How many lines there are now.
fn draw(err: &mut impl Write, drawn: usize, lines: &[String]) -> io::Result<usize> {
    queue!(err, MoveToColumn(0))?;
    if drawn > 1 {
        queue!(err, MoveUp(u16::try_from(drawn - 1).unwrap_or(u16::MAX)))?;
    }
    queue!(err, Clear(ClearType::FromCursorDown))?;
    // Raw mode doesn't go back to the start of a line on its own.
    write!(err, "{}", lines.join("\r\n"))?;
    err.flush()?;
    Ok(lines.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    Tick,
    All,
    Done,
    Stop,
    Other,
}

fn to_key(key: KeyEvent) -> Key {
    // Windows also says when a key is let go.
    if key.kind == KeyEventKind::Release {
        return Key::Other;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('c' | 'd') if ctrl => Key::Stop,
        _ if ctrl => Key::Other,
        KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => Key::Up,
        KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => Key::Down,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home | KeyCode::Char('g') => Key::First,
        KeyCode::End | KeyCode::Char('G') => Key::Last,
        KeyCode::Char(' ' | 'x') => Key::Tick,
        KeyCode::Char('a') => Key::All,
        KeyCode::Enter => Key::Done,
        KeyCode::Esc | KeyCode::Char('q') => Key::Stop,
        _ => Key::Other,
    }
}

/// The list's state, apart from the terminal.
#[derive(Debug)]
struct List {
    choices: Vec<Choice>,
    /// The one the cursor is on.
    at: usize,
    /// The first one shown.
    top: usize,
    /// How many are shown.
    rows: usize,
}

impl List {
    fn new(choices: Vec<Choice>) -> Self {
        Self { choices, at: 0, top: 0, rows: 1 }
    }

    /// Shows `rows` at most, with the cursor among them.
    fn fit(&mut self, rows: usize) {
        self.rows = rows.min(self.choices.len()).max(1);
        if self.at < self.top {
            self.top = self.at;
        } else if self.at >= self.top + self.rows {
            self.top = self.at + 1 - self.rows;
        }
        self.top = self.top.min(self.choices.len().saturating_sub(self.rows));
    }

    /// `Some(true)` when done, `Some(false)` when stopped.
    fn press(&mut self, key: Key) -> Option<bool> {
        let last = self.choices.len().saturating_sub(1);
        match key {
            Key::Up => self.at = self.at.saturating_sub(1),
            Key::Down => self.at = (self.at + 1).min(last),
            Key::PageUp => self.at = self.at.saturating_sub(self.rows),
            Key::PageDown => self.at = (self.at + self.rows).min(last),
            Key::First => self.at = 0,
            Key::Last => self.at = last,
            Key::Tick => {
                if let Some(choice) = self.choices.get_mut(self.at) {
                    choice.on = !choice.on;
                }
            }
            Key::All => {
                let on = !self.choices.iter().all(|c| c.on);
                self.choices.iter_mut().for_each(|c| c.on = on);
            }
            Key::Done => return Some(true),
            Key::Stop => return Some(false),
            Key::Other => {}
        }
        self.fit(self.rows);
        None
    }

    /// What is shown: the rows, then help. None is wider than `width`, so that
    /// none wraps.
    fn lines(&self, rows: usize, width: usize) -> Vec<String> {
        let shown = self.choices.iter().enumerate().skip(self.top).take(rows);
        let mut lines: Vec<String> = shown
            .map(|(i, choice)| {
                let cursor = if i == self.at { '❯' } else { ' ' };
                let tick = if choice.on { '✔' } else { ' ' };
                format!("{cursor} [{tick}] {}", choice.label)
            })
            .collect();
        let on = self.choices.iter().filter(|c| c.on).count();
        let mut help = format!("{on} of {} ticked", self.choices.len());
        if self.choices.len() > rows {
            let (from, to) = (self.top + 1, (self.top + rows).min(self.choices.len()));
            help.push_str(&format!(", {from}–{to} shown"));
        }
        help.push_str(" · ↑↓ move · space ticks · a all or none · enter done · esc stops");
        lines.push(help);
        lines.into_iter().map(|line| cut(line, width.saturating_sub(1).max(1))).collect()
    }
}

/// At most `width` characters, ending in `…` if cut.
fn cut(line: String, width: usize) -> String {
    if line.chars().count() <= width {
        return line;
    }
    let mut cut: String = line.chars().take(width - 1).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(on: &[bool]) -> List {
        let choices = on.iter().enumerate();
        let choices = choices.map(|(i, &on)| Choice { label: format!("file {i}"), on });
        List::new(choices.collect())
    }

    fn ticked(list: &List) -> Vec<bool> {
        list.choices.iter().map(|c| c.on).collect()
    }

    #[test]
    fn space_ticks_the_one_under_the_cursor() {
        let mut l = list(&[true, true, true]);
        l.fit(10);
        assert_eq!(l.press(Key::Down), None);
        l.press(Key::Tick);
        assert_eq!(ticked(&l), [true, false, true]);
        l.press(Key::Tick);
        assert_eq!(ticked(&l), [true, true, true]);
    }

    #[test]
    fn a_ticks_all_unless_all_are_ticked() {
        let mut l = list(&[true, false]);
        l.press(Key::All);
        assert_eq!(ticked(&l), [true, true]);
        l.press(Key::All);
        assert_eq!(ticked(&l), [false, false]);
    }

    #[test]
    fn the_cursor_stays_in_the_list() {
        let mut l = list(&[true, true]);
        l.press(Key::Up);
        assert_eq!(l.at, 0);
        l.press(Key::Last);
        l.press(Key::Down);
        assert_eq!(l.at, 1);
        l.press(Key::PageUp);
        assert_eq!(l.at, 0);
    }

    #[test]
    fn a_long_list_scrolls_with_the_cursor() {
        let mut l = list(&[true; 10]);
        l.fit(3);
        for _ in 0..4 {
            l.press(Key::Down);
        }
        assert_eq!((l.at, l.top), (4, 2));
        let lines = l.lines(3, 200);
        assert_eq!(lines[0], "  [✔] file 2");
        assert_eq!(lines[2], "❯ [✔] file 4");
        assert!(lines[3].starts_with("10 of 10 ticked, 3–5 shown"));
        l.press(Key::First);
        assert_eq!(l.top, 0);
        // A taller terminal shows the end of the list whole.
        l.press(Key::Last);
        l.fit(5);
        assert_eq!(l.top, 5);
    }

    #[test]
    fn enter_is_done_and_escape_stops() {
        let mut l = list(&[true]);
        assert_eq!(l.press(Key::Done), Some(true));
        assert_eq!(l.press(Key::Stop), Some(false));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(to_key(ctrl_c), Key::Stop);
        let released =
            KeyEvent::new_with_kind(KeyCode::Char(' '), KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(to_key(released), Key::Other);
    }

    /// `cargo test -p sunset-cli -- --ignored --nocapture tried_in_a_terminal`
    #[test]
    #[ignore = "needs somebody at a terminal"]
    fn tried_in_a_terminal() {
        let choices = (1..=30).map(|i| Choice { label: format!("mods/file-{i}.jar"), on: i != 2 });
        let chosen = choose("Tick some:", choices.collect()).unwrap();
        let ticked = chosen.map(|on| on.iter().filter(|on| **on).count());
        eprintln!("ticked: {ticked:?}");
    }

    #[test]
    fn lines_are_cut_to_the_terminal() {
        let l = list(&[false]);
        let lines = l.lines(5, 10);
        assert_eq!(lines[0], "❯ [ ] fi…");
        assert!(lines.iter().all(|line| line.chars().count() <= 9));
    }
}
