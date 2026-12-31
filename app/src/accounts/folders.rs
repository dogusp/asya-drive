//! The words of choosing folders (DESIGN §7.5, §8, §19): the rows of the tree, what a choice would do,
//! what stands in its way, and what waits to be removed afterwards. Pure functions, as
//! [`super::words`]; the folders and the choice are in [`super::tree`].

use std::collections::BTreeSet;

use asya_drive_ipc::types::{
    AccountState, AccountStatus, FolderFiles, FolderTreeStatus, FolderTreeSummary, LeavingWait,
    NameTrouble, OtherKind, SelectionPreview, SelectionResult, Space, TreeProblem,
};

use super::{
    format::{Clock, Rounding, ago, size, thousands},
    service::Service,
    states::counted,
    system::HERE,
    tree::{Mark, Node, Tree, TreeRow, Walked},
    view::{Action, Button, Line, ListRow, Look, RowKind, TreeCell},
};
use crate::text::{from_outside, isolated};

/// The key of the first row, which is no folder.
pub const FILES: &str = "files";
/// From how many levels on a row says where it is: its indent has stopped growing.
const DEEP: usize = 8;
/// How many folders are named one by one under the summary.
const NAMED: usize = 3;
/// From how many folders on "Loading…" says how many there are.
const COUNTED: usize = 1_000;
/// After how many seconds a busy daemon is spoken of.
const BUSY_AFTER: u32 = 10;

const TRY_AGAIN: &str = "Try again";

/// What a choice does where files download when they are opened, and nothing goes.
const SHOWN: &str = "Checked folders are shown · files download when you open them";

/// The key of the row of the folder with this id.
#[must_use]
pub fn key(id: &str) -> String {
    format!("folder {id}")
}

/// The id of the folder a key names.
#[must_use]
pub fn id(key: &str) -> Option<&str> {
    key.strip_prefix("folder ")
}

/// The folder whose reading, or failure, the row with this key tells of.
#[must_use]
pub fn read_by(key: &str) -> Option<&str> {
    key.strip_prefix("read ")
}

fn folders(count: u64) -> String {
    counted(count, "folder", "folders")
}

fn files(count: u64) -> String {
    counted(count, "file", "files")
}

// ---- The rows -------------------------------------------------------------------------------------

/// The rows of the tree, with the one for the files outside folders first.
#[must_use]
pub fn rows(tree: &Tree, service: Service) -> Vec<ListRow> {
    if !tree.is_known() {
        return Vec::new();
    }
    let walked = tree.walk();
    let mut rows = Vec::with_capacity(walked.len() + 1);
    if let Some((count, bytes)) = tree.files() {
        rows.push(files_row(count, bytes));
    }
    rows.extend(walked.into_iter().map(|walked| row(tree, walked, service)));
    rows
}

/// Says at the folders of `rows` which are always kept, or hold what is (DESIGN §20.3). `kept` are the paths of
/// that, a slash between the names.
pub fn mark_kept(rows: &mut [ListRow], tree: &Tree, kept: &BTreeSet<String>) {
    if kept.is_empty() {
        return;
    }
    for row in rows {
        // Why a folder can't be chosen, or goes, says more.
        let left_out = row.tree.mark == Some(Mark::Unchecked);
        if row.kind != RowKind::Folder || left_out || !row.text.is_empty() {
            continue;
        }
        let Some(id) = id(&row.key) else { continue };
        let names = tree.path(id);
        let whole = (1..=names.len()).any(|end| {
            names
                .get(..end)
                .is_some_and(|above| kept.contains(&above.join("/")))
        });
        let caption = if whole {
            "Always kept on this computer"
        } else if below(kept, &names.join("/")).next().is_some() {
            "Some of it always kept"
        } else {
            continue;
        };
        caption.clone_into(&mut row.text);
        row.spoken = format!("{}, {caption}", row.spoken);
    }
}

/// Where a shortcut to a folder of a library leads (DESIGN §22.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutTo {
    /// The library isn't here: it can be added.
    Library,
    /// It is, in this folder.
    Here(String),
    /// It is being added now.
    Adding,
    /// One setup at a time: this account's own is not finished.
    Later,
}

impl ShortcutTo {
    /// What its row says, and its button. One that is being added has a button that waits.
    #[must_use]
    pub fn words(&self) -> (String, Button) {
        let sync = || Button::new("Sync this library…", Action::ChooseFolders);
        match self {
            Self::Library => ("In a SharePoint library".to_owned(), sync()),
            Self::Here(path) => (
                format!("In a SharePoint library · it is in {}", isolated(path)),
                Button::new("Show", Action::ChooseFolders),
            ),
            Self::Adding => (
                "In a SharePoint library · adding it…".to_owned(),
                sync().busy(true),
            ),
            Self::Later => (
                "In a SharePoint library · you can add it when this is done".to_owned(),
                Button::default(),
            ),
        }
    }
}

