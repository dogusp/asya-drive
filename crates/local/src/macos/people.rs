//! Whose a folder is, and who else can write to something of the user's.

#![allow(
    unsafe_code,
    reason = "macOS' list of users has no safe interface; each block says why it is sound"
)]

use std::{ffi::CStr, os::fd::AsFd, path::Path, sync::Mutex};

use rustix::io::Errno;

use super::lists::{self, List};
use crate::{
    check::{CheckError, Refusal},
    error::{During as _, Error},
    stat::Stat,
};

/// The first number of people's own accounts.
const FIRST_PERSON: u32 = 500;
/// The groups `wheel` and `admin`: who is in one of them can become `root` with their own password, so they
/// count as `root` does.
const ADMINISTRATORS: [u32; 2] = [0, 80];

/// Whether somebody other than the user and `root` can write to the open `item`.
pub(crate) fn others_can_write(item: impl AsFd, stat: &Stat) -> Result<bool, Errno> {
    Ok(can_write(stat, lists::of_open(item)?.as_ref()))
}

fn can_write(stat: &Stat, list: Option<&List>) -> bool {
    let mine = rustix::process::getuid().as_raw();
    stat.mode & 0o2 != 0
        || (stat.mode & 0o20 != 0 && !is_mine_alone(stat.owner.gid))
        || list.is_some_and(|list| list.lets_others_write(mine))
}

/// Why the folder `path` cannot be opened by the user.
pub(crate) fn unreadable_folder(path: &Path) -> Refusal {
    let mine = rustix::process::getuid().as_raw();
    match Stat::at_path(path) {
        Ok(stat) if stat.owner.uid != mine => Refusal::NotYours,
        _ => Refusal::NotWritable,
    }
}

/// Who owns the folder, and who can change it or one above it. `stat` is the folder's own, or, when
/// the folder is `new`, that of the one it will be created in.
pub(crate) fn refuse_people(path: &Path, stat: &Stat, new: bool) -> Result<(), CheckError> {
    let mine = rustix::process::getuid().as_raw();
    let others_can_write = |stat: &Stat, path: &Path| -> Result<bool, Error> {
        let list = lists::at(path).during("read a folder's permissions")?;
        Ok(can_write(stat, list.as_ref()))
    };
    if !new && stat.owner.uid != mine {
        return Err(Refusal::NotYours.into());
    }
    if !new && others_can_write(stat, path)? {
        return Err(Refusal::OthersWrite.into());
    }
    for folder in path.ancestors().skip(usize::from(!new)) {
        let stat = Stat::at_path(folder).during("read a folder")?;
        if stat.owner.uid != mine && stat.owner.uid != 0 {
            return Err(Refusal::OthersAbove.into());
        }
        let sticky = stat.mode & 0o1000 != 0 && stat.owner.uid == 0;
        if !sticky && others_can_write(&stat, folder)? {
            return Err(Refusal::OthersAbove.into());
        }
    }
    Ok(())
}

/// Whether nobody but the user, and who can become `root` anyway, is in the group `gid`. Every person who
/// has an account is in `staff`, so on a Mac with one account that is the user's alone.
fn is_mine_alone(gid: u32) -> bool {
    if ADMINISTRATORS.contains(&gid) {
        return true;
    }
    let mine = rustix::process::getuid().as_raw();
    others(mine).is_some_and(|others| others.iter().all(|groups| !groups.contains(&gid)))
}

/// The groups of every other person with an account here; `None` when that is not known.
fn others(mine: u32) -> Option<Vec<Vec<u32>>> {
    /// The list of users is read with one position for the whole program.
    static READING: Mutex<()> = Mutex::new(());
    let _reading = READING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut all = Vec::new();
    let mut is_listed = false;
    // SAFETY: only this function reads the list, one caller at a time.
    unsafe { libc::setpwent() };
    let whole = loop {
        // SAFETY: as above. What it gives is valid until the next call of the kind.
        let Some(user) = (unsafe { libc::getpwent().as_ref() }) else {
            break true;
        };
        is_listed |= user.pw_uid == mine;
        if user.pw_uid < FIRST_PERSON || user.pw_uid == mine {
            continue;
        }
        // Accounts of the system's have high numbers too: `nobody` is -2.
        if user.pw_uid.cast_signed() < 0 {
            continue;
        }
        // SAFETY: a user always has a name, which ends with a NUL and is not changed before the next call.
        let name = unsafe { CStr::from_ptr(user.pw_name) }.to_owned();
        match groups_of(&name, user.pw_gid) {
            Some(groups) => all.push(groups),
            None => break false,
        }
    };
    // SAFETY: as above.
    unsafe { libc::endpwent() };
    (whole && is_listed).then_some(all)
}

/// The groups the user called `name` is in, `first` their own.
fn groups_of(name: &CStr, first: u32) -> Option<Vec<u32>> {
    let mut groups = vec![0_i32; 1024];
    let mut count = i32::try_from(groups.len()).ok()?;
    // SAFETY: the name ends with a NUL, and `count` says how much room there is; the call writes no more
    // than that, and how many it wrote.
    let result = unsafe {
        libc::getgrouplist(
            name.as_ptr(),
            first.cast_signed(),
            groups.as_mut_ptr(),
            &raw mut count,
        )
    };
    // Someone in more groups than there is room for may be in any.
    if result < 0 {
        return None;
    }
    groups.truncate(usize::try_from(count).ok()?);
    Some(groups.into_iter().map(i32::cast_unsigned).collect())
}

#[cfg(test)]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt as _, process::Command};

    use super::*;

    #[test]
    fn whoever_may_write_is_seen() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        let can = || {
            let open = std::fs::File::open(path).unwrap();
            let stat = Stat::of(&open).unwrap();
            let by_path = can_write(&stat, lists::at(path).unwrap().as_ref());
            assert_eq!(others_can_write(&open, &stat), Ok(by_path));
            by_path
        };
        let list = |change: &[&str]| {
            let done = Command::new("/bin/chmod").args(change).arg(path).status();
            assert!(done.unwrap().success());
        };
        assert!(!can());
        std::fs::set_permissions(path, Permissions::from_mode(0o757)).unwrap();
        assert!(can());
        std::fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
        // What every home folder has: it only keeps out.
        list(&["+a", "everyone deny delete"]);
        assert!(!can());
        list(&["+a", "everyone allow list,search"]);
        assert!(!can());
        list(&["+a", "everyone allow add_file"]);
        assert!(can());
        list(&["-N"]);
        assert!(!can());
        let me = String::from_utf8(
            Command::new("/usr/bin/id")
                .arg("-un")
                .output()
                .unwrap()
                .stdout,
        );
        list(&["+a", &format!("user:{} allow add_file", me.unwrap().trim())]);
        assert!(!can());
    }

    #[test]
    fn the_users_are_read() {
        let mine = rustix::process::getuid().as_raw();
        assert!(others(mine).is_some());
        assert!(others(4_000_000_000).is_none());
    }
}
