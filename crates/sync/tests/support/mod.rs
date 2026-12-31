//! Plans from trees written as text, and plans as text.
//!
//! A tree is entries joined with ` | `: `<number> <path>` with `/` at the end for a folder or
//! `=<content>` for a file, then flags (` !deleted`). An entry's number is its remote id, and
//! here its inode, so the same number on both sides and in the base is the same item. Content is
//! its own hash.
//!
//! A file with ` !online` is online only, in the version its content names or `!online:<content>` does, and
//! marked as the item of its number or of `!of:<number>`. It is an empty file, or with ` !full` one that
//! shows its size. ` !bare` is such an empty file that has lost its mark. A version with a colon names what
//! tells it itself (`!online:ctag:7`). With ` !no-base-hash` the base has no hash from the drive.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
};

use asya_drive_sync::{
    Action, Base, BaseItem, Binding, Existence, Hash, Identity, Interim, Kind, Limits, LocalFacts,
    LocalHash, LocalItem, LocalKind, LocalRef, LocalTree, Mode, NameRules, OnDemand, OnlineMark,
    Options, Plan, Question, RemoteFolder, RemoteId, RemoteItem, RemoteKind, RemoteRef, RemoteTree,
    Side, Timestamp, Version, plan,
};

/// The files every tree has besides the ones of the case, so that one deletion is no mass
/// deletion.
const OTHERS: u32 = 20;

/// Rules like `OneDrive`'s and Linux's, as far as the cases need them.
#[derive(Debug, Default)]
pub(crate) struct Rules {
    /// As on Google Drive: names repeat, and capitals make another name.
    pub(crate) repeat: bool,
    /// As on Windows and macOS: the disk takes names for one that differ only in capitals.
    pub(crate) folds: bool,
}

impl NameRules for Rules {
    fn fits_there(&self, name: &[u8], folder: bool, at_top: bool) -> bool {
        std::str::from_utf8(name).is_ok_and(|name| {
            let ends_badly = folder && name.ends_with('.');
            let is_forms = at_top && name.eq_ignore_ascii_case("forms");
            !(name.contains([':', '?']) || ends_badly || is_forms)
        })
    }

    fn fits_here(&self, name: &str, at_top: bool) -> bool {
        name.len() <= 255 && !(at_top && name == "lost+found")
    }

    fn clash_key(&self, name: &str) -> String {
        if self.repeat && !self.folds {
            name.to_owned()
        } else {
            name.to_uppercase()
        }
    }

    fn here_key(&self, name: &str) -> Option<String> {
        self.folds.then(|| name.to_uppercase())
    }

    fn names_repeat(&self) -> bool {
        self.repeat
    }

    fn fits_link(&self, name: &[u8]) -> bool {
        name.ends_with(b".html")
    }
}

pub(crate) struct Entry {
    pub(crate) number: String,
    pub(crate) path: String,
    /// `None` for a folder.
    pub(crate) content: Option<String>,
    pub(crate) flags: Vec<String>,
}

impl Entry {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|other| other == flag)
    }

    fn value(&self, flag: &str) -> Option<&str> {
        self.flags
            .iter()
            .find_map(|other| other.strip_prefix(flag)?.strip_prefix(':'))
    }

    fn split(&self) -> (&str, &str) {
        self.path.rsplit_once('/').unwrap_or(("", &self.path))
    }

    /// The version of what is online only.
    fn online(&self) -> Option<Version> {
        let content = self.content.as_deref()?;
        let of = |content: &str| {
            if content.contains(':') {
                Version::new(content)
            } else {
                Version::new(&format!("hash:{content}"))
            }
        };
        self.value("online")
            .or_else(|| self.has("online").then_some(content))
            .map(of)
    }

    fn inode(&self) -> u64 {
        self.value("inode").unwrap_or(&self.number).parse().unwrap()
    }
}