/// Gives the rows of shortcuts to libraries their words and their button. `shortcuts` are their ids.
pub fn mark_shortcuts(rows: &mut [ListRow], shortcuts: &[(String, ShortcutTo)]) {
    for row in rows {
        let Some((_, to)) =
            id(&row.key).and_then(|id| shortcuts.iter().find(|(item, _)| item == id))
        else {
            continue;
        };
        // One with a box is a folder that is left out, and that is what can be done with it.
        if row.tree.mark.is_some() {
            continue;
        }
        let before = std::mem::take(&mut row.text);
        let (text, button) = to.words();
        row.spoken = row.spoken.replacen(&before, &text, 1);
        if !button.text.is_empty() && !button.busy {
            row.spoken = format!("{}, {}", row.spoken, button.text);
        }
        row.text = text;
        row.button = button;
    }
}

/// What of `kept` is in the folder at `path`.
fn below<'kept>(kept: &'kept BTreeSet<String>, path: &str) -> impl Iterator<Item = &'kept String> {
    let start = format!("{path}/");
    kept.range(start.clone()..)
        .take_while(move |kept| kept.starts_with(&start))
}

/// What is no longer always kept once the folders with these ids are left out.
#[must_use]
pub fn no_longer_kept(tree: &Tree, excluded: &[String], kept: &BTreeSet<String>) -> Vec<Line> {
    if kept.is_empty() {
        return Vec::new();
    }
    let ends: Vec<String> = excluded
        .iter()
        .flat_map(|id| {
            let path = tree.path(id).join("/");
            let inside: Vec<String> = below(kept, &path).cloned().collect();
            kept.get(&path).cloned().into_iter().chain(inside)
        })
        .collect();
    let mut lines: Vec<Line> = ends
        .iter()
        .take(NAMED)
        .map(|path| {
            let name = super::files::name_of(path);
            Line::new(Look::Plain, format!("{name} is no longer always kept."))
        })
        .collect();
    match ends.len().saturating_sub(NAMED) {
        0 => {}
        1 => lines.push(Line::new(
            Look::Plain,
            "And 1 more is no longer always kept.",
        )),
        more => lines.push(Line::new(
            Look::Plain,
            format!("And {} more are no longer always kept.", thousands_of(more)),
        )),
    }
    lines
}

fn files_row(count: u64, bytes: u64) -> ListRow {
    let figure = size(bytes, Rounding::Nearest);
    let text = format!("always kept · {}", files(count));
    let why = "Files that aren't in a folder always sync.";
    ListRow {
        key: FILES.to_owned(),
        kind: RowKind::Always,
        icon: "file",
        title: "Files outside folders".to_owned(),
        spoken: format!("{figure}, {text}. {why}"),
        text,
        reason: why.to_owned(),
        figure,
        tree: TreeCell {
            mark: Some(Mark::Checked),
            ..TreeCell::default()
        },
        ..ListRow::default()
    }
}

fn row(tree: &Tree, Walked { level, row }: Walked<'_>, service: Service) -> ListRow {
    let cell = TreeCell {
        level,
        ..TreeCell::default()
    };
    match row {
        TreeRow::Node {
            id,
            node,
            mark,
            waits,
            open,
            at,
            of,
        } => ListRow {
            opened: open,
            opens: node.has_subfolders,
            tree: TreeCell {
                mark,
                busy: waits,
                ..cell
            },
            reason: if level >= DEEP {
                from_outside(&tree.path(id).join("/"))
            } else {
                String::new()
            },
            ..folder_row(id, node, mark, tree.parent_name(id), (at, of), service)
        },
        TreeRow::Reading {
            folder,
            count,
            busy,
        } => {
            let title = if busy >= BUSY_AFTER {
                BUSY.to_owned()
            } else if count >= COUNTED {
                format!("Loading… {} folders", thousands_of(count))
            } else {
                "Loading…".to_owned()
            };
            ListRow {
                key: format!("read {folder}"),
                kind: RowKind::Wait,
                title,
                tree: cell,
                ..ListRow::default()
            }
        }
        TreeRow::Failed { folder } => ListRow {
            key: format!("read {folder}"),
            kind: RowKind::Failed,
            title: "Couldn't load this folder".to_owned(),
            button: Button::new(TRY_AGAIN, Action::CheckNow),
            tree: cell,
            ..ListRow::default()
        },
    }
}

fn thousands_of(count: usize) -> String {
    thousands(u64::try_from(count).unwrap_or(u64::MAX))
}

