// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::file::error;
use crate::log::Log;
use crate::{GameCommand, LaunchError, Line, Token};

/// How long to wait for what the game printed last. A program it opened, such as
/// a browser, may keep its outputs open long after it ended.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// The game, running. It goes on when this is dropped.
#[derive(Debug)]
pub struct RunningGame {
    child: Child,
    /// Both readers send something once they have read everything.
    done: Receiver<()>,
    console: Option<Console>,
}

/// Where a server reads its commands from, as if they were typed into it.
/// Copies send to the same one.
#[derive(Clone)]
pub struct Console(Arc<Mutex<ChildStdin>>);

impl Console {
    /// Sends one command. What comes after a line break in it is a command of
    /// its own. An error once the server has ended.
    pub fn send(&self, command: &str) -> io::Result<()> {
        let mut input = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        writeln!(input, "{}", command.trim_end_matches(['\r', '\n']))?;
        input.flush()
    }
}

/// Copies of the same one are equal.
impl PartialEq for Console {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Console {}

impl fmt::Debug for Console {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Console")
    }
}

impl GameCommand {
    /// Starts the game. What it prints goes to the new file `log`, and to
    /// `on_line`, which runs on other threads. The token isn't in either. A
    /// server reads its commands from its [`Console`]; the game reads nothing.
    pub fn spawn(
        &self,
        log: &Path,
        on_line: impl FnMut(&Line) + Send + 'static,
    ) -> Result<RunningGame, LaunchError> {
        if let Some(folder) = log.parent() {
            fs::create_dir_all(folder).map_err(error(folder))?;
        }
        let file = File::create_new(log).map_err(error(log))?;
        let mut command = Command::new(&self.program);
        command
            .args(self.arguments())
            .current_dir(&self.game_dir)
            .stdin(if self.server { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::io::IsTerminal;
            use std::os::windows::process::CommandExt;
            // Or a console window opens for it. A server started from a terminal
            // shares it instead, so that Ctrl-C reaches the server, which then
            // saves its world and stops, as it does on other systems.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let terminal = io::stdin().is_terminal() || io::stderr().is_terminal();
            if !(self.server && terminal) {
                command.creation_flags(CREATE_NO_WINDOW);
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                // There's nothing in it. Closed first, or Windows may keep it.
                drop(file);
                let _ = fs::remove_file(log);
                return Err(error(&self.program)(e));
            }
        };
        let console = child.stdin.take().map(|input| Console(Arc::new(Mutex::new(input))));
        let log = Log::new(file, Box::new(on_line));
        let (tx, done) = mpsc::channel();
        let outputs: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|o| Box::new(o) as _),
            child.stderr.take().map(|o| Box::new(o) as _),
        ];
        for output in outputs.into_iter().flatten() {
            let (log, tx, token): (_, _, Token) = (log.clone(), tx.clone(), self.token.clone());
            thread::spawn(move || {
                log.copy(output, &token);
                let _ = tx.send(());
            });
        }
        Ok(RunningGame { child, done, console })
    }
}

impl RunningGame {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// A server's.
    pub fn console(&self) -> Option<Console> {
        self.console.clone()
    }

    /// Waits until it ends, and until what it printed has been written.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        let end = Instant::now() + LAST_WORDS;
        // An error once both have ended, or when it takes too long.
        while self.done.recv_timeout(end.saturating_duration_since(Instant::now())).is_ok() {}
        Ok(status)
    }

    /// How it ended, if it has.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Ends it at once. A world that is open loses what wasn't saved: a server
    /// can be sent `stop` instead.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
}
