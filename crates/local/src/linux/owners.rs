//! Whose a chosen folder is, and who can change it.

use std::path::Path;

use rustix::io::Errno;

use super::people::Groups;
use crate::{
    check::{CheckError, Refusal},
    error::{During as _, Error},
    stat::Stat,
};

/// Why the folder `path` cannot be opened by the user.
pub(crate) fn unreadable_folder(path: &Path) -> Refusal {
    let mine = rustix::process::getuid().as_raw();
    match Stat::at_path(path) {
        Ok(stat) if stat.owner.uid != mine => Refusal::NotYours,
        _ => Refusal::NotWritable,
    }
}

fn others_can_write(stat: &Stat, path: &Path, groups: &Groups) -> Result<bool, Error> {
    path.to_str()
        .map_or(Err(Errno::INVAL), |path| {
            groups.others_can_write(stat, path)
        })
        .during("read a folder's permissions")
}

/// Who owns the folder, and who can change it or one above it. `stat` is the folder's own, or, when
/// the folder is `new`, that of the one it will be created in.
pub(crate) fn refuse_people(path: &Path, stat: &Stat, new: bool) -> Result<(), CheckError> {
    let mine = rustix::process::getuid().as_raw();
    if !new && stat.owner.uid != mine {
        return Err(Refusal::NotYours.into());
    }
    let groups = Groups::read();
    if !new && others_can_write(stat, path, &groups)? {
        return Err(Refusal::OthersWrite.into());
    }
    for folder in path.ancestors().skip(usize::from(!new)) {
        let stat = Stat::at_path(folder).during("read a folder")?;
        if stat.owner.uid != mine && !groups.is_root(stat.owner.uid) {
            return Err(Refusal::OthersAbove.into());
        }
        let sticky = stat.mode & 0o1000 != 0 && groups.is_root(stat.owner.uid);
        if !sticky && others_can_write(&stat, folder, &groups)? {
            return Err(Refusal::OthersAbove.into());
        }
    }
    Ok(())
}
