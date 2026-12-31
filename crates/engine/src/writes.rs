//! Whether a site's library takes changes (ARCHITECTURE §5, "SharePoint libraries").
//!
//! No request tells beforehand whether the account may write to a library, or whether the library wants every file checked
//! out. Such a library takes an upload and shows the file to nobody else until it is checked in. So the first upload to it
//! goes alone, and the drive is asked what became of it before anything else is uploaded. A new file that is checked out
//! is checked in once, and from then on nothing is uploaded there any more.
//!
//! What was tried is written down before the base learns of the upload, among the records of uploads, and stays
//! until all of it is done and the program around the engine keeps the answer
//! ([`Settings::writes`](crate::Settings::writes)). So a crash at any moment is followed by the same steps.
//!
//! Of a library that takes no changes the files here lose their write permission, where the system has one, so that a
//! program says at once that they cannot be changed. That is no protection: whoever changes one all the same keeps
//! what they wrote.

use std::{path::Path, sync::Arc};

use asya_drive_local::SyncRoot;
use asya_drive_state::ItemId;
use serde::{Deserialize, Serialize};

use crate::{
    drive::{CheckIn, Drive},
    issues::Group,
    overtaken,
    scan::Found,
    worker::{Halt, Next, Worker},
};

/// Whether changes made here can go to the drive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Writes {
    /// They can, as far as is known. What the drive refuses is told item by item.
    #[default]
    Allowed,
    /// Nobody knows yet: the next upload goes alone, and shows it. Only of a
    /// [library](crate::Drive::is_library); any other drive is [`Allowed`](Self::Allowed).
    Untried,
    /// They cannot. Nothing is changed on the drive, and what is changed here stays here and is told
    /// ([`Group::ReadOnlyHere`](crate::Group::ReadOnlyHere)).
    Never,
}

/// The record of what was tried.
const TRIAL: &str = "trial";
/// The record that files lost their write permission here.
const PERMISSIONS: &str = "write-permission";
/// How often the drive may fail to say or do something of the trial.
const TRIES: u32 = 5;

/// Whether the record `name` is none of a change under way.
pub(crate) fn is_apart(name: &str) -> bool {
    name.starts_with(overtaken::RECORD) || name == TRIAL || name == PERMISSIONS
}

/// The first upload to a library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trial {
    id: String,
    is_new: bool,
    stage: Stage,
    /// How often the drive failed at this stage.
    tries: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    /// It is on the drive.
    Sent,
    /// It is checked out there: the library takes no more.
    CheckedOut,
    /// Everything was done. The record says until the next start that the library takes no changes.
    Over,
}

/// How far the write permission was taken away here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Taken {
    Partly,
    Whole,
}

impl<D: Drive> Worker<D> {
    /// Whether changes made here are to go to the drive.
    pub(crate) fn goes_both_ways(&self) -> bool {
        self.settings.two_way && !self.takes_no_changes()
    }

    pub(crate) fn takes_no_changes(&self) -> bool {
        self.settings.writes == Writes::Never
    }

    /// Whether the next upload is the one that shows whether the library takes any.
    pub(crate) fn is_untried(&self) -> bool {
        self.settings.writes == Writes::Untried
    }

    pub(crate) fn set_writes(&mut self, writes: Writes) {
        // Of any other drive nobody would ever answer.
        let is_library = self.drive.is_library();
        let writes = if writes == Writes::Untried && !is_library {
            Writes::Allowed
        } else {
            writes
        };
        self.settings.writes = writes;
        if self.view.writes != writes {
            self.view.writes = writes;
            self.show();
        }
    }