pub(crate) fn entries(text: &str) -> Vec<Entry> {
    text.split(" | ")
        .filter(|entry| !entry.trim().is_empty())
        .map(|entry| {
            let mut parts = entry.trim().split(" !");
            let item = parts.next().unwrap();
            let (number, path) = item.split_once(' ').unwrap();
            let (path, content) = path.strip_suffix('/').map_or_else(
                || {
                    let (path, content) = path.split_once('=').unwrap();
                    (path, Some(content.to_owned()))
                },
                |path| (path, None),
            );
            Entry {
                number: number.to_owned(),
                path: path.to_owned(),
                content,
                flags: parts.map(str::to_owned).collect(),
            }
        })
        .collect()
}

fn others() -> impl Iterator<Item = Entry> {
    (0..OTHERS).map(|other| Entry {
        number: format!("{}", 9000 + other),
        path: format!("other{other}"),
        content: Some("same".to_owned()),
        flags: Vec::new(),
    })
}

fn identity(entry: &Entry) -> Identity {
    Identity {
        fs_id: if entry.has("other-disk") { 2 } else { 1 },
        inode: entry.inode(),
        birth: (!entry.has("no-birth")).then_some(Timestamp { sec: 1, nsec: 0 }),
    }
}

fn facts(entry: &Entry) -> LocalFacts {
    let is_empty = (entry.online().is_some() || entry.has("bare")) && !entry.has("full");
    let text = entry.content.as_deref().filter(|_| !is_empty);
    let text = text.unwrap_or_default();
    LocalFacts {
        identity: identity(entry),
        size: text.len() as u64,
        // A changed content always has another time.
        mtime: Timestamp {
            sec: text.bytes().map(i64::from).sum::<i64>() + i64::from(entry.has("touched")),
            nsec: 0,
        },
    }
}

fn root(number: u64) -> Identity {
    Identity {
        fs_id: 1,
        inode: number,
        birth: Some(Timestamp { sec: 1, nsec: 0 }),
    }
}

/// Folder paths to ids; the first of a path that is there counts.
fn folders(entries: &[Entry], top: &str) -> HashMap<String, String> {
    let mut found = HashMap::from([(String::new(), top.to_owned())]);
    for entry in entries {
        let gone = ["deleted", "notfound", "unlisted"]
            .iter()
            .any(|flag| entry.has(flag));
        if entry.content.is_none() && !gone {
            found.insert(entry.path.clone(), entry.number.clone());
        }
    }
    for entry in entries {
        if entry.content.is_none() {
            found
                .entry(entry.path.clone())
                .or_insert_with(|| entry.number.clone());
        }
    }
    found
}

pub(crate) fn base(text: &str, binding: Binding) -> Base {
    let mut all = entries(text);
    all.extend(others());
    let folders = folders(&all, "root");
    let items = all
        .iter()
        .map(|entry| {
            let (folder, name) = entry.split();
            let hash = entry.content.as_deref().map(Hash::new);
            let served = entry.value("served");
            let mut local = facts(entry);
            if let Some(served) = served {
                local.size = served.len() as u64;
                local.mtime.sec = served.bytes().map(i64::from).sum();
            }
            // An update had begun: what it wrote into the base before it acted.
            let begun = entry.has("begun");
            if begun {
                local.mtime = Timestamp::NEVER;
            }
            BaseItem {
                id: RemoteId::new(&entry.number),
                parent: RemoteId::new(&folders[folder]),
                name: name.to_owned(),
                kind: if hash.is_some() {
                    Kind::File
                } else {
                    Kind::Folder
                },
                size: entry.content.as_ref().map(|text| text.len() as u64),
                etag: None,
                ctag: None,
                local,
                local_hash: served
                    .map(Hash::new)
                    .or_else(|| hash.clone())
                    .filter(|_| !begun && entry.online().is_none()),
                online: entry.online(),
                altered: entry.has("altered"),
                hash: hash.filter(|_| !entry.has("no-base-hash")),
                interim: entry
                    .value("interim-here")
                    .map(|name| (Side::Local, name))
                    .or_else(|| {
                        entry
                            .value("interim-there")
                            .map(|name| (Side::Remote, name))
                    })
                    .map(|(side, name)| Interim {
                        side,
                        name: name.to_owned(),
                        identity: (side == Side::Local).then(|| Identity {
                            inode: entry
                                .value("interim-inode")
                                .map_or(entry.inode(), |inode| inode.parse().unwrap()),
                            ..identity(entry)
                        }),
                    }),
                removing: if entry.has("removing-here") {
                    Some(Side::Local)
                } else {
                    entry.has("removing-there").then_some(Side::Remote)
                },
            }
        })
        .collect();
    Base::new(binding, items).unwrap()
}

