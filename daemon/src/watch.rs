//! Starting the daemon again after an error, on Windows and a Mac (ARCHITECTURE §8, "After a crash"). On Linux systemd does it.
//!
//! What a login or a client starts is this: a process that holds nothing of the user's, starts the daemon proper as its
//! child (`--watched`), and waits for its end. It starts the daemon again only after an end that nobody asked for, with
//! waits that grow and a bound, as in `packaging/systemd/asya-drived.service`. When it is told to end itself, the daemon
//! is told too.

use std::{collections::VecDeque, future::Future, pin::pin, process::ExitStatus, time::Duration};

use tokio::{
    process::{Child, Command},
    time::Instant,
};
use tracing::{error, warn};

use crate::{cli::WATCHED, exit::Status, service::signals};

/// How often the daemon is started again, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The wait before it is started again for the first time.
    pub first_wait: Duration,
    /// The longest wait.
    pub longest_wait: Duration,
    /// Over how many starts the wait grows from the one to the other.
    pub steps: u32,
    /// At most this many starts, the first one among them...
    pub most_starts: usize,
    /// ...within this time. A daemon that ran for so long has begun anew: the next wait is the first one.
    pub within: Duration,
}

impl Default for Limits {
    /// Those of the systemd unit.
    fn default() -> Self {
        Self {
            first_wait: Duration::from_secs(5),
            longest_wait: Duration::from_secs(120),
            steps: 4,
            most_starts: 5,
            within: Duration::from_secs(600),
        }
    }
}

/// The starts so far.
struct Starts {
    limits: Limits,
    times: VecDeque<Instant>,
    /// How often it was started again since it last ran for long.
    again: u32,
}

impl Starts {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            times: VecDeque::new(),
            again: 0,
        }
    }

    fn began(&mut self, now: Instant) {
        self.times.push_back(now);
    }

    /// The daemon failed: how long to wait before the next start; `None` when there is to be none.
    fn wait(&mut self, now: Instant) -> Option<Duration> {
        let Limits {
            first_wait,
            longest_wait,
            steps,
            most_starts,
            within,
        } = self.limits;
        if self
            .times
            .back()
            .is_some_and(|last| now.duration_since(*last) >= within)
        {
            self.again = 0;
        }
        let growth = longest_wait.as_secs_f64() / first_wait.as_secs_f64();
        let part = f64::from(self.again.min(steps)) / f64::from(steps.max(1));
        let wait = first_wait.mul_f64(growth.powf(part)).min(longest_wait);
        // Only what is still within the time when the next one begins.
        while self
            .times
            .front()
            .is_some_and(|start| (now + wait).duration_since(*start) >= within)
        {
            self.times.pop_front();
        }
        if self.times.len() >= most_starts {
            return None;
        }
        self.again += 1;
        Some(wait)
    }
}

/// The end of a daemon that must not be started again: it was asked to stop, or another start cannot help
/// (`RestartPreventExitStatus=` in the systemd unit). `None` for every other end, by a signal too.
fn is_final(ended: ExitStatus) -> Option<Status> {
    let code = ended.code()?;
    [
        Status::Success,
        Status::Usage,
        Status::AlreadyRunning,
        Status::NewerState,
    ]
    .into_iter()
    .find(|status| i32::from(status.code()) == code)
}

/// Runs this program as the daemon, and again after each error, until it ends for good. Returns how it ended.
///
/// A terminal's Ctrl+C, `kill` and launchd's `SIGTERM` end the daemon, and with it this.
pub async fn run() -> Status {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(problem) => {
            error!(error = %problem, "cannot find the daemon's own executable");
            return Status::Failure;
        }
    };
    let stop = match signals::watch() {
        Ok(stop) => stop,
        Err(problem) => {
            error!(error = %problem, "cannot install the signal handlers");
            return Status::Failure;
        }
    };
    let daemon = |ended: Option<&str>| {
        let mut daemon = Command::new(&program);
        daemon.arg(WATCHED).args(ended);
        daemon
    };
    let stop = async move {
        stop.await;
    };
    keep_running(daemon, stop, Limits::default()).await
}