fn folder_row(
    id: &str,
    node: &Node,
    mark: Option<Mark>,
    parent: Option<&str>,
    (at, of): (usize, usize),
    service: Service,
) -> ListRow {
    let (icon, caption) = match node.other {
        Some((kind, trouble)) => other(kind, trouble, service),
        None if node.leaving && mark == Some(Mark::Unchecked) => {
            ("folder", "Waiting to be removed".to_owned())
        }
        None => ("folder", String::new()),
    };
    let chosen = mark.is_some() || node.other.is_none();
    let figure = match node.contents {
        Some(contents) => size(contents.bytes, Rounding::Nearest),
        None if chosen => "…".to_owned(),
        None => String::new(),
    };
    let mut spoken = Vec::new();
    if chosen {
        spoken.push(if node.contents.is_some() {
            figure.clone()
        } else {
            "size not known yet".to_owned()
        });
    }
    spoken.extend(mark.map(|mark| said(mark).to_owned()));
    if let Some(contents) = node.contents.filter(|contents| contents.folders > 0) {
        spoken.push(counted(contents.folders, "subfolder", "subfolders"));
    }
    if !caption.is_empty() {
        spoken.push(caption.clone());
    }
    spoken.extend(parent.map(|parent| format!("in {}", isolated(parent))));
    spoken.push(format!("{} of {}", thousands_of(at), thousands_of(of)));
    ListRow {
        key: key(id),
        kind: RowKind::Folder,
        icon,
        title: if node.name.is_empty() {
            "(no name)".to_owned()
        } else {
            from_outside(&node.name)
        },
        text: caption,
        figure,
        spoken: spoken.join(", "),
        ..ListRow::default()
    }
}

/// A box in words.
#[must_use]
pub const fn said(mark: Mark) -> &'static str {
    match mark {
        Mark::Checked => "checked",
        Mark::Partly => "partly checked",
        Mark::Unchecked => "not checked",
    }
}

/// The icon and the words of what cannot be chosen (DESIGN §8.1, §19.5).
fn other(
    kind: OtherKind,
    trouble: Option<NameTrouble>,
    service: Service,
) -> (&'static str, String) {
    match kind {
        OtherKind::SharedFolder => (
            "users",
            "Shared folder · Asya Drive doesn't sync these yet".to_owned(),
        ),
        OtherKind::Notebook => (
            "notebook",
            "OneNote notebook · open it on the web".to_owned(),
        ),
        OtherKind::Shortcut => (
            "folder",
            "Shortcut · Asya Drive doesn't sync these".to_owned(),
        ),
        OtherKind::Name => (
            "folder",
            format!(
                "The name {} · rename it on {service}",
                match trouble {
                    Some(NameTrouble::Slash) => "has a /".to_owned(),
                    Some(NameTrouble::TooLong) => "is too long".to_owned(),
                    Some(NameTrouble::Other) | None => format!("can't be used on {}", HERE.name),
                }
            ),
        ),
        OtherKind::SameName => (
            "folder",
            format!("Same name as another item · rename one on {service}"),
        ),
        OtherKind::HiddenContents => ("folder", "You don't have access to what's in it".to_owned()),
        OtherKind::TooDeep => (
            "folder",
            format!("Too deep for this computer · move it higher up on {service}"),
        ),
        OtherKind::Unknown => ("folder", "Asya Drive can't sync this".to_owned()),
    }
}

// ---- The top of the page --------------------------------------------------------------------------

/// The sentence under the title; `opened`: files download when they are opened (DESIGN §20.3).
#[must_use]
pub fn body(setup: bool, opened: bool, service: Service) -> String {
    let new = if service.is_library {
        "New folders that others add sync by themselves, unless they are in an unchecked one."
    } else {
        "New folders sync by themselves, unless they are in an unchecked one."
    };
    if setup && opened {
        format!(
            "Unchecked folders stay on {service} and don't appear on this computer. You can change this \
             later. {new}"
        )
    } else if opened {
        format!(
            "Checked folders appear on this computer, and their files download when you open them. \
             Unchecked folders stay on {service} only. {new}"
        )
    } else if setup {
        format!(
            "Unchecked folders stay on {service} and are not downloaded. You can change this later. \
             {new}"
        )
    } else {
        format!(
            "Checked folders are kept on this computer. Unchecked folders stay on {service} only. \
             {new}"
        )
    }
}

/// What of a drive is not in the tree at all; empty where that is nothing.
#[must_use]
pub fn foot(service: Service) -> &'static str {
    if service.is_google {
        "Only My Drive is here. \"Shared with me\" and shared drives don't sync."
    } else {
        ""
    }
}

/// How sure the tree is (DESIGN §8.5).
#[must_use]
pub fn progress(status: Option<&FolderTreeStatus>, service: Service, clock: &dyn Clock) -> Line {
    let Some(status) = status else {
        return Line::default();
    };
    if !status.complete {
        return Line::new(
            Look::Checking,
            format!("Still listing {}; more folders may appear.", service.drive),
        );
    }
    if status.up_to_date {
        return Line::default();
    }
    if status.reading {
        return Line::new(Look::Checking, "Checking for changes…");
    }
    let when = status
        .checked_at
        .map(|at| format!("As of {}.", ago(at, clock)));
    let reason = match status.problem {
        Some(TreeProblem::Offline) => "You're offline.".to_owned(),
        Some(TreeProblem::Throttled) => {
            format!("{} asked Asya Drive to wait.", service.company_start)
        }
        Some(
            TreeProblem::Provider
            | TreeProblem::ChangesUnreadable
            | TreeProblem::ListedTooOften
            | TreeProblem::Unknown,
        ) => "Asya Drive checks again by itself.".to_owned(),
        _ => String::new(),
    };
    let said: Vec<String> = when
        .into_iter()
        .chain(Some(reason).filter(|reason| !reason.is_empty()))
        .collect();
    Line::new(Look::Plain, said.join(" "))
}

