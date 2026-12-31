//! Who may do what with a file, and what else is kept with it: permissions, the group, access lists and
//! extended attributes (tags, comments).

use std::{fs::File, os::fd::OwnedFd, sync::OnceLock};

use rustix::{
    fs::{Gid, Mode, OFlags, XattrFlags},
    io::Errno,
};

use super::{calls::QUARANTINE, lists};
use crate::{
    error::{During as _, Error, Unexpected},
    name::Name,
    name::TempName,
    stat::Stat,
};

/// The longest attribute that is copied. A tag or a comment has some hundred bytes; what is longer was put
/// there by a program that keeps a part of the content in it.
const ATTRIBUTE_MAX: usize = 16 * 1024 * 1024;
/// The room for the names of a file's attributes.
const NAMES_MAX: usize = 256 * 1024;

/// What the system writes about a file itself: it belongs to the old content, or cannot be written.
const THE_SYSTEMS: [&[u8]; 3] = [
    QUARANTINE.as_bytes(),
    b"com.apple.macl",
    b"com.apple.provenance",
];

/// Gives `file` the permissions a file the user creates in `dir` gets: from the umask, and from the
/// folder's access list when that hands something down.
pub(crate) fn access_of_a_new_file(dir: &OwnedFd, _name: &Name, file: &File) -> Result<(), Error> {
    let handed = lists::of_open(dir)
        .during("read a folder's permissions")?
        .filter(lists::List::is_handed_down);
    if handed.is_some() {
        // What exactly a new file gets of it the system says itself: with an empty one of ours, which is
        // there for a moment only.
        let name = TempName::new()?;
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let sample = rustix::fs::openat(dir, name.as_name().as_os_str(), flags, mode)
            .during("create a file")?;
        let list = lists::of_open(&sample);
        super::remove(dir, name.as_name()).during("remove a temporary file")?;
        let list = list.during("read a new file's permissions")?;
        lists::set(file, list.as_ref()).during("set a file's permissions")?;
    }
    set_mode(file, 0o666 & !umask())
}

/// What the user's new files are not allowed. It can only be read by changing it; for that moment it is
/// the strictest there is.
fn umask() -> u32 {
    static UMASK: OnceLock<u32> = OnceLock::new();
    *UMASK.get_or_init(|| {
        let mask = rustix::process::umask(Mode::RWXG | Mode::RWXO);
        rustix::process::umask(mask);
        mask.bits().into()
    })
}

fn set_mode(file: &File, mode: u32) -> Result<(), Error> {
    #[allow(clippy::cast_possible_truncation, reason = "a mode has twelve bits")]
    rustix::fs::fchmod(file, Mode::from_raw_mode(mode as u16)).during("set a file's permissions")
}

/// Gives `file` the permissions, the group, the access list and the attributes of the file `name` in
/// `dir`; whether some of it could not be copied.
pub(crate) fn access_of(dir: &OwnedFd, name: &Name, file: &File) -> Result<bool, Error> {
    let old = match super::open_regular(dir, name.as_os_str()) {
        Ok(old) => old,
        Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
        // A link has the name now.
        Err(Errno::LOOP) => return Err(Error::Changed(Unexpected::Other)),
        // The user may not read it: then only they keep the new one.
        Err(Errno::ACCESS | Errno::PERM) => {
            let from = Stat::at(dir, name.as_os_str()).during("read the file to replace")?;
            set_mode(file, from.mode & 0o700)?;
            return Ok(true);
        }
        Err(errno) => return Err(Error::os("open the file to replace", errno)),
    };
    let mut all = true;
    let whole_access = copy_access(&old, file, || {
        all = copy_attributes(&old, file);
    })?;
    Ok(!whole_access || !all)
}

/// Whether the group and the access list were copied. When one cannot be, only the user keeps
/// permissions: whom the group or the list kept out would otherwise count as "others", who may be
/// allowed more. `attributes` copies what else is kept with the file, while the user may write to it: the old file, or
/// its list, may allow not even that, and then the system takes no attribute any more.
fn copy_access(old: &OwnedFd, file: &File, attributes: impl FnOnce()) -> Result<bool, Error> {
    let from = Stat::of(old).during("read the file to replace")?;
    // Nobody else gets in while they are changed.
    set_mode(file, 0o600)?;
    let to = Stat::of(file).during("read a temporary file")?;
    let group = from.owner.gid == to.owner.gid
        || rustix::fs::fchown(file, None, Some(Gid::from_raw(from.owner.gid))).is_ok();
    attributes();
    // A file of ours has no list yet.
    let list = match lists::of_open(old) {
        Ok(None) => true,
        Ok(Some(list)) => group && lists::set(file, Some(&list)).is_ok(),
        Err(_) => false,
    };
    let whole = group && list;
    set_mode(file, from.mode & if whole { 0o777 } else { 0o700 })?;
    Ok(whole)
}