/// Runs what `daemon` gives, and again after each error, within `limits`. `daemon` is told how the one before ended.
/// When `stop` completes, the one that runs is asked to end, and there is no other.
pub async fn keep_running(
    mut daemon: impl FnMut(Option<&str>) -> Command,
    stop: impl Future<Output = ()>,
    limits: Limits,
) -> Status {
    let mut stop = pin!(stop);
    let mut starts = Starts::new(limits);
    let mut before: Option<String> = None;
    loop {
        starts.began(Instant::now());
        let how = match daemon(before.as_deref()).spawn() {
            Ok(mut child) => {
                let ended = tokio::select! {
                    ended = child.wait() => ended,
                    () = &mut stop => {
                        ask_to_end(&child);
                        return match child.wait().await {
                            Ok(ended) => is_final(ended).unwrap_or(Status::Failure),
                            Err(_) => Status::Failure,
                        };
                    }
                };
                match ended {
                    Ok(ended) => {
                        if let Some(status) = is_final(ended) {
                            return status;
                        }
                        ended.to_string()
                    }
                    // Nobody knows whether it still runs: a second one would only find its place taken.
                    Err(problem) => {
                        error!(error = %problem, "cannot wait for the daemon's end");
                        return Status::Failure;
                    }
                }
            }
            Err(problem) if problem.kind() == std::io::ErrorKind::NotFound => {
                error!("the daemon's program is gone; it was removed");
                return Status::Failure;
            }
            Err(problem) => format!("it could not be started: {problem}"),
        };
        let Some(wait) = starts.wait(Instant::now()) else {
            error!(ended = %how, "the daemon fails again and again; it is not started any more");
            return Status::Failure;
        };
        warn!(ended = %how, ?wait, "the daemon ended by an error and is started again");
        before = Some(how);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = &mut stop => return Status::Success,
        }
    }
}

/// As a terminal or launchd asks.
#[cfg(unix)]
fn ask_to_end(daemon: &Child) {
    use rustix::process::{Pid, Signal, kill_process};

    // Without a number it has ended, and that is found out next.
    let pid = daemon
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    if let Some(pid) = pid
        && let Err(problem) = kill_process(pid, Signal::TERM)
    {
        warn!(error = %problem, "the daemon could not be asked to end");
    }
}

