//! What a terminal, `kill` or a service manager tells a program to stop with.

use std::{future::Future, io};

use super::Stop;

/// Listens from now on; completes with the first that comes.
#[cfg(unix)]
pub(super) fn watch() -> io::Result<impl Future<Output = Stop>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => Stop::Terminate,
            _ = interrupt.recv() => Stop::Interrupt,
        }
    })
}

/// Listens from now on; completes with the first that comes. These come only from a terminal: that the user logs
/// out is told to the program's window (`asya_drive_desktop::main_thread`).
#[cfg(windows)]
pub(super) fn watch() -> io::Result<impl Future<Output = Stop>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};

    let (mut stop, mut also, mut closed) = (ctrl_c()?, ctrl_break()?, ctrl_close()?);
    Ok(async move {
        tokio::select! {
            _ = stop.recv() => Stop::Interrupt,
            _ = also.recv() => Stop::Interrupt,
            _ = closed.recv() => Stop::Terminate,
        }
    })
}
