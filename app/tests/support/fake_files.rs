//! Files on demand of the made-up accounts: how their files are kept, what is always kept, space that is
//! freed, and files that could not be opened. What `fake_accounts.rs` answers about them.
//!
//! Until a line of text says otherwise it is a background service of before: every member answers that it
//! has none of it.

use std::collections::HashMap;

use asya_drive_ipc::{
    DaemonError,
    types::{
        AlwaysKept, AlwaysKeptPage, ChangeFilesAnswer, ChangeFilesResult, ChangeResult,
        FilesAnswer, FilesHere, FilesMode, FilesNotOpened, FilesResult, FolderCheck,
        FolderCheckResult, FreedUp, FreedUpResult, PathRefusal, PathsAre, RefusedPath, StayedFile,
        StayedReason, WhenOpened, WhenOpenedResult,
    },
};
use zbus::names::OwnedUniqueName;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// The files of one account.
#[derive(Debug, Clone)]
pub(super) struct Files {
    here: FilesHere,
    /// What is always kept, by its path.
    kept: Vec<AlwaysKept>,
    not_opened: FilesNotOpened,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            here: FilesHere::new(
                FilesMode::Everything,
                WhenOpened::new(WhenOpenedResult::Possible),
            ),
            kept: Vec::new(),
            not_opened: FilesNotOpened::default(),
        }
    }
}

impl Files {
    /// They are kept so from now on.
    pub(super) fn become_kept(&mut self, files: FilesMode) {
        self.here.files = files;
        self.here.changing_to = None;
    }

    pub(super) fn not_opened(&self) -> FilesNotOpened {
        self.not_opened.clone()
    }

    pub(super) fn dismiss(&mut self) {
        self.not_opened = FilesNotOpened::default();
    }

    /// At most `limit` of what is always kept, after the one with this path.
    pub(super) fn page(&self, after: Option<&str>, limit: u32) -> AlwaysKeptPage {
        let mut kept: Vec<AlwaysKept> = self
            .kept
            .iter()
            .filter(|kept| after.is_none_or(|after| kept.path.as_str() > after))
            .cloned()
            .collect();
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = kept.len() > limit;
        kept.truncate(limit);
        AlwaysKeptPage { kept, more }
    }

    fn keep(&mut self, path: String) {
        // The name of a file has an ending here, and that of a folder has none.
        let folder = !path.rsplit('/').next().unwrap_or(&path).contains('.');
        self.kept.retain(|kept| kept.path != path);
        self.kept.push(AlwaysKept {
            path,
            folder,
            bytes: Some(2 * GIB),
            left_bytes: Some(0),
            waits_for: None,
            online_only_files: None,
        });
        self.kept.sort_by(|one, other| one.path.cmp(&other.path));
    }

    /// Does what the words after the account's number say; `None` when they are not about its files.
    pub(super) fn command(&mut self, what: &str, words: &[&str]) -> Option<Result<(), String>> {
        Some(match (what, words) {
            ("files-of", [mode, figures @ ..]) => self.are(mode, figures),
            ("files-going", [to, rest @ ..]) => self.go(to, rest),
            ("files-still", [count]) => super::number(count).map(|count| {
                self.here.changing_to = Some(FilesMode::Everything);
                self.here.remaining_files = Some(count);
            }),
            ("kept", paths) => {
                self.kept.clear();
                for path in paths {
                    self.keep(path.replace('_', " "));
                }
                Ok(())
            }
            ("kept-many", [count]) => super::number(count).map(|count| {
                self.kept.clear();
                for number in 0..count {
                    self.keep(format!("Folder {number:04}"));
                }
            }),
            ("not-opened", [reason, count, name @ ..]) => self.fails(reason, count, name),
            _ => return None,
        })
    }

    fn are(&mut self, mode: &str, figures: &[&str]) -> Result<(), String> {
        let mode = match mode {
            "opened" => FilesMode::WhenOpened,
            "everything" => FilesMode::Everything,
            _ => return Err(format!("no such way to keep files: {mode}")),
        };
        let figure = |place: usize, unit: u64| match figures.get(place) {
            None | Some(&"-") => Ok(None),
            Some(text) => super::number(text).map(|number| Some(number * unit)),
        };
        self.here = FilesHere {
            here_bytes: figure(0, GIB)?,
            online_bytes: figure(1, GIB)?,
            online_files: figure(2, 1)?,
            freeable_bytes: figure(3, GIB)?,
            free_bytes: figure(4, GIB)?,
            ..FilesHere::new(mode, WhenOpened::new(WhenOpenedResult::Possible))
        };
        Ok(())
    }

