//! The folders of the made-up drive, which of them sync, and a choice that waits for its Undo: what
//! `fake_accounts.rs` answers about them. There is one drive for all the accounts.

use std::collections::HashMap;

use asya_drive_ipc::{
    DaemonError,
    types::{
        ChangeResult, FolderContents, FolderFiles, FolderTreeStatus, FolderTreeSummary,
        NameTrouble, OtherKind, RemoteFolderPage, RemoteOther, RemoteOtherPage, RemoteSubfolder,
        SelectionPreview, SelectionResult, Space, TreeProblem,
    },
};
use zbus::names::OwnedUniqueName;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// The id of the top level.
const ROOT: &str = "root";

#[derive(Debug, Clone)]
struct Folder {
    id: String,
    name: String,
    /// [`ROOT`] for the top level.
    parent: String,
    /// The files directly in it, and their bytes.
    files: u64,
    bytes: u64,
    leaving: bool,
}

/// A choice that waits.
#[derive(Debug)]
pub(super) struct Waiting {
    pub(super) to: OwnedUniqueName,
    pub(super) id: String,
    pub(super) account: String,
    excluded: Vec<String>,
}

/// The drive.
#[derive(Debug)]
pub(super) struct FakeTree {
    folders: Vec<Folder>,
    others: Vec<(String, RemoteOther)>,
    /// What is left out, the topmost folders only.
    excluded: Vec<String>,
    revision: u64,
    /// What `FolderTreeStatus` tells beside that.
    status: FolderTreeStatus,
    /// The sizes are known.
    sized: bool,
    free: u64,
    two_way: bool,
    unuploaded: Option<Vec<FolderFiles>>,
    local_only: Option<Vec<FolderFiles>>,
    present: Option<u64>,
    /// What `ApplySelection` answers in place of taking the choice.
    refuses: Option<SelectionResult>,
    waiting: Vec<Waiting>,
    changes: u32,
}

impl FakeTree {
    /// A drive with a few folders.
    pub(super) fn new() -> Self {
        let mut tree = Self {
            folders: Vec::new(),
            others: Vec::new(),
            excluded: Vec::new(),
            revision: 1,
            status: FolderTreeStatus {
                up_to_date: true,
                ..FolderTreeStatus::default()
            },
            sized: true,
            free: 100 * GIB,
            two_way: true,
            unuploaded: Some(Vec::new()),
            local_only: Some(Vec::new()),
            present: None,
            refuses: None,
            waiting: Vec::new(),
            changes: 0,
        };
        for (parent, id, name, size) in [
            (ROOT, "documents", "Documents", 300 * MIB),
            ("documents", "letters", "Letters", 200 * MIB),
            ("documents", "taxes", "Taxes", 100 * MIB),
            (ROOT, "photos", "Photos", 4 * GIB),
            ("photos", "summer", "Summer", 10 * GIB),
            ("photos", "winter", "Winter", 5 * GIB),
            ("winter", "alps", "Alps", GIB),
            (ROOT, "work", "Work", GIB),
        ] {
            tree.add(parent, id, name, size);
        }
        tree
    }

    fn add(&mut self, parent: &str, id: &str, name: &str, bytes: u64) {
        self.folders.push(Folder {
            id: id.to_owned(),
            name: name.to_owned(),
            parent: parent.to_owned(),
            files: 10,
            bytes,
            leaving: false,
        });
    }

    fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    fn known(&self, id: &str) -> Result<&Folder, DaemonError> {
        self.folder(id)
            .ok_or_else(|| DaemonError::UnknownFolder("no folder has this id".to_owned()))
    }

    /// The folder and those it is in, itself first.
    fn upwards(&self, id: &str) -> Vec<&Folder> {
        let mut found = Vec::new();
        let mut next = self.folder(id);
        while let Some(folder) = next {
            found.push(folder);
            next = self.folder(&folder.parent);
        }
        found
    }

    /// The folders above it, from the top down, without the drive's own.
    pub(super) fn above(&self, id: &str) -> Vec<String> {
        let mut above: Vec<String> = self
            .upwards(id)
            .into_iter()
            .skip(1)
            .map(|folder| folder.id.clone())
            .collect();
        above.reverse();
        above
    }

    /// The folder is one of `these`, or in one of them.
    fn is_in(&self, id: &str, these: &[String]) -> bool {
        self.upwards(id)
            .iter()
            .any(|folder| these.contains(&folder.id))
    }

    /// Everything in the folder at any depth, without itself.
    fn contents(&self, id: &str) -> Option<FolderContents> {
        self.sized
            .then(|| self.all_contents().remove(id).unwrap_or_default())
    }

