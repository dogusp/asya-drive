//! macOS: file descriptors and one name at a time, renames that exchange or replace nothing, the access
//! lists of its own kind, and the Trash. No program can keep another from writing to a file here.

mod access;
mod beneath;
mod calls;
mod disk;
mod disks;
mod lists;
mod names;
mod pages;
mod people;
mod places;
mod stat;
mod trash;

pub(crate) use std::os::fd::{AsFd as AsOpen, BorrowedFd as Borrowed, OwnedFd as Open};

pub(crate) use access::{access_of, access_of_a_new_file};
pub(crate) use beneath::{Beneath, readable};
pub(crate) use calls::*;
pub(crate) use disk::disk_uuid;
pub(crate) use disks::Disks;
pub(crate) use names::*;
pub(crate) use people::{others_can_write, refuse_people, unreadable_folder};
pub(crate) use places::places;
pub(crate) use rustix::io::Errno;
pub(crate) use stat::{DeviceId, Owner, Volume};
pub(crate) use trash::{
    hold, look_at_trashed, make_trash_folder, rename_from_path, rename_paths, take_to_the_trash,
    trash_is_there,
};

pub(crate) use crate::unix::{
    aside, can_change, create_folder, device_at, let_write, may_read, open_folder, open_regular,
    open_through_links, open_to_write, read_at, remove, resolved, room, room_at, without_aside,
    write_all_at,
};

/// What `item` has open, to be handed on more than once.
pub(crate) fn borrow(item: &impl AsOpen) -> Borrowed<'_> {
    item.as_fd()
}

/// Whether files get another `ctime` when the folder they are in is moved.
pub(crate) const A_MOVE_TOUCHES_WHAT_IS_INSIDE: bool = false;
