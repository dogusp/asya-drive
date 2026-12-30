//! What [`moves`](super) is on Linux, on Windows: nothing is moved. The folder the user knows holds the files, and what
//! begins and ends is its registration with Windows.
//!
//! So the storage "folder" of a record is the folder itself. Every function first looks whether it is that very folder,
//! and can be called again after a crash at any point. That is also why nothing here asks for
//! [`own_marks`](FolderRecord::own_marks): files that somebody put elsewhere are still in the one place there is, and
//! whose a placeholder is, is in the registration and in its identity.
//!
//! Nor is there anything to look for that was made right before a crash and is in no database, or to take out before the
//! way back, as elsewhere (`unrecorded` and `take_out` in `syncing/shelf.rs`): such a file goes with the registration, and
//! [`back`] lets it.
//!
//! **Windows removes every online-only file when a registration is taken back.** So [`back`] refuses while there is one
//! that the state database knows, and before every end it is written down that nothing missing is a deletion: also when no
//! file seems to be online only, as one may become so in between.
//! What is in a file is never taken for less than it is: one that is whole stays, whatever mark it has. A part is mostly
//! what a crash left of the last step of a download, checked and still on the drive. A part with something in it that
//! somebody wrote would go too, and is on no drive: with such a file the folder stays as it is, and the user is told which
//! one it is.
//!
//! Everything here **blocks**.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

use asya_drive_cloud_files::{MayLose, NotUnregistered, NotWhole, not_whole_in, unregister};
use asya_drive_local::{RootProblem, RootRecord, SyncRoot, Trash};

use tracing::warn;

use super::{Leaves, Trouble};
use crate::{
    placeholders::root_id,
    syncing::record::{FolderRecord, Step, Storage},
};

/// The files that are online only, as the state database knows them: the number of each on the disk, and the version it
/// stands for.
pub(crate) type Known = HashMap<u64, String>;

fn system(what: &'static str) -> impl FnOnce(io::Error) -> Trouble {
    move |source| Trouble::Disk { what, source }
}

/// The files are, and stay, where they are.
pub(crate) fn choose(folder: &FolderRecord) -> Result<Storage, Trouble> {
    if !is_there(folder.folder(), &folder.root().ok_or(Trouble::Missing)?)? {
        return Err(Trouble::Missing);
    }
    Ok(Storage {
        path: folder.path.clone(),
        step: Step::Into,
        mode: 0,
    })
}

/// Whether nothing was begun yet: the folder is there, and all of its files are.
pub(crate) fn is_in_place(folder: &FolderRecord) -> Result<bool, Trouble> {
    let place = folder.folder();
    Ok(is_there(place, &folder.root().ok_or(Trouble::Missing)?)?
        && not_whole(place)? == NotWhole::default())
}

/// Nothing is to be done: the folder is registered when it is shown. A placeholder that is in it already is another
/// program's, or of an earlier time; its mark is not in the database, so nothing is done with it.
pub(crate) fn into_storage(folder: &FolderRecord, _: &Known) -> Result<(), Trouble> {
    here(folder).map(drop)
}

/// Makes the folder an ordinary one. Every file has to be on this computer, and the folder is not shown any more. An
/// online-only file that is not `known` is no reason to stay, or it would be one for ever: there is not one whole content in
/// it, and nobody knows of which it is. If the drive has it, it comes again. Where the files are then: where
/// they were.
pub(crate) fn back(folder: &FolderRecord, known: &Known) -> Result<PathBuf, Trouble> {
    let place = here(folder)?;
    let not_whole = not_whole(place)?;
    nothing_is_only_here(&not_whole)?;
    let may_lose = may_lose(&not_whole.online, known)?;
    if may_lose == MayLose::OnlineOnly {
        warn!(
            "online-only files that the state database does not know go with the registration of a folder"
        );
    }
    nothing_is_deleted(place)?;
    end(place, may_lose)?;
    Ok(place.to_owned())
}

/// What may go with the registration while the files `online` are not here.
fn may_lose(online: &[u64], known: &Known) -> Result<MayLose, Trouble> {
    if online.is_empty() {
        Ok(MayLose::Nothing)
    } else if online.iter().any(|file| known.contains_key(file)) {
        Err(Trouble::StillOnline)
    } else {
        Ok(MayLose::OnlineOnly)
    }
}

/// Makes the folder an ordinary one without the files that are online only, which nobody could download any more. Which
/// those are is seen from what is on the disk, so it needs no database: a file whose content is here stays. While a file that
/// is not whole has something that is only here, nothing is done.
pub(crate) fn leave(
    folder: &FolderRecord,
    _: Option<&Known>,
    _: &Trash,
) -> Result<PathBuf, Trouble> {
    let place = here(folder)?;
    nothing_is_only_here(&not_whole(place)?)?;
    nothing_is_deleted(place)?;
    end(place, MayLose::OnlineOnly)?;
    Ok(place.to_owned())
}