const BUSY: &str = "Asya Drive is busy with your files. Trying again…";

/// What stands in place of the tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InPlace {
    /// The title; empty while the tree shows.
    pub title: &'static str,
    /// Why.
    pub text: String,
    /// What helps.
    pub button: Button,
    /// It cannot be pressed yet: Asya Drive tries again by itself first.
    pub waits: bool,
    /// Something is on its way: a spinner.
    pub loading: bool,
}

/// Nothing is there yet, and nothing is wrong.
#[must_use]
pub fn loading() -> InPlace {
    InPlace {
        title: "Loading your folders…",
        loading: true,
        ..InPlace::default()
    }
}

/// How many seconds are left until Asya Drive asks again by itself.
#[must_use]
pub fn seconds_left(status: Option<&FolderTreeStatus>, clock: &dyn Clock) -> Option<u64> {
    let status = status.filter(|status| status.problem == Some(TreeProblem::Throttled))?;
    let left = status.retry_at?.saturating_sub(clock.now());
    u64::try_from(left).ok().filter(|left| *left > 0)
}

/// What shows where nothing of the tree is there.
#[must_use]
pub fn in_place(
    tree: &Tree,
    status: Option<&FolderTreeStatus>,
    lost: bool,
    service: Service,
    clock: &dyn Clock,
) -> InPlace {
    let problem = status.and_then(|status| status.problem);
    let database = match problem {
        Some(TreeProblem::Database) => Some(InPlace {
            title: "Asya Drive can't use its record of your files",
            text:
                "It is a file on this computer; the disk may be full, or its folder not writable. \
                   Your files stay as they are."
                    .to_owned(),
            button: Button::new(TRY_AGAIN, Action::CheckNow),
            ..InPlace::default()
        }),
        Some(TreeProblem::DatabaseNewer) => Some(InPlace {
            title: if service.is_library {
                "This library needs a newer Asya Drive"
            } else {
                "This account needs a newer Asya Drive"
            },
            text: "A newer version of Asya Drive has synced it, and this one can't read what it \
                   left. Update Asya Drive to go on. Nothing was changed."
                .to_owned(),
            ..InPlace::default()
        }),
        _ => None,
    };
    if let Some(database) = database {
        return database;
    }
    if tree.is_empty() {
        return InPlace {
            title: if service.is_library {
                "The library has no folders yet"
            } else if service.is_onedrive {
                "Your OneDrive has no folders yet"
            } else {
                "Your drive has no folders yet"
            },
            text: "Everything you add later will sync.".to_owned(),
            ..InPlace::default()
        };
    }
    if tree.is_known() && !lost {
        return InPlace::default();
    }
    // Until something came, why the drive cannot be read is why there is nothing.
    let reason = match problem {
        Some(TreeProblem::Offline) => Some("You're offline.".to_owned()),
        Some(TreeProblem::Throttled) => Some(match seconds_left(status, clock) {
            Some(left) => format!(
                "{} asked Asya Drive to slow down. Trying again in {}.",
                service.company_start,
                counted(left, "second", "seconds")
            ),
            None => format!("{} asked Asya Drive to slow down.", service.company_start),
        }),
        Some(TreeProblem::Provider) => Some(format!(
            "{} didn't answer. Try again in a minute.",
            service.company_start
        )),
        Some(_) => Some(format!("The {}'s page says what is wrong.", service.unit)),
        None => None,
    };
    if tree.busy() >= BUSY_AFTER {
        return InPlace {
            title: BUSY,
            loading: true,
            ..InPlace::default()
        };
    }
    if reason.is_none() && !tree.has_failed() && !lost {
        return loading();
    }
    InPlace {
        title: "Couldn't load your folders",
        text: reason.unwrap_or_default(),
        button: Button::new(TRY_AGAIN, Action::CheckNow),
        waits: seconds_left(status, clock).is_some(),
        loading: false,
    }
}

/// The first folders could not be read, and nothing says that they come in a moment.
#[must_use]
pub fn cannot_load(tree: &Tree, status: Option<&FolderTreeStatus>) -> bool {
    !tree.is_known()
        && tree.busy() < BUSY_AFTER
        && (tree.has_failed() || status.is_some_and(|status| status.problem.is_some()))
}

/// What **Start syncing** does while the folders cannot be shown; `without` says that some are left out.
#[must_use]
pub fn unseen(without: bool, service: Service) -> Line {
    let drive = service.drive;
    Line::new(
        Look::Warning,
        if without {
            format!(
                "If you start syncing now, everything in {drive} is downloaded, except the folders \
                 that aren't on this computer. You can choose folders later."
            )
        } else {
            format!(
                "If you start syncing now, everything in {drive} is downloaded. You can choose \
                 folders later."
            )
        },
    )
}

// ---- Setting up again -----------------------------------------------------------------------------

