//! Showing a folder through the mount of `asya-drive-vfs`.
//!
//! The order is the one the crate asks for: the daemon owns its name, the place is prepared, the mount is made by the
//! mounting program and served here. At the end the engine is gone, the fetches are stopped, the mount is taken away,
//! what programs changed in memory maps is written, and what they still have open is served until they close it. Right
//! before this process ends the last of it is written once more ([`Means::finish`]).

use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use asya_drive_desktop::system::System;
use asya_drive_engine::Placeholders;
use asya_drive_ipc::{
    BoxFuture, OwnerCheck,
    types::{FilesUnavailable, WhenOpened, WhenOpenedResult},
};
use asya_drive_log::chain;
use asya_drive_vfs::{
    ATTRIBUTE, Finished, MountFailed, MountId, Mounter, PlaceProblem, Served, StartProblem,
    Storage, mounted_at, places_of, prepare, raise_file_limit, start,
};
use rustix::{
    fs::{AtFlags, Mode, OFlags, RenameFlags, XattrFlags},
    io::Errno,
};
use tracing::{debug, info, warn};

use super::{Fetch, Going, Kept, Means, NotShown, Show, Shown, in_use, moves};
use crate::mounted::{FromTheDrive, Mounted};

/// Where the system's program for mounts is (`asya-drive-vfs` runs it from the same places).
const PROGRAMS: [&str; 4] = [
    "/usr/bin/fusermount3",
    "/bin/fusermount3",
    "/usr/sbin/fusermount3",
    "/run/wrappers/bin/fusermount3",
];

/// How long programs have to close what they have open before the end is no longer waited for. They keep it: it is
/// served as long as this program runs.
const CLOSING: Duration = Duration::from_millis(500);

/// What stands for a program that has files of a folder open that is out of view, and that nobody can look into.
const UNNAMED: &str = "a program that can't be named";

/// How long the last writing may take, right before this process ends. It goes to this computer's disk.
const LAST_WRITING: Duration = Duration::from_secs(5);

/// Shows folders through mounts.
pub(super) struct Mounts {
    mounter: Mounter,
    /// Every mount of this process that somebody may still use, also those that are out of view.
    all: Mutex<Vec<Known>>,
    /// What installs what is missing, on this distribution.
    install: Option<&'static str>,
}

/// A mount of this process.
struct Known {
    served: Arc<Served>,
    id: MountId,
    /// Where it was made.
    place: PathBuf,
}

impl Mounts {
    pub(super) fn new(session: &zbus::Connection, system: &System, check: OwnerCheck) -> Self {
        match raise_file_limit() {
            Ok(limit) => debug!(?limit, "the limit of open files"),
            // The mount keeps to the limit there is.
            Err(error) => warn!(%error, "the limit of open files stays as it is"),
        }
        Self {
            mounter: Mounter::new(session, check),
            all: Mutex::default(),
            install: system.distribution.as_deref().and_then(install),
        }
    }

    fn all(&self) -> MutexGuard<'_, Vec<Known>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers a mount until nobody uses it any more.
    fn remember(&self, served: &Arc<Served>, id: MountId, place: &Path) {
        let mut all = self.all();
        all.retain(|known| known.served.wait(Duration::ZERO) == Finished::StillInUse);
        all.push(Known {
            served: Arc::clone(served),
            id,
            place: place.to_owned(),
        });
    }

    fn not_shown(&self, why: FilesUnavailable, details: String) -> NotShown {
        let command = self.install.filter(|_| why == FilesUnavailable::NoFuse);
        NotShown {
            why,
            details,
            command: command.map(str::to_owned),
            place: None,
        }
    }
}

/// What the user reads when something else lies over the folder's place.
const COVERED: &str = "Something else is mounted at the folder's place. Unmount it, and your files are shown again. \
                       Asya Drive touched nothing in it.";