    fn go(&mut self, to: &str, rest: &[&str]) -> Result<(), String> {
        self.here.changing_to = match to {
            "opened" => Some(FilesMode::WhenOpened),
            "everything" => Some(FilesMode::Everything),
            "nowhere" => None,
            _ => return Err(format!("no such way to keep files: {to}")),
        };
        self.here.left_bytes = rest
            .first()
            .map(|left| super::number(left).map(|left| left * MIB))
            .transpose()?;
        self.here.waits_for = rest.get(1).map(|wait| super::named(wait)).transpose()?;
        self.here.remaining_files = None;
        Ok(())
    }

    fn fails(&mut self, reason: &str, count: &str, name: &[&str]) -> Result<(), String> {
        self.not_opened = FilesNotOpened {
            count: super::number(count)?,
            name: Some(if name.is_empty() {
                "Plan.odt".to_owned()
            } else {
                name.join(" ")
            }),
            reason: Some(super::named(reason)?),
            size_bytes: Some(2 * GIB),
            free_bytes: Some(GIB),
            retry_at: None,
        };
        Ok(())
    }
}

/// What the user wants of files.
#[derive(Debug, Clone)]
pub(super) enum FilesWish {
    /// These, by their paths, are no longer always kept.
    Stop(Vec<String>),
    /// Space is freed.
    Free,
}

/// A wish that waits.
#[derive(Debug)]
pub(super) struct WaitingFiles {
    pub(super) to: OwnedUniqueName,
    pub(super) id: String,
    pub(super) account: String,
    wish: FilesWish,
}

/// What holds for the files of every account.
#[derive(Debug)]
pub(super) struct OnDemand {
    /// Whether files can download when they are opened; `None` for a background service of before.
    when_opened: Option<WhenOpened>,
    /// What `ChangeFiles` answers in place of changing it.
    not_changed: Option<ChangeFilesAnswer>,
    /// What the calls that name files answer in place of taking them.
    not_taken: Option<(FilesResult, Option<PathRefusal>)>,
    waiting: Vec<WaitingFiles>,
    /// How each freeing that was made ended.
    ended: HashMap<String, FreedUp>,
    /// What a freeing frees.
    frees: FreedUp,
    /// Those that were made go on.
    under_way: bool,
}

impl OnDemand {
    pub(super) fn new() -> Self {
        Self {
            when_opened: None,
            not_changed: None,
            not_taken: None,
            waiting: Vec::new(),
            ended: HashMap::new(),
            frees: FreedUp {
                freed_bytes: 3 * GIB,
                ..FreedUp::new(FreedUpResult::Done)
            },
            under_way: false,
        }
    }

    /// The service has files on demand.
    pub(super) fn offered(&self) -> Result<&WhenOpened, DaemonError> {
        self.when_opened.as_ref().ok_or_else(|| {
            DaemonError::NotSupported("this background service is one of before".to_owned())
        })
    }

    /// The service gets files on demand, if it has none.
    pub(super) fn offer(&mut self) {
        self.when_opened
            .get_or_insert_with(|| WhenOpened::new(WhenOpenedResult::Possible));
    }

    /// What a look at a folder says of it.
    pub(super) fn when_opened(&self) -> Option<WhenOpened> {
        self.when_opened.clone()
    }

    pub(super) fn here(&self, files: &Files) -> Result<FilesHere, DaemonError> {
        Ok(FilesHere {
            when_opened: self.offered()?.clone(),
            ..files.here.clone()
        })
    }

