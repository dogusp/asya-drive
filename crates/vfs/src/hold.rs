//! Holding a file for the engine: giving its space back, giving it another version, taking it away.
//!
//! From the engine's last look at a file until it has written down what it did, no program may change it. All programs
//! come through the mount, so they are kept at the door here ([`fetches`](crate::fetches)); for those that reach the
//! storage itself there is a lease on the file.

use std::{ffi::OsString, fmt, fs::File, io, os::fd::OwnedFd, path::Path, sync::Arc};

use rustix::{
    fs::{AtFlags, Mode, OFlags},
    io::Errno,
};

use crate::{
    FileId, Mark, Marked, Moment, beneath,
    files::Core,
    lease::Lease,
    mark,
    sys::{Stat, although_read_only, itself},
};

/// What a file is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Its space is to be given back. A fetch that is under way is then a use of the file.
    Free,
    /// An online-only file is to stand for another version, or for another item. A fetch is ended; the programs that wait
    /// for it open the file again.
    Renew,
    /// An online-only file is to go. A fetch is ended in the same way.
    Remove,
}

/// Why a file is not held. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotHeld {
    /// A program has it open, or it is being fetched, cut or held already. Later it can be tried again.
    #[error("the file is in use")]
    InUse,
    /// There is no such file, or it is no ordinary file, or on another disk.
    #[error("there is no such file")]
    NotThere,
    /// It cannot be opened, or its file system has no leases.
    #[error("the file can't be held")]
    Disk(#[source] io::Error),
}

/// Why nothing was done with a held file. The file is as it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotDone {
    /// Its mark, its name or its content is not what the caller says.
    #[error("the file has changed")]
    Changed,
    /// A program that does not come through the mount waits for it.
    #[error("the file is in use")]
    InUse,
    /// It has several names (hard links), and they would all lose the content.
    #[error("the file has several names")]
    SeveralNames,
    /// The system says no.
    #[error("the disk refused")]
    Disk(#[from] io::Error),
}

/// What a file is, for a comparison before and after its content was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// Which file it is.
    pub file: FileId,
    /// Its size.
    pub size: u64,
    /// The time of its content.
    pub modified: Moment,
    /// When anything of it was changed last. No program can set this one.
    pub changed: Moment,
    /// How many names it has.
    pub names: u32,
}

/// Lets the programs in when it is dropped.
struct Door {
    core: Arc<Core>,
    inode: u64,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.core.fetches.release(self.inode);
    }
}

/// A file that no program opens, cuts or dates as long as this lives. They wait and go on when it is dropped, which is
/// **after** the engine has written down what it did.
///
/// It is meant for a short time. Its functions wait for the disk.
pub struct Held {
    // Dropped in this order: the lease before the door opens.
    lease: Lease,
    folder: OwnedFd,
    name: OsString,
    known: OwnedFd,
    door: Door,
}

impl fmt::Debug for Held {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (formatter.debug_struct("Held"))
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub(crate) fn hold(core: &Arc<Core>, path: &Path, purpose: Purpose) -> Result<Held, NotHeld> {
    let found = beneath::reach(core.root(), path).map_err(|problem| match problem {
        Errno::NOENT | Errno::NOTDIR | Errno::XDEV | Errno::INVAL => NotHeld::NotThere,
        problem => NotHeld::Disk(problem.into()),
    })?;
    if !found.stat.is_file() {
        return Err(NotHeld::NotThere);
    }
    let inode = found.stat.inode;
    if !(core.fetches).hold(inode, purpose != Purpose::Free) {
        return Err(NotHeld::InUse);
    }
    let door = Door {
        core: Arc::clone(core),
        inode,
    };
    let how = OFlags::RDWR | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = although_read_only(&found.file, || {
        rustix::fs::open(itself(&found.file), how, Mode::empty())
    });
    let file = match file {
        Ok(file) => File::from(file),
        Err(Errno::AGAIN) => return Err(NotHeld::InUse),
        Err(problem) => return Err(NotHeld::Disk(problem.into())),
    };
    let lease = Lease::ask(file).map_err(NotHeld::Disk)?;
    Ok(Held {
        lease: lease.ok_or(NotHeld::InUse)?,
        folder: found.folder,
        name: found.name,
        known: found.file,
        door,
    })
}

impl Held {
    /// The open file, to read its content: opened anew it would have to wait for this very hold. It is not to be
    /// written to.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.lease.file
    }

