//! What the user types while a command runs: line by line, and a secret without showing it.
//!
//! One line is read at a time, on a thread of its own. A line that nobody waits for any more is kept for
//! the next question, so a sign-in can wait for the browser and for the keyboard at once.

use std::io::{self, BufRead as _, IsTerminal as _, Write as _};
use std::os::fd::AsFd;

use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};
use tokio::task::{JoinHandle, spawn_blocking};
use zeroize::Zeroizing;

/// The longest line read in one piece. A terminal gives no more than 4 KiB.
const LINE_MAX: u64 = 64 * 1024;

/// A line as it was typed, without spaces around it. It may be a secret: it is wiped when it is dropped.
pub(crate) type Line = Zeroizing<String>;

/// Standard input.
#[derive(Debug, Default)]
pub(crate) struct Input {
    reading: Option<JoinHandle<io::Result<Zeroizing<Vec<u8>>>>>,
    ended: bool,
}

/// Whether somebody can be asked.
pub(crate) fn is_there() -> bool {
    io::stdin().is_terminal()
}

/// Reads up to the end of a line; nothing at the end of the input.
fn read_line(input: impl io::BufRead) -> io::Result<Zeroizing<Vec<u8>>> {
    // Room for a whole line of a terminal: growing would leave parts of a secret behind.
    let mut line = Zeroizing::new(Vec::with_capacity(8 * 1024));
    input.take(LINE_MAX).read_until(b'\n', &mut line)?;
    Ok(line)
}

/// `line` as text without the spaces around it.
fn text(line: &[u8]) -> Line {
    let text = Zeroizing::new(String::from_utf8_lossy(line).into_owned());
    Zeroizing::new(text.trim().to_owned())
}

impl Input {
    /// The next line; `None` when the input has ended. When this is dropped half-way, the line being read
    /// is given the next time.
    pub(crate) async fn line(&mut self) -> io::Result<Option<Line>> {
        if self.ended {
            return Ok(None);
        }
        let reading = self
            .reading
            .get_or_insert_with(|| spawn_blocking(|| read_line(io::stdin().lock())));
        let read = reading.await;
        self.reading = None;
        let read = read.map_err(io::Error::other).and_then(|read| read);
        match read {
            Ok(line) if line.is_empty() => {
                self.ended = true;
                Ok(None)
            }
            Ok(line) => Ok(Some(text(&line))),
            Err(error) => {
                self.ended = true;
                Err(error)
            }
        }
    }

    /// Asks `question` and gives the answer.
    pub(crate) async fn ask(&mut self, question: &str) -> io::Result<Option<Line>> {
        prompt(question)?;
        self.line().await
    }

    /// Asks for a secret, which the terminal does not show.
    pub(crate) async fn secret(&mut self, question: &str) -> io::Result<Option<Line>> {
        let _hidden = is_there().then(|| Hidden::new(io::stdin())).transpose()?;
        self.ask(question).await
    }
}

/// Writes `question` where the user looks, also when the output goes to a file.
fn prompt(question: &str) -> io::Result<()> {
    let mut output = io::stderr().lock();
    output.write_all(question.as_bytes())?;
    output.flush()
}

/// While this lives, the terminal shows nothing of what is typed but the end of the line.
struct Hidden<Fd: AsFd> {
    terminal: Fd,
    before: Termios,
}

impl<Fd: AsFd> Hidden<Fd> {
    fn new(terminal: Fd) -> io::Result<Self> {
        let before = tcgetattr(&terminal)?;
        let mut quiet = before.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        quiet.local_modes.insert(LocalModes::ECHONL);
        // What was typed before the question is no answer to it.
        tcsetattr(&terminal, OptionalActions::Flush, &quiet)?;
        Ok(Self { terminal, before })
    }
}

impl<Fd: AsFd> Drop for Hidden<Fd> {
    fn drop(&mut self) {
        // Nothing can be done for a terminal that is gone.
        let _ = tcsetattr(&self.terminal, OptionalActions::Now, &self.before);
    }
}

#[cfg(test)]
mod tests {
    use rustix::{
        fs::{Mode, OFlags, open},
        pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    };

    use super::*;

    #[test]
    fn a_line_ends_where_it_does() {
        let mut input: &[u8] = b" one \r\ntwo\xff\nthree";
        for said in ["one", "two\u{fffd}", "three", ""] {
            assert_eq!(text(&read_line(&mut input).unwrap()).as_str(), said);
        }
        assert!(read_line(&mut input).unwrap().is_empty());
        let long = vec![b'a'; 70_000];
        assert_eq!(read_line(&mut &long[..]).unwrap().len(), 64 * 1024);
    }

    #[test]
    fn a_terminal_shows_what_is_typed_again_after_a_secret() {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
        let ours = openpt(flags).unwrap();
        grantpt(&ours).unwrap();
        unlockpt(&ours).unwrap();
        let name = ptsname(&ours, Vec::new()).unwrap();
        let terminal = open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY,
            Mode::empty(),
        )
        .unwrap();
        let shows = || {
            let modes = tcgetattr(&terminal).unwrap().local_modes;
            modes.contains(LocalModes::ECHO)
        };
        assert!(shows());
        let hidden = Hidden::new(&terminal).unwrap();
        assert!(!shows());
        drop(hidden);
        assert!(shows());
        assert!(Hidden::new(tempfile::tempfile().unwrap()).is_err());
    }
}
