//! What each system does in its own way with files on demand (ARCHITECTURE §7): the one place where the engine
//! meets it.
//!
//! [`Placeholders`] is a file system's part: an online-only file is made, marked, filled, emptied and removed through
//! it, and through nothing else. [`Sink`] is where a content goes that [`Supply`](crate::Supply) brings.
//!
//! It is cut so that all three systems fit:
//!
//! | | Linux (`asya-drive-vfs`) | Windows (Cloud Files API) | macOS (File Provider) |
//! |---|---|---|---|
//! | the mark | an attribute of an empty file | the placeholder's file identity | the item's version |
//! | [`create`](Placeholders::create) | a marked temporary file, renamed | `CfCreatePlaceholders` | a change of the enumeration |
//! | [`hold`](Placeholders::hold) | the gate of the mount and a lease | an exclusive handle | the system's own check of the version |
//! | [`fetch`](Placeholders::fetch) | the mount's own fetch | `CfHydratePlaceholder` | `requestDownload` |
//! | [`show_pin`](Placeholders::show_pin) | not there | Explorer's two entries, two attributes | not used yet |
//! | [`settle`](HeldFile::settle) | nothing to do | `CfConvertToPlaceholder`, in sync | nothing to do |
//!
//! The engine decides and records; the system only does. What the engine reads of a file after an act it reads from
//! the sync folder itself, while the file is still held.

use std::time::Duration;

use asya_drive_local::{
    Error as DiskError, FileState, Name, RelPath, SyncRoot, TempName, Timestamp,
};

pub use asya_drive_state::Pin;
pub use asya_drive_sync::{OnlineMark, RemoteId, Version};

/// What the system says of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marking {
    /// An ordinary file, whose content is here.
    No,
    /// It has no content here: it stands for this version of this item.
    OnlineOnly(OnlineMark),
    /// It may have a mark, and what that says is not known: it is damaged, or cannot be read now. Nothing is
    /// done with such a file and its bytes are not used; the others go on.
    Unknown,
}

/// What a look at a file or a folder tells beside its mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extras {
    /// What the system's file manager shows there of the user's wishes, or let them say; `None` where it cannot show
    /// anything for this one, or never does.
    pub pin: Option<Pin>,
    /// Whether the system knows that it is as on the drive, or needs no word about that.
    pub is_settled: bool,
}

impl Extras {
    /// Of a system that has none of this.
    pub const NONE: Self = Self {
        pin: None,
        is_settled: true,
    };
}

/// What an online-only file stands for and shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shows {
    /// The item and its version.
    pub mark: OnlineMark,
    /// The size of the content.
    pub size: u64,
    /// When the content was changed last. A fetched file has this time too (§7, rule 11).
    pub modified: Timestamp,
}

/// An online-only file that is to be made.
#[derive(Debug)]
pub struct NewOnline {
    /// The folder it goes into.
    pub folder: RelPath,
    /// Its name there.
    pub name: Name,
    /// What it is called before, for a system that makes it under another name first.
    pub temp: TempName,
    /// What it stands for.
    pub shows: Shows,
}

/// What a file is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFor {
    /// Its space is to be given back, or it is to be [settled](HeldFile::settle). A fetch under way is a use of it.
    Freeing,
    /// It is to stand for another version. A fetch under way ends, and whoever waits for it opens the file again.
    Renewing,
    /// It is to go. A fetch under way ends.
    Removing,
}

/// Why a file is not held. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotHeld {
    /// A program has it open, or it is being fetched. That passes.
    #[error("the file is in use")]
    InUse,
    /// There is no such file.
    #[error("there is no such file")]
    NotThere,
    /// The system says no.
    #[error(transparent)]
    Disk(#[from] DiskError),
}

/// Why nothing was done with a held file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotDone {
    /// It is not what the caller says any more.
    #[error("the file has changed")]
    Changed,
    /// A program is at it all the same.
    #[error("the file is in use")]
    InUse,
    /// It has several names (hard links), and they would all lose the content.
    #[error("the file has several names")]
    SeveralNames,
    /// The system says no. What was done of it by then loses nothing, and the next look finds it.
    #[error(transparent)]
    Disk(#[from] DiskError),
}

/// A file that no program opens, writes to, cuts or dates while this lives. It is dropped **after** the engine has
/// recorded what it did, and only then the programs that waited go on.
pub trait HeldFile {
    /// Whether it is still the file `state`: the same one, of the same size and times.
    ///
    /// # Errors
    ///
    /// What the system says.
    fn is_as(&self, state: &FileState) -> Result<bool, DiskError>;

    /// Its mark now.
    ///
    /// # Errors
    ///
    /// What the system says.
    fn marking(&self) -> Result<Marking, DiskError>;

    /// Whether not one byte of a content is in it, whatever size it shows, and its mark is whole.
    ///
    /// # Errors
    ///
    /// What the system says.
    fn is_empty(&self) -> Result<bool, DiskError>;

