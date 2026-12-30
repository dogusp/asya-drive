//! On a Mac `open` starts the app. It has to be told to start it once more: the daemon is in the app and has an icon in
//! the menu bar, so for macOS the app runs already, and without that word nothing would come up. A window that is open is
//! found by the new one, which hands over to it and ends (`single_instance` in the app). A program that is in no app, as
//! a developer builds it, is started like any other.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::process::Command;

use super::{
    main_thread,
    opener::{NotTaken, Opener, Unasked},
};
use crate::{
    ActivationToken,
    child::{GRACE, NotStarted, watch},
};

/// Why no window came up.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NoWindow {
    /// The app could not be opened.
    #[error("the app could not be opened")]
    NotOpened(#[source] NotTaken),
    /// `open` did not answer in time.
    #[error("the app was not opened in time")]
    TimedOut,
    /// The program that is in no app does not run.
    #[error("the window's program does not run")]
    NotStarted(#[source] NotStarted),
}

/// Opens the window.
#[derive(Debug)]
pub struct Window {
    program: PathBuf,
    opener: Opener,
    grace: Duration,
}

impl Window {
    /// The window of `program` (an absolute path).
    #[must_use]
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            opener: Opener::default(),
            grace: GRACE,
        }
    }

    /// Brings the window to the front, starting it if there is none. macOS has no tokens: these are for Linux.
    ///
    /// # Errors
    ///
    /// [`NoWindow`].
    pub async fn raise(&self, _: Option<&ActivationToken>) -> Result<(), NoWindow> {
        if let Some(app) = app_of(&self.program) {
            let done = self.opener.run(&[OsStr::new("-n"), app.as_os_str()]).await;
            return done.map_err(|unasked| match unasked {
                Unasked::TimedOut => NoWindow::TimedOut,
                Unasked::Failed(reason) => NoWindow::NotOpened(reason),
            });
        }
        let started = Command::new(&self.program)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut child =
            started.map_err(|error| NoWindow::NotStarted(NotStarted::Refused(error)))?;
        let ended = async move { child.wait().await };
        watch(ended, self.grace).await.map_err(NoWindow::NotStarted)
    }

    /// Waits until the user opens the app and macOS leaves it to this program, as it runs already. The window is then
    /// to be [raised](Self::raise).
    pub async fn asked_for(&self) {
        main_thread::app_opened().await;
    }
}

/// The app that `program` is in: `…/Name.app/Contents/MacOS/program`.
fn app_of(program: &Path) -> Option<&Path> {
    let programs = program.parent()?;
    let contents = programs.parent()?;
    let app = contents.parent()?;
    let is_app = programs.file_name() == Some(OsStr::new("MacOS"))
        && contents.file_name() == Some(OsStr::new("Contents"))
        && app.extension() == Some(OsStr::new("app"))
        && app.is_absolute();
    is_app.then_some(app)
}

#[cfg(test)]
mod tests {
    use super::{super::opener::tests, *};

    #[tokio::test]
    async fn the_app_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Asya Drive.app");
        let mut window = Window::new(app.join("Contents/MacOS/asya-drive"));
        window.opener = tests::fake(dir.path(), "");
        window.raise(None).await.unwrap();
        assert_eq!(tests::said(dir.path()), format!("-n\n{}\n", app.display()));
        window.opener = tests::fake(dir.path(), "exit 1");
        let failed = window.raise(None).await;
        assert!(matches!(failed, Err(NoWindow::NotOpened(_))), "{failed:?}");
    }

    #[tokio::test]
    async fn a_program_in_no_app_is_started() {
        Window::new("/usr/bin/true".into())
            .raise(None)
            .await
            .unwrap();
        let failed = Window::new("/usr/bin/false".into()).raise(None).await;
        assert!(
            matches!(
                failed,
                Err(NoWindow::NotStarted(NotStarted::Ended(Some(1))))
            ),
            "{failed:?}"
        );
        for program in [
            "/a/MacOS/b",
            "/Contents/MacOS/b",
            "/a/Contents/MacOS/b",
            "b",
        ] {
            assert_eq!(app_of(Path::new(program)), None, "{program}");
        }
    }
}