/// The drive's folders that are not in the chosen folder, when an account is set up again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Absent {
    /// How many were found.
    pub count: usize,
    /// There may be more.
    pub more: bool,
    /// They are unchecked.
    pub taken: bool,
}

/// The lines about them.
#[must_use]
pub fn absent(absent: Absent, service: Service) -> Vec<Line> {
    let mut lines = Vec::new();
    if absent.taken && absent.count > 0 {
        lines.push(Line::new(
            Look::Plain,
            format!(
                "Folders that aren't on this computer are unchecked. One you renamed, moved or added on \
                 {service} lately can be among them. Check the ones you want."
            ),
        ));
    }
    if absent.more {
        lines.push(Line::new(
            Look::Warning,
            "Asya Drive couldn't find all the folders that aren't on this computer. Those that are \
             still checked are downloaded.",
        ));
    }
    lines
}

// ---- What a choice would do -----------------------------------------------------------------------

/// How far the question what a choice would do is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Weighed {
    /// It is asked, or about to be.
    #[default]
    Asking,
    /// The answer.
    Known(Box<SelectionPreview>),
    /// Nobody can say.
    Failed,
}

impl Weighed {
    /// The answer, once it is there.
    #[must_use]
    pub fn known(&self) -> Option<&SelectionPreview> {
        match self {
            Self::Known(preview) => Some(preview),
            Self::Asking | Self::Failed => None,
        }
    }
}

/// What the summary is told of.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four facts that say nothing of each other"
)]
pub struct Facts<'page> {
    /// The account's service.
    pub service: Service,
    /// The account has no folder yet.
    pub setup: bool,
    /// The folder chosen for it holds something already.
    pub holds: bool,
    /// The choice is another one than the one that holds.
    pub changed: bool,
    /// Files download when they are opened, so nothing is downloaded for a choice.
    pub opened: bool,
    /// What it would do.
    pub weighed: &'page Weighed,
    /// The drive's figures.
    pub summary: Option<&'page FolderTreeSummary>,
}

/// Whether the choice can be carried out as far as the disk goes. A folder that holds files already
/// may hold most of what is to come.
#[must_use]
pub fn fits(facts: Facts<'_>) -> bool {
    facts.opened
        || (facts.setup && facts.holds)
        || facts
            .weighed
            .known()
            .is_none_or(|preview| preview.space != Some(Space::TooSmall))
}

/// The line about what the choice does, and those under it (DESIGN §8.4).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept complete so it can be compared with DESIGN §8.4"
)]
pub fn summary(facts: Facts<'_>) -> (Line, Vec<Line>) {
    let service = facts.service;
    if !facts.setup && !facts.changed {
        let kept = facts.summary.and_then(|summary| {
            Some(format!(
                "{} of {} on this computer.",
                thousands(summary.kept_folders?),
                counted(summary.folders?, "folder is", "folders are")
            ))
        });
        let more = kept
            .map(|kept| Line::new(Look::Plain, kept))
            .into_iter()
            .collect();
        return (Line::new(Look::Plain, "No changes"), more);
    }
    let preview = match facts.weighed {
        // Nothing has to be worked out before folders are shown, and where the system chooses the folder nothing
        // can be.
        Weighed::Asking | Weighed::Failed if facts.opened && facts.setup => {
            return (Line::new(Look::Plain, SHOWN), Vec::new());
        }
        Weighed::Asking => {
            return (
                Line::new(Look::Checking, "Working out the sizes…"),
                Vec::new(),
            );
        }
        Weighed::Failed if facts.opened => {
            return (
                Line::new(Look::Plain, "Asya Drive couldn't work out what this does."),
                Vec::new(),
            );
        }
        Weighed::Failed => {
            return (
                Line::new(Look::Plain, "Asya Drive couldn't work out the sizes."),
                vec![Line::new(
                    Look::Plain,
                    "Your choice can be made all the same. If the disk gets too full, Asya Drive \
                     stops and tells you.",
                )],
            );
        }
        Weighed::Known(preview) => preview,
    };
    if facts.opened {
        return shows(service, preview);
    }
    let first = if preview.space == Some(Space::TooSmall) {
        too_small(facts, preview)
    } else {
        Line::new(Look::Plain, does(facts, preview))
    };
    let mut more = Vec::new();
    if preview.download_bytes.is_none() {
        more.push(Line::new(
            Look::Plain,
            format!(
                "Asya Drive is still listing {}, so sizes aren't known yet. If the disk gets \
                 too full, Asya Drive stops and tells you.",
                service.drive
            ),
        ));
    }
    if preview.space == Some(Space::Tight)
        && let (Some(free), Some(comes)) = (preview.free_bytes, preview.download_bytes)
    {
        more.push(Line::new(
            Look::Warning,
            format!(
                "This leaves only {} free on this disk.",
                size(free.saturating_sub(comes), Rounding::Down)
            ),
        ));
    }
    if preview.remove_folders > 0 {
        more.extend(goes_up_first(preview.unuploaded.as_deref()));
        more.extend(stays(
            preview.local_only.as_deref(),
            preview.two_way,
            service,
        ));
        if preview.unuploaded.is_none() || preview.local_only.is_none() {
            more.push(not_looked_through(preview.two_way, service));
        }
        more.push(Line::new(
            Look::Plain,
            format!(
                "They stay on {service}. The copies on this computer go to {}; empty it to get the space \
                 back.",
                HERE.trash
            ),
        ));
    }
    more.extend(already_there(preview));
    (first, more)
}