    /// Whether the system itself proves that what is in the marked file is nobody's: nothing at all, or what a crash
    /// left of a content while it was fetched, given back or replaced, to which no program has written. It may be
    /// cleared unread then, which is the only way out where a part of a content cannot be read.
    ///
    /// # Errors
    ///
    /// What the system says.
    fn is_nobodys(&self) -> Result<bool, DiskError> {
        self.is_empty()
    }

    /// Reads its content from `at` on; 0 at its end. It fetches nothing.
    ///
    /// # Errors
    ///
    /// What the system says.
    fn read_at(&self, buffer: &mut [u8], at: u64) -> Result<usize, DiskError>;

    /// Lets it stand for `shows`; its [pin](Placeholders::show_pin) is as before when this is done, and may be none if it
    /// ends in the middle, which the caller has written down. Before that it has the mark `old`, or with `None` no mark; then it is empty, and
    /// what had put a mark on it was lost.
    ///
    /// What is left in a marked file, of an earlier fetch, is of what it stood for before. So it is cleared first, and
    /// then the file is marked: with the new mark and the old bytes a crash would leave a file nobody can explain.
    ///
    /// # Errors
    ///
    /// [`NotDone`].
    fn stand_for(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone>;

    /// Takes the content of the ordinary file `state` away and lets it stand for `shows`, whose size is the
    /// content's. The mark comes first: an empty file without one would be the user's. The caller has read the
    /// content while the file was held, and the drive has or had it.
    ///
    /// # Errors
    ///
    /// [`NotDone`]. Then it has its content, or is online only already.
    fn free(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone>;

    /// Takes the file with the mark `old` away, into no trash.
    ///
    /// # Errors
    ///
    /// [`NotDone`].
    fn remove(&self, old: &OnlineMark) -> Result<(), NotDone>;

    /// Tells the system that the ordinary file `state` has the content that `shows` says, as the drive has it, so that
    /// its file manager shows that and has its menu for it. The caller has proven it of the very bytes `state` is of: of a
    /// file that was touched since, however little, nothing is told.
    ///
    /// The content, its size and its time stay as they are; what no program can set may change.
    ///
    /// # Errors
    ///
    /// [`NotDone`].
    fn settle(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        let _ = (state, shows);
        Ok(())
    }
}

/// Why a file has no content now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NoContent {
    /// The drive cannot be reached.
    #[error("the drive can't be reached")]
    Offline,
    /// There is no room on this disk.
    #[error("there is no room for the file")]
    NoRoom,
    /// Nobody is signed in, or the file may not be downloaded.
    #[error("the file may not be downloaded")]
    NotAllowed,
    /// It stands for another version by now, was cut, or is gone, or the drive has another version.
    #[error("the file was changed meanwhile")]
    Changed,
    /// What came is not the file the drive lists.
    #[error("what came is not the file")]
    NotTheFile,
    /// It could not be written.
    #[error("the file could not be written to this disk")]
    Disk,
    /// Nobody waits for it any more, or it was stopped.
    #[error("the download was stopped")]
    Stopped,
    /// Anything else.
    #[error("the file could not be downloaded")]
    Failed,
}

/// Takes the content of one online-only file, from its first byte to its last. Dropped without
/// [`done`](Self::done) it has failed, and the file is online only as before.
pub trait Sink: Send {
    /// Its turn has come and the drive is asked: from now on it may not be silent for too long.
    fn started(&self);

    /// Takes the next piece.
    ///
    /// # Errors
    ///
    /// [`NoContent`]; nothing more may be written then.
    fn write(&mut self, piece: &[u8]) -> Result<(), NoContent>;

    /// Begins with the first byte again.
    ///
    /// # Errors
    ///
    /// [`NoContent`].
    fn restart(&mut self) -> Result<(), NoContent>;

    /// Whether the content is not wanted any more.
    fn is_stopped(&self) -> bool;

    /// Has `call` called once when it is not wanted any more, at once if it is so already.
    fn on_stop(&self, call: Box<dyn FnOnce() + Send>);

    /// All of it was written and is the right one: the file becomes an ordinary one with the time it showed, in one
    /// step, and only if it still stands for what was fetched.
    ///
    /// # Errors
    ///
    /// [`NoContent`]. The file is online only then.
    fn done(self: Box<Self>) -> Result<(), NoContent>;

