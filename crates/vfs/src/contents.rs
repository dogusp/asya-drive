//! Where the content of online-only files comes from: what the engine gives this crate.

use std::path::{Path, PathBuf};

use fuser::Errno;

use crate::{Mark, Moment, fetches::Filling};

/// Brings the content of online-only files.
pub trait Contents: Send + Sync + 'static {
    /// Whether the database has this very file, and with this very mark, as online only. Asked before anything of a marked
    /// file is changed: a mark that came from elsewhere (an archive, a backup, another program) must not cost the
    /// file its content. On `false` the program gets an error, and the file stays as it is.
    ///
    /// It answers from memory and waits for nothing.
    fn knows(&self, file: FileId, mark: &Mark) -> bool;

    /// Calls `then` with what [`knows`](Self::knows) says, before a file is filled. It may do so later, from another thread,
    /// when the file is about to be known: its item is on its way out of the drive's trash. That has a limit, and ends when
    /// it is not `is_wanted` any more. It returns at once; a `then` that is dropped is a `false`.
    fn when_known(
        &self,
        file: FileId,
        mark: &Mark,
        is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
        then: Box<dyn FnOnce(bool) + Send>,
    ) {
        let _ = is_wanted;
        then(self.knows(file, mark));
    }

    /// A program cuts this online-only file to nothing, which takes its mark away. Said before that, so that the database
    /// can write it down: a step that was planned earlier must not bring the drive's content back. It may wait for the
    /// disk.
    ///
    /// # Errors
    ///
    /// The file is then not cut, and the program gets the error.
    fn cutting(&self, file: FileId, mark: &Mark) -> Result<(), FetchFailed>;

    /// What [`cutting`](Self::cutting) announced was done, or with `false` failed. The program has not gone on yet.
    fn was_cut(&self, file: FileId, mark: &Mark, done: bool);

    /// Brings what `wanted` names into `to`.
    ///
    /// It hands both to a task and returns: the threads it is called on are few, and one that waits here is missing for
    /// other files. There is one fetch at a time for a file, however many programs wait for it. The content's hash is
    /// checked here, before [`Filling::done`]; the size is checked by `to` as well. A `to` that is dropped has failed.
    ///
    /// A content of no bytes is asked for as well, so that the database learns of it; it needs no drive, only
    /// [`Filling::done`].
    ///
    /// A fetch may wait for its turn as long as it has to. The limit for a drive that says nothing counts from
    /// [`Filling::started`] or the first piece on.
    fn fetch(&self, wanted: Wanted, to: Filling);

    /// What is known of the file or folder at `path` (from the sync folder on; empty for the folder itself), for the
    /// file managers' marks and menus. `None` when it is not known, and then nothing is shown.
    ///
    /// Whoever implements it has to know what this crate cannot: whether a file is always kept, whether it syncs at
    /// all, whether it waits for its turn to be downloaded, and for a folder what holds for everything in it.
    /// For a file, `Online` and `Here` are put right here by what the file is at this moment, and `Downloading` is said
    /// while it is fetched.
    ///
    /// It is called for every file a file manager shows, on a thread that answers the kernel: it answers from memory and
    /// waits for no disk, no network and no lock that is held during either.
    fn state(&self, path: &Path) -> Option<State>;

    /// A program waited for an online-only file, and that is over. Said once for each fetch, however many programs waited,
    /// after they were told and with no lock of this crate held. It is not said when nobody waited to the end, when only the
    /// engine did, or for programs that were refused because they only look (rule 10).
    ///
    /// It is called where the fetch ended, which can be inside [`Filling::done`] or [`Filling::fail`], and may wait
    /// for the disk, but not for the network.
    fn opened(&self, told: &Told<'_>) {
        let _ = told;
    }
}

/// What a program that waited for a file got.
#[derive(Debug, Clone, Copy)]
pub struct Told<'a> {
    /// Where the file is in the sync folder, when that is known.
    pub path: Option<&'a Path>,
    /// The first program that waited, when it can be told. Not to be trusted: a program can have any name.
    pub program: Option<&'a str>,
    /// The item, its version and its size. `None` when the file's mark was not read, or is not one the database knows
    /// ([`Contents::knows`]), which is so for every mark while nobody is signed in.
    pub mark: Option<&'a Mark>,
    /// Whether the content came.
    pub came: Result<(), FetchFailed>,
}

