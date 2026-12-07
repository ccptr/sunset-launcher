// SPDX-License-Identifier: GPL-2.0-or-later
//! Following a job: showing its steps and progress on stderr, what the game
//! prints on stdout, and answering its questions from flags or the terminal.

use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver};

use sunset_core::{
    Event, EventKind, JobHandle, OptionalFile, Panicked, Question, Step, WhenToUpdate,
};
use sunset_instance::{NotBackedUp, World};

use crate::args::{Backups, Optional};
use crate::choose::{self, Choice};
use crate::print;

/// How questions are answered when the terminal isn't asked.
pub struct Answers<'a> {
    pub backups: &'a Backups,
    pub update: Option<WhenToUpdate>,
    pub optional: Option<Optional>,
    /// Leave out what the game prints.
    pub quiet: bool,
}

impl Default for Answers<'_> {
    fn default() -> Self {
        static BACKUPS: Backups =
            Backups { skip: Vec::new(), skip_backups: false, even_without_backups: false };
        Self { backups: &BACKUPS, update: None, optional: None, quiet: true }
    }
}

/// Events, to be followed on this thread.
pub fn events() -> (impl Fn(Event) + Send + Sync + 'static, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    // After `Finished` nobody listens.
    (move |event| drop(tx.send(event)), rx)
}

/// Until the job has finished.
pub fn follow<T>(
    job: JobHandle<T>,
    events: Receiver<Event>,
    answers: &Answers,
) -> Result<T, Panicked> {
    let mut screen = Screen::new();
    for event in events {
        match event.kind {
            EventKind::Finished => break,
            EventKind::Waiting => screen.say("Waiting for another job on this instance to finish…"),
            EventKind::Started => {}
            EventKind::Step(step) => screen.step(step),
            EventKind::Progress { done, of } => screen.progress(done, of),
            EventKind::Question(question) => ask(&mut screen, question, answers),
            EventKind::UnreadablePack(u) => screen.say(&format!(
                "Version {} of the pack {} can't be read, so it isn't installed: {}.",
                u.version, u.pack, u.why
            )),
            EventKind::Expired { name } => screen.say(&format!(
                "{name}'s sign-in has expired. Open Prism Launcher to renew it; this waits until then."
            )),
            EventKind::Running { log, .. } => {
                screen.say(&format!("Minecraft is running. Its log: {}", log.display()));
            }
            EventKind::Line(line) if !answers.quiet => screen.line(&line.text()),
            EventKind::Line(_) => {}
            EventKind::Exited(status) => screen.say(&match status.success() {
                true => "Minecraft has ended.".to_owned(),
                false => format!("Minecraft has ended: {status}."),
            }),
        }
    }
    screen.clear();
    job.wait()
}

/// stderr, with a progress line that is rewritten if it's a terminal.
struct Screen {
    terminal: bool,
    step: Option<Step>,
    /// Those said already. Each is said once, though updates resolve twice, and
    /// launches download more than once.
    said: Vec<Step>,
    /// A progress line is showing.
    showing: bool,
}

impl Screen {
    fn new() -> Self {
        Self { terminal: io::stderr().is_terminal(), step: None, said: Vec::new(), showing: false }
    }

    fn clear(&mut self) {
        if self.showing {
            eprint!("\r\x1b[K");
            self.showing = false;
        }
    }

    fn say(&mut self, text: &str) {
        self.clear();
        eprintln!("{text}");
    }

    fn line(&mut self, text: &str) {
        self.clear();
        println!("{text}");
    }

    fn step(&mut self, step: Step) {
        self.step = Some(step);
        if !self.said.contains(&step) {
            self.said.push(step);
            self.say(&format!("{}…", step_name(step)));
        }
    }

    fn progress(&mut self, done: usize, of: usize) {
        if !self.terminal {
            return;
        }
        let step = self.step.map(step_name).unwrap_or("Working");
        eprint!("\r\x1b[K{step}: {done} of {of}");
        let _ = io::stderr().flush();
        self.showing = true;
    }
}

fn step_name(step: Step) -> &'static str {
    match step {
        Step::SigningIn => "Signing in",
        Step::Importing => "Taking in the jars put in mods/",
        Step::Fetching => "Asking the platforms",
        Step::Resolving => "Working out what to install",
        Step::Downloading => "Downloading",
        Step::BackingUp => "Backing up worlds",
        Step::Committing => "Installing",
        Step::Assembling => "Putting mods and packs in place",
        Step::Preparing => "Checking the game's files and Java",
    }
}