/// Whether something that is not ours is mounted at `place`: a disk, a network folder, a bind mount. What it shows is
/// not the folder's place, so nothing may be written into it, and it is not for us to take away. The system's table of
/// mounts is read, which asks the mount itself nothing. **This blocks.**
fn is_covered(place: &Path) -> io::Result<bool> {
    let (Some(above), Some(name)) = (place.parent(), place.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let place = match above.canonicalize() {
        Ok(above) => above.join(name),
        // Without the folder above it nothing is mounted there.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let table = std::fs::read("/proc/self/mountinfo")?;
    Ok(has_foreign(&table, &place))
}

/// [`is_covered`] in the text of `/proc/self/mountinfo` (`proc_pid_mountinfo(5)`).
fn has_foreign(table: &[u8], place: &Path) -> bool {
    // As the kernel writes it: these bytes in octal.
    let mut written = Vec::new();
    for &byte in place.as_os_str().as_bytes() {
        if matches!(byte, b' ' | b'\t' | b'\n' | b'\\') {
            written.extend(format!("\\{byte:03o}").bytes());
        } else {
            written.push(byte);
        }
    }
    table.split(|byte| *byte == b'\n').any(|line| {
        let mut fields = line.split(|byte| *byte == b' ');
        let is_there = fields.nth(4) == Some(written.as_slice());
        // Any number of optional fields, then a lone hyphen, then the type.
        let kind = fields.skip_while(|field| *field != b"-").nth(1);
        is_there && kind.is_some_and(|kind| kind != b"fuse.asya-drive")
    })
}

/// The command that installs `fusermount3` on the distribution with the id `id`.
fn install(id: &str) -> Option<&'static str> {
    Some(match id {
        "fedora" | "rhel" | "centos" | "rocky" | "almalinux" => "sudo dnf install fuse3",
        "debian" | "ubuntu" | "linuxmint" | "pop" | "zorin" | "elementary" | "neon" => {
            "sudo apt install fuse3"
        }
        "opensuse-tumbleweed" | "opensuse-leap" | "opensuse-slowroll" | "sles" => {
            "sudo zypper install fuse3"
        }
        "arch" | "manjaro" | "endeavouros" | "cachyos" => "sudo pacman -S fuse3",
        _ => return None,
    })
}

/// The kernel's name of the file systems that are known to be in the way, for the interface.
fn name_of(kind: u32) -> Option<&'static str> {
    Some(match kind {
        0x4d44 => "vfat",
        0x2011_bab0 => "exfat",
        0x5346_544e | 0x7366_746e => "ntfs",
        0x6573_5546 => "fuse",
        _ => return None,
    })
}

/// What was tried in a folder and did not work.
enum Tried {
    /// The disk keeps no marks, or cannot rename without replacing.
    Disk,
    /// Nothing can be made beside the folder, so nothing can be moved there either.
    Beside(io::Error),
}

/// Tries in `folder` what files on demand need of its disk, with a file of a moment.
fn try_disk(folder: &Path) -> Result<(), Tried> {
    let beside = |errno: Errno| Tried::Beside(errno.into());
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let opened = rustix::fs::open(folder, how, Mode::empty()).map_err(beside)?;
    let number = std::process::id();
    let (first, second) = (
        format!(".asya-drive-try-{number}"),
        format!(".asya-drive-try-{number}-b"),
    );
    let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let forget = |name: &str| {
        // There may be none.
        let _ = rustix::fs::unlinkat(&opened, name, AtFlags::empty());
    };
    // What an earlier try left that was ended by force: the number is this process's now.
    forget(&first);
    forget(&second);
    let file = rustix::fs::openat(&opened, first.as_str(), how, Mode::RUSR | Mode::WUSR)
        .map_err(beside)?;
    let marks = rustix::fs::fsetxattr(&file, ATTRIBUTE, b"1", XattrFlags::empty());
    let moves = rustix::fs::renameat_with(
        &opened,
        first.as_str(),
        &opened,
        second.as_str(),
        RenameFlags::NOREPLACE,
    );
    forget(&first);
    forget(&second);
    match marks.and(moves) {
        Ok(()) => Ok(()),
        Err(Errno::OPNOTSUPP | Errno::INVAL | Errno::NOSYS) => Err(Tried::Disk),
        Err(errno) => Err(beside(errno)),
    }
}