/// The folders that go could not be looked through.
fn not_looked_through(two_way: bool, service: Service) -> Line {
    Line::new(
        Look::Plain,
        if two_way {
            format!(
                "Asya Drive couldn't look through these folders in time. New and changed files in them \
                 are uploaded first; what can't go to {service} stays where it is."
            )
        } else {
            "Asya Drive couldn't look through these folders in time. New and changed files in them stay \
             where they are."
                .to_owned()
        },
    )
}

/// Unchecked folders that the chosen folder holds already.
fn already_there(preview: &SelectionPreview) -> Option<Line> {
    let there = preview.present_unchecked.filter(|there| *there > 0)?;
    Some(Line::new(
        Look::Plain,
        if there == 1 {
            "1 of the unchecked folders is in this folder already. It stays as it is and isn't uploaded."
                .to_owned()
        } else {
            format!(
                "{} of the unchecked folders are in this folder already. They stay as they are and \
                 aren't uploaded.",
                thousands(there)
            )
        },
    ))
}

/// The same for an account whose files download when they are opened: a choice shows folders or takes them
/// away, and downloads nothing (DESIGN §20.2, §20.3).
fn shows(service: Service, preview: &SelectionPreview) -> (Line, Vec<Line>) {
    let goes = preview.remove_folders > 0;
    let first = if goes {
        format!(
            "Removes {} from this computer",
            folders(preview.remove_folders)
        )
    } else {
        SHOWN.to_owned()
    };
    let mut more = Vec::new();
    if goes {
        more.extend(goes_up_first(preview.unuploaded.as_deref()));
        more.extend(stays(
            preview.local_only.as_deref(),
            preview.two_way,
            service,
        ));
        if preview.unuploaded.is_none() || preview.local_only.is_none() {
            more.push(not_looked_through(preview.two_way, service));
        }
        more.push(Line::new(
            Look::Plain,
            if preview.remove_bytes == 0 {
                format!("They stay on {service}. Nothing in them is on this computer.")
            } else {
                format!(
                    "They stay on {service}. What of them is on this computer goes to {}; empty it to get \
                     the space back.",
                    HERE.trash
                )
            },
        ));
    }
    more.extend(already_there(preview));
    (Line::new(Look::Plain, first), more)
}

fn too_small(facts: Facts<'_>, preview: &SelectionPreview) -> Line {
    let comes = size(preview.download_bytes.unwrap_or(0), Rounding::Up);
    let free = size(preview.free_bytes.unwrap_or(0), Rounding::Down);
    if facts.setup && facts.holds {
        return Line::new(
            Look::Warning,
            format!(
                "The checked folders need {comes} and only {free} is free on this disk. That is \
                 enough only if most of it is in this folder already; Asya Drive stops before the \
                 disk is full."
            ),
        );
    }
    let otherwise = if facts.setup {
        "choose a folder on a bigger disk"
    } else {
        "move the folder to a bigger disk"
    };
    Line::new(
        Look::Error,
        format!(
            "Not enough space: {comes} to download, {free} free. Uncheck some folders, or {otherwise}."
        ),
    )
}

/// What comes and goes, in one line.
fn does(facts: Facts<'_>, preview: &SelectionPreview) -> String {
    let free = preview
        .free_bytes
        .map(|free| format!("{} free on this disk", size(free, Rounding::Down)));
    let comes = preview
        .download_bytes
        .map(|bytes| size(bytes, Rounding::Up))
        .filter(|_| facts.setup || preview.download_bytes > Some(0));
    let with_free = |what: String| match &free {
        Some(free) => format!("{what} · {free}"),
        None => what,
    };
    if facts.setup {
        let up_to = if facts.holds { "up to " } else { "" };
        return match comes {
            Some(comes) => with_free(format!("Downloads {up_to}{comes}")),
            None => free.unwrap_or_else(|| "Everything checked is downloaded.".to_owned()),
        };
    }
    let goes = (preview.remove_folders > 0).then(|| {
        format!(
            "{} ({}) from this computer",
            folders(preview.remove_folders),
            size(preview.remove_bytes, Rounding::Nearest)
        )
    });
    match (comes, goes) {
        (Some(comes), Some(goes)) => format!("Downloads {comes} more and removes {goes}"),
        (Some(comes), None) => with_free(format!("Downloads {comes} more")),
        (None, Some(goes)) => format!("Removes {goes}"),
        (None, None) if preview.download_bytes.is_none() => {
            free.unwrap_or_else(|| "The checked folders are downloaded.".to_owned())
        }
        (None, None) => "Nothing on this computer has to change".to_owned(),
    }
}

