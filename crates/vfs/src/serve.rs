//! Answering the kernel for a mounted folder, from the first question to the last.

use std::{
    fmt,
    fs::File,
    io,
    os::fd::OwnedFd,
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread,
    time::Duration,
};

use fuser::{Config, MountOption, Session, SessionACL};
use rustix::{
    fs::{AtFlags, Mode, OFlags, StatxFlags},
    process::{Resource, Rlimit, getrlimit, setrlimit},
};

use crate::{
    Callers, Contents, FetchFailed, Held, MountFailed, MountId, Mounter, NotHeld, Progress,
    Purpose, Storage, beneath,
    budget::Budget,
    fetches::{Asker, Fetches, Pass, SILENCE, UNWANTED},
    files::{Core, Files},
    hold,
    mounts::{mount_of, places_of},
    pool::Pool,
    sys::{TO_KNOW, held},
};

/// How many questions are answered at the same time. None of them waits for the network.
const THREADS: usize = 8;

/// How many files may be cut, synced and prepared for a fetch at the same time.
const WORKERS: usize = 32;

/// How long the kernel's greeting may take. It is there before the mount is.
const GREETING: Duration = Duration::from_secs(20);

/// How long the end waits for what programs changed in memory maps. It goes to this computer's disk, not to the network.
const WRITING_BACK: Duration = Duration::from_secs(10);

/// Raises the number of files this process may have open to the most the system allows it, and returns it. Usually that is
/// from 1024 to half a million: every program with an open file in a mount needs one here too.
///
/// The daemon calls it at its start. Programs it starts get the higher limit too; one that still uses `select` has to be
/// given the old one.
///
/// # Errors
///
/// What the system says. The limit is then what it was, and [`serve`] keeps to it.
pub fn raise_file_limit() -> io::Result<Option<u64>> {
    let Rlimit { current, maximum } = getrlimit(Resource::Nofile);
    if current != maximum {
        let raised = Rlimit {
            current: maximum,
            maximum,
        };
        setrlimit(Resource::Nofile, raised)?;
    }
    Ok(maximum)
}

/// Why a mount cannot be served.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeProblem {
    /// The kernel and this program did not come to terms, or the system has no thread left.
    #[error("the folder can't be served")]
    System(#[from] io::Error),
}

/// Why [`start`] gave no folder. Nothing is mounted then.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartProblem {
    /// It was not mounted.
    #[error(transparent)]
    Mount(#[from] MountFailed),
    /// It was mounted and could not be served.
    #[error(transparent)]
    Serve(#[from] ServeProblem),
}

/// How far the end of a mount is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// Nobody uses it any more, and nothing is served.
    Ended,
    /// It is unmounted, but a program still has a file or a folder of it open. It is served until that is closed or this
    /// process ends.
    StillInUse,
}

/// A folder that is served. Dropping this ends nothing.
pub struct Served {
    core: Arc<Core>,
    ended: Arc<Mutex<Receiver<()>>>,
    /// Held while the mount is taken away.
    ending: Arc<tokio::sync::Mutex<()>>,
    id: Option<MountId>,
}

impl fmt::Debug for Served {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Served").finish_non_exhaustive()
    }
}

/// Serves `storage` through the device of a fresh mount. `on_end` is called once, on a thread of its own, when the mount
/// has ended: because it was unmounted (also by somebody else), or with the error that stopped it.
///
/// It waits for the kernel's greeting, which is there already for a new mount.
///
/// # Errors
///
/// [`ServeProblem`]. The device is closed then, and the mount has to be taken away.
pub fn serve(
    device: OwnedFd,
    storage: Storage,
    contents: Arc<dyn Contents>,
    callers: Callers,
    on_end: impl FnOnce(io::Result<()>) + Send + 'static,
) -> Result<Served, ServeProblem> {
    let id = mount_of(&device);
    let pool = Pool::new(WORKERS);
    let fetches = Fetches::new(contents, Arc::clone(&pool), SILENCE, UNWANTED);
    let serving = || -> io::Result<_> {
        let core = Arc::new(Core::new(
            storage,
            Arc::clone(&fetches),
            callers,
            &Budget::of_this_process(),
        )?);
        let mut config = Config::default();
        config.mount_options = vec![MountOption::DefaultPermissions];
        config.n_threads = Some(THREADS);
        let session =
            Session::from_fd(Files(Arc::clone(&core)), device, SessionACL::Owner, config)?;
        *held(&core.kernel) = Some(session.notifier());
        let (alive, ended) = channel::<()>();
        let served = Arc::clone(&core);
        thread::Builder::new()
            .name("vfs-serve".into())
            .spawn(move || {
                let done = session.run();
                // The device has to be closed now: if the mount is still there, the kernel gives errors from then on.
                *held(&served.kernel) = None;
                served.asking.end();
                // Also when the kernel said no goodbye: nobody can wait any more.
                served.fetches.finish();
                served.fetches.pool.end();
                on_end(done);
                drop(alive);
            })?;
        Ok(Served {
            core,
            ended: Arc::new(Mutex::new(ended)),
            ending: Arc::default(),
            id,
        })
    };
    serving().map_err(|problem| {
        fetches.stop(true);
        pool.end();
        problem.into()
    })
}

