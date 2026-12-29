//! The disk of a sync folder, as the interface shows it: how much is free, whether it is connected,
//! what makes a trash on it; and opening something in the folder for the file manager.
//!
//! Everything here blocks, for a moment on a disk that answers: it runs in `spawn_blocking`.

use std::{
    ffi::OsString,
    fs::File,
    io,
    net::{IpAddr, UdpSocket},
    os::unix::ffi::OsStringExt as _,
    path::{Path, PathBuf},
};

use asya_drive_desktop::{TrashOf, trash_of};
use asya_drive_ipc::types::{ShowResult, Space, is_relative_path};
use rustix::{
    fs::{CWD, Mode, OFlags, openat},
    io::Errno,
};

use crate::env::Disks;

/// Less than this is little space on any disk: 2 GB, counted by 1024 as OneDrive does.
const LITTLE: u64 = 2 * 1024 * 1024 * 1024;

/// What is free for the user on a disk, and its size, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) free: u64,
    pub(crate) size: u64,
}

impl Room {
    /// The disk of `folder`, or of the folder it will be made in; `None` when it cannot be asked.
    pub(crate) fn of(folder: &Path) -> Option<Self> {
        let folder = folder.ancestors().find(|folder| folder.exists())?;
        let disk = rustix::fs::statvfs(folder).ok()?;
        Some(Self {
            free: disk.f_bavail.saturating_mul(disk.f_frsize),
            size: disk.f_blocks.saturating_mul(disk.f_frsize),
        })
    }

    /// Whether less than a tenth of the disk or 2 GB is free.
    pub(crate) fn is_low(self) -> bool {
        self.free < LITTLE || self.free < self.size / 10
    }

    /// Whether `needed` bytes fit.
    pub(crate) fn fits(self, needed: u64) -> Space {
        match self.free.checked_sub(needed) {
            None => Space::TooSmall,
            // A disk that has little space already gets no fuller by nothing.
            Some(_) if needed == 0 => Space::Fits,
            Some(free) if (Self { free, ..self }).is_low() => Space::Tight,
            Some(_) => Space::Fits,
        }
    }
}

/// Whether the file system with this UUID is mounted; `None` when the system does not say.
pub(crate) fn is_mounted(disks: &Disks, disk: [u8; 16]) -> Option<bool> {
    let hex = format!("{:032x}", u128::from_be_bytes(disk));
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    if disks.btrfs.join(&uuid).exists() {
        return Some(true);
    }
    if !disks.by_uuid.is_dir() {
        // A container, or a system without udev.
        return None;
    }
    let device = match std::fs::canonicalize(disks.by_uuid.join(&uuid)) {
        Ok(device) => device,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let mounts = std::fs::read_to_string(&disks.mounts).ok()?;
    Some(
        mounts
            .lines()
            // The part after the dash: type, source, options.
            .filter_map(|line| line.split_once(" - ")?.1.split(' ').nth(1))
            .filter(|source| source.starts_with('/'))
            .map(PathBuf::from)
            .any(|source| std::fs::canonicalize(&source).unwrap_or(source) == device),
    )
}

/// A file system in the mount table.
#[derive(Debug, Clone, Copy)]
struct Mounted<'a> {
    /// Its number: one for all subvolumes of a Btrfs.
    device: &'a str,
    /// Its line in the table.
    line: &'a str,
}

/// Where the files of a file system are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// On a disk of this computer, or in its memory.
    Here,
    /// On another computer.
    Elsewhere,
    /// Nobody can say: a file system can be a view of another one that is mounted too, as mergerfs,
    /// bindfs, an overlay and a share of this same computer are.
    Unknown,
}

