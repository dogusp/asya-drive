//! Files on demand on macOS, through Apple's File Provider (ARCHITECTURE §7).
//!
//! macOS owns the folder a person sees, below `~/Library/CloudStorage`, and keeps a copy of its own of what is in it. So
//! that folder is never the sync folder. The files the engine syncs are in a storage folder of ours, as on Linux, with
//! the same marks; the system's copy is only another program that reads and writes there, through this crate. On APFS
//! a content that goes from one to the other is a clone, which takes no space.
//!
//! ```text
//!   Finder, programs                  Asya Drive's extension          the daemon
//!   ~/Library/CloudStorage/...  <-->  (sandboxed, holds nothing) <--> View --> storage folder <--> engine <--> drive
//! ```
//!
//! - [`Storage`] is the storage folder: marks, fetches, and the engine's [`Placeholders`](asya_drive_engine::Placeholders).
//! - [`View`] answers the extension: which items there are, their contents, and what programs did to them.
//! - `index` remembers by which number the system knows each item, and what it has been told.
//! - `message` is what the two processes say to each other; the Swift side is `macos/file-provider`.
//! - `macos` is the connection and what only the system can do.
//!
//! All that decides something is here and runs on Linux too, so its tests do. The extension only passes on.
//!
//! # Never lose a file
//!
//! - The system is told "done" only when a content is on the disk in the storage folder. Whatever ends in the middle was not
//!   done, the system asks again, and each request can be done twice.
//! - A content that was made from another version than the one that is here never replaces it: both are kept.
//! - Something is deleted for a program only if the system had been told of everything that goes with it.
//! - Space is given back only after the system gave up its copy, which it refuses while that has an edit we don't know.
//! - Without the daemon the extension answers that the server cannot be reached, and the system keeps everything and asks
//!   again. It never says that something is gone.

#![cfg(unix)]

mod files;
mod index;
#[cfg(target_os = "macos")]
pub mod macos;
mod mark;
pub mod message;
mod storage;
mod view;

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests;

pub use index::IndexError;
pub use mark::{ATTRIBUTE, Mark, OURS, damage, mark_of, open_content, take_mark_away};
pub use storage::{Contents, Fetching, Held, Storage, ToTrash};
pub use view::{NotEvicted, Outside, Reply, Resolved, View};