/// Where the content of a file is, or of everything in a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Only on the drive.
    Online,
    /// Some of it here. Folders only.
    Partly,
    /// On this computer.
    Here,
    /// It is coming, or waits for its turn.
    Downloading,
    /// In the folder, but it does not sync.
    NotSynced,
}

/// Whether a file or folder is always kept on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// It is not.
    No,
    /// The user chose it.
    Kept,
    /// The user chose it for a folder above.
    KeptByFolder,
}

/// What the file managers are told of a file or a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// Where it is.
    pub place: Place,
    /// Whether it is always kept.
    pub keep: Keep,
}

impl State {
    /// As the add-ons in `file-managers/` read it from the attribute.
    pub(crate) fn text(self) -> String {
        let place = match self.place {
            Place::Online => "online",
            Place::Partly => "partly",
            Place::Here => "here",
            Place::Downloading => "downloading",
            Place::NotSynced => "not-synced",
        };
        let keep = match self.keep {
            Keep::No => "no",
            Keep::Kept => "kept",
            Keep::KeptByFolder => "kept-by-folder",
        };
        format!("{place} {keep}")
    }
}

/// What tells a file from every other, also from a later one with the same inode number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    /// Its inode number in the storage.
    pub inode: u64,
    /// When it was made, where the file system says so.
    pub born: Option<Moment>,
}

/// Which content is wanted, and who wants it.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// The item and its version.
    pub mark: Mark,
    /// Where the file is in the sync folder, for a message to the user. Not to be opened.
    pub path: Option<PathBuf>,
    /// The name of the program that opened it first, when it could be told: "`{program}` opened it".
    pub program: Option<String>,
}

/// Why there is no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FetchFailed {
    /// The provider cannot be reached.
    #[error("the drive can't be reached")]
    Offline,
    /// No room on this disk.
    #[error("there is no room for the file")]
    NoRoom,
    /// Nobody is signed in, or the file may not be downloaded.
    #[error("the file may not be downloaded")]
    NotAllowed,
    /// The file has another version by now, was cut, or is gone. Opening it again finds what is there.
    #[error("the file was changed meanwhile")]
    Changed,
    /// It came, and is not the whole file.
    #[error("what came is not the whole file")]
    Incomplete,
    /// It could not be written here.
    #[error("the file could not be written to this disk")]
    Disk,
    /// Nothing came for too long.
    #[error("the drive did not answer")]
    Silent,
    /// The user or the daemon stopped it.
    #[error("the download was stopped")]
    Stopped,
    /// Everybody who waited has gone.
    #[error("nobody waits for the file any more")]
    Interrupted,
    /// Anything else.
    #[error("the file could not be downloaded")]
    Failed,
}

impl FetchFailed {
    /// What the program that opened the file gets.
    pub(crate) fn errno(self) -> Errno {
        match self {
            Self::Offline => Errno::ENETUNREACH,
            Self::NoRoom => Errno::ENOSPC,
            Self::NotAllowed => Errno::EACCES,
            // On this one the kernel looks the name up once more and opens again: mostly nobody notices.
            Self::Changed => Errno::ESTALE,
            Self::Silent => Errno::ETIMEDOUT,
            Self::Stopped => Errno::ECANCELED,
            Self::Interrupted => Errno::EINTR,
            Self::Incomplete | Self::Disk | Self::Failed => Errno::EIO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_two_words_the_add_ons_know() {
        let places = [
            (Place::Online, "online"),
            (Place::Partly, "partly"),
            (Place::Here, "here"),
            (Place::Downloading, "downloading"),
            (Place::NotSynced, "not-synced"),
        ];
        let keeps = [
            (Keep::No, "no"),
            (Keep::Kept, "kept"),
            (Keep::KeptByFolder, "kept-by-folder"),
        ];
        for (place, first) in places {
            for (keep, second) in keeps {
                let text = State { place, keep }.text();
                assert_eq!(text, format!("{first} {second}"));
                assert!(text.is_ascii() && text.len() <= 255);
            }
        }
    }
}