/// What is wrong with the disk of `folder`, which need not exist yet.
fn disk_problem(folder: &Path) -> Option<WhenOpened> {
    let unknown = |details: String| WhenOpened {
        details: Some(details),
        ..WhenOpened::new(WhenOpenedResult::Unknown)
    };
    let parent = folder.parent()?;
    if folder.is_dir() && !moves::is_beneath(folder, parent).unwrap_or(false) {
        return Some(unknown(
            "The folder is the top of a disk, which can't be moved. Choose a folder inside it."
                .to_owned(),
        ));
    }
    // The folders above it are made with it.
    let there = parent.ancestors().find(|folder| folder.is_dir())?;
    match try_disk(there) {
        Ok(()) => None,
        Err(Tried::Disk) => {
            let kind = rustix::fs::statfs(there).ok();
            let kind = kind.and_then(|found| u32::try_from(found.f_type).ok());
            Some(WhenOpened {
                file_system: kind.and_then(name_of).map(str::to_owned),
                ..WhenOpened::new(WhenOpenedResult::FileSystem)
            })
        }
        Err(Tried::Beside(error)) => Some(unknown(format!(
            "Asya Drive can't put anything beside the folder: {error}"
        ))),
    }
}

impl Means for Mounts {
    fn possible(&self, folder: &Path) -> WhenOpened {
        if !PROGRAMS.iter().any(|program| Path::new(program).is_file()) {
            return WhenOpened {
                command: self.install.map(str::to_owned),
                ..WhenOpened::new(WhenOpenedResult::NoFuse)
            };
        }
        if let Err(error) = OpenOptions::new().read(true).write(true).open("/dev/fuse") {
            return WhenOpened {
                details: Some(format!("/dev/fuse: {error}")),
                ..WhenOpened::new(WhenOpenedResult::NotAllowed)
            };
        }
        if let Some(problem) = disk_problem(folder) {
            return problem;
        }
        let programs = in_use::programs_in(folder);
        if programs.is_empty() {
            WhenOpened::new(WhenOpenedResult::Possible)
        } else {
            WhenOpened {
                programs: Some(programs),
                ..WhenOpened::new(WhenOpenedResult::FolderInUse)
            }
        }
    }

    fn programs_in(&self, place: &Path) -> Vec<String> {
        let mut names: BTreeSet<String> = in_use::programs_in(place).into_iter().collect();
        // What was opened through a mount that is out of view by now has no path any more, and is still served.
        let mounts: Vec<(Arc<Served>, MountId)> = {
            let all = self.all();
            let of_place = all.iter().filter(|known| known.place == place);
            of_place
                .map(|known| (Arc::clone(&known.served), known.id))
                .collect()
        };
        for (served, id) in mounts {
            if served.wait(Duration::ZERO) == Finished::Ended {
                continue;
            }
            let on_it = in_use::programs_on(id.numbers());
            // One in view is served though nobody uses it.
            let is_unnamed = on_it.is_empty()
                && places_of(id).is_ok_and(|places| places.is_empty())
                && served.wait(CLOSING) == Finished::StillInUse;
            names.extend(on_it);
            if is_unnamed {
                names.insert(UNNAMED.to_owned());
            }
        }
        names.into_iter().collect()
    }

