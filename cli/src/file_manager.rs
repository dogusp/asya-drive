//! The calls of the menus in Dolphin and GNOME Files (`--from-file-manager`, DESIGN §20.12): the files come on
//! the standard input, nothing is asked and nothing printed, and the program ends as soon as the background
//! service took the request. The service tells in a notification what it could not do; when it can't be reached,
//! or refuses the call, this program shows one itself.
//!
//! The input is of another program and holds any bytes a file name can: it is read up to a limit and checked
//! before it is sent.

use std::{
    future::Future,
    io::{self, Read},
    time::Duration,
};

use asya_drive_ipc::{
    Activation, DaemonError, Error as IpcError, OwnerCheck, connect,
    types::{
        FilesAnswer, FilesResult, PATHS_BYTES_MAX, PATHS_MAX, PathsAre, PathsError, TellBy,
        check_paths,
    },
};
use asya_drive_log::escape;

use crate::{
    arguments::FileAction,
    run::{Failure, is_lost},
    show,
};

/// The most bytes of the input: all paths, each with the byte that ends it.
const INPUT_MAX: usize = PATHS_BYTES_MAX + PATHS_MAX;

/// How long the service may take to answer that it took the files. A thread of the file manager waits for this
/// program: one that hangs would leave both behind with every click.
const ANSWER_WITHIN: Duration = Duration::from_secs(25);

/// Why the files of a menu could not be handed over.
#[derive(Debug, thiserror::Error)]
enum Problem {
    /// The input is not what the file managers' add-ons send.
    #[error("the file manager didn't say which files")]
    Input,
    #[error("too many files at once: at most {PATHS_MAX}. Choose fewer, or the folder they are in")]
    TooMany,
    #[error("the paths of these files are too long together: at most {}", show::size(PATHS_BYTES_MAX as u64))]
    TooLong,
    #[error("the input can't be read")]
    Read(#[source] io::Error),
    #[error(transparent)]
    Daemon(#[from] IpcError),
    /// It was sent, and no answer came.
    #[error("the background service didn't answer; it may still do it")]
    NoAnswer,
    /// An answer that doesn't say whether it is done.
    #[error(
        "the background service answered something this version doesn't know; it may still do it"
    )]
    Unclear,
    #[error("the background service took none of these files")]
    Refused,
    #[error("not enough space on this disk")]
    NoSpace {
        needed: Option<u64>,
        free: Option<u64>,
    },
    #[error("nothing to choose: the account keeps everything on this computer")]
    EverythingHere,
}

impl Problem {
    /// The title of the notification: it says that nothing was done only where that is certain.
    fn title(&self) -> &'static str {
        match self {
            Self::NoAnswer | Self::Unclear => "Asya Drive may not have done that",
            _ => "Asya Drive couldn't do that",
        }
    }

    fn into_failure(self) -> Failure {
        match self {
            Self::Daemon(error) => Failure::Daemon(error),
            Self::Read(error) => {
                Failure::NotSetUp(format!("{}: {}", Self::Input, escape(&error.to_string())))
            }
            Self::NoAnswer | Self::Unclear => Failure::Unclear(self.to_string()),
            problem => Failure::NotSetUp(problem.to_string()),
        }
    }
}

/// Hands the files on the standard input over for `action`.
pub(crate) async fn run(action: FileAction) -> Result<(), Failure> {
    let Err(problem) = hand_over(action).await else {
        return Ok(());
    };
    let was_told = tell(problem.title(), &reason(&problem)).await;
    let failure = Box::new(problem.into_failure());
    Err(if was_told {
        Failure::Told(failure)
    } else {
        // Standard error is the last way there is, and nobody reads that of a file manager: the add-on writes to its
        // log when it sees this status.
        Failure::NotTold(failure)
    })
}

