//! Files on demand below the engine (ARCHITECTURE §7): whether this computer has them, how the folder of an
//! account is shown, and how its files get into the storage folder and out of it again.
//!
//! - `moves`: moving the files, in steps of which each can be the last one before a crash (Linux; on macOS
//!   `moves_macos.rs`). On Windows (`moves_windows.rs`) nothing is moved, and what ends is the folder's registration.
//! - `mount`: the mount of `asya-drive-vfs` (Linux).
//! - `in_use`: which programs have files of a folder open (Linux).
//!
//! What is wanted is decided by the calls (`syncing/files.rs`), and carried out by the account's host
//! (`syncing/shelf.rs`), which alone calls what is here. What shows the files is in `mounted.rs` for Linux, in
//! `placeholders.rs` for Windows and in `provided.rs` for macOS.

#[cfg(target_os = "linux")]
mod in_use;
#[cfg(target_os = "linux")]
mod mount;
#[cfg(target_os = "linux")]
pub(crate) mod moves;
#[cfg(windows)]
#[path = "moves_windows.rs"]
pub(crate) mod moves;
#[cfg(target_os = "macos")]
#[path = "moves_macos.rs"]
pub(crate) mod moves;
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use asya_drive_engine::{Placeholders, Supply};
use asya_drive_ipc::{
    BoxFuture,
    types::{FilesUnavailable, WhenOpened, WhenOpenedResult},
};

/// Whether files can be shown on this computer that are not downloaded, and what shows them.
#[derive(Clone)]
pub struct OnDemand(Has);

#[derive(Clone)]
enum Has {
    /// It cannot, for this reason.
    Not(WhenOpened),
    Means(Arc<dyn Means>),
}

impl std::fmt::Debug for OnDemand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut told = f.debug_struct("OnDemand");
        if let Has::Not(why) = &self.0 {
            told.field("not", &why.result);
        }
        told.finish_non_exhaustive()
    }
}

impl Default for OnDemand {
    /// None, for the reason this system has.
    fn default() -> Self {
        Self::none()
    }
}

impl OnDemand {
    /// A daemon that shows no such files: one for tests, or on a system for which Asya Drive cannot do it yet.
    #[must_use]
    pub fn none() -> Self {
        let result = if cfg!(target_os = "macos") {
            WhenOpenedResult::MacBuild
        } else {
            WhenOpenedResult::Unknown
        };
        let why = WhenOpened::new(result);
        Self(Has::Not(if cfg!(target_os = "macos") {
            why
        } else {
            WhenOpened {
                details: Some(NOT_YET.to_owned()),
                ..why
            }
        }))
    }

    /// The daemon runs in the Flatpak, whose sandbox takes no mounts.
    #[must_use]
    pub fn in_flatpak() -> Self {
        Self(Has::Not(WhenOpened::new(WhenOpenedResult::Flatpak)))
    }

    /// Through mounts, for a daemon that owns its name on the bus of `session`: the mounting program checks that, and
    /// `check` is how this program checks the mounting program.
    /// It raises this process's limit of open files, as every file a program has open is one of the daemon's too.
    #[cfg(target_os = "linux")]
    #[must_use]
    pub fn mounted(
        session: &zbus::Connection,
        system: &asya_drive_desktop::system::System,
        check: asya_drive_ipc::OwnerCheck,
    ) -> Self {
        Self(Has::Means(Arc::new(mount::Mounts::new(
            session, system, check,
        ))))
    }

    /// Through Windows' Cloud Files API. A content waits in the folder `spool` until all of it is here; it is made when it
    /// is needed, for the user alone.
    #[cfg(windows)]
    #[must_use]
    pub fn cloud_files(spool: PathBuf) -> Self {
        Self(Has::Means(Arc::new(crate::placeholders::CloudFiles::new(
            spool,
        ))))
    }

    /// Through Apple's File Provider, whose extension is in the app this program is in. `device` is this computer's name,
    /// for the names of second versions.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub fn file_provider(device: String) -> Self {
        Self(Has::Means(Arc::new(crate::provided::FileProvider::new(
            device,
        ))))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn of(means: Arc<dyn Means>) -> Self {
        Self(Has::Means(means))
    }

    /// What shows such files.
    pub(crate) fn means(&self) -> Option<&Arc<dyn Means>> {
        match &self.0 {
            Has::Not(_) => None,
            Has::Means(means) => Some(means),
        }
    }

    /// Whether files in `folder` can download when they are opened, else why not. **This blocks.**
    pub(crate) fn possible(&self, folder: &Path) -> WhenOpened {
        match &self.0 {
            Has::Not(why) => why.clone(),
            Has::Means(means) => means.possible(folder),
        }
    }