    fn forget(&self, what: Going) -> BoxFuture<'_, Result<Option<Kept>, String>> {
        Box::pin(async move {
            let place = what.place;
            let at = place.clone();
            match tokio::task::spawn_blocking(move || is_covered(&at)).await {
                Ok(Ok(false)) => {}
                Ok(Ok(true)) => return Err(COVERED.to_owned()),
                Ok(Err(error)) => return Err(error.to_string()),
                Err(error) => return Err(error.to_string()),
            }
            let taken = self.take_away(&place).await;
            taken.map(|()| None).map_err(|failed| chain(&failed))
        })
    }

    fn show(&self, what: Show) -> BoxFuture<'_, Result<Arc<dyn Shown>, NotShown>> {
        Box::pin(async move {
            let Show {
                place,
                storage,
                note,
                supply,
                ended,
            } = what;
            let system = |details: String| self.not_shown(FilesUnavailable::System, details);
            // Before anything is looked at there: it may be a disk of somebody else.
            let at = place.clone();
            match tokio::task::spawn_blocking(move || is_covered(&at)).await {
                Ok(Ok(false)) => {}
                Ok(Ok(true)) => {
                    return Err(self.not_shown(FilesUnavailable::PlaceTaken, COVERED.to_owned()));
                }
                Ok(Err(error)) => return Err(system(error.to_string())),
                Err(error) => return Err(system(error.to_string())),
            }
            // What a daemon left that was ended by force lies over the place.
            self.take_away(&place)
                .await
                .map_err(|failed| self.of_the_mount(&failed))?;
            let at = place.clone();
            let ready = tokio::task::spawn_blocking(move || {
                prepare(&at, &note).map_err(|problem| {
                    let why = match problem {
                        PlaceProblem::Prepare(_) => FilesUnavailable::System,
                        _ => FilesUnavailable::PlaceTaken,
                    };
                    (why, chain(&problem))
                })?;
                // A program that is in the storage folder itself can have opened it up, and older versions let one do
                // that through the mount. It would be refused at every start.
                Storage::close_to_others(&storage)
                    .and_then(|()| Storage::open(&storage))
                    .map_err(|problem| (FilesUnavailable::System, chain(&problem)))
            });
            let storage = ready
                .await
                .map_err(|error| system(error.to_string()))?
                .map_err(|(why, details)| self.not_shown(why, details))?;
            let on_end = move |result: io::Result<()>| {
                if let Err(error) = result {
                    warn!(%error, "a folder with files on demand is no longer served");
                }
                ended();
            };
            let contents = Arc::new(FromTheDrive(supply));
            let served = start(&self.mounter, &place, storage, contents, on_end)
                .await
                .map_err(|problem| match &problem {
                    StartProblem::Mount(failed) => self.of_the_mount(failed),
                    _ => system(chain(&problem)),
                })?;
            let mut mount = Mount {
                served: Arc::new(served),
                mounter: self.mounter.clone(),
                id: None,
                place: place.clone(),
            };
            mount.id = mount.served.id();
            if mount.id.is_none() {
                // An older kernel does not say it of the device.
                let id = tokio::task::spawn_blocking(move || mounted_at(&place)).await;
                mount.id = id.ok().and_then(Result::ok).flatten();
            }
            if let Some(id) = mount.id {
                self.remember(&mount.served, id, &mount.place);
            } else {
                // Somebody unmounted or moved it in this moment. Nobody would find it again.
                if let Err(error) = mount.end().await {
                    warn!(%error, "a folder that was moved while it was shown may still be mounted");
                }
                return Err(system("The folder was moved.".to_owned()));
            }
            info!("a folder shows its files on demand");
            Ok(Arc::new(mount) as Arc<dyn Shown>)
        })
    }

    fn finish(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let all = std::mem::take(&mut *self.all());
            let writing = all.iter().map(|known| {
                // One that has ended has nothing to write. What cannot be written in time is said there.
                known.served.write_back(known.id, LAST_WRITING)
            });
            futures_util::future::join_all(writing).await;
        })
    }
}