    /// What `contents` gives of every folder, in one go: a page of a folder with thousands in it
    /// asks for hundreds.
    fn all_contents(&self) -> HashMap<&str, FolderContents> {
        let known: HashMap<&str, &Folder> = self
            .folders
            .iter()
            .map(|folder| (folder.id.as_str(), folder))
            .collect();
        let mut all: HashMap<&str, FolderContents> = HashMap::new();
        let mut take_in = |id, folder: &Folder| {
            let sum = all.entry(id).or_default();
            sum.folders += u64::from(folder.id != id);
            sum.files += folder.files;
            sum.bytes += folder.bytes;
        };
        for folder in &self.folders {
            let mut at = Some(folder);
            while let Some(above) = at {
                take_in(above.id.as_str(), folder);
                at = known.get(above.parent.as_str()).copied();
                if at.is_none() && above.id != ROOT {
                    take_in(ROOT, folder);
                }
            }
        }
        all
    }

    pub(super) fn status(&self, listed: bool) -> FolderTreeStatus {
        FolderTreeStatus {
            complete: listed,
            revision: self.revision,
            ..self.status.clone()
        }
    }

    pub(super) fn summary(&self, listed: bool) -> FolderTreeSummary {
        if !listed {
            return FolderTreeSummary::default();
        }
        let count = |folders: usize| u64::try_from(folders).unwrap_or(u64::MAX);
        let kept = self
            .folders
            .iter()
            .filter(|folder| !self.is_in(&folder.id, &self.excluded))
            .count();
        FolderTreeSummary {
            folders: Some(count(self.folders.len())),
            kept_folders: Some(count(kept)),
            revision: Some(self.revision),
            ..FolderTreeSummary::default()
        }
    }

    pub(super) fn list(
        &self,
        folder: Option<&str>,
        after: Option<&(String, String)>,
        limit: u32,
        listed: bool,
    ) -> Result<RemoteFolderPage, DaemonError> {
        let id = folder.unwrap_or(ROOT);
        if folder.is_some() {
            self.known(id)?;
        }
        let mut below: Vec<&Folder> = self
            .folders
            .iter()
            .filter(|folder| folder.parent == id)
            .filter(|folder| {
                after.is_none_or(|after| (&folder.name, &folder.id) > (&after.0, &after.1))
            })
            .collect();
        below.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = below.len() > limit;
        below.truncate(limit);
        let all = if self.sized && listed {
            Some(self.all_contents())
        } else {
            None
        };
        let sized = |id: &str| {
            all.as_ref()
                .map(|all| all.get(id).copied().unwrap_or_default())
        };
        Ok(RemoteFolderPage {
            id: id.to_owned(),
            path: self
                .upwards(id)
                .iter()
                .rev()
                .map(|folder| folder.name.clone())
                .collect(),
            excluded: self.is_in(id, &self.excluded),
            files: 3,
            file_bytes: 12 * MIB,
            contents: sized(id),
            subfolders: below
                .into_iter()
                .map(|folder| {
                    let excluded = self.is_in(&folder.id, &self.excluded);
                    RemoteSubfolder {
                        id: folder.id.clone(),
                        name: folder.name.clone(),
                        has_subfolders: self.folders.iter().any(|below| below.parent == folder.id)
                            || self.others.iter().any(|(parent, _)| *parent == folder.id),
                        excluded,
                        partly: !excluded
                            && self.excluded.iter().any(|out| {
                                self.upwards(out).iter().any(|above| above.id == folder.id)
                            }),
                        leaving: folder.leaving,
                        contents: sized(&folder.id),
                    }
                })
                .collect(),
            more,
        })
    }

    pub(super) fn list_others(
        &self,
        folder: Option<&str>,
        after: Option<&(String, String)>,
        limit: u32,
    ) -> RemoteOtherPage {
        let id = folder.unwrap_or(ROOT);
        let mut others: Vec<RemoteOther> = self
            .others
            .iter()
            .filter(|(parent, _)| parent == id)
            .map(|(_, other)| other.clone())
            .filter(|other| {
                after.is_none_or(|after| (&other.name, &other.id) > (&after.0, &after.1))
            })
            .collect();
        others.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = others.len() > limit;
        others.truncate(limit);
        RemoteOtherPage { others, more }
    }

    pub(super) fn selection(&self) -> Vec<String> {
        self.excluded.clone()
    }

    /// The choice as the daemon stores it: without what is in one of `include`, the topmost only.
    fn chosen(&self, excluded: &[String], include: &[String]) -> Result<Vec<String>, DaemonError> {
        for id in excluded.iter().chain(include) {
            self.known(id)?;
        }
        let mut chosen: Vec<String> = excluded
            .iter()
            .filter(|id| !self.is_in(id, include))
            .filter(|id| {
                !self
                    .upwards(id)
                    .iter()
                    .skip(1)
                    .any(|above| excluded.contains(&above.id))
            })
            .cloned()
            .collect();
        chosen.sort_unstable();
        chosen.dedup();
        Ok(chosen)
    }

