//! The file system: what the kernel asks, done in the storage.
//!
//! What it says of locks: none is asked for here, so the kernel keeps `flock` and `fcntl` locks itself, for all programs
//! on this computer. Permissions are checked by the kernel too (`default_permissions`), with what is told here.
//!
//! Whoever opens a file, cuts it or changes its time gets a [`Pass`] first. While the engine holds the file it waits
//! there, without a thread, and looks at the file only afterwards.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, IoSlice},
    os::{
        fd::OwnedFd,
        unix::{
            ffi::{OsStrExt as _, OsStringExt as _},
            fs::FileExt as _,
        },
    },
    path::Path,
    sync::{
        Arc, Mutex, PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use fuser::{
    AccessFlags, CopyFileRangeFlags, Errno, FallocateFlags, FileAttr, FileHandle, Filesystem,
    FopenFlags, Generation, INodeNo, InitFlags, IoctlFlags, KernelConfig, LockOwner, Mode,
    Notifier, OpenFlags, Owner, RenameFlags, ReplyAttr, ReplyCopyFileRange, ReplyCreate, ReplyData,
    ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyIoctl, ReplyLseek, ReplyOpen, ReplyStatfs,
    ReplyStatx, ReplyWrite, ReplyXattr, Request, RequestId, SecurityContext, SetAttr, StatxMask,
    TimeOrNow, Whence, WriteFlags, XattrFlags,
};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Gid, OFlags, SeekFrom, Timespec, Timestamps, UTIME_NOW,
    UTIME_OMIT, Uid,
};

use crate::{
    Callers, FetchFailed, Marked, Place, State, Why,
    asking::{Asking, Told},
    attributes::{VALID, attributes, kind, time, with_birth},
    budget::{Budget, Seat, Share},
    fetches::{Asker, Fetches, Pass},
    mark,
    nodes::{Nodes, ROOT},
    storage::{Storage, is_marker_in_disguise, is_ours},
    sys::{Stat, errno, held, itself},
};

/// The longest attribute the kernel has room for.
const LONGEST_ATTRIBUTE: usize = 64 * 1024;

/// More than the kernel ever asks for at once. What it asks comes from the device, so it is not simply believed.
const LONGEST_READ: usize = 16 * 1024 * 1024;

/// How long until a file is tried again that somebody holds with a lease.
const AGAIN: Duration = Duration::from_millis(20);

/// The one attribute of ours that can be read, for the add-ons of file managers (`file-managers/README.md`, DESIGN §20.12). It is
/// made up here and not in the storage. It is not listed, so that no copy of a file carries it along.
const STATE: &str = "user.asya-drive.state";

type Result<T> = std::result::Result<T, Errno>;
type Then<T> = Box<dyn FnOnce(Result<T>) + Send>;

/// An open file.
struct Open {
    inode: u64,
    file: File,
    writes: bool,
    _pass: Pass,
    _seat: Seat,
}

/// What is known of who opens a file.
struct Opener {
    inode: u64,
    flags: OFlags,
    request: RequestId,
    pid: u32,
    pass: Pass,
    seat: Seat,
}

struct Entry {
    inode: u64,
    kind: fuser::FileType,
    name: OsString,
}

/// An open folder, with what was in it when it was read from the start.
struct Listing {
    folder: OwnedFd,
    entries: Mutex<Vec<Entry>>,
    _seat: Seat,
}

/// What a new or found name is told to the kernel with.
struct Found {
    attr: FileAttr,
    generation: Generation,
    stat: Stat,
}

pub(crate) struct Core {
    root: OwnedFd,
    nodes: Nodes,
    pub(crate) fetches: Arc<Fetches>,
    pub(crate) asking: Asking,
    /// How the kernel is told something without being asked. Gone when nothing is served any more: it keeps the device
    /// open, and with it every program that waits for an answer.
    pub(crate) kernel: Mutex<Option<Notifier>>,
    files: Mutex<HashMap<u64, Arc<Open>>>,
    folders: Mutex<HashMap<u64, Arc<Listing>>>,
    next: AtomicU64,
    share: Arc<Share>,
    /// Taken to change a name through the mount; the engine takes it alone to remove one.
    names: RwLock<()>,
}

fn failed(problem: io::Error) -> Errno {
    Errno::from(problem)
}

/// A name that may be made or changed through the mount.
fn usable(name: &OsStr) -> Result<&OsStr> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(Errno::EINVAL);
    }
    if is_ours(bytes) {
        return Err(Errno::EPERM);
    }
    Ok(name)
}

fn mode(mode: Mode) -> rustix::fs::Mode {
    rustix::fs::Mode::from_raw_mode(mode.bits().into())
}

/// What an open asks for, as flags for the storage's file. Appending is not among them: on such a file Linux ignores the
/// place of every write, also of one from a memory map. [`Core::write`] appends.
fn access(flags: OFlags) -> OFlags {
    (flags & OFlags::ACCMODE) | OFlags::NOCTTY | OFlags::CLOEXEC
}

fn writes(flags: OFlags) -> bool {
    flags & OFlags::ACCMODE != OFlags::RDONLY
}

impl Core {
    pub(crate) fn new(
        storage: Storage,
        fetches: Arc<Fetches>,
        callers: Callers,
        budget: &Arc<Budget>,
    ) -> io::Result<Self> {
        let root = storage.root.try_clone()?;
        let share = Arc::new(budget.join());
        Ok(Self {
            root,
            nodes: Nodes::new(storage.root, &storage.stat, Arc::clone(&share)),
            asking: Asking::new(callers, Arc::clone(&fetches.pool)),
            kernel: Mutex::default(),
            fetches,
            files: Mutex::default(),
            folders: Mutex::default(),
            next: AtomicU64::new(1),
            share,
            names: RwLock::default(),
        })
    }

    fn seat(&self) -> Result<Seat> {
        self.share.seat().ok_or(Errno::ENFILE)
    }

    /// Taken for as long as a name is changed through the mount.
    fn naming(&self) -> RwLockReadGuard<'_, ()> {
        self.names.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does `act` while no name is changed through the mount.
    pub(crate) fn with_names_at_rest<T>(&self, act: impl FnOnce() -> T) -> T {
        let _alone = self.names.write().unwrap_or_else(PoisonError::into_inner);
        act()
    }

    pub(crate) fn root(&self) -> &OwnedFd {
        &self.root
    }

    /// Whether a name in the top folder leads to the root's marker although it is written differently.
    fn is_marker(&self, folder: u64, name: &OsStr) -> bool {
        folder == ROOT && is_marker_in_disguise(&self.root, name)
    }

    fn enter(&self, folder: u64, name: &OsStr) -> Result<Found> {
        let (file, stat) = self.nodes.enter(folder, name)?;
        let generation = Generation(stat.identity().generation());
        let found = (self.told(&file, INodeNo(stat.inode))).map(|(attr, stat)| Found {
            attr,
            generation,
            stat,
        });
        if found.is_err() {
            // The kernel is not told of it, so it will not forget it either.
            self.nodes.forget(stat.inode, 1);
        }
        found
    }

