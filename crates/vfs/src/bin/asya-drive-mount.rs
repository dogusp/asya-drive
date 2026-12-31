//! `asya-drive-mount`: mounts the folders of files on demand for the daemon, because the daemon itself gives up what
//! mounting needs (`packaging/systemd/asya-drive-mount.service`). The bus starts it when the daemon asks, and it ends by
//! itself when nothing is mounted, or the daemon is gone. All it does is in the library's `bus` and `mounting`.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    // Only possible if something set a logger before; it works without one too.
    let _ = asya_drive_log::init(asya_drive_log::Options::default());
    if let Err(problem) = no_core_files() {
        tracing::warn!(error = %problem, "a crash could leave a core file");
    }
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            tracing::error!(
                error = asya_drive_log::chain(&*problem),
                "can't mount for the daemon"
            );
            ExitCode::FAILURE
        }
    }
}

/// What `LimitCORE=0` does in the unit: no unit starts the AppImage's, which has the key of the handshake in memory. It keeps
/// the right to start a setuid program, as mounting needs `fusermount3`.
#[cfg(target_os = "linux")]
fn no_core_files() -> std::io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};

    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    Ok(setrlimit(Resource::Core, none)?)
}

#[cfg(target_os = "linux")]
fn serve() -> Result<(), Box<dyn std::error::Error>> {
    /// How long it stays when it has nothing to do.
    const IDLE: std::time::Duration = std::time::Duration::from_secs(60);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        // The system says goodbye: at a logout, when the package is removed, and to `systemctl stop`.
        let mut end = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let stop = async move {
            end.recv().await;
        };
        let connection = zbus::Connection::session().await?;
        let check = asya_drive_ipc::OwnerCheck::for_this_program();
        // In the AppImage no unit says to the daemon that this is ours; it asks for a proof.
        if let Some(place) = asya_drive_ipc::KeyPlace::of_this_program() {
            asya_drive_ipc::Handshake::new(place, asya_drive_vfs::MOUNT_NAME)
                .serve(&connection, asya_drive_vfs::MOUNT_PATH)
                .await?;
        }
        asya_drive_vfs::serve_mounts(&connection, check, IDLE, stop).await?;
        connection.graceful_shutdown().await;
        Ok(())
    })
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    use std::io::Write as _;

    let _ = writeln!(
        std::io::stderr(),
        "asya-drive-mount: only Linux needs this program"
    );
    ExitCode::FAILURE
}
