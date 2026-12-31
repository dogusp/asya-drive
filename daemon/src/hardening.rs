//! Process protections the daemon takes before anything else (ARCHITECTURE §12).

use std::io;

/// Keeps what the process has in memory, tokens among it, out of what the system writes when it crashes, and on
/// Linux from other programs of the user too. Call this once, at start, before any secret is in memory.
///
/// On Linux it marks the process as not dumpable (`prctl(PR_SET_DUMPABLE, 0)`). A crash then leaves
/// no core dump for systemd-coredump or ABRT to keep or upload, other processes of the same user
/// cannot attach to it with `ptrace`, and its `/proc/<pid>` files belong to root, so its memory and
/// environment cannot be read through them. The limit of core files is 0 on top, as the systemd unit has it, for no
/// unit starts the AppImage. The kernel
/// resets the attribute when the process changes its user or group ids, which the daemon never
/// does, and a program it starts with `execve` gets a fresh one, which is right: that program holds
/// none of the daemon's memory.
///
/// The price: outside Flatpak the desktop portal refuses such a process, as it can't look at it either, so the daemon goes
/// other ways to open a page or a folder (ARCHITECTURE §8).
///
/// On a Mac no core file is written; its crash reports hold no memory, and it lets no other program into one that
/// was signed for users. On Windows no report of a crash is written. There, other programs of the same user can
/// read this one's memory, as they can every program's: no program can keep them out.
///
/// # Errors
///
/// What the system says; the daemon refuses to run then, as a crash could leak secrets.
pub fn keep_memory_private() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{DumpableBehavior, set_dumpable_behavior};

        set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    }
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};

        let none = Rlimit {
            current: Some(0),
            maximum: Some(0),
        };
        setrlimit(Resource::Core, none).map_err(io::Error::from)
    }
    #[cfg(windows)]
    asya_drive_portable::windows::write_no_crash_reports()
}

/// How long the bus may take to say whether systemd is there.
#[cfg(target_os = "linux")]
const LOOK: std::time::Duration = std::time::Duration::from_secs(5);

/// For the AppImage, which no systemd unit starts: what `NoNewPrivileges=yes` does in the unit of the packages. This thread, those
/// it starts and every program they start can gain no rights from then on. Blocks at most five seconds. Call this
/// before the runtime's threads exist.
///
/// It does so only where the user's systemd is on the bus `session` leads to. There the daemon starts nothing itself: systemd starts the window
/// and the browser, and the bus the program that mounts. Without systemd the window is a child of the daemon, and it is an
/// AppImage too, which mounts itself with the setuid `fusermount3`: it would not open.
#[cfg(target_os = "linux")]
pub fn gain_no_rights(session: zbus::connection::Builder<'static>) {
    match systemd_is_there(session) {
        Ok(true) => {
            if let Err(problem) = rustix::thread::set_no_new_privs(true) {
                tracing::warn!(error = %problem, "the daemon keeps the right to start setuid programs");
            }
        }
        Ok(false) => tracing::info!(
            "there is no systemd to start the window; the daemon keeps the right to start setuid programs"
        ),
        Err(problem) => tracing::warn!(
            error = %asya_drive_log::chain(&*problem),
            "the daemon keeps the right to start setuid programs"
        ),
    }
}

/// Whether the user's systemd is on the bus: what decides who starts the window too (`asya_drive_desktop`).
#[cfg(target_os = "linux")]
fn systemd_is_there(
    session: zbus::connection::Builder<'static>,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let look = async {
            let connection = session.build().await?;
            let name = zbus::names::BusName::from_static_str("org.freedesktop.systemd1")?;
            let there = zbus::fdo::DBusProxy::new(&connection)
                .await?
                .name_has_owner(name)
                .await?;
            Ok::<_, zbus::Error>(there)
        };
        Ok(tokio::time::timeout(LOOK, look).await??)
    })
}
