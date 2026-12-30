//! On Windows the window's program is started, and may take the focus.
#![allow(
    unsafe_code,
    reason = "Windows' own call; the standard library has none for this"
)]

use std::{path::PathBuf, process::Stdio, time::Duration};

use asya_drive_portable::windows::start_on_its_own;
use tokio::process::Command;
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

pub use crate::child::NotStarted as NoWindow;
use crate::{
    ActivationToken,
    child::{GRACE, watch},
};

/// Opens the window.
#[derive(Debug)]
pub struct Window {
    program: PathBuf,
    grace: Duration,
}

impl Window {
    /// The window of `program` (an absolute path).
    #[must_use]
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            grace: GRACE,
        }
    }

    /// Brings the window to the front, starting it if there is none. Windows has no tokens: these are for Linux.
    ///
    /// # Errors
    ///
    /// [`NoWindow`].
    pub async fn raise(&self, _: Option<&ActivationToken>) -> Result<(), NoWindow> {
        let mut command = Command::new(&self.program);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(folder) = self.program.parent() {
            // It must not keep the folder the daemon happens to be in.
            command.current_dir(folder);
        }
        let child = start_on_its_own(|how| command.creation_flags(how).spawn())
            .map_err(NoWindow::Refused)?;
        if let Some(number) = child.id() {
            // The click was in the daemon, which may take the focus for it; so it hands that on, and the program
            // does the same to a window that is open. Without it the window comes up behind the others.
            // SAFETY: no pointers.
            if unsafe { AllowSetForegroundWindow(number) } == 0 {
                tracing::debug!("the window may not come to the front");
            }
        }
        watch(child, self.grace).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_program_is_started() {
        let dir = tempfile::tempdir().unwrap();
        let missing = Window::new(dir.path().join("asya-drive.exe"));
        let failed = missing.raise(None).await;
        assert!(matches!(failed, Err(NoWindow::Refused(_))), "{failed:?}");
        // One that needs nothing and ends well, as a second window does.
        let program = PathBuf::from(r"C:\windows\system32\whoami.exe");
        Window::new(program).raise(None).await.unwrap();
    }
}