impl Mounts {
    fn of_the_mount(&self, failed: &MountFailed) -> NotShown {
        let why = match failed {
            MountFailed::NoFuse(_) => FilesUnavailable::NoFuse,
            MountFailed::NotAllowed(_) => FilesUnavailable::NotAllowed,
            MountFailed::PlaceTaken(_) => FilesUnavailable::PlaceTaken,
            _ => FilesUnavailable::System,
        };
        self.not_shown(why, chain(failed))
    }

    /// Unmounts what is at `place`, if anything of ours is.
    async fn take_away(&self, place: &Path) -> Result<(), MountFailed> {
        let at = place.to_owned();
        let is_there = tokio::task::spawn_blocking(move || asya_drive_vfs::is_mounted(&at)).await;
        match is_there {
            // Nothing is there, not even the folders above it.
            Ok(Ok(false)) => Ok(()),
            Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(Ok(true)) => self.mounter.unmount(place).await,
            Ok(Err(error)) => Err(MountFailed::System(error.to_string())),
            Err(error) => Err(MountFailed::System(error.to_string())),
        }
    }
}

/// A mount that is served.
struct Mount {
    served: Arc<Served>,
    mounter: Mounter,
    /// By this it is found when a folder above it was renamed; `None` only until that is known.
    id: Option<MountId>,
    /// Where it was made.
    place: PathBuf,
}

impl Shown for Mount {
    fn placeholders(&self) -> Arc<dyn Placeholders> {
        Arc::new(Mounted(Arc::clone(&self.served)))
    }

    fn fetches(&self) -> Vec<Fetch> {
        let under_way = self.served.fetches().into_iter();
        under_way
            .map(|fetch| Fetch {
                item: fetch.wanted.mark.item().to_owned(),
                path: fetch.wanted.path,
                program: fetch.wanted.program,
                size: fetch.wanted.mark.size(),
                written: fetch.written,
                since: fetch.since,
            })
            .collect()
    }

    fn stop_item(&self, item: &str) {
        self.served.stop_item(item);
    }

    fn stop_fetches(&self) {
        self.served.stop_fetches();
    }

