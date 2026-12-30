//! What the mount says of a file: what the storage has, except the size and the time of an online-only file.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{FileAttr, INodeNo, StatxAttr, StatxAttributes};
use rustix::fs::FileType;

use crate::{
    Marked, Moment,
    sys::{Stat, Time},
};

/// The kernel's name for a kind of file. `None` for what the storage never has.
pub(crate) fn kind(kind: FileType) -> Option<fuser::FileType> {
    Some(match kind {
        FileType::RegularFile => fuser::FileType::RegularFile,
        FileType::Directory => fuser::FileType::Directory,
        FileType::Symlink => fuser::FileType::Symlink,
        FileType::Fifo => fuser::FileType::NamedPipe,
        FileType::Socket => fuser::FileType::Socket,
        FileType::CharacterDevice => fuser::FileType::CharDevice,
        FileType::BlockDevice => fuser::FileType::BlockDevice,
        FileType::Unknown => return None,
    })
}

/// How long the kernel may use an answer without asking again.
///
/// Not at all: the engine puts other files in their places and moves folders to the trash, and what a program then makes
/// or writes under the old number would be in the trash too.
pub(crate) const VALID: Duration = Duration::ZERO;

/// What the kernel is told of the file `inode`; `None` for what the storage never has.
pub(crate) fn attributes(inode: INodeNo, stat: &Stat, marked: &Marked) -> Option<FileAttr> {
    let (size, blocks, modified) = match marked {
        // One block and not none: programs that spare holes (`tar --sparse`) take a file without blocks for zeros
        // from end to end and never read it.
        Marked::OnlineOnly(mark) => {
            let Moment { seconds, nanos } = mark.modified();
            (mark.size(), mark.size().min(1), (seconds, nanos))
        }
        // Nothing is known of what belongs there, and what is there does not count. Not 0: some programs never open an
        // empty file, and would make an empty copy of it instead of getting the error.
        Marked::Damaged => (stat.size.max(1), 1, stat.modified),
        Marked::No => (stat.size, stat.blocks, stat.modified),
    };
    Some(FileAttr {
        ino: inode,
        size,
        blocks,
        atime: system_time(stat.accessed),
        mtime: system_time(modified),
        ctime: system_time(stat.changed),
        crtime: system_time(stat.birth.unwrap_or_default()),
        kind: kind(stat.kind)?,
        perm: stat.mode,
        nlink: stat.links,
        uid: stat.user,
        gid: stat.group,
        rdev: 0,
        blksize: stat.block_size,
        flags: 0,
    })
}

/// The same with the time of birth, which only `statx` has room for.
pub(crate) fn with_birth(attr: FileAttr, stat: &Stat) -> StatxAttr {
    StatxAttr {
        attr,
        btime: stat.birth.map(system_time),
        attributes: StatxAttributes::empty(),
        attributes_mask: StatxAttributes::empty(),
    }
}

/// What cannot be a time in this program becomes 1970, as in the kernel's own file systems.
pub(crate) fn system_time((seconds, nanos): Time) -> SystemTime {
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let from = if seconds < 0 {
        UNIX_EPOCH.checked_sub(whole)
    } else {
        UNIX_EPOCH.checked_add(whole)
    };
    from.and_then(|from| from.checked_add(Duration::from_nanos(nanos.into())))
        .unwrap_or(UNIX_EPOCH)
}

/// The other way round.
pub(crate) fn time(at: SystemTime) -> Time {
    let seconds = |span: Duration| i64::try_from(span.as_secs()).unwrap_or(i64::MAX);
    match at.duration_since(UNIX_EPOCH) {
        Ok(after) => (seconds(after), after.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            match before.subsec_nanos() {
                0 => (-seconds(before), 0),
                nanos => (-seconds(before) - 1, 1_000_000_000 - nanos),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::Mark;

    #[test]
    fn an_online_only_file_shows_what_its_mark_says() {
        let file = tempfile::tempfile().unwrap();
        let stat = Stat::of(&file).unwrap();
        let moment = Moment {
            seconds: -5,
            nanos: 7,
        };
        let shown = |size| {
            let mark = Mark::new("i", "v", size, moment).unwrap();
            attributes(INodeNo(9), &stat, &Marked::OnlineOnly(mark)).unwrap()
        };
        let attr = shown(1 << 40);
        assert_eq!((attr.ino, attr.size, attr.blocks), (INodeNo(9), 1 << 40, 1));
        assert_eq!(time(attr.mtime), (-5, 7));
        assert_eq!(shown(0).blocks, 0);
        let damaged = attributes(INodeNo(9), &stat, &Marked::Damaged).unwrap();
        // Looks as if something were in it, so that programs open it and get the error.
        assert_eq!((damaged.size, damaged.blocks), (1, 1));
    }

    proptest! {
        #[test]
        fn times_come_back_as_they_were(
            seconds in -100_000_000_000_i64..100_000_000_000, nanos in 0..1_000_000_000_u32,
        ) {
            prop_assert_eq!(time(system_time((seconds, nanos))), (seconds, nanos));
        }
    }
}