    /// What a file is at one moment: its content may come between a look at the mark and one at the size.
    fn seen(file: &OwnedFd) -> Result<(Stat, Marked)> {
        let mut stat = Stat::of(file).map_err(errno)?;
        if !stat.is_file() {
            return Ok((stat, Marked::No));
        }
        let mut marked = mark::read(file).map_err(failed)?;
        loop {
            stat = Stat::of(file).map_err(errno)?;
            let now = mark::read(file).map_err(failed)?;
            if now == marked {
                return Ok((stat, marked));
            }
            marked = now;
        }
    }

    /// What the kernel is told of a file. What it was told last is remembered, see [`Core::is_as_told`].
    fn told(&self, file: &OwnedFd, inode: INodeNo) -> Result<(FileAttr, Stat)> {
        let (stat, marked) = Self::seen(file)?;
        let attr = attributes(inode, &stat, &marked).ok_or(Errno::EIO)?;
        self.nodes.tell(
            inode.0,
            match marked {
                Marked::OnlineOnly(mark) => Some(mark),
                Marked::No | Marked::Damaged => None,
            },
        );
        Ok((attr, stat))
    }

    fn look(&self, inode: INodeNo) -> Result<(FileAttr, Stat)> {
        let file = self.nodes.file(inode.0)?;
        self.told(&file, inode)
    }

    /// Whether the kernel knows the size of what is about to be opened. Between its look and the open the engine may
    /// have given the file another version; the kernel would then append in the middle of it, or map too little.
    fn is_as_told(&self, inode: u64, stat: &Stat, marked: &Marked) -> bool {
        let told = self.nodes.told(inode);
        match (told, marked) {
            (Some(told), Marked::OnlineOnly(mark)) => told == *mark,
            (None, Marked::OnlineOnly(_)) => false,
            // Its content came meanwhile. Whoever changes it through the mount has the kernel's own look.
            (Some(told), Marked::No) => told.size() == stat.size,
            (None, Marked::No) | (_, Marked::Damaged) => true,
        }
    }

    /// The file with this number for one who has a pass. A file that lost its last name while he waited is not opened:
    /// what is written to it would be lost. Only who has it open already may open it again.
    fn known(&self, inode: u64) -> Result<Arc<OwnedFd>> {
        let known = self.nodes.file(inode)?;
        let stat = Stat::of(&*known).map_err(errno)?;
        if stat.links == 0 && !held(&self.files).values().any(|open| open.inode == inode) {
            return Err(Errno::ESTALE);
        }
        Ok(known)
    }

    /// Opens what is known and calls `then` with it. While somebody holds it with a lease (the engine that exchanges it,
    /// or another program in the storage itself) it is tried again and again, and no thread waits for it. The kernel
    /// ends a lease after `/proc/sys/fs/lease-break-time` at the latest.
    fn reach(self: &Arc<Self>, known: Arc<OwnedFd>, how: OFlags, then: Then<File>) {
        let empty = rustix::fs::Mode::empty();
        match rustix::fs::open(itself(&*known), access(how) | OFlags::NONBLOCK, empty) {
            Ok(file) => then(Ok(file.into())),
            Err(rustix::io::Errno::AGAIN) => {
                let core = Arc::clone(self);
                let again = move || core.reach(known, how, then);
                self.fetches.pool.later(Instant::now() + AGAIN, again);
            }
            Err(problem) => then(Err(errno(problem))),
        }
    }

    fn asker(&self, inode: u64, request: RequestId, program: Option<String>) -> Asker {
        Asker {
            request: Some(request.0),
            path: self.nodes.path(inode),
            program,
        }
    }

    /// Opens a file and calls `then` with its handle, as soon as its content is there.
    fn open(
        self: &Arc<Self>,
        inode: u64,
        flags: OFlags,
        request: RequestId,
        pid: u32,
        then: Then<u64>,
    ) {
        let seat = match self.seat() {
            Ok(seat) => seat,
            Err(problem) => return then(Err(problem)),
        };
        self.enter_to_open((inode, flags), (request, pid), seat, then);
    }

    fn enter_to_open(
        self: &Arc<Self>,
        (inode, flags): (u64, OFlags),
        (request, pid): (RequestId, u32),
        seat: Seat,
        then: Then<u64>,
    ) {
        let core = Arc::clone(self);
        let enter = move |pass: std::result::Result<Pass, FetchFailed>| match pass {
            Err(why) => then(Err(why.errno())),
            Ok(pass) => core.open_inside(
                Opener {
                    inode,
                    flags,
                    request,
                    pid,
                    pass,
                    seat,
                },
                then,
            ),
        };
        self.fetches.enter(inode, Some(request.0), Box::new(enter));
    }

    fn open_inside(self: &Arc<Self>, opener: Opener, then: Then<u64>) {
        let known = match self.known(opener.inode) {
            Ok(known) => known,
            Err(problem) => return then(Err(problem)),
        };
        let core = Arc::clone(self);
        let flags = opener.flags;
        if !flags.contains(OFlags::TRUNC) {
            let ready = move |file: Result<File>| match file {
                Ok(file) => core.opened(file, opener, then),
                Err(problem) => then(Err(problem)),
            };
            return self.reach(known, flags, Box::new(ready));
        }
        // Cut to nothing, also by one who opens it for reading only: nothing is fetched.
        let how = if writes(flags) { flags } else { OFlags::WRONLY };
        let way = Arc::clone(&known);
        let ready = move |file: Result<File>| {
            let file = match file {
                Ok(file) => file,
                Err(problem) => return then(Err(problem)),
            };
            let pool = Arc::clone(&core.fetches.pool);
            pool.run(move || {
                if let Err(problem) = core.cut(opener.inode, &file) {
                    return then(Err(problem));
                }
                if writes(flags) {
                    return then(Ok(core.keep(file, opener)));
                }
                let kept = Arc::clone(&core);
                let ready = move |file: Result<File>| {
                    then(file.map(|file| kept.keep(file, opener)));
                };
                core.reach(way, flags, Box::new(ready));
            });
        };
        self.reach(known, how, Box::new(ready));
    }

    fn opened(self: &Arc<Self>, file: File, opener: Opener, then: Then<u64>) {
        let known = match file.try_clone() {
            Ok(known) => OwnedFd::from(known),
            Err(problem) => return then(Err(failed(problem))),
        };
        // The pass keeps the engine from taking the content away or giving it another version from here on.
        let (stat, marked) = match Self::seen(&known) {
            Ok(seen) => seen,
            Err(problem) => return then(Err(problem)),
        };
        if marked == Marked::Damaged {
            return then(Err(Errno::EIO));
        }
        if !self.is_as_told(opener.inode, &stat, &marked) {
            // The kernel looks at the name once more, and opens again.
            return then(Err(Errno::ESTALE));
        }
        if marked == Marked::No {
            return then(Ok(self.keep(file, opener)));
        }
        // A program can make a look at itself take as long as it likes, so this is no work for the kernel's threads.
        let core = Arc::clone(self);
        let name =
            (self.nodes.path(opener.inode)).and_then(|path| path.file_name().map(OsStr::to_owned));
        let (pid, flags) = (opener.pid, opener.flags);
        let told = move |told| core.fetched(file, &known.into(), opener, told, then);
        self.asking.why(pid, flags, name, Box::new(told));
    }