    fn end(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let finished = if let Some(id) = self.id {
                self.served.end(&self.mounter, id, CLOSING).await
            } else {
                // It was in view for a moment only.
                self.served.stop();
                let gone = self.mounter.unmount(&self.place).await;
                let served = Arc::clone(&self.served);
                let waited = tokio::task::spawn_blocking(move || served.wait(CLOSING)).await;
                gone.map(|()| waited.unwrap_or(Finished::StillInUse))
            };
            if finished.map_err(|failed| chain(&failed))? == Finished::StillInUse {
                info!("a program still has files of a folder open that is no longer shown");
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    reason = "a panic is how a test fails, and one that is left out says so"
)]
mod tests {
    use std::{
        fs,
        io::Write as _,
        os::unix::fs::PermissionsExt as _,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use asya_drive_engine::Supply;
    use asya_drive_ipc::BUS_NAME;
    use asya_drive_test_bus::{TestBus, wait_for_owner};
    use asya_drive_vfs::{MOUNT_NAME, NOTE, is_mounted, serve_mounts};

    use super::*;

    const LONG: Duration = Duration::from_secs(30);

    async fn read(path: PathBuf) -> io::Result<Vec<u8>> {
        // Beside the runtime: the mount answers from here.
        tokio::task::spawn_blocking(move || fs::read(path))
            .await
            .unwrap()
    }

    fn programs(mounts: &Mounts, place: &Path) -> Vec<String> {
        Means::programs_in(mounts, place)
    }

    #[tokio::test(flavor = "multi_thread")]
    #[allow(
        clippy::too_many_lines,
        reason = "one mounting program, and what happens to its folders one after the other"
    )]
    async fn a_real_mount_shows_the_storage_folder_and_goes_again() {
        if std::env::var_os("ASYA_DRIVE_TEST_NO_FUSE").is_some_and(|value| !value.is_empty()) {
            eprintln!("SKIPPED: ASYA_DRIVE_TEST_NO_FUSE is set");
            return;
        }
        let bus = TestBus::builder().start_or_fail();
        let daemon = bus.connect().await.unwrap();
        daemon.request_name(BUS_NAME).await.unwrap();
        let program = bus.connect().await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let mounting = tokio::spawn(async move {
            let check = OwnerCheck::unchecked_for_development();
            let stopped = async {
                // Also when the test is over.
                let _ = stopped.await;
            };
            serve_mounts(&program, check, LONG, stopped).await
        });
        wait_for_owner(&daemon, MOUNT_NAME, LONG).await.unwrap();
        let mounts = Mounts {
            mounter: Mounter::new(&daemon, OwnerCheck::unchecked_for_development()),
            all: Mutex::default(),
            install: None,
        };
        let dir = crate::testing::temporary_folder();
        let (place, storage) = (dir.path().join("One Drive"), dir.path().join(".storage"));
        crate::testing::private_folder(&storage);
        fs::write(storage.join("a.txt"), b"alpha").unwrap();
        let ends = Arc::new(AtomicUsize::new(0));
        let show = || {
            let ends = Arc::clone(&ends);
            Show {
                place: place.clone(),
                storage: storage.clone(),
                note: "It isn't running.".to_owned(),
                supply: Supply::new(),
                ended: Box::new(move || {
                    ends.fetch_add(1, Ordering::SeqCst);
                }),
            }
        };
        let shown = mounts.show(show()).await.unwrap();
        assert_eq!(read(place.join("a.txt")).await.unwrap(), b"alpha");
        assert!(read(place.join(NOTE)).await.is_err(), "it lies below");
        assert!(shown.fetches().is_empty());
        // Before a removal it is asked who uses it: the end does not wait for them.
        assert_eq!(programs(&mounts, &place), Vec::<String>::new());
        let file = place.join("a.txt");
        let file = tokio::task::spawn_blocking(move || fs::File::open(file).unwrap());
        let mut reader = std::process::Command::new("sleep")
            .arg("600")
            .stdin(file.await.unwrap())
            .spawn()
            .unwrap();
        // It is a copy of this one until its own program runs.
        let is_named = async || {
            let named = async {
                while programs(&mounts, &place) != ["sleep"] {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(LONG, named).await
        };
        let named = is_named().await;
        reader.kill().unwrap();
        reader.wait().unwrap();
        named.unwrap();
        assert_eq!(programs(&mounts, &place), Vec::<String>::new());
        shown.end().await.unwrap();
        assert!(!is_mounted(&place).unwrap());
        assert_eq!(read(place.join(NOTE)).await.unwrap(), b"It isn't running.");
        let told = async {
            // On a thread of its own.
            while ends.load(Ordering::SeqCst) != 1 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(LONG, told).await.unwrap();

        // One that was left mounted does not keep the next one from it, nor the files from going back.
        let left = mounts.show(show()).await.unwrap();
        let again = mounts.show(show()).await.unwrap();
        assert_eq!(read(place.join("a.txt")).await.unwrap(), b"alpha");
        let going = Going {
            place: place.clone(),
            storage: storage.clone(),
            has_account: true,
        };
        let forget = || mounts.forget(going.clone());
        assert_eq!(forget().await.unwrap(), None);
        assert!(!is_mounted(&place).unwrap());
        assert_eq!(forget().await.unwrap(), None);
        drop((left, again));

        // Somebody opened the storage folder up: it is closed again, and shown as before.
        fs::set_permissions(&storage, fs::Permissions::from_mode(0o755)).unwrap();
        let shown = mounts.show(show()).await.unwrap();
        assert_eq!(
            fs::metadata(&storage).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // A program keeps a file open over the end. What it wrote is there, and what it writes then comes too.
        let file = place.join("a.txt");
        let mut open = tokio::task::spawn_blocking(move || {
            let mut open = OpenOptions::new().append(true).open(file)?;
            open.write_all(b" one")?;
            io::Result::Ok(open)
        })
        .await
        .unwrap()
        .unwrap();
        let mut reader = std::process::Command::new("sleep")
            .arg("600")
            .stdin(open.try_clone().unwrap())
            .spawn()
            .unwrap();
        let named = is_named().await;
        shown.end().await.unwrap();
        // What it has open is in no folder any more, and it is named all the same.
        let named_after = programs(&mounts, &place);
        reader.kill().unwrap();
        reader.wait().unwrap();
        named.unwrap();
        assert_eq!(named_after, ["sleep"]);
        // This very process is left, which is not looked for.
        assert_eq!(programs(&mounts, &place), [UNNAMED]);
        assert!(!is_mounted(&place).unwrap());
        assert!(!mounts.all().is_empty());
        assert_eq!(fs::read(storage.join("a.txt")).unwrap(), b"alpha one");
        let open = tokio::task::spawn_blocking(move || {
            open.write_all(b" two").unwrap();
            open
        });
        let open = open.await.unwrap();
        tokio::time::timeout(LONG, mounts.finish()).await.unwrap();
        assert_eq!(fs::read(storage.join("a.txt")).unwrap(), b"alpha one two");
        assert!(mounts.all().is_empty());
        assert_eq!(programs(&mounts, &place), Vec::<String>::new());
        tokio::task::spawn_blocking(move || drop(open))
            .await
            .unwrap();
        fs::write(storage.join("a.txt"), b"alpha").unwrap();
        // With nothing in use there is nothing to wait for.
        mounts.finish().await;

        // A folder above it is renamed while it is shown: it is found where it is now.
        let (here, there) = (dir.path().join("here"), dir.path().join("there"));
        fs::create_dir(&here).unwrap();
        let moved = Show {
            place: here.join("One Drive"),
            ..show()
        };
        let shown = mounts.show(moved).await.unwrap();
        fs::rename(&here, &there).unwrap();
        assert!(is_mounted(&there.join("One Drive")).unwrap());
        assert_eq!(read(there.join("One Drive/a.txt")).await.unwrap(), b"alpha");
        shown.end().await.unwrap();
        assert!(!is_mounted(&there.join("One Drive")).unwrap());
        shown.end().await.unwrap();
        fs::set_permissions(there.join("One Drive"), fs::Permissions::from_mode(0o700)).unwrap();

        // What the user has at the place is not covered.
        fs::set_permissions(&place, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(place.join("mine.txt"), b"mine").unwrap();
        let refused = mounts.show(show()).await.err().unwrap();
        assert_eq!(refused.why, FilesUnavailable::PlaceTaken);
        assert_eq!(fs::read(place.join("mine.txt")).unwrap(), b"mine");
        stop.send(()).unwrap();
        // It stays for a daemon that still runs with something mounted; nothing is.
        tokio::time::timeout(LONG, mounting)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[test]
    fn what_others_mounted_over_the_place_is_seen() {
        let line = |place: &str, kind: &str| {
            format!("36 35 98:0 / {place} rw,nosuid shared:1 master:2 - {kind} source rw\n")
        };
        let place = Path::new("/home/ada/One \\Drive");
        let text = r"/home/ada/One\040\134Drive";
        let ours = line(text, "fuse.asya-drive");
        for (table, covered) in [
            (String::new(), false),
            ("broken\n\n".to_owned(), false),
            (ours.clone(), false),
            (line("/home/ada", "btrfs"), false),
            (line("/home/ada/One", "ext4"), false),
            // Inside the folder, which is something else.
            (line(&format!("{text}/x"), "ext4"), false),
            (line(text, "ext4"), true),
            (line(text, "fuse.sshfs"), true),
            // Over ours, and below it.
            (format!("{ours}{}", line(text, "btrfs")), true),
            (format!("{}{ours}", line(text, "btrfs")), true),
        ] {
            assert_eq!(has_foreign(table.as_bytes(), place), covered, "{table}");
        }
        // A mount that every computer has.
        assert!(is_covered(Path::new("/proc")).unwrap());
        let dir = crate::testing::temporary_folder();
        assert!(!is_covered(&dir.path().join("a/b/c")).unwrap());
        assert!(!is_covered(&dir.path().join("a")).unwrap());
    }

    /// Somebody mounted a folder of theirs over the place: nothing is written into it or taken away, and what lies below
    /// stays as it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_mount_of_somebody_else_is_left_alone() {
        use crate::on_demand::tests::{AlsoAt, may_mount};

        if !may_mount("on_demand::mount::tests::a_mount_of_somebody_else_is_left_alone") {
            return;
        }
        let bus = TestBus::builder().start_or_fail();
        let mounts = Mounts {
            // Nobody is there who mounts: it is refused before anybody would be asked.
            mounter: Mounter::new(
                &bus.connect().await.unwrap(),
                OwnerCheck::unchecked_for_development(),
            ),
            all: Mutex::default(),
            install: None,
        };
        let dir = crate::testing::temporary_folder();
        let folder = |name: &str| {
            let folder = dir.path().join(name);
            crate::testing::private_folder(&folder);
            folder
        };
        let (place, storage, theirs) = (folder("One Drive"), folder(".storage"), folder("theirs"));
        fs::write(storage.join("a.txt"), b"alpha").unwrap();
        // With nothing in it, it looks like a free place.
        let mounted = AlsoAt::mount(&theirs, &place);
        assert!(is_covered(&place).unwrap());
        let show = Show {
            place: place.clone(),
            storage: storage.clone(),
            note: "It isn't running.".to_owned(),
            supply: Supply::new(),
            ended: Box::new(|| {}),
        };
        let refused = mounts.show(show).await.err().unwrap();
        assert_eq!(refused.why, FilesUnavailable::PlaceTaken);
        assert_eq!(refused.details, COVERED);
        let going = Going {
            place: place.clone(),
            storage: storage.clone(),
            has_account: false,
        };
        let forgotten = mounts.forget(going).await;
        assert_eq!(forgotten, Err(COVERED.to_owned()));
        assert!(is_covered(&place).unwrap(), "it is still there");
        assert_eq!(fs::read_dir(&theirs).unwrap().count(), 0);
        assert_eq!(
            fs::metadata(&theirs).unwrap().permissions().mode() & 0o777,
            0o700
        );
        drop(mounted);
        assert!(!is_covered(&place).unwrap());
        assert_eq!(fs::read_dir(&place).unwrap().count(), 0);
        assert_eq!(fs::read(storage.join("a.txt")).unwrap(), b"alpha");
    }

    #[test]
    fn a_disk_that_can_is_told_from_one_that_cannot() {
        let dir = crate::testing::temporary_folder();
        let folder = dir.path().join("a/OneDrive");
        assert_eq!(disk_problem(&folder), None);
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(disk_problem(&folder), None);
        let left: Vec<_> = std::fs::read_dir(dir.path().join("a")).unwrap().collect();
        assert_eq!(left.len(), 1, "the try leaves nothing");
        // The top of a disk.
        let top = disk_problem(Path::new("/proc")).unwrap();
        assert_eq!(top.result, WhenOpenedResult::Unknown);
        assert!(top.details.unwrap().contains("top of a disk"));
        // Nothing can be made there.
        let closed = disk_problem(Path::new("/proc/self/x")).unwrap();
        assert_eq!(closed.result, WhenOpenedResult::Unknown);
    }

    #[test]
    fn the_command_is_the_distributions() {
        assert_eq!(install("fedora"), Some("sudo dnf install fuse3"));
        assert_eq!(install("debian"), Some("sudo apt install fuse3"));
        assert_eq!(install("somethingelse"), None);
        assert_eq!(name_of(0x4d44), Some("vfat"));
    }
}