    pub(super) fn preview(
        &self,
        excluded: &[String],
        include: &[String],
        setup: bool,
        listed: bool,
    ) -> Result<SelectionPreview, DaemonError> {
        let chosen = self.chosen(excluded, include)?;
        let bytes = |folders: &mut dyn Iterator<Item = &Folder>| -> u64 {
            folders.map(|folder| folder.bytes).sum()
        };
        let comes = bytes(&mut self.folders.iter().filter(|folder| {
            !self.is_in(&folder.id, &chosen) && (setup || self.is_in(&folder.id, &self.excluded))
        }));
        let goes: Vec<&String> = chosen
            .iter()
            .filter(|id| !setup && !self.is_in(id, &self.excluded))
            .collect();
        let download = (listed && self.sized).then_some(comes);
        Ok(SelectionPreview {
            id: "0".repeat(32),
            download_bytes: download,
            remove_folders: u64::try_from(goes.len()).unwrap_or(u64::MAX),
            remove_bytes: bytes(&mut self.folders.iter().filter(|folder| {
                !setup && self.is_in(&folder.id, &chosen) && !self.is_in(&folder.id, &self.excluded)
            })),
            unuploaded: self.unuploaded.clone(),
            local_only: self.local_only.clone(),
            two_way: self.two_way && !setup,
            free_bytes: Some(self.free),
            disk_bytes: Some(500 * GIB),
            space: download.map(|comes| {
                if comes > self.free {
                    Space::TooSmall
                } else if self.free - comes < 50 * GIB {
                    Space::Tight
                } else {
                    Space::Fits
                }
            }),
            present_unchecked: self.present.filter(|_| setup),
        })
    }

    /// Takes the choice: at once without `grace`, else it waits. The answer, and the id of a change
    /// that waits.
    pub(super) fn apply(
        &mut self,
        to: OwnedUniqueName,
        account: String,
        (excluded, include): (&[String], &[String]),
        grace: u32,
    ) -> Result<(SelectionResult, Option<String>), DaemonError> {
        let chosen = self.chosen(excluded, include)?;
        if let Some(result) = self.refuses {
            return Ok((result, None));
        }
        self.waiting.retain(|waiting| waiting.account != account);
        if grace == 0 {
            self.store(chosen);
            return Ok((SelectionResult::Applied, None));
        }
        self.changes += 1;
        let id = format!("{:032x}", self.changes);
        self.waiting.push(Waiting {
            to,
            id: id.clone(),
            account,
            excluded: chosen,
        });
        Ok((SelectionResult::Waiting, Some(id)))
    }

    /// `excluded` holds from now on.
    pub(super) fn store(&mut self, excluded: Vec<String>) {
        self.excluded = excluded;
        self.revision += 1;
    }

    pub(super) fn waits(&self, id: &str) -> bool {
        self.waiting.iter().any(|waiting| waiting.id == id)
    }

    /// Ends the change with this id, or the oldest one.
    pub(super) fn end(&mut self, id: Option<&str>, result: ChangeResult) -> Option<Waiting> {
        let place = match id {
            Some(id) => self.waiting.iter().position(|waiting| waiting.id == id)?,
            None => 0,
        };
        if place >= self.waiting.len() {
            return None;
        }
        let waiting = self.waiting.remove(place);
        if result == ChangeResult::Applied {
            self.store(waiting.excluded.clone());
        }
        Some(waiting)
    }