impl Mounted<'_> {
    fn kept(&self) -> Kept {
        // After the dash: type, source, options.
        let Some((_, what)) = self.line.split_once(" - ") else {
            return Kept::Unknown;
        };
        let mut fields = what.split(' ');
        let kind = fields.next().unwrap_or_default();
        let source = fields.next().unwrap_or_default();
        let options = fields.next().unwrap_or_default();
        match kind {
            // FUSE's own can have any source and lead anywhere, but for those the kernel gives a disk (NTFS).
            "tmpfs" | "ramfs" | "fuseblk" => Kept::Here,
            "nfs" | "nfs4" | "cifs" | "smb3" => {
                // The kernel writes the address it is connected to, whatever name was given.
                let server = options
                    .split(',')
                    .find_map(|option| option.strip_prefix("addr="))
                    .and_then(|address| address.parse().ok());
                match server {
                    Some(server) if !is_this_computer(server) => Kept::Elsewhere,
                    _ => Kept::Unknown,
                }
            }
            _ if kind.starts_with("fuse") => Kept::Unknown,
            _ if source.starts_with("/dev/") => Kept::Here,
            _ => Kept::Unknown,
        }
    }
}

/// Whether `address` may be one of this computer's: only those can be bound to. Where that cannot be told
/// it counts as one.
fn is_this_computer(address: IpAddr) -> bool {
    let address = address.to_canonical();
    // One of a single link (`fe80::`) says nothing without the link.
    let is_of_a_link = matches!(address, IpAddr::V6(v6) if v6.is_unicast_link_local());
    if address.is_loopback() || address.is_unspecified() || is_of_a_link {
        return true;
    }
    match UdpSocket::bind((address, 0)) {
        Err(error) => error.kind() != io::ErrorKind::AddrNotAvailable,
        Ok(_) => true,
    }
}

/// The file system the path `folder` is on, as `mounts` (`/proc/self/mountinfo`) says. No folder is touched for it. `None` when the table can be read in
/// two ways, as when something is mounted over a folder with mounts of its own.
fn disk<'a>(mounts: &'a str, folder: &Path) -> Option<Mounted<'a>> {
    let mut deepest: Option<(usize, Mounted<'a>)> = None;
    let mut last = None;
    for line in mounts.lines() {
        // Number, number above, device, folder in it, where it is mounted.
        let mut fields = line.split(' ').skip(2);
        let (Some(device), Some(at)) = (fields.next(), fields.nth(1)) else {
            continue;
        };
        let at = PathBuf::from(unescaped(at));
        if folder.starts_with(&at) {
            let depth = at.components().count();
            let disk = Mounted { device, line };
            if deepest.is_none_or(|(so_far, _)| depth >= so_far) {
                deepest = Some((depth, disk));
            }
            last = Some(device);
        }
    }
    let (_, disk) = deepest?;
    (last == Some(disk.device)).then_some(disk)
}

/// A path of the mount table as it was before a space was written `\040`, and so on.
fn unescaped(text: &str) -> OsString {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        if *first == b'\\'
            && let Some((digits, after)) = after.split_at_checked(3)
            && let Ok(digits) = std::str::from_utf8(digits)
            && let Ok(byte) = u8::from_str_radix(digits, 8)
        {
            bytes.push(byte);
            rest = after;
        } else {
            bytes.push(*first);
        }
    }
    OsString::from_vec(bytes)
}

/// Whether `folder`, or the folder it will be made in, certainly has no file in common with the sync folder
/// `silent`, whose disk does not answer and which is not touched. Asya Drive never reaches from a sync folder
/// into another file system, so two on different ones have none, as long as neither is a view of the other.
///
/// So they are apart on two disks of this computer, and on one of those and a share of another computer.
/// Everything else may overlap: two device numbers do not say that the files are others. A share can be
/// mounted twice (over NFS and over SMB, or as two folders of it, one in the other), and a pool such as
/// mergerfs, or a share of this computer's own, shows the files of a disk below it. **This blocks.**
pub(crate) fn is_apart(disks: &Disks, folder: &Path, silent: &Path) -> bool {
    let real = folder
        .ancestors()
        .find_map(|folder| std::fs::canonicalize(folder).ok());
    let mounts = std::fs::read_to_string(&disks.mounts).ok();
    let Some((real, mounts)) = real.zip(mounts) else {
        return false;
    };
    let disks = (disk(&mounts, &real), disk(&mounts, silent));
    let (Some(one), Some(other)) = disks else {
        return false;
    };
    one.device != other.device
        && matches!(
            (one.kept(), other.kept()),
            (Kept::Here, Kept::Here | Kept::Elsewhere) | (Kept::Elsewhere, Kept::Here)
        )
}

