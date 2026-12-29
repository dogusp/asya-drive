//! macOS: `FSEvents`, for the sync folder with everything below it.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::{
    ffi::{CStr, OsStr, c_char, c_void},
    fs::{self, File, Metadata},
    io,
    os::{macos::fs::MetadataExt as _, unix::ffi::OsStrExt as _},
    path::{Path, PathBuf},
    ptr::NonNull,
    slice,
    sync::Arc,
};

use asya_drive_portable::join_below;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2_core_foundation::{CFArray, CFString};
use objc2_core_services::{
    ConstFSEventStreamRef, FSEventStreamContext, FSEventStreamCreate, FSEventStreamEventFlags,
    FSEventStreamEventId, FSEventStreamInvalidate, FSEventStreamRef, FSEventStreamRelease,
    FSEventStreamSetDispatchQueue, FSEventStreamStart, FSEventStreamStop,
    kFSEventStreamCreateFlagFileEvents, kFSEventStreamCreateFlagNoDefer,
    kFSEventStreamCreateFlagWatchRoot, kFSEventStreamEventFlagEventIdsWrapped,
    kFSEventStreamEventFlagHistoryDone, kFSEventStreamEventFlagItemCreated,
    kFSEventStreamEventFlagItemIsDir, kFSEventStreamEventFlagItemRenamed,
    kFSEventStreamEventFlagKernelDropped, kFSEventStreamEventFlagMount,
    kFSEventStreamEventFlagMustScanSubDirs, kFSEventStreamEventFlagRootChanged,
    kFSEventStreamEventFlagUnmount, kFSEventStreamEventFlagUserDropped,
    kFSEventStreamEventIdSinceNow,
};

use super::{About, Heard, Inbox};
use crate::own::Stamp;

/// How long the system may gather changes before it tells of them, in seconds. Reports wait longer.
const LATENCY: f64 = 0.1;

/// What is at `path`, without following a link there.
pub(super) fn about(path: &Path) -> io::Result<About> {
    fs::symlink_metadata(path).map(|about| meant(&about))
}

pub(super) fn about_file(file: &File) -> io::Result<About> {
    file.metadata().map(|about| meant(&about))
}

fn meant(about: &Metadata) -> About {
    let rest = |nanoseconds: i64| u32::try_from(nanoseconds).unwrap_or(0);
    About {
        disk: about.st_dev(),
        is_folder: about.is_dir(),
        stamp: Stamp {
            file: u128::from(about.st_ino()),
            born: Some((about.st_birthtime(), rest(about.st_birthtime_nsec()))),
            content: (!about.is_dir()).then(|| {
                (
                    about.st_size(),
                    about.st_mtime(),
                    rest(about.st_mtime_nsec()),
                )
            }),
        },
    }
}

/// What the system's calls of us work with.
struct Listener {
    /// The sync folder's path without any link in it, which is how `FSEvents` tells of what is in it.
    root: PathBuf,
    inbox: Arc<Inbox>,
}

pub(super) struct Stream {
    events: FSEventStreamRef,
    queue: DispatchRetained<DispatchQueue>,
    /// The stream has its address, so it goes after it.
    listener: Box<Listener>,
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let root = &self.listener.root;
        f.debug_struct("Stream")
            .field("root", root)
            .finish_non_exhaustive()
    }
}

// SAFETY: a stream is bound to no thread but to its queue, and only its owner calls it.
unsafe impl Send for Stream {}