/// Only a terminal asks this program to end, and it asks all that are in it, the daemon too.
#[cfg(windows)]
fn ask_to_end(_: &Child) {}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::future::pending;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    /// So short that a test does not wait, and with room for a slow computer.
    const QUICK: Limits = Limits {
        first_wait: Duration::from_millis(1),
        longest_wait: Duration::from_millis(4),
        steps: 4,
        most_starts: 5,
        within: Duration::from_secs(600),
    };

    /// A program that ends with `code`.
    fn ends_with(code: u8) -> Command {
        let (shell, option) = if cfg!(windows) {
            ("cmd", "/c")
        } else {
            ("sh", "-c")
        };
        let mut command = Command::new(shell);
        command.args([option, &format!("exit {code}")]);
        command
    }

    /// Runs programs that end with these codes, one after another. How it ended, and what each was told of the one before.
    async fn after(codes: &[u8]) -> (Status, Vec<Option<String>>) {
        let mut told = Vec::new();
        let daemon = |before: Option<&str>| {
            let code = codes[told.len()];
            told.push(before.map(str::to_owned));
            ends_with(code)
        };
        let status = tokio::time::timeout(60 * SECOND, keep_running(daemon, pending(), QUICK))
            .await
            .unwrap();
        (status, told)
    }

    #[test]
    fn the_waits_grow_and_there_is_an_end() {
        let mut starts = Starts::new(Limits::default());
        let mut now = Instant::now();
        let mut waits = Vec::new();
        loop {
            starts.began(now);
            let Some(wait) = starts.wait(now) else {
                break;
            };
            waits.push(wait.as_secs());
            now += wait;
        }
        assert_eq!(waits, [5, 11, 24, 54]);
    }

    #[test]
    fn failures_that_are_far_apart_are_never_too_many() {
        let mut starts = Starts::new(Limits::default());
        let mut now = Instant::now();
        for _ in 0..50 {
            starts.began(now);
            now += 600 * SECOND;
            let wait = starts.wait(now).unwrap();
            assert_eq!(wait, 5 * SECOND, "it ran well in between");
            now += wait;
        }
    }

    #[test]
    fn the_wait_is_never_longer_than_the_longest() {
        let mut starts = Starts::new(Limits::default());
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..12 {
            starts.began(now);
            // Just often enough to go on.
            now += 200 * SECOND;
            let wait = starts.wait(now).unwrap();
            waits.push(wait.as_secs());
            now += wait;
        }
        assert_eq!(waits[..5], [5, 11, 24, 54, 120]);
        assert!(waits[5..].iter().all(|wait| *wait == 120), "{waits:?}");
    }

    #[tokio::test]
    async fn one_that_was_asked_to_stop_stays_ended() {
        assert_eq!(after(&[0]).await, (Status::Success, vec![None]));
    }

    #[tokio::test]
    async fn one_that_another_start_cannot_help_stays_ended() {
        for status in [Status::Usage, Status::AlreadyRunning, Status::NewerState] {
            assert_eq!(after(&[status.code()]).await, (status, vec![None]));
        }
    }

    #[tokio::test]
    async fn one_that_failed_is_started_again_and_told_why() {
        let (status, told) = after(&[1, 101, 0]).await;
        assert_eq!(status, Status::Success);
        assert_eq!(told.len(), 3);
        assert_eq!(told[0], None);
        assert!(told[1].as_ref().unwrap().contains('1'), "{told:?}");
        assert!(told[2].is_some());
    }

    #[tokio::test]
    async fn one_that_always_fails_is_given_up() {
        let (status, told) = after(&[1; 6]).await;
        assert_eq!((status, told.len()), (Status::Failure, 5));
    }

    #[tokio::test]
    async fn a_program_that_is_gone_is_not_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let mut starts = 0;
        let daemon = |_: Option<&str>| {
            starts += 1;
            Command::new(folder.path().join("asya-drived"))
        };
        let status = keep_running(daemon, pending(), QUICK).await;
        assert_eq!((status, starts), (Status::Failure, 1));
    }

    #[tokio::test]
    async fn nothing_is_started_after_a_stop_during_the_wait() {
        let limits = Limits {
            first_wait: 600 * SECOND,
            longest_wait: 600 * SECOND,
            ..QUICK
        };
        let (failed, has_failed) = tokio::sync::oneshot::channel();
        let mut failed = Some(failed);
        let mut starts = 0;
        let daemon = |_: Option<&str>| {
            starts += 1;
            let _ = failed.take().unwrap().send(());
            ends_with(1)
        };
        let stop = async {
            has_failed.await.unwrap();
            // Long enough for the program to end; a stop before that ends it all the same.
            tokio::time::sleep(2 * SECOND).await;
        };
        let status = tokio::time::timeout(60 * SECOND, keep_running(daemon, stop, limits))
            .await
            .unwrap();
        assert_eq!((status, starts), (Status::Success, 1));
    }

    /// Ended by force, as by the system when memory runs out.
    #[cfg(unix)]
    #[tokio::test]
    async fn one_that_was_killed_is_started_again() {
        let mut told = Vec::new();
        let daemon = |before: Option<&str>| {
            let script = if told.is_empty() {
                "kill -KILL $$"
            } else {
                "exit 0"
            };
            told.push(before.map(str::to_owned));
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        assert_eq!(
            keep_running(daemon, pending(), QUICK).await,
            Status::Success
        );
        assert!(told[1].as_ref().unwrap().contains('9'), "{told:?}");
    }

    /// As at the end of the session on a Mac: the daemon ends in its own way, and is waited for.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_is_passed_on_and_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let (ready, over) = (folder.path().join("ready"), folder.path().join("over"));
        let mut starts = 0;
        let daemon = |_: Option<&str>| {
            starts += 1;
            let mut command = Command::new("sh");
            command
                .args([
                    "-c",
                    r#"trap 'echo over > "$2"; exit 0' TERM
                    echo ready > "$1"
                    while :; do sleep 0.05; done"#,
                    "sh",
                ])
                .args([&ready, &over]);
            command
        };
        let stop = async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let status = tokio::time::timeout(60 * SECOND, keep_running(daemon, stop, QUICK))
            .await
            .unwrap();
        assert_eq!((status, starts), (Status::Success, 1));
        assert!(over.exists());
    }
}