    fn record<T: for<'a> Deserialize<'a>>(&self, name: &str) -> Result<Option<T>, Halt> {
        let text = self.database.store().upload(self.root, name)?;
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    fn keep_record(&self, name: &str, what: &impl Serialize) -> Result<(), Halt> {
        let text =
            serde_json::to_string(what).map_err(|error| Halt::Database(error.to_string()))?;
        self.database.store().keep_upload(self.root, name, &text)?;
        Ok(())
    }

    /// Before a cycle knows which way changes go: what is written down of the trial counts, unless the user wants the
    /// library to be tried again.
    pub(crate) fn recall_trial(&mut self) -> Result<(), Halt> {
        if !self.drive.is_library() {
            return Ok(());
        }
        let stage = self.record::<Trial>(TRIAL)?.map(|trial| trial.stage);
        if stage == Some(Stage::CheckedOut) {
            // The file is seen to first; what the user asked for comes after it.
            self.set_writes(Writes::Never);
            return Ok(());
        }
        if self.tries_again {
            if stage == Some(Stage::Over) {
                crate::step("forget that a library takes no changes").map_err(Halt::Database)?;
                self.database.store().forget_upload(self.root, TRIAL)?;
            }
            self.set_writes(Writes::Untried);
            // What is found out now nobody else knows yet.
            (self.tries_again, self.is_known_to_refuse) = (false, false);
        } else if stage == Some(Stage::Over) {
            if self.is_known_to_refuse {
                self.database.store().forget_upload(self.root, TRIAL)?;
            }
            self.set_writes(Writes::Never);
        }
        Ok(())
    }

    /// Writes down that the file `id` was uploaded, when it is the first. Before the base learns of it.
    pub(crate) fn was_tried_with(&self, id: &ItemId, is_new: bool) -> Result<(), Halt> {
        if !self.is_untried() || self.record::<Trial>(TRIAL)?.is_some() {
            return Ok(());
        }
        crate::step("write down what was tried").map_err(Halt::Database)?;
        let trial = Trial {
            id: id.as_str().to_owned(),
            is_new,
            stage: Stage::Sent,
            tries: 0,
        };
        self.keep_record(TRIAL, &trial)
    }

    /// Finds out what the first upload showed, and does what follows from it. What comes next, when no plan can be made
    /// before.
    pub(crate) fn settle_trial(&mut self, root: &SyncRoot) -> Result<Option<Next>, Halt> {
        if !self.drive.is_library() {
            return Ok(None);
        }
        let Some(mut trial) = self.record::<Trial>(TRIAL)? else {
            return Ok(None);
        };
        let Ok(id) = ItemId::new(&trial.id) else {
            self.database.store().forget_upload(self.root, TRIAL)?;
            return Ok(None);
        };
        let drive = Arc::clone(&self.drive);
        if trial.stage == Stage::Sent {
            match self.wait_for(drive.is_checked_out(&id))? {
                Some(true) => {
                    trial.stage = Stage::CheckedOut;
                    trial.tries = 0;
                    crate::step("write down that a file is checked out").map_err(Halt::Database)?;
                    self.keep_record(TRIAL, &trial)?;
                }
                Some(false) => {
                    crate::step("write down that a library takes changes")
                        .map_err(Halt::Database)?;
                    self.database.store().forget_upload(self.root, TRIAL)?;
                    if self.is_untried() {
                        self.set_writes(Writes::Allowed);
                    }
                    return Ok(None);
                }
                None if self.may_fail_again(&mut trial)? => return Ok(Some(Next::Soon)),
                None => {
                    // The next upload is asked about instead.
                    self.database.store().forget_upload(self.root, TRIAL)?;
                    return Ok(None);
                }
            }
        }
        if trial.stage == Stage::CheckedOut {
            self.set_writes(Writes::Never);
            // A new version of a file that was there is not published by us: others may still be at work on it.
            let is_seen = if trial.is_new {
                crate::step("check a file in").map_err(Halt::Database)?;
                match self.wait_for(drive.check_in(&id))? {
                    Some(CheckIn::Done | CheckIn::Gone) => true,
                    Some(CheckIn::Refused(what)) => {
                        tracing::info!(?what, "a file cannot be checked in");
                        false
                    }
                    None if self.may_fail_again(&mut trial)? => return Ok(Some(Next::Soon)),
                    None => false,
                }
            } else {
                false
            };
            if !is_seen {
                let (path, now) = (self.known_path(&id)?, self.now());
                let journal = (&mut self.journal, root.record().id);
                self.issues
                    .happened(journal, Group::CheckedOutThere, id.as_str(), &path, now)?;
            }
            trial.stage = Stage::Over;
            crate::step("end what was tried").map_err(Halt::Database)?;
            self.keep_record(TRIAL, &trial)?;
            // Checking in changed the version of the file.
            self.view.feed_wanted += 1;
            // Planned anew, as for a library that takes nothing.
            return Ok(Some(Next::Now));
        }
        Ok(None)
    }

    /// Counts that the drive failed; whether it is asked again.
    fn may_fail_again(&self, trial: &mut Trial) -> Result<bool, Halt> {
        trial.tries += 1;
        if trial.tries >= TRIES {
            return Ok(false);
        }
        self.keep_record(TRIAL, trial)?;
        Ok(true)
    }

    /// Takes the write permission of the files in `found` that are as they were synced, or gives it back, when that is not
    /// done yet. Whether a file changed by it.
    pub(crate) fn fit_permissions(&mut self, root: &SyncRoot, found: &Found) -> Result<bool, Halt> {
        // A file with its content on demand is marked, which needs the write permission.
        if !cfg!(unix) || !found.is_whole() || self.system.is_some() {
            return Ok(false);
        }
        let taken = self.record::<Taken>(PERMISSIONS)?;
        let may_write = !self.takes_no_changes();
        match (may_write, taken) {
            (true, None) | (false, Some(Taken::Whole)) => return Ok(false),
            (false, _) => {
                // First, so that they are given back whatever happens.
                crate::step("write down that files lose their write permission")
                    .map_err(Halt::Database)?;
                self.keep_record(PERMISSIONS, &Taken::Partly)?;
            }
            (true, Some(_)) => {}
        }
        let known = self.known_files()?;
        let mut is_any = false;
        for (path, state) in found.files() {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            // The user's own keep theirs.
            if !known.contains_key(&crate::convert::kept_file(&state)) {
                continue;
            }
            match root.let_write(&path, &state, may_write) {
                Ok(changed) => is_any |= changed,
                // It is a courtesy, and nothing depends on it.
                Err(error) => {
                    tracing::debug!(%error, "the write permission of a file stays as it is");
                }
            }
        }
        crate::step("end what files lose their write permission for").map_err(Halt::Database)?;
        if may_write {
            self.database
                .store()
                .forget_upload(self.root, PERMISSIONS)?;
        } else {
            self.keep_record(PERMISSIONS, &Taken::Whole)?;
        }
        Ok(is_any)
    }

    /// The sync folder as this cycle works in it.
    pub(crate) fn as_it_takes_changes(&self, root: SyncRoot) -> SyncRoot {
        if self.takes_no_changes() && self.system.is_none() {
            root.without_writing()
        } else {
            root
        }
    }
}

/// The folder a file at `path` is in, as the user knows it.
pub(crate) fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    #[test]
    fn a_trial_is_read_as_it_was_written_and_is_no_change_under_way() {
        for stage in [Stage::Sent, Stage::CheckedOut, Stage::Over] {
            let trial = Trial {
                id: "a".to_owned(),
                is_new: true,
                stage,
                tries: 2,
            };
            let text = serde_json::to_string(&trial).unwrap();
            assert_eq!(serde_json::from_str::<Trial>(&text).unwrap(), trial);
        }
        assert!(is_apart(TRIAL) && is_apart(PERMISSIONS) && is_apart("o00"));
        // Those of folders, new files and next versions.
        assert!(!["f0", "n0", "r0"].iter().any(|name| is_apart(name)));
    }

    #[test]
    fn the_folder_of_what_is_directly_in_the_library_is_the_library() {
        assert_eq!(folder_of(Path::new("a")), Path::new(""));
        assert_eq!(folder_of(Path::new("d/a")), Path::new("d"));
    }
}