pub(crate) fn remote(text: &str, top: &str, with_others: bool) -> RemoteTree {
    remote_of(text, top, with_others, &Rules::default())
}

/// The same for the names of `rules`.
pub(crate) fn remote_of(text: &str, top: &str, with_others: bool, rules: &Rules) -> RemoteTree {
    let mut all = entries(text);
    if with_others {
        all.extend(others());
    }
    let folders = folders(&all, top);
    let items = all
        .iter()
        .map(|entry| {
            let (folder, name) = entry.split();
            RemoteItem {
                id: RemoteId::new(&entry.number),
                parent: folders.get(folder).map(|folder| RemoteId::new(folder)),
                name: name.to_owned(),
                kind: if entry.has("other") {
                    RemoteKind::Other
                } else if entry.content.is_some() {
                    RemoteKind::File
                } else {
                    RemoteKind::Folder
                },
                size: entry.content.as_ref().map(|text| text.len() as u64),
                hash: entry
                    .content
                    .as_deref()
                    .filter(|_| !entry.has("no-hash"))
                    .map(Hash::new),
                etag: None,
                ctag: None,
                existence: match &entry.flags {
                    flags if flags.iter().any(|flag| flag == "deleted") => Existence::Deleted,
                    flags if flags.iter().any(|flag| flag == "notfound") => Existence::NotFound,
                    flags if flags.iter().any(|flag| flag == "unlisted") => Existence::Unlisted,
                    flags if flags.iter().any(|flag| flag == "waiting") => Existence::Waiting,
                    flags if flags.iter().any(|flag| flag == "lost") => Existence::Lost,
                    _ => Existence::Present,
                },
                excluded: entry.has("excluded"),
                skipped: entry.has("skipped"),
                link: entry.has("doc"),
                pinned: entry.has("pinned"),
            }
        })
        .collect();
    RemoteTree::new(&RemoteId::new(top), items, rules).unwrap()
}

/// The entries the drive will not take as they are.
fn refused(text: &str) -> HashSet<LocalRef> {
    let mut all = entries(text);
    all.extend(others());
    all.sort_by(|a, b| a.path.cmp(&b.path));
    let mut scan = LocalTree::scan(root(1));
    let mut found = HashSet::new();
    // The same entries in the same order have the same numbers in every tree.
    for entry in all.iter().filter(|entry| entry.path != ".") {
        let item = LocalItem {
            name: b"entry".to_vec().into(),
            kind: LocalKind::Folder,
            facts: facts(entry),
            hash: LocalHash::Unknown,
            skipped: false,
            page: None,
            online: None,
        };
        let added = scan.add(LocalRef::ROOT, item).unwrap();
        if entry.has("refused") {
            found.insert(added);
        }
    }
    found
}

