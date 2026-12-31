//! Files on demand on Linux (ARCHITECTURE §7): a FUSE file system over a storage folder of ours. Everywhere else
//! this library is empty.
//!
//! The user's sync folder is the mount; the files lie in the storage folder, where the engine scans and writes.
//! What is an ordinary file there passes through. An **online-only** file is there as an empty file with a
//! [`Mark`]: the mount shows the size and the time of the mark, and opening it asks [`Contents`] for the content.
//!
//! # What holds
//!
//! - **The mark is the truth.** A file with a mark has no content, whatever lies in it. Content is written into
//!   the same file, so its inode number, permissions and other names stay, and it counts only from the moment the
//!   mark is taken off: one step, after everything is on the disk. A crash before it leaves an online-only file.
//! - **Whole files, when they are opened.** `open` waits until the whole content is there, or fails. A program never
//!   sees a part, zeros, two versions mixed, or a `SIGBUS` in a memory map.
//! - **Nothing waits for a fetch but who opened that file.** A waiting `open` holds no thread and no lock.
//! - **The engine changes a file only while it holds it** ([`Served::hold`]), and holds only a file nobody uses. Programs
//!   that come meanwhile wait, and then find what is there.
//! - **A mark that the database does not know changes nothing** ([`Contents::knows`]): the program gets an error, and the
//!   bytes stay. What comes into the storage from elsewhere goes through [`strip`] first.
//! - **Writing fetches first**, except when the file is cut to nothing: then the mark goes and nothing is fetched.
//! - **Looking at a folder fetches nothing.** Listing, `stat` and attributes never ask for content, and previews,
//!   search indexes and guesses of a file's type are refused (the module `callers`).
//! - **Nothing leaves the storage folder.** Every call is relative to an open folder or on an open file, and follows
//!   no symbolic link of the storage.
//!
//! # Who does what
//!
//! 1. The daemon calls [`raise_file_limit`] at its start. It opens the [`Storage`], and asks the mounting program for the mount through [`Mounter`]: its own
//!    `NoNewPrivileges=yes` keeps it from running the setuid `fusermount3`.
//! 2. [`serve`] answers the kernel until the folder is unmounted. [`start`] does both steps.
//! 3. To stop: [`Served::end`]. When it says that the folder is still in use, [`Served::write_back`] right before the
//!    process ends.

#![cfg(target_os = "linux")]

mod asking;
mod attributes;
mod beneath;
mod budget;
mod bus;
mod callers;
mod contents;
mod fetches;
mod files;
mod hold;
mod lease;
mod mark;
mod mounting;
mod mounts;
mod nodes;
mod place;
mod pool;
mod serve;
mod storage;
mod sys;

pub use bus::{
    MOUNT_INTERFACE, MOUNT_NAME, MOUNT_PATH, MOUNT_UNIT, MountFailed, MountRefused, Mounter,
    serve_mounts,
};
pub use callers::{Callers, Processes, Program, Why};
pub use contents::{Contents, FetchFailed, FileId, Keep, Place, State, Told, Wanted};
pub use fetches::{Filling, Progress};
pub use hold::{Held, NotDone, NotHeld, Purpose, Seen};
pub use mark::{
    ATTRIBUTE, Mark, MarkProblem, Marked, Moment, damage, open_content, read, set, set_unwritten,
    strip,
};
pub use mounting::{MountProblem, is_mounted, mount, unmount, unmount_all_of};
pub use mounts::{MountId, mounted_at, places_of};
pub use place::{NOTE, PlaceProblem, prepare};
pub use serve::{Finished, ServeProblem, Served, StartProblem, raise_file_limit, serve, start};
pub use storage::{Storage, StorageProblem};