/// The command that makes a trash for the user on the disk whose top folder is `top`; `None` when the
/// path cannot be given safely in one.
fn trash_command(top: &Path) -> Option<String> {
    let top = top.to_str()?.trim_end_matches('/');
    let unsafe_in_command = |letter: char| {
        matches!(letter, '\'' | '\\' | ':') || letter.is_control() || !is_plain(letter)
    };
    if top.is_empty() || top.contains(unsafe_in_command) {
        return None;
    }
    let user = rustix::process::getuid().as_raw();
    let group = rustix::process::getgid().as_raw();
    Some(format!(
        "sudo install -d -m 700 -o {user} -g {group} '{top}/.Trash-{user}'"
    ))
}

/// Not one of the characters that change how the text around them is shown.
fn is_plain(letter: char) -> bool {
    !matches!(letter,
        '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Why the trash takes nothing of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoTrash {
    /// Its disk has none, with the command that makes one.
    Missing(Option<String>),
    /// It is out of reach of any.
    OutOfReach,
}

/// Whether the things of `folder` can go to the trash of the user whose `$XDG_DATA_HOME` is
/// `data_home`; one that cannot be looked at says nothing.
pub(crate) fn trash(folder: &Path, data_home: &Path) -> Option<NoTrash> {
    match trash_of(folder, data_home) {
        Ok(TrashOf::Missing(top)) => Some(NoTrash::Missing(trash_command(&top))),
        Ok(TrashOf::OutOfReach) => Some(NoTrash::OutOfReach),
        Ok(TrashOf::Home | TrashOf::Disk(_)) | Err(_) => None,
    }
}

/// What the user is told when something cannot be opened.
fn not_opened(errno: Errno, is_last: bool) -> ShowResult {
    match errno {
        Errno::NOENT => ShowResult::Gone,
        // A part of the way is a link or a file now: what was meant is not there.
        Errno::LOOP | Errno::NOTDIR if !is_last => ShowResult::Gone,
        Errno::LOOP | Errno::NOTDIR => ShowResult::NotAFolder,
        Errno::ACCESS | Errno::PERM => ShowResult::Unreadable,
        _ => ShowResult::Failed,
    }
}

/// The sync folder `root`, open.
pub(crate) fn open_folder(root: &Path) -> Result<File, ShowResult> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    openat(CWD, root, flags, Mode::empty())
        .map(File::from)
        .map_err(|errno| not_opened(errno, true))
}