    /// Whether the system chooses the folder the user finds the files in, as macOS does.
    pub(crate) fn chooses_folder(&self) -> bool {
        cfg!(target_os = "macos") || self.means().is_some_and(|means| means.chooses_folder())
    }

    /// Whether `folder` was made among the storage folders, as the system chooses the one the user finds the files in. Before
    /// it is shown nobody finds it there, so it cannot stay an ordinary folder.
    pub(crate) fn lies_in_storage(&self, folder: &Path) -> bool {
        #[cfg(target_os = "macos")]
        let lies = moves::lies_in_storage(folder);
        #[cfg(all(test, target_os = "linux"))]
        let lies = self
            .means()
            .is_some_and(|means| means.lies_in_storage(folder));
        #[cfg(not(any(target_os = "macos", all(test, target_os = "linux"))))]
        let lies = {
            let _ = folder;
            false
        };
        self.chooses_folder() && lies
    }
}

/// What a daemon says that has nothing to show such files with.
const NOT_YET: &str = "This copy of Asya Drive runs without what it needs for this.";

/// What a system does to show files that are not here.
pub(crate) trait Means: Send + Sync {
    /// Whether it can be done for the files of `folder`, which need not exist yet. **This blocks.**
    fn possible(&self, folder: &Path) -> WhenOpened;

    /// Shows the files of a storage folder at its place.
    fn show(&self, what: Show) -> BoxFuture<'_, Result<Arc<dyn Shown>, NotShown>>;

    /// The programs that use a file of the folder shown at `place`, also since before it went out of view, which could not go
    /// on with it once Asya Drive has ended.
    /// By itself none: where programs have the files themselves open, they keep them. **This blocks.**
    fn programs_in(&self, _place: &Path) -> Vec<String> {
        Vec::new()
    }

    /// Takes away what a run of Asya Drive that was ended by force left at `place`, if anything, before the files in
    /// `storage` go elsewhere. Where the system has a copy of its own that is all of it, and what it has there that never
    /// came to us it keeps: at the place that is given back.
    fn forget(&self, what: Going) -> BoxFuture<'_, Result<Option<Kept>, String>>;

    /// What [`forget`](Self::forget) said of the files that were in `storage` is written down, so it need not be said once
    /// more.
    fn forgotten(&self, _storage: PathBuf) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Whether the system chooses where the user finds the files (macOS). Then their folder has no place of its own to go
    /// back to, and the user says where they go.
    fn chooses_folder(&self) -> bool {
        false
    }

    /// For [`OnDemand::lies_in_storage`], where a test stands in for macOS.
    #[cfg(all(test, target_os = "linux"))]
    fn lies_in_storage(&self, _folder: &Path) -> bool {
        false
    }

    /// The last thing before this process ends: what programs changed in files they still have open is written. By
    /// itself it does nothing: only where this process stands between the programs and the disk is there anything to
    /// do.
    fn finish(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::ready(()))
    }
}

/// A folder that is shown no longer, for good.
#[derive(Debug, Clone)]
pub(crate) struct Going {
    /// Where the user found it.
    #[cfg_attr(
        windows,
        allow(dead_code, reason = "Windows has the files where they are shown")
    )]
    pub(crate) place: PathBuf,
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "macOS keeps files of its own")
    )]
    pub(crate) storage: PathBuf,
    /// An account has it still, and its database knows the files.
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "macOS keeps files of its own")
    )]
    pub(crate) has_account: bool,
}

/// Where the system kept files that never came to us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) place: PathBuf,
    /// The system said so. Otherwise it may have, and nobody can tell any more: they are in this place or near it.
    pub(crate) is_certain: bool,
}

/// What is to be shown, and where.
pub(crate) struct Show {
    /// The folder as the user knows it. Nothing is there, or the empty place of an earlier time.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "macOS chooses the folder, and Windows has the files where they are shown"
        )
    )]
    pub(crate) place: PathBuf,
    /// Where the files are.
    pub(crate) storage: PathBuf,
    /// What a person reads who looks at the place while Asya Drive does not run.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "macOS chooses the folder, and Windows has the files where they are shown"
        )
    )]
    pub(crate) note: String,
    /// What brings the contents.
    pub(crate) supply: Arc<Supply>,
    /// Called once when the folder is no longer shown, whoever ended that.
    pub(crate) ended: Box<dyn FnOnce() + Send>,
    /// Told which files, by their paths in the storage folder, the user gave the space of back in the system's own file
    /// manager.
    #[cfg(target_os = "macos")]
    pub(crate) freed: Box<dyn Fn(Vec<PathBuf>) + Send + Sync>,
}