/// Answered at once, or left unanswered, which stops the job and changes
/// nothing.
fn ask(screen: &mut Screen, question: Question, answers: &Answers) {
    match question {
        Question::BackUp(ask) => {
            let skip = skipped(ask.about(), answers.backups);
            let backed_up = ask.about().len() - skip.len();
            screen.say(&format!(
                "The game version changes, so {} first.",
                match (backed_up, skip.len()) {
                    (0, _) => "no world is backed up, as asked".to_owned(),
                    (n, 0) => format!("{} backed up", print::count(n, "world is", "worlds are")),
                    (n, s) => format!(
                        "{} backed up, and {} not, as asked",
                        print::count(n, "world is", "worlds are"),
                        s
                    ),
                }
            ));
            ask.answer(skip);
        }
        Question::NotBackedUp(ask) => {
            screen.say(&not_backed_up(ask.about()));
            if answers.backups.even_without_backups {
                screen.say("The game version changes anyway, as --even-without-backups says.");
                ask.answer(true);
            } else if let Some(yes) = prompt(screen, "Change the game version anyway? [y/N] ") {
                ask.answer(yes.eq_ignore_ascii_case("y") || yes.eq_ignore_ascii_case("yes"));
            } else {
                screen.say("--even-without-backups changes it anyway.");
            }
        }
        Question::Optional(ask) => {
            if let Some(off) = optional(screen, ask.about(), answers.optional) {
                ask.answer(off);
            }
        }
        Question::Update(ask) => {
            screen.say(&format!("There is an update:\n{}", print::change(ask.about())));
            if let Some(when) = answers.update {
                ask.answer(when);
            } else if let Some(when) = prompt_when(screen) {
                ask.answer(when);
            } else {
                screen.say("--update before, after or skip says when to make it.");
            }
        }
    }
}

/// The ids of the optional files to turn off, chosen by `--optional`, in a
/// list, or all installed if there is nobody to ask. `None` if the list was
/// stopped.
fn optional(
    screen: &mut Screen,
    files: &[OptionalFile],
    flag: Option<Optional>,
) -> Option<Vec<String>> {
    let all = || files.iter().map(|f| f.id.clone()).collect();
    let names = || {
        let names: Vec<String> = files.iter().map(path).collect();
        names.join(", ")
    };
    let files_are = if files.len() == 1 { "file is" } else { "files are" };
    match flag {
        Some(Optional::All) => {
            screen.say(&format!("The pack's optional {files_are} installed: {}.", names()));
            return Some(Vec::new());
        }
        Some(Optional::None) => {
            screen.say(&format!("The pack's optional {files_are} left out: {}.", names()));
            return Some(all());
        }
        None => {}
    }
    if !choose::can_ask() {
        screen.say(&format!(
            "The pack's optional {files_are} installed: {}. --optional none leaves them out.",
            names()
        ));
        return Some(Vec::new());
    }
    screen.clear();
    let title = format!(
        "The pack has {} that can be left out. Those ticked are installed:",
        print::count(files.len(), "file", "files")
    );
    let choices = files.iter().map(|f| Choice { label: path(f), on: f.on }).collect();
    match choose::choose(&title, choices) {
        Ok(Some(on)) => {
            let off: Vec<String> =
                files.iter().zip(&on).filter(|(_, on)| !**on).map(|(f, _)| f.id.clone()).collect();
            screen.say(&format!("{} of {} ticked.", files.len() - off.len(), files.len()));
            Some(off)
        }
        Ok(None) => None,
        Err(error) => {
            screen.say(&format!("The list can't be shown ({error}), so nothing changes."));
            None
        }
    }
}

/// Where it goes in the game folder.
fn path(file: &OptionalFile) -> String {
    match file.is_mod {
        true => format!("mods/{}", file.name),
        false => file.name.clone(),
    }
}

/// Those whose backups the flags skip.
fn skipped(worlds: &[World], backups: &Backups) -> Vec<OsString> {
    let skip = |world: &&World| backups.skip_backups || backups.skip.contains(&world.name);
    worlds.iter().filter(skip).map(|world| world.name.clone()).collect()
}

fn not_backed_up(worlds: &[NotBackedUp]) -> String {
    let mut text = format!(
        "The game version changes, and {} be backed up:",
        print::count(worlds.len(), "world can't", "worlds can't")
    );
    for world in worlds {
        text.push_str(&format!("\n  {}: {}", world.world.display(), world.why));
    }
    text
}

fn prompt_when(screen: &mut Screen) -> Option<WhenToUpdate> {
    let question = "Update [b]efore playing, [a]fter, or [s]kip it this time? ";
    loop {
        let answer = prompt(screen, question)?;
        match answer.to_ascii_lowercase().as_str() {
            "b" | "before" => return Some(WhenToUpdate::Before),
            "a" | "after" => return Some(WhenToUpdate::After),
            "s" | "skip" => return Some(WhenToUpdate::Skip),
            _ => {}
        }
    }
}

/// `None` if there is nobody to ask.
fn prompt(screen: &mut Screen, question: &str) -> Option<String> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return None;
    }
    screen.clear();
    eprint!("{question}");
    let _ = io::stderr().flush();
    let mut answer = String::new();
    match io::stdin().lock().read_line(&mut answer) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(answer.trim().to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(name: &str) -> World {
        World { name: name.into(), folder: name.into(), data_version: None }
    }

    #[test]
    fn only_backups_the_flags_name_are_skipped() {
        let worlds = [world("a"), world("b")];
        let none = Backups::default();
        assert!(skipped(&worlds, &none).is_empty());
        let one = Backups { skip: vec!["b".into(), "c".into()], ..Backups::default() };
        assert_eq!(skipped(&worlds, &one), ["b"]);
        let all = Backups { skip_backups: true, ..Backups::default() };
        assert_eq!(skipped(&worlds, &all), ["a", "b"]);
    }
}
