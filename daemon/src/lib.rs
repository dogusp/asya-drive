//! `asya-drived`, the Asya Drive daemon: it runs the core in the background and serves it to the
//! window and the command-line tool: over the D-Bus session bus on Linux, over a pipe or a socket on Windows
//! and a Mac (ARCHITECTURE §4, §8).
//!
//! The binary (`src/main.rs`) only wires these modules together; they are a library so that
//! their logic is tested on its own and the integration tests share the daemon's constants.
//!
//! - [`cli`]: the command line.
//! - [`exit`]: the exit statuses, which the systemd unit and scripts rely on.
//! - [`hardening`]: process protections taken at start (ARCHITECTURE §12).
//! - [`machine`]: this computer, for the sync folders: the folders that are never synced, its name.
//! - [`service`]: serving the interface until a signal or the end of the session.
//! - [`watch`]: starting the daemon again after an error, where the system has nothing for it.
//!
//! Logging is `asya-drive-log`'s, shared with the window and the command-line tool.

pub mod cli;
pub mod exit;
pub mod hardening;
pub mod machine;
pub mod service;
pub mod watch;

/// The daemon's version, as in its `Cargo.toml`; the `Version` property reports it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
