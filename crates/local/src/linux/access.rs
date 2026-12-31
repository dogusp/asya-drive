//! Who may do what with a file, and what else is kept with it: permissions, groups, access lists and
//! the user's own attributes.

use std::{fs::File, os::fd::OwnedFd};

use rustix::{
    fs::{Gid, Mode, OFlags, XattrFlags},
    io::Errno,
};

use super::stat::proc_path;
use crate::{
    error::{During as _, Error, Unexpected},
    name::Name,
    stat::Stat,
};

const ACCESS_LIST: &str = "system.posix_acl_access";
/// The longest extended attribute Linux keeps.
const ATTRIBUTE_MAX: usize = 64 * 1024;

/// The access list of an open file, `None` when it has none; an error when that is not known.
pub(crate) fn access_list(path: &str) -> Result<Option<Vec<u8>>, Errno> {
    match attribute(path, ACCESS_LIST) {
        Ok(list) => Ok(Some(list)),
        Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(None),
        Err(errno) => Err(errno),
    }
}

fn attribute(path: &str, name: impl rustix::path::Arg) -> Result<Vec<u8>, Errno> {
    let mut value = Vec::with_capacity(ATTRIBUTE_MAX);
    rustix::fs::getxattr(path, name, rustix::buffer::spare_capacity(&mut value))?;
    Ok(value)
}

/// Gives `file` the permissions a file the user creates in `dir` gets: from the umask, or from the
/// folder's default access list. A nameless file is created there to ask the system itself.
pub(crate) fn access_of_a_new_file(dir: &OwnedFd, _name: &Name, file: &File) -> Result<(), Error> {
    let everybody = Mode::from_raw_mode(0o666);
    let sample = rustix::fs::openat(
        dir,
        c".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        everybody,
    );
    match sample {
        Ok(sample) => {
            let from = Stat::of(&sample).during("read a new file's permissions")?;
            copy_access(&from, &proc_path(&sample), file, || ()).map(drop)
        }
        // Without nameless files (or a way to make one) the file stays readable only by the user.
        Err(Errno::OPNOTSUPP | Errno::ISDIR | Errno::INVAL) => Ok(()),
        Err(errno) => Err(Error::os("create a file", errno)),
    }
}

/// Gives `file` the permissions, the group, the access list and the user's own attributes of the
/// file `name` in `dir`; whether some of it could not be copied.
pub(crate) fn access_of(dir: &OwnedFd, name: &Name, file: &File) -> Result<bool, Error> {
    let old = rustix::fs::openat(
        dir,
        name.as_os_str(),
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::NOENT => Error::Changed(Unexpected::Gone),
        errno => Error::os("open the file to replace", errno),
    })?;
    let from = Stat::of(&old).during("read the file to replace")?;
    let path = proc_path(&old);
    let mut all = true;
    let whole_access = copy_access(&from, &path, file, || {
        all = copy_attributes(&path, file);
    })?;
    Ok(!whole_access || !all)
}

/// Whether the group and the access list were copied. When one cannot be, only the user keeps
/// permissions: whom the group or the list kept out would otherwise count as "others", who may be
/// allowed more. `attributes` copies what else is kept with the file, while the user may write to it: the old file
/// may allow not even that, and then the system takes no attribute any more.
fn copy_access(
    from: &Stat,
    path: &str,
    file: &File,
    attributes: impl FnOnce(),
) -> Result<bool, Error> {
    let set = |mode| {
        rustix::fs::fchmod(file, Mode::from_raw_mode(mode)).during("set a file's permissions")
    };
    // Nobody else gets in while they are changed.
    set(0o600)?;
    let to = Stat::of(file).during("read a temporary file")?;
    let group = from.owner.gid == to.owner.gid
        || rustix::fs::fchown(file, None, Some(Gid::from_raw(from.owner.gid))).is_ok();
    let list = access_list(path);
    let mut mode = from.mode & 0o777;
    let known = matches!(list, Ok(None)) || (group && matches!(list, Ok(Some(_))));
    if !group || !known {
        mode &= 0o700;
    }
    // A list the folder gave it goes first: with one, the group's permissions mean something else.
    match rustix::fs::fremovexattr(file, ACCESS_LIST) {
        Ok(()) | Err(Errno::NODATA | Errno::OPNOTSUPP) => {}
        Err(errno) => return Err(Error::os("set a file's permissions", errno)),
    }
    attributes();
    let mut whole = group && known;
    match list {
        Ok(Some(list)) if whole => {
            // The list holds the permissions too.
            if rustix::fs::fsetxattr(file, ACCESS_LIST, &list, XattrFlags::empty()).is_err() {
                whole = false;
            }
        }
        _ => set(mode)?,
    }
    Ok(whole)
}

/// Copies the `user.` attributes (tags, comments, where a file came from); whether all of them.
fn copy_attributes(path: &str, file: &File) -> bool {
    let mut names = Vec::with_capacity(ATTRIBUTE_MAX);
    match rustix::fs::listxattr(path, rustix::buffer::spare_capacity(&mut names)) {
        Ok(_) => {}
        Err(Errno::OPNOTSUPP) => return true,
        Err(_) => return false,
    }
    names
        .split(|byte| *byte == 0)
        .filter(|name| name.starts_with(b"user."))
        .fold(true, |all, name| {
            let copied = attribute(path, name)
                .and_then(|value| rustix::fs::fsetxattr(file, name, &value, XattrFlags::empty()));
            all & copied.is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_that_cannot_be_kept_leaves_the_file_to_its_user() {
        let old = tempfile::NamedTempFile::new().unwrap();
        let path = proc_path(old.as_file());
        let mut from = Stat::of(old.as_file()).unwrap();
        // Everybody may read it, but not the group.
        from.mode = 0o4704;
        let copy = |from: &Stat| {
            let new = tempfile::tempfile().unwrap();
            let whole = copy_access(from, &path, &new, || ()).unwrap();
            (whole, Stat::of(&new).unwrap().mode)
        };
        assert_eq!(copy(&from), (true, 0o704));
        // A group the user is not in (the tests do not run as root).
        from.owner.gid = 65_533;
        assert_eq!(copy(&from), (false, 0o700));
    }
}