    /// Does what the words after `tree` say; the lines are in `FakeAccounts::command`.
    #[allow(clippy::too_many_lines, reason = "one arm for each command")]
    pub(super) fn command(&mut self, words: &[&str]) -> Result<(), String> {
        let spaces = |name: &str| name.replace('_', " ");
        match words {
            ["empty"] => {
                self.folders.clear();
                self.others.clear();
            }
            ["folder", parent, id, name, rest @ ..] => {
                let bytes = match rest {
                    [] => 0,
                    [mebibytes] => super::number(mebibytes)? * MIB,
                    _ => return Err(format!("no such folder: {words:?}")),
                };
                self.add(parent, id, &spaces(name), bytes);
            }
            ["many", parent, count] => {
                for number in 0..super::number(count)? {
                    self.add(
                        parent,
                        &format!("{parent}-{number:05}"),
                        &format!("Folder {number:05}"),
                        MIB,
                    );
                }
            }
            ["deep", id, levels] => {
                let mut parent = (*id).to_owned();
                for level in 1..=super::number(levels)? {
                    let id = format!("{id}-level-{level}");
                    self.add(&parent, &id, &format!("Level {level}"), MIB);
                    parent = id;
                }
            }
            ["other", parent, id, kind, name, trouble @ ..] => {
                let other = RemoteOther {
                    id: (*id).to_owned(),
                    name: spaces(name),
                    kind: match *kind {
                        "shared" => OtherKind::SharedFolder,
                        "notebook" => OtherKind::Notebook,
                        "shortcut" => OtherKind::Shortcut,
                        "name" => OtherKind::Name,
                        "same-name" => OtherKind::SameName,
                        "hidden" => OtherKind::HiddenContents,
                        "deep" => OtherKind::TooDeep,
                        "unknown" => OtherKind::Unknown,
                        _ => return Err(format!("no such kind: {kind}")),
                    },
                    name_problem: match trouble {
                        [] => None,
                        ["slash"] => Some(NameTrouble::Slash),
                        ["long"] => Some(NameTrouble::TooLong),
                        _ => Some(NameTrouble::Other),
                    },
                };
                self.others.push(((*parent).to_owned(), other));
            }
            ["rename", id, name] => {
                let folder = self.folders.iter_mut().find(|folder| folder.id == *id);
                folder.ok_or("no such folder")?.name = spaces(name);
            }
            ["gone", id] => {
                let gone: Vec<String> = self
                    .folders
                    .iter()
                    .filter(|folder| self.upwards(&folder.id).iter().any(|above| above.id == *id))
                    .map(|folder| folder.id.clone())
                    .collect();
                self.folders.retain(|folder| !gone.contains(&folder.id));
                self.excluded.retain(|out| !gone.contains(out));
            }
            ["leaves", id] => {
                let folder = self.folders.iter_mut().find(|folder| folder.id == *id);
                folder.ok_or("no such folder")?.leaving = true;
            }
            ["sizes", how @ ("known" | "unknown")] => self.sized = *how == "known",
            // Nothing is another; only the signal comes.
            ["same"] => return Ok(()),
            ["selected", excluded @ ..] => {
                self.excluded = excluded.iter().map(|id| (*id).to_owned()).collect();
            }
            ["well"] => {
                self.status = FolderTreeStatus {
                    up_to_date: true,
                    ..FolderTreeStatus::default()
                };
            }
            ["reading"] => {
                self.status = FolderTreeStatus {
                    reading: true,
                    ..FolderTreeStatus::default()
                };
            }
            ["problem", problem, seconds @ ..] => {
                let retry_at = match seconds {
                    [seconds] => i64::try_from(super::number(seconds)?).ok(),
                    _ => None,
                };
                self.status = FolderTreeStatus {
                    problem: Some(match *problem {
                        "offline" => TreeProblem::Offline,
                        "database" => TreeProblem::Database,
                        "database_newer" => TreeProblem::DatabaseNewer,
                        other => super::named(other)?,
                    }),
                    checked_at: Some(super::now() - 3600),
                    retry_at: retry_at.map(|seconds| super::now() + seconds),
                    ..FolderTreeStatus::default()
                };
            }
            _ => return Err(format!("no such command for the tree: {words:?}")),
        }
        self.revision += 1;
        Ok(())
    }

    /// Does what the words after `preview` say.
    pub(super) fn previews(&mut self, words: &[&str]) -> Result<(), String> {
        let files = |rest: &[&str]| -> Result<Option<Vec<FolderFiles>>, String> {
            if rest == ["unknown"] {
                return Ok(None);
            }
            rest.chunks(2)
                .map(|pair| match pair {
                    [folder, count] => Ok(FolderFiles {
                        folder: folder.replace('_', " "),
                        count: super::number(count)?,
                    }),
                    _ => Err(format!("a folder without its files: {pair:?}")),
                })
                .collect::<Result<Vec<_>, String>>()
                .map(Some)
        };
        match words {
            ["free", gibibytes] => self.free = super::number(gibibytes)? * GIB,
            ["unuploaded", rest @ ..] => self.unuploaded = files(rest)?,
            ["local", rest @ ..] => self.local_only = files(rest)?,
            ["two-way", how @ ("yes" | "no")] => self.two_way = *how == "yes",
            ["present", count] => self.present = Some(super::number(count)?),
            _ => return Err(format!("no such preview: {words:?}")),
        }
        Ok(())
    }

    /// What `ApplySelection` answers from now on; `None` when it takes the choice again.
    pub(super) const fn refuse(&mut self, result: Option<SelectionResult>) {
        self.refuses = result;
    }
}
