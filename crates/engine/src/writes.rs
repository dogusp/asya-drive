//! Whether a site's library takes changes (ARCHITECTURE §5, "SharePoint libraries").
//!
//! No request tells beforehand whether the account may write to a library, or whether the library wants every file checked
//! out. Such a library takes an upload and shows the file to nobody else until it is checked in. So as long as nobody
//! knows, one file goes at a time, the smallest new one first, and the drive is asked what became of it before anything
//! else is uploaded. Only a new file that others see shows that the library takes changes: a file that was there may be
//! checked out by hand, or not, whatever the library wants. A new file that is checked out is checked in once, and from
//! then on nothing is uploaded there any more.
//!
//! What was tried is written down before the base learns of the upload, among the records of uploads, and stays
//! until all of it is done and the program around the engine keeps the answer
//! ([`Settings::writes`](crate::Settings::writes)). So a crash at any moment is followed by the same steps.
//!
//! An organisation can begin to want check-outs later. So the answer to every upload is looked at for that, and after the
//! first uploads of a start, and then once a day, the drive is asked about the newest file, as no answer has to say it.
//!
//! Of a library that takes no changes the files here lose their write permission, where the system has one, so that a
//! program says at once that they cannot be changed. That is no protection: whoever changes one all the same keeps
//! what they wrote. It is written down before the first file loses it, and they get it back when the library takes
//! changes again, is no longer synced ([`give_writing_back`]), or a file becomes the user's own.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use asya_drive_local::{Error as DiskError, FileState, Identity, RelPath, SyncRoot};
use asya_drive_state::{BaseItem, BaseKind, DriveKey, ItemId, LocalIdentity, Lookup, RootKey};
use asya_drive_sync::{Action, Plan, Reason};
use serde::{Deserialize, Serialize};

use crate::{
    Database, FolderProblem, conflicts,
    conflicts::ConflictError,
    convert,
    drive::{CheckIn, Drive, DriveError},
    execute::{End, Run},
    issues::{Group, Retry},
    overtaken,
    scan::{self, Found, Here},
    send::content_key,
    worker::{Halt, Next, Worker, is_gone},
};

/// Whether changes made here can go to the drive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Writes {
    /// They can, as far as is known. What the drive refuses is told item by item.
    #[default]
    Allowed,
    /// Nobody knows yet: files go up one by one until a new one shows it. Only of a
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
/// [`Taken::Partly`] as it is written down.
const PARTLY: &str = "\"partly\"";
/// How often the drive may fail to check a file in, and how often to say how it stands before the user is told.
const TRIES: u32 = 5;
/// After how many seconds it is asked again the first time, and at most.
const FIRST_PAUSE: i64 = 60;
pub(crate) const LONGEST_PAUSE: i64 = 3600;
/// How long nothing is tried after every file was tried in vain, in seconds.
const REST: i64 = 10 * 60;
/// How many of the files that went up earlier are asked about in one cycle, and after how many seconds the next ones are.
const EARLIER_AT_A_TIME: usize = 30;
const EARLIER_AGAIN: i64 = 10;
/// How often it is asked whether a library that takes changes still shows them to others, in seconds.
const LOOK_EVERY: i64 = 24 * 3600;

/// Whether the record `name` is none of a change under way.
pub(crate) fn is_apart(name: &str) -> bool {
    name.starts_with(overtaken::RECORD) || name == TRIAL || name == PERMISSIONS
}

/// What was uploaded to a library while nobody knew whether it takes changes, or what stayed checked out there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trial {
    /// The files that are still to be asked about, or to be seen to.
    files: Vec<Tried>,
    stage: Stage,
    /// A new file was checked out: the library takes no more.
    takes_none: bool,
    /// How often the drive failed at the first of them.
    tries: u32,
    /// It is not asked again before, in seconds since 1970.
    next_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Tried {
    id: String,
    is_new: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    /// It is on the drive.
    Sent,
    /// They are checked out there.
    CheckedOut,
    /// Everything was done. The record says until the program around the engine keeps it that the library takes no
    /// changes.
    Over,
}