/// What [`leave`] would take out of the folder, as online only. Nothing changes. It fails where that would: when not all of
/// the folder can be looked at, so there is no folder that could not be looked into, and while a file has something that is
/// only here, so that this is known before any folder is changed.
pub(crate) fn online_only(folder: &FolderRecord, _: Option<&Known>) -> Result<Leaves, Trouble> {
    leaves(&not_whole(here(folder)?)?)
}

fn leaves(not_whole: &NotWhole) -> Result<Leaves, Trouble> {
    nothing_is_only_here(not_whole)?;
    Ok(Leaves {
        files: u64::try_from(not_whole.online.len()).unwrap_or(u64::MAX),
        bytes: None,
        unreadable: 0,
    })
}

/// Writes down that nothing that is missing in the folder from now on was deleted by the user.
fn nothing_is_deleted(place: &Path) -> Result<(), Trouble> {
    match SyncRoot::leave_unfinished(place) {
        // Without its marker it is not synced before the user was asked.
        Ok(()) | Err(RootProblem::OtherMarker) => Ok(()),
        Err(problem) => Err(system("write down what is about to go")(io::Error::other(
            problem,
        ))),
    }
}

fn not_whole(place: &Path) -> Result<NotWhole, Trouble> {
    not_whole_in(place).map_err(system("look for online-only files"))
}

/// Refuses while a file would go of which something is on no drive.
fn nothing_is_only_here(not_whole: &NotWhole) -> Result<(), Trouble> {
    match not_whole.only_here.first() {
        None => Ok(()),
        Some(path) => Err(not_ended(NotUnregistered::OnlyHere(path.clone()))),
    }
}

/// The place is the folder itself: there is no empty one to take away.
#[expect(
    clippy::unnecessary_wraps,
    reason = "on Linux something can be in the way"
)]
pub(crate) fn free(_: &Path) -> Result<(), Trouble> {
    Ok(())
}

/// How many files the folder has, online-only ones included: the user sees them all.
pub(crate) fn count(folder: &FolderRecord) -> Result<u64, Trouble> {
    count_in(folder.files()).map_err(system("count the files"))
}

fn count_in(folder: &Path) -> io::Result<u64> {
    let (mut files, mut open) = (0, vec![folder.to_owned()]);
    while let Some(folder) = open.pop() {
        for item in folder.read_dir()? {
            let item = item?;
            // No link is followed.
            let kind = item.file_type()?;
            if kind.is_dir() {
                open.push(item.path());
            } else if kind.is_file() {
                let name = item.file_name();
                files += u64::from(!name.to_string_lossy().starts_with(".asya-drive-"));
            }
        }
    }
    Ok(files)
}

fn here(folder: &FolderRecord) -> Result<&Path, Trouble> {
    let storage = folder.storage.as_ref().ok_or(Trouble::Missing)?;
    let place = storage.folder();
    if is_there(place, &folder.root().ok_or(Trouble::Missing)?)? {
        Ok(place)
    } else {
        // Whether it is gone for good is for the caller to find out ([`RootRecord::is_gone_from`]).
        Err(Trouble::Missing)
    }
}

/// Whether the folder that was bound as `record` is at `path`, whatever became of its marker. One that has another
/// marker by now, or none that can be read, is still the folder with the user's files.
fn is_there(path: &Path, record: &RootRecord) -> Result<bool, Trouble> {
    match SyncRoot::open(path, *record) {
        Ok(_)
        | Err(
            RootProblem::Unmarked
            | RootProblem::Older
            | RootProblem::Newer
            | RootProblem::OtherMarker
            | RootProblem::OthersWrite,
        ) => Ok(true),
        Err(RootProblem::Unreadable(error)) => {
            Err(system("look at the sync folder")(io::Error::other(error)))
        }
        Err(_) => Ok(false),
    }
}

fn end(place: &Path, may_lose: MayLose) -> Result<(), Trouble> {
    let id = root_id(place).map_err(system("look at the sync folder"))?;
    ended(unregister(place, &id, may_lose))
}

/// Whether nothing of ours is registered for the folder any more. Another program's registration, which came in the place of
/// ours or before it, is not ours to end, and is no reason to keep the folder for ever: nothing of it was changed.
fn ended(done: Result<(), NotUnregistered>) -> Result<(), Trouble> {
    match done {
        Err(NotUnregistered::NotOurs) => {
            warn!("the folder is registered for another program, which keeps it");
            Ok(())
        }
        done => done.map_err(not_ended),
    }
}

