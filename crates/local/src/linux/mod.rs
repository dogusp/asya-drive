//! Linux: file descriptors, `openat2` and `statx`, renames that exchange or replace nothing, leases,
//! and the freedesktop.org trash.

mod access;
mod beneath;
mod calls;
mod filesystem;
mod lease;
mod owners;
mod people;
mod stat;
pub(crate) mod trash;

pub(crate) use std::os::fd::{AsFd as AsOpen, BorrowedFd as Borrowed, OwnedFd as Open};

pub(crate) use access::{access_of, access_of_a_new_file};
pub(crate) use beneath::{Beneath, readable};
pub(crate) use calls::*;
pub(crate) use filesystem::{FileSystem, Kind};
pub(crate) use lease::{Asked, Lease, disk_uuid};
pub(crate) use owners::{refuse_people, unreadable_folder};
pub(crate) use rustix::io::Errno;
pub(crate) use stat::{Brief, Stat};

/// What `item` has open, to be handed on more than once.
pub(crate) fn borrow(item: &impl AsOpen) -> Borrowed<'_> {
    item.as_fd()
}