pub(crate) fn local(text: &str, top: u64, with_others: bool) -> (LocalTree, Vec<String>) {
    if text == "missing" {
        return (LocalTree::missing(), vec![String::new()]);
    }
    let mut all = entries(text);
    if with_others {
        all.extend(others());
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    let mut scan = LocalTree::scan(root(top));
    let mut folders = HashMap::from([(String::new(), LocalRef::ROOT)]);
    let mut paths = vec![String::new()];
    for entry in &all {
        if entry.path == "." {
            scan.incomplete(LocalRef::ROOT);
            continue;
        }
        let (folder, name) = entry.split();
        let kind = if entry.has("link") {
            LocalKind::Link
        } else if entry.has("special") {
            LocalKind::Special
        } else if entry.has("not-entered") {
            LocalKind::NotEntered
        } else if entry.content.is_some() {
            LocalKind::File
        } else {
            LocalKind::Folder
        };
        let added = scan
            .add(
                folders[folder],
                LocalItem {
                    name: name
                        .replace("\\xff", "\u{0}")
                        .bytes()
                        .map(|byte| if byte == 0 { 0xff } else { byte })
                        .collect(),
                    kind,
                    facts: facts(entry),
                    hash: match &entry.content {
                        _ if entry.has("unhashed") || entry.has("bare") => LocalHash::Unknown,
                        _ if entry.online().is_some() => LocalHash::Unknown,
                        _ if entry.value("reads").is_some() => {
                            LocalHash::Known(Hash::new(entry.value("reads").unwrap()))
                        }
                        _ if entry.has("unreadable") => LocalHash::Unreadable,
                        _ if entry.has("open") => LocalHash::Open,
                        Some(content) => LocalHash::Known(Hash::new(content)),
                        None => LocalHash::Unknown,
                    },
                    skipped: entry.has("skipped"),
                    page: entry.value("page").map(RemoteId::new),
                    online: entry.online().map(|version| OnlineMark {
                        id: RemoteId::new(entry.value("of").unwrap_or(&entry.number)),
                        version,
                    }),
                },
            )
            .unwrap();
        paths.push(entry.path.clone());
        folders.insert(entry.path.clone(), added);
        if entry.has("partial") {
            scan.incomplete(added);
        }
    }
    (scan.finish().unwrap(), paths)
}

pub(crate) fn options() -> Options {
    Options {
        mode: Mode::TwoWay,
        limits: Limits::default(),
        doubts_deletions: false,
        device: "laptop".to_owned(),
        date: "2026-12-22".to_owned(),
        resync: None,
        decisions: Vec::new(),
        asked: Vec::new(),
        path_limit: 4000,
        refused: HashSet::new(),
        awaits_hashes: false,
        on_demand: OnDemand::default(),
    }
}

pub(crate) fn binding() -> Binding {
    Binding {
        remote_root: RemoteId::new("root"),
        local_root: root(1),
    }
}

/// The trees of a case. `=` as a side is the base as it is.
pub(crate) fn planned(before: &str, there: &str, here: &str, options: &Options) -> Vec<String> {
    planned_by(&Rules::default(), before, there, here, options)
}

/// The same for the names of `rules`.
pub(crate) fn planned_by(
    rules: &Rules,
    before: &str,
    there: &str,
    here: &str,
    options: &Options,
) -> Vec<String> {
    let pick = |side: &str| {
        if side == "=" {
            before.to_owned()
        } else {
            side.to_owned()
        }
    };
    let base = base(before, binding());
    let remote = remote_of(&pick(there), "root", true, rules);
    let here = pick(here);
    let (local, paths) = local(&here, 1, true);
    let mut options = options.clone();
    if here != "missing" {
        options.refused = refused(&here);
    }
    let first = plan(&base, &remote, &local, &options, rules);
    let second = plan(&base, &remote, &local, &options, rules);
    assert_eq!(first, second, "the same input gave another plan");
    text(&first, &remote, &paths)
}

fn number(reference: &impl std::fmt::Debug) -> usize {
    let text = format!("{reference:?}");
    text.trim_end_matches(')')
        .rsplit('(')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// A plan as lines: the steps, then what is asked, what stops it and what is reported.
#[allow(
    clippy::too_many_lines,
    reason = "one line for each kind of thing in a plan"
)]
pub(crate) fn text(plan: &Plan, remote: &RemoteTree, paths: &[String]) -> Vec<String> {
    let id = |item: &RemoteRef| remote.get(*item).id.as_str().to_owned();
    let here = |item: &LocalRef| paths[number(item)].clone();
    let folder = |folder: &RemoteFolder| match folder {
        RemoteFolder::Id(id) if id.as_str() == "root" => String::new(),
        RemoteFolder::Id(id) => format!("{}/", id.as_str()),
        RemoteFolder::MadeBy(step) => format!("step{}/", step.0),
    };
    let mut lines = Vec::new();
    if plan.fresh_base {
        lines.push("empty the base".to_owned());
    }
    if let Some(old) = &plan.old_root {
        lines.push(format!("the drive's folder was {}", old.as_str()));
    }
    for step in &plan.steps {
        let mut line = match &step.action {
            Action::Record { local, remote } => format!("record {} = {}", here(local), id(remote)),
            Action::Forget => "forget".to_owned(),
            Action::CreateLocalFolder { remote, to } => {
                format!("make here {} for {}", to.path().display(), id(remote))
            }
            Action::MoveLocal {
                from, to, interim, ..
            } => format!(
                "move here {} to {}{}",
                from.path().display(),
                to.path().display(),
                if *interim { " for now" } else { "" }
            ),
            Action::CreateRemoteFolder {
                from, parent, name, ..
            } => format!(
                "make there {}{name} for {}",
                folder(parent),
                from.path().display()
            ),
            Action::MoveRemote {
                remote,
                parent,
                name,
                interim,
            } => format!(
                "move there {} to {}{name}{}",
                id(remote),
                parent
                    .as_ref()
                    .map_or_else(|| "./".to_owned(), |parent| format!("/{}", folder(parent))),
                if *interim { " for now" } else { "" }
            ),
            Action::Download { remote, to } => {
                format!("download {} to {}", id(remote), to.path().display())
            }
            Action::CreateOnline { remote, to } => {
                format!("show {} at {}", id(remote), to.path().display())
            }
            Action::RenewOnline { remote, at, .. } => {
                format!("renew {} as {}", at.path().display(), id(remote))
            }
            Action::Fetch { remote, at, .. } => {
                format!("fetch {} to {}", id(remote), at.path().display())
            }
            Action::FreeSpace { at, .. } => format!("free {}", at.path().display()),
            Action::RemoveOnline { at, why, .. } => {
                format!("unshow {} {why:?}", at.path().display())
            }
            Action::RecordLocal { local } => format!("settle {}", here(local)),
            Action::Replace { remote, at, .. } => {
                format!("replace {} with {}", at.path().display(), id(remote))
            }
            Action::KeepBoth {
                remote, at, copy, ..
            } => format!(
                "keep both {} and {} as {copy}",
                id(remote),
                at.path().display()
            ),
            Action::Upload {
                from, parent, name, ..
            } => format!(
                "upload {} to {}{name}",
                from.path().display(),
                folder(parent)
            ),
            Action::Update { remote, from, .. } => {
                format!("update {} from {}", id(remote), from.path().display())
            }
            Action::TrashLocal {
                at, contents, why, ..
            } => format!("trash {} +{} {why:?}", at.path().display(), contents.len()),
            Action::DeleteRemote {
                remote, contents, ..
            } => {
                format!("recycle {} +{}", id(remote), contents.len())
            }
        };
        if step.action == Action::Forget {
            let gone = step.base.forget.as_ref().or(step.base.remove.first());
            write!(line, " {}", gone.unwrap().as_str()).unwrap();
            if step.base.forget.is_some() && !step.base.remove.is_empty() {
                let others: Vec<&str> = step.base.remove.iter().map(RemoteId::as_str).collect();
                write!(line, " with {}", others.join(" ")).unwrap();
            }
        } else if let Some(old) = &step.base.forget {
            write!(line, ", forget {} first", old.as_str()).unwrap();
        }
        let update = matches!(step.action, Action::Update { .. });
        if update {
            // Once an upload has begun, the old content counts for nothing.
            assert!(step.base.adopt.as_ref().unwrap().local_hash.is_none());
        }
        let settles = matches!(step.action, Action::RecordLocal { .. });
        if step.base.adopt.is_some() && !update && !settles {
            line.push_str(", adopt it first");
        }
        if step.action == Action::Forget && step.base.deleted.is_some() {
            line.push_str(", and count it");
        }
        if let Some(old) = &step.base.replaces {
            write!(line, ", was {}", old.as_str()).unwrap();
        }
        lines.push(line);
    }
    for question in &plan.questions {
        lines.push(match question {
            Question::Hash(item) => format!("hash {}?", here(item)),
            Question::Exists(id) => format!("exists {}?", id.as_str()),
        });
    }
    for stop in &plan.stops {
        lines.push(format!(
            "stop: {} of {} {:?} {:?}",
            stop.files.len(),
            stop.synced,
            stop.side,
            stop.reason
        ));
    }
    for report in &plan.reports {
        lines.push(format!(
            "tell {:?} {}{}",
            report.reason,
            report.local.as_ref().map(here).unwrap_or_default(),
            report
                .remote
                .as_ref()
                .map(|item| format!(" ({})", id(item)))
                .unwrap_or_default(),
        ));
    }
    lines
}
