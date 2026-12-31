//! Process protections the daemon takes before anything else (ARCHITECTURE §12).

use std::io;

/// Keeps what the process has in memory, tokens among it, out of what the system writes when it crashes, and on
/// Linux from other programs of the user too. Call this once, at start, before any secret is in memory.
///
/// On Linux it marks the process as not dumpable (`prctl(PR_SET_DUMPABLE, 0)`). A crash then leaves
/// no core dump for systemd-coredump or ABRT to keep or upload, other processes of the same user
/// cannot attach to it with `ptrace`, and its `/proc/<pid>` files belong to root, so its memory and
/// environment cannot be read through them. The systemd unit adds `LimitCORE=0` on top. The kernel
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

        set_dumpable_behavior(DumpableBehavior::NotDumpable).map_err(io::Error::from)
    }
    #[cfg(target_os = "macos")]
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