    pub(super) fn change(
        &self,
        known: &mut Files,
        to: FilesMode,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        self.offered()?;
        if let Some(answer) = &self.not_changed {
            return Ok(answer.clone());
        }
        match (known.here.files, to) {
            // It takes its time, which a line of text ends.
            (FilesMode::WhenOpened, FilesMode::Everything) => {
                known.here.changing_to = Some(to);
                known.here.left_bytes = known.here.online_bytes;
            }
            _ => known.become_kept(to),
        }
        Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok))
    }

    /// The answer in place of taking `count` files, when there is one.
    pub(super) fn refusal(&self, count: usize) -> Option<FilesAnswer> {
        let (result, reason) = self.not_taken?;
        Some(FilesAnswer {
            bytes: Some(50 * GIB),
            free_bytes: Some(40 * GIB),
            refused: reason
                .map(|reason| RefusedPath {
                    index: 0,
                    reason,
                    covered_by: (reason == PathRefusal::CoveredBy).then(|| "Work".to_owned()),
                })
                .into_iter()
                .collect(),
            refused_count: reason.map_or(0, |_| u64::try_from(count).unwrap_or(u64::MAX)),
            ..FilesAnswer::new(result)
        })
    }

    /// Has `wish` wait under `id`.
    pub(super) fn wait(
        &mut self,
        to: OwnedUniqueName,
        id: String,
        account: String,
        wish: FilesWish,
    ) -> FilesAnswer {
        let bytes = matches!(wish, FilesWish::Free).then_some(self.frees.freed_bytes);
        self.waiting.push(WaitingFiles {
            to,
            id: id.clone(),
            account,
            wish,
        });
        FilesAnswer {
            change: Some(id),
            bytes,
            ..FilesAnswer::new(FilesResult::Waiting)
        }
    }

    pub(super) fn waits(&self, id: &str) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == id)
    }

    /// Ends the wish with this id, or the oldest one; what of the account's files it is about.
    pub(super) fn end(
        &mut self,
        id: Option<&str>,
        result: ChangeResult,
    ) -> Option<(WaitingFiles, Vec<String>)> {
        let place = self
            .waiting
            .iter()
            .position(|waiting| id.is_none_or(|id| waiting.id == id))?;
        let waiting = self.waiting.remove(place);
        let mut stopped = Vec::new();
        match &waiting.wish {
            FilesWish::Stop(paths) if result == ChangeResult::Applied => {
                stopped.clone_from(paths);
            }
            FilesWish::Stop(_) => {}
            FilesWish::Free => {
                let end = match result {
                    ChangeResult::Applied => self.frees.clone(),
                    ChangeResult::Cancelled => FreedUp::new(FreedUpResult::Cancelled),
                    _ => FreedUp::new(FreedUpResult::Failed),
                };
                self.ended.insert(waiting.id.clone(), end);
            }
        }
        Some((waiting, stopped))
    }

    pub(super) fn freed(&self, id: &str) -> Result<FreedUp, DaemonError> {
        self.offered()?;
        if self.waits(id) {
            return Ok(FreedUp::new(FreedUpResult::Waiting));
        }
        let end = self.ended.get(id).ok_or_else(|| {
            DaemonError::UnknownChange("nothing was freed under this id".to_owned())
        })?;
        Ok(if self.under_way {
            FreedUp::new(FreedUpResult::UnderWay)
        } else {
            end.clone()
        })
    }

    /// Does what a line about all accounts says; `None` when it is not about files.
    pub(super) fn command(&mut self, words: &[&str]) -> Option<Result<(), String>> {
        Some(match words {
            ["files", what, programs @ ..] => self.can(what, programs),
            ["changes-files", how, programs @ ..] => self.answers_change(how, programs),
            ["takes-files", how] => self.answers_files(how),
            ["frees", mebibytes, stayed, result @ ..] => {
                self.will_free(mebibytes, stayed, result.first().copied())
            }
            ["freeing", how @ ("goes-on" | "is-over")] => {
                self.under_way = *how == "goes-on";
                Ok(())
            }
            _ => return None,
        })
    }

    fn can(&mut self, what: &str, programs: &[&str]) -> Result<(), String> {
        self.when_opened = match what {
            "unsupported" => None,
            // As on a Mac, where the system chooses the folder.
            "by_system" => Some(WhenOpened {
                folder_by_system: Some(true),
                ..WhenOpened::new(WhenOpenedResult::Possible)
            }),
            what => {
                let result: WhenOpenedResult = super::named(what)?;
                Some(WhenOpened {
                    command: (result == WhenOpenedResult::NoFuse)
                        .then(|| "sudo dnf install fuse3".to_owned()),
                    programs: (!programs.is_empty())
                        .then(|| programs.iter().map(|name| (*name).to_owned()).collect()),
                    file_system: matches!(
                        result,
                        WhenOpenedResult::FileSystem | WhenOpenedResult::NotNtfs
                    )
                    .then(|| "exfat".to_owned()),
                    details: (result == WhenOpenedResult::NoFuse)
                        .then(|| "No such file or directory: /dev/fuse".to_owned()),
                    ..WhenOpened::new(result)
                })
            }
        };
        Ok(())
    }

    fn answers_change(&mut self, how: &str, programs: &[&str]) -> Result<(), String> {
        let result = match how {
            "well" => {
                self.not_changed = None;
                return Ok(());
            }
            "in_use" => ChangeFilesResult::InUse,
            "not_possible" => ChangeFilesResult::NotPossible,
            "no_space" => ChangeFilesResult::NoSpace,
            "place_refused" => ChangeFilesResult::PlaceRefused,
            "uploads_waiting" => ChangeFilesResult::UploadsWaiting,
            "failed" => ChangeFilesResult::Failed,
            _ => return Err(format!("no such end: {how}")),
        };
        self.not_changed = Some(ChangeFilesAnswer {
            programs: (!programs.is_empty())
                .then(|| programs.iter().map(|name| (*name).to_owned()).collect()),
            when_opened: (result == ChangeFilesResult::NotPossible)
                .then(|| self.when_opened.clone())
                .flatten(),
            needed_bytes: Some(50 * GIB),
            free_bytes: Some(40 * GIB),
            uploads_waiting: Some(3),
            place: (result == ChangeFilesResult::PlaceRefused)
                .then(|| place(Some("/srv/example/Taken"))),
            details: (result == ChangeFilesResult::Failed).then(|| "made up for a test".to_owned()),
            ..ChangeFilesAnswer::new(result)
        });
        Ok(())
    }

    fn answers_files(&mut self, how: &str) -> Result<(), String> {
        self.not_taken = match how {
            "well" => None,
            "no_space" => Some((FilesResult::NoSpace, None)),
            "everything_here" => Some((FilesResult::EverythingHere, None)),
            reason => Some((FilesResult::Refused, Some(super::named(reason)?))),
        };
        Ok(())
    }

    fn will_free(
        &mut self,
        mebibytes: &str,
        stayed: &str,
        result: Option<&str>,
    ) -> Result<(), String> {
        let stayed = super::number(stayed)?;
        self.frees = FreedUp {
            freed_bytes: super::number(mebibytes)? * MIB,
            stayed,
            files: (0..stayed.min(500))
                .map(|number| StayedFile {
                    path: format!("Documents/Letter {number}.txt"),
                    reason: if number == 0 {
                        StayedReason::Open
                    } else {
                        StayedReason::NotUploaded
                    },
                })
                .collect(),
            ..FreedUp::new(match result {
                None => FreedUpResult::Done,
                Some("unreachable") => FreedUpResult::Unreachable,
                Some("failed") => FreedUpResult::Failed,
                Some(other) => return Err(format!("no such end: {other}")),
            })
        };
        Ok(())
    }
}

