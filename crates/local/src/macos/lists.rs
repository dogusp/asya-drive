//! The access lists of macOS (`sys/acl.h`), which come beside the permissions of Unix and can allow more.

#![allow(
    unsafe_code,
    reason = "no crate wraps these calls; each block says why it is sound, and everything outside sees \
              safe functions"
)]

use std::{
    ffi::{CString, c_char, c_int, c_void},
    os::{
        fd::{AsFd, AsRawFd as _},
        unix::ffi::OsStrExt as _,
    },
    path::Path,
    ptr::{NonNull, null_mut},
};

use rustix::io::Errno;

use super::calls::last_error;

/// `ACL_TYPE_EXTENDED`, the only kind there is.
const EXTENDED: u32 = 0x100;
const FIRST_ENTRY: c_int = 0;
const NEXT_ENTRY: c_int = -1;
/// `ACL_EXTENDED_ALLOW`: an entry that lets somebody do something. The other kind keeps somebody out.
const ALLOW: c_int = 1;
/// What changes a file, or what is in a folder, or lets somebody change that: `ACL_WRITE_DATA`,
/// `ACL_DELETE`, `ACL_APPEND_DATA`, `ACL_DELETE_CHILD`, `ACL_WRITE_SECURITY` and `ACL_CHANGE_OWNER`.
const WRITES: [u32; 6] = [1 << 2, 1 << 4, 1 << 5, 1 << 6, 1 << 12, 1 << 13];
/// `ACL_ENTRY_FILE_INHERIT`: a new file in the folder gets the entry.
const FOR_NEW_FILES: u32 = 1 << 5;

unsafe extern "C" {
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_free(object: *mut c_void) -> c_int;
    fn acl_get_fd_np(fd: c_int, kind: u32) -> *mut c_void;
    fn acl_get_link_np(path: *const c_char, kind: u32) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, list: *mut c_void, kind: u32) -> c_int;
    fn acl_get_entry(list: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
    fn acl_get_permset(entry: *mut c_void, permissions: *mut *mut c_void) -> c_int;
    fn acl_get_perm_np(permissions: *mut c_void, permission: u32) -> c_int;
    fn acl_get_flagset_np(object: *mut c_void, flags: *mut *mut c_void) -> c_int;
    fn acl_get_flag_np(flags: *mut c_void, flag: u32) -> c_int;
    fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
    fn mbr_uid_to_uuid(uid: u32, uuid: *mut u8) -> c_int;
}

/// An access list, our own copy of it.
#[derive(Debug)]
pub(super) struct List(NonNull<c_void>);

impl Drop for List {
    fn drop(&mut self) {
        // SAFETY: the list came from one of the calls that give one to be freed, and nobody else has it.
        unsafe { acl_free(self.0.as_ptr()) };
    }
}

/// What a call that gives a list answered.
fn answered(list: *mut c_void) -> Result<Option<List>, Errno> {
    match NonNull::new(list) {
        Some(list) => Ok(Some(List(list))),
        None => match last_error() {
            // The file has none, or its disk has no lists.
            Errno::NOENT | Errno::NOTSUP | Errno::OPNOTSUPP => Ok(None),
            errno => Err(errno),
        },
    }
}

/// The access list of an open file or folder.
pub(super) fn of_open(item: impl AsFd) -> Result<Option<List>, Errno> {
    // SAFETY: the item is open for as long as it is borrowed.
    answered(unsafe { acl_get_fd_np(item.as_fd().as_raw_fd(), EXTENDED) })
}

/// The access list of what is at `path`, which is there.
pub(super) fn at(path: &Path) -> Result<Option<List>, Errno> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::INVAL)?;
    // SAFETY: the path ends with a NUL and lives until the call is over.
    answered(unsafe { acl_get_link_np(path.as_ptr(), EXTENDED) })
}

/// Gives an open file this access list, or none.
pub(super) fn set(item: impl AsFd, list: Option<&List>) -> Result<(), Errno> {
    let none;
    let list = if let Some(list) = list {
        list
    } else {
        // SAFETY: it takes a number and gives a list of its own.
        none = answered(unsafe { acl_init(0) })?.ok_or(Errno::NOMEM)?;
        &none
    };
    // SAFETY: the item is open and the list is whole for as long as they are borrowed; it is only read.
    match unsafe { acl_set_fd_np(item.as_fd().as_raw_fd(), list.0.as_ptr(), EXTENDED) } {
        0 => Ok(()),
        _ => Err(last_error()),
    }
}

impl List {
    /// Calls `look` with every entry until it says yes; whether it did.
    fn any(&self, mut look: impl FnMut(*mut c_void) -> bool) -> bool {
        let mut which = FIRST_ENTRY;
        loop {
            let mut entry = null_mut();
            // SAFETY: the list is whole; `entry` is written to and points into it as long as it lives.
            if unsafe { acl_get_entry(self.0.as_ptr(), which, &raw mut entry) } != 0 {
                return false;
            }
            if look(entry) {
                return true;
            }
            which = NEXT_ENTRY;
        }
    }

    /// Whether it lets somebody other than the user `uid` write. What cannot be read counts as if it did.
    pub(super) fn lets_others_write(&self, uid: u32) -> bool {
        let mut mine = [0; 16];
        // SAFETY: a UUID has 16 bytes, and there is room for them.
        let known = unsafe { mbr_uid_to_uuid(uid, mine.as_mut_ptr()) } == 0;
        self.any(|entry| {
            let (mut tag, mut permissions) = (0, null_mut());
            // SAFETY: the entry is one of this list, which lives; both answers are written to variables of
            // the right type, and what the second one points at is part of the list.
            let read = unsafe {
                acl_get_tag_type(entry, &raw mut tag) == 0
                    && acl_get_permset(entry, &raw mut permissions) == 0
            };
            if !read {
                return true;
            }
            tag == ALLOW
                && WRITES.iter().any(|permission| {
                    // SAFETY: the permissions are this entry's, read above.
                    unsafe { acl_get_perm_np(permissions, *permission) != 0 }
                })
                && !(known && whose(entry) == Some(mine))
        })
    }

    /// Whether a new file in the folder that has this list gets a part of it.
    pub(super) fn is_handed_down(&self) -> bool {
        self.any(|entry| {
            let mut flags = null_mut();
            // SAFETY: the entry is one of this list, which lives, and what is given for it is part of it.
            unsafe {
                acl_get_flagset_np(entry, &raw mut flags) != 0
                    || acl_get_flag_np(flags, FOR_NEW_FILES) != 0
            }
        })
    }
}

/// The UUID of the user or group an entry is about.
fn whose(entry: *mut c_void) -> Option<[u8; 16]> {
    // SAFETY: the entry is one of a list that lives. The answer is a UUID of its own, to be freed.
    let answer = NonNull::new(unsafe { acl_get_qualifier(entry) })?;
    // SAFETY: for both kinds of entries of these lists it is a `guid_t`: 16 bytes, of no alignment.
    let uuid = unsafe { answer.cast::<[u8; 16]>().read_unaligned() };
    // SAFETY: given above to be freed, and not used any more.
    unsafe { acl_free(answer.as_ptr()) };
    Some(uuid)
}