async fn hand_over(action: FileAction) -> Result<(), Problem> {
    // Reading may wait for the other program: not on the runtime's thread.
    let paths = tokio::task::spawn_blocking(|| read_paths(io::stdin().lock()))
        .await
        .map_err(|error| Problem::Read(io::Error::other(error)))??;
    let daemon = connect(&OwnerCheck::for_this_program(), Activation::Allow).await?;
    let paths = (PathsAre::Local, paths.as_slice());
    let call = async {
        match action {
            FileAction::Download => daemon.download_now(None, paths, TellBy::Notification).await,
            FileAction::AlwaysKeep => {
                daemon
                    .set_always_kept(None, paths, (true, 0), TellBy::Notification)
                    .await
            }
            FileAction::StopKeeping => {
                daemon
                    .set_always_kept(None, paths, (false, 0), TellBy::Notification)
                    .await
            }
            FileAction::FreeUp => {
                daemon
                    .free_up_space(None, paths, 0, TellBy::Notification)
                    .await
            }
        }
    };
    let answer = tokio::time::timeout(ANSWER_WITHIN, call)
        .await
        .map_err(|_| Problem::NoAnswer)?
        .map_err(|error| {
            if is_lost(&error) {
                Problem::NoAnswer
            } else {
                Problem::Daemon(error)
            }
        })?;
    judge(&answer)
}

/// Whether the service took the files. What it could not do of a request it took, it tells itself.
fn judge(answer: &FilesAnswer) -> Result<(), Problem> {
    match answer.result {
        FilesResult::Taken | FilesResult::Ok | FilesResult::Later => Ok(()),
        FilesResult::Refused => Err(Problem::Refused),
        FilesResult::NoSpace => Err(Problem::NoSpace {
            needed: answer.bytes,
            free: answer.free_bytes,
        }),
        FilesResult::EverythingHere => Err(Problem::EverythingHere),
        // Nobody is there to say that what waits is to be done.
        FilesResult::Waiting | FilesResult::Unknown => Err(Problem::Unclear),
    }
}

/// The paths in `input`, each ended by a NUL byte.
fn read_paths(input: impl Read) -> Result<Vec<Vec<u8>>, Problem> {
    let limit = u64::try_from(INPUT_MAX).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    // One more than the limit tells that there is more.
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(Problem::Read)?;
    if bytes.len() > INPUT_MAX {
        let many = bytes.split(|byte| *byte == 0).nth(PATHS_MAX).is_some();
        return Err(if many {
            Problem::TooMany
        } else {
            Problem::TooLong
        });
    }
    // Without the last NUL the input was cut, and so may a path be: another file could have that name.
    let whole = bytes.strip_suffix(&[0]).ok_or(Problem::Input)?;
    let paths: Vec<Vec<u8>> = whole
        .split(|byte| *byte == 0)
        .take(PATHS_MAX + 1)
        .map(<[u8]>::to_vec)
        .collect();
    match check_paths(PathsAre::Local, &paths) {
        Ok(()) => Ok(paths),
        Err(PathsError::TooMany) => Err(Problem::TooMany),
        Err(PathsError::TooLong) => Err(Problem::TooLong),
        Err(PathsError::Path(_) | PathsError::Kind) => Err(Problem::Input),
    }
}