/// Copies the extended attributes (tags, comments, what programs keep there); whether all of them. What the
/// system says of the old content is left.
fn copy_attributes(old: &OwnedFd, file: &File) -> bool {
    let mut names = Vec::with_capacity(NAMES_MAX);
    match rustix::fs::flistxattr(old, rustix::buffer::spare_capacity(&mut names)) {
        Ok(_) => {}
        Err(Errno::NOTSUP | Errno::OPNOTSUPP) => return true,
        Err(_) => return false,
    }
    names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty() && !THE_SYSTEMS.contains(name))
        .fold(true, |all, name| {
            let copied = attribute(old, name)
                .and_then(|value| rustix::fs::fsetxattr(file, name, &value, XattrFlags::empty()));
            all & copied.is_ok()
        })
}

fn attribute(old: &OwnedFd, name: &[u8]) -> Result<Vec<u8>, Errno> {
    let size = rustix::fs::fgetxattr_query(old, name)?;
    if size > ATTRIBUTE_MAX {
        return Err(Errno::TOOBIG);
    }
    let mut value = Vec::with_capacity(size);
    if size > 0 {
        // One that has grown since is an error, and not half copied.
        rustix::fs::fgetxattr(old, name, rustix::buffer::spare_capacity(&mut value))?;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt as _, process::Command};

    use super::*;

    fn chmod(change: &[&str], path: &std::path::Path) {
        let done = Command::new("/bin/chmod").args(change).arg(path).status();
        assert!(done.unwrap().success());
    }

    #[test]
    fn a_new_version_keeps_what_the_old_one_had() {
        let folder = tempfile::tempdir().unwrap();
        let dir = OwnedFd::from(File::open(folder.path()).unwrap());
        let path = folder.path().join("old");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
        chmod(&["+a", "everyone allow read"], &path);
        let old = File::open(&path).unwrap();
        let none = XattrFlags::empty();
        rustix::fs::fsetxattr(&old, "user.tag", b"red", none).unwrap();
        rustix::fs::fsetxattr(&old, "user.empty", b"", none).unwrap();
        rustix::fs::fsetxattr(&old, QUARANTINE, b"0081;0;x;", none).unwrap();
        let new = tempfile::tempfile_in(folder.path()).unwrap();
        assert!(!access_of(&dir, &Name::from_disk("old").unwrap(), &new).unwrap());
        assert_eq!(Stat::of(&new).unwrap().mode, 0o640);
        assert!(lists::of_open(&new).unwrap().is_some());
        let new = OwnedFd::from(new);
        assert_eq!(attribute(&new, b"user.tag").unwrap(), b"red");
        assert_eq!(attribute(&new, b"user.empty").unwrap(), b"");
        assert!(attribute(&new, QUARANTINE.as_bytes()).is_err());
    }

    #[test]
    fn the_tags_of_a_file_nobody_may_write_to_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        let dir = OwnedFd::from(File::open(folder.path()).unwrap());
        let path = folder.path().join("old");
        std::fs::write(&path, "old").unwrap();
        let old = File::open(&path).unwrap();
        rustix::fs::fsetxattr(&old, "user.tag", b"red", XattrFlags::empty()).unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o444)).unwrap();
        let new = tempfile::tempfile_in(folder.path()).unwrap();
        assert!(!access_of(&dir, &Name::from_disk("old").unwrap(), &new).unwrap());
        assert_eq!(Stat::of(&new).unwrap().mode, 0o444);
        assert_eq!(attribute(&OwnedFd::from(new), b"user.tag").unwrap(), b"red");
    }

    #[test]
    fn a_new_file_gets_what_its_folder_hands_down() {
        let folder = tempfile::tempdir().unwrap();
        let dir = OwnedFd::from(File::open(folder.path()).unwrap());
        let list = |file: &File| lists::of_open(file).unwrap().is_some();
        let name = |name: &str| Name::from_disk(name).unwrap();
        let plain = super::super::create_new(&dir, &name("plain")).unwrap();
        assert_eq!(Stat::of(&plain).unwrap().mode, 0o600);
        access_of_a_new_file(&dir, &name("a"), &plain).unwrap();
        let usual = File::create(folder.path().join("usual")).unwrap();
        assert_eq!(
            Stat::of(&plain).unwrap().mode,
            Stat::of(&usual).unwrap().mode
        );
        assert!(!list(&plain));

        chmod(&["+a", "everyone allow read,file_inherit"], folder.path());
        let shared = super::super::create_new(&dir, &name("shared")).unwrap();
        assert!(!list(&shared), "others could read it while it is written");
        access_of_a_new_file(&dir, &name("a"), &shared).unwrap();
        assert!(list(&shared));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 3);
    }
}
