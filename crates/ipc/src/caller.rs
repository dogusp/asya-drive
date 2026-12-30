//! Who may call the daemon (ARCHITECTURE §4, "Who may call"): what holds on every system. How a caller is told
//! apart is each system's own ([`CallerPolicy`](crate::CallerPolicy)).

/// The programs of ours that may make the "own" calls, by file name, in the folder of the
/// daemon's own executable.
pub const OWN_PROGRAMS: [&str; 2] = ["asya-drive", "asya-drive-cli"];

/// An admitted caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admitted {
    /// Our own window or CLI.
    Own,
    /// Another unsandboxed program of the user.
    Other,
}