    /// It will not come.
    fn fail(self: Box<Self>, why: NoContent);
}

/// Called with what became of a fetch. It must not wait.
pub type WhenFetched = Box<dyn FnOnce(Result<(), NoContent>) + Send>;

/// Files without their content, as one system has them, in one sync folder.
pub trait Placeholders: Send + Sync + 'static {
    /// What the file `path` in `root` is, which was seen as `state`. Looks at the mark alone: nothing is opened
    /// for its content, and nothing is fetched.
    ///
    /// A mark that cannot be read, for whatever reason that is this file's own (a program uses it, it is closed to
    /// its own user, it is damaged), is [`Marking::Unknown`] and no error.
    ///
    /// # Errors
    ///
    /// Another file is there by now, or none, or the folder cannot be read.
    fn mark(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Marking, DiskError>;

    /// As [`mark`](Self::mark), with what else the same look tells.
    ///
    /// # Errors
    ///
    /// As [`mark`](Self::mark).
    fn look(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<(Marking, Extras), DiskError> {
        self.mark(root, path, state)
            .map(|marking| (marking, Extras::NONE))
    }

    /// Whether the system still knows the folder `root` as one with files on demand, and as this one. Where the sync
    /// folder is what the system shows, any program may take that away, and the system removes every online-only file
    /// with it: what is missing then was deleted by nobody. So it is asked after each look at the folder, and once more
    /// before anything is deleted on the drive for being gone here.
    ///
    /// With `false` this shows nothing any more, and whoever showed the folder is told, so that it is shown again.
    /// Where files are kept in a folder of our own and only shown elsewhere, nothing can take them away with that.
    ///
    /// # Errors
    ///
    /// What the system says. Nothing is known then, and nothing may be done.
    fn is_up(&self, root: &SyncRoot) -> Result<bool, DiskError> {
        let _ = root;
        Ok(true)
    }

    /// Whether the online-only files are in the folder the user knows, so that the system may take them away itself, with what
    /// makes the folder one with files on demand ([`is_up`](Self::is_up)). It may do that before it says so. Then one that is
    /// missing is deleted on the drive only after two whole looks a minute apart, with none going in between.
    fn are_in_the_users_folder(&self) -> bool {
        false
    }

    /// How long nobody may have written to a file before its content is taken away. A program can go on writing where nothing
    /// tells of it, after it has closed the file. [`HeldFile::free`] looks for itself; this is asked before the content is
    /// read for it.
    fn quiet_before_freeing(&self) -> Duration {
        Duration::ZERO
    }

    /// Whether the system's file manager shows what the user wants of files on demand, and lets them say it there. Then
    /// what it shows follows the [wishes](asya_drive_state::Wish), and what the user says there becomes one.
    /// Without that none of the calls below is made.
    fn has_pins(&self) -> bool {
        false
    }

    /// The same look at the folder `path`, which may be the sync folder itself.
    ///
    /// # Errors
    ///
    /// What the system says; the folder is left alone then.
    fn look_at_folder(&self, root: &SyncRoot, path: &RelPath) -> Result<Extras, DiskError> {
        let _ = (root, path);
        Ok(Extras::NONE)
    }

    /// Has the file manager show `pin` for the file or folder `path` alone, where it has shown `before`. Whether it
    /// does: `false` when something else is there by now, which nobody writes over, as it may be a word of the user's.
    ///
    /// It fetches nothing and frees nothing, and what is in a folder keeps what it has.
    ///
    /// # Errors
    ///
    /// What the system says. The pin is one of the two then.
    fn show_pin(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        before: Pin,
        pin: Pin,
    ) -> Result<bool, DiskError> {
        let _ = (root, path, before, pin);
        Ok(false)
    }

    /// Tells the system that the folder `path` is the drive's folder `id`, for the same as [`HeldFile::settle`].
    ///
    /// # Errors
    ///
    /// What the system says.
    fn settle_folder(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        id: &RemoteId,
    ) -> Result<(), DiskError> {
        let _ = (root, path, id);
        Ok(())
    }

    /// Makes the online-only file `place`, a name in a folder, never over anything. It never has that name without its mark.
    ///
    /// `temp` is written down already, for a system that makes the file under another name first. Whatever ends this in
    /// the middle leaves nothing, the finished file, or an empty one called `temp`.
    ///
    /// # Errors
    ///
    /// [`DiskError::Occupied`] when something has the name, and what else the system says.
    fn create(
        &self,
        root: &SyncRoot,
        place: (&RelPath, &Name),
        temp: TempName,
        shows: &Shows,
    ) -> Result<(), DiskError>;

    /// Makes several online-only files, each as [`create`](Self::create) does: what came of each, in the order of `files`. A
    /// system that can write many to the disk at once does so here. **When this returns, all that were made are on the disk**
    /// as `create` leaves one, and at no moment before has one its name without its mark being there for certain.
    fn create_together(
        &self,
        root: &SyncRoot,
        files: Vec<NewOnline>,
    ) -> Vec<Result<(), DiskError>> {
        let make =
            |new: NewOnline| self.create(root, (&new.folder, &new.name), new.temp, &new.shows);
        files.into_iter().map(make).collect()
    }

    /// Holds the file `path`. It waits for no program.
    ///
    /// # Errors
    ///
    /// [`NotHeld`].
    fn hold<'a>(
        &'a self,
        root: &'a SyncRoot,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<Box<dyn HeldFile + 'a>, NotHeld>;

    /// Fetches the content of the online-only file `path`, as when a program opens it: programs that open it meanwhile
    /// wait for the same fetch, and it joins one that is under way. The content comes from
    /// [`Supply::fetch`](crate::Supply::fetch), which also records it. `then` is called once, also for a file that has
    /// its content already.
    fn fetch(&self, root: &SyncRoot, path: &RelPath, then: WhenFetched);

    /// Ends the fetch of the item `id`, whoever waits for it.
    fn stop_item(&self, id: &str);
}