    /// Opens an online-only file, if the content is meant.
    fn fetched(
        self: &Arc<Self>,
        file: File,
        marked: &File,
        opener: Opener,
        (why, program): Told,
        then: Then<u64>,
    ) {
        if why != Why::Opened {
            tracing::debug!(
                ?why,
                ?program,
                "an online-only file is not fetched for this"
            );
            return then(Err(Errno::EACCES));
        }
        let inode = opener.inode;
        let asker = self.asker(inode, opener.request, program);
        let core = Arc::clone(self);
        let after = move |came: std::result::Result<(), FetchFailed>| match came {
            // The engine ended the fetch to look at the file or to exchange it. The kernel would open again for a program
            // only once, and the engine may need several tries.
            Err(FetchFailed::Changed) if core.fetches.is_held(inode) => {
                let Opener {
                    flags,
                    request,
                    pid,
                    pass,
                    seat,
                    ..
                } = opener;
                drop((file, pass));
                core.enter_to_open((inode, flags), (request, pid), seat, then);
            }
            came => then((came.map_err(FetchFailed::errno)).map(|()| core.keep(file, opener))),
        };
        self.fetches.ensure(inode, marked, asker, Box::new(after));
    }

    /// Cuts a file to nothing, and waits for the disk: not on a thread of the kernel's questions. Nothing is fetched for
    /// it, and a fetch that is under way ends first.
    fn cut(&self, inode: u64, file: &File) -> Result<()> {
        self.fetches.cut(inode, file).map_err(failed)
    }

    fn keep(&self, file: File, opener: Opener) -> u64 {
        let handle = self.next.fetch_add(1, Ordering::Relaxed);
        self.nodes.pin_open(opener.inode, &file);
        // From here on the kernel itself knows how long the file is.
        self.nodes.tell(opener.inode, None);
        let open = Open {
            inode: opener.inode,
            file,
            writes: writes(opener.flags),
            _pass: opener.pass,
            _seat: opener.seat,
        };
        held(&self.files).insert(handle, Arc::new(open));
        handle
    }

    fn close(&self, handle: FileHandle) {
        let open = held(&self.files).remove(&handle.0);
        if let Some(open) = open {
            self.nodes.unpin(open.inode);
        }
    }

    fn handle(&self, handle: FileHandle) -> Result<Arc<Open>> {
        held(&self.files)
            .get(&handle.0)
            .cloned()
            .ok_or(Errno::EBADF)
    }

    fn folder(&self, handle: FileHandle) -> Result<Arc<Listing>> {
        held(&self.folders)
            .get(&handle.0)
            .cloned()
            .ok_or(Errno::EBADF)
    }

    fn read(&self, handle: FileHandle, offset: u64, size: u32) -> Result<Vec<u8>> {
        let open = self.handle(handle)?;
        let size = usize::try_from(size)
            .ok()
            .filter(|size| *size <= LONGEST_READ);
        let mut data = vec![0; size.ok_or(Errno::EINVAL)?];
        let mut read = 0;
        while read < data.len() {
            let at = offset.checked_add(u64::try_from(read).map_err(|_| Errno::EINVAL)?);
            let at = at.ok_or(Errno::EINVAL)?;
            match open.file.read_at(&mut data[read..], at) {
                Ok(0) => break,
                Ok(more) => read += more,
                Err(problem) if problem.kind() == io::ErrorKind::Interrupted => {}
                Err(problem) => return Err(failed(problem)),
            }
        }
        // The end of a file whose content was taken away while it was open would look like the end of the content.
        // The pass rules it out; should it happen all the same, it is an error.
        if read < data.len() && mark::read(&open.file).map_err(failed)? != Marked::No {
            return Err(Errno::EIO);
        }
        data.truncate(read);
        Ok(data)
    }

    /// Writes for a program that has the file open.
    fn write(
        &self,
        handle: FileHandle,
        offset: u64,
        data: &[u8],
        from_cache: bool,
        flags: OFlags,
    ) -> Result<u32> {
        let open = self.handle(handle)?;
        // The kernel gives the end of the file as it knows it, which may be an old one: so the end is looked for here.
        // Not for what was changed in a memory map, which has its own place.
        if flags.contains(OFlags::APPEND) && !from_cache {
            append(&open.file, data)?;
        } else {
            open.file.write_all_at(data, offset).map_err(failed)?;
        }
        u32::try_from(data.len()).map_err(|_| Errno::EINVAL)
    }

    /// Changes a file's attributes and calls `then` with what they are now.
    fn change(
        self: &Arc<Self>,
        inode: INodeNo,
        mut changes: SetAttr,
        handle: Option<FileHandle>,
        request: RequestId,
        then: Then<(FileAttr, Stat)>,
    ) {
        if inode.0 == ROOT {
            // The top folder is the storage folder. Its rights keep others from what is in there, past the mount, and
            // without them it is not opened again. The mount itself is the user's alone whatever they say, so a program
            // that sets them (an archive, `chmod -R`) is told that it is done.
            (changes.mode, changes.uid, changes.gid) = (None, None, None);
        }
        let rights = self.nodes.file(inode.0).and_then(|known| {
            if let Some(new) = changes.mode {
                rustix::fs::chmod(itself(&*known), mode(new)).map_err(errno)?;
            }
            if changes.uid.is_some() || changes.gid.is_some() {
                let (user, group) = (
                    changes.uid.map(Uid::from_raw),
                    changes.gid.map(Gid::from_raw),
                );
                rustix::fs::chownat(&*known, "", user, group, AtFlags::EMPTY_PATH)
                    .map_err(errno)?;
            }
            Ok(())
        });
        if let Err(problem) = rights {
            return then(Err(problem));
        }
        if changes.size.is_none() && changes.atime.is_none() && changes.mtime.is_none() {
            return then(self.look(inode));
        }
        self.enter_to_change(inode, changes, handle, request, then);
    }

    fn enter_to_change(
        self: &Arc<Self>,
        inode: INodeNo,
        changes: SetAttr,
        handle: Option<FileHandle>,
        request: RequestId,
        then: Then<(FileAttr, Stat)>,
    ) {
        let core = Arc::clone(self);
        let enter = move |pass: std::result::Result<Pass, FetchFailed>| match pass {
            Err(why) => then(Err(why.errno())),
            Ok(pass) => core.change_inside(inode, changes, handle, request, pass, then),
        };
        self.fetches
            .enter(inode.0, Some(request.0), Box::new(enter));
    }

    /// Changes the size and the times.
    fn change_inside(
        self: &Arc<Self>,
        inode: INodeNo,
        changes: SetAttr,
        handle: Option<FileHandle>,
        request: RequestId,
        pass: Pass,
        then: Then<(FileAttr, Stat)>,
    ) {
        let known = match self.known(inode.0) {
            Ok(known) => known,
            Err(problem) => return then(Err(problem)),
        };
        let core = Arc::clone(self);
        let way = Arc::clone(&known);
        let go_on = move |file: Result<Option<File>>| match file {
            Ok(file) => {
                core.change_content(inode, changes, (way, file), (request, handle), pass, then);
            }
            Err(problem) => then(Err(problem)),
        };
        let open = handle
            .and_then(|handle| self.handle(handle).ok())
            .filter(|open| open.writes);
        match (changes.size, open) {
            (None, _) => go_on(Ok(None)),
            (Some(_), Some(open)) => go_on(open.file.try_clone().map(Some).map_err(failed)),
            (Some(_), None) => {
                let opened = move |file: Result<File>| go_on(file.map(Some));
                self.reach(known, OFlags::WRONLY, Box::new(opened));
            }
        }
    }