/// Where the files would go: a folder "OneDrive" in `within`, or in the home folder.
pub(super) fn place(within: Option<&str>) -> FolderCheck {
    FolderCheck {
        path: Some(format!("{}/OneDrive", within.unwrap_or("/srv/example"))),
        ..FolderCheck::new(FolderCheckResult::New)
    }
}

/// The paths of a call as they are on the drive, without the slash before them; `folder` is that of the account.
pub(super) fn on_drive(are: PathsAre, paths: &[Vec<u8>], folder: Option<&str>) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            let path = String::from_utf8_lossy(path);
            let path = match (are, folder) {
                (PathsAre::Local, Some(folder)) => path.strip_prefix(folder).unwrap_or(&path),
                _ => &path,
            };
            path.trim_start_matches('/').to_owned()
        })
        .collect()
}

/// `known` keeps these from now on.
pub(super) fn keep(known: &mut Files, paths: Vec<String>) {
    for path in paths {
        known.keep(path);
    }
}

/// These are no longer always kept.
pub(super) fn stop_keeping(known: &mut Files, paths: &[String]) {
    known.kept.retain(|kept| !paths.contains(&kept.path));
}

/// Paths for the list of calls, one after the other, escaped.
pub(super) fn shown(paths: &[Vec<u8>]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.escape_ascii().to_string())
        .collect();
    paths.join(" ")
}
