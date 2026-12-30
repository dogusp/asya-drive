//! Windows and a Mac: a pipe or a socket of the test's own.

use std::process::Command;

use asya_drive_ipc::{
    DEVELOPMENT_VARIABLE, DaemonInterface, Event, PLACE_VARIABLE, Place, Registration, serve,
};
use tempfile::TempDir;
use tokio::sync::Mutex;

pub(crate) struct System(TempDir);

/// A daemon that answers.
pub(crate) struct Service(Mutex<Option<Registration>>);

impl System {
    pub(crate) fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    pub(crate) async fn serve(&self, daemon: DaemonInterface) -> Service {
        let place = Place::for_tests(self.0.path());
        Service(Mutex::new(Some(serve(&place, daemon).await.unwrap())))
    }

    /// `program`, which does not check who the daemon is when `unchecked`.
    pub(crate) fn command(&self, program: &str, unchecked: bool) -> Command {
        let mut command = Command::new(program);
        command
            .env(PLACE_VARIABLE, self.0.path())
            .env_remove(DEVELOPMENT_VARIABLE);
        if unchecked {
            command.env(DEVELOPMENT_VARIABLE, "1");
        }
        command
    }
}

impl Service {
    pub(crate) async fn emit(&self, event: Event) {
        self.0.lock().await.as_ref().unwrap().emit(&event);
    }

    /// It is gone.
    pub(crate) async fn stop(&self) {
        let registration = self.0.lock().await.take().unwrap();
        registration.release().await.unwrap();
    }
}