    fn change_content(
        self: &Arc<Self>,
        inode: INodeNo,
        changes: SetAttr,
        (known, file): (Arc<OwnedFd>, Option<File>),
        (request, handle): (RequestId, Option<FileHandle>),
        pass: Pass,
        then: Then<(FileAttr, Stat)>,
    ) {
        // A new time is part of the content's state, so the content has to be here for it.
        let content = changes.size.is_some_and(|size| size > 0)
            || (changes.size.is_none() && changes.mtime.is_some());
        let probe = match Self::seen(&known) {
            Ok((_, marked)) if content && marked != Marked::No => match known.try_clone() {
                Ok(probe) => Some(File::from(probe)),
                Err(problem) => return then(Err(failed(problem))),
            },
            Ok(_) => None,
            Err(problem) => return then(Err(problem)),
        };
        let (core, again) = (Arc::clone(self), Arc::clone(self));
        let finish = move || {
            // Until everything is done.
            let _pass = pass;
            match (changes.size, &file) {
                (Some(0), Some(file)) => core.cut(inode.0, file)?,
                (Some(size), Some(file)) => file.set_len(size).map_err(failed)?,
                _ => {}
            }
            if changes.atime.is_some() || changes.mtime.is_some() {
                let times = Timestamps {
                    last_access: new_time(changes.atime),
                    last_modification: new_time(changes.mtime),
                };
                rustix::fs::utimensat(CWD, itself(&*known), &times, AtFlags::empty())
                    .map_err(errno)?;
            }
            core.look(inode)
        };
        match probe {
            None if changes.size == Some(0) => self.fetches.pool.run(move || then(finish())),
            None => then(finish()),
            Some(probe) => {
                let after = move |came: std::result::Result<(), FetchFailed>| match came {
                    // As for one who opens it.
                    Err(FetchFailed::Changed) if again.fetches.is_held(inode.0) => {
                        drop(finish);
                        again.enter_to_change(inode, changes, handle, request, then);
                    }
                    came => then(came.map_err(FetchFailed::errno).and_then(|()| finish())),
                };
                let asker = self.asker(inode.0, request, None);
                self.fetches.ensure(inode.0, &probe, asker, Box::new(after));
            }
        }
    }

    /// What was made with `mode` gets exactly these permissions: the kernel has applied the program's own mask, and
    /// the daemon's would come on top.
    fn exactly(&self, inode: u64, wanted: Mode, stat: &Stat) -> Result<u16> {
        // A new folder has the setgid bit from the one it is in.
        let exact = wanted.bits() | (stat.mode & 0o2000);
        if stat.mode != exact {
            let known = self.nodes.file(inode)?;
            let all = rustix::fs::Mode::from_raw_mode(exact.into());
            match rustix::fs::chmod(itself(&*known), all) {
                Ok(()) => {}
                // A filter (systemd's `RestrictSUIDSGID=`) forbids the setgid bit. Without it the file is there and good.
                Err(rustix::io::Errno::PERM) if exact & 0o6000 != 0 => {
                    let plain = rustix::fs::Mode::from_raw_mode((exact & 0o1777).into());
                    // A folder that has the bit from its parent would lose it by any chmod here. It rather keeps that,
                    // and the rights that the daemon's mask left it.
                    if stat.mode & 0o1777 != exact & 0o1777 && stat.mode & 0o2000 == 0 {
                        rustix::fs::chmod(itself(&*known), plain).map_err(errno)?;
                    }
                    return Ok(Stat::of(&*known).map_err(errno)?.mode);
                }
                Err(problem) => return Err(errno(problem)),
            }
        }
        Ok(exact)
    }

    /// Tells of something that was just made in `folder`.
    fn made(&self, folder: u64, name: &OsStr, wanted: Mode) -> Result<Found> {
        let mut found = self.enter(folder, name)?;
        match self.exactly(found.stat.inode, wanted, &found.stat) {
            Ok(exact) => {
                found.attr.perm = exact;
                Ok(found)
            }
            Err(problem) => {
                self.nodes.forget(found.stat.inode, 1);
                Err(problem)
            }
        }
    }

    fn mknod(
        &self,
        folder: u64,
        name: &OsStr,
        kind: fuser::FileType,
        wanted: Mode,
    ) -> Result<Found> {
        let parent = self.nodes.file(folder)?;
        let kind = match kind {
            fuser::FileType::RegularFile => FileType::RegularFile,
            fuser::FileType::NamedPipe => FileType::Fifo,
            fuser::FileType::Socket => FileType::Socket,
            _ => return Err(Errno::EPERM),
        };
        rustix::fs::mknodat(&*parent, usable(name)?, kind, mode(wanted), 0).map_err(errno)?;
        self.made(folder, name, wanted)
    }

    fn mkdir(&self, folder: u64, name: &OsStr, wanted: Mode) -> Result<Found> {
        let parent = self.nodes.file(folder)?;
        rustix::fs::mkdirat(&*parent, usable(name)?, mode(wanted)).map_err(errno)?;
        self.made(folder, name, wanted)
    }

    fn symlink(&self, folder: u64, name: &OsStr, target: &Path) -> Result<Found> {
        let parent = self.nodes.file(folder)?;
        rustix::fs::symlinkat(target, &*parent, usable(name)?).map_err(errno)?;
        self.enter(folder, name)
    }

    fn link(&self, inode: u64, folder: u64, name: &OsStr) -> Result<Found> {
        let known = self.nodes.file(inode)?;
        let parent = self.nodes.file(folder)?;
        // The link that is followed is the one in /proc that leads to the open file.
        let how = AtFlags::SYMLINK_FOLLOW;
        rustix::fs::linkat(CWD, itself(&*known), &*parent, usable(name)?, how).map_err(errno)?;
        self.enter(folder, name)
    }

    /// Does what takes `name` from a file. If the kernel knows the file it is kept: it may be open.
    fn without_its_name<T>(
        &self,
        folder: &OwnedFd,
        name: &OsStr,
        change: impl FnOnce() -> rustix::io::Result<T>,
    ) -> Result<T> {
        let before = Stat::at(folder, name).ok();
        if let Some(stat) = &before {
            self.nodes.pin(stat.inode);
        }
        let _naming = self.naming();
        let done = change();
        if let (Err(_), Some(stat)) = (&done, &before) {
            self.nodes.unpin(stat.inode);
        }
        done.map_err(errno)
    }

    fn remove(&self, folder: u64, name: &OsStr, how: AtFlags) -> Result<()> {
        let parent = self.nodes.file(folder)?;
        let name = usable(name)?;
        if self.is_marker(folder, name) {
            return Err(Errno::EPERM);
        }
        let done =
            self.without_its_name(&parent, name, || rustix::fs::unlinkat(&*parent, name, how));
        if done.is_err_and(|problem| problem == Errno::ENOTEMPTY) {
            // With a file in it that is just being written, it looks empty, and "not empty" would help nobody.
            let open = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let folder = rustix::fs::openat(&*parent, name, open, rustix::fs::Mode::empty());
            if folder.is_ok_and(|folder| read_folder(&folder).is_ok_and(|all| all.len() <= 2)) {
                return Err(Errno::EBUSY);
            }
        }
        done
    }