impl Stream {
    /// When this returns, everything that changes from now on is heard.
    pub(super) fn open(path: &Path, inbox: &Arc<Inbox>) -> io::Result<Self> {
        let root = path.canonicalize()?;
        // FSEvents takes no other path, and APFS has no other names.
        let text = root.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
        let paths = CFArray::from_objects(&[&*CFString::from_str(text)]);
        let listener = Box::new(Listener {
            root,
            inbox: Arc::clone(inbox),
        });
        let mut context = FSEventStreamContext {
            version: 0,
            info: (&raw const *listener).cast_mut().cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: `heard` has the form of this callback; the context is copied by the call, and what it
        // points at stays until the stream is gone; the array holds texts.
        let stream = unsafe {
            FSEventStreamCreate(
                None,
                Some(heard),
                &raw mut context,
                paths.as_opaque(),
                kFSEventStreamEventIdSinceNow,
                LATENCY,
                kFSEventStreamCreateFlagFileEvents
                    | kFSEventStreamCreateFlagNoDefer
                    | kFSEventStreamCreateFlagWatchRoot,
            )
        };
        if stream.is_null() {
            return Err(io::Error::other("FSEvents gave no stream"));
        }
        let stream = Self {
            events: stream,
            // One thing after the other.
            queue: DispatchQueue::new(
                "io.github.dogusp.AsyaDrive.watch",
                DispatchQueueAttr::SERIAL,
            ),
            listener,
        };
        // SAFETY: the stream is there, and is given a queue before it is started.
        let is_started = unsafe {
            FSEventStreamSetDispatchQueue(stream.events, Some(&stream.queue));
            FSEventStreamStart(stream.events)
        };
        if is_started {
            Ok(stream)
        } else {
            Err(io::Error::other("FSEvents did not start"))
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the stream is there and has a queue; it is not used after this. Stopping one that never
        // started does nothing.
        unsafe {
            FSEventStreamStop(self.events);
            FSEventStreamInvalidate(self.events);
        }
        // A call that is under way ends before what it works with goes.
        self.queue.exec_sync(|| {});
        // SAFETY: as above; this gives it back, once.
        unsafe { FSEventStreamRelease(self.events) };
    }
}

/// Called by the system, on the stream's queue.
unsafe extern "C-unwind" fn heard(
    _: ConstFSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: NonNull<c_void>,
    flags: NonNull<FSEventStreamEventFlags>,
    _: NonNull<FSEventStreamEventId>,
) {
    // SAFETY: this is the listener of `Stream::open`, which outlives the stream.
    let listener = unsafe { &*info.cast::<Listener>() };
    // SAFETY: without `kFSEventStreamCreateFlagUseCFTypes` there are `count` texts of C, and as many flags.
    let (paths, flags) = unsafe {
        (
            slice::from_raw_parts(paths.as_ptr().cast::<*const c_char>(), count),
            slice::from_raw_parts(flags.as_ptr(), count),
        )
    };
    let heard = paths.iter().zip(flags).filter_map(|(path, flags)| {
        // SAFETY: each is a whole text, there until this returns.
        let path = unsafe { CStr::from_ptr(*path) };
        listener.meant(Path::new(OsStr::from_bytes(path.to_bytes())), *flags)
    });
    listener.inbox.put(heard.collect());
}

impl Listener {
    /// What an event says. Its flags are those of everything that happened at the path lately, so they
    /// say what may have been, and the disk says what is.
    fn meant(&self, path: &Path, flags: FSEventStreamEventFlags) -> Option<Heard> {
        let has = |some: FSEventStreamEventFlags| flags & some != 0;
        if has(kFSEventStreamEventFlagRootChanged) {
            return Some(Heard::Root);
        }
        if has(kFSEventStreamEventFlagUserDropped
            | kFSEventStreamEventFlagKernelDropped
            | kFSEventStreamEventFlagEventIdsWrapped)
        {
            return Some(Heard::Lost);
        }
        if has(kFSEventStreamEventFlagHistoryDone) {
            return None;
        }
        // A path that is not in the folder in the form expected says that something there changed all the
        // same.
        let Ok(below) = path.strip_prefix(&self.root) else {
            return Some(Heard::Lost);
        };
        let below = below
            .iter()
            .fold(PathBuf::new(), |folder, name| join_below(&folder, name));
        if has(kFSEventStreamEventFlagMustScanSubDirs
            | kFSEventStreamEventFlagMount
            | kFSEventStreamEventFlagUnmount)
        {
            return Some(Heard::Below(below));
        }
        let came = kFSEventStreamEventFlagItemCreated | kFSEventStreamEventFlagItemRenamed;
        // The sync folder was made a moment ago, perhaps, and that is no news.
        let is_new = has(came) && has(kFSEventStreamEventFlagItemIsDir) && below != Path::new("");
        Some(if is_new {
            Heard::Came(below)
        } else {
            Heard::Changed(below)
        })
    }
}