/// The folders whose files go up first.
fn goes_up_first(unuploaded: Option<&[FolderFiles]>) -> Vec<Line> {
    let named = unuploaded.unwrap_or_default();
    let mut lines: Vec<Line> = named
        .iter()
        .take(NAMED)
        .map(|files| {
            let folder = isolated(&files.folder);
            Line::new(
                Look::Warning,
                if files.count == 1 {
                    format!(
                        "{folder} has 1 new or changed file that isn't uploaded yet. Asya Drive \
                         uploads it first, then removes the folder."
                    )
                } else {
                    format!(
                        "{folder} has {} new or changed files that aren't uploaded yet. Asya Drive \
                         uploads them first, then removes the folder.",
                        thousands(files.count)
                    )
                },
            )
        })
        .collect();
    lines.extend(rest(named).map(|(folders, count)| {
        Line::new(
            Look::Warning,
            format!(
                "And {} in {folders} aren't uploaded yet.",
                counted(count, "new or changed file", "new or changed files")
            ),
        )
    }));
    lines
}

/// The folders with files that stay: some that never had a copy on the drive, some of which the drive
/// has a newer one.
fn stays(local: Option<&[FolderFiles]>, two_way: bool, service: Service) -> Vec<Line> {
    let named = local.unwrap_or_default();
    let mut lines: Vec<Line> = named
        .iter()
        .take(NAMED)
        .map(|kept| {
            let folder = isolated(&kept.folder);
            let (stay, sync, they, are) = if kept.count == 1 {
                ("stays", "syncs", "it", "it is")
            } else {
                ("stay", "sync", "them", "they are")
            };
            let count = files(kept.count);
            Line::new(
                Look::Plain,
                if two_way {
                    format!(
                        "{count} in {folder} {stay} on this computer: Asya Drive can't upload {they} \
                         to {service} as {are}."
                    )
                } else {
                    format!(
                        "{count} in {folder} {stay} on this computer and no longer {sync}: \
                         this account only downloads."
                    )
                },
            )
        })
        .collect();
    lines.extend(rest(named).map(|(folders, count)| {
        Line::new(Look::Plain, format!("And {} in {folders}.", files(count)))
    }));
    lines
}

/// "4 more folders" and the files in them, of those that are not named.
fn rest(named: &[FolderFiles]) -> Option<(String, u64)> {
    let rest = named.get(NAMED..).filter(|rest| !rest.is_empty())?;
    let folders = counted(
        u64::try_from(rest.len()).unwrap_or(u64::MAX),
        "more folder",
        "more folders",
    );
    let count = rest
        .iter()
        .fold(0_u64, |sum, files| sum.saturating_add(files.count));
    Some((folders, count))
}

// ---- What stands in the way -----------------------------------------------------------------------

/// Something to say over the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The choice was changed elsewhere meanwhile.
    Elsewhere,
    /// The folders a box or **Clear** needs could not be read, so nothing was turned.
    Beside,
    /// Folders that are not on this computer were found once the user had chosen already.
    Absent,
    /// The daemon does not know a folder of the choice any more.
    Gone,
    /// Too many folders are left out one by one.
    Full,
    /// There are too many at the top to leave all of them out.
    FullTop,
    /// The daemon cannot say yet how a folder stands.
    Busy,
    /// Nothing was changed, for one of the reasons the daemon names.
    Not(SelectionResult),
    /// It could not be stored; the details.
    Failed(String),
}

/// A line over the bar, with what can be done about it.
#[must_use]
pub fn note(note: &Note, setup: bool, service: Service) -> (Line, Button) {
    let line = |look, text: &str| (Line::new(look, text), Button::default());
    match note {
        Note::Elsewhere => (
            Line::new(Look::Warning, "The folders were changed somewhere else."),
            Button::new("Show them", Action::ShowStoredFolders),
        ),
        Note::Beside => line(
            Look::Error,
            "Couldn't load all the folders this needs, so nothing was changed. Try again.",
        ),
        Note::Absent => (
            Line::new(
                Look::Warning,
                "Some of the checked folders aren't on this computer and would be downloaded.",
            ),
            Button::new("Uncheck them", Action::ShowStoredFolders),
        ),
        Note::Gone => line(
            Look::Warning,
            &format!(
                "A folder you changed isn't on {service} any more. Look at the list again, then {}.",
                if setup { "go on" } else { "apply" }
            ),
        ),
        Note::Full => line(
            Look::Error,
            "At most 10,000 folders can be left out one by one. Uncheck the folder above them \
             instead.",
        ),
        Note::FullTop => line(
            Look::Error,
            if setup {
                "Start syncing waits: there are more than 10,000 folders at the top, too many to leave them all \
                 out at once. Press Select all, then uncheck those you don't want."
            } else {
                "There are more than 10,000 folders at the top, too many to leave them all out at once, so \
                 nothing was changed. Press Select all, then uncheck those you don't want."
            },
        ),
        Note::Busy => (
            Line::new(
                Look::Error,
                "Asya Drive is still finding out how these folders stand, so nothing was changed. \
                 Try again in a moment.",
            ),
            Button::new(
                TRY_AGAIN,
                if setup {
                    Action::StartSyncing
                } else {
                    Action::ApplyFolders
                },
            ),
        ),
        Note::Not(result) => not(*result, service),
        Note::Failed(_) => line(
            Look::Error,
            "Your folder choice couldn't be saved. Nothing was removed.",
        ),
    }
}