    fn rename(&self, from: (u64, &OsStr), to: (u64, &OsStr), flags: RenameFlags) -> Result<()> {
        let known = RenameFlags::RENAME_NOREPLACE | RenameFlags::RENAME_EXCHANGE;
        if !known.contains(flags) {
            return Err(Errno::EINVAL);
        }
        let (old, new) = (self.nodes.file(from.0)?, self.nodes.file(to.0)?);
        let (old_name, new_name) = (usable(from.1)?, usable(to.1)?);
        // The kernel was told that there is nothing under such a name, so it would let the marker be replaced.
        if self.is_marker(from.0, old_name) || self.is_marker(to.0, new_name) {
            return Err(Errno::EPERM);
        }
        let exchange = flags.contains(RenameFlags::RENAME_EXCHANGE);
        let how = rustix::fs::RenameFlags::from_bits_retain(flags.bits());
        let change = || rustix::fs::renameat_with(&*old, old_name, &*new, new_name, how);
        if exchange {
            let _naming = self.naming();
            change().map_err(errno)?;
        } else {
            self.without_its_name(&new, new_name, change)?;
        }
        let mut places = vec![(&new, to.0, new_name)];
        if exchange {
            places.push((&old, from.0, old_name));
        }
        for (folder, inode, name) in places {
            if let Ok(stat) = Stat::at(&**folder, name) {
                self.nodes.moved(stat.inode, inode, name);
            }
        }
        Ok(())
    }

    fn open_folder(&self, inode: u64) -> Result<u64> {
        let seat = self.seat()?;
        let known = self.nodes.file(inode)?;
        let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder =
            rustix::fs::openat(&*known, ".", how, rustix::fs::Mode::empty()).map_err(errno)?;
        let handle = self.next.fetch_add(1, Ordering::Relaxed);
        let listing = Listing {
            folder,
            entries: Mutex::default(),
            _seat: seat,
        };
        held(&self.folders).insert(handle, Arc::new(listing));
        Ok(handle)
    }

    fn list(
        &self,
        inode: INodeNo,
        handle: FileHandle,
        offset: u64,
        reply: &mut ReplyDirectory,
    ) -> Result<()> {
        let listing = self.folder(handle)?;
        let mut entries = held(&listing.entries);
        if offset == 0 {
            *entries = read_folder(&listing.folder)?;
        }
        let from = usize::try_from(offset).map_err(|_| Errno::EINVAL)?;
        for (entry, next) in entries.iter().zip(1_u64..).skip(from) {
            // The top folder has another number in the mount than in the storage.
            let number = if entry.name == "." {
                inode
            } else {
                INodeNo(entry.inode)
            };
            if reply.add(number, next, entry.kind, &entry.name) {
                break;
            }
        }
        Ok(())
    }

    fn attribute(&self, inode: u64, name: &OsStr, size: u32) -> Result<Vec<u8>> {
        let known = self.nodes.file(inode)?;
        if name == STATE {
            let state = self.state(inode, &known)?.ok_or(Errno::ENODATA)?;
            return Ok(state.text().into_bytes());
        }
        if name.as_bytes().starts_with(mark::OURS) {
            return Err(Errno::ENODATA);
        }
        if !name.as_bytes().starts_with(b"user.") {
            return Err(Errno::EOPNOTSUPP);
        }
        let way = itself(&*known);
        // Asked with 0 for the length alone; the value itself does as well.
        let room = match usize::try_from(size) {
            Ok(size) if size > 0 => size.min(LONGEST_ATTRIBUTE),
            _ => LONGEST_ATTRIBUTE,
        };
        let mut value = Vec::with_capacity(room);
        rustix::fs::getxattr(way, name, rustix::buffer::spare_capacity(&mut value))
            .map_err(errno)?;
        Ok(value)
    }

    /// What the file managers' add-ons are told. It asks nobody but memory and the file's mark, so it is answered for
    /// everybody, like every other look at a folder.
    fn state(&self, inode: u64, known: &OwnedFd) -> Result<Option<State>> {
        let told = (self.nodes.path(inode)).and_then(|path| self.fetches.state(&path));
        let Some(told) = told else {
            return Ok(None);
        };
        // What the engine said may be a moment old; what the file is, is seen here.
        let place = match told.place {
            Place::NotSynced | Place::Downloading => told.place,
            _ if !Stat::of(known).map_err(errno)?.is_file() => told.place,
            _ if self.fetches.is_running(inode) => Place::Downloading,
            _ => match mark::read(known).map_err(failed)? {
                Marked::OnlineOnly(_) => Place::Online,
                Marked::No => Place::Here,
                Marked::Damaged => return Ok(None),
            },
        };
        Ok(Some(State { place, ..told }))
    }

    fn attribute_names(&self, inode: u64) -> Result<Vec<u8>> {
        let known = self.nodes.file(inode)?;
        let all = mark::names(&itself(&*known)).map_err(errno)?;
        Ok(all
            .split_inclusive(|byte| *byte == 0)
            .filter(|name| name.starts_with(b"user.") && !name.starts_with(mark::OURS))
            .flatten()
            .copied()
            .collect())
    }

    fn set_attribute(
        &self,
        inode: u64,
        name: &OsStr,
        value: Option<&[u8]>,
        flags: XattrFlags,
    ) -> Result<()> {
        let known = self.nodes.file(inode)?;
        if name.as_bytes().starts_with(mark::OURS) {
            return Err(Errno::EPERM);
        }
        if !name.as_bytes().starts_with(b"user.") {
            return Err(Errno::EOPNOTSUPP);
        }
        let way = itself(&*known);
        let flags = rustix::fs::XattrFlags::from_bits_retain(flags.bits().cast_unsigned());
        match value {
            Some(value) => rustix::fs::setxattr(way, name, value, flags),
            None => rustix::fs::removexattr(way, name),
        }
        .map_err(errno)
    }
}

/// What programs changed in memory maps and the kernel has not given us yet.
impl Core {
    /// Has the kernel write what programs changed in memory maps, and waits for it: `false` when that did not work for
    /// a file. Such changes are nowhere but in the kernel until it finds the time, and are gone when nobody
    /// answers for the mount any more. What is written in the ordinary way is here at once.
    ///
    /// Only a file that is open for writing can have some: a map keeps its file open, and its last end writes.
    ///
    /// Two ways, as each has a hole. The kernel is told to forget what it has of a file, before which it writes what was
    /// changed: this finds the file by its number, whatever its name and without any way into the mount. `fsync` through
    /// `top`, the open top folder of the mount, also waits for what was on its way already. `syncfs` would be one call
    /// for everything, but it waits for nothing on a FUSE file system (the kernel's `SB_I_NO_DATA_INTEGRITY`).
    ///
    /// Not on a thread that answers the kernel: they are needed for it.
    pub(crate) fn write_back(&self, top: Option<&OwnedFd>) -> bool {
        let kernel = held(&self.kernel).clone();
        let Some(kernel) = kernel else {
            return true;
        };
        let written: BTreeSet<u64> = (held(&self.files).values())
            .filter(|open| open.writes)
            .map(|open| open.inode)
            .collect();
        let mut all = true;
        for inode in written {
            let told = kernel.inval_inode(INodeNo(inode), 0, 0);
            let synced = top.map(|top| self.sync_through(top, inode));
            if let Err(problem) = &told {
                tracing::debug!(error = %problem, "the kernel does not give back what it has of a file");
            }
            all &= told.is_ok() || matches!(synced, Some(Ok(())));
        }
        all
    }