/// What the user is told of `problem`, as a sentence.
fn reason(problem: &Problem) -> String {
    match problem {
        Problem::Input | Problem::Read(_) => "The file manager didn't say which files.".to_owned(),
        Problem::TooMany => {
            format!(
                "Too many files at once: at most {PATHS_MAX}. Choose fewer, or the folder they are in."
            )
        }
        Problem::TooLong => format!(
            "The names of these files are too long together: at most {}. Choose fewer, or the folder they are in.",
            show::size(PATHS_BYTES_MAX as u64)
        ),
        Problem::NoAnswer => {
            "Its background service didn't answer. It may still do it.".to_owned()
        }
        Problem::Unclear => {
            "Its background service answered something this version doesn't know. It may still do it."
                .to_owned()
        }
        Problem::Refused => "None of these files can be chosen for that.".to_owned(),
        Problem::NoSpace {
            needed: Some(needed),
            free: Some(free),
        } => format!(
            "Not enough space on this disk: {} to download, {} free. Nothing was changed.",
            show::size(*needed),
            show::size(*free)
        ),
        Problem::NoSpace { .. } => {
            "Not enough space on this disk. Nothing was changed.".to_owned()
        }
        Problem::EverythingHere => {
            "This account keeps everything on this computer. You can change that in Asya Drive.".to_owned()
        }
        Problem::Daemon(error) => match error {
            IpcError::NotRunning | IpcError::ActivationFailed(_) => {
                "Its background service isn't running and couldn't be started.".to_owned()
            }
            IpcError::NotOurs(_) => {
                "Another program answers in the place of its background service.".to_owned()
            }
            IpcError::NotSupported(_) => {
                "Its background service is of another version. Log out and back in, then try again."
                    .to_owned()
            }
            _ => match error.daemon_error() {
                Some(DaemonError::NotAllowed(_)) => {
                    "Its background service doesn't take this program for its own.".to_owned()
                }
                Some(DaemonError::Busy(_)) => {
                    "Its background service is busy. Try again in a moment.".to_owned()
                }
                Some(_) => {
                    "Its background service refused it. Its log says more: journalctl --user -u \
                     asya-drived"
                        .to_owned()
                }
                None => "Its background service didn't answer.".to_owned(),
            },
        },
    }
}

/// Shows a notification; whether that worked.
#[cfg(target_os = "linux")]
fn tell(title: &str, body: &str) -> impl Future<Output = bool> {
    linux::tell(title, body)
}

/// There are such menus only on Linux; the reason goes to standard error.
#[cfg(not(target_os = "linux"))]
fn tell(_title: &str, _body: &str) -> impl Future<Output = bool> {
    std::future::ready(false)
}

#[cfg(target_os = "linux")]
mod linux {
    //! The notification, and what its button does.

    use std::{path::PathBuf, time::Duration};

    use asya_drive_desktop::{
        Sentence, Surroundings,
        notifications::{Notification, NotificationKey, Notifications},
        window::Window,
    };

    /// How long the program stays for its notification: GNOME takes one away when its program ends, and the
    /// button needs somebody who hears it. The file managers wait for it on a thread of its own.
    const STAY: Duration = Duration::from_secs(60);

    /// How long showing it may take, with connecting to the session and starting a server that isn't running.
    const SHOWN_WITHIN: Duration = Duration::from_secs(25);

    /// Shows it; whether that worked. Opens the window when the user asks for it.
    pub(super) async fn tell(title: &str, body: &str) -> bool {
        let surroundings = Surroundings::detect();
        let showing = async {
            let session = zbus::Connection::session().await.ok()?;
            let key = NotificationKey::new("file-manager")?;
            let (notifications, answers) = Notifications::start(session.clone(), surroundings);
            let notification = Notification {
                title: title.into(),
                body: Sentence::new().words(body),
                button: Some("Open Asya Drive".to_owned()),
                quiet: false,
            };
            notifications.show(key, notification).await.ok()?;
            Some((session, notifications, answers))
        };
        // It goes on hearing the button as long as `_notifications` is there.
        let Ok(Some((session, _notifications, mut answers))) =
            tokio::time::timeout(SHOWN_WITHIN, showing).await
        else {
            return false;
        };
        if let Ok(Some(pressed)) = tokio::time::timeout(STAY, answers.recv()).await
            && let Some(program) = window()
        {
            // Nothing is left to tell it with when that fails too.
            let window = Window::new(session, program, surroundings);
            let _ = window.raise(pressed.token.as_ref()).await;
        }
        true
    }

