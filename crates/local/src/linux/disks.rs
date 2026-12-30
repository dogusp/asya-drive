//! Which disks there are, as udev, the kernel's mount table and Btrfs tell it.

use std::{
    ffi::OsString,
    io,
    net::{IpAddr, UdpSocket},
    os::unix::ffi::OsStringExt as _,
    path::{Path, PathBuf},
};

/// Where the system says which disks are there and which of them are mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disks {
    /// The disks by their UUID.
    by_uuid: PathBuf,
    /// What is mounted.
    mounts: PathBuf,
    /// The Btrfs file systems that are mounted.
    btrfs: PathBuf,
}

impl Default for Disks {
    fn default() -> Self {
        Self {
            by_uuid: "/dev/disk/by-uuid".into(),
            mounts: "/proc/self/mountinfo".into(),
            btrfs: "/sys/fs/btrfs".into(),
        }
    }
}

impl Disks {
    /// Whether the file system with this UUID is mounted; `None` when the system does not say.
    pub(crate) fn is_mounted(&self, disk: [u8; 16]) -> Option<bool> {
        let hex = format!("{:032x}", u128::from_be_bytes(disk));
        let uuid = format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        if self.btrfs.join(&uuid).exists() {
            return Some(true);
        }
        if !self.by_uuid.is_dir() {
            // A container, or a system without udev.
            return None;
        }
        let device = match std::fs::canonicalize(self.by_uuid.join(&uuid)) {
            Ok(device) => device,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
            Err(_) => return None,
        };
        let mounts = std::fs::read_to_string(&self.mounts).ok()?;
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

    /// See [`crate::Disks::is_apart`].
    pub(crate) fn is_apart(&self, folder: &Path, silent: &Path) -> bool {
        let real = folder
            .ancestors()
            .find_map(|folder| std::fs::canonicalize(folder).ok());
        let mounts = std::fs::read_to_string(&self.mounts).ok();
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

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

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
        assert_eq!(disks.is_mounted(disk), None);
        fs::create_dir(at("by-uuid")).unwrap();
        assert_eq!(disks.is_mounted(disk), Some(false));
        fs::write(at("sdb1"), "").unwrap();
        symlink("../sdb1", at("by-uuid").join(uuid)).unwrap();
        fs::write(at("mountinfo"), "22 1 0:21 / /proc rw - proc proc rw\n").unwrap();
        assert_eq!(disks.is_mounted(disk), Some(false));
        // Mounted through another name of the same device.
        symlink(at("sdb1"), at("mapped")).unwrap();
        let line = format!(
            "40 22 8:17 / /mnt/x rw shared:1 - ext4 {} rw\n",
            at("mapped").display()
        );
        fs::write(at("mountinfo"), line).unwrap();
        assert_eq!(disks.is_mounted(disk), Some(true));
        fs::write(at("mountinfo"), "").unwrap();
        fs::create_dir_all(at("btrfs").join(uuid)).unwrap();
        assert_eq!(disks.is_mounted(disk), Some(true));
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
        let apart = |one: &str, silent: &str| disks.is_apart(&home.join(one), &home.join(silent));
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
}
