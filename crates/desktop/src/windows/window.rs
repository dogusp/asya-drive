//! On Windows the window's program is started, and may take the focus.
#![allow(
    unsafe_code,
    reason = "Windows' own call; the standard library has none for this"
)]

use std::{path::PathBuf, time::Duration};

use asya_drive_portable::windows::start_on_its_own;
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

pub use crate::child::NotStarted as NoWindow;
use crate::{
    ActivationToken,
    child::{GRACE, watch},
};

/// How often it is looked whether the program has ended.
const POLL: Duration = Duration::from_millis(50);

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
        let mut program = start_on_its_own(&self.program).map_err(NoWindow::Refused)?;
        // The click was in the daemon, which may take the focus for it; so it hands that on, and the program
        // does the same to a window that is open. Without it the window comes up behind the others.
        // SAFETY: no pointers.
        if unsafe { AllowSetForegroundWindow(program.id()) } == 0 {
            tracing::debug!("the window may not come to the front");
        }
        let ended = async move {
            loop {
                if let Some(ended) = program.try_wait().transpose() {
                    return ended;
                }
                tokio::time::sleep(POLL).await;
            }
        };
        watch(ended, self.grace).await
    }

    /// Waits until the system asks this program for the window: only macOS does.
    pub async fn asked_for(&self) {
        std::future::pending::<()>().await;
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