    /// What it is now.
    ///
    /// # Errors
    ///
    /// What the system says.
    pub fn seen(&self) -> io::Result<Seen> {
        let stat = Stat::of(&self.known)?;
        let moment = |(seconds, nanos)| Moment { seconds, nanos };
        Ok(Seen {
            file: stat.id(),
            size: stat.size,
            modified: moment(stat.modified),
            changed: moment(stat.changed),
            names: stat.links,
        })
    }

    /// Its mark now.
    ///
    /// # Errors
    ///
    /// What the system says.
    pub fn mark(&self) -> io::Result<Marked> {
        mark::read(&self.known)
    }

    fn only_ours(&self) -> Result<(), NotDone> {
        if self.lease.is_whole() {
            Ok(())
        } else {
            Err(NotDone::InUse)
        }
    }

    fn still(&self, mark: &Mark) -> Result<(), NotDone> {
        if self.mark()? == Marked::OnlineOnly(mark.clone()) {
            Ok(())
        } else {
            Err(NotDone::Changed)
        }
    }

    /// Gives the space of an ordinary file back: from now on `mark` stands for its content, which is on the drive.
    ///
    /// `seen` is what [`seen`](Self::seen) said **before** the content was read through [`file`](Self::file) and found to
    /// be the drive's. When the file is anything else by now, nothing is done.
    ///
    /// # Errors
    ///
    /// [`NotDone`]. The file then has its content and no mark. Only when the disk fails between the two steps it may be
    /// online only already, which loses nothing.
    pub fn free(&self, mark: &Mark, seen: &Seen) -> Result<(), NotDone> {
        self.only_ours()?;
        if self.mark()? != Marked::No || self.seen()? != *seen || mark.size() != seen.size {
            return Err(NotDone::Changed);
        }
        if seen.names != 1 {
            return Err(NotDone::SeveralNames);
        }
        let file = self.file();
        // The mark first, and on the disk: a file that is empty and has no mark would be uploaded as an empty one.
        mark::write(file, mark).map_err(io::Error::from)?;
        let ready = (file.sync_all().map_err(NotDone::from)).and_then(|()| {
            let now = self.seen()?;
            // A lease that was whole here keeps everybody out for `lease-break-time` more, far longer than the cut.
            self.only_ours()?;
            if (now.size, now.modified, now.names) == (seen.size, seen.modified, 1) {
                Ok(())
            } else {
                Err(NotDone::Changed)
            }
        });
        if let Err(problem) = ready {
            mark::remove(file).map_err(io::Error::from)?;
            file.sync_all()?;
            return Err(problem);
        }
        file.set_len(0)?;
        file.sync_all()?;
        Ok(())
    }

    /// Lets an online-only file stand for another version. If it has several names, they all do.
    ///
    /// # Errors
    ///
    /// [`NotDone`]: it has another mark than `old`, or none.
    pub fn renew(&self, old: &Mark, new: &Mark) -> Result<(), NotDone> {
        self.only_ours()?;
        self.still(old)?;
        // What a fetch before a power cut left is the old version's.
        mark::clear(self.file())?;
        mark::write(self.file(), new).map_err(io::Error::from)?;
        self.file().sync_all()?;
        Ok(())
    }

    /// Takes the name of an online-only file away, for a file that was deleted or moved on the drive. Its other names, if
    /// it has some, stay. Programs that waited are told that it is gone.
    ///
    /// # Errors
    ///
    /// [`NotDone`]: it has another mark than `mark`, or none, or another file has its name.
    pub fn remove(&self, mark: &Mark) -> Result<(), NotDone> {
        self.door.core.with_names_at_rest(|| {
            self.only_ours()?;
            self.still(mark)?;
            let named = Stat::at(&self.folder, self.name.as_os_str());
            let ours = Stat::of(&self.known).map_err(io::Error::from)?.identity();
            if named.map(|stat| stat.identity()) != Ok(ours) {
                return Err(NotDone::Changed);
            }
            rustix::fs::unlinkat(&self.folder, self.name.as_os_str(), AtFlags::empty())
                .map_err(io::Error::from)?;
            Ok(())
        })
    }
}