/// In the setup of a library, while it is not known whether only the folder somebody came from starts checked
/// (DESIGN §22.5): it could not be read, and nobody gets the whole library instead.
#[must_use]
pub fn start_unread() -> (Line, Button) {
    (
        Line::new(
            Look::Error,
            "Asya Drive couldn't read which folder of the library to start with, so Start syncing waits. Try \
             again, or press Select all or Clear and choose yourself.",
        ),
        Button::new(TRY_AGAIN, Action::CheckNow),
    )
}

/// In the setup, while what nobody asked for is still checked because some folders could not be read.
#[must_use]
pub fn not_cleared() -> (Line, Button) {
    (
        Line::new(
            Look::Error,
            "Asya Drive couldn't load all the folders to uncheck them, so Start syncing waits. Try again, or press \
             Select all.",
        ),
        Button::new(TRY_AGAIN, Action::CheckNow),
    )
}

/// Why the choice cannot be made now, by the daemon's answer.
fn not(result: SelectionResult, service: Service) -> (Line, Button) {
    let error = |text: String| (Line::new(Look::Error, text), Button::default());
    match result {
        SelectionResult::FolderProblem => {
            error("Your folder has to be there before folders can be removed from it.".to_owned())
        }
        SelectionResult::SafetyStop => (
            Line::new(
                Look::Error,
                "Answer the question about deleted files first.",
            ),
            Button::new("Review", Action::ReviewStop),
        ),
        SelectionResult::SettingUp => error(
            "The setup of this folder has to be finished before folders can be chosen.".to_owned(),
        ),
        SelectionResult::DriveReplaced => error(format!(
            "Your {} was replaced by another one. The account's page asks what to do about it \
             first.",
            service.own
        )),
        SelectionResult::Applied | SelectionResult::Waiting | SelectionResult::Unknown => {
            error("Nothing was changed: the background service is another version.".to_owned())
        }
    }
}

/// What the account's state says against a choice before it is made.
#[must_use]
pub const fn against(state: AccountState) -> Option<SelectionResult> {
    match state {
        AccountState::FolderProblem => Some(SelectionResult::FolderProblem),
        AccountState::SafetyStop => Some(SelectionResult::SafetyStop),
        AccountState::SetupAgain => Some(SelectionResult::SettingUp),
        AccountState::DriveReplaced => Some(SelectionResult::DriveReplaced),
        _ => None,
    }
}

// ---- Afterwards -----------------------------------------------------------------------------------

/// The toast about a choice that waits for its 8 seconds. When no folder is known to go, it doesn't say
/// that one does: files may have come since the question.
#[must_use]
pub fn removing(preview: Option<&SelectionPreview>, opened: bool) -> String {
    let Some(preview) = preview.filter(|preview| preview.remove_folders > 0) else {
        return "Your folder choice takes effect in a moment".to_owned();
    };
    let goes = folders(preview.remove_folders);
    match preview.download_bytes.filter(|bytes| *bytes > 0 && !opened) {
        Some(comes) => format!(
            "Removing {goes} and downloading {}",
            size(comes, Rounding::Up)
        ),
        None => format!("Removing {goes} from this computer"),
    }
}

/// The toast about a choice that holds at once.
#[must_use]
pub fn applied(preview: Option<&SelectionPreview>, opened: bool) -> String {
    match preview.and_then(|preview| preview.download_bytes) {
        Some(comes) if comes > 0 && !opened => format!("Downloading {}", size(comes, Rounding::Up)),
        _ => "Your folder choice is saved".to_owned(),
    }
}

/// The line on the account's page about folders that could not go yet; empty for none.
#[must_use]
pub fn leaving(status: Option<&AccountStatus>, service: Service) -> String {
    let Some((status, count)) = status
        .and_then(|status| Some((status, status.folders_leaving.filter(|count| *count > 0)?)))
    else {
        return String::new();
    };
    let waiting = format!(
        "{} waiting to be removed from this computer",
        counted(count, "folder is", "folders are")
    );
    match status.leaving_waits_for {
        Some(LeavingWait::Offline) => format!("{waiting} until you're back online."),
        Some(LeavingWait::Paused) => format!("{waiting} until you resume."),
        Some(LeavingWait::Quota) => format!("{waiting} until there is space on {service}."),
        Some(LeavingWait::SignedOut) => format!("{waiting} until you sign in."),
        Some(LeavingWait::Trash) => format!("{waiting} until the trash can be used."),
        Some(LeavingWait::StopAnswer) => {
            format!("{waiting} until your answer to the safety stop is carried out.")
        }
        Some(LeavingWait::Unknown) | None => format!("{waiting}."),
    }
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
