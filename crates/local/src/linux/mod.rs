//! Linux: file descriptors, `openat2` and `statx`, renames that exchange or replace nothing, leases,
//! and the freedesktop.org trash.

mod access;
mod beneath;
mod calls;
mod disks;
mod filesystem;
mod lease;
mod names;
mod owners;
mod people;
mod places;
mod stat;
mod trash;

pub(crate) use std::os::fd::{AsFd as AsOpen, BorrowedFd as Borrowed, OwnedFd as Open};

pub(crate) use access::{access_of, access_of_a_new_file};
pub(crate) use beneath::{Beneath, readable};
pub(crate) use calls::rename_new;
pub(crate) use calls::*;
pub(crate) use disks::Disks;
pub(crate) use lease::{Lease, disk_uuid};
pub(crate) use names::*;
pub(crate) use owners::{refuse_people, unreadable_folder};
pub(crate) use places::places;
pub(crate) use rustix::io::Errno;
pub(crate) use stat::{DeviceId, Owner, Volume};

pub(crate) use crate::unix::*;

/// What `item` has open, to be handed on more than once.
pub(crate) fn borrow(item: &impl AsOpen) -> Borrowed<'_> {
    item.as_fd()
}

/// Whether files get another `ctime` when the folder they are in is moved.
pub(crate) const A_MOVE_TOUCHES_WHAT_IS_INSIDE: bool = false;
