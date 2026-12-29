//! The system's `open` program.

use std::{ffi::OsStr, io, path::PathBuf, process::Stdio, time::Duration};

use tokio::process::Command;

/// How long `open` may take: it hands the request over and ends.
const LIMIT: Duration = Duration::from_secs(20);

/// Why `open` did not take a request.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotTaken {
    /// It could not be started.
    #[error("`open` could not be started")]
    NotStarted(#[source] io::Error),
    /// It ended with this status, `None` when a signal ended it.
    #[error("`open` ended with the status {0:?}")]
    Ended(Option<i32>),
}

/// How a request ended without being taken.
#[derive(Debug)]
pub(super) enum Unasked {
    /// It did not answer in time; it may still do it.
    TimedOut,
    /// It could not, and why.
    Failed(NotTaken),
}

/// `open`, or a program in its place in tests.
#[derive(Debug, Clone)]
pub(super) struct Opener {
    pub(super) program: PathBuf,
    pub(super) limit: Duration,
}

impl Default for Opener {
    fn default() -> Self {
        Self {
            program: "/usr/bin/open".into(),
            limit: LIMIT,
        }
    }
}

impl Opener {
    /// Runs it with `arguments`, none of which can be taken for an option unless it is meant as one: they
    /// begin with `/` or `https:`.
    pub(super) async fn run<A: AsRef<OsStr>>(&self, arguments: &[A]) -> Result<(), Unasked> {
        let mut child = Command::new(&self.program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| Unasked::Failed(NotTaken::NotStarted(error)))?;
        match tokio::time::timeout(self.limit, child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => Err(Unasked::Failed(NotTaken::Ended(status.code()))),
            Ok(Err(error)) => Err(Unasked::Failed(NotTaken::NotStarted(error))),
            Err(_) => Err(Unasked::TimedOut),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _, path::Path};

    use super::*;

    /// An `open` that writes its arguments into `folder/said`, one on a line, and then runs `end`.
    pub(crate) fn fake(folder: &Path, end: &str) -> Opener {
        let program = folder.join("open");
        let said = folder.join("said");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n{end}\n",
            said.display()
        );
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        Opener {
            program,
            limit: Duration::from_secs(60),
        }
    }

    pub(crate) fn said(folder: &Path) -> String {
        fs::read_to_string(folder.join("said")).unwrap()
    }

    #[tokio::test]
    async fn how_it_ends_is_told() {
        let dir = tempfile::tempdir().unwrap();
        fake(dir.path(), "").run(&["-R", "/a b"]).await.unwrap();
        assert_eq!(said(dir.path()), "-R\n/a b\n");
        let failed = fake(dir.path(), "exit 3").run(&["/a"]).await;
        assert!(
            matches!(failed, Err(Unasked::Failed(NotTaken::Ended(Some(3))))),
            "{failed:?}"
        );
        let mut slow = fake(dir.path(), "exec sleep 5");
        slow.limit = Duration::from_millis(50);
        let failed = slow.run(&["/a"]).await;
        assert!(matches!(failed, Err(Unasked::TimedOut)), "{failed:?}");
        slow.program = dir.path().join("missing");
        let failed = slow.run(&["/a"]).await;
        assert!(
            matches!(failed, Err(Unasked::Failed(NotTaken::NotStarted(_)))),
            "{failed:?}"
        );
    }
}