/// Mounts at `place` and serves it there: [`Mounter::mount`], then [`serve`].
///
/// # Errors
///
/// [`StartProblem`]. What was mounted is unmounted again.
pub async fn start(
    mounter: &Mounter,
    place: &Path,
    storage: Storage,
    contents: Arc<dyn Contents>,
    on_end: impl FnOnce(io::Result<()>) + Send + 'static,
) -> Result<Served, StartProblem> {
    let device = mounter.mount(place).await?;
    let id = mount_of(&device);
    let serving = move || serve(device, storage, contents, Callers::default(), on_end);
    let serving = tokio::task::spawn_blocking(serving);
    // Without an end to it, a device that never says a word would hold the daemon's start up. Unmounting ends the wait
    // of the thread as well.
    let problem = match tokio::time::timeout(GREETING, serving).await {
        Ok(Ok(Ok(served))) => return Ok(served),
        Ok(Ok(Err(problem))) => problem,
        Ok(Err(problem)) => io::Error::other(problem).into(),
        Err(_) => io::Error::from(io::ErrorKind::TimedOut).into(),
    };
    let gone = match id {
        Some(id) => mounter.unmount_all_of(id).await,
        None => mounter.unmount(place).await,
    };
    if let Err(problem) = gone {
        tracing::warn!(error = %problem, "a folder that is not served stays mounted");
    }
    Err(problem.into())
}

impl Served {
    /// The fetches that are under way, the oldest first.
    #[must_use]
    pub fn fetches(&self) -> Vec<Progress> {
        self.core.fetches.progress()
    }

    /// Fetches the content of the file at `path` (from the storage folder on) without anybody opening it: "always keep
    /// on this computer", or turning files on demand off. It joins a fetch that is under way. `then` is called when the
    /// file is an ordinary one, at once if it is already, or will not become one; it must not wait.
    ///
    /// [`FetchFailed::Changed`] also when there is no such file any more.
    pub fn fetch(&self, path: &Path, then: impl FnOnce(Result<(), FetchFailed>) + Send + 'static) {
        let found = match beneath::reach(self.core.root(), path) {
            Ok(found) if found.stat.is_file() => found,
            Ok(_) => return then(Err(FetchFailed::Failed)),
            Err(_) => return then(Err(FetchFailed::Changed)),
        };
        let asker = Asker {
            path: Some(path.to_owned()),
            ..Asker::default()
        };
        let (inode, file) = (found.stat.inode, File::from(found.file));
        let fetches = Arc::clone(&self.core.fetches);
        let enter = move |pass: Result<Pass, FetchFailed>| match pass {
            Err(why) => then(Err(why)),
            Ok(pass) => {
                let come = move |came: Result<(), FetchFailed>| {
                    drop(pass);
                    then(came);
                };
                fetches.ensure(inode, &file, asker, Box::new(come));
            }
        };
        (self.core.fetches).enter(inode, None, Box::new(enter));
    }

    /// Holds the file at `path` (from the storage folder on) for the engine: no program opens, cuts or dates it until the
    /// [`Held`] is dropped. Those that try wait.
    ///
    /// It waits for the disk, but not for programs.
    ///
    /// # Errors
    ///
    /// [`NotHeld`], above all when a program has the file open.
    pub fn hold(&self, path: &Path, purpose: Purpose) -> Result<Held, NotHeld> {
        hold::hold(&self.core, path, purpose)
    }

    /// Stops the fetch of one item, for whoever waits for it: the user pressed Stop, or it was deleted on the drive.
    pub fn stop_item(&self, item: &str) {
        self.core.fetches.end_item(item);
    }

    /// Stops all fetches that are under way; new ones may begin. Before the computer sleeps: a program that waits in an
    /// `open` cannot be frozen, and that would keep it awake.
    pub fn stop_fetches(&self) {
        self.core.fetches.stop(false);
    }

    /// Stops all fetches and lets none begin. What is here is still served. The first step of [`end`](Self::end), which
    /// takes it back when the folder stays.
    pub fn stop(&self) {
        self.core.fetches.stop(true);
    }

    /// The number of the mount, by which it is found wherever its folder is; `None` where the kernel does not say it (then
    /// [`mounted_at`](crate::mounted_at) knows it, as long as the folder is where it was).
    #[must_use]
    pub fn id(&self) -> Option<MountId> {
        self.id
    }

    /// The whole end, in its order: stops the fetches, unmounts the mount `id` wherever it is now, has the kernel write
    /// what programs changed in memory maps, and waits for programs to close what they have open, but not longer than
    /// `closing`. It can be called again.
    ///
    /// After [`Finished::StillInUse`] the folder is served on, and [`write_back`](Self::write_back) has to be called right
    /// before this process ends.
    ///
    /// It goes on when the caller no longer waits for it: a folder is not left shown and stopped. Several of these for one
    /// folder come one after the other. It has to be called inside a tokio runtime.
    ///
    /// # Errors
    ///
    /// [`MountFailed`] when it is still mounted. The folder is then shown and served as before, and its files are fetched
    /// again. What programs changed was written all the same.
    pub async fn end(
        &self,
        mounter: &Mounter,
        id: MountId,
        closing: Duration,
    ) -> Result<Finished, MountFailed> {
        let (this, mounter) = (self.again(), mounter.clone());
        let ending = tokio::spawn(async move { this.end_now(&mounter, id, closing).await });
        ending
            .await
            .unwrap_or_else(|problem| Err(MountFailed::System(problem.to_string())))
    }