/// What the drive says of a file that was uploaded.
enum Said {
    Published,
    CheckedOut,
    Gone,
    /// The account may not see it any more, or for now.
    Hidden,
    Nothing,
}

/// What is known of the uploads to a library until the engine ends.
#[derive(Debug, Default)]
pub(crate) struct Trying {
    /// The files that could not be the first: they changed while they were sent, or were refused.
    passed_over: HashSet<Identity>,
    /// When something is tried again after all of them were.
    rests_until: i64,
    /// When the drive is asked again about what was sent.
    asks_at: Option<i64>,
    /// The new files since it was asked the last time whether others see them, and those of the last plan.
    earlier: Vec<ItemId>,
    fresh: Vec<ItemId>,
    /// When it is asked again.
    next_look: i64,
    /// When the write permission is given or taken again after that failed, or was not possible everywhere.
    fits_at: i64,
    /// Not everything could be seen then: it is not waited for once it can be.
    fits_when_known: bool,
}

/// Whether `at` is still to come. One further away than `longest` was set while the clock was ahead.
fn is_ahead(at: i64, now: i64, longest: i64) -> bool {
    at > now && at.saturating_sub(now) <= longest
}

/// How long the drive is left alone after it failed `tries` times.
fn pause(tries: u32) -> i64 {
    // Long past the longest by then.
    let doubled = tries.saturating_sub(1).min(10);
    (FIRST_PAUSE << doubled).min(LONGEST_PAUSE)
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
        if self.settings.writes != writes {
            self.settings.writes = writes;
            // Every file here may get its write permission back, or lose it, also in a folder that is only watched.
            self.look_at_everything();
            (self.trying.fits_at, self.trying.fits_when_known) = (0, false);
        }
        if self.view.writes != writes {
            self.view.writes = writes;
            self.show();
        }
    }

    fn written_down<T: for<'a> Deserialize<'a>>(&self, name: &str) -> Result<Option<T>, Halt> {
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
        let trial = self.written_down::<Trial>(TRIAL)?;
        let stage = trial.as_ref().map(|trial| trial.stage);
        if (trial.as_ref())
            .is_some_and(|trial| trial.stage == Stage::CheckedOut && trial.takes_none)
        {
            // The file is seen to first; what the user asked for comes after it.
            self.set_writes(Writes::Never);
            return Ok(());
        }
        if self.tries_again {
            if stage == Some(Stage::Over) {
                crate::step("forget that a library takes no changes").map_err(Halt::Database)?;
                self.database.store().forget_upload(self.root, TRIAL)?;
            } else if let Some(trial) = trial {
                // The drive is asked at once.
                self.keep_record(
                    TRIAL,
                    &Trial {
                        next_at: 0,
                        ..trial
                    },
                )?;
            }
            self.trying = Trying::default();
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

    /// The step of `run` that goes up alone while nobody knows whether the library takes changes: the smallest new file
    /// that was not passed over, and a new version only when there is none.
    pub(crate) fn choose_trial(&mut self, run: &Run<'_>) -> Option<usize> {
        if !self.is_untried() || self.trying.asks_at.is_some() {
            return None;
        }
        let steps = run.plan.steps.iter().enumerate();
        let files: Vec<(bool, u64, usize, Identity)> = steps
            .filter_map(|(index, step)| {
                let (local, is_new) = match &step.action {
                    Action::Upload { local, .. } => (*local, true),
                    Action::Update { local, .. } => (*local, false),
                    _ => return None,
                };
                let file = run.file_now(local)?;
                Some((!is_new, file.size, index, file.identity))
            })
            .collect();
        let now = self.now();
        if files.is_empty() || is_ahead(self.trying.rests_until, now, REST) {
            return None;
        }
        let left = files
            .iter()
            .filter(|(_, _, _, file)| !self.trying.passed_over.contains(file));
        let first = left.min_by_key(|(is_known, size, index, _)| (*is_known, *size, *index));
        if first.is_none() {
            self.trying.passed_over.clear();
            self.trying.rests_until = now.saturating_add(REST);
        }
        first.map(|(_, _, index, _)| *index)
    }

    /// The upload that the issues call `name` waits for what another one shows.
    pub(crate) fn waits_for_trial(&mut self, run: &Run<'_>, name: &str) -> End {
        let now = self.now();
        if self.issues.is_put_off(name, now, REST) {
            // The user knows of it, and the others do not wait for it.
            return End::Waits;
        }
        let until = self.trying.asks_at.or_else(|| {
            let at = self.trying.rests_until;
            is_ahead(at, now, REST).then_some(at)
        });
        match until {
            // The next plan knows what the one of this plan shows.
            _ if run.trial.is_some() => End::Not,
            Some(at) => self.waits_until(at),
            None => End::Not,
        }
    }

    /// Another file is the next one that is tried: `file` could not be sent.
    pub(crate) fn pass_over(&mut self, file: Identity) {
        if self.is_untried() {
            self.trying.passed_over.insert(file);
        }
    }

    /// When the drive is asked again about what was sent, without news.
    pub(crate) fn trial_until(&self) -> Option<i64> {
        let is_any_left = self.takes_no_changes() && !self.trying.earlier.is_empty();
        let goes_on = || is_any_left.then(|| self.now().saturating_add(EARLIER_AGAIN));
        self.trying.asks_at.or_else(goes_on)
    }

    /// Writes down that the file `id` was uploaded, when that shows something, or is to be asked about. `is_out` when the
    /// answer says that it is checked out. Before the base learns of it.
    pub(crate) fn was_uploaded(
        &mut self,
        id: &ItemId,
        is_new: bool,
        is_out: bool,
    ) -> Result<(), Halt> {
        if !self.drive.is_library() {
            return Ok(());
        }
        let file = Tried {
            id: id.as_str().to_owned(),
            is_new,
        };
        let before = self
            .written_down::<Trial>(TRIAL)?
            .filter(|before| before.stage != Stage::Over);
        // One whose answer was lost says nothing of itself. Where new files are checked out it is, too, and checking in one
        // that is not does nothing.
        let is_like_others =
            self.takes_no_changes() || (before.as_ref()).is_some_and(|before| before.takes_none);
        if is_out || is_new && is_like_others {
            // Whatever was known of the library.
            crate::step("write down that a file is checked out").map_err(Halt::Database)?;
            let mut trial = before.unwrap_or_else(|| Trial::of(Vec::new(), Stage::CheckedOut));
            if !trial.files.contains(&file) {
                trial.files.push(file);
            }
            if is_new {
                trial.takes_none = true;
                // Those that nobody has asked about yet are like this one, and checking in one that is not checked out does
                // nothing.
                for id in self.trying.fresh.drain(..) {
                    trial.files.push(Tried {
                        id: id.as_str().to_owned(),
                        is_new: true,
                    });
                }
            }
            trial = Trial {
                stage: Stage::CheckedOut,
                tries: 0,
                next_at: 0,
                ..trial
            };
            self.keep_record(TRIAL, &trial)
        } else if self.is_untried() {
            if before.is_some() {
                return Ok(());
            }
            crate::step("write down what was tried").map_err(Halt::Database)?;
            self.keep_record(TRIAL, &Trial::of(vec![file], Stage::Sent))
        } else {
            if is_new {
                self.trying.fresh.push(id.clone());
            }
            Ok(())
        }
    }

    /// The same of a file whose upload nobody heard the end of: it is asked about soon.
    pub(crate) fn was_uploaded_unheard(&mut self, id: &ItemId, is_new: bool) -> Result<(), Halt> {
        self.trying.next_look = 0;
        self.was_uploaded(id, is_new, false)
    }

    /// Whether others see the file `id`, as the drive says it.
    fn how_it_stands(&self, id: &str) -> Result<Said, Halt> {
        let Ok(id) = ItemId::new(id) else {
            return Ok(Said::Gone);
        };
        let drive = Arc::clone(&self.drive);
        Ok(match self.wait_for(drive.is_checked_out(&id))?.flatten() {
            Some(true) => Said::CheckedOut,
            Some(false) => Said::Published,
            // Somebody may have deleted it, or taken it away from this account; nobody can say anything of it then.
            None => {
                let asked = async {
                    match drive.ask(&id).await {
                        Err(DriveError::NoAccess(_)) => Ok(Said::Hidden),
                        Ok(answer) if is_gone(&answer) => Ok(Said::Gone),
                        answer => answer.map(|_| Said::Nothing),
                    }
                };
                self.wait_for(asked)?.unwrap_or(Said::Nothing)
            }
        })
    }

    /// Finds out what the uploads showed, and does what follows from it. What comes next, when no plan can be made
    /// before.
    pub(crate) fn settle_trial(&mut self, root: &SyncRoot) -> Result<Option<Next>, Halt> {
        if !self.drive.is_library() {
            return Ok(None);
        }
        self.trying.asks_at = None;
        let Some(trial) = self.written_down::<Trial>(TRIAL)? else {
            self.ask_about_the_earlier(root)?;
            return self.look_at_the_newest(root);
        };
        if trial.stage == Stage::Over {
            self.ask_about_the_earlier(root)?;
            return Ok(None);
        }
        if is_ahead(trial.next_at, self.now(), LONGEST_PAUSE) {
            // Everything else goes on.
            self.waits_for_an_answer(&trial)?;
            return Ok(None);
        }
        if trial.stage == Stage::CheckedOut {
            return self.see_to(root, trial);
        }
        let Some(file) = trial.files.first().cloned() else {
            self.database.store().forget_upload(self.root, TRIAL)?;
            return Ok(None);
        };
        match self.how_it_stands(&file.id)? {
            // What is not to be seen for a while may be back soon. But a file that stays hidden is never said anything of, and
            // must not keep everything else from being uploaded: the next new file is tried in its place.
            Said::Hidden if trial.tries.saturating_add(1) >= TRIES => {
                crate::step("give up a file that is hidden").map_err(Halt::Database)?;
                self.database.store().forget_upload(self.root, TRIAL)?;
                Ok(None)
            }
            Said::Nothing | Said::Hidden => {
                self.asks_later(trial)?;
                Ok(None)
            }
            Said::Gone => {
                self.database.store().forget_upload(self.root, TRIAL)?;
                Ok(None)
            }
            Said::Published => {
                crate::step("write down that others see a file").map_err(Halt::Database)?;
                self.database.store().forget_upload(self.root, TRIAL)?;
                if file.is_new && self.is_untried() {
                    self.trying = Trying {
                        next_look: self.now().saturating_add(LOOK_EVERY),
                        ..Trying::default()
                    };
                    self.set_writes(Writes::Allowed);
                }
                Ok(None)
            }
            Said::CheckedOut => {
                crate::step("write down that a file is checked out").map_err(Halt::Database)?;
                let trial = Trial {
                    takes_none: file.is_new,
                    ..Trial::of(vec![file], Stage::CheckedOut)
                };
                self.keep_record(TRIAL, &trial)?;
                self.see_to(root, trial)
            }
        }
    }

    /// Checks in the new files of `trial` and tells of the others, one after the other.
    fn see_to(&mut self, root: &SyncRoot, mut trial: Trial) -> Result<Option<Next>, Halt> {
        let is_news = trial.takes_none && !self.takes_no_changes();
        if trial.takes_none {
            self.set_writes(Writes::Never);
        }
        let drive = Arc::clone(&self.drive);
        while let Some(file) = trial.files.first().cloned() {
            let Ok(id) = ItemId::new(&file.id) else {
                trial.files.remove(0);
                continue;
            };
            let mut said = None;
            // A new version of a file that was there is not published by us: others may still be at work on it.
            let is_seen = if file.is_new {
                crate::step("check a file in").map_err(Halt::Database)?;
                match self.wait_for(drive.check_in(&id))? {
                    Some(CheckIn::Done | CheckIn::Gone) => true,
                    Some(CheckIn::Refused(what)) => {
                        // The service's own words may name the file or its site: they are for the user alone.
                        tracing::info!("a file cannot be checked in");
                        said = what;
                        false
                    }
                    None if trial.tries.saturating_add(1) < TRIES => {
                        self.asks_later(trial)?;
                        // Planned anew, as for a library that takes nothing.
                        return Ok(is_news.then_some(Next::Now));
                    }
                    None => false,
                }
            } else {
                false
            };
            if !is_seen {
                self.tell_checked_out(root, &id, said)?;
            }
            trial.files.remove(0);
            (trial.tries, trial.next_at) = (0, 0);
            if !trial.files.is_empty() {
                crate::step("write down that a file was seen to").map_err(Halt::Database)?;
                self.keep_record(TRIAL, &trial)?;
            }
        }
        // Checking in changed the version of the file.
        self.view.feed_wanted += 1;
        crate::step("end what was tried").map_err(Halt::Database)?;
        if !trial.takes_none {
            self.database.store().forget_upload(self.root, TRIAL)?;
            return Ok(None);
        }
        trial.stage = Stage::Over;
        self.keep_record(TRIAL, &trial)?;
        Ok(Some(Next::Now))
    }

    /// Once a library checks new files out: asks about those that went up earlier, a few in each cycle and the newest first.
    /// Somebody may have checked one out by hand since, so they are told, and stay as they are. None is asked about twice,
    /// also when the drive cannot be reached in between.
    fn ask_about_the_earlier(&mut self, root: &SyncRoot) -> Result<(), Halt> {
        if !self.takes_no_changes() {
            return Ok(());
        }
        for _ in 0..EARLIER_AT_A_TIME {
            let Some(id) = self.trying.earlier.last().cloned() else {
                break;
            };
            if matches!(self.how_it_stands(id.as_str())?, Said::CheckedOut) {
                self.tell_checked_out(root, &id, None)?;
            }
            self.trying.earlier.pop();
        }
        Ok(())
    }

    /// Tells that others do not see the file `id`, with what the drive `said` when it was to be checked in.
    fn tell_checked_out(
        &mut self,
        root: &SyncRoot,
        id: &ItemId,
        said: Option<String>,
    ) -> Result<(), Halt> {
        let (path, now) = (self.known_path(id)?, self.now());
        let journal = (&mut self.journal, root.record().id);
        self.issues.happened_as(
            journal,
            Group::CheckedOutThere,
            id.as_str(),
            &path,
            (said, now),
        )?;
        Ok(())
    }

    /// The drive failed to say or do something of the first file of `trial`: it is asked again later.
    fn asks_later(&mut self, mut trial: Trial) -> Result<(), Halt> {
        trial.tries = trial.tries.saturating_add(1);
        trial.next_at = self.now().saturating_add(pause(trial.tries));
        self.keep_record(TRIAL, &trial)?;
        self.waits_for_an_answer(&trial)
    }

    /// Nothing is uploaded until the drive answered, and when that takes long the user is told.
    fn waits_for_an_answer(&mut self, trial: &Trial) -> Result<(), Halt> {
        self.trying.asks_at = Some(trial.next_at);
        let first = trial.files.first();
        let Some(Ok(id)) = first.map(|file| ItemId::new(&file.id)) else {
            return Ok(());
        };
        if trial.stage != Stage::Sent || trial.tries < TRIES {
            return Ok(());
        }
        let (path, now) = (self.known_path(&id)?, self.now());
        let service = self.drive.service();
        let detail = format!(
            "{service} did not say whether others can see this file. Until it does, nothing else is \
             uploaded to this library."
        );
        self.issues.meet(
            content_key(id.as_str()),
            Group::TryLater,
            &path,
            Some(detail),
            None,
            Retry::Seen,
            now,
        );
        Ok(())
    }

    /// After the first new files of a start, and then once a day, asks whether others see the newest of them. What was
    /// uploaded a while ago is not asked about: somebody may have it checked out by now.
    fn look_at_the_newest(&mut self, root: &SyncRoot) -> Result<Option<Next>, Halt> {
        let fresh = std::mem::take(&mut self.trying.fresh);
        if self.settings.writes != Writes::Allowed {
            return Ok(None);
        }
        let now = self.now();
        let Some(newest) = fresh.last() else {
            return Ok(None);
        };
        if is_ahead(self.trying.next_look, now, LOOK_EVERY) {
            self.trying.earlier.extend(fresh);
            return Ok(None);
        }
        let said = match self.how_it_stands(newest.as_str()) {
            Ok(said) => said,
            Err(halt) => {
                self.trying.fresh = fresh;
                return Err(halt);
            }
        };
        match said {
            Said::Nothing | Said::Hidden => {
                self.trying.next_look = now.saturating_add(LONGEST_PAUSE);
                self.trying.earlier.extend(fresh);
                return Ok(None);
            }
            Said::Published | Said::Gone => {
                self.trying.next_look = now.saturating_add(LOOK_EVERY);
                self.trying.earlier.clear();
                return Ok(None);
            }
            Said::CheckedOut => {}
        }
        let files = fresh.iter().map(|id| Tried {
            id: id.as_str().to_owned(),
            is_new: true,
        });
        let files = files.collect();
        // Should this end early, it begins anew.
        self.trying.fresh = fresh;
        crate::step("write down that a file is checked out").map_err(Halt::Database)?;
        let trial = Trial {
            takes_none: true,
            ..Trial::of(files, Stage::CheckedOut)
        };
        self.keep_record(TRIAL, &trial)?;
        self.trying.fresh.clear();
        self.see_to(root, trial)
    }

    /// Takes the write permission of the files in `found` that are as they were synced, or gives it back, when that is not
    /// done yet. Whether a file changed by it. It is done to whatever was found, and over only when everything could be seen.
    pub(crate) fn fit_permissions(&mut self, root: &SyncRoot, found: &Found) -> Result<bool, Halt> {
        if !cfg!(unix) || !self.drive.is_library() {
            return Ok(false);
        }
        let now = self.now();
        let is_taken_away = self.loses_writing();
        match (is_taken_away, self.written_down::<Taken>(PERMISSIONS)?) {
            (false, None) | (true, Some(Taken::Whole)) => return Ok(false),
            // It was written down before the first download of this cycle.
            _ => {}
        }
        let own = Synced::read(&self.database, self.root)?;
        // While the base has nothing of a folder with files, or a round did not end, some are not known as synced yet.
        let is_all_known = found.is_whole()
            && !root.is_unfinished()
            && (!own.files.is_empty() || found.files().next().is_none());
        if is_ahead(self.trying.fits_at, now, LONGEST_PAUSE)
            && !(self.trying.fits_when_known && is_all_known)
        {
            return Ok(false);
        }
        let known = self.known_files()?;
        let mut end = Permissions::default();
        for (path, file) in found.files() {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            let is_meant = if is_taken_away {
                // The user's own keep theirs.
                known.contains_key(&convert::kept_file(&file))
            } else {
                own.has(&path, &file) || is_listed(&self.database, self.key.0, &path)?
            };
            if is_meant {
                end.note(root.let_write(&path, &file, !is_taken_away));
            }
        }
        if end.has_failed || !is_all_known {
            self.trying.fits_at = now.saturating_add(LONGEST_PAUSE);
            self.trying.fits_when_known = !is_all_known;
            return Ok(end.is_any);
        }
        crate::step("end what files lose their write permission for").map_err(Halt::Database)?;
        if is_taken_away {
            self.keep_record(PERMISSIONS, &Taken::Whole)?;
        } else {
            self.database
                .store()
                .forget_upload(self.root, PERMISSIONS)?;
        }
        Ok(end.is_any)
    }

    /// Whether synced files are to have no write permission. A file with its content on demand is marked, which needs it.
    fn loses_writing(&self) -> bool {
        cfg!(unix) && self.drive.is_library() && self.takes_no_changes() && self.system.is_none()
    }

    /// The sync folder as this cycle works in it. That files lose their write permission is written down before the first
    /// one does, a download included, so that they are given it back whatever happens.
    pub(crate) fn as_it_takes_changes(&self, root: SyncRoot) -> Result<SyncRoot, Halt> {
        if !self.loses_writing() {
            return Ok(root);
        }
        if self.written_down::<Taken>(PERMISSIONS)?.is_none() {
            crate::step("write down that files lose their write permission")
                .map_err(Halt::Database)?;
            self.keep_record(PERMISSIONS, &Taken::Partly)?;
        }
        Ok(root.without_writing())
    }

    /// Whether files here may be without their write permission because of us.
    pub(crate) fn has_taken_writing(&self) -> Result<bool, Halt> {
        Ok(cfg!(unix)
            && self.drive.is_library()
            && self.written_down::<Taken>(PERMISSIONS)?.is_some())
    }

    /// What a library that takes no changes has no more, and stays because it was changed here, leaves the base only when the
    /// library takes changes again. It is the user's own at once.
    pub(crate) fn what_is_only_here_is_the_users(
        &self,
        root: &SyncRoot,
        found: &Found,
        here: &Here,
        plan: &Plan,
    ) -> Result<(), Halt> {
        let stays = (plan.reports.iter())
            .filter(|report| report.reason == Reason::ReadOnly && report.remote.is_none())
            .filter_map(|report| report.local);
        let stays: HashSet<PathBuf> = stays.map(|local| here.path(local)).collect();
        if stays.is_empty() || !self.has_taken_writing()? {
            return Ok(());
        }
        let own = Synced::read(&self.database, self.root)?;
        for (path, file) in found.files() {
            // What never was the library's has the permissions it always had.
            if stays.contains(path.as_path()) && own.has(&path, &file) {
                self.is_the_users_own(root, &path, &file)?;
            }
        }
        Ok(())
    }

    /// The file `path`, seen as `file`, becomes the user's own: a version that conflicts, or one the drive has no more. It
    /// is one they can write to then.
    pub(crate) fn is_the_users_own(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        file: &FileState,
    ) -> Result<(), Halt> {
        if !self.has_taken_writing()? {
            return Ok(());
        }
        crate::step("give a write permission back").map_err(Halt::Database)?;
        if let Err(error) = root.let_write(path, file, true) {
            tracing::warn!(%error, "a file of the user's stays without its write permission");
        }
        Ok(())
    }
}

impl Trial {
    fn of(files: Vec<Tried>, stage: Stage) -> Self {
        Self {
            files,
            stage,
            takes_none: false,
            tries: 0,
            next_at: 0,
        }
    }
}

/// What came of giving or taking the write permission of several files.
#[derive(Debug, Default)]
struct Permissions {
    is_any: bool,
    has_failed: bool,
}

impl Permissions {
    fn note(&mut self, done: Result<bool, DiskError>) {
        match done {
            Ok(changed) => self.is_any |= changed,
            // It is another file by now, or none: the next look sees that.
            Err(DiskError::Changed(_) | DiskError::NotFound | DiskError::NotAFile) => {}
            Err(error) => {
                tracing::debug!(%error, "the write permission of a file stays as it is");
                self.has_failed = true;
            }
        }
    }
}

/// The files that were synced: who they are, and where. A program that saves a file in the place of another one mostly
/// gives it the same permissions, so the place says as much.
struct Synced {
    files: HashSet<LocalIdentity>,
    places: HashSet<PathBuf>,
}

impl Synced {
    fn read(database: &Database, key: RootKey) -> Result<Self, asya_drive_state::Error> {
        let items = database.store().base_items(key)?;
        let by_id: HashMap<&ItemId, _> = items.iter().map(|item| (&item.id, item)).collect();
        let place = |item: &BaseItem| {
            let above = std::iter::successors(Some(item), |item| by_id.get(&item.parent).copied());
            // No more than there are, should two folders be in each other.
            let mut names: Vec<&str> = above.take(items.len()).map(|item| &*item.name).collect();
            names.reverse();
            names.iter().collect::<PathBuf>()
        };
        let files = items.iter().filter(|item| item.kind == BaseKind::File);
        Ok(Self {
            files: files.clone().map(|item| item.local.identity).collect(),
            places: files.map(place).collect(),
        })
    }

    fn has(&self, path: &RelPath, file: &FileState) -> bool {
        self.files.contains(&convert::kept_identity(file.identity))
            || self.places.contains(path.as_path())
    }
}

/// Whether the drive has something at `path`, as far as its tree here says.
fn is_listed(
    database: &Database,
    drive: DriveKey,
    path: &RelPath,
) -> Result<bool, asya_drive_state::Error> {
    let names: Option<Vec<&str>> = path.as_path().iter().map(|name| name.to_str()).collect();
    let Some(names) = names else {
        return Ok(false);
    };
    let store = database.store();
    let found = store.tree(drive).lookup(&names)?;
    Ok(!matches!(found, Lookup::NotFound))
}

/// Gives the files of the root `key` their write permission back that they lost because its library takes no changes. For
/// a folder that stops being synced and whose files stay: **before** the root is taken out of the database, and only
/// while no engine runs for it. Whether all have it; when not, the same call again goes on. Of a root whose
/// files never lost it, it does nothing. **This blocks.**
///
/// # Errors
///
/// [`ConflictError`]: the database, or the folder, which may be on a disk that is not there.
pub fn give_writing_back(
    database: &Database,
    (drive, key): (DriveKey, RootKey),
) -> Result<bool, ConflictError> {
    if database.store().upload(key, PERMISSIONS)?.is_none() {
        return Ok(true);
    }
    let (_, root) = conflicts::open(|| database.store().sync_roots(drive), key)?;
    let unreadable =
        |error: DiskError| ConflictError::Folder(FolderProblem::Unreadable(error.to_string()));
    let found = scan::scan(&root, &|| false).map_err(unreadable)?;
    let own = Synced::read(database, key)?;
    let mut end = Permissions::default();
    for (path, file) in found.files() {
        // One that came right before the program ended is not in the base yet, but the library has it there.
        if own.has(&path, &file) || is_listed(database, drive, &path)? {
            end.note(root.let_write(&path, &file, true));
        }
    }
    let is_all = found.is_whole() && !end.has_failed;
    if is_all {
        database.store().forget_upload(key, PERMISSIONS)?;
    }
    Ok(is_all)
}

/// Has the database know that files of the root `key` may have lost their write permission: for a root it was just given, or
/// given anew, whose files may have lost it before. Nothing changes where it is known. **This blocks.**
///
/// # Errors
///
/// The database's.
pub fn note_writing_lost(database: &Database, key: RootKey) -> Result<(), asya_drive_state::Error> {
    let mut store = database.store();
    if store.upload(key, PERMISSIONS)?.is_none() {
        store.keep_upload(key, PERMISSIONS, PARTLY)?;
    }
    Ok(())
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
                tries: 2,
                next_at: 7,
                takes_none: true,
                ..Trial::of(
                    vec![Tried {
                        id: "a".to_owned(),
                        is_new: true,
                    }],
                    stage,
                )
            };
            let text = serde_json::to_string(&trial).unwrap();
            assert_eq!(serde_json::from_str::<Trial>(&text).unwrap(), trial);
        }
        assert!(is_apart(TRIAL) && is_apart(PERMISSIONS) && is_apart("o00"));
        // Those of folders, new files and next versions.
        assert!(!["f0", "n0", "r0"].iter().any(|name| is_apart(name)));
    }

    #[test]
    fn what_is_noted_from_outside_is_read_as_the_engines_own() {
        assert_eq!(serde_json::to_string(&Taken::Partly).unwrap(), PARTLY);
        assert_eq!(
            serde_json::from_str::<Taken>(PARTLY).unwrap(),
            Taken::Partly
        );
    }

    #[test]
    fn the_drive_is_asked_ever_more_rarely_but_every_hour_at_least() {
        assert_eq!([1, 2, 3].map(pause), [60, 120, 240]);
        assert_eq!([7, 63, 64, u32::MAX].map(pause), [LONGEST_PAUSE; 4]);
        // One that was set while the clock was ahead does not count.
        assert!(is_ahead(11, 10, 5));
        assert!(!is_ahead(10, 10, 5));
        assert!(!is_ahead(16, 10, 5));
    }

    #[test]
    fn the_folder_of_what_is_directly_in_the_library_is_the_library() {
        assert_eq!(folder_of(Path::new("a")), Path::new(""));
        assert_eq!(folder_of(Path::new("d/a")), Path::new("d"));
    }
}
