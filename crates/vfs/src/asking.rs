//! Asking who opens a file, without waiting for the answer.
//!
//! The look at a process goes to `/proc`, and a program can make that take as long as it likes: its command line is
//! read from its own memory, which may lie in a file that never comes. So it has a few threads of its own, and the answer
//! is waited for only for a moment. Then it "can't be told", and the file is fetched (ARCHITECTURE §7, rule 10).

use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rustix::fs::OFlags;

use crate::{Callers, Why, pool::Pool, sys::held};

/// How many looks there may be at the same time. Those that hang take one each, for as long as they do.
const THREADS: usize = 4;

/// How long a look may take. It is a few reads from memory.
const PATIENCE: Duration = Duration::from_secs(2);

/// Why a file is opened, and by which program.
pub(crate) type Told = (Why, Option<String>);
type Then = Box<dyn FnOnce(Told) + Send>;

pub(crate) struct Asking {
    callers: Arc<Callers>,
    looks: Arc<Pool>,
    /// Where it goes on.
    work: Arc<Pool>,
    patience: Duration,
}

impl Asking {
    pub(crate) fn new(callers: Callers, work: Arc<Pool>) -> Self {
        Self::with_patience(callers, work, PATIENCE)
    }

    fn with_patience(callers: Callers, work: Arc<Pool>, patience: Duration) -> Self {
        Self {
            callers: Arc::new(callers),
            looks: Pool::new(THREADS),
            work,
            patience,
        }
    }

    /// Calls `then` once with why `pid` opens the file `name`: with [`Callers::why`], or that it can't be told when that
    /// takes too long.
    pub(crate) fn why(&self, pid: u32, flags: OFlags, name: Option<OsString>, then: Then) {
        let then = Arc::new(Mutex::new(Some(then)));
        let late = Arc::clone(&then);
        let (callers, work) = (Arc::clone(&self.callers), Arc::clone(&self.work));
        self.looks.run(move || {
            // It waited for its turn too long.
            if held(&then).is_none() {
                return;
            }
            let told = callers.why(pid, flags, name.as_deref());
            let then = held(&then).take();
            if let Some(then) = then {
                work.run(move || then(told));
            }
        });
        self.work.later(Instant::now() + self.patience, move || {
            let then = held(&late).take();
            if let Some(then) = then {
                tracing::debug!("it can't be told in time who opens a file");
                then((Why::Opened, None));
            }
        });
    }

    /// Ends it. Who still waits is told by being dropped.
    pub(crate) fn end(&self) {
        self.looks.end();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;
    use crate::{Processes, Program};

    const LONG: Duration = Duration::from_secs(20);

    /// Process 1 is the search index; every other one hangs until the test is over.
    struct Hanging(Mutex<Receiver<()>>);

    impl Processes for Hanging {
        fn look(&self, pid: u32) -> Option<Program> {
            if pid != 1 {
                let _ = held(&self.0).recv();
                return None;
            }
            Some(Program {
                path: "/usr/libexec/localsearch-3".into(),
                arguments: Vec::new(),
                started: 1,
                parent: 1,
            })
        }
    }

    fn asking(patience: Duration) -> (Asking, Sender<()>) {
        let (hold, held_up) = channel();
        let callers = Callers::told_by(Hanging(Mutex::new(held_up)), "/nowhere");
        (Asking::with_patience(callers, Pool::new(2), patience), hold)
    }

    fn ask(asking: &Asking, pid: u32) -> Receiver<Told> {
        let (send, told) = channel();
        let then = Box::new(move |answer| send.send(answer).unwrap());
        asking.why(pid, OFlags::RDONLY, None, then);
        told
    }

    #[test]
    fn an_answer_is_given_once() {
        let (asking, _hold) = asking(Duration::from_millis(50));
        // The first may be late on a busy computer, but there is only ever one.
        let told = ask(&asking, 1);
        assert!(told.recv_timeout(LONG).is_ok());
        assert!(told.recv_timeout(LONG).is_err(), "and then it is dropped");
        asking.end();
        asking.work.end();
    }

    #[test]
    fn who_is_known_is_told() {
        let (asking, _hold) = asking(LONG);
        let (why, name) = ask(&asking, 1).recv_timeout(LONG).unwrap();
        assert_eq!((why, name.as_deref()), (Why::Index, Some("localsearch-3")));
        asking.end();
        asking.work.end();
    }

    #[test]
    fn looks_that_hang_hold_up_nobody_for_long() {
        let (asking, hold) = asking(Duration::from_millis(100));
        // More than there are threads: the last ones never get their turn.
        let all: Vec<_> = (2..12).map(|pid| ask(&asking, pid)).collect();
        for told in all {
            assert_eq!(told.recv_timeout(LONG).unwrap(), (Why::Opened, None));
        }
        drop(hold);
        asking.end();
        asking.work.end();
    }
}