    /// `fsync` of a file as a program does it, from outside.
    fn sync_through(&self, top: &OwnedFd, inode: u64) -> io::Result<()> {
        let path = self.nodes.path(inode).ok_or(io::ErrorKind::NotFound)?;
        let how =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let file = rustix::fs::openat(top, &path, how, rustix::fs::Mode::empty())?;
        if Stat::of(&file)?.inode != inode {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(rustix::fs::fsync(&file)?)
    }
}

/// Writes at the real end of the file, wherever that is at this moment.
fn append(file: &File, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let how = rustix::io::ReadWriteFlags::APPEND;
        match rustix::io::pwritev2(file, &[IoSlice::new(data)], 0, how) {
            Ok(0) => return Err(Errno::EIO),
            Ok(written) => data = data.get(written..).unwrap_or_default(),
            Err(rustix::io::Errno::INTR) => {}
            Err(problem) => return Err(errno(problem)),
        }
    }
    Ok(())
}

fn new_time(new: Option<TimeOrNow>) -> Timespec {
    let special = |tv_nsec| Timespec { tv_sec: 0, tv_nsec };
    match new {
        None => special(UTIME_OMIT),
        Some(TimeOrNow::Now) => special(UTIME_NOW),
        Some(TimeOrNow::SpecificTime(at)) => exact(at),
    }
}

fn exact(at: SystemTime) -> Timespec {
    let (tv_sec, nanos) = time(at);
    Timespec {
        tv_sec,
        tv_nsec: nanos.into(),
    }
}

fn read_folder(folder: &OwnedFd) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in Dir::read_from(folder).map_err(errno)? {
        let entry = entry.map_err(errno)?;
        let name = OsString::from_vec(entry.file_name().to_bytes().to_vec());
        if is_ours(name.as_bytes()) {
            continue;
        }
        let mut found = entry.file_type();
        if found == FileType::Unknown {
            match Stat::at(folder, &name) {
                Ok(stat) => found = stat.kind,
                // It went meanwhile.
                Err(rustix::io::Errno::NOENT) => continue,
                Err(problem) => return Err(errno(problem)),
            }
        }
        if let Some(kind) = kind(found) {
            entries.push(Entry {
                inode: entry.ino(),
                kind,
                name,
            });
        }
    }
    Ok(entries)
}

/// The part that `fuser` drives. Its threads must never wait for a fetch.
pub(crate) struct Files(pub(crate) Arc<Core>);

fn answer(reply: ReplyEmpty, done: Result<()>) {
    match done {
        Ok(()) => reply.ok(),
        Err(problem) => reply.error(problem),
    }
}

fn answer_entry(reply: ReplyEntry, found: &Result<Found>) {
    match found {
        Ok(Found {
            attr, generation, ..
        }) => reply.entry(&VALID, attr, *generation),
        Err(problem) => reply.error(*problem),
    }
}

fn answer_attribute(reply: ReplyXattr, size: u32, value: Result<Vec<u8>>) {
    match value {
        Err(problem) => reply.error(problem),
        Ok(value) => match u32::try_from(value.len()) {
            Ok(length) if size == 0 => reply.size(length),
            Ok(length) if length <= size => reply.data(&value),
            _ => reply.error(Errno::ERANGE),
        },
    }
}

fn flags(flags: OpenFlags) -> OFlags {
    OFlags::from_bits_retain(flags.0.cast_unsigned())
}

impl Filesystem for Files {
    fn init(&mut self, _: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // Without it a file is opened first and cut afterwards, which would fetch what is about to be thrown away.
        (config.add_capabilities(InitFlags::FUSE_ATOMIC_O_TRUNC))
            .map_err(|_| io::Error::from_raw_os_error(Errno::EPROTO.code()))?;
        for wanted in [
            // Pages the kernel keeps go when the size or the time of a file changed.
            InitFlags::FUSE_AUTO_INVAL_DATA,
            InitFlags::FUSE_PARALLEL_DIROPS,
            // The storage's kernel takes setuid away when the daemon, who has no rights, writes or cuts.
            InitFlags::FUSE_HANDLE_KILLPRIV_V2,
        ] {
            // What an old kernel does not have only makes it slower.
            let _ = config.add_capabilities(wanted);
        }
        Ok(())
    }

    fn destroy(&self) {
        self.0.fetches.finish();
    }

