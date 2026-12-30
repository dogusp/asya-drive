//! Linux: a private bus, which is also the program's system bus: never the real one.

use std::process::Command;

use asya_drive_ipc::{DEVELOPMENT_VARIABLE, DaemonInterface, Event, emit, serve};
use asya_drive_test_bus::TestBus;

pub(crate) struct System(TestBus);

/// A daemon that answers.
pub(crate) struct Service(zbus::Connection);

impl System {
    pub(crate) fn new() -> Self {
        Self(TestBus::builder().start_or_fail())
    }

    pub(crate) async fn serve(&self, daemon: DaemonInterface) -> Service {
        let connection = self.0.connect().await.unwrap();
        std::mem::forget(serve(&connection, daemon).await.unwrap());
        Service(connection)
    }

    /// A connection for a daemon that is not ours.
    pub(crate) async fn connect(&self) -> zbus::Connection {
        self.0.connect().await.unwrap()
    }

    /// `program`, which does not check who the daemon is when `unchecked`.
    pub(crate) fn command(&self, program: &str, unchecked: bool) -> Command {
        let mut command = self.0.command(program);
        command
            .env("DBUS_SYSTEM_BUS_ADDRESS", self.0.address())
            .env_remove(DEVELOPMENT_VARIABLE);
        if unchecked {
            command.env(DEVELOPMENT_VARIABLE, "1");
        }
        command
    }
}

impl Service {
    pub(crate) async fn emit(&self, event: Event) {
        emit(&self.0, event).await.unwrap();
    }

    /// It is gone, as after a crash.
    pub(crate) async fn stop(&self) {
        self.0.clone().close().await.unwrap();
    }
}
