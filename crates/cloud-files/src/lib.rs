//! Files on demand on Windows, through the Cloud Files API (ARCHITECTURE §7). It knows Windows and nothing of the
//! engine: `crates/core` joins the two.
//!
//! What is pure is compiled and tested on every system; what calls Windows is in `windows` and is there only.
//!
//! # What a file is
//!
//! A placeholder has an identity, up to 4 KiB of ours that Windows keeps with it: the [`Mark`]. **What decides is what is on
//! the disk, not the mark**: a file that was downloaded keeps its mark and is an ordinary file from the last byte on
//! ([`Marked`]). So no step has to follow the download that a crash could come before, and a mark on a file whose content
//! is here takes nothing away.
//!
//! # A download
//!
//! Windows asks (`FETCH_DATA`), once for everybody who waits. The content is kept beside the file until all of it is here
//! and its hash is right, and only then given to Windows. So a file never holds a part that nobody has checked, whatever
//! ends the download; what a crash leaves of the last step is of the right version, and
//! `Held::renew` drops it before the file stands for another one. Windows is told every ten seconds that it goes
//! on: without that it gives up after sixty. Microsoft describes `CfReportProviderProgress` for just this.
//!
//! # Holding a file
//!
//! With a handle that shares nothing, not with an oplock: an oplock would be broken by the next program that comes, in the
//! middle of what is done. A program that opens the file meanwhile is told that it is in use.
//!
//! # What Windows is not allowed
//!
//! To give space back by itself: it would do so for every file in sync, and the provider's own writes do not clear that
//! state. So `AUTO_DEHYDRATION_ALLOWED` is not set, and "Free up space" in Explorer is a wish ([`Pin::Free`]) that the engine
//! carries out after it has compared the content. Downloads that nobody asked for with `CfHydratePlaceholder` are blocked for
//! this process: our own scans and hashes never fetch.

#![cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "only the Windows part uses it; its tests run everywhere"
    )
)]

mod callers;
mod failure;
mod fetches;
mod mark;
mod pieces;
mod spool;
mod state;
#[cfg(windows)]
mod windows;

pub use callers::{Why, why};
pub use failure::FetchFailed;
pub use fetches::{Contents, Filling, Progress, Wanted};
pub use mark::{Mark, MarkProblem, Moment};
pub use state::{Marked, Pin, Seen};
#[cfg(windows)]
pub use windows::{
    Connection, Facts, Held, MayLose, NotDone, NotHeld, NotMade, NotUnregistered, NotWhole,
    Purpose, Refused, Root, Start, create, facts, is_recalled, is_registered, look, not_whole_in,
    pin, possible, set_pin, settle_folder, unregister,
};