    fn interrupt(&self, _: &Request, request: RequestId) -> Result<()> {
        // Everything else is answered soon. "Again" asks for another call, for one that is only about to wait.
        if self.0.fetches.interrupt(request.0) {
            Ok(())
        } else {
            Err(Errno::EAGAIN)
        }
    }

    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let found = match usable(name) {
            // Ours are not there.
            Err(problem) if problem == Errno::EPERM => Err(Errno::ENOENT),
            Err(problem) => Err(problem),
            Ok(name) if self.0.is_marker(parent.0, name) => Err(Errno::ENOENT),
            Ok(name) => self.0.enter(parent.0, name),
        };
        answer_entry(reply, &found);
    }

    fn forget(&self, _: &Request, inode: INodeNo, times: u64) {
        self.0.nodes.forget(inode.0, times);
    }

    fn getattr(&self, _: &Request, inode: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        match self.0.look(inode) {
            Ok((attr, _)) => reply.attr(&VALID, &attr),
            Err(problem) => reply.error(problem),
        }
    }

    fn statx(
        &self,
        _: &Request,
        inode: INodeNo,
        _: Option<FileHandle>,
        _: StatxMask,
        reply: ReplyStatx,
    ) {
        match self.0.look(inode) {
            Ok((attr, stat)) => reply.statx(&VALID, &with_birth(attr, &stat)),
            Err(problem) => reply.error(problem),
        }
    }

    fn setattr(
        &self,
        request: &Request,
        inode: INodeNo,
        changes: SetAttr,
        handle: Option<FileHandle>,
        _: bool,
        reply: ReplyAttr,
    ) {
        let then = move |changed: Result<(FileAttr, Stat)>| match changed {
            Ok((attr, _)) => reply.attr(&VALID, &attr),
            Err(problem) => reply.error(problem),
        };
        let id = request.request_id();
        self.0.change(inode, changes, handle, id, Box::new(then));
    }

    fn readlink(&self, _: &Request, inode: INodeNo, reply: ReplyData) {
        let target = (self.0.nodes.file(inode.0))
            .and_then(|known| rustix::fs::readlinkat(&*known, "", Vec::new()).map_err(errno));
        match target {
            Ok(target) => reply.data(target.as_bytes()),
            Err(problem) => reply.error(problem),
        }
    }

    fn mknod(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        kind: fuser::FileType,
        mode: Mode,
        _: Mode,
        _: u32,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        answer_entry(reply, &self.0.mknod(parent.0, name, kind, mode));
    }

    fn mkdir(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: Mode,
        _: Mode,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        answer_entry(reply, &self.0.mkdir(parent.0, name, mode));
    }

    fn unlink(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        answer(reply, self.0.remove(parent.0, name, AtFlags::empty()));
    }

    fn rmdir(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        answer(reply, self.0.remove(parent.0, name, AtFlags::REMOVEDIR));
    }

    fn symlink(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        target: &Path,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        answer_entry(reply, &self.0.symlink(parent.0, name, target));
    }

    fn rename(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        new_parent: INodeNo,
        new_name: &OsStr,
        flags: RenameFlags,
        _: Option<Owner>,
        reply: ReplyEmpty,
    ) {
        answer(
            reply,
            self.0
                .rename((parent.0, name), (new_parent.0, new_name), flags),
        );
    }

    fn link(&self, _: &Request, inode: INodeNo, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        answer_entry(reply, &self.0.link(inode.0, parent.0, name));
    }

    fn open(&self, request: &Request, inode: INodeNo, how: OpenFlags, _: bool, reply: ReplyOpen) {
        let then = move |opened: Result<u64>| match opened {
            Ok(handle) => reply.opened(FileHandle(handle), FopenFlags::empty()),
            Err(problem) => reply.error(problem),
        };
        let (id, pid) = (request.request_id(), request.pid());
        self.0.open(inode.0, flags(how), id, pid, Box::new(then));
    }

    fn create(
        &self,
        request: &Request,
        parent: INodeNo,
        name: &OsStr,
        wanted: Mode,
        _: Mode,
        how: OpenFlags,
        _: bool,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyCreate,
    ) {
        let core = &self.0;
        let how = flags(how);
        let seat = match core.seat() {
            Ok(seat) => seat,
            Err(problem) => return reply.error(problem),
        };
        let made = core.nodes.file(parent.0).and_then(|folder| {
            let new = access(how) | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
            match rustix::fs::openat(&*folder, usable(name)?, new, mode(wanted)) {
                Ok(file) => core.made(parent.0, name, wanted).map(|found| (found, file)),
                // Somebody was faster: the engine, or another program. The kernel looks again and opens what is there. It
                // holds the folder during this call, so nothing is fetched in here.
                Err(rustix::io::Errno::EXIST) if !how.contains(OFlags::EXCL) => Err(Errno::ESTALE),
                Err(problem) => Err(errno(problem)),
            }
        });
        let (found, file) = match made {
            Ok(made) => made,
            Err(problem) => return reply.error(problem),
        };
        let inode = found.stat.inode;
        if Stat::of(&file).map_or(true, |stat| stat.inode != inode) {
            // Another file took the name in this moment.
            core.nodes.forget(inode, 1);
            return reply.error(Errno::ESTALE);
        }
        let (request, pid) = (request.request_id(), request.pid());
        let known = Arc::clone(core);
        // The engine cannot hold a new file before this: it is open for writing.
        let enter = move |pass: std::result::Result<Pass, FetchFailed>| match pass {
            Ok(pass) => {
                let opener = Opener {
                    inode,
                    flags: how,
                    request,
                    pid,
                    pass,
                    seat,
                };
                let handle = known.keep(file.into(), opener);
                reply.created(
                    &VALID,
                    &found.attr,
                    found.generation,
                    FileHandle(handle),
                    FopenFlags::empty(),
                );
            }
            Err(why) => {
                known.nodes.forget(inode, 1);
                reply.error(why.errno());
            }
        };
        core.fetches.enter(inode, Some(request.0), Box::new(enter));
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        match self.0.read(handle, offset, size) {
            Ok(data) => reply.data(&data),
            Err(problem) => reply.error(problem),
        }
    }

    fn write(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        data: &[u8],
        how: WriteFlags,
        opened: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let from_cache = how.contains(WriteFlags::FUSE_WRITE_CACHE);
        let written = (self.0).write(handle, offset, data, from_cache, flags(opened));
        match written {
            Ok(length) => reply.written(length),
            Err(problem) => reply.error(problem),
        }
    }

    fn flush(&self, _: &Request, _: INodeNo, _: FileHandle, _: LockOwner, reply: ReplyEmpty) {
        // Every write is in the storage already.
        reply.ok();
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        self.0.close(handle);
        reply.ok();
    }

    fn fsync(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        data_only: bool,
        reply: ReplyEmpty,
    ) {
        let open = match self.0.handle(handle) {
            Ok(open) => open,
            Err(problem) => return reply.error(problem),
        };
        self.0.fetches.pool.run(move || {
            let done = if data_only {
                open.file.sync_data()
            } else {
                open.file.sync_all()
            };
            answer(reply, done.map_err(failed));
        });
    }

    fn opendir(&self, _: &Request, inode: INodeNo, _: OpenFlags, reply: ReplyOpen) {
        match self.0.open_folder(inode.0) {
            Ok(handle) => reply.opened(FileHandle(handle), FopenFlags::empty()),
            Err(problem) => reply.error(problem),
        }
    }

    fn readdir(
        &self,
        _: &Request,
        inode: INodeNo,
        handle: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        match self.0.list(inode, handle, offset, &mut reply) {
            Ok(()) => reply.ok(),
            Err(problem) => reply.error(problem),
        }
    }

    fn releasedir(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        _: OpenFlags,
        reply: ReplyEmpty,
    ) {
        held(&self.0.folders).remove(&handle.0);
        reply.ok();
    }

    fn fsyncdir(&self, _: &Request, _: INodeNo, handle: FileHandle, _: bool, reply: ReplyEmpty) {
        match self.0.folder(handle) {
            Ok(open) => (self.0.fetches.pool)
                .run(move || answer(reply, rustix::fs::fsync(&open.folder).map_err(errno))),
            Err(problem) => reply.error(problem),
        }
    }

    fn statfs(&self, _: &Request, _: INodeNo, reply: ReplyStatfs) {
        match rustix::fs::fstatvfs(&self.0.root) {
            Ok(disk) => {
                let small = |number: u64| u32::try_from(number).unwrap_or(u32::MAX);
                reply.statfs(
                    disk.f_blocks,
                    disk.f_bfree,
                    disk.f_bavail,
                    disk.f_files,
                    disk.f_ffree,
                    small(disk.f_bsize),
                    small(disk.f_namemax),
                    small(disk.f_frsize),
                );
            }
            Err(problem) => reply.error(errno(problem)),
        }
    }

    fn setxattr(
        &self,
        _: &Request,
        inode: INodeNo,
        name: &OsStr,
        value: &[u8],
        flags: XattrFlags,
        _: u32,
        _: bool,
        reply: ReplyEmpty,
    ) {
        answer(
            reply,
            self.0.set_attribute(inode.0, name, Some(value), flags),
        );
    }

    fn getxattr(&self, _: &Request, inode: INodeNo, name: &OsStr, size: u32, reply: ReplyXattr) {
        answer_attribute(reply, size, self.0.attribute(inode.0, name, size));
    }

    fn listxattr(&self, _: &Request, inode: INodeNo, size: u32, reply: ReplyXattr) {
        answer_attribute(reply, size, self.0.attribute_names(inode.0));
    }

    fn removexattr(&self, _: &Request, inode: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        answer(
            reply,
            self.0
                .set_attribute(inode.0, name, None, XattrFlags::empty()),
        );
    }

    fn access(&self, _: &Request, _: INodeNo, _: AccessFlags, reply: ReplyEmpty) {
        // Not asked with `default_permissions`.
        reply.ok();
    }

    fn fallocate(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        length: u64,
        how: FallocateFlags,
        reply: ReplyEmpty,
    ) {
        let how = rustix::fs::FallocateFlags::from_bits_retain(how.bits().cast_unsigned());
        let done = (self.0.handle(handle))
            .and_then(|open| rustix::fs::fallocate(&open.file, how, offset, length).map_err(errno));
        answer(reply, done);
    }

    fn lseek(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        whence: Whence,
        reply: ReplyLseek,
    ) {
        let to = match whence {
            Whence::Data => SeekFrom::Data(offset),
            Whence::Hole => SeekFrom::Hole(offset),
        };
        // The position of the descriptor itself is used by nobody.
        let found = (self.0.handle(handle))
            .and_then(|open| rustix::fs::seek(&open.file, to).map_err(errno));
        match found {
            Ok(at) => reply.offset(at),
            Err(problem) => reply.error(problem),
        }
    }

    fn copy_file_range(
        &self,
        _: &Request,
        _: INodeNo,
        _: FileHandle,
        _: u64,
        _: INodeNo,
        _: FileHandle,
        _: u64,
        _: u64,
        _: CopyFileRangeFlags,
        reply: ReplyCopyFileRange,
    ) {
        // The kernel then reads and writes, and does not ask again.
        reply.error(Errno::ENOSYS);
    }

    fn ioctl(
        &self,
        _: &Request,
        _: INodeNo,
        _: FileHandle,
        _: IoctlFlags,
        _: u32,
        _: &[u8],
        _: u32,
        reply: ReplyIoctl,
    ) {
        reply.error(Errno::ENOTTY);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::{os::unix::fs::PermissionsExt as _, sync::mpsc::channel};

    use crate::Mark;

    use super::*;
    use crate::{Contents, FileId, Filling, Moment, Wanted, pool::Pool};

    /// A drive that is never asked.
    struct Nothing;

    impl Contents for Nothing {
        fn knows(&self, _: FileId, _: &Mark) -> bool {
            false
        }

        fn cutting(&self, _: FileId, _: &Mark) -> std::result::Result<(), FetchFailed> {
            Ok(())
        }

        fn was_cut(&self, _: FileId, _: &Mark, _: bool) {}

        fn fetch(&self, _: Wanted, _: Filling) {}

        fn state(&self, _: &Path) -> Option<State> {
            None
        }
    }

    fn core(folder: &Path, open: usize) -> Arc<Core> {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        let long = Duration::from_secs(20);
        let fetches = Fetches::new(Arc::new(Nothing), Pool::new(2), long, long);
        let storage = Storage::open(folder).unwrap();
        let budget = Budget::new(8, open);
        Arc::new(Core::new(storage, fetches, Callers::default(), &budget).unwrap())
    }

    fn open(core: &Arc<Core>, inode: u64) -> Result<u64> {
        let (send, came) = channel();
        let then = Box::new(move |opened| send.send(opened).unwrap());
        core.open(inode, OFlags::RDONLY, RequestId(1), 1, then);
        came.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn programs_cannot_use_up_what_the_daemon_may_open() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a"), "x").unwrap();
        let core = core(folder.path(), 2);
        let inode = core.enter(1, OsStr::new("a")).unwrap().stat.inode;
        let one = open(&core, inode).unwrap();
        let two = core.open_folder(1).unwrap();
        assert_eq!(open(&core, inode), Err(Errno::ENFILE));
        assert_eq!(core.open_folder(1), Err(Errno::ENFILE));
        core.close(FileHandle(one));
        let three = open(&core, inode).unwrap();
        held(&core.folders).remove(&two);
        core.close(FileHandle(three));
        assert_eq!(core.share.taken(), 0);
    }

    #[test]
    fn the_rights_of_the_storage_folder_are_not_the_sync_folders() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a"), "x").unwrap();
        let core = core(folder.path(), 2);
        let change = |inode: u64, changes: SetAttr| {
            let (send, came) = channel();
            let then = Box::new(move |done: Result<_>| {
                send.send(done.map(|(attr, _): (FileAttr, Stat)| attr.perm))
                    .unwrap();
            });
            core.change(INodeNo(inode), changes, None, RequestId(1), then);
            came.recv_timeout(Duration::from_secs(20)).unwrap()
        };
        let mut open = SetAttr::default();
        open.mode = Some(Mode::from_bits_retain(0o777));
        // Not one of this user's: it would fail if it were tried.
        (open.uid, open.gid) = (Some(0), Some(0));
        assert_eq!(change(ROOT, open), Ok(0o700));
        let mode = Stat::at(CWD, folder.path()).unwrap().mode;
        assert_eq!(mode, 0o700);
        Storage::open(folder.path()).unwrap();
        // Every other file is changed.
        let inode = core.enter(1, OsStr::new("a")).unwrap().stat.inode;
        let mut only = SetAttr::default();
        only.mode = Some(Mode::from_bits_retain(0o604));
        assert_eq!(change(inode, only), Ok(0o604));
    }

    #[test]
    fn the_marker_is_not_replaced_under_another_spelling() {
        let folder = tempfile::tempdir().unwrap();
        let marker = folder.path().join(".asya-drive-root");
        std::fs::write(&marker, "marker").unwrap();
        // As in a folder that makes no difference between upper and lower case.
        std::fs::hard_link(&marker, folder.path().join(".ASYA-DRIVE-ROOT")).unwrap();
        std::fs::write(folder.path().join("a"), "x").unwrap();
        let core = core(folder.path(), 2);
        let (a, other) = (OsStr::new("a"), OsStr::new(".ASYA-DRIVE-ROOT"));
        let none = RenameFlags::empty();
        assert!(core.is_marker(ROOT, other) && !core.is_marker(ROOT, a));
        assert_eq!(core.rename((1, a), (1, other), none), Err(Errno::EPERM));
        assert_eq!(core.rename((1, other), (1, a), none), Err(Errno::EPERM));
        assert_eq!(core.remove(1, other, AtFlags::empty()), Err(Errno::EPERM));
        assert_eq!(std::fs::read(&marker).unwrap(), b"marker");
    }

    #[test]
    fn what_was_told_of_a_file_has_to_be_true_when_it_is_opened() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        let core = core(folder.path(), 9);
        let file = File::create(&path).unwrap();
        let modified = Moment {
            seconds: 1,
            nanos: 0,
        };
        let version = |name: &str| Mark::new("item", name, 1, modified).unwrap();
        let inode = core.enter(1, OsStr::new("a")).unwrap().stat.inode;
        mark::set(&file, &version("a")).unwrap();
        assert_eq!(open(&core, inode), Err(Errno::ESTALE));
        core.look(INodeNo(inode)).unwrap();
        // Now it is as told, and only the drive does not know it.
        assert_eq!(open(&core, inode), Err(Errno::EIO));
        mark::write(&file, &version("b")).unwrap();
        assert_eq!(open(&core, inode), Err(Errno::ESTALE));
        // It became an ordinary file of another length.
        mark::remove(&file).unwrap();
        file.write_all_at(b"longer", 0).unwrap();
        assert_eq!(open(&core, inode), Err(Errno::ESTALE));
        core.look(INodeNo(inode)).unwrap();
        core.close(FileHandle(open(&core, inode).unwrap()));
        // Without a name and with nobody who has it open, what is written to it would be lost.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(open(&core, inode), Err(Errno::ESTALE));
    }

    #[test]
    fn what_is_added_goes_to_the_real_end() {
        let file = tempfile::tempfile().unwrap();
        file.write_all_at(b"longer than known", 0).unwrap();
        append(&file, b"!").unwrap();
        let mut end = [0; 2];
        file.read_exact_at(&mut end, 16).unwrap();
        assert_eq!(&end, b"n!");
    }
}