/// What is at `path` in the sync folder `root`, and the folder it is in, both open. No link is
/// followed on the way, and a link at its end is what is opened, so nothing outside the sync folder
/// can be reached.
pub(crate) fn open_inside(root: &Path, path: &str) -> Result<(File, File), ShowResult> {
    if !is_relative_path(path) {
        return Err(ShowResult::Gone);
    }
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut folder = open_folder(root)?;
    for part in folders.split('/').filter(|part| !part.is_empty()) {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        folder = openat(&folder, part, flags, Mode::empty())
            .map(File::from)
            .map_err(|errno| not_opened(errno, false))?;
    }
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let item =
        openat(&folder, name, flags, Mode::empty()).map_err(|errno| not_opened(errno, false))?;
    Ok((File::from(item), folder))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn space_is_low_below_a_tenth_or_two_gigabytes() {
        let room = |free, size| Room { free, size };
        assert!(!room(100 * GB, 1000 * GB).is_low());
        assert!(room(99 * GB, 1000 * GB).is_low());
        assert!(room(2 * GB - 1, 10 * GB).is_low());
        assert!(!room(2 * GB, 10 * GB).is_low());
        let disk = room(150 * GB, 1000 * GB);
        assert_eq!(disk.fits(50 * GB), Space::Fits);
        assert_eq!(disk.fits(51 * GB), Space::Tight);
        assert_eq!(disk.fits(150 * GB), Space::Tight);
        assert_eq!(disk.fits(150 * GB + 1), Space::TooSmall);
        assert_eq!(room(GB, 1000 * GB).fits(0), Space::Fits);
        let dir = tempfile::tempdir().unwrap();
        let here = Room::of(dir.path()).unwrap();
        assert!(here.free <= here.size && here.size > 0);
        assert_eq!(
            Room::of(&dir.path().join("not/yet")).unwrap().size,
            here.size
        );
    }

    #[test]
    fn a_disk_is_mounted_absent_or_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let disks = Disks {
            by_uuid: at("by-uuid"),
            mounts: at("mountinfo"),
            btrfs: at("btrfs"),
        };
        let disk = 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff_u128.to_be_bytes();
        let uuid = "00112233-4455-6677-8899-aabbccddeeff";
        assert_eq!(is_mounted(&disks, disk), None);
        fs::create_dir(at("by-uuid")).unwrap();
        assert_eq!(is_mounted(&disks, disk), Some(false));
        fs::write(at("sdb1"), "").unwrap();
        symlink("../sdb1", at("by-uuid").join(uuid)).unwrap();
        fs::write(at("mountinfo"), "22 1 0:21 / /proc rw - proc proc rw\n").unwrap();
        assert_eq!(is_mounted(&disks, disk), Some(false));
        // Mounted through another name of the same device.
        symlink(at("sdb1"), at("mapped")).unwrap();
        let line = format!(
            "40 22 8:17 / /mnt/x rw shared:1 - ext4 {} rw\n",
            at("mapped").display()
        );
        fs::write(at("mountinfo"), line).unwrap();
        assert_eq!(is_mounted(&disks, disk), Some(true));
        fs::write(at("mountinfo"), "").unwrap();
        fs::create_dir_all(at("btrfs").join(uuid)).unwrap();
        assert_eq!(is_mounted(&disks, disk), Some(true));
    }

    #[test]
    fn folders_are_apart_only_on_two_file_systems() {
        let dir = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(dir.path()).unwrap();
        let mounts = home.join("mountinfo");
        let disks = Disks {
            mounts: mounts.clone(),
            ..Disks::default()
        };
        fs::create_dir(home.join("real")).unwrap();
        symlink(home.join("real"), home.join("link")).unwrap();
        let written = |lines: &[(&str, &str)]| {
            let line = |(device, at): &(&str, &str)| {
                let at = home.join(at).display().to_string().replace(' ', "\\040");
                format!("40 22 {device} / {at} rw shared:1 - ext4 /dev/x rw\n")
            };
            fs::write(&mounts, lines.iter().map(line).collect::<String>()).unwrap();
        };
        let apart = |one: &str, silent: &str| is_apart(&disks, &home.join(one), &home.join(silent));
        // Nothing is known.
        assert!(!apart("real", "a disk/OneDrive"));
        written(&[("8:1", "/"), ("8:2", "a disk")]);
        assert!(apart("real/not/yet", "a disk/OneDrive"));
        assert!(apart("link", "a disk/OneDrive"));
        // The name of one begins as the other's.
        assert!(!apart("real", "a disk 2/OneDrive"));
        assert!(!apart("real", "real/OneDrive"));
        // The same disk again elsewhere.
        written(&[("8:1", "/"), ("8:2", "a disk"), ("8:2", "real")]);
        assert!(!apart("link/Folder", "a disk/OneDrive"));
        // Mounted over: the last is what is seen there.
        written(&[("8:1", "/"), ("8:1", "a disk"), ("8:2", "a disk")]);
        assert!(apart("real", "a disk/OneDrive"));
        // What a server gives out may be mounted twice, also as two kinds.
        let table = |one: &str, other: &str| {
            let at = |folder: &str| home.join(folder).display().to_string();
            let (first, second) = (at("real"), at("a disk").replace(' ', "\\040"));
            let text = format!(
                "40 22 0:50 / {first} rw shared:1 - {one}\n\
                 41 22 0:51 / {second} rw shared:2 - {other}\n"
            );
            fs::write(&mounts, text).unwrap();
        };
        // Addresses for documents: no computer has them.
        let nfs = "nfs4 server:/files rw,vers=4.2,clientaddr=192.0.2.9,addr=192.0.2.1";
        let smb = "cifs //server/files rw,username=ada,addr=198.51.100.1,file_mode=0755";
        let (ext4, windows) = ("ext4 /dev/sda1 rw", "fuseblk /dev/sdb1 rw");
        for (one, other, are_apart) in [
            (ext4, windows, true),
            (ext4, "btrfs /dev/mapper/luks-1 rw,subvol=/home", true),
            (ext4, "tmpfs tmpfs rw", true),
            (ext4, nfs, true),
            (windows, smb, true),
            // One share twice.
            (nfs, smb, false),
            (nfs, nfs, false),
            ("fuse.sshfs ada@server: rw", nfs, false),
            // Views of what may be the other disk.
            (ext4, "fuse.mergerfs /mnt/a:/mnt/b rw", false),
            (ext4, "fuse.bindfs /dev/sda1 rw", false),
            (ext4, "fuse.sshfs ada@server: rw", false),
            (ext4, "overlay overlay rw,lowerdir=/a,upperdir=/b", false),
            (ext4, "zfs pool/files rw", false),
            // Shares of this computer, and of one that is not named.
            (ext4, "nfs4 localhost:/files rw,addr=127.0.0.1", false),
            (ext4, "nfs server:/files rw,addr=::1", false),
            (ext4, "smb3 //server/files rw,addr=::ffff:127.0.0.1", false),
            (ext4, "cifs //server/files rw,addr=fe80::1", false),
            (ext4, "cifs //server/files rw", false),
            (ext4, "nfs4 server:/files rw,addr=server", false),
        ] {
            for (one, other) in [(one, other), (other, one)] {
                table(one, other);
                assert_eq!(
                    apart("real", "a disk/OneDrive"),
                    are_apart,
                    "{one}, {other}"
                );
            }
        }
        // The deeper one may be hidden.
        written(&[("8:1", "/"), ("8:2", "a disk/deep"), ("8:1", "a disk")]);
        assert!(!apart("real", "a disk/deep/OneDrive"));
    }

    #[test]
    fn a_command_is_only_given_for_a_path_that_is_safe_in_one() {
        let user = rustix::process::getuid().as_raw();
        let command = trash_command(Path::new("/run/media/ada/My disk")).unwrap();
        assert!(
            command.starts_with("sudo install -d -m 700 -o ")
                && command.ends_with(&format!(" '/run/media/ada/My disk/.Trash-{user}'")),
            "{command}"
        );
        for path in ["/", "/a'b", "/a\\b", "/a:b", "/a\nb", "/a\u{202e}b"] {
            assert_eq!(trash_command(Path::new(path)), None, "{path:?}");
        }
    }

    #[test]
    fn nothing_outside_the_folder_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/c.txt"), "x").unwrap();
        fs::write(dir.path().join("secret"), "x").unwrap();
        symlink(dir.path(), root.join("out")).unwrap();
        symlink("../secret", root.join("link")).unwrap();
        for good in ["a", "a/b", "a/b/c.txt", "link", "out"] {
            assert!(open_inside(&root, good).is_ok(), "{good}");
        }
        let link = open_inside(&root, "link").unwrap().0;
        let kind = link.metadata().unwrap().file_type();
        assert!(kind.is_symlink());
        for bad in [
            "out/secret",
            "../secret",
            "a/../../secret",
            "/etc/passwd",
            "",
            "a/b/c.txt/d",
            "nothing",
        ] {
            assert_eq!(
                open_inside(&root, bad).err(),
                Some(ShowResult::Gone),
                "{bad}"
            );
        }
        assert!(open_folder(&root).is_ok());
        assert_eq!(
            open_folder(&dir.path().join("secret")).err(),
            Some(ShowResult::NotAFolder)
        );
        assert_eq!(
            open_folder(&dir.path().join("gone")).err(),
            Some(ShowResult::Gone)
        );
    }
}