/// A folder that is shown.
pub(crate) trait Shown: Send + Sync {
    /// Where the folder is, when the system chose that itself.
    fn place(&self) -> Option<PathBuf> {
        None
    }

    /// The system's part, for the engine.
    fn placeholders(&self) -> Arc<dyn Placeholders>;

    /// What is being downloaded because a program opened it, or because the engine asked for it.
    fn fetches(&self) -> Vec<Fetch>;

    /// Ends the download of one item.
    fn stop_item(&self, item: &str);

    /// Ends those that are under way. New ones may begin.
    fn stop_fetches(&self);

    /// Shows it no longer. What programs still have open stays usable for them as long as this program runs. The
    /// engine has ended before.
    fn end(&self) -> BoxFuture<'_, Result<(), String>>;
}

/// A download of a file on demand.
#[derive(Debug, Clone)]
pub(crate) struct Fetch {
    /// The item's id on the drive.
    pub(crate) item: String,
    /// Where it is in the folder, when that is known.
    pub(crate) path: Option<PathBuf>,
    /// The program that opened it first; `None` when that is not known, or the engine asked for it.
    pub(crate) program: Option<String>,
    pub(crate) size: u64,
    pub(crate) written: u64,
    pub(crate) since: Instant,
}

/// Why a folder is not shown. Nothing of it was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotShown {
    pub(crate) why: FilesUnavailable,
    /// What was said.
    pub(crate) details: String,
    /// What the user can type to help.
    pub(crate) command: Option<String>,
    /// Where the system has the folder already, though it shows nothing of it yet.
    pub(crate) place: Option<PathBuf>,
}

/// Why the files could not be moved. Each step can be done again.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "elsewhere less can go wrong")
)]
pub(crate) enum Trouble {
    /// The folder is at neither place: its disk is not connected, or somebody moved it.
    #[error("the folder is not there")]
    Missing,
    /// Something else is where the files are to go.
    #[error("something else is at {0}")]
    Taken(PathBuf),
    /// It is still shown, so nothing below can be moved.
    #[error("the folder is still shown")]
    Shown,
    /// Something is online only that was to be here.
    #[error("not all files are on this computer")]
    StillOnline,
    /// The system does not rename it, as with the top folder of a disk.
    #[error("the folder can't be moved within its own disk")]
    NotMovable,
    /// The system refused something.
    #[error("cannot {what}")]
    Disk {
        what: &'static str,
        #[source]
        source: std::io::Error,
    },
}

/// What a person reads at the place of the folder while Asya Drive does not run (DESIGN §20.7). `drive` is what has the
/// rest: "your OneDrive", or "the library".
pub(crate) fn note(storage: &Path, drive: &str) -> String {
    format!(
        "Your files are not gone.\n\n\
         Asya Drive shows them in this folder while it runs, and it isn't running now.\n\
         Open Asya Drive to see them again.\n\n\
         What was already downloaded is kept in this folder on this computer:\n\
         {}\n\
         Please don't change anything in it; an empty file there may be one that is online only.\n\
         Everything else is in {drive}.\n\n\
         If Asya Drive was removed, install it again and open it, and this folder is as it was.\n\
         To have an ordinary folder instead, run \"asya-drive-cli before-removal\" then.\n",
        storage.display()
    )
}

/// What leaves a folder when it becomes an ordinary one, as it is online only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Leaves {
    pub(crate) files: u64,
    /// Their size, where it can be told.
    pub(crate) bytes: Option<u64>,
    /// How many folders could not be looked into. What is in them stays as it is.
    pub(crate) unreadable: u64,
}

/// What leaves `folder` when it becomes an ordinary one. `known` are those the state database has; without them it is
/// seen from the files. Nothing changes. **This blocks.**
pub(crate) fn online_only(
    folder: &crate::syncing::record::FolderRecord,
    known: Option<&moves::Known>,
) -> Result<Leaves, Trouble> {
    moves::online_only(folder, known)
}

#[cfg(test)]
mod note_tests {
    use super::*;

    /// It is all that is left to read once the programs were removed.
    #[test]
    fn the_note_says_where_the_files_are_and_how_they_come_back() {
        let note = note(
            Path::new("/home/ada/.OneDrive (Asya Drive)"),
            "your Google Drive",
        );
        let expected = "Your files are not gone.

Asya Drive shows them in this folder while it runs, and it isn't running now.
Open Asya Drive to see them again.

What was already downloaded is kept in this folder on this computer:
/home/ada/.OneDrive (Asya Drive)
Please don't change anything in it; an empty file there may be one that is online only.
Everything else is in your Google Drive.

If Asya Drive was removed, install it again and open it, and this folder is as it was.
To have an ordinary folder instead, run \"asya-drive-cli before-removal\" then.
";
        assert_eq!(note, expected);
    }
}