fn not_ended(why: NotUnregistered) -> Trouble {
    let system = system("take the folder out of Windows' list");
    match why {
        NotUnregistered::StillOnline(_) => Trouble::StillOnline,
        NotUnregistered::System(error) => system(error),
        why => system(io::Error::other(why)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_local::Places;

    use super::*;

    #[test]
    fn what_the_user_sees_is_counted() {
        let folder = crate::testing::temporary_folder();
        let at = |name: &str| folder.path().join(name);
        std::fs::create_dir_all(at("a/b")).unwrap();
        for name in ["one", "a/two", "a/b/three", ".asya-drive-root"] {
            std::fs::write(at(name), name).unwrap();
        }
        assert_eq!(count_in(folder.path()).unwrap(), 3);
    }

    #[test]
    fn only_an_online_file_that_is_known_keeps_the_folder() {
        let known = Known::from([(7, "hash:h".to_owned())]);
        assert_eq!(may_lose(&[], &known).unwrap(), MayLose::Nothing);
        assert_eq!(may_lose(&[5], &known).unwrap(), MayLose::OnlineOnly);
        assert!(matches!(
            may_lose(&[5, 7], &known),
            Err(Trouble::StillOnline)
        ));
    }

    #[test]
    fn a_file_with_something_only_here_keeps_the_folder_and_is_named() {
        let mut found = NotWhole {
            online: vec![7],
            only_here: Vec::new(),
        };
        nothing_is_only_here(&found).unwrap();
        let told = leaves(&found).unwrap();
        assert_eq!((told.files, told.bytes, told.unreadable), (1, None, 0));
        found.only_here = vec![PathBuf::from("mine.txt")];
        let Err(Trouble::Disk { source, .. }) = nothing_is_only_here(&found) else {
            panic!("it goes");
        };
        assert!(source.to_string().contains("mine.txt"), "{source}");
        assert!(
            leaves(&found).is_err(),
            "and that is said before anything is done"
        );
    }

    #[test]
    fn a_registration_of_another_program_keeps_no_folder() {
        ended(Ok(())).unwrap();
        ended(Err(NotUnregistered::NotOurs)).unwrap();
        assert!(matches!(
            ended(Err(NotUnregistered::StillOnline(1))),
            Err(Trouble::StillOnline)
        ));
        let refused = NotUnregistered::System(io::Error::other("no"));
        assert!(matches!(ended(Err(refused)), Err(Trouble::Disk { .. })));
    }

    /// Before the registration ends it is on the disk that nothing missing is a deletion, whatever is in the folder.
    #[test]
    fn nothing_missing_is_a_deletion_after_an_end() {
        for leaves in [false, true] {
            let dir = crate::testing::temporary_folder();
            let (mut bound, record) = bound_in(dir.path());
            bound.storage = Some(choose(&bound).unwrap());
            std::fs::write(bound.folder().join("a"), "one").unwrap();
            let is_unfinished =
                || SyncRoot::open(bound.folder(), record).is_ok_and(|root| root.is_unfinished());
            assert!(!is_unfinished());
            if leaves {
                nothing_is_deleted(here(&bound).unwrap()).unwrap();
                end(bound.folder(), MayLose::OnlineOnly).unwrap();
            } else {
                back(&bound, &Known::new()).unwrap();
            }
            assert!(is_unfinished());
            assert_eq!(std::fs::read(bound.folder().join("a")).unwrap(), b"one");
        }
    }

    /// A folder that was just bound, in `dir`.
    fn bound_in(dir: &Path) -> (FolderRecord, RootRecord) {
        let home = dir.join("home");
        crate::testing::private_folder(&home);
        let folder = home.join("Drive");
        let mut places = Places::new(&home, |_| None, std::ffi::OsStr::new(""));
        places.temporary = vec![dir.join("temporary")];
        places.refuse_memory = false;
        let checked = asya_drive_local::check(&folder, &places, &[]).unwrap();
        let root = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]);
        let record = root.unwrap().record();
        let bound = FolderRecord::binding(&folder, &record, None).unwrap();
        (bound, record)
    }

    /// The folder with a marker that is not ours any more, or cannot be read, is still the user's folder.
    #[test]
    fn a_foreign_marker_makes_no_folder_disappear() {
        let dir = crate::testing::temporary_folder();
        let (bound, record) = bound_in(dir.path());
        let folder = bound.folder().to_owned();
        assert!(is_in_place(&bound).unwrap());
        std::fs::write(folder.join(".asya-drive-root"), "not ours").unwrap();
        assert!(is_there(&folder, &record).unwrap() && is_in_place(&bound).unwrap());
        assert_eq!(choose(&bound).unwrap().path, bound.path);
        assert!(!is_there(&folder.join("no"), &record).unwrap());
    }

    /// A folder that was never registered has nothing to end, whatever Windows this is.
    #[test]
    fn a_folder_that_is_not_registered_stays_as_it_is() {
        let folder = crate::testing::temporary_folder();
        std::fs::write(folder.path().join("a"), "one").unwrap();
        for may_lose in [MayLose::Nothing, MayLose::OnlineOnly] {
            end(folder.path(), may_lose).unwrap();
        }
        assert_eq!(std::fs::read(folder.path().join("a")).unwrap(), b"one");
    }
}
