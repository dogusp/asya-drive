//! Whose a folder is, and who else can write to something of the user's.

use std::{io, os::windows::io::AsHandle, path::Path};

use asya_drive_portable::windows::{Access, Entry, access, user};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, READ_CONTROL, WRITE_DAC,
    WRITE_OWNER,
};

use super::{Errno, open};
use crate::{
    check::{CheckError, Refusal},
    error::During as _,
    stat::Stat,
};

/// `winnt.h`: an entry that allows, one that forbids, and the mark of one that came from the folder above.
const ALLOWS: u8 = 0;
const FORBIDS: u8 = 1;
const FROM_ABOVE: u8 = 0x10;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// What lets somebody change a folder, or who may.
const WRITING: u32 = FILE_ADD_FILE
    | FILE_ADD_SUBDIRECTORY
    | FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_ALL
    | GENERIC_WRITE;

/// The machine's administrators.
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// Who has signed in, and who is a user of this computer: what Windows lets write in every folder of a disk that
/// is not the system's.
const PEOPLE_HERE: [&str; 2] = ["S-1-5-11", "S-1-5-32-545"];

/// Whether `who` can write everywhere anyway, or is the user under another name: Windows itself and its services,
/// administrators, the user's own programs in a sandbox, and whoever makes or owns a file, for that file.
fn is_no_other(who: &str, mine: &str) -> bool {
    const SYSTEM: [&str; 6] = [
        "S-1-5-18",
        "S-1-5-19",
        "S-1-5-20",
        ADMINISTRATORS,
        "S-1-3-0",
        "S-1-3-4",
    ];
    who == mine
        || SYSTEM.contains(&who)
        || ["S-1-5-80-", "S-1-15-2-", "S-1-15-3-"]
            .iter()
            .any(|kind| who.starts_with(kind))
        || (who.starts_with("S-1-5-21-")
            && ["-500", "-512", "-519"]
                .iter()
                .any(|role| who.ends_with(role)))
}

/// Whether somebody else can write to the open folder `item`.
///
/// On a disk besides the system's every folder is, as Windows sets it up, open to all users of the computer. That
/// is so for the user's other files there too, so it is taken for their choice. What was allowed on the folder
/// itself, or to anybody else, is not.
pub(crate) fn others_can_write(item: impl AsHandle, _stat: &Stat) -> Result<bool, Errno> {
    let how = open::How {
        access: READ_CONTROL,
        share: open::ALL,
        options: 0,
    };
    let item = open::again(item, &how)?;
    Ok(can_write(&access(item.as_handle())?, &user()?))
}

fn can_write(access: &Access, mine: &str) -> bool {
    let others = |entry: &Entry| {
        let is_usual = entry.flags & FROM_ABOVE != 0 && PEOPLE_HERE.contains(&entry.who.as_str());
        match entry.kind {
            FORBIDS => false,
            ALLOWS => entry.mask & WRITING != 0 && !is_no_other(&entry.who, mine) && !is_usual,
            // One with a condition: nobody here can say when it holds.
            _ => entry.mask & WRITING != 0,
        }
    };
    !is_no_other(&access.owner, mine)
        || access
            .entries
            .as_ref()
            .is_none_or(|entries| entries.iter().any(others))
}

fn is_mine(owner: &str, mine: &str) -> bool {
    // What a program with an administrator's rights makes belongs to the administrators.
    owner == mine || owner == ADMINISTRATORS
}

fn access_at(path: &Path) -> io::Result<Access> {
    let folder = open::item(path, READ_CONTROL)?;
    access(folder.as_handle())
}

/// Why the folder `path` cannot be opened by the user.
pub(crate) fn unreadable_folder(path: &Path) -> Refusal {
    match (access_at(path), user()) {
        (Ok(access), Ok(mine)) if !is_mine(&access.owner, &mine) => Refusal::NotYours,
        _ => Refusal::NotWritable,
    }
}

/// Who owns the folder, and who can change it. When the folder is `new` it is made for the user alone. Those above
/// it are not asked: a folder that somebody puts in the root's place is not taken for it, and nothing on the way
/// is followed.
pub(crate) fn refuse_people(path: &Path, _stat: &Stat, new: bool) -> Result<(), CheckError> {
    if new {
        return Ok(());
    }
    let what = "read a folder's permissions";
    let (access, mine) = (access_at(path).during(what)?, user().during(what)?);
    if !is_mine(&access.owner, &mine) {
        return Err(Refusal::NotYours.into());
    }
    if can_write(&access, &mine) {
        return Err(Refusal::OthersWrite.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "S-1-5-21-1-2-3-1001";

    fn entry(kind: u8, flags: u8, mask: u32, who: &str) -> Entry {
        Entry {
            kind,
            flags,
            mask,
            who: who.to_owned(),
        }
    }

    fn judged(owner: &str, entries: Vec<Entry>) -> bool {
        let access = Access {
            owner: owner.to_owned(),
            entries: Some(entries),
        };
        can_write(&access, ME)
    }

    #[test]
    fn who_else_can_write_is_known() {
        let full = 0x1F_01FF;
        let modify = 0x13_01BF;
        let read = 0x12_00A9;
        // A folder in the user's own.
        let usual = || {
            ["S-1-5-18", ADMINISTRATORS, ME]
                .map(|who| entry(ALLOWS, 0x13, full, who))
                .to_vec()
        };
        assert!(!judged(ME, usual()));
        assert!(!judged(ADMINISTRATORS, usual()));
        let with = |more: Entry| judged(ME, usual().into_iter().chain([more]).collect());
        // As Windows sets up a second disk.
        assert!(!with(entry(ALLOWS, FROM_ABOVE, modify, "S-1-5-11")));
        assert!(with(entry(ALLOWS, 0, modify, "S-1-5-11")));
        // Everybody, also without an account; and somebody by name.
        for who in ["S-1-1-0", "S-1-5-7", "S-1-5-21-1-2-3-1002"] {
            assert!(with(entry(ALLOWS, FROM_ABOVE, modify, who)), "{who}");
            assert!(!with(entry(ALLOWS, 0, read, who)), "{who}");
            assert!(!with(entry(FORBIDS, 0, full, who)), "{who}");
        }
        assert!(with(entry(9, 0, modify, "")));
        assert!(judged("S-1-5-21-1-2-3-1002", usual()));
        let open = Access {
            owner: ME.to_owned(),
            entries: None,
        };
        assert!(can_write(&open, ME));
    }

    #[test]
    fn a_folder_of_the_users_is_the_users() {
        let folder = tempfile::tempdir().unwrap();
        let open = open::open_folder(folder.path()).unwrap();
        let stat = Stat::of(&open).unwrap();
        assert!(refuse_people(folder.path(), &stat, false).is_ok());
        assert!(!others_can_write(&open, &stat).unwrap());
    }
}