    /// The window's program, which is installed beside this one.
    fn window() -> Option<PathBuf> {
        let own = std::env::current_exe().ok()?;
        Some(own.parent()?.join("asya-drive"))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn read(input: &[u8]) -> Result<Vec<Vec<u8>>, Problem> {
        read_paths(input)
    }

    fn input(paths: &[Vec<u8>]) -> Vec<u8> {
        let ended = |path: &Vec<u8>| [path.as_slice(), &[0]].concat();
        paths.iter().flat_map(ended).collect()
    }

    /// A full path on every system.
    fn full(name: &str) -> Vec<u8> {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        format!("{root}{name}").into_bytes()
    }

    #[test]
    fn odd_names_arrive_as_they_are() {
        let names = ["two\nlines", "--stop", " a b ", "$(x)", "-", "a'\"b\\"];
        let paths: Vec<Vec<u8>> = names.into_iter().map(full).collect();
        assert_eq!(read(&input(&paths)).unwrap(), paths);
        #[cfg(unix)]
        {
            let latin = vec![b"/caf\xe9 \xff".to_vec()];
            assert_eq!(read(&input(&latin)).unwrap(), latin);
        }
    }

    #[test]
    fn what_no_file_manager_sends_is_refused() {
        let good = input(&[full("a")]);
        for bad in [
            &b""[..],
            b"\0",
            b"a\0",
            b"/a/../b\0",
            // Cut in the middle of a name.
            &good[..good.len() - 1],
            &[&good[..], b"\0"].concat(),
            &[&good[..], b"/b"].concat(),
        ] {
            assert!(matches!(read(bad), Err(Problem::Input)), "{bad:?}");
        }
    }

    #[test]
    fn the_input_has_its_limits() {
        let many = vec![full("a"); PATHS_MAX];
        assert_eq!(read(&input(&many)).unwrap().len(), PATHS_MAX);
        let more = vec![full("a"); PATHS_MAX + 1];
        assert!(matches!(read(&input(&more)), Err(Problem::TooMany)));
        // One that never ends is not read for ever.
        let endless = io::repeat(b'a');
        assert!(matches!(read_paths(endless), Err(Problem::TooLong)));
        // Both are too much: the number is what the user sees.
        let slashes = io::repeat(b'/').take(200).chain(io::repeat(0));
        assert!(matches!(read_paths(slashes), Err(Problem::TooMany)));
        let long = vec![full(&"a".repeat(3000)); PATHS_BYTES_MAX / 3000 + 1];
        assert!(matches!(read(&input(&long)), Err(Problem::TooLong)));
    }

    #[test]
    fn every_problem_has_a_reason_without_names() {
        for problem in [
            Problem::Input,
            Problem::TooMany,
            Problem::TooLong,
            Problem::NoAnswer,
            Problem::Unclear,
            Problem::Refused,
            Problem::EverythingHere,
            Problem::Daemon(IpcError::NotRunning),
            Problem::Daemon(IpcError::TimedOut),
        ] {
            assert!(reason(&problem).ends_with('.'), "{problem}");
        }
        let said = |needed, free| reason(&Problem::NoSpace { needed, free });
        assert!(said(Some(2048), Some(1024)).contains("2 KB to download, 1 KB free"));
        assert!(said(Some(2048), None).starts_with("Not enough space on this disk."));
    }

    #[test]
    fn only_an_answer_that_says_so_is_a_success() {
        for result in [FilesResult::Taken, FilesResult::Ok, FilesResult::Later] {
            assert!(judge(&FilesAnswer::new(result)).is_ok(), "{result:?}");
        }
        for (result, is_certain) in [
            (FilesResult::Refused, true),
            (FilesResult::NoSpace, true),
            (FilesResult::EverythingHere, true),
            (FilesResult::Waiting, false),
            (FilesResult::Unknown, false),
        ] {
            let problem = judge(&FilesAnswer::new(result)).unwrap_err();
            assert_eq!(
                problem.title().contains("couldn't"),
                is_certain,
                "{result:?}"
            );
            let failure = problem.into_failure();
            assert_eq!(failure.is_unclear(), !is_certain, "{result:?}");
            assert_eq!(failure.status(), crate::exit::Status::Failure);
        }
    }

    proptest! {
        #[test]
        fn any_input_is_read_or_refused(input in proptest::collection::vec(any::<u8>(), 0..200)) {
            if let Ok(paths) = read(&input) {
                prop_assert!(!paths.is_empty());
                let back: Vec<u8> = paths.iter().flat_map(|path| [path.as_slice(), &[0]].concat()).collect();
                prop_assert_eq!(back, input);
            }
        }
    }
}
