//! Windows: handles and one name at a time, renames that replace nothing, access lists, and the Recycle Bin.
//! Two names cannot be exchanged in one step here ([`exchange`]). While we hold a file without sharing it for
//! writing, no program can begin to write to it, and one that writes already refuses us.

mod access;
mod beneath;
mod bin;
mod calls;
mod clouds;
mod disk;
mod disks;
mod errno;
mod names;
mod open;
mod people;
mod places;
mod stat;

pub(crate) use std::os::windows::io::{
    AsHandle as AsOpen, BorrowedHandle as Borrowed, OwnedHandle as Open,
};

pub(crate) use access::{access_of, access_of_a_new_file};
pub(crate) use beneath::{Beneath, readable};
pub(crate) use bin::{hold, look_at_trashed, make_trash_folder, take_to_the_trash, trash_is_there};
pub(crate) use calls::*;
pub(crate) use clouds::clouds;
pub(crate) use disk::{disk_uuid, room, room_at};
pub(crate) use disks::Disks;
pub(crate) use errno::Errno;
pub(crate) use names::*;
pub(crate) use open::{folder_to_show, item_to_show, may_read, open_folder, open_through_links};
pub(crate) use people::{others_can_write, refuse_people, unreadable_folder};
pub(crate) use places::{places, resolved};
pub(crate) use stat::{DeviceId, Owner, Volume, device_at};

/// What `item` has open, to be handed on more than once.
pub(crate) fn borrow(item: &impl AsOpen) -> Borrowed<'_> {
    item.as_handle()
}

/// Whether files get another `ctime` when the folder they are in is moved. Those Windows was told of (files on demand)
/// do: outside the folder kept in sync they are ordinary files again.
pub(crate) const A_MOVE_TOUCHES_WHAT_IS_INSIDE: bool = true;