    /// The same folder for a task of its own.
    fn again(&self) -> Self {
        Self {
            core: Arc::clone(&self.core),
            ended: Arc::clone(&self.ended),
            ending: Arc::clone(&self.ending),
            id: self.id,
        }
    }

    async fn end_now(
        &self,
        mounter: &Mounter,
        id: MountId,
        closing: Duration,
    ) -> Result<Finished, MountFailed> {
        let _alone = self.ending.lock().await;
        self.stop();
        // Asked first: once it has ended, the kernel may give its number to the next mount.
        if self.wait(Duration::ZERO) == Finished::Ended {
            return Ok(Finished::Ended);
        }
        // Afterwards there is no way in.
        let top = tokio::task::spawn_blocking(move || top_of(id)).await;
        let unmounted = mounter.unmount_all_of(id).await;
        if !self.flush(top.ok().flatten(), WRITING_BACK).await {
            tracing::warn!("what a program changed in a memory map may not be in its file");
        }
        if let Err(problem) = unmounted {
            // Looked at and not believed: the answer can have been lost after it was done. Only a mount that is seen is
            // opened again. Of one that is gone, or may be, the files belong to the next mount.
            let places = tokio::task::spawn_blocking(move || places_of(id)).await;
            match places {
                Ok(Ok(places)) if places.is_empty() => {}
                Ok(Ok(_)) => {
                    self.core.fetches.resume();
                    return Err(problem);
                }
                _ => return Err(problem),
            }
        }
        let ended = Arc::clone(&self.ended);
        let waited = tokio::task::spawn_blocking(move || wait_for(&ended, closing)).await;
        Ok(waited.unwrap_or(Finished::StillInUse))
    }

    /// Has the kernel write what programs changed in memory maps of files they still have open. For the last moment of
    /// this process, when [`end`](Self::end) said [`Finished::StillInUse`]: what is changed after this is lost, as when
    /// the computer loses its power. It takes no longer than `within`.
    ///
    /// Returns whether everything was written in that time. If not, the connection to the kernel is cut: a thread that
    /// waits for an answer this process no longer gives could otherwise not be ended by anything, and the process neither.
    /// So nothing is served after `false`.
    pub async fn write_back(&self, id: MountId, within: Duration) -> bool {
        if self.wait(Duration::ZERO) == Finished::Ended {
            return true;
        }
        let whole = self.flush(None, within).await;
        if !whole {
            tracing::warn!(
                "what a program changed in a memory map is lost with the end of Asya Drive"
            );
            if let Err(problem) = id.abort() {
                tracing::warn!(error = %problem, "the connection of a mount can't be cut");
            }
        }
        whole
    }

    /// Does [`Core::write_back`] on a thread of its own, which the runtime does not wait for at its end.
    async fn flush(&self, top: Option<OwnedFd>, within: Duration) -> bool {
        let core = Arc::clone(&self.core);
        let (send, done) = tokio::sync::oneshot::channel();
        let started = thread::Builder::new()
            .name("vfs-flush".into())
            .spawn(move || {
                let whole = core.write_back(top.as_ref());
                // Before the answer: while it is open, the mount is in use.
                drop(top);
                let _ = send.send(whole);
            });
        match started {
            Ok(_) => matches!(tokio::time::timeout(within, done).await, Ok(Ok(true))),
            Err(problem) => {
                tracing::warn!(error = %problem, "no thread for the end of a mount");
                false
            }
        }
    }

    /// Waits for the end of the mount, on this thread, but not longer than `within`.
    #[must_use]
    pub fn wait(&self, within: Duration) -> Finished {
        wait_for(&self.ended, within)
    }
}

fn wait_for(ended: &Mutex<Receiver<()>>, within: Duration) -> Finished {
    match held(ended).recv_timeout(within) {
        Err(RecvTimeoutError::Timeout) => Finished::StillInUse,
        Ok(()) | Err(RecvTimeoutError::Disconnected) => Finished::Ended,
    }
}

/// The top folder of the mount `id`, opened so that the mount can be reached after it was unmounted. Nothing is asked of
/// the mount for it.
fn top_of(id: MountId) -> Option<OwnedFd> {
    let places = places_of(id).ok()?;
    places.into_iter().find_map(|place| {
        let top = rustix::fs::open(&place, TO_KNOW | OFlags::DIRECTORY, Mode::empty()).ok()?;
        // Something else may lie over it.
        let how = AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC;
        let stat = rustix::fs::statx(&top, "", how, StatxFlags::TYPE).ok()?;
        (id == MountId::new(stat.stx_dev_major, stat.stx_dev_minor)).then_some(top)
    })
}
