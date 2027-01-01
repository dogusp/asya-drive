//! The engine against a real folder and a real database, with a drive in memory that people use and
//! that fails, a user at the disk between any two steps, and a crash or a full disk at any of
//! them.
//!
//! What must hold after every cycle, whatever happened:
//! - no content the user has not given up themselves is gone from the disk (the trash counts for
//!   versions the drive has, or had, never for what was only here);
//! - the engine took nothing away from the drive that the user had not overwritten or deleted here,
//!   and while it only downloads it changed nothing there at all;
//! - nothing a safety stop asked about was deleted without the user's answer, however late that came, and
//!   whether the program ended before or after it.
//!
//! And when everybody rests, so does the engine: with everything of the drive here that was not
//! changed or deleted here, and, when changes go both ways, with the same on both sides.
//!
//! In some courses the user chooses which folders are synced, and chooses again, at any moment too. What
//! they delete here in a folder that is left out is not given up: the drive keeps it, and it comes again
//! with its folder ([`User::spared`]).
//!
//! The same with a drive of Google's kind ([`Cloud::google`]): with equal names, items in several folders,
//! documents that are pages here, ids of ours, a trash that takes a folder's content along, and no
//! request that keeps a change from overtaking another. There a document counts as content too: it is
//! lost when it goes to the trash without the user's word.
//!
//! And with files on demand ([`plain`]): a file that stands for a content of the drive counts as that content, as
//! long as its mark says which one. Programs open, write to and cut such files at any moment, the user wants some
//! kept, fetched or freed, and marks get lost.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "a test's helpers"
)]

use std::{
    any::Any,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{Read as _, Write as _},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard, mpsc},
    time::Duration,
};

use asya_drive_gdrive as google;
use asya_drive_local::Places;
use asya_drive_onedrive::{Partial, QuickXorHash, QuickXorHasher};
use asya_drive_state::{
    AccountKey, Answer, BaseKind, ConflictKey, ConflictRecord, ConflictStage, Cursor, Decided,
    DeltaItem, DeltaLink, DeltaPage, DriveId, DriveKey, Failure, HashKind, ItemId, ItemKind, Keep,
    PageLink, Pin, RemoteEntry, ResyncKind, RootKey, Store, Tombstone, Wish,
    fuzzing::{Crashed, Stop as StateStop, never_stopped, stop_after},
};
use asya_drive_sync::Limits;
use asya_drive_watch::{Depth, Place as Watched, Report, Scan, Update};
use proptest::prelude::*;
use tempfile::TempDir;
use tokio::{
    io::{AsyncWrite, AsyncWriteExt as _},
    runtime::Runtime,
    sync::watch,
};

use crate::{
    Database, KeepAnswer, Settings, Verdict, Writes, by_system,
    conflicts::{conflicts, keep_version},
    convert,
    drive::{
        CheckIn, Drive, DriveError, FetchError, Fetched, Known, Overtaken, Place, Recycled,
        Refusal, Relocation, Restored, Source, Upload, UploadProblem, UploadTo, Wanted, Wrote,
    },
    engine::{Message, Shared},
    issues::{Group, Issue},
    journal::Journal,
    one_drive::{self, look_and_recycle},
    view::{Answered, Done, LinkAnswer, Stop, Whose},
    worker::{Halt, Next, Parts, Worker},
};

use plain::{Marked, Plain};

const EIO: i32 = by_system::FAULT;
/// No such file, not allowed, busy, there already, no space, read only.
const REFUSALS: [i32; 6] = [2, 13, 16, 17, 28, 30];

const ROOT: &str = "root";
/// The step at which the drive is asked what is in a folder.
const LISTING: &str = "the drive is asked what is in a folder";
const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";

/// Numbers from a seed.
#[derive(Debug, Clone)]
struct Script(u64);

impl Script {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end.max(1) as u64) as usize
    }

    fn one_in(&mut self, chance: usize) -> bool {
        self.below(chance) == 0
    }
}

/// A content: its number first, so that a file says which one it is.
/// The number of an empty file of the drive. Here an empty file has none: it may be one whose mark was lost.
const NOTHING: usize = usize::MAX;

fn content(number: usize) -> Vec<u8> {
    if number == NOTHING {
        return Vec::new();
    }
    // Some are longer than one write.
    let length = if number.is_multiple_of(7) {
        9000
    } else {
        number % 5
    };
    format!("<{number}>{}", "x".repeat(length)).into_bytes()
}

/// The number of a page: another one for each document and each name of it, and no content's.
fn page_number(page: &[u8]) -> usize {
    let hash = page.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    (1 << 40) | (hash >> 25) as usize
}

fn is_page(bytes: &[u8]) -> bool {
    matches!(google::read_link_file(bytes), google::LinkCheck::Ours(_))
}

/// The page of the document `id` that Google calls `name`.
fn page(id: &str, name: &str) -> Vec<u8> {
    let id = google::ItemId::new(id).unwrap();
    google::link_file_content(google::NativeKind::Document, &id, name).into_bytes()
}

fn number_of(bytes: &[u8]) -> Option<usize> {
    if is_page(bytes) {
        return Some(page_number(bytes));
    }
    let end = bytes.iter().position(|byte| *byte == b'>')?;
    let number = std::str::from_utf8(bytes.get(1..end)?).ok()?.parse().ok()?;
    (content(number) == bytes).then_some(number)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    parent: String,
    name: String,
    /// `None` for a folder.
    content: Option<usize>,
    /// Every content it ever had.
    history: Vec<usize>,
    /// What the file held, and those before it, that was deleted from this place before this one was made
    /// there: whoever saves so makes a next version of it, and an engine takes it for that.
    follows: Vec<usize>,
    /// What is sent is not what is described.
    altered: bool,
    /// Whether the drive gives a hash.
    hashed: bool,
    changed: u64,
    /// Google's document: here it is a page, and its content is only there.
    is_document: bool,
    /// The other folders it is in.
    also_in: Vec<String>,
    /// When its content was changed.
    edited: u64,
}

impl Node {
    /// What it is called here.
    fn shown_name(&self) -> String {
        if self.is_document {
            google::link_file_name(&self.name)
        } else {
            self.name.clone()
        }
    }

    /// The tag of the content that is `at` this place of its history.
    fn tag(&self, at: usize) -> String {
        let content = self.history[at];
        // An old content that comes back is another version.
        match at {
            0 => format!("c{content}"),
            _ => format!("c{content}.{}", at + 1),
        }
    }
}

/// The drive takes names for one that differ in capitals, or in how a letter is composed.
fn clash(name: &str) -> String {
    name.replace("e\u{301}", "\u{e9}").to_lowercase()
}

const NAMES: [&str; 8] = ["a", "b", "c", "d.txt", "E", "e", "\u{e9}", "e\u{301}"];

/// What the drive does instead of its work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mood {
    Fine,
    Offline,
    Throttled,
    Fails,
    /// Breaks off after half of the content.
    Breaks,
    Differs,
    Later,
    StartAgain,
    Panics,
    /// Fine, but not at once.
    Slow,
    /// Stops in the middle of a file, until it is called off.
    Hangs,
    /// Does what is asked, and the answer never comes.
    Unheard,
    /// The connection ends, and an upload is still on its way: it is taken in when it
    /// [arrives](Cloud::arrives). Of other requests nothing is.
    Late,
    Full,
    Locked,
    /// The same, when it has a part of the file already.
    LockedLate,
    Forbids,
    /// Large files need a permission.
    NeedsPermission,
    /// The file holds malware.
    Malware,
}

impl Mood {
    /// What comes of a change that is not made.
    fn refusal(self) -> Option<Result<Refusal, DriveError>> {
        Some(match self {
            Self::Offline | Self::Late => Err(DriveError::Offline),
            Self::Throttled => Err(DriveError::Throttled(None)),
            Self::Fails => Err(DriveError::Failed("a fault".to_owned())),
            Self::Full => Ok(Refusal::QuotaFull),
            Self::Locked => Ok(Refusal::Locked),
            Self::Forbids => Ok(Refusal::NoPermission("It is read-only.".to_owned())),
            Self::NeedsPermission => Ok(Refusal::UploadPermission {
                problem: UploadProblem::AdminApproval,
                text: "Ask somebody.".to_owned(),
            }),
            Self::Malware => Ok(Refusal::Malware),
            _ => return None,
        })
    }
}

/// What was deleted there, as the feed tells it.
#[derive(Debug)]
struct Gone {
    id: String,
    node: Node,
    when: u64,
    /// Whether it went to the trash by itself, or with a folder; `None` when it is gone for good, or the
    /// drive does not tell of its trash.
    trashed: Option<bool>,
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools, reason = "each is a way of its own")]
struct Cloud {
    nodes: BTreeMap<String, Node>,
    gone: Vec<Gone>,
    clock: u64,
    next: usize,
    /// Of the requests that come; then it is fine.
    moods: Vec<Mood>,
    fetches: usize,
    /// How many bytes each fetch began with.
    began_at: Vec<u64>,
    /// What is there and missing in every listing.
    unlisted: BTreeSet<String>,
    /// What was moved into another folder at some time.
    relocated: BTreeSet<String>,
    /// Of these, what went with a folder without a word: whoever has not heard of the move before learns
    /// of it from a full listing alone.
    untold: BTreeSet<String>,
    /// Every content that was there at some time.
    ever: BTreeSet<usize>,
    /// The contents the engine deleted or replaced, and how.
    taken_away: Vec<(usize, &'static str)>,
    /// An upload that has not arrived yet, and its content.
    late: Option<(Upload, usize)>,
    /// The files the engine put into the bin.
    recycled: BTreeSet<String>,
    /// How often it was asked for an item.
    asked: usize,
    /// How many of the contents were looked at.
    checked: usize,
    /// It changes the files it takes in.
    alters: bool,
    /// The upload sessions begun, each with what it is for.
    sessions: BTreeMap<String, String>,
    /// How many there were.
    begun: usize,
    /// Files are sent without one.
    sessionless: bool,
    /// A folder's tag changes with what is in it.
    folder_tags: bool,
    /// How many transfers hang.
    hanging: usize,
    /// How many uploads went on with one.
    resumed: usize,
    /// How many files the engine uploaded.
    uploads: usize,
    /// It has no space for a larger file.
    space: u64,
    /// It is told the ids of what is new, and has given out this many.
    takes_ids: bool,
    given: usize,
    /// The ids that something had once.
    used: BTreeSet<String>,
    /// It is a drive of Google's kind.
    google: bool,
    /// What is in its trash, and whether it went there by itself.
    trash: BTreeMap<String, (Node, bool)>,
    /// What an engine put there.
    trashed_by_us: BTreeSet<String>,
    /// How often an engine ended, or took back, a folder's way to the trash: also one that only
    /// downloads by now does that, for what it had begun before.
    ended: usize,
    /// The documents a user wants to go.
    given_up: BTreeSet<String>,
    /// Its search does not find what came a moment ago.
    is_behind: bool,
    /// What is taken out of the trash while a folder above it is there comes into the top folder. Else it
    /// stays, and counts as gone with that folder. Google does not say which of the two it does.
    comes_out_alone: bool,
    /// What an engine's new version overtook: the file, and that version.
    overtaken: Vec<(String, usize)>,
    /// Several computers use it.
    is_shared: bool,
    /// It is the library of a site.
    library: Option<SiteLibrary>,
}

/// What a site's library does that no other drive does.
#[derive(Debug, Default)]
struct SiteLibrary {
    /// What the account may not see any more, as it is there. Its feed calls that gone.
    denied: BTreeMap<String, Node>,
    /// Those of them that it says it does not have, as SharePoint may, each with how often it says so before it says that
    /// the account may not see it.
    hidden: BTreeMap<String, usize>,
    /// What the feed calls gone though it is there.
    mistold: BTreeSet<String>,
    /// The folders into which the account may put nothing.
    refuses: BTreeSet<String>,
    /// The names it takes nowhere, for this account.
    picky: BTreeSet<String>,
    /// How often it refused something for one of these.
    refused: usize,
    /// The names of the files that a program writes to whenever they are sent.
    restless: BTreeSet<String>,
    /// It cannot be opened at all.
    closed: Option<DriveError>,
    /// Whoever uploads a file has it checked out.
    checks_out: bool,
    checked_out: BTreeSet<String>,
    /// The answer to an upload says so.
    tells_at_once: bool,
    /// What it says instead when it is asked whether a file is checked out.
    says_instead: Option<Result<Option<bool>, DriveError>>,
    /// Nothing can be checked in.
    keeps_out: bool,
    /// How often it was asked to check something in, and whether something is checked out.
    check_ins: usize,
    looks: usize,
}

impl Cloud {
    /// A new document of Google's.
    fn add_document(&mut self, parent: &str, name: &str, content: usize) -> String {
        let id = self.add(parent, name, Some(content));
        self.nodes.get_mut(&id).unwrap().is_document = true;
        id
    }

    /// When two names in a folder are one.
    fn key(&self, name: &str) -> String {
        if self.google {
            name.to_owned()
        } else {
            clash(name)
        }
    }

    /// The number of what is on the disk for the file `id`.
    fn shown(&self, id: &str) -> Option<usize> {
        let node = &self.nodes[id];
        if node.is_document {
            Some(page_number(&page(id, &node.name)))
        } else {
            node.content
        }
    }

    /// What is in the trash with the folder `id`, and did not go there by itself.
    fn along(&self, id: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut folders = vec![id.to_owned()];
        while let Some(folder) = folders.pop() {
            for (one, (node, by_itself)) in &self.trash {
                if node.parent == folder && !by_itself {
                    found.push(one.clone());
                    folders.push(one.clone());
                }
            }
        }
        found
    }

    /// Takes `id` out of the trash with what went there along with it; whether that is possible.
    fn bring_back(&mut self, id: &str) -> bool {
        if self.nodes.contains_key(id) {
            return true;
        }
        let Some((node, by_itself)) = self.trash.get(id).cloned() else {
            return false;
        };
        if !by_itself {
            return false;
        }
        if !self.is_folder(&node.parent) {
            if !self.comes_out_alone {
                let when = self.touch();
                self.trash.insert(id.to_owned(), (node.clone(), false));
                self.gone.push(Gone {
                    id: id.to_owned(),
                    node,
                    when,
                    trashed: Some(false),
                });
                return false;
            }
            self.trash.get_mut(id).unwrap().0.parent = ROOT.to_owned();
        }
        let mut all = self.along(id);
        all.push(id.to_owned());
        for one in all {
            let (mut node, _) = self.trash.remove(&one).unwrap();
            node.changed = self.touch();
            node.also_in.clear();
            self.nodes.insert(one, node);
        }
        self.trashed_by_us.remove(id);
        true
    }

    /// Whether what is known of an item is still so, but for its content.
    fn is_in_place(&self, known: &Known) -> bool {
        let now = self.describe(known.id.as_str());
        (known.parent == now.parent && known.also_in == now.also_in)
            && known.name.as_ref() == Some(&now.name)
    }

    /// The same of its content.
    fn has_content(&self, known: &Known) -> bool {
        let id = known.id.as_str();
        self.is_content_of(known, &self.nodes[id])
    }

    /// Whether `node`, wherever it is, has the content that is known of it.
    fn is_content_of(&self, known: &Known, node: &Node) -> bool {
        let now = self.describe_as(known.id.as_str(), node);
        match now.kind {
            ItemKind::Folder => true,
            ItemKind::File => known.ctag == now.ctag,
            _ => known.modified_ms == now.modified_ms,
        }
    }

    /// Somebody takes the file or document `id` away from this account, or deletes it for good.
    fn lose(&mut self, id: &str) {
        let node = self.nodes.remove(id).unwrap();
        let when = self.touch();
        self.gone.push(Gone {
            id: id.to_owned(),
            node,
            when,
            trashed: None,
        });
    }

    /// The library that this is.
    fn library(&mut self) -> &mut SiteLibrary {
        self.library.as_mut().expect("a library")
    }

    /// How often an engine finished on the drive what it had begun there before: also one that only downloads by now does that.
    fn finished(&self) -> usize {
        self.ended + self.library.as_ref().map_or(0, |library| library.check_ins)
    }

    /// Somebody takes the account's access to the item `id` away, with all that is in it.
    fn deny(&mut self, id: &str) {
        let inside: Vec<String> = self
            .nodes
            .keys()
            .filter(|one| self.inside(one, id))
            .cloned()
            .collect();
        for one in inside {
            let node = self.nodes[&one].clone();
            self.lose(&one);
            self.library().denied.insert(one, node);
        }
    }

    /// The same, and the library says that it does not have it. After it said so `times` times of one, it says the truth.
    fn hide(&mut self, id: &str, times: usize) {
        let before: BTreeSet<String> = self.library().denied.keys().cloned().collect();
        self.deny(id);
        let library = self.library();
        let lost = library.denied.keys().filter(|id| !before.contains(*id));
        let lost: Vec<String> = lost.cloned().collect();
        library
            .hidden
            .extend(lost.into_iter().map(|id| (id, times)));
    }

    /// The account may see again what it could not, as far as its folders are there.
    fn allow_all(&mut self) {
        self.library().hidden.clear();
        let mut left = std::mem::take(&mut self.library().denied);
        left.retain(|id, _| !self.nodes.contains_key(id));
        while let Some(id) = left
            .iter()
            .find(|(_, node)| self.is_folder(&node.parent) && !self.taken(&node.parent, &node.name))
            .map(|(id, _)| id.clone())
        {
            let mut node = left.remove(&id).unwrap();
            node.changed = self.touch();
            self.nodes.insert(id, node);
        }
        self.library().denied = left;
    }

    /// Whether the library does not let the account put something with this `name` into `folder`.
    fn is_refused_in(&mut self, folder: &str, name: &str) -> bool {
        let Some(library) = &mut self.library else {
            return false;
        };
        let refuses = library.refuses.contains(folder) || library.picky.contains(name);
        library.refused += usize::from(refuses);
        refuses
    }

    /// Whether something was made in the place of the item `id`, which is gone: what was here of it has a next version, wherever
    /// that is by now.
    fn is_followed(&self, id: &str) -> bool {
        let gone = self.gone.iter().filter(|gone| gone.id == id);
        gone.flat_map(|gone| &gone.node.history)
            .any(|had| self.nodes.values().any(|node| node.follows.contains(had)))
    }

    /// The file or document `id`, which is in the trash, is deleted for good.
    fn purge(&mut self, id: &str) {
        let (node, _) = self.trash.remove(id).unwrap();
        let when = self.touch();
        self.gone.push(Gone {
            id: id.to_owned(),
            node,
            when,
            trashed: None,
        });
    }

    /// What became of an item that an engine asked for the trash, and never heard an answer; `None` when
    /// it is not there.
    fn found_in_trash(&mut self, known: &Known, in_trash: &[ItemId]) -> Option<Recycled> {
        let id = known.id.as_str();
        if self.nodes.contains_key(id) {
            return None;
        }
        let Some((node, _)) = self.trash.get(id) else {
            return Some(Recycled::WasGone);
        };
        if !self.is_content_of(known, node) {
            self.ended += 1;
            if self.bring_back(id) {
                return Some(Recycled::Refused(Refusal::Changed));
            }
        }
        let end = self.after_trash(id, in_trash);
        Some(end.unwrap_or(Recycled::WasThere))
    }

    /// Before the engine's request to the trash: what it says without one.
    fn before_trash(&mut self, known: &Known, in_trash: &[ItemId]) -> Option<Recycled> {
        let id = known.id.as_str();
        if !self.nodes.contains_key(id) {
            return self.found_in_trash(known, in_trash);
        }
        if !self.is_in_place(known) || !known.also_in.is_empty() || !self.has_content(known) {
            return Some(Recycled::Refused(Refusal::Changed));
        }
        let mut inside = self.nodes.values().filter(|node| node.parent == id);
        let is_empty = self.is_behind || inside.next().is_none();
        (!is_empty).then_some(Recycled::HoldsMore)
    }

    /// The request.
    fn put_into_trash(&mut self, known: &Known) -> Recycled {
        let id = known.id.as_str();
        if !self.nodes.contains_key(id) {
            return Recycled::WasThere;
        }
        if !self.has_content(known) {
            // It would be taken out again at once.
            return Recycled::Refused(Refusal::Changed);
        }
        let node = &self.nodes[id];
        if let Some(content) = node.content {
            if !node.is_document {
                self.taken_away.push((content, "deleted"));
            } else if !self.given_up.remove(id) {
                self.taken_away.push((content, "deleted without a word"));
            }
        }
        self.ended += usize::from(node.content.is_none());
        self.recycled.insert(id.to_owned());
        self.remove(id);
        self.trashed_by_us.insert(id.to_owned());
        Recycled::Done
    }

    /// What the folder took along, when the drive finds that: the folder is taken out again, if that is
    /// possible.
    fn after_trash(&mut self, id: &str, in_trash: &[ItemId]) -> Option<Recycled> {
        let mut along = self.along(id);
        along.retain(|one| !in_trash.contains(&item_id(one)));
        if along.is_empty() || self.is_behind {
            return None;
        }
        self.ended += 1;
        Some(if self.bring_back(id) {
            Recycled::HoldsMore
        } else {
            Recycled::TookAlong(along.iter().map(|one| item_id(one)).collect())
        })
    }

    /// Something in `folder` is another now.
    fn stir(&mut self, folder: &str) {
        if self.folder_tags && self.nodes.contains_key(folder) {
            let changed = self.touch();
            self.nodes.get_mut(folder).unwrap().changed = changed;
        }
    }

    fn touch(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn add(&mut self, parent: &str, name: &str, content: Option<usize>) -> String {
        let id = format!("i{}", self.next);
        self.next += 1;
        self.add_as(&id, parent, name, content);
        id
    }

    fn add_as(&mut self, id: &str, parent: &str, name: &str, content: Option<usize>) {
        assert!(self.used.insert(id.to_owned()), "{id} is used twice");
        let changed = self.touch();
        self.ever.extend(content);
        let follows = self.gone.iter().rev().find(|gone| {
            let node = &gone.node;
            node.parent == parent && self.key(&node.name) == self.key(name)
        });
        let follows = follows
            .filter(|gone| content.is_some() && gone.node.content.is_some())
            .map(|gone| [&gone.node.follows[..], &gone.node.history].concat());
        self.nodes.insert(
            id.to_owned(),
            Node {
                parent: parent.to_owned(),
                name: name.to_owned(),
                content,
                history: content.into_iter().collect(),
                follows: follows.unwrap_or_default(),
                altered: false,
                hashed: true,
                changed,
                is_document: false,
                also_in: Vec::new(),
                edited: changed,
            },
        );
        self.stir(parent);
    }

    /// What there is of the item that a request makes with `id`, which it had before; `None` when nothing
    /// was ever made with it.
    fn made_before(&self, id: &str, is_it: impl Fn(&Node) -> bool) -> Option<Wrote> {
        if !self.used.contains(id) {
            return None;
        }
        Some(match self.nodes.get(id) {
            Some(node) if is_it(node) => self.done(id),
            _ => Wrote::Refused(Refusal::IdUsed),
        })
    }

    /// Makes something new, with the id it is to have when the drive takes one.
    fn make(&mut self, to: &Place, id: Option<&ItemId>, content: Option<usize>) -> String {
        assert_eq!(id.is_some(), self.takes_ids);
        let parent = to.folder.as_str();
        match id {
            Some(id) => {
                self.add_as(id.as_str(), parent, &to.name, content);
                id.as_str().to_owned()
            }
            None => self.add(parent, &to.name, content),
        }
    }

    fn edit(&mut self, id: &str, content: usize) {
        let changed = self.touch();
        self.ever.insert(content);
        let node = self.nodes.get_mut(id).unwrap();
        node.content = Some(content);
        node.history.push(content);
        (node.changed, node.edited) = (changed, changed);
        let parent = node.parent.clone();
        self.stir(&parent);
    }

    fn relocate(&mut self, id: &str, parent: &str, name: &str) {
        let changed = self.touch();
        let node = self.nodes.get_mut(id).unwrap();
        let before = std::mem::replace(&mut node.parent, parent.to_owned());
        (node.name, node.changed) = (name.to_owned(), changed);
        if before != parent {
            self.relocated.insert(id.to_owned());
        }
        let node = self.nodes.get_mut(id).unwrap();
        node.also_in.retain(|folder| folder != parent);
        self.stir(&before);
        self.stir(parent);
    }

    fn inside(&self, id: &str, folder: &str) -> bool {
        let mut at = id;
        loop {
            if at == folder {
                return true;
            }
            match self.nodes.get(at) {
                Some(node) => at = &node.parent,
                None => return false,
            }
        }
    }

    fn remove(&mut self, id: &str) {
        let when = self.touch();
        let parent = self.nodes[id].parent.clone();
        self.leave(id);
        let all: Vec<String> = self
            .nodes
            .keys()
            .filter(|one| self.inside(one, id))
            .cloned()
            .collect();
        if !self.google {
            let mut moved = self.relocated.iter().filter(|moved| *moved != id);
            let came = moved.any(|moved| all.contains(moved));
            // What is in a folder that was moved in came with it.
            let untold = all.iter().filter(|one| came && *one != id).cloned();
            self.untold.extend(untold.collect::<Vec<_>>());
        }
        for one in all {
            let node = self.nodes.remove(&one).unwrap();
            // As a personal drive: only the folder is reported.
            let by_itself = one == id;
            if self.google {
                self.trash.insert(one.clone(), (node.clone(), by_itself));
            }
            if self.google || by_itself {
                self.gone.push(Gone {
                    id: one,
                    node,
                    when,
                    trashed: self.google.then_some(by_itself),
                });
            }
        }
        self.stir(&parent);
    }

    /// The folder `id` is about to go: what is in another one too stays there.
    fn leave(&mut self, id: &str) {
        let several = self
            .nodes
            .iter()
            .filter(|(_, node)| !node.also_in.is_empty());
        let several: Vec<String> = several.map(|(one, _)| one.clone()).collect();
        for one in several.into_iter().filter(|one| one != id) {
            let node = &self.nodes[&one];
            let folders = std::iter::once(&node.parent).chain(&node.also_in);
            let mut left: Vec<String> = folders
                .filter(|folder| !self.inside(folder, id))
                .cloned()
                .collect();
            if left.is_empty() || left.len() == node.also_in.len() + 1 {
                continue;
            }
            let changed = self.touch();
            let node = self.nodes.get_mut(&one).unwrap();
            node.parent = left.remove(0);
            (node.also_in, node.changed) = (left, changed);
        }
    }

    fn taken(&self, parent: &str, name: &str) -> bool {
        self.named(parent, name).is_some()
    }

    /// Who has the name `name` in `parent`, as the drive compares names, and here.
    fn named(&self, parent: &str, name: &str) -> Option<String> {
        let mut nodes = self.nodes.iter();
        nodes
            .find(|(_, node)| {
                (node.parent == parent || node.also_in.iter().any(|folder| folder == parent))
                    && self.key(&node.shown_name()) == self.key(name)
            })
            .map(|(id, _)| id.clone())
    }

    fn is_folder(&self, id: &str) -> bool {
        let node = self.nodes.get(id);
        id == ROOT || node.is_some_and(|node| node.content.is_none())
    }

    fn done(&self, id: &str) -> Wrote {
        Wrote::Done(Box::new(self.describe(id)))
    }

    fn make_folder(&mut self, to: &Place, id: Option<&ItemId>) -> Wrote {
        let parent = to.folder.as_str();
        let is_it = |node: &Node| node.content.is_none();
        if let Some(end) = id.and_then(|id| self.made_before(id.as_str(), is_it)) {
            return end;
        }
        if !self.is_folder(parent) {
            return Wrote::Refused(Refusal::Changed);
        }
        match self.named(parent, &to.name) {
            // With an id of its own the new folder is another one.
            Some(taken)
                if id.is_none() && self.nodes[&taken].name == to.name && self.is_folder(&taken) =>
            {
                self.done(&taken)
            }
            Some(_) => Wrote::Refused(Refusal::NameTaken),
            None if self.is_refused_in(parent, &to.name) => {
                Wrote::Refused(Refusal::NoPermission("Access denied.".to_owned()))
            }
            None => {
                let id = self.make(to, id, None);
                self.done(&id)
            }
        }
    }

    /// The same for a drive of Google's kind, which compares the place and not the content.
    fn move_googles(&mut self, known: &Known, to: &Relocation) -> Wrote {
        let id = known.id.as_str();
        let Some(node) = self.nodes.get(id) else {
            return Wrote::Refused(Refusal::Changed);
        };
        let folder = to.folder.as_ref().or(known.parent.as_ref()).unwrap();
        let parent = folder.as_str().to_owned();
        let shown = to.name.clone().or_else(|| known.name.clone()).unwrap();
        let name = if node.is_document {
            match google::document_name(&shown) {
                Some(name) => name.to_owned(),
                None => return Wrote::Refused(Refusal::NameNotAllowed(None)),
            }
        } else {
            shown.clone()
        };
        // One in several folders is in this one too, and has the name in all of them.
        let is_in_it = node.parent == parent || node.also_in.contains(&parent);
        if !(is_in_it && node.name == name) {
            let is_in_several = !node.also_in.is_empty();
            if !self.is_in_place(known) || is_in_several && !is_in_it || !self.is_folder(&parent) {
                return Wrote::Refused(Refusal::Changed);
            }
            if self.inside(&parent, id) {
                return Wrote::Refused(Refusal::Rejected("Into itself.".to_owned()));
            }
            if self.named(&parent, &shown).is_some_and(|other| other != id) {
                return Wrote::Refused(Refusal::NameTaken);
            }
            // Another name for it is a new name in all of them.
            let parent = if is_in_several {
                self.nodes[id].parent.clone()
            } else {
                parent
            };
            self.relocate(id, &parent, &name);
        }
        let now = Box::new(self.describe(id));
        if now.kind == ItemKind::File && now.ctag != known.ctag {
            Wrote::Altered(now)
        } else {
            Wrote::Done(now)
        }
    }

    fn move_item(&mut self, known: &Known, to: &Relocation) -> Wrote {
        if self.google {
            return self.move_googles(known, to);
        }
        let id = known.id.as_str();
        let Some(node) = self.nodes.get(id) else {
            return Wrote::Refused(Refusal::Changed);
        };
        let parent = to
            .folder
            .as_ref()
            .map_or(node.parent.as_str(), ItemId::as_str);
        let (parent, name) = (
            parent.to_owned(),
            to.name.clone().unwrap_or_else(|| node.name.clone()),
        );
        let now = self.describe(id);
        if now.etag != known.etag {
            if (&node.parent, &node.name) != (&parent, &name) {
                return Wrote::Refused(Refusal::Changed);
            }
            return if now.ctag == known.ctag {
                self.done(id)
            } else {
                Wrote::Altered(Box::new(now))
            };
        }
        if !self.is_folder(&parent) {
            return Wrote::Refused(Refusal::Changed);
        }
        if self.inside(&parent, id) {
            return Wrote::Refused(Refusal::Rejected("Into itself.".to_owned()));
        }
        if self.named(&parent, &name).is_some_and(|other| other != id) {
            return Wrote::Refused(Refusal::NameTaken);
        }
        self.relocate(id, &parent, &name);
        self.done(id)
    }

    fn take_in(&mut self, upload: &Upload, number: usize) -> Wrote {
        if upload.size > self.space {
            return Wrote::Refused(Refusal::QuotaFull);
        }
        let folder = match &upload.to {
            UploadTo::New { place, .. } => {
                Some((place.folder.as_str().to_owned(), place.name.clone()))
            }
            UploadTo::Replace(known) => {
                let node = self.nodes.get(known.id.as_str());
                node.map(|node| (node.parent.clone(), node.name.clone()))
            }
        };
        if folder.is_some_and(|(folder, name)| self.is_refused_in(&folder, &name)) {
            return Wrote::Refused(Refusal::NoPermission("Access denied.".to_owned()));
        }
        let id = match &upload.to {
            UploadTo::New { place: to, id } => {
                let parent = to.folder.as_str();
                let is_it = |node: &Node| node.content == Some(number) && !node.altered;
                let before = id.as_ref();
                if let Some(end) = before.and_then(|id| self.made_before(id.as_str(), is_it)) {
                    return end;
                }
                if !self.is_folder(parent) {
                    return Wrote::Refused(Refusal::Changed);
                }
                if let Some(taken) = self.named(parent, &to.name) {
                    let node = &self.nodes[&taken];
                    return if id.is_none() && node.name == to.name && is_it(node) {
                        self.done(&taken)
                    } else {
                        Wrote::Refused(Refusal::NameTaken)
                    };
                }
                self.make(to, id.as_ref(), Some(number))
            }
            UploadTo::Replace(known) => {
                let id = known.id.as_str().to_owned();
                let Some(before) = self.nodes.get(&id).and_then(|node| node.content) else {
                    return Wrote::Refused(Refusal::Changed);
                };
                if before == number {
                    return self.done(&id);
                }
                let is_known = self.describe(&id).ctag == known.ctag;
                if !is_known && !self.google {
                    return Wrote::Refused(Refusal::Changed);
                }
                self.edit(&id, number);
                if is_known {
                    self.taken_away.push((before, "replaced"));
                } else {
                    // Somebody saved it since the drive was looked at ([`Fake::upload`]).
                    self.overtaken.push((id.clone(), before));
                }
                self.nodes.get_mut(&id).unwrap().altered = false;
                id
            }
        };
        self.uploads += 1;
        let mut is_told = false;
        if let Some(library) = self.library.as_mut().filter(|library| library.checks_out) {
            library.checked_out.insert(id.clone());
            is_told = library.tells_at_once;
        }
        self.nodes.get_mut(&id).unwrap().altered |= self.alters;
        let entry = Box::new(self.describe(&id));
        match (is_told, self.alters) {
            (true, is_altered) => Wrote::CheckedOut { entry, is_altered },
            (false, true) => Wrote::Altered(entry),
            (false, false) => Wrote::Done(entry),
        }
    }

    /// The upload that was on its way arrives, and nobody hears the answer.
    fn arrives(&mut self) -> Wrote {
        let (upload, number) = self.late.take().expect("an upload on its way");
        self.take_in(&upload, number)
    }

    fn recycle(&mut self, known: &Known) -> Recycled {
        let id = known.id.as_str();
        if !self.nodes.contains_key(id) {
            return Recycled::Done;
        }
        if self.describe(id).etag != known.etag {
            return Recycled::Refused(Refusal::Changed);
        }
        let files: Vec<(String, usize)> = self
            .nodes
            .iter()
            .filter(|(one, _)| self.inside(one, id))
            .filter_map(|(one, node)| Some((one.clone(), node.content?)))
            .collect();
        for (one, content) in files {
            self.taken_away.push((content, "deleted"));
            self.recycled.insert(one);
        }
        self.remove(id);
        Recycled::Done
    }

    /// When the item `id` went the last time, if it ever did.
    fn gone_since(&self, id: &str) -> Option<u64> {
        let mut gone = self.gone.iter().rev();
        gone.find(|gone| gone.id == id).map(|gone| gone.when)
    }

    /// Whether a file has, or had, the content `number` that no engine put into the bin.
    fn has_version(&self, number: usize) -> bool {
        let gone = self.gone.iter().map(|gone| (&gone.id, &gone.node));
        let gone = gone.filter(|(id, _)| !self.recycled.contains(*id));
        let mut files = self.nodes.iter().chain(gone);
        files.any(|(_, node)| node.history.contains(&number))
    }

    /// Whether a file has, or had, the content `number` after one of `earlier`, also when it was saved as a new
    /// file in the place of a deleted one: whoever moved the file with that one has this one in it by now, once
    /// the engine brought it.
    fn is_later(&self, number: usize, earlier: &BTreeSet<usize>) -> bool {
        self.nodes.values().any(|node| {
            let versions = node.follows.iter().chain(&node.history);
            let mut before = versions.take_while(|&&at| at != number);
            node.history.contains(&number) && before.any(|at| earlier.contains(at))
        })
    }

    /// The content that the item `id` has, or had, in the version `version` ([`RemoteItem::version`]).
    ///
    /// [`RemoteItem::version`]: asya_drive_sync::RemoteItem::version
    fn number_of_version(&self, id: &str, version: &str) -> Option<usize> {
        let gone = self.gone.iter().rev().filter(|gone| gone.id == id);
        let trashed = self.trash.get(id).map(|(node, _)| node);
        let nodes = self.nodes.get(id).into_iter().chain(trashed);
        let mut nodes = nodes.chain(gone.map(|gone| &gone.node));
        nodes.find_map(|node| {
            let mut history = node.history.iter().enumerate().rev();
            let is_it = |at: usize, number: usize| {
                // What is described may be more than what is sent.
                let described = [content(number), [&content(number)[..], b"!"].concat()];
                let hashes = described.map(|bytes| QuickXorHash::of(&bytes).to_string());
                hashes.iter().any(|hash| version == format!("hash:{hash}"))
                    || version == format!("ctag:{}", node.tag(at))
            };
            let found = history.find(|(at, number)| is_it(*at, **number));
            found.map(|(_, number)| *number)
        })
    }

    /// What is where, by path: a file's content, or that it is a folder.
    fn map(&self) -> BTreeMap<PathBuf, Option<usize>> {
        let ids = self.nodes.keys();
        ids.map(|id| (self.path(id), self.shown(id))).collect()
    }

    fn describe(&self, id: &str) -> RemoteEntry {
        self.describe_as(id, &self.nodes[id])
    }

    fn describe_as(&self, id: &str, node: &Node) -> RemoteEntry {
        let bytes = node.content.map(content);
        let described = |bytes: &Vec<u8>| {
            if node.altered {
                [bytes.as_slice(), b"!"].concat()
            } else {
                bytes.clone()
            }
        };
        let bytes = bytes.as_ref().map(described);
        let bytes = if node.is_document {
            Some(page(id, &node.name))
        } else {
            bytes
        };
        let modified = if self.google {
            node.edited
        } else {
            node.changed
        };
        RemoteEntry {
            id: item_id(id),
            parent: Some(item_id(&node.parent)),
            also_in: node.also_in.iter().map(|folder| item_id(folder)).collect(),
            name: node.shown_name(),
            kind: if node.is_document {
                ItemKind::Document
            } else if bytes.is_some() {
                ItemKind::File
            } else {
                ItemKind::Folder
            },
            size: bytes.as_ref().map(|bytes| bytes.len() as u64),
            hash: bytes
                .as_ref()
                .filter(|_| node.hashed)
                .map(|bytes| QuickXorHash::of(bytes).to_string()),
            etag: Some(format!("e{}", node.changed)),
            ctag: (node.content.is_some() && !node.is_document)
                .then(|| node.tag(node.history.len() - 1)),
            modified_ms: Some(1_600_000_000_123 + modified as i64 * 1000),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        let mut names = Vec::new();
        let mut at = id;
        while let Some(node) = self.nodes.get(at) {
            names.push(node.shown_name());
            at = &node.parent;
        }
        names.iter().rev().collect()
    }

    /// Where it is in each folder it is in, the first one first.
    fn places(&self, id: &str) -> Vec<PathBuf> {
        let node = &self.nodes[id];
        let others = node.also_in.iter();
        let others = others.map(|folder| self.path(folder).join(node.shown_name()));
        std::iter::once(self.path(id)).chain(others).collect()
    }
}

fn item_id(id: &str) -> ItemId {
    ItemId::new(id).unwrap()
}

/// The drive as the engine reaches it.
#[derive(Debug, Clone)]
struct Fake(Arc<Mutex<Cloud>>);

impl Fake {
    fn cloud(&self) -> MutexGuard<'_, Cloud> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn mood(&self) -> Mood {
        self.cloud().moods.pop().unwrap_or(Mood::Fine)
    }

    /// Does `work`, and whatever can happen before and after it.
    async fn change<T>(
        &self,
        refused: impl FnOnce(Refusal) -> T,
        work: impl FnOnce(&mut Cloud) -> T,
    ) -> Result<T, DriveError> {
        let mood = self.mood();
        if let Some(why) = mood.refusal() {
            return why.map(refused);
        }
        if mood == Mood::Slow {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let done = work(&mut self.cloud());
        // It is done, and here the program may end, or the connection.
        let heard = crate::step("the drive did it");
        if mood == Mood::Unheard || heard.is_err() {
            return Err(DriveError::Offline);
        }
        Ok(done)
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "a drive in memory has nothing to wait for"
)]
impl Drive for Fake {
    type Hash = QuickXorHasher;
    type Partial = Partial;

    fn service(&self) -> &'static str {
        "The drive"
    }

    fn takes_name(&self, name: &[u8], is_folder: bool, _: bool) -> bool {
        self.cloud().google || one_drive::takes_name(name, is_folder, false)
    }

    fn name_key(&self, name: &str) -> String {
        if self.cloud().google {
            name.to_owned()
        } else {
            one_drive::name_key(name)
        }
    }

    fn names_repeat(&self) -> bool {
        self.cloud().google
    }

    fn page_limit(&self) -> Option<usize> {
        self.cloud().google.then_some(google::MAX_LINK_FILE)
    }

    fn page_in(&self, content: &[u8]) -> Option<ItemId> {
        match google::read_link_file(content) {
            google::LinkCheck::Ours(target) => Some(item_id(target.id.as_str())),
            _ => None,
        }
    }

    fn fits_page(&self, name: &[u8]) -> bool {
        std::str::from_utf8(name).is_ok_and(|name| google::document_name(name).is_some())
    }

    fn trashes_each(&self) -> bool {
        self.cloud().google
    }

    fn hides_lost_access(&self) -> bool {
        self.cloud().google
    }

    fn can_overtake(&self) -> bool {
        self.cloud().google
    }

    fn is_library(&self) -> bool {
        self.cloud().library.is_some()
    }

    async fn reach(&self) -> Result<(), DriveError> {
        if let Some(Err(error)) = self.mood().refusal() {
            return Err(error);
        }
        self.cloud().library().closed.clone().map_or(Ok(()), Err)
    }

    async fn is_checked_out(&self, item: &ItemId) -> Result<Option<bool>, DriveError> {
        if let Some(Err(error)) = self.mood().refusal() {
            return Err(error);
        }
        let mut cloud = self.cloud();
        let library = cloud.library();
        library.looks += 1;
        if let Some(said) = &library.says_instead {
            return said.clone();
        }
        let is_out = library.checked_out.contains(item.as_str());
        if !cloud.nodes.contains_key(item.as_str()) {
            return Err(DriveError::Failed("itemNotFound".to_owned()));
        }
        Ok(Some(is_out))
    }

    async fn check_in(&self, item: &ItemId) -> Result<CheckIn, DriveError> {
        let refused = |_| CheckIn::Refused(None);
        self.change(refused, |cloud| {
            cloud.library().check_ins += 1;
            if !cloud.nodes.contains_key(item.as_str()) {
                return CheckIn::Gone;
            }
            if cloud.library().keeps_out {
                return CheckIn::Refused(Some("A column is empty.".to_owned()));
            }
            if cloud.library().checked_out.remove(item.as_str()) {
                // Its tag is another one from now on.
                let changed = cloud.touch();
                cloud.nodes.get_mut(item.as_str()).unwrap().changed = changed;
            }
            CheckIn::Done
        })
        .await
    }

    async fn ask(&self, item: &ItemId) -> Result<Answer, DriveError> {
        self.cloud().asked += 1;
        match self.mood() {
            Mood::Offline => return Err(DriveError::Offline),
            Mood::Throttled => return Err(DriveError::Throttled(None)),
            Mood::Fails => return Err(DriveError::Failed("a fault".to_owned())),
            Mood::Slow => tokio::time::sleep(Duration::from_millis(300)).await,
            _ => {}
        }
        let mut cloud = self.cloud();
        let is_there = cloud.nodes.contains_key(item.as_str());
        if let Some(library) = &mut cloud.library {
            let left = library.hidden.get_mut(item.as_str());
            let is_hidden = left.is_some_and(|left| {
                let is_hidden = *left > 0;
                *left = left.saturating_sub(1);
                is_hidden
            });
            match &library.closed {
                // As SharePoint says it of everything in it then.
                Some(DriveError::LibraryClosed) => {
                    return Err(DriveError::NoAccess("accessDenied".to_owned()));
                }
                Some(_) => return Ok(Answer::NotFound),
                None if library.denied.contains_key(item.as_str()) && !is_there && !is_hidden => {
                    return Err(DriveError::NoAccess("accessDenied".to_owned()));
                }
                None => {}
            }
        }
        Ok(if cloud.nodes.contains_key(item.as_str()) {
            Answer::Item(DeltaItem::Present(cloud.describe(item.as_str())))
        } else if let Some((node, _)) = cloud.trash.get(item.as_str()) {
            Answer::Item(in_trash(item.as_str(), node, None))
        } else {
            Answer::NotFound
        })
    }

    async fn fetch<W>(
        &self,
        Wanted { file: wanted, .. }: &Wanted,
        partial: &mut Partial,
        writer: &mut W,
        mut progress: impl FnMut(u64) + Send,
        off: impl Future<Output = ()> + Send,
    ) -> Result<Fetched, FetchError>
    where
        W: AsyncWrite + Unpin + Send,
    {
        let mood = self.mood();
        match mood {
            Mood::Offline => return Err(DriveError::Offline.into()),
            Mood::Throttled => return Err(DriveError::Throttled(None).into()),
            Mood::Fails => return Err(DriveError::Failed("a fault".to_owned()).into()),
            Mood::Differs => return Err(FetchError::Differs { try_later: false }),
            Mood::Later => return Err(FetchError::Differs { try_later: true }),
            Mood::StartAgain => return Err(FetchError::StartAgain),
            Mood::Malware => return Err(FetchError::Malware),
            Mood::Panics => panic!("a fault in the program"),
            _ => {}
        }
        let bytes = {
            let mut cloud = self.cloud();
            cloud.fetches += 1;
            cloud.began_at.push(partial.received());
            let version = |cloud: &Cloud| {
                let entry = cloud.describe(wanted.id.as_str());
                (entry.size, entry.ctag)
            };
            let node = cloud.nodes.get(wanted.id.as_str());
            if node.is_some_and(|node| node.is_document) {
                let page = page(wanted.id.as_str(), &node.unwrap().name);
                if Some(QuickXorHash::of(&page).to_string()) != wanted.hash {
                    return Err(FetchError::Changed);
                }
                page
            } else {
                if node.is_none() || version(&cloud) != (wanted.size, wanted.ctag.clone()) {
                    return Err(FetchError::Changed);
                }
                content(cloud.nodes[wanted.id.as_str()].content.unwrap())
            }
        };
        let from = partial.received() as usize;
        if from > bytes.len() {
            return Err(FetchError::StartAgain);
        }
        let rest = &bytes[from..];
        let sent = if matches!(mood, Mood::Breaks | Mood::Hangs) {
            &rest[..rest.len() / 2]
        } else {
            rest
        };
        for piece in sent.chunks(4000) {
            writer
                .write_all(piece)
                .await
                .map_err(|_| FetchError::Write)?;
            progress(from as u64 + piece.len() as u64);
        }
        if matches!(mood, Mood::Breaks | Mood::Hangs) {
            // Whoever goes on goes on from here.
            let mut written = QuickXorHasher::default();
            written.update(&bytes[..from + sent.len()]);
            *partial = Partial::from_written(written);
        }
        if mood == Mood::Hangs {
            self.cloud().hanging += 1;
            off.await;
            return Err(FetchError::Cancelled);
        }
        if mood == Mood::Breaks {
            return Err(FetchError::Interrupted);
        }
        Ok(Fetched {
            size: bytes.len() as u64,
            hash: QuickXorHash::of(&bytes).to_string(),
        })
    }

    async fn children(&self, folder: &ItemId) -> Result<Option<Vec<DeltaItem>>, DriveError> {
        // Between the answer and what follows from it nobody comes in these tests: that is the time
        // no request to the drive can close.
        if crate::step(LISTING).is_err() {
            return Err(DriveError::Offline);
        }
        if let Some(Err(error)) = self.mood().refusal() {
            return Err(error);
        }
        let cloud = self.cloud();
        if !cloud.is_folder(folder.as_str()) {
            return Ok(None);
        }
        let is_in = |parent: &String| parent == folder.as_str();
        let inside = cloud
            .nodes
            .iter()
            .filter(|(_, node)| is_in(&node.parent) || node.also_in.iter().any(is_in));
        Ok(Some(
            inside
                .map(|(id, _)| DeltaItem::Present(cloud.describe(id)))
                .collect(),
        ))
    }

    async fn new_id(&self) -> Result<Option<ItemId>, DriveError> {
        let mut cloud = self.cloud();
        if !cloud.takes_ids {
            return Ok(None);
        }
        cloud.given += 1;
        Ok(Some(item_id(&format!("own{}", cloud.given))))
    }

    async fn create_folder(&self, to: &Place, id: Option<&ItemId>) -> Result<Wrote, DriveError> {
        self.change(Wrote::Refused, |cloud| cloud.make_folder(to, id))
            .await
    }

    async fn relocate(&self, item: &Known, to: &Relocation) -> Result<Wrote, DriveError> {
        let work = |cloud: &mut Cloud| cloud.move_item(item, to);
        self.change(Wrote::Refused, work).await
    }

    async fn recycle(
        &self,
        item: &Known,
        contents: &[Known],
        in_trash: &[ItemId],
    ) -> Result<Recycled, DriveError> {
        if self.cloud().google {
            return self.trash(item, in_trash);
        }
        let request = || {
            self.change(Recycled::Refused, move |cloud: &mut Cloud| {
                // What is in a folder comes before it.
                for (at, one) in contents.iter().enumerate() {
                    let node = cloud.nodes.get(one.id.as_str());
                    let parent = node.map(|node| node.parent.as_str());
                    let mut before = contents[..at].iter();
                    assert!(!before.any(|other| Some(other.id.as_str()) == parent));
                }
                cloud.recycle(item)
            })
        };
        look_and_recycle(self, item, contents, request).await
    }

    async fn look_in_trash(
        &self,
        item: &Known,
        in_trash: &[ItemId],
    ) -> Result<Option<Recycled>, DriveError> {
        if let Some(Err(error)) = self.mood().refusal() {
            return Err(error);
        }
        let mut cloud = self.cloud();
        Ok(cloud.found_in_trash(item, in_trash))
    }

    async fn restore(&self, item: &ItemId) -> Result<Restored, DriveError> {
        let id = item.as_str();
        let work = |cloud: &mut Cloud| {
            cloud.ended += 1;
            if cloud.bring_back(id) {
                Restored::Done(Box::new(cloud.describe(id)))
            } else if !cloud.trash.contains_key(id) {
                Restored::Gone
            } else {
                Restored::Not
            }
        };
        self.change(|_| Restored::Not, work).await
    }

    async fn overtaken(
        &self,
        file: &ItemId,
        known: &str,
        ours: &str,
    ) -> Result<Overtaken, DriveError> {
        if let Some(Err(error)) = self.mood().refusal() {
            return Err(error);
        }
        let cloud = self.cloud();
        let node = cloud.nodes.get(file.as_str());
        let node = node.or_else(|| cloud.trash.get(file.as_str()).map(|(node, _)| node));
        let Some(node) = node else {
            return Ok(Overtaken::NotKnown);
        };
        let at = |tag: &str| (0..node.history.len()).position(|at| node.tag(at) == tag);
        Ok(match (at(known), at(ours)) {
            (Some(known), Some(ours)) if ours > known + 1 => Overtaken::Somebody,
            (Some(_), Some(_)) => Overtaken::Nobody,
            _ => Overtaken::NotKnown,
        })
    }

    async fn upload<S: Source>(
        &self,
        upload: &Upload,
        session: Option<&str>,
        source: &Arc<S>,
        keep: &(dyn Fn(Option<&str>) + Send + Sync),
        sent: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Wrote, DriveError> {
        let content = (upload.size, &upload.hash, upload.modified_ms);
        // A rename there does not end a session.
        let describes = match &upload.to {
            UploadTo::New { place, .. } => format!("{place:?} {content:?}"),
            UploadTo::Replace(item) => format!("{:?} {:?} {content:?}", item.id, item.ctag),
        };
        let mood = self.cloud().moods.last().copied().unwrap_or(Mood::Fine);
        if let Some(why) = mood.refusal().filter(|_| mood != Mood::Late) {
            self.mood();
            return why.map(Wrote::Refused);
        }
        let (now, is_over) = {
            let mut cloud = self.cloud();
            let of = session.and_then(|session| cloud.sessions.get(session).cloned());
            if let Some(of) = of {
                assert_eq!(of, describes, "a session of another upload");
                cloud.resumed += 1;
                (session.map(str::to_owned), false)
            } else if cloud.sessionless {
                (None, session.is_some())
            } else {
                let new = format!("session {}", cloud.begun);
                cloud.begun += 1;
                cloud.sessions.insert(new.clone(), describes);
                (Some(new), session.is_some())
            }
        };
        if is_over {
            keep(None);
        }
        if let Some(session) = &now {
            keep(Some(session));
        }
        // What cannot be kept ends the upload before anything is sent.
        tokio::task::yield_now().await;
        let mut bytes = vec![0; upload.size as usize];
        let half = bytes.len() / 2;
        let (first, second) = bytes.split_at_mut(half);
        if source.read_exact_at(first, 0).is_err() {
            return Ok(Wrote::Refused(Refusal::LocalChanged));
        }
        sent(half as u64);
        if mood == Mood::Breaks || crate::step("the drive has a part").is_err() {
            self.mood();
            return Err(DriveError::Offline);
        }
        if mood == Mood::Hangs {
            self.mood();
            self.cloud().hanging += 1;
            std::future::pending::<()>().await;
        }
        if mood == Mood::LockedLate {
            self.mood();
            return Ok(Wrote::Refused(Refusal::Locked));
        }
        let is_restless = match (&upload.to, &self.cloud().library) {
            (UploadTo::New { place, .. }, Some(library)) => library.restless.contains(&place.name),
            _ => false,
        };
        if is_restless
            || source.read_exact_at(second, half as u64).is_err()
            || QuickXorHash::of(&bytes).to_string() != upload.hash
        {
            self.mood();
            return Ok(Wrote::Refused(Refusal::LocalChanged));
        }
        let number = number_of(&bytes).expect("a content of ours");
        assert!(!is_page(&bytes), "a page is no file of the drive");
        if mood == Mood::Late {
            self.mood();
            self.cloud().late = Some((upload.clone(), number));
            return Err(DriveError::Offline);
        }
        let is_google = self.cloud().google;
        if let UploadTo::Replace(known) = &upload.to
            && is_google
        {
            {
                let cloud = self.cloud();
                let is_there = cloud.nodes.contains_key(known.id.as_str());
                if !is_there || !cloud.has_content(known) {
                    let node = cloud.nodes.get(known.id.as_str());
                    if node.is_none_or(|node| node.content != Some(number)) {
                        return Ok(Wrote::Refused(Refusal::Changed));
                    }
                }
            }
            // No request closes this moment.
            if crate::step("the drive looked at the file").is_err() {
                return Err(DriveError::Offline);
            }
        }
        self.change(Wrote::Refused, |cloud| cloud.take_in(upload, number))
            .await
    }
}

impl Fake {
    /// Google's trash, as `crates/gdrive` uses it.
    fn trash(&self, item: &Known, in_trash: &[ItemId]) -> Result<Recycled, DriveError> {
        let mood = self.mood();
        if let Some(why) = mood.refusal() {
            return why.map(Recycled::Refused);
        }
        let end = self.cloud().before_trash(item, in_trash);
        if let Some(end) = end {
            return Ok(end);
        }
        // Whatever comes now goes along.
        let offline = |_| DriveError::Offline;
        crate::step("the drive looked into the folder").map_err(offline)?;
        let end = self.cloud().put_into_trash(item);
        crate::step("the drive did it").map_err(offline)?;
        if mood == Mood::Unheard {
            return Err(DriveError::Offline);
        }
        if end != Recycled::Done {
            return Ok(end);
        }
        let took = self.cloud().after_trash(item.id.as_str(), &[]);
        Ok(took.unwrap_or(end))
    }
}

/// What is left of `node`.
fn tombstone(id: &str, node: &Node) -> Tombstone {
    Tombstone {
        id: item_id(id),
        parent: Some(item_id(&node.parent)),
        name: Some(node.shown_name()),
        kind: None,
    }
}

/// The same when it is in the trash, where it went by itself or with a folder, if that is known.
fn in_trash(id: &str, node: &Node, by_itself: Option<bool>) -> DeltaItem {
    let kind = if node.is_document {
        ItemKind::Document
    } else if node.content.is_some() {
        ItemKind::File
    } else {
        ItemKind::Folder
    };
    let item = Tombstone {
        kind: Some(kind),
        ..tombstone(id, node)
    };
    DeltaItem::Trashed { item, by_itself }
}

/// What the engine knows to be here in folders that are left out, by the inodes it has written down.
#[derive(Debug, Default)]
struct LeftOut {
    folders: BTreeSet<u64>,
    files: BTreeSet<u64>,
}

impl LeftOut {
    fn of(database: &Database, drive: DriveKey, root: RootKey) -> Self {
        let store = database.store();
        let mut inside: BTreeSet<ItemId> = store
            .tree(drive)
            .exclusions()
            .unwrap()
            .into_iter()
            .collect();
        let mut left = Self::default();
        if inside.is_empty() {
            return left;
        }
        let items = store.base_items(root).unwrap();
        loop {
            let more: Vec<ItemId> = items
                .iter()
                .filter(|item| !inside.contains(&item.id) && inside.contains(&item.parent))
                .map(|item| item.id.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            inside.extend(more);
        }
        for item in items.iter().filter(|item| inside.contains(&item.id)) {
            let kind = match item.kind {
                BaseKind::Folder => &mut left.folders,
                BaseKind::File => &mut left.files,
            };
            kind.insert(item.local.identity.inode);
        }
        left
    }

    /// The contents at and below `path` that are in such a folder, there and as the engine knows it, each
    /// with its name's [`place_key`]. `number` says which one a file has, or stands for.
    fn below(&self, path: &Path, number: impl Fn(&Path) -> Option<usize>) -> Vec<(usize, String)> {
        if self.files.is_empty() {
            return Vec::new();
        }
        let is_one = |inodes: &BTreeSet<u64>, path: &Path| {
            by_system::number(path).is_ok_and(|number| inodes.contains(&number))
        };
        let mut paths = vec![path.to_owned()];
        below(path, &mut paths);
        paths.retain(|path| {
            is_one(&self.files, path)
                && path
                    .ancestors()
                    .skip(1)
                    .any(|folder| is_one(&self.folders, folder))
        });
        let numbers = paths
            .iter()
            .filter_map(|path| Some((number(path)?, place_key(path))));
        numbers.collect()
    }
}

/// Where `path` is, the same for all that the disks of the system take for one.
fn place_here(path: &Path) -> PathBuf {
    if cfg!(any(windows, target_os = "macos")) {
        clash(&path.to_string_lossy()).into()
    } else {
        path.to_owned()
    }
}

/// The name of `path`, the same for all that no drive tells apart.
fn place_key(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.to_lowercase().replace("e\u{301}", "\u{e9}")
}

/// The folder and the name of `path`, the same for all that no drive tells apart.
fn place_of(path: &Path) -> (PathBuf, String) {
    let folder = path.parent().unwrap_or(path).to_owned();
    (folder, place_key(path))
}

/// One version of a conflict that the user wanted to keep, and what both were.
#[derive(Debug, Clone, Copy)]
struct KeptOne {
    keep: Keep,
    /// This computer's version.
    mine: Option<usize>,
    /// The drive's.
    theirs: Option<usize>,
}

impl KeptOne {
    fn lost(&self) -> Option<usize> {
        match self.keep {
            Keep::Drive => self.mine,
            Keep::Here => self.theirs,
        }
    }
}

/// The user at the disk, and what they gave up.
#[derive(Debug)]
struct User {
    script: Script,
    root: PathBuf,
    /// The next content's number, on both sides.
    contents: usize,
    /// Contents written here and nowhere else.
    own: BTreeSet<usize>,
    /// Contents the user overwrote or deleted here.
    let_go: BTreeSet<usize>,
    /// The contents the user deleted here since the conflicts were last looked at, also those that came back.
    lately_deleted: BTreeSet<usize>,
    /// Of these, what was deleted here in a folder that was left out, with the name it had: that is no
    /// wish about the drive. Until it is here again, or the user puts something else in such a place.
    spared: BTreeMap<usize, String>,
    /// Contents that were on the drive in a folder while that was left out.
    left_out: BTreeSet<usize>,
    /// What the user wanted of conflicts, but for those that were given up.
    kept: BTreeMap<ConflictKey, KeptOne>,
    /// Contents the user moved or renamed.
    moved: BTreeSet<usize>,
    /// Where the user moved something to.
    moved_to: BTreeSet<PathBuf>,
    /// Where a file was that the user moved, and what it held.
    left_place: BTreeMap<(PathBuf, String), Vec<usize>>,
    /// Of these, what has another file in its place: that is the item's next version, as when a program
    /// saves by renaming and keeps the old file.
    succeeded: BTreeSet<usize>,
    /// Which content each of the user's edits was made from.
    made_from: BTreeMap<usize, usize>,
    /// Where the watcher saw something.
    reported: Vec<(PathBuf, Depth)>,
    log: Vec<String>,
    /// The drive is of Google's kind.
    google: bool,
    /// A folder that is not synced, for pages the user takes away for a while.
    away: PathBuf,
    /// The desktop's trash, where the user puts what is online only, and what is in it: where that is now,
    /// and where it was.
    bin: PathBuf,
    in_bin: Vec<(PathBuf, PathBuf)>,
    /// Files whose content is on the drive alone, where the folder has them.
    on_demand: Option<Arc<Plain>>,
    /// The engine can answer a program now: else what needs that waits.
    is_answered: bool,
    /// What programs do with such files.
    programs: Script,
    /// A program got another content than the one it opened.
    was_deceived: Option<String>,
}

fn below(folder: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        found.push(path.clone());
        if path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            below(&path, found);
        }
    }
}

fn is_ours(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with(".asya-drive"))
}

/// Without waiting for the engine, which may hold a lease on it.
fn read(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut file = by_system::open_at_once(fs::OpenOptions::new().read(true), path).ok()?;
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

impl User {
    fn all(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        below(&self.root, &mut found);
        found.retain(|path| !is_ours(path));
        found
    }

    fn edited(&mut self, before: Option<usize>, number: usize) {
        if let Some(before) = before {
            self.let_go.insert(before);
            self.made_from.insert(number, before);
        }
    }

    /// Whether the user moved a file that ever had one of `contents`, also after editing it.
    fn has_moved(&self, contents: &[usize]) -> bool {
        self.moved
            .iter()
            .any(|moved| self.came_from(*moved, contents))
    }

    /// Whether the content `number` is one of `contents`, or was made from one by editing.
    fn came_from(&self, number: usize, contents: &[usize]) -> bool {
        let mut versions =
            std::iter::successors(Some(number), |number| self.made_from.get(number).copied());
        versions.any(|version| contents.contains(&version))
    }

    /// The user wants `keep` of a conflict of this computer's version `mine` and the drive's, `theirs`.
    fn keeps(
        &mut self,
        conflict: ConflictKey,
        keep: Keep,
        (mine, theirs): (Option<usize>, Option<usize>),
    ) {
        self.kept.insert(conflict, KeptOne { keep, mine, theirs });
    }

    /// Whether `number` is the version of a conflict that the user does not want.
    fn gave_up(&self, number: usize) -> bool {
        self.kept.values().any(|kept| kept.lost() == Some(number))
    }

    /// Whether an engine may do `how` to a file with the content `number` on the drive.
    fn allows(&self, (number, how): (usize, &str), cloud: &Cloud) -> bool {
        let let_go =
            |number: usize| self.let_go.contains(&number) && !self.spared.contains_key(&number);
        let_go(number)
            || how == "replaced"
                && (self.succeeded.contains(&number) || cloud.is_later(number, &self.succeeded))
                && self.here().contains(&number)
            || self.kept.values().any(|kept| match kept.keep {
                // The drive may still have it as it was before the user's last edit.
                Keep::Drive => {
                    kept.mine
                        .is_some_and(|mine| self.came_from(mine, &[number]))
                        && how == "deleted"
                }
                // The item stays, with its history, and gets this computer's version; its uploaded copy goes
                // once another file has the content.
                Keep::Here => {
                    let is_replaced = how == "replaced" || kept.mine.is_some_and(let_go);
                    kept.theirs == Some(number) && is_replaced
                        || kept.mine == Some(number)
                            && how == "deleted"
                            && cloud.has_version(number)
                }
            })
    }

    /// The user deleted what was at `path`, which held `numbers`; `spared` of them were in a folder that is
    /// left out ([`LeftOut::below`]).
    fn deleted(&mut self, numbers: Vec<usize>, spared: Vec<(usize, String)>) {
        for number in &numbers {
            self.spared.remove(number);
        }
        self.lately_deleted.extend(&numbers);
        self.let_go.extend(numbers);
        self.spared.extend(spared);
    }

    /// Something came to `path`: what had its place, or that of anything in it, may be replaced by it.
    fn placed(&mut self, path: &Path) {
        let mut paths = vec![path.to_owned()];
        below(path, &mut paths);
        for path in paths {
            let key = place_key(&path);
            self.spared.retain(|_, name| *name != key);
            if path.is_file()
                && let Some(numbers) = self.left_place.remove(&place_of(&path))
            {
                self.succeeded.extend(numbers);
            }
        }
    }

    /// What came back to `path` may stand for items that were renamed meanwhile: another file of the user's in such an item's
    /// place comes after it, whether it is there already or comes later.
    fn is_out_of_its_place(&mut self, plain: &Plain, path: &Path) {
        let mut paths = vec![path.to_owned()];
        below(path, &mut paths);
        for path in paths {
            let place = plain.place_there(&path).map(|place| self.root.join(place));
            let (Some(place), Some(number)) = (place, self.number_at(&path)) else {
                continue;
            };
            if place_of(&place) == place_of(&path) {
                continue;
            }
            if place.is_file() {
                self.succeeded.insert(number);
            } else {
                let left = self.left_place.entry(place_of(&place));
                left.or_default().push(number);
            }
        }
    }

    /// What is at `path`, or below it, is about to be moved.
    fn leaves_place(&mut self, path: &Path) {
        let mut paths = vec![path.to_owned()];
        below(path, &mut paths);
        for path in paths.iter().filter(|path| path.is_file()) {
            if let Some(number) = self.number_at(path) {
                let left = self.left_place.entry(place_of(path));
                left.or_default().push(number);
            }
        }
    }

    fn new_content(&mut self) -> usize {
        self.contents += 1;
        self.contents
    }

    /// The mark of the file `path`.
    fn marked(&self, path: &Path) -> Option<Marked> {
        self.on_demand.as_ref()?.at(path)
    }

    /// The content of the file `path`: in it, or on the drive when it is online only.
    fn number_here(&self, path: &Path) -> Option<usize> {
        match self.marked(path) {
            Some(marked) => marked.number,
            None => number_of(&read(path)?),
        }
    }

    /// The same, also when the file has lost its mark: the user sees the file they know.
    fn number_at(&self, path: &Path) -> Option<usize> {
        let lost = || self.on_demand.as_ref()?.stood_for(path);
        self.number_here(path).or_else(lost)
    }

    /// Every content in the folder, those included that are on the drive alone.
    fn here(&self) -> BTreeSet<usize> {
        let mut here = World::numbers_in(&self.root);
        if let Some(plain) = &self.on_demand {
            here.extend(plain.online_in(&self.root));
        }
        here
    }

    /// Whether a program may write to `path` now. An online-only file is cut to nothing first.
    fn may_write(&self, path: &Path) -> bool {
        let Some(plain) = &self.on_demand else {
            return true;
        };
        if plain.is_held(path) {
            return false;
        }
        plain.at(path).is_none() || self.is_answered && plain.cut(path).is_ok()
    }

    /// Programs open online-only files, and write into some.
    fn use_online(&mut self) {
        let Some(plain) = self.on_demand.clone() else {
            return;
        };
        let mut online = self.all();
        online.retain(|path| plain.at(path).is_some());
        if online.is_empty() || !self.is_answered {
            return;
        }
        let path = online.swap_remove(self.programs.below(online.len()));
        let before = self.number_at(&path);
        let came = plain.read(&path);
        let line = format!("user: open {}: {:?}", path.display(), came.as_ref().err());
        self.log.push(line);
        self.reported.push((path.clone(), Depth::Entry));
        let Ok(bytes) = came else { return };
        if before.is_some() && number_of(&bytes) != before {
            let problem = format!("{} was {before:?}, and gave another", path.display());
            self.was_deceived.get_or_insert(problem);
        }
        if self.programs.one_in(2) {
            let number = self.new_content();
            fs::write(&path, content(number)).unwrap();
            self.own.insert(number);
            self.edited(before, number);
            let line = format!("user: write into {} = {number}", path.display());
            self.log.push(line);
        }
    }

    /// The user puts an online-only file, or a folder with one in it, into the desktop's trash, or takes
    /// something out of there again: to where it was, or somewhere else.
    fn use_bin(&mut self, script: &mut Script, left_out: &LeftOut) {
        let Some(plain) = self.on_demand.clone() else {
            return;
        };
        if !self.in_bin.is_empty() && script.one_in(2) {
            let at = script.below(self.in_bin.len());
            let (away, from) = self.in_bin[at].clone();
            let to = if script.one_in(2) {
                from
            } else {
                self.root.join(NAMES[script.below(NAMES.len())])
            };
            let is_free = to.symlink_metadata().is_err() && to.parent().is_some_and(Path::is_dir);
            if !is_free || fs::rename(&away, &to).is_err() {
                return;
            }
            self.in_bin.swap_remove(at);
            self.moved_to.insert(to.clone());
            self.placed(&to);
            self.is_out_of_its_place(&plain, &to);
            self.log.push(format!("user: restore {}", to.display()));
            self.reported.push((to, Depth::Tree));
            return;
        }
        let mut online = self.all();
        online.retain(|path| plain.at(path).is_some() || !plain.online_in(path).is_empty());
        if online.is_empty() {
            return;
        }
        let path = online.swap_remove(script.below(online.len()));
        let Some(numbers) = self.numbers(&path) else {
            return;
        };
        let spared = left_out.below(&path, |path| self.number_at(path));
        fs::create_dir_all(&self.bin).unwrap();
        let number = self.new_content();
        let away = self.bin.join(number.to_string());
        if fs::rename(&path, &away).is_err() {
            return;
        }
        self.deleted(numbers, spared);
        self.log.push(format!("user: trash {}", path.display()));
        self.reported.push((path.clone(), Depth::Entry));
        self.in_bin.push((away, path));
    }

    /// The user picks something in the file manager's menu.
    fn say_in_explorer(&mut self) {
        let Some(plain) = self.on_demand.clone() else {
            return;
        };
        let mut all = self.all();
        if all.is_empty() {
            return;
        }
        let path = all.swap_remove(self.programs.below(all.len()));
        let pin = [Pin::Keep, Pin::None, Pin::Free, Pin::Free][self.programs.below(4)];
        let changed = plain.say(&path, pin);
        self.log.push(format!(
            "user: {} in the file manager: {pin:?}, for {}",
            path.display(),
            changed.len()
        ));
        let changed = changed.into_iter().map(|path| (path, Depth::Entry));
        self.reported.extend(changed);
    }

    /// A program has some of the files open for a while, so that the engine has to wait for it.
    fn open_some(&mut self) {
        let Some(plain) = self.on_demand.clone() else {
            return;
        };
        let files = self.all();
        let mut files: Vec<u64> = files
            .iter()
            .filter(|path| path.is_file())
            .filter_map(|path| by_system::number(path).ok())
            .collect();
        files.retain(|_| self.programs.one_in(6));
        *plain.open.lock().unwrap() = files.into_iter().collect();
    }

    /// Everything readable below `path`; `None` when the engine holds a part of it.
    fn numbers(&self, path: &Path) -> Option<Vec<usize>> {
        let mut paths = vec![path.to_owned()];
        below(path, &mut paths);
        let mut numbers = Vec::new();
        for path in paths {
            let is_file = path.symlink_metadata().ok()?.is_file();
            if is_file && !is_ours(&path) {
                let _readable = read(&path)?;
                numbers.extend(self.number_at(&path));
            } else if is_file {
                // The user never touches a folder a download is in half-way.
                return None;
            }
        }
        Some(numbers)
    }

    /// What a user does with the pages of documents.
    fn use_pages(&mut self, left_out: &LeftOut) {
        let mut pages = self.all();
        pages.retain(|path| path.is_file() && read(path).is_some_and(|bytes| is_page(&bytes)));
        let mut folders = vec![self.root.clone()];
        folders.extend(self.all().into_iter().filter(|path| path.is_dir()));
        let folder = folders[self.script.below(folders.len())].clone();
        let name = NAMES[self.script.below(NAMES.len())];
        let to = folder.join(format!("{name}.html"));
        let picked = (!pages.is_empty()).then(|| pages[self.script.below(pages.len())].clone());
        let is_free = !to.exists();
        let line = match (self.script.below(5), picked) {
            (0, Some(page)) if is_free => {
                fs::write(&to, read(&page).unwrap()).unwrap();
                format!("user: copy {} to {}", page.display(), to.display())
            }
            (1, Some(page)) if is_free => {
                fs::rename(&page, &to).unwrap();
                self.reported.push((page.clone(), Depth::Entry));
                format!("user: move {} to {}", page.display(), to.display())
            }
            (2, Some(page)) => {
                fs::create_dir_all(&self.away).unwrap();
                let content = self.new_content();
                let away = self.away.join(content.to_string());
                let number = read(&page).as_deref().and_then(number_of);
                let spared = left_out.below(&page, |path| self.number_at(path));
                self.deleted(number.into_iter().collect(), spared);
                fs::rename(&page, away).unwrap();
                self.reported.push((page.clone(), Depth::Entry));
                format!("user: delete {}", page.display())
            }
            (3 | 4, _) if is_free => {
                let mut away = Vec::new();
                below(&self.away, &mut away);
                let Some(page) = away.pop() else { return };
                fs::rename(page, &to).unwrap();
                format!("user: bring a page back as {}", to.display())
            }
            _ => return,
        };
        if to.exists() {
            self.placed(&to);
        }
        self.reported.push((to, Depth::Entry));
        self.log.push(line);
    }

    fn act(&mut self, left_out: &LeftOut) {
        if self.google && self.script.one_in(3) {
            self.use_pages(left_out);
            return;
        }
        let all = self.all();
        let mut folders = vec![self.root.clone()];
        folders.extend(all.iter().filter(|path| path.is_dir()).cloned());
        let folder = folders[self.script.below(folders.len())].clone();
        let name = NAMES[self.script.below(NAMES.len())];
        let to = folder.join(name);
        let picked = (!all.is_empty()).then(|| all[self.script.below(all.len())].clone());
        let is_free = !to.exists();
        match (self.script.below(8), picked) {
            (0, _) if is_free => {
                let number = self.new_content();
                if fs::write(&to, content(number)).is_ok() {
                    self.own.insert(number);
                    self.reported.push((to.clone(), Depth::Entry));
                    self.log
                        .push(format!("user: new {} = {number}", to.display()));
                }
            }
            (1, _) if is_free => {
                let _ = fs::create_dir(&to);
                self.reported.push((to.clone(), Depth::Tree));
                self.log.push(format!("user: folder {}", to.display()));
            }
            (2, Some(path)) if path.is_file() => {
                if read(&path).is_none() {
                    return;
                }
                let before = self.number_at(&path);
                if !self.may_write(&path) {
                    return;
                }
                insist(&path);
                let file = by_system::open_at_once(
                    fs::OpenOptions::new().write(true).truncate(true),
                    &path,
                );
                let Ok(mut file) = file else { return };
                let number = self.new_content();
                file.write_all(&content(number)).unwrap();
                self.reported.push((path.clone(), Depth::Entry));
                self.own.insert(number);
                self.edited(before, number);
                self.log
                    .push(format!("user: edit {} = {number}", path.display()));
            }
            (3, Some(path)) if path.is_file() => {
                if read(&path).is_none() {
                    return;
                }
                let before = self.number_at(&path);
                let number = self.new_content();
                let new = folder.join("saving");
                fs::write(&new, content(number)).unwrap();
                if fs::rename(&new, &path).is_ok() {
                    self.own.insert(number);
                    self.edited(before, number);
                } else {
                    let _ = fs::remove_file(&new);
                }
                self.reported.push((path.clone(), Depth::Entry));
                self.reported.push((new, Depth::Entry));
                self.log
                    .push(format!("user: save {} = {number}", path.display()));
            }
            (4, Some(path)) => {
                let Some(numbers) = self.numbers(&path) else {
                    return;
                };
                let spared = left_out.below(&path, |path| self.number_at(path));
                let done = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
                if done.is_ok() {
                    self.deleted(numbers, spared);
                }
                self.reported.push((path.clone(), Depth::Entry));
                self.log.push(format!("user: delete {}", path.display()));
            }
            (5 | 6, Some(path)) if is_free && !folder.starts_with(&path) => {
                let Some(numbers) = self.numbers(&path) else {
                    return;
                };
                self.leaves_place(&path);
                if fs::rename(&path, &to).is_ok() {
                    let depth = if to.is_dir() {
                        Depth::Tree
                    } else {
                        Depth::Entry
                    };
                    self.reported.push((path.clone(), Depth::Entry));
                    self.reported.push((to.clone(), depth));
                    self.moved.extend(numbers);
                    self.moved_to.insert(to.clone());
                }
                self.log
                    .push(format!("user: move {} to {}", path.display(), to.display()));
            }
            (7, _) if is_free => {
                let _ = by_system::broken_link(&to);
                self.reported.push((to.clone(), Depth::Entry));
                self.log.push(format!("user: link {}", to.display()));
            }
            _ => {}
        }
        // Something is there now that was not.
        if is_free && to.symlink_metadata().is_ok() {
            self.placed(&to);
        }
        if let Some(plain) = &self.on_demand {
            plain.forget_gone();
        }
    }
}

/// Whether the user is to say something in the file manager now. Without one that listens nothing is drawn, so that the
/// courses of other seeds stay what they were.
fn script_of_pins(plain: &Plain, script: &mut Script) -> bool {
    plain.is_like_explorer() && script.one_in(2)
}

/// How far the database is told of the drive.
#[derive(Debug)]
struct Pages {
    /// The clock of the drive up to which the database knows it.
    known: Option<u64>,
    /// The pages of a listing that are still to come.
    coming: Option<Coming>,
    /// The most items of one page.
    size: usize,
    /// What the database was told to be in the trash, and the drive's clock of that.
    trashed: BTreeMap<String, u64>,
}

#[derive(Debug)]
struct Coming {
    items: Vec<DeltaItem>,
    clock: u64,
    /// Where the database has to be for them.
    cursor: Cursor,
}

/// All that is new on the drive since `since`.
fn news(cloud: &Cloud, since: Option<u64>) -> Vec<DeltaItem> {
    let mut items: Vec<DeltaItem> = Vec::new();
    if since.is_none() {
        items.push(DeltaItem::Present(RemoteEntry {
            id: item_id(ROOT),
            parent: None,
            also_in: Vec::new(),
            name: "root".to_owned(),
            kind: ItemKind::Root,
            size: None,
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
        }));
    }
    for (at, gone) in cloud.gone.iter().enumerate() {
        // Google lists what changed once, as it is now.
        let mut later = cloud.gone[at + 1..].iter();
        if cloud.google && later.any(|later| later.id == gone.id) {
            continue;
        }
        // One that is there again is told as it is.
        if since.is_some_and(|since| gone.when > since) && !cloud.nodes.contains_key(&gone.id) {
            items.push(match gone.trashed {
                None => DeltaItem::Deleted(tombstone(&gone.id, &gone.node)),
                by_itself => in_trash(&gone.id, &gone.node, by_itself),
            });
        }
    }
    for (id, node) in &cloud.nodes {
        if since.is_none_or(|since| node.changed > since) && !cloud.unlisted.contains(id) {
            let library = cloud.library.as_ref().filter(|_| since.is_some());
            if library.is_some_and(|library| library.mistold.contains(id)) {
                items.push(DeltaItem::Deleted(tombstone(id, node)));
                continue;
            }
            items.push(DeltaItem::Present(cloud.describe(id)));
        }
    }
    items
}

impl Pages {
    fn new(known: Option<u64>) -> Self {
        Self {
            known,
            coming: None,
            size: usize::MAX,
            trashed: BTreeMap::new(),
        }
    }

    /// Applies the next page of the change feed, or when `all` as many as there are.
    fn feed(&mut self, database: &Database, drive: DriveKey, fake: &Fake, all: bool) {
        loop {
            let mut store = database.store();
            let cursor = store.cursor(drive).unwrap();
            // The engine may have asked for everything to be listed again.
            let coming = self.coming.take().filter(|coming| coming.cursor == cursor);
            let cloud = fake.cloud();
            let (mut items, clock) = if let Some(coming) = coming {
                // Each page has the items as they are when it is asked for.
                let now = coming.items.into_iter().filter_map(|item| match item {
                    DeltaItem::Present(entry) if entry.kind != ItemKind::Root => {
                        let id = entry.id.as_str();
                        let is_there = cloud.nodes.contains_key(id);
                        is_there.then(|| DeltaItem::Present(cloud.describe(id)))
                    }
                    DeltaItem::Trashed { item, .. }
                        if cloud.nodes.contains_key(item.id.as_str()) =>
                    {
                        Some(DeltaItem::Present(cloud.describe(item.id.as_str())))
                    }
                    item => Some(item),
                });
                (now.collect(), coming.clock)
            } else {
                if cursor.link().is_none() {
                    self.known = None;
                }
                let since = self.known.filter(|_| cursor.link().is_some());
                (news(&cloud, since), cloud.clock)
            };
            drop(cloud);
            let rest = items.split_off(items.len().min(self.size));
            let link = format!("https://drive.example/{clock}/{}", rest.len());
            let link = DeltaLink::new(&link).unwrap();
            let is_last = rest.is_empty();
            let link = if is_last {
                PageLink::Final(link)
            } else {
                PageLink::Next(link)
            };
            let page = DeltaPage { items, link };
            store.apply_delta_page(drive, &cursor, &page).unwrap();
            for item in &page.items {
                if let DeltaItem::Trashed { item, .. } = item {
                    self.trashed.insert(item.id.as_str().to_owned(), clock);
                }
            }
            let cursor = store.cursor(drive).unwrap();
            if is_last {
                // An answer may have asked for everything to be listed again.
                self.known = cursor.link().is_some().then_some(clock);
                return;
            }
            self.coming = Some(Coming {
                items: rest,
                clock,
                cursor,
            });
            if !all {
                return;
            }
        }
    }
}

#[allow(clippy::struct_excessive_bools, reason = "each is a way of its own")]
struct World {
    dir: TempDir,
    runtime: Runtime,
    fake: Fake,
    user: Rc<RefCell<User>>,
    script: Script,
    database: Arc<Database>,
    shared: Arc<Shared>,
    /// The files the user wanted to keep when a safety stop asked, by id.
    kept_on: BTreeSet<String>,
    /// The documents the user answered for that they may go, until the program ends.
    may_go: BTreeSet<String>,
    /// The files a safety stop asked about, until nothing of the question is left.
    questions: Vec<Asked>,
    /// The answers that came while a cycle ran.
    answers: Rc<RefCell<Vec<(Stop, Verdict)>>>,
    drive: DriveKey,
    root: RootKey,
    now: Arc<Mutex<i64>>,
    limits: Limits,
    two_way: bool,
    /// What the program around the engine keeps of whether the drive takes changes.
    writes: Writes,
    /// And that the user wants to know it again.
    tries_writing: bool,
    /// The watcher tells of what changes here, and only that is looked at.
    watched: bool,
    /// This computer's name.
    device: &'static str,
    pages: Rc<RefCell<Pages>>,
    halts: Vec<Halt>,
    /// There was a resync after which the drive may be behind: what is only here may have been kept,
    /// also where it was deleted there.
    was_listed_again: bool,
    /// There was a resync of any kind. What left the drive's trash for good before it is in no list: nobody says so
    /// until the user wants it back.
    was_resynced: bool,
    /// The user chooses which folders are synced.
    chooses: bool,
    /// Stop the workers made so far, the last one last.
    stoppers: Rc<RefCell<Vec<watch::Sender<bool>>>>,
    /// Tells the engine that was made last something.
    teller: Rc<RefCell<Option<mpsc::Sender<Message>>>>,
}

/// A file a safety stop asked about, in a course.
#[derive(Debug)]
struct Asked {
    id: String,
    deletes: Whose,
    /// Where it was at the last sync.
    path: PathBuf,
    content: usize,
    /// When it was deleted there; `None` for one that is missing here.
    when: Option<u64>,
    /// The user lets it go, and the program has not ended since.
    goes: bool,
}

fn places(dir: &Path) -> Places {
    let mut places = Places::new(&dir.join("home"), |_| None, OsStr::new(""));
    places.temporary = vec![dir.join("temporary")];
    places.refuse_memory = false;
    places
}

impl Fake {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Cloud {
            nodes: BTreeMap::new(),
            gone: Vec::new(),
            clock: 0,
            next: 0,
            moods: Vec::new(),
            fetches: 0,
            began_at: Vec::new(),
            unlisted: BTreeSet::new(),
            ever: BTreeSet::new(),
            relocated: BTreeSet::new(),
            untold: BTreeSet::new(),
            taken_away: Vec::new(),
            recycled: BTreeSet::new(),
            late: None,
            asked: 0,
            checked: 0,
            alters: false,
            sessions: BTreeMap::new(),
            begun: 0,
            sessionless: false,
            folder_tags: false,
            hanging: 0,
            resumed: 0,
            uploads: 0,
            space: u64::MAX,
            takes_ids: false,
            given: 0,
            used: BTreeSet::new(),
            google: false,
            trash: BTreeMap::new(),
            trashed_by_us: BTreeSet::new(),
            ended: 0,
            given_up: BTreeSet::new(),
            is_behind: false,
            comes_out_alone: false,
            overtaken: Vec::new(),
            is_shared: false,
            library: None,
        })))
    }
}

impl World {
    fn new(seed: u64) -> Self {
        Self::with(seed, Fake::new())
    }

    /// A computer with a drive of Google's kind.
    fn google(seed: u64) -> Self {
        let world = Self::with(seed, Fake::new());
        {
            let mut cloud = world.fake.cloud();
            (cloud.google, cloud.takes_ids) = (true, true);
        }
        world.user.borrow_mut().google = true;
        world
    }

    /// A computer with the library of a site.
    fn library(seed: u64) -> Self {
        let mut world = Self::with(seed, Fake::new());
        world.fake.cloud().library = Some(SiteLibrary::default());
        world.two_way = true;
        world
    }

    /// Another computer with the same drive.
    fn beside(other: &Self, seed: u64) -> Self {
        let mut world = Self::with(seed, other.fake.clone());
        world.device = "desktop";
        world.user.borrow_mut().google = other.user.borrow().google;
        // Nobody else makes these.
        world.user.borrow_mut().contents = 1_000_000;
        if other.plain().is_some() && Script(seed ^ 0x9d1).one_in(2) {
            // Else this one has everything, as before there were files on demand.
            world = if other.plain().is_some_and(|plain| plain.is_like_explorer()) {
                world.like_explorer()
            } else {
                world.on_demand()
            };
        }
        world
    }

    fn with(seed: u64, fake: Fake) -> Self {
        let dir = TempDir::with_prefix("engine-").unwrap();
        by_system::private_folder(&dir.path().join("home")).unwrap();
        let path = dir.path().join("home/OneDrive");
        let places = places(dir.path());
        let checked = asya_drive_local::check(&path, &places, &[]).unwrap();
        let bound = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        let mut store = Store::open(&dir.path().join("state"), &account(), None)
            .unwrap()
            .store;
        let drive = store
            .add_drive(&DriveId::new("drive").unwrap(), HashKind::QuickXor)
            .unwrap();
        let record = bound.record();
        let root = store
            .add_sync_root(
                drive,
                &item_id(ROOT),
                bound.path(),
                convert::kept_identity(record.identity),
                &convert::kept_mark(&record),
            )
            .unwrap();
        let user = User {
            reported: Vec::new(),
            script: Script(seed ^ 0x55),
            root: bound.path().to_owned(),
            contents: 0,
            own: BTreeSet::new(),
            let_go: BTreeSet::new(),
            lately_deleted: BTreeSet::new(),
            spared: BTreeMap::new(),
            left_out: BTreeSet::new(),
            kept: BTreeMap::new(),
            moved: BTreeSet::new(),
            moved_to: BTreeSet::new(),
            left_place: BTreeMap::new(),
            succeeded: BTreeSet::new(),
            made_from: BTreeMap::new(),
            log: Vec::new(),
            google: false,
            away: dir.path().join("home/away"),
            bin: dir.path().join("home/bin"),
            in_bin: Vec::new(),
            on_demand: None,
            is_answered: true,
            programs: Script(seed ^ 0x9b5),
            was_deceived: None,
        };
        Self {
            dir,
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            fake,
            user: Rc::new(RefCell::new(user)),
            script: Script(seed),
            database: Arc::new(Database::new(store)),
            shared: Arc::new(Shared::new().0),
            kept_on: BTreeSet::new(),
            may_go: BTreeSet::new(),
            questions: Vec::new(),
            answers: Rc::default(),
            drive,
            root,
            now: Arc::new(Mutex::new(1_700_000_000)),
            limits: Limits::new(90, 10_000).unwrap(),
            two_way: false,
            writes: Writes::Allowed,
            tries_writing: false,
            watched: false,
            device: "laptop",
            pages: Rc::new(RefCell::new(Pages::new(None))),
            halts: Vec::new(),
            was_listed_again: false,
            was_resynced: false,
            chooses: false,
            stoppers: Rc::default(),
            teller: Rc::default(),
        }
    }

    fn settings(&self) -> Settings {
        let now = Arc::clone(&self.now);
        let mut settings = Settings::new(
            self.dir.path().join("journal.db"),
            by_system::trash(&self.dir.path().join("home")),
            self.device.to_owned(),
        );
        settings.limits = self.limits;
        settings.two_way = self.two_way;
        settings.writes = self.writes;
        settings.tries_writing_again = self.tries_writing;
        settings.open_quiet = Duration::ZERO;
        settings.clock = Arc::new(move || *now.lock().unwrap());
        settings.on_demand = self.plain().map(|plain| plain.for_an_engine());
        settings
    }

    fn plain(&self) -> Option<Arc<Plain>> {
        self.user.borrow().on_demand.clone()
    }

    /// The system can show files without their content from now on. The workers made before this know nothing of it.
    fn with_plain(&self) -> Arc<Plain> {
        let plain = Arc::new(Plain::new(self.fake.clone(), self.dir.path()));
        self.user.borrow_mut().on_demand = Some(Arc::clone(&plain));
        plain
    }

    /// The folder has files on demand from now on, and the system can show them.
    fn on_demand(self) -> Self {
        let mut store = self.database.store();
        store.set_on_demand(self.root, true).unwrap();
        drop(store);
        self.with_plain();
        self
    }

    /// The same on a system like Windows ([`Plain::like_explorer`]).
    fn like_explorer(self) -> Self {
        let world = self.on_demand();
        let plain = Plain::like_explorer(world.fake.clone(), world.dir.path());
        world.user.borrow_mut().on_demand = Some(Arc::new(plain));
        world
    }

    /// Everything of the user's that is here, or went from here though the drive has it.
    fn taken(&self) -> BTreeSet<usize> {
        let mut taken = self.trashed();
        if let Some(plain) = self.plain() {
            taken.extend(plain.taken());
        }
        taken
    }

    /// What the user wants of some content, what programs do with online-only files, and what goes wrong with them.
    fn use_on_demand(&self, script: &mut Script) {
        let Some(plain) = self.plain() else { return };
        for _ in 0..script.below(3) {
            self.user.borrow_mut().use_online();
        }
        if script.one_in(3) {
            self.user.borrow_mut().open_some();
        }
        if script_of_pins(&plain, script) {
            self.user.borrow_mut().say_in_explorer();
        }
        let items = self.database.store().base_items(self.root).unwrap();
        if items.is_empty() {
            return;
        }
        let item = &items[script.below(items.len())];
        if script.one_in(2) {
            let id = item.id.clone();
            let mut store = self.database.store();
            let line = match script.below(5) {
                0 => {
                    store.end_wishes(self.root, &[(id, Wish::Keep)]).unwrap();
                    format!("user: {} is not kept any more", item.name)
                }
                wanted => {
                    let wish = [Wish::Keep, Wish::Fetch, Wish::Free, Wish::Free][wanted - 1];
                    store.wish(self.root, &[id], wish).unwrap();
                    format!("user: {} ({}): {wish:?}", item.name, item.id.as_str())
                }
            };
            self.user.borrow_mut().log.push(line);
        }
        let item = &items[script.below(items.len())];
        if item.online.is_some() && script.one_in(3) {
            // Only while the file is as the base knows it: without both nobody can tell it from a new one.
            let root = self.user.borrow().root.clone();
            let mut paths = Vec::new();
            below(&root, &mut paths);
            let is_it = |path: &PathBuf| {
                let about = by_system::number(path).ok();
                about == Some(item.local.identity.inode)
            };
            let path = paths.into_iter().find(is_it);
            let path = path.filter(|path| self.is_as_known(path, &item.local));
            let marked = path.as_ref().and_then(|path| plain.at(path));
            let is_known = marked.is_some_and(|marked| {
                item.online.as_deref() == Some(marked.shows.mark.version.as_str())
            });
            if let Some(path) = path.filter(|_| is_known) {
                plain.lose(&path);
                let mut user = self.user.borrow_mut();
                user.log
                    .push(format!("the mark of {} is lost", path.display()));
                user.reported.push((path, Depth::Entry));
            }
        }
    }

    /// The user and the desktop's trash, for what is online only.
    fn use_bin(&self, script: &mut Script) {
        if self.plain().is_some() && script.one_in(2) {
            let left_out = self.left_out();
            self.user.borrow_mut().use_bin(script, &left_out);
            self.take_away_what_nobody_knows();
        }
    }

    /// A file lost its mark, the base forgot it while it was in the trash, and it came back: an empty file as any the
    /// user makes, which goes up as one (§7, the known limit). The user has no use for it and removes it.
    fn take_away_what_nobody_knows(&self) {
        let Some(plain) = self.plain() else {
            return;
        };
        let items = self.database.store().base_items(self.root).unwrap();
        let known: BTreeSet<u64> = (items.iter())
            .map(|item| item.local.identity.inode)
            .collect();
        let mut user = self.user.borrow_mut();
        let mut paths = Vec::new();
        below(&user.root, &mut paths);
        for path in paths {
            let is_known = by_system::number(&path).is_ok_and(|number| known.contains(&number));
            if !is_known && plain.stood_for(&path).is_some() {
                std::fs::remove_file(&path).unwrap();
                user.log
                    .push(format!("user: removes the empty {}", path.display()));
                user.reported.push((path, Depth::Entry));
            }
        }
    }

    /// Whether the file `path` is still as `local` says.
    fn is_as_known(&self, path: &Path, local: &asya_drive_state::LocalState) -> bool {
        let bound = self
            .database
            .store()
            .sync_roots(self.drive)
            .unwrap()
            .remove(0);
        let record = convert::root_record(&bound);
        let Ok(root) = asya_drive_local::SyncRoot::open(&bound.local_path, record) else {
            return false;
        };
        let path = path.strip_prefix(root.path()).ok();
        let item = path
            .and_then(convert::rel_path)
            .and_then(|path| root.look(&path).ok()?);
        let state = item.and_then(|item| item.as_file().copied());
        state.is_some_and(|state| convert::kept_file(&state) == *local && state.size == 0)
    }

    /// While the engine rests every wish for once is over, and what is always kept is here.
    fn wishes_are_met(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let Some(plain) = self.plain() else {
            return Ok(());
        };
        let issues = worker.issues.list();
        if issues.iter().any(|issue| !is_on_both_sides(issue)) {
            return Ok(());
        }
        self.pins_are_right(&plain)?;
        let store = self.database.store();
        let wishes = store.wishes(self.root).unwrap();
        if let Some(open) = wishes.iter().find(|(_, wish)| *wish != Wish::Keep) {
            return Err(format!("{open:?} is neither done nor over"));
        }
        // What lies in the desktop's trash is not in the folder, though it has its mark still. While only
        // downloading the base goes on knowing it: that it is gone here is not sent, and nobody is told.
        let here: BTreeSet<u64> = (self.user.borrow().all().iter())
            .filter_map(|path| by_system::number(path).ok())
            .collect();
        for (id, _) in wishes {
            let item = store.base_item(self.root, &id).unwrap();
            // Where the user has something else in its place, or nothing, there is nothing to fill.
            let is_online = item.is_some_and(|item| {
                let number = item.local.identity.inode;
                item.online.is_some()
                    && here.contains(&number)
                    && plain.is_marked_as(number, id.as_str())
            });
            if is_online {
                return Err(format!(
                    "{id:?} is to be kept here, and is online only: {plain:?}"
                ));
            }
        }
        Ok(())
    }

    /// The file manager shows what is always kept, for all of that and for nothing else, and no word of the user's is
    /// left without an answer.
    fn pins_are_right(&self, plain: &Plain) -> Result<(), String> {
        if !plain.is_like_explorer() {
            return Ok(());
        }
        let store = self.database.store();
        let items = store.base_items(self.root).unwrap();
        let wishes = store.wishes(self.root).unwrap().into_iter();
        let keep: BTreeSet<ItemId> = wishes
            .filter(|(_, wish)| *wish == Wish::Keep)
            .map(|(id, _)| id)
            .collect();
        let by_id: BTreeMap<&ItemId, _> = items.iter().map(|item| (&item.id, item)).collect();
        let is_kept = |id: &ItemId| {
            let above =
                std::iter::successors(Some(id), |id| by_id.get(id).map(|item| &item.parent));
            above.take(items.len() + 1).any(|id| keep.contains(id))
        };
        let by_number: BTreeMap<u64, _> = items
            .iter()
            .map(|item| (item.local.identity.inode, item))
            .collect();
        for path in self.user.borrow().all() {
            let number = by_system::number(&path).ok();
            let item = number.and_then(|number| by_number.get(&number));
            let (Some(item), Some(pin)) = (item, plain.pin_at(&path)) else {
                continue;
            };
            let wanted = if is_kept(&item.id) {
                Pin::Keep
            } else {
                Pin::None
            };
            if pin != wanted {
                return Err(format!(
                    "{} shows {pin:?} and not {wanted:?}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    fn worker(&self) -> Worker<Fake> {
        let settings = self.settings();
        let (sender, receiver) = mpsc::channel();
        let (stopper, stopping) = watch::channel(false);
        self.stoppers.borrow_mut().push(stopper);
        self.teller.replace(Some(sender.clone()));
        let mut worker = Worker::new(Parts {
            database: Arc::clone(&self.database),
            drive: Arc::new(self.fake.clone()),
            runtime: self.runtime.handle().clone(),
            key: (self.drive, self.root),
            journal: Journal::open(&settings.journal).unwrap(),
            settings,
            shared: Arc::clone(&self.shared),
            sender,
            receiver,
            stopping,
        });
        worker.one_by_one = true;
        worker.is_watched = self.watched;
        worker.remember();
        worker.serve_programs().unwrap();
        worker
    }

    fn path(&self, path: &str) -> PathBuf {
        self.user.borrow().root.join(path)
    }

    /// Brings what the database knows of the drive up to date.
    fn feed(&mut self) {
        self.feed_page(true);
        if self
            .pages
            .borrow()
            .known
            .is_some_and(|known| known < self.fake.cloud().clock)
        {
            // That was the end of an older listing.
            self.feed_page(true);
        }
    }

    fn feed_page(&self, all: bool) {
        note_left_out(&self.database, self.drive, &self.fake.cloud(), &self.user);
        let mut pages = self.pages.borrow_mut();
        pages.feed(&self.database, self.drive, &self.fake, all);
    }

    fn is_listed(&self) -> bool {
        self.pages.borrow().known.is_some()
    }

    /// The program was killed: only what is on the disk is left, and no answer of the user's.
    fn restart(&mut self) {
        let empty = Shared::new().0;
        self.shared = Arc::new(empty);
        self.forget_answers();
        if let Some(plain) = self.plain() {
            plain.begin_again();
        }
        let folder = self.dir.path().join("state");
        // The lock and the file go with the old store.
        let spare = Store::open(&self.dir.path().join("spare"), &account(), None)
            .unwrap()
            .store;
        *self.database.store() = spare;
        let store = Store::open(&folder, &account(), None).unwrap().store;
        self.database = Arc::new(Database::new(store));
    }

    /// What was not done by now needs another answer.
    fn forget_answers(&mut self) {
        let mut cloud = self.fake.cloud();
        for id in std::mem::take(&mut self.may_go) {
            cloud.given_up.remove(&id);
        }
        if self.questions.is_empty() {
            return;
        }
        let here = self.user.borrow().here();
        self.questions.retain_mut(|asked| {
            let is_left = match asked.deletes {
                Whose::Here => here.contains(&asked.content),
                Whose::There => cloud.nodes.contains_key(&asked.id),
            };
            !std::mem::take(&mut asked.goes) || is_left
        });
    }

    /// The stop that `worker` shows and nobody answered, also not while its last cycle ran.
    fn waiting(&self, worker: &Worker<Fake>) -> Option<Stop> {
        let shown = worker.view.stop.clone().filter(|stop| !stop.answered);
        let desk = self.shared.desk();
        let is_answered = |id: u64| {
            let now = desk.stop.as_ref();
            now.is_some_and(|now| now.id == id && now.answered)
        };
        shown.filter(|stop| !is_answered(stop.id))
    }

    /// The user answered `stop` with `verdict`, which was accepted.
    fn note_answer(&mut self, stop: &Stop, verdict: Verdict) {
        let ids = stop.files.iter().map(|file| file.id.as_str().to_owned());
        let ids: BTreeSet<String> = ids.collect();
        for asked in &mut self.questions {
            if asked.deletes == stop.deletes && ids.contains(&asked.id) {
                asked.goes = verdict == Verdict::Delete;
            }
        }
        match verdict {
            Verdict::Delete => self.kept_on.retain(|id| !ids.contains(id)),
            Verdict::Restore => self.kept_on.extend(ids),
        }
    }

    /// Remembers what the stop that `worker` shows asks about.
    fn note_questions(&mut self, worker: &Worker<Fake>) {
        let Some(stop) = self.waiting(worker) else {
            return;
        };
        let trashed = self.taken();
        let cloud = self.fake.cloud();
        let user = self.user.borrow();
        for file in stop.files.iter() {
            let id = file.id.as_str();
            let is_known = |asked: &Asked| (asked.id.as_str(), asked.deletes) == (id, stop.deletes);
            if self.questions.iter().any(is_known) {
                continue;
            }
            let content = match stop.deletes {
                // What is in a folder the user leaves out goes to the trash without a question.
                Whose::Here if self.chooses => None,
                Whose::Here => user.number_here(&user.root.join(&file.path)),
                Whose::There if cloud.recycled.contains(id) => None,
                Whose::There => cloud.nodes.get(id).and_then(|node| node.content),
            };
            let is_kept = |number: &usize| {
                let mut kept = user.kept.values();
                kept.any(|kept| [kept.mine, kept.theirs].contains(&Some(*number)))
            };
            if let Some(content) = content.filter(|one| !is_kept(one) && !trashed.contains(one)) {
                self.questions.push(Asked {
                    id: id.to_owned(),
                    deletes: stop.deletes,
                    path: file.path.clone(),
                    content,
                    when: cloud.gone_since(id).filter(|_| stop.deletes == Whose::Here),
                    goes: false,
                });
            }
        }
    }

    /// Nothing a stop asked about was deleted without an answer, whatever the clock or the limits say. What
    /// is back where it was missing is asked about no more; what somebody did while the cycle ran nobody
    /// can judge (`was_disturbed`).
    fn check_questions(&mut self, was_disturbed: bool) -> Result<(), String> {
        if was_disturbed {
            self.questions.clear();
        }
        if self.questions.is_empty() {
            return Ok(());
        }
        let (mut here, trashed) = (self.user.borrow().here(), self.taken());
        let in_trash = self.trashed();
        if let Some(plain) = self.plain() {
            // What has only lost its mark is still to come again.
            here.extend(plain.bare_in(&self.user.borrow().root));
        }
        let cloud = self.fake.cloud();
        let user = self.user.borrow();
        let store = self.database.store();
        let mut problem = None;
        self.questions.retain(|asked| {
            let (id, content) = (asked.id.as_str(), &asked.content);
            let is_there = cloud.nodes.contains_key(id);
            let mut kept = user.kept.values();
            let is_over = kept.any(|kept| [kept.mine, kept.theirs].contains(&Some(*content)))
                || match asked.deletes {
                    Whose::Here => {
                        is_there
                            || cloud.gone_since(id) != asked.when
                            || cloud.nodes.iter().any(|(one, node)| {
                                let name = node.shown_name();
                                let name = store.name_here(self.root, &item_id(one), &name);
                                cloud.path(one).with_file_name(name.unwrap()) == asked.path
                            })
                            || cloud.is_followed(id)
                    }
                    Whose::There => here.contains(content),
                };
            if is_over {
                return false;
            }
            let went = match asked.deletes {
                // The user may have written over what had lost its mark: then it is not in the trash.
                Whose::Here => {
                    let is_overwritten =
                        user.let_go.contains(content) && !in_trash.contains(content);
                    !here.contains(content) && trashed.contains(content) && !is_overwritten
                }
                Whose::There => !is_there && cloud.recycled.contains(id),
            };
            if went && !asked.goes {
                problem = Some(format!("{asked:?} was deleted without an answer"));
            }
            !went && store.base_item(self.root, &item_id(id)).unwrap().is_some()
        });
        problem.map_or(Ok(()), Err)
    }

    /// The other computer worked, and `before` it this was in the trash there: what is new in it went by the word of its
    /// own user, so nobody has to answer for it here.
    fn was_deleted_elsewhere(&mut self, before: &BTreeSet<String>) {
        let cloud = self.fake.cloud();
        let went = |id: &str| cloud.recycled.contains(id) && !before.contains(id);
        self.questions
            .retain(|asked| asked.deletes != Whose::There || !went(&asked.id));
    }

    /// Cycles until the engine rests.
    fn sync(&mut self) -> Worker<Fake> {
        let mut worker = self.worker();
        self.sync_with(&mut worker);
        worker
    }

    fn sync_with(&mut self, worker: &mut Worker<Fake>) {
        let mut waits = 0;
        for _ in 0..60 {
            self.feed();
            match worker.cycle() {
                Ok(Next::Rest) if self.is_listed() => return,
                // Only time is missing.
                Ok(Next::Waits) if worker.wakes.is_some() => {
                    let mut now = self.now.lock().unwrap();
                    *now = worker.wakes.map_or(*now, |at| at.max(*now));
                }
                // There is no news, and no time passes here.
                Ok(Next::Waits) if waits == 3 => return,
                Ok(Next::Waits) => waits += 1,
                Ok(next) => {
                    waits = 0;
                    if next == Next::Soon && worker.awaits_news() {
                        *self.now.lock().unwrap() += 60;
                    }
                }
                Err(halt) => self.halts.push(halt),
            }
        }
        panic!(
            "the engine does not rest: {:?} {:#?}",
            self.halts,
            worker.issues.list()
        );
    }

    fn read(&self, path: &str) -> Option<usize> {
        number_of(&fs::read(self.path(path)).ok()?)
    }

    /// Every name in the root but ours.
    fn names(&self) -> Vec<String> {
        let user = self.user.borrow();
        user.all()
            .iter()
            .map(|path| by_system::below(&user.root, path).display().to_string())
            .collect()
    }

    fn numbers_in(folder: &Path) -> BTreeSet<usize> {
        let mut paths = Vec::new();
        below(folder, &mut paths);
        paths
            .iter()
            .filter(|path| path.symlink_metadata().is_ok_and(|meta| meta.is_file()))
            .filter_map(|path| number_of(&fs::read(path).ok()?))
            .collect()
    }

    fn trashed(&self) -> BTreeSet<usize> {
        Self::numbers_in(&by_system::trash_files(&self.dir.path().join("home")))
    }

    /// The drive has everything listed again, for the reason `kind`.
    fn resync(&self, kind: ResyncKind) {
        let mut store = self.database.store();
        let cursor = store.cursor(self.drive).unwrap();
        store
            .recover(self.drive, &cursor, Failure::Resync(kind))
            .unwrap();
        self.pages.borrow_mut().known = None;
    }

    fn write(&self, path: &str) -> usize {
        let before = self.read(path);
        let number = self.user.borrow_mut().new_content();
        self.user.borrow_mut().edited(before, number);
        fs::write(self.path(path), content(number)).unwrap();
        self.user.borrow_mut().own.insert(number);
        number
    }

    /// The user deletes `path` here.
    fn delete(&self, path: &str) {
        let path = self.path(path);
        let user = self.user.borrow();
        let numbers = user.numbers(&path).unwrap();
        let spared = self.left_out().below(&path, |path| user.number_at(path));
        drop(user);
        self.user.borrow_mut().deleted(numbers, spared);
        if path.is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }

    fn left_out(&self) -> LeftOut {
        LeftOut::of(&self.database, self.drive, self.root)
    }

    /// Whether the item `id` of the drive is in a folder that is left out, or is one.
    fn is_left_out(&self, cloud: &Cloud, id: &str) -> bool {
        let excluded = self.database.store().tree(self.drive).exclusions().unwrap();
        excluded
            .iter()
            .any(|folder| cloud.inside(id, folder.as_str()))
    }

    fn put(&self, parent: &str, name: &str) -> (String, usize) {
        let number = self.user.borrow_mut().new_content();
        let id = self.fake.cloud().add(parent, name, Some(number));
        (id, number)
    }

    fn edit_there(&self, id: &str) -> usize {
        let number = self.user.borrow_mut().new_content();
        self.fake.cloud().edit(id, number);
        number
    }

    /// Whether nothing the user has here is lost, and nothing that is there.
    fn check(&self) -> Result<(), String> {
        self.check_here()?;
        let user = self.user.borrow();
        check_there(&self.fake, &[&user])
    }

    /// The same after each cycle of a course. What the user gave up and has again is theirs again: from
    /// now on nobody may take it away.
    fn check_and_go_on(&self) -> Result<(), String> {
        self.check()?;
        self.has_again();
        Ok(())
    }

    fn has_again(&self) {
        let mut user = self.user.borrow_mut();
        let mut paths = Vec::new();
        below(&user.root, &mut paths);
        // A download that has no name of its own yet has not come back to anybody.
        paths.retain(|path| {
            !is_ours(path) && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
        });
        let here = paths.iter().filter_map(|path| user.number_here(path));
        let here: Vec<usize> = here.collect();
        user.spared.retain(|number, _| !here.contains(number));
        if let Some(plain) = &user.on_demand {
            plain.are_here_again(&here);
        }
        let pairs = self.database.store().conflicts(self.root, None, usize::MAX);
        let pairs = pairs.unwrap();
        let cloud = self.fake.cloud();
        // What only stands for a version that the user saved over meanwhile, in the item's own file, is no content that came
        // back. The user has to be told where that version is ([`World::can_be_read`]).
        let is_saved_over = |number: &usize| {
            let mut holding = paths
                .iter()
                .filter(|path| user.number_here(path) == Some(*number));
            here.iter()
                .any(|one| one != number && user.came_from(*one, &[*number]))
                && holding.all(|path| user.marked(path).is_some())
        };
        let saved_over: Vec<usize> = user.let_go.iter().copied().filter(is_saved_over).collect();
        let is_given_up = |number: &usize| {
            if saved_over.contains(number) {
                return true;
            }
            let here = here.iter().filter(|one| *one == number).count();
            let there = cloud.nodes.values();
            let there = there.filter(|node| node.content == Some(*number)).count();
            // With more of them there, one is still what the user changed or deleted.
            here == 0 || here < there
        };
        user.let_go.retain(is_given_up);
        user.kept.retain(|key, kept| {
            match pairs.iter().find(|pair| pair.key == *key) {
                // The user wants it still, or the engine left both.
                Some(pair) => pair.order.is_some(),
                None => kept.lost().is_some_and(|lost| is_given_up(&lost)),
            }
        });
    }

    /// Whether every two versions that the last cycle kept beside each other are listed, as a conflict the
    /// user has not answered yet.
    fn lists_conflicts(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let store = self.database.store();
        let pairs = store.conflicts(self.root, None, usize::MAX).unwrap();
        let user = self.user.borrow();
        let is_version = |path: &Path| {
            let path = user.root.join(path);
            path.is_file() && read(&path).is_some_and(|bytes| !is_page(&bytes))
        };
        // What the user made of a document's page is no version of the document, also when they have put
        // a file of their own over the new page since.
        let cloud = self.fake.cloud();
        let is_of_a_document = |path: &Path| {
            let mut nodes = cloud.nodes.iter().filter(|(_, node)| node.is_document);
            nodes.any(|(id, _)| {
                let document = cloud.path(id);
                document == path || document == path.with_extension("")
            })
        };
        for done in worker.view.activity.iter() {
            let Done::KeptBoth(copy) = &done.what else {
                continue;
            };
            if done.cycle != worker.cycle || !is_version(&done.path) || !is_version(copy) {
                continue;
            }
            if is_of_a_document(&done.path) {
                continue;
            }
            // The user deleted the drive's version before the other had its name. That ends the conflict, also when it comes
            // back because the engine had not written it down yet.
            let theirs = user.number_here(&user.root.join(&done.path));
            if theirs.is_some_and(|theirs| user.lately_deleted.contains(&theirs)) {
                continue;
            }
            // The user may have decided about it since, and an order that has begun may wait for a file that a
            // program has open: the next cycle sees that the versions are others. One that is done here says
            // nothing of a conflict that comes after it.
            let is_open = |pair: &ConflictRecord| {
                let order = pair.order.as_ref();
                order.is_none_or(|order| order.stage != ConflictStage::Here)
            };
            let is_listed = |pair: &ConflictRecord| pair.copy.path == *copy && is_open(pair);
            if !pairs.iter().any(is_listed) {
                return Err(format!("nobody is told of the conflict {}", copy.display()));
            }
        }
        drop(user);
        self.user.borrow_mut().lately_deleted.clear();
        Ok(())
    }

    fn check_here(&self) -> Result<(), String> {
        let user = self.user.borrow();
        if let Some(plain) = &user.on_demand {
            plain.problem()?;
        }
        if let Some(problem) = &user.was_deceived {
            return Err(problem.clone());
        }
        let (here, trashed) = (user.here(), self.taken());
        let cloud = self.fake.cloud();
        if let Some(lost) = user.own.iter().find(|number| {
            let is_kept =
                here.contains(number) || cloud.ever.contains(number) && trashed.contains(number);
            !user.let_go.contains(number) && !user.gave_up(**number) && !is_kept
        }) {
            return Err(format!("content {lost}, which was made here, is lost"));
        }
        Ok(())
    }

    /// What the user edited, moved or made here of, or in, what the library did not find once and is to be asked for again:
    /// it waits, and that has to be told.
    fn changed_where_unseen(&self, worker: &Worker<Fake>) -> BTreeSet<PathBuf> {
        let is_only_read = worker.takes_no_changes();
        if !self.two_way && !is_only_read {
            return BTreeSet::new();
        }
        let (items, excluded) = {
            let store = self.database.store();
            let excluded = store.tree(self.drive).exclusions().unwrap();
            (store.base_items(self.root).unwrap(), excluded)
        };
        let by_id: BTreeMap<&str, _> = items.iter().map(|item| (item.id.as_str(), item)).collect();
        let is_left_out = |id: &str| {
            let above =
                std::iter::successors(by_id.get(id), |item| by_id.get(item.parent.as_str()));
            let mut ids = above.flat_map(|item| [&item.id, &item.parent]);
            ids.any(|id| excluded.contains(id))
        };
        let (mut changed, mut folders, mut known) = (BTreeSet::new(), Vec::new(), BTreeSet::new());
        for id in worker.absences.missing().filter(|id| !is_left_out(id)) {
            let (Some(item), Some(was)) = (by_id.get(id), self.base_place(id)) else {
                continue;
            };
            let full = |path: &Path| self.user.borrow().root.join(path);
            let there = || full(&was).exists().then(|| was.clone());
            let Some(path) = self.synced_path(id).or_else(there) else {
                continue;
            };
            let is_edited = item.kind == BaseKind::File
                && item.online.is_none()
                && item.local_hash.as_ref().is_some_and(|before| {
                    fs::read(full(&path))
                        .is_ok_and(|bytes| QuickXorHash::of(&bytes).to_string() != *before)
                });
            if item.kind == BaseKind::Folder {
                folders.push(path.clone());
            }
            // One that moved with its folder did not move itself.
            if is_edited || path.file_name() != was.file_name() {
                changed.insert(path.clone());
            }
            known.insert(path);
        }
        if !is_only_read {
            // What is only here in a library that takes no changes is told by itself.
            let synced: BTreeSet<u64> =
                items.iter().map(|item| item.local.identity.inode).collect();
            changed.extend(self.map().into_keys().filter(|path| {
                let is_new = by_system::number(&self.user.borrow().root.join(path))
                    .is_ok_and(|number| !synced.contains(&number));
                is_new
                    && !known.contains(path)
                    && folders.iter().any(|folder| path.starts_with(folder))
            }));
        }
        changed
    }

    /// Whether both sides have the same, but for what the user was told of or left out.
    fn agree_but_for(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let mut issues = worker.issues.list();
        // These are on both sides.
        issues.retain(|issue| !is_on_both_sides(issue));
        let is_told = |path: &Path| issues.iter().any(|issue| path.starts_with(&issue.path));
        // A folder that was deleted there stays while it holds something that left the drive.
        let holds_one = |path: &Path| {
            let mut left = issues
                .iter()
                .filter(|issue| matches!(issue.group, Group::LeftDrive | Group::NoAccess));
            left.any(|issue| issue.path.starts_with(path))
        };
        // The disk has one place for names the drive tells apart, and such a file keeps it until the user decides.
        let is_taken = |path: &Path, is_file: bool| {
            let keeps = [Group::OnlineGone, Group::OnlineUnknown];
            let mut keepers = issues.iter().filter(|issue| keeps.contains(&issue.group));
            let path = place_here(path);
            keepers.any(|issue| {
                // A folder that such a file is in stays for it, and has the place of a file.
                let keeper = place_here(&issue.path);
                path.starts_with(&keeper) || is_file && keeper.starts_with(&path)
            })
        };
        // What a library did not find once is asked for again before it goes, with the folders it is in. Of another item
        // that has its name by now nobody can say more. What the user changed there meanwhile they have to know of.
        let missing = worker.absences.missing();
        let missing: Vec<PathBuf> = missing
            .flat_map(|id| [self.base_place(id), self.synced_path(id)])
            .flatten()
            .collect();
        let is_missing = |path: &Path| {
            let mut places = missing.iter();
            places.any(|place| path.starts_with(place) || place.starts_with(path))
        };
        let changed = self.changed_where_unseen(worker);
        let mut here = self.map();
        here.retain(|path, _| {
            let is_excused = is_missing(path) && !changed.contains(path);
            !is_told(path) && !holds_one(path) && !is_excused
        });
        let cloud = self.fake.cloud();
        let mut there = BTreeMap::new();
        // What the drive has in a place that cannot be made here, which the user was told of, is still here
        // where it was.
        let mut held = BTreeSet::new();
        for id in cloud.nodes.keys() {
            let mut at = Some(id.as_str());
            let mut has_issue = false;
            while let Some(one) = at {
                has_issue |= issues.iter().any(|issue| issue.id.as_deref() == Some(one));
                at = cloud.nodes.get(one).map(|node| node.parent.as_str());
            }
            // One in several folders is in one of them here, and stays where it was.
            let mut places = cloud.places(id);
            let name = cloud.nodes[id].shown_name();
            for place in &mut places {
                *place = self.as_here(id, &name, place);
            }
            let was = self.synced_path(id);
            let at = places.iter().position(|place| Some(place) == was.as_ref());
            // Only that place says whether it is left out: another folder that has it too brings it back to nobody.
            let folders = std::iter::once(&cloud.nodes[id].parent).chain(&cloud.nodes[id].also_in);
            let out: Vec<bool> = folders
                .map(|folder| self.is_left_out(&cloud, folder))
                .collect();
            let at = at.unwrap_or(0);
            let is_out = out[at] || out.len() == 1 && self.is_left_out(&cloud, id);
            let path = places.swap_remove(at);
            // The user moved it into a folder that does not sync, and was told of that folder.
            let is_put_away = || self.synced_path(id).is_some_and(|path| is_told(&path));
            // Left out on the other side too, just above. Nor is a folder deleted there while it holds what
            // the user moved out of it here and was told of.
            let holds_told = || {
                let mut told = issues.iter().filter_map(|issue| issue.id.as_deref());
                told.any(|one| one != id && cloud.nodes.contains_key(one) && cloud.inside(one, id))
            };
            let is_kept_folder = cloud.shown(id).is_none()
                && (holds_one(&path) || !here.contains_key(&path) && holds_told());
            // Also when the drive has moved it on: nobody knows whether the file in its old place is this one.
            let had = self.base_place(id);
            let is_had_taken = had.is_some_and(|had| is_taken(&had, cloud.shown(id).is_some()));
            if has_issue || is_had_taken || is_taken(&path, cloud.shown(id).is_some()) {
                held.insert(id.as_str());
            } else if is_put_away() || is_kept_folder {
            } else if !is_told(&path) && !is_out {
                there.insert(path, cloud.shown(id));
            }
        }
        for path in held.iter().filter_map(|id| self.synced_path(id)) {
            here.retain(|other, _| !other.starts_with(&path) || there.contains_key(other));
        }
        // A new folder is not made there for what does not sync alone. The deepest come first.
        let links = self.links();
        let folders: Vec<PathBuf> = here.keys().rev().cloned().collect();
        for folder in folders {
            let mut unsynced = links.iter().chain(issues.iter().map(|issue| &issue.path));
            let holds_unsynced = unsynced.any(|path| *path != folder && path.starts_with(&folder));
            let is_bare = !here
                .keys()
                .any(|path| *path != folder && path.starts_with(&folder));
            if here[&folder].is_none() && !there.contains_key(&folder) && holds_unsynced && is_bare
            {
                here.remove(&folder);
            }
        }
        there.retain(|path, _| !is_missing(path));
        if here == there {
            Ok(())
        } else {
            Err(format!(
                "the sides differ: here {here:?}, there {there:?}, and the user was told of {issues:?}"
            ))
        }
    }

    /// Where the base has `id`, whatever is there by now.
    fn base_place(&self, id: &str) -> Option<PathBuf> {
        let store = self.database.store();
        let mut names = Vec::new();
        let mut at = id.to_owned();
        while let Some(item) = store.base_item(self.root, &item_id(&at)).unwrap() {
            names.push(item.name.as_str().to_owned());
            at = item.parent.as_str().to_owned();
        }
        (!names.is_empty()).then(|| names.iter().rev().collect())
    }

    /// Where the synced item `id` is here, wherever the user moved it.
    fn synced_path(&self, id: &str) -> Option<PathBuf> {
        let item = self.database.store().base_item(self.root, &item_id(id));
        let inode = item.unwrap()?.local.identity.inode;
        let user = self.user.borrow();
        let is_it = |path: &PathBuf| by_system::number(path).is_ok_and(|number| number == inode);
        let path = user.all().into_iter().find(is_it)?;
        Some(by_system::below(&user.root, &path))
    }

    /// The links in the sync folder.
    fn links(&self) -> Vec<PathBuf> {
        let user = self.user.borrow();
        let mut paths = user.all();
        paths.retain(|path| path.is_symlink());
        let relative = |path: &PathBuf| by_system::below(&user.root, path);
        paths.iter().map(relative).collect()
    }

    /// What is where in the sync folder, by path, without links and names of ours.
    fn map(&self) -> BTreeMap<PathBuf, Option<usize>> {
        let user = self.user.borrow();
        let mut map = BTreeMap::new();
        for path in user.all() {
            let kind = path.symlink_metadata().unwrap().file_type();
            if !kind.is_symlink() {
                let number = kind.is_file().then(|| {
                    let number = user.number_here(&path);
                    // An online-only file that lost its mark has nothing in it.
                    assert!(number.is_some() || user.on_demand.is_some());
                    number.unwrap_or(0)
                });
                let name = by_system::below(&user.root, &path);
                map.insert(name, number);
            }
        }
        map
    }

    /// `place`, one of the drive's item `id`, as it is called here: a file whose name another item of its folder has too
    /// was given one of its own.
    fn as_here(&self, id: &str, name: &str, place: &Path) -> PathBuf {
        let store = self.database.store();
        place.with_file_name(store.name_here(self.root, &item_id(id), name).unwrap())
    }

    /// Whether both sides have the same, but for the folders that are left out.
    fn agree(&self) -> Result<(), String> {
        let here = self.map();
        let mut there = {
            let cloud = self.fake.cloud();
            let place = |(id, node): (&String, &Node)| {
                let path = self.as_here(id, &node.shown_name(), &cloud.path(id));
                (path, cloud.shown(id))
            };
            let there: BTreeMap<_, _> = cloud.nodes.iter().map(place).collect();
            if there.len() != cloud.nodes.len() {
                return Err(format!("two items have one name here: {there:?}"));
            }
            there
        };
        let excluded = self.database.store().tree(self.drive).exclusions().unwrap();
        for folder in excluded {
            let cloud = self.fake.cloud();
            if cloud.nodes.contains_key(folder.as_str()) {
                let folder = cloud.path(folder.as_str());
                there.retain(|path, _| !path.starts_with(&folder));
            }
        }
        if here == there {
            Ok(())
        } else {
            Err(format!("the sides differ: here {here:?}, there {there:?}"))
        }
    }

    /// One change by somebody at the drive.
    fn use_drive(&mut self) {
        use_drive(&self.fake, &self.user, &mut self.script);
    }

    /// What may go wrong in one cycle, by the step at which it does.
    fn events(&mut self) -> Vec<(usize, Event)> {
        let count = [0, 1, 1, 2, 3][self.script.below(5)];
        (0..count)
            .map(|_| {
                let event = match self.script.below(8) {
                    0 => Event::Crash,
                    1 => Event::Fails,
                    2 => Event::Refuses(REFUSALS[self.script.below(REFUSALS.len())]),
                    3 => Event::Stop,
                    4 => Event::User,
                    5 | 6 => Event::Drive,
                    _ => Event::Fed,
                };
                (1 + self.script.below(90), event)
            })
            .collect()
    }

    /// What the drive and the clock do before a cycle.
    fn weather(&mut self) {
        if self.script.one_in(3) {
            let mood = [
                Mood::Offline,
                Mood::Throttled,
                Mood::Fails,
                Mood::Breaks,
                Mood::Differs,
                Mood::Later,
                Mood::StartAgain,
                Mood::Unheard,
                Mood::Full,
                Mood::Locked,
                Mood::LockedLate,
                Mood::Forbids,
                Mood::NeedsPermission,
            ][self.script.below(13)];
            let at = self.script.below(4);
            let mut moods = vec![mood];
            moods.extend(std::iter::repeat_n(Mood::Fine, at));
            self.fake.cloud().moods = moods;
        }
        if self.script.one_in(5) {
            self.fake.cloud().sessions.clear();
        }
        if self.script.one_in(8) {
            // Somebody sets the clock right.
            *self.now.lock().unwrap() -= self.script.below(3 * 24 * 3600) as i64;
        }
        let sessionless = self.script.one_in(6);
        self.fake.cloud().sessionless = sessionless;
        if self.user.borrow().google {
            let is_behind = self.script.one_in(4);
            self.fake.cloud().is_behind = is_behind;
        }
        self.pages.borrow_mut().size = [usize::MAX, 1, 2, 3][self.script.below(4)];
    }

    /// Changes go to the drive, as far as the user and the drive want that.
    fn goes_both_ways(&self) -> bool {
        self.two_way && self.writes != Writes::Never
    }

    /// Somebody changes what the account may do in the library.
    fn use_library(&self, script: &mut Script) {
        let mut cloud = self.fake.cloud();
        if cloud.library.is_none() {
            return;
        }
        let ids: Vec<String> = cloud.nodes.keys().cloned().collect();
        let picked = (!ids.is_empty()).then(|| ids[script.below(ids.len())].clone());
        cloud.library().closed = None;
        let line = match (script.below(13), picked) {
            (8 | 9, Some(id)) => {
                // Once, more often than it is asked, or up to the last question.
                let times = [1, 2, 3, usize::MAX][script.below(4)];
                cloud.hide(&id, times);
                format!("library: it does not have {id} any more, {times} times")
            }
            (10, _) => {
                let name = NAMES[script.below(NAMES.len())];
                cloud.library().picky.insert(name.to_owned());
                format!("library: it takes nothing that is called {name}")
            }
            (11, _) => {
                let failed = DriveError::Failed("a fault".to_owned());
                let says = [None, Some(Ok(None)), Some(Err(failed))][script.below(3)].clone();
                let line = format!("library: whether a file is checked out: {says:?}");
                cloud.library().says_instead = says;
                line
            }
            (12, _) => {
                let library = cloud.library();
                library.checks_out = !library.checks_out;
                library.tells_at_once = script.one_in(2);
                format!("library: files are checked out: {}", library.checks_out)
            }
            (0 | 1, Some(id)) => {
                cloud.deny(&id);
                format!("library: no access to {id} any more")
            }
            (2, _) => {
                cloud.allow_all();
                "library: access to everything".to_owned()
            }
            (3, picked) => {
                let folder = picked.filter(|id| cloud.is_folder(id));
                let folder = folder.unwrap_or_else(|| ROOT.to_owned());
                cloud.library().refuses.insert(folder.clone());
                format!("library: nothing goes into {folder}")
            }
            (4, _) => {
                cloud.library().refuses.clear();
                cloud.library().picky.clear();
                "library: everything may be written".to_owned()
            }
            (5, _) => {
                let why = if script.one_in(2) {
                    DriveError::LibraryClosed
                } else {
                    DriveError::LibraryNotFound
                };
                cloud.library().closed = Some(why.clone());
                format!("library: {why}")
            }
            _ => return,
        };
        drop(cloud);
        self.user.borrow_mut().log.push(line);
    }

    /// What the watcher tells `worker` of what was done here since.
    fn tell(&self, worker: &mut Worker<Fake>) {
        let mut user = self.user.borrow_mut();
        let mut places: Vec<Watched> = std::mem::take(&mut user.reported)
            .into_iter()
            .map(|(path, depth)| Watched {
                path: by_system::below(&user.root, &path),
                depth,
                own: false,
            })
            .collect();
        // As the watcher does: sorted, and nothing inside what is looked at whole.
        places.sort_by(|a, b| (&a.path, a.depth).cmp(&(&b.path, b.depth)));
        places.dedup_by(|b, a| {
            a.path == b.path || a.depth == Depth::Tree && b.path.starts_with(&a.path)
        });
        if self.watched && !places.is_empty() {
            let report = Report {
                scan: Scan::Places(places),
                open: Vec::new(),
                more_open: false,
            };
            worker.note(Message::Watch(0, Update::Look(report)));
        }
    }

    /// A course of random events, then quiet.
    fn course(&mut self) -> Result<(), String> {
        let rounds = 2 + self.script.below(6);
        self.two_way = self.script.one_in(2);
        self.watched = self.script.one_in(2);
        let folder_tags = self.script.one_in(2);
        self.fake.cloud().folder_tags = folder_tags;
        // From a number of its own, so that the courses of earlier seeds stay what they were.
        let takes_ids = Script(self.script.0 ^ 0x1d5).one_in(2);
        self.fake.cloud().takes_ids |= takes_ids;
        let comes_out_alone = Script(self.script.0 ^ 0x2b7).one_in(2);
        self.fake.cloud().comes_out_alone = comes_out_alone;
        self.chooses = Script(self.script.0 ^ 0x3c9).one_in(3);
        let mut choices = Script(self.script.0 ^ 0x4db);
        let mut kept = Script(self.script.0 ^ 0x5e1);
        let settles = kept.one_in(2);
        // The user takes their time with an answer, and the program ends before and after it.
        let mut asks = Script(self.script.0 ^ 0x6f7);
        let mut cuts = Script(self.script.0 ^ 0x8a3);
        let is_slow = asks.one_in(2);
        if is_slow && asks.one_in(2) {
            self.limits = Limits::new(50, 2).unwrap();
        }
        // Only a world with files on demand does anything with this.
        let mut demands = Script(self.script.0 ^ 0x9d1);
        // Not in every course, and in none of those below that are played for something else.
        let mut bins = Script(self.script.0 ^ 0xb7f);
        let uses_bin = bins.one_in(2);
        let mut site = Script(self.script.0 ^ 0xc31);
        if self.fake.cloud().library.is_some() {
            self.two_way = true;
            self.writes = [Writes::Allowed, Writes::Untried, Writes::Never][site.below(3)];
            let checks_out = self.writes == Writes::Untried && site.one_in(2);
            let keeps_out = site.one_in(3);
            let mut cloud = self.fake.cloud();
            (cloud.library().checks_out, cloud.library().keeps_out) = (checks_out, keeps_out);
        }
        let mut worker = Some(self.worker());
        for _ in 0..rounds {
            for _ in 0..self.script.below(4) {
                self.use_drive();
            }
            if self.chooses && choices.one_in(2) {
                choose(
                    &self.database,
                    self.drive,
                    &self.fake,
                    &self.user,
                    &mut choices,
                );
            }
            for _ in 0..self.script.below(3) {
                let left_out = self.left_out();
                self.user.borrow_mut().act(&left_out);
            }
            if self.chooses && choices.one_in(4) {
                choose(
                    &self.database,
                    self.drive,
                    &self.fake,
                    &self.user,
                    &mut choices,
                );
            }
            if self.script.one_in(12) {
                self.two_way = !self.two_way;
                // The engine is started again for that.
                worker = None;
                self.restart();
                let line = format!("user: both ways: {}", self.two_way);
                self.user.borrow_mut().log.push(line);
            }
            self.use_library(&mut site);
            if self.writes == Writes::Never && site.one_in(4) {
                // The program writes down what the user wants, and ends before an engine has heard of it.
                (self.writes, self.tries_writing) = (Writes::Untried, true);
                worker = None;
                self.restart();
                let line = "user: the library is to be tried again".to_owned();
                self.user.borrow_mut().log.push(line);
            }
            self.use_on_demand(&mut demands);
            if uses_bin {
                self.use_bin(&mut bins);
            }
            if settles {
                self.settle_conflicts(&mut kept);
            }
            self.weather();
            if self.pages.borrow().known.is_some() && self.script.one_in(8) {
                let kind = if self.script.one_in(3) {
                    ResyncKind::ApplyDifferences
                } else {
                    ResyncKind::UploadDifferences
                };
                self.resync(kind);
                self.was_listed_again |= kind == ResyncKind::UploadDifferences;
                self.was_resynced = true;
                let line = format!("drive: a resync, {kind:?}");
                self.user.borrow_mut().log.push(line);
            }
            match self.script.below(6) {
                0 => {}
                // The rest of the listing comes later.
                1 => self.feed_page(false),
                _ => self.feed(),
            }
            let drive = {
                let cloud = self.fake.cloud();
                (cloud.nodes.clone(), cloud.finished())
            };
            let mut one = worker.take().unwrap_or_else(|| self.worker());
            self.tell(&mut one);
            one.settings.large_files_wait = self.script.one_in(4).then_some(1000);
            let went_both_ways = self.goes_both_ways();
            let mut events = self.events();
            if self.chooses && choices.one_in(2) {
                events.push((1 + choices.below(60), Event::Chooses));
            }
            if settles && kept.one_in(2) {
                // Also while the engine is at work for what they wanted before.
                events.push((1 + kept.below(60), Event::Decides));
            }
            if is_slow && asks.one_in(2) {
                // Also while a plan is made that knows nothing of the answer.
                events.push((1 + asks.below(30), Event::Answers));
            }
            if cuts.one_in(3) {
                one.cut_after = Duration::ZERO;
                events.push((1 + cuts.below(60), Event::News));
            }
            let stops = self.script.one_in(4);
            if stops {
                // A page, or a choice, would be written with the same database.
                events.retain(|(_, event)| {
                    !matches!(event, Event::Fed | Event::Chooses | Event::Decides)
                });
                let how = if self.script.one_in(2) {
                    StateStop::Crash
                } else {
                    StateStop::DiskFull
                };
                stop_after(self.script.below(23) as u32, how);
            }
            self.hooks(&events);
            let result = catch_unwind(AssertUnwindSafe(|| one.cycle()));
            unhook();
            let line = match &result {
                Ok(end) => format!("cycle: {end:?}"),
                Err(crash) => format!("cycle: crash at {}", crash_name(&**crash)?),
            };
            self.user.borrow_mut().log.push(line);
            for (stop, verdict) in self.answers.take() {
                self.note_answer(&stop, verdict);
            }
            self.check_and_go_on()?;
            let is_disturbing =
                |event: &Event| matches!(event, Event::User | Event::Drive | Event::Fed);
            self.check_questions(events.iter().any(|(_, event)| is_disturbing(event)))?;
            let is_used = |(_, event): &(usize, Event)| matches!(event, Event::Drive | Event::Fed);
            // The answer was kept, or the program ended before that.
            if result.is_ok() {
                self.writes = one.view.writes;
                self.tries_writing &= self.writes == Writes::Untried;
            }
            if !went_both_ways && !events.iter().any(is_used) {
                let cloud = self.fake.cloud();
                if cloud.nodes != drive.0 && cloud.finished() == drive.1 {
                    return Err("the engine changed the drive".to_owned());
                }
            }
            if matches!(result, Ok(Ok(Next::Rest))) && events.is_empty() && !stops {
                self.is_up_to_date(&one)?;
            }
            if result.is_ok() {
                self.lists_conflicts(&one)?;
                self.note_questions(&one);
                if !is_slow || asks.one_in(2) {
                    self.answer(&one)?;
                }
                if one.is_stopping() || is_slow && asks.one_in(4) {
                    drop(one);
                    self.restart();
                    let line = "the program ended and began again".to_owned();
                    self.user.borrow_mut().log.push(line);
                } else {
                    worker = Some(one);
                }
            } else {
                drop(one);
                self.restart();
            }
            if is_slow && asks.one_in(3) {
                let line = "more than a day goes by".to_owned();
                self.user.borrow_mut().log.push(line);
                *self.now.lock().unwrap() += 25 * 3600;
            }
            *self.now.lock().unwrap() += 30;
        }
        if self.chooses && choices.one_in(2) {
            // In the end all is synced: then all has to be here.
            self.database
                .store()
                .set_exclusions(self.drive, &[])
                .unwrap();
            let line = "user: everything is synced".to_owned();
            self.user.borrow_mut().log.push(line);
        }
        self.rest(worker)
    }

    /// The engine says that nothing is left to do: then nothing may be, as far as it can know.
    fn is_up_to_date(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let is_told = self.pages.borrow().known == Some(self.fake.cloud().clock);
        // Of some things only the next full listing tells.
        let is_told = is_told && self.fake.cloud().untold.is_empty();
        if !self.goes_both_ways() || !is_told || worker.view.stop.is_some() {
            return Ok(());
        }
        self.agree_but_for(worker)
            .map_err(|problem| format!("it says that all is done: {problem}"))
    }

    /// The user looks at the conflicts, keeps one version of some and marks others as reviewed.
    fn settle_conflicts(&self, choices: &mut Script) {
        decide(&self.database, (self.drive, self.root), &self.user, choices);
    }

    /// While the engine rests no pair has a file that is not here, and nothing is left undone but for a
    /// reason the user is told.
    fn has_whole_pairs(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let store = self.database.store();
        let user = self.user.borrow();
        for record in store.conflicts(self.root, None, usize::MAX).unwrap() {
            if record.order.is_some() {
                // What is left to do on the drive waits until changes go there again.
                if self.goes_both_ways() && worker.issues.list().is_empty() {
                    return Err(format!("nobody does what the user wants: {record:?}"));
                }
                continue;
            }
            for file in [&record.original, &record.copy] {
                if !user.root.join(&file.path).is_file() {
                    return Err(format!("a file of a pair is not here: {record:?}"));
                }
            }
        }
        Ok(())
    }

    /// The user says what is to become of documents whose page they deleted; of some they say nothing yet.
    fn answer_links(&mut self, worker: &Worker<Fake>) {
        for issue in worker.view.issues.iter() {
            if issue.group == Group::LinkInTrash && self.script.one_in(3) {
                let id = issue.id.as_deref().unwrap();
                let count = self.shared.desk().want(vec![item_id(id)]);
                let line = format!("user: the document {id} is to come out of the trash: {count}");
                self.user.borrow_mut().log.push(line);
            }
            if issue.group != Group::LinkDeleted {
                continue;
            }
            let answer = match self.script.below(3) {
                0 => continue,
                1 => LinkAnswer::BringBack,
                _ => LinkAnswer::Trash,
            };
            let id = issue.id.as_deref().unwrap();
            let ids = [asya_drive_sync::RemoteId::new(id)];
            self.shared.desk().answer_links(&ids, answer);
            if answer == LinkAnswer::Trash {
                self.may_go.insert(id.to_owned());
                let mut cloud = self.fake.cloud();
                cloud.given_up.insert(id.to_owned());
                let content = cloud.nodes.get(id).and_then(|node| node.content);
                if let Some(content) = content {
                    self.user.borrow_mut().spared.remove(&content);
                }
            } else {
                self.fake.cloud().given_up.remove(id);
            }
            let line = format!("user: the document {id}: {answer:?}");
            self.user.borrow_mut().log.push(line);
        }
    }

    fn answer(&mut self, worker: &Worker<Fake>) -> Result<(), String> {
        if self.user.borrow().google {
            self.answer_links(worker);
        }
        let Some(stop) = self.waiting(worker) else {
            return Ok(());
        };
        let verdict = if self.script.one_in(2) {
            Verdict::Delete
        } else {
            Verdict::Restore
        };
        let answered = self.shared.desk().answer(stop.id, verdict);
        if answered == Answered::Accepted {
            self.note_answer(&stop, verdict);
        }
        self.user
            .borrow_mut()
            .log
            .push(format!("user: {verdict:?}: {answered:?}"));
        if answered == Answered::Changed {
            return Err("a stop that is shown cannot be answered".to_owned());
        }
        Ok(())
    }

    /// Everybody rests: so must the engine, in the state it should be in.
    fn rest(&mut self, worker: Option<Worker<Fake>>) -> Result<(), String> {
        {
            let mut cloud = self.fake.cloud();
            cloud.moods.clear();
            cloud.is_behind = false;
            if let Some(library) = &mut cloud.library {
                library.closed = None;
                // Until it says that, nothing goes up.
                library.says_instead = None;
                // With that everything here is told of, and nothing could be compared.
                library.refuses.remove(ROOT);
            }
        }
        self.closes_all();
        let mut worker = worker.unwrap_or_else(|| self.worker());
        self.comes_to_rest(&mut worker)?;
        self.check()?;
        let is_untold = !self.fake.cloud().untold.is_empty();
        if !is_untold {
            self.compare(&worker)?;
        }
        // By then the drive was listed in full once more, which changes nothing but what the feed never
        // told of.
        *self.now.lock().unwrap() += crate::worker::LISTED_EVERY;
        self.comes_to_rest(&mut worker)?;
        self.check()?;
        self.compare(&worker)
    }

    /// No program has a file open any more.
    fn closes_all(&self) {
        if let Some(plain) = self.plain() {
            plain.open.lock().unwrap().clear();
        }
    }

    fn comes_to_rest(&mut self, worker: &mut Worker<Fake>) -> Result<(), String> {
        let mut quiet = 0;
        for _ in 0..60 {
            quiet = if self.rests(worker)? { quiet + 1 } else { 0 };
            self.check_and_go_on()?;
            if quiet == 2 {
                break;
            }
        }
        if quiet < 2 {
            return Err(format!("the engine does not rest: {:#?}", worker.view));
        }
        Ok(())
    }

    /// One cycle, long after the last; whether nothing was left to do.
    fn rests(&mut self, worker: &mut Worker<Fake>) -> Result<bool, String> {
        // Longer than any file waits.
        *self.now.lock().unwrap() += 25 * 3600;
        worker.issues.retry_now();
        worker.settings.large_files_wait = None;
        worker.cut_after = crate::worker::CUT_AFTER;
        self.feed();
        self.tell(worker);
        let is_quiet = match worker.cycle() {
            Ok(next) => next == Next::Rest && self.is_listed(),
            Err(halt) => {
                self.user.borrow_mut().log.push(format!("rest: {halt:?}"));
                false
            }
        };
        self.check_questions(false)?;
        self.lists_conflicts(worker)?;
        self.note_questions(worker);
        self.answer(worker)?;
        let waits = worker.view.stop.as_ref().is_some_and(|stop| !stop.answered);
        let is_asked = waits && !self.fake.cloud().nodes.is_empty();
        // What a library did not find once is asked for again, and only then it is gone and told of: the engine wakes for it.
        let is_missing = worker.missing_until().is_some();
        Ok(is_quiet && !is_asked && !is_missing)
    }

    fn compare(&self, worker: &Worker<Fake>) -> Result<(), String> {
        let user = self.user.borrow();
        let waits = worker.view.stop.as_ref().is_some_and(|stop| !stop.answered);
        if waits {
            // An empty drive: nothing is done, not even with what is left of a download.
            return Ok(());
        }
        let left = worker.journal.temp_files(self.bound_id()).unwrap();
        if !left.is_empty() {
            return Err(format!("a temporary file is still written down: {left:?}"));
        }
        self.has_whole_pairs(worker)?;
        let mut paths = Vec::new();
        below(&user.root, &mut paths);
        if let Some(left) = paths.iter().find(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with(".asya-drive-tmp"))
        }) {
            return Err(format!("{} was left behind", left.display()));
        }
        self.wishes_are_met(worker)?;
        self.can_be_read(&paths, worker)?;
        let here = user.here();
        let cloud = self.fake.cloud();
        let unknown: BTreeSet<PathBuf> = (worker.issues.list().into_iter())
            .filter(|issue| matches!(issue.group, Group::OnlineUnknown | Group::OnlineGone))
            .map(|issue| place_here(&issue.path))
            .collect();
        let is_taken_by_unknown = |cloud: &Cloud, id: &str| {
            let (mut names, mut at) = (Vec::new(), cloud.nodes.get(id));
            while let Some(node) = at {
                names.push(node.name.as_str());
                at = cloud.nodes.get(&node.parent);
            }
            let place = place_here(&names.iter().rev().collect::<PathBuf>());
            // Or a folder has its place that stays because such a file is in it.
            let is_file = (cloud.nodes.get(id)).is_some_and(|node| node.content.is_some());
            unknown.contains(&place)
                || is_file && unknown.iter().any(|path| path.starts_with(&place))
        };
        for (id, node) in &cloud.nodes {
            let Some(content) = cloud.shown(id).filter(|_| !self.is_left_out(&cloud, id)) else {
                continue;
            };
            let changed_here = node
                .history
                .iter()
                .any(|number| {
                    user.let_go.contains(number) && !user.spared.contains_key(number)
                        || user.gave_up(*number)
                })
                // While only downloading nobody is asked about a page that is gone.
                || node.is_document && !self.two_way;
            // Of a library that takes nothing everything is here, whatever was done to it.
            let changed_here = changed_here && self.writes != Writes::Never;
            let mut at = Some(id.as_str());
            let mut has_issue = false;
            while let Some(one) = at {
                // Or of the file that has its place, and stays until the user says what becomes of it: nobody knows
                // what it was, or the drive does not have it any more.
                has_issue |= worker.issues.has(one)
                    || is_taken_by_unknown(&cloud, one)
                    || self
                        .base_place(one)
                        .is_some_and(|had| unknown.contains(&place_here(&had)));
                at = cloud.nodes.get(one).map(|node| node.parent.as_str());
            }
            if !here.contains(&content) && !changed_here && !has_issue {
                return Err(format!(
                    "{id} = {content} ({}) is not here, and nobody was told",
                    cloud.path(id).display()
                ));
            }
        }
        if !cloud.is_shared {
            is_told_of_google(&cloud, &worker.issues.list())?;
        }
        if cloud.google {
            self.has_every_document(&cloud, &paths, &worker.issues.list())?;
            self.knows_what_was_deleted(&cloud, &worker.issues.list())?;
        }
        if self.goes_both_ways() {
            drop(cloud);
            drop(user);
            let mut kept = self.database.store().uploads(self.root).unwrap();
            if worker.takes_no_changes() {
                // What is remembered of a library as long as it takes nothing is no upload.
                kept.retain(|name| {
                    !crate::writes::is_apart(name) || name.starts_with(crate::overtaken::RECORD)
                });
            }
            // One the drive refuses is asked for again.
            let is_whole = worker.issues.list().iter().all(|issue| {
                is_on_both_sides(issue) || matches!(issue.group, Group::Links | Group::Special)
            });
            if is_whole && !kept.is_empty() {
                return Err(format!(
                    "uploads are kept that nobody goes on with: {kept:?}"
                ));
            }
            // Only what the user was told of may differ.
            return self.agree_but_for(worker);
        }
        // What was deleted there and never changed here is gone here too.
        for Gone { id, node, .. } in &cloud.gone {
            // What was changed here in a folder that is left out stays, and is nobody's from then on.
            let was_left_out = node
                .history
                .iter()
                .any(|number| user.left_out.contains(number));
            if was_left_out || self.is_left_out(&cloud, &node.parent) {
                continue;
            }
            let Some(content) = node.content.filter(|_| !cloud.nodes.contains_key(id)) else {
                continue;
            };
            let mut kept = user.kept.values();
            if kept.any(|kept| kept.keep == Keep::Here && kept.mine == Some(content)) {
                // The version that was kept is here in the place of the drive's.
                continue;
            }
            let was_moved = user.has_moved(&node.history);
            // Where the user put a file, it stays: also a version that came there later. Anywhere
            // else it must be gone.
            let holds = |path: &Path| {
                !user.moved_to.iter().any(|to| path.starts_with(to))
                    && path.is_file()
                    && user.number_here(path) == Some(content)
            };
            let is_left = paths.iter().any(|path| holds(path));
            if is_left && !was_moved && !self.kept_on.contains(id) {
                let has_issue = worker.issues.has(id)
                    || paths
                        .iter()
                        .filter(|path| holds(path))
                        .all(|path| self.is_told_at(path, worker));
                // After a crash it may have come again, and one the trash did not take is kept.
                let was_hit = user.log.iter().any(|line| cut_short(line));
                // It went up, the answer never came, and somebody deleted it there: here it never was synced.
                let is_unheard = id.starts_with("own")
                    && user
                        .log
                        .iter()
                        .any(|line| line.starts_with("cycle: Err(Drive("));
                if !has_issue && !was_hit && !is_unheard && !self.was_listed_again {
                    return Err(format!("{id} = {content} was deleted there and is here"));
                }
            }
        }
        Ok(())
    }

    /// Whether a program gets the content of every online-only file among `paths`, or the user is told why not.
    fn can_be_read(&self, paths: &[PathBuf], worker: &Worker<Fake>) -> Result<(), String> {
        let Some(plain) = self.plain() else {
            return Ok(());
        };
        for path in paths.iter().filter(|path| !is_ours(path)) {
            let Some(marked) = plain.at(path) else {
                continue;
            };
            let mark = &marked.shows.mark;
            if self.stands_for_an_older_one(mark) && !self.is_told_of_the_history(path, worker) {
                return Err(format!(
                    "{} stands for an older version, and nobody was told where that is: {:?}",
                    path.display(),
                    worker.issues.list()
                ));
            }
            let is_there = self.fake.cloud().nodes.contains_key(mark.id.as_str());
            let is_readable = is_there && plain.supply().knows(marked.file, mark);
            if !is_readable && !self.is_told_at(path, worker) {
                return Err(format!(
                    "{} is online only and cannot be read, and nobody was told: {:?}",
                    path.display(),
                    worker.issues.list()
                ));
            }
        }
        Ok(())
    }

    /// Whether the drive, as far as its tree here says, has the item of `mark` in another version than that.
    fn stands_for_an_older_one(&self, mark: &asya_drive_sync::OnlineMark) -> bool {
        let id = item_id(mark.id.as_str());
        let store = self.database.store();
        let tree = store.tree(self.drive);
        let Some(item) = tree.item(&id).unwrap() else {
            return false;
        };
        let now = crate::convert::remote_item(&item, asya_drive_sync::Existence::Present, false);
        item.state == asya_drive_state::ItemState::Present
            && now.version().is_some_and(|now| now != mark.version)
            && tree.path_of(&id).unwrap().is_some()
    }

    /// Whether what the user is told of the online-only file `path`, if it is that nobody knows what it stands for, says
    /// where on the drive to look for it.
    fn is_told_of_the_history(&self, path: &Path, worker: &Worker<Fake>) -> bool {
        let user = self.user.borrow();
        let path = path.strip_prefix(&user.root).unwrap();
        let issues = worker.issues.list();
        let mut unknown = issues
            .iter()
            .filter(|issue| issue.group == Group::OnlineUnknown && issue.path == path);
        unknown.all(|issue| {
            let detail = issue.detail.as_deref().unwrap_or_default();
            !detail.contains("nobody can tell which file")
        })
    }

    /// Whether the user is told of the file `path`, or of a folder it is in.
    fn is_told_at(&self, path: &Path, worker: &Worker<Fake>) -> bool {
        let user = self.user.borrow();
        let path = path.strip_prefix(&user.root).unwrap();
        let issues = worker.issues.list();
        let mut problems = issues.iter().filter(|issue| !issue.group.is_synced());
        problems.any(|issue| path.starts_with(&issue.path))
    }

    /// What the database was told to be in the trash was deleted, and is no loss of access when it is gone
    /// for good later.
    fn knows_what_was_deleted(&self, cloud: &Cloud, issues: &[Issue]) -> Result<(), String> {
        let pages = self.pages.borrow();
        for (at, Gone { id, node, .. }) in cloud.gone.iter().enumerate() {
            // It came back, and is gone in another way by now.
            if cloud.gone[at + 1..].iter().any(|later| later.id == *id) {
                continue;
            }
            let told = pages.trashed.get(id);
            // Since then nobody took it out.
            let was_in_trash = told.is_some_and(|told| *told > node.changed);
            let mut left = issues
                .iter()
                .filter(|issue| issue.group == Group::LeftDrive);
            let is_told = left.any(|issue| issue.id.as_deref() == Some(id));
            if !cloud.nodes.contains_key(id) && was_in_trash && is_told {
                return Err(format!("{id} was in the trash, and is told as lost"));
            }
        }
        Ok(())
    }

    /// Whether every page among `paths` has its document on the drive, or the user is told why not.
    fn has_every_document(
        &self,
        cloud: &Cloud,
        paths: &[PathBuf],
        issues: &[Issue],
    ) -> Result<(), String> {
        for path in paths.iter().filter(|path| path.is_file()) {
            let Some(google::LinkCheck::Ours(target)) =
                read(path).map(|bytes| google::read_link_file(&bytes))
            else {
                continue;
            };
            let id = target.id.as_str();
            if cloud.nodes.contains_key(id) {
                continue;
            }
            let is_in_trash = cloud.trash.contains_key(id);
            // While only downloading nobody is told of copies, and what is gone for good says nothing.
            if !is_in_trash && !self.two_way {
                continue;
            }
            let relative = by_system::below(&self.user.borrow().root, path);
            // One in a folder that is left out does not sync, whatever it opens.
            let is_out = issues.iter().any(|issue| {
                matches!(
                    issue.group,
                    Group::OnlyHere | Group::LikeUnsynced | Group::StillHere
                ) && relative.starts_with(&issue.path)
            });
            // After a full listing nobody tells that something left the trash for good. It is found out when the drive is asked
            // for it, and until then it is told as in the trash. The user knows of it, and is asked nothing that could go wrong.
            let is_unheard = self.was_resynced
                && issues.iter().any(|issue| {
                    issue.group == Group::LinkInTrash && issue.id.as_deref() == Some(id)
                });
            let is_told = is_out
                || issues.iter().any(|issue| {
                    issue.path == relative
                        && if is_in_trash || is_unheard {
                            issue.group == Group::LinkInTrash && issue.id.as_deref() == Some(id)
                        } else {
                            issue.group == Group::LinkCopy && issue.detail.is_some()
                        }
                });
            if !is_told {
                return Err(format!(
                    "{} opens {id}, which is not there, and nobody was told: {issues:?}",
                    relative.display()
                ));
            }
        }
        Ok(())
    }

    fn bound_id(&self) -> asya_drive_local::RootId {
        let root = self.database.store().sync_roots(self.drive).unwrap();
        asya_drive_local::RootId::from_bytes(root[0].mark.id)
    }

    /// At the step `after` from now, `event`.
    fn hook(&self, after: usize, event: Event) {
        self.hooks(&[(after, event)]);
    }

    /// Each event at its step from now.
    fn hooks(&self, events: &[(usize, Event)]) {
        let events = events.to_vec();
        let mut met = 0;
        let mut script = Script(self.script.0 ^ 0xaa);
        let (user, fake) = (Rc::clone(&self.user), self.fake.clone());
        let (stoppers, pages) = (Rc::clone(&self.stoppers), Rc::clone(&self.pages));
        let teller = Rc::clone(&self.teller);
        let (database, drive, root) = (Arc::clone(&self.database), self.drive, self.root);
        let (shared, answers) = (Arc::clone(&self.shared), Rc::clone(&self.answers));
        let mut before = "";
        on_steps(move |what| {
            // What the step before removed took its mark with it. Some file systems, as ext4, give its number to the very
            // next file, which has none.
            if let Ok(user) = user.try_borrow()
                && let Some(plain) = &user.on_demand
            {
                plain.forget_gone();
            }
            // The looks into several folders count as one: what comes into one of them while the next is
            // looked into comes in the time no request to the drive can close.
            if std::mem::replace(&mut before, what) == LISTING && what == LISTING {
                return Ok(());
            }
            met += 1;
            let mut end = Ok(());
            for (_, event) in events.iter().filter(|(after, _)| *after == met) {
                user.borrow_mut().log.push(format!("{event:?} at {what}"));
                match event {
                    Event::Crash => resume_unwind(Box::new(Crashed(what))),
                    Event::Fails => end = Err(EIO),
                    Event::Refuses(code) => end = Err(*code),
                    Event::User => {
                        let turn = database.idle_turn();
                        // Nor can a content be fetched while another is written, on this one thread.
                        let is_fetching = tokio::runtime::Handle::try_current().is_ok();
                        let is_answered = turn.is_some() && !is_fetching;
                        let left_out = turn.map(|_turn| LeftOut::of(&database, drive, root));
                        let mut user = user.borrow_mut();
                        user.is_answered = is_answered;
                        user.act(&left_out.unwrap_or_default());
                        if user.on_demand.is_some() && script.one_in(2) {
                            user.use_online();
                        }
                        let plain = user.on_demand.clone();
                        if plain.is_some_and(|plain| script_of_pins(&plain, &mut script)) {
                            user.say_in_explorer();
                        }
                        user.is_answered = true;
                    }
                    Event::Chooses => {
                        if let Some(_turn) = database.idle_turn() {
                            choose(&database, drive, &fake, &user, &mut script);
                        }
                    }
                    Event::Decides => {
                        if let Some(_turn) = database.idle_turn() {
                            decide(&database, (drive, root), &user, &mut script);
                        }
                    }
                    Event::Answers => {
                        let shown = shared.shown().stop.clone();
                        if let Some(stop) = shown.filter(|stop| !stop.answered) {
                            let verdict = if script.one_in(2) {
                                Verdict::Delete
                            } else {
                                Verdict::Restore
                            };
                            let answered = shared.desk().answer(stop.id, verdict);
                            let line = format!("user: {verdict:?}: {answered:?}");
                            user.borrow_mut().log.push(line);
                            if answered == Answered::Accepted {
                                answers.borrow_mut().push((stop, verdict));
                            }
                        }
                    }
                    Event::Drive => use_drive(&fake, &user, &mut script),
                    Event::Fed => {
                        use_drive(&fake, &user, &mut script);
                        if let Some(_turn) = database.idle_turn() {
                            note_left_out(&database, drive, &fake.cloud(), &user);
                            let all = script.one_in(2);
                            pages.borrow_mut().feed(&database, drive, &fake, all);
                        }
                    }
                    Event::News => {
                        if let Some(teller) = &*teller.borrow() {
                            let _ = teller.send(Message::Look);
                        }
                    }
                    Event::Stop => {
                        if let Some(stopper) = stoppers.borrow().last() {
                            stopper.send_replace(true);
                        }
                    }
                }
            }
            end
        });
    }
}

/// Whether a line of the log says that a cycle ended early, or that a step of it failed.
fn cut_short(line: &str) -> bool {
    let starts = [
        "cycle: crash at ",
        // The disk of the database was full: what the cycle did last may not be recorded.
        "cycle: Err(Database(",
        "Crash at ",
        "Fails at ",
        "Refuses(",
        "Stop at ",
    ];
    starts.iter().any(|start| line.starts_with(start))
}

/// Whether what the user is told of is on both sides all the same.
fn is_on_both_sides(issue: &Issue) -> bool {
    let group = issue.group;
    group.is_synced() || group.is_notice() || matches!(group, Group::AsServed | Group::LivePhoto)
}

/// Whether the user was told of all that a drive of Google's kind cannot prevent.
fn is_told_of_google(cloud: &Cloud, issues: &[Issue]) -> Result<(), String> {
    let is_told = |groups: &[Group], id: &str| {
        let mut told = issues.iter().filter(|issue| groups.contains(&issue.group));
        told.any(|issue| issue.id.as_deref() == Some(id))
    };
    for (id, version) in &cloud.overtaken {
        // Once somebody saved it again after ours, nobody can tell any more if the answer was lost.
        let history = cloud.nodes.get(id).map(|node| node.history.as_slice());
        let is_ours_last = history
            .is_some_and(|history| history.len() > 1 && history[history.len() - 2] == *version);
        if is_ours_last && !is_told(&[Group::Overtaken, Group::MaybeOvertaken], id) {
            return Err(format!(
                "{version} of {id} was overtaken, and nobody was told"
            ));
        }
    }
    for folder in &cloud.trashed_by_us {
        for id in cloud.along(folder) {
            if !is_told(&[Group::TookAlong], &id) {
                return Err(format!(
                    "{id} is in the trash with {folder}, and nobody was told"
                ));
            }
        }
    }
    Ok(())
}

/// `act` at every step from now, which fails with the error it returns.
fn on_steps(act: impl FnMut(&'static str) -> Result<(), i32> + 'static) {
    let act = Rc::new(RefCell::new(act));
    let ours = Rc::clone(&act);
    // What `act` itself does with the engine or the disk takes steps too, and those are no steps of the cycle.
    crate::STEPS.set(Some(Box::new(move |what| {
        let Ok(mut act) = ours.try_borrow_mut() else {
            return Ok(());
        };
        (*act)(what).map_err(|_| what.to_owned())
    })));
    asya_drive_local::on_step(move |what| {
        let Ok(mut act) = act.try_borrow_mut() else {
            return Ok(());
        };
        (*act)(what).map_err(|code| {
            tracing::debug!(what, code, "refused");
            std::io::Error::from_raw_os_error(code)
        })
    });
}

/// The user looks at the conflicts of the root, keeps one version of some, and leaves both of others.
fn decide(
    database: &Database,
    (drive, root): (DriveKey, RootKey),
    user: &RefCell<User>,
    choices: &mut Script,
) {
    let reader = database.store().reader().unwrap();
    let Ok(page) = conflicts(&reader, drive, root, None, 100) else {
        return;
    };
    drop(reader);
    for shown in page.conflicts {
        let keep = match choices.below(6) {
            0 | 1 => Keep::Drive,
            2 | 3 => Keep::Here,
            4 => {
                let mut store = database.store();
                // What they wanted before is not wanted any more, unless it was begun.
                let is_ordered = shown.under_way.is_some();
                let withdrawn = store.withdraw_conflict(root, shown.key).unwrap();
                if is_ordered && withdrawn == Decided::Done {
                    user.borrow_mut().kept.remove(&shown.key);
                }
                assert_ne!(withdrawn, Decided::NotThere);
                let reviewed = store.review_conflict(root, shown.key).unwrap();
                assert_eq!(reviewed, withdrawn);
                continue;
            }
            _ => continue,
        };
        let mut user = user.borrow_mut();
        let number = |path: &Path| user.number_at(&user.root.join(path));
        let versions = (number(&shown.local.path), number(&shown.remote.path));
        let (seen, may_write) = (&shown.generation, || true);
        let answer = keep_version(database, (drive, root), shown.key, seen, keep, may_write);
        let answer = answer.unwrap();
        if answer == KeepAnswer::Accepted {
            user.keeps(shown.key, keep, versions);
        }
        let line = format!("user: keep {keep:?} of {:?}: {answer:?}", shown.remote.path);
        user.log.push(line);
    }
}

/// The user leaves a folder out that the program knows, or chooses one again.
fn choose(
    database: &Database,
    drive: DriveKey,
    fake: &Fake,
    user: &RefCell<User>,
    script: &mut Script,
) {
    let mut store = database.store();
    let mut excluded = store.tree(drive).exclusions().unwrap();
    let line = if !excluded.is_empty() && script.one_in(2) {
        let folder = excluded.remove(script.below(excluded.len()));
        format!("user: sync {} again", folder.as_str())
    } else {
        let mut folders = Vec::new();
        let mut open = vec![item_id(ROOT)];
        while let Some(folder) = open.pop() {
            let children = store.tree(drive).children(&folder).unwrap();
            let children = children.into_iter();
            let children = children.filter(|child| child.kind == Some(ItemKind::Folder));
            for child in children {
                if !open.contains(&child.id) && !folders.contains(&child.id) {
                    open.push(child.id.clone());
                    folders.push(child.id);
                }
            }
        }
        folders.retain(|folder| !excluded.contains(folder));
        if folders.is_empty() {
            return;
        }
        let folder = folders.swap_remove(script.below(folders.len()));
        let line = format!("user: sync {} no more", folder.as_str());
        excluded.push(folder);
        line
    };
    let answer = store.set_exclusions(drive, &excluded);
    drop(store);
    note_left_out(database, drive, &fake.cloud(), user);
    let mut user = user.borrow_mut();
    user.log.push(format!("{line}: {answer:?}"));
}

/// Remembers every content that is in a folder that is left out now.
fn note_left_out(database: &Database, drive: DriveKey, cloud: &Cloud, user: &RefCell<User>) {
    let excluded = database.store().tree(drive).exclusions().unwrap();
    if excluded.is_empty() {
        return;
    }
    let mut user = user.borrow_mut();
    for (id, node) in &cloud.nodes {
        if excluded
            .iter()
            .any(|folder| cloud.inside(id, folder.as_str()))
        {
            user.left_out.extend(&node.history);
        }
    }
}

/// Whether the engines took nothing away from the drive since the last look but what one of the `users`
/// [allows](User::allows).
fn check_there(fake: &Fake, users: &[&User]) -> Result<(), String> {
    let mut cloud = fake.cloud();
    let all = cloud.taken_away.len();
    let new = std::mem::replace(&mut cloud.checked, all);
    let mut taken = cloud.taken_away[new..].iter();
    match taken.find(|taken| !users.iter().any(|user| user.allows(**taken, &cloud))) {
        Some((lost, how)) => Err(format!(
            "content {lost} was {how} there, and the user still wants it"
        )),
        None => Ok(()),
    }
}

/// One change by somebody at a drive of Google's kind that no other has.
fn use_google(cloud: &mut Cloud, user: &RefCell<User>, script: &mut Script) -> Option<String> {
    let folders = cloud
        .nodes
        .iter()
        .filter(|(_, node)| node.content.is_none());
    let mut folders: Vec<String> = folders.map(|(id, _)| id.clone()).collect();
    folders.push(ROOT.to_owned());
    let folder = folders[script.below(folders.len())].clone();
    let name = NAMES[script.below(NAMES.len())];
    let pick = |ids: Vec<String>, script: &mut Script| {
        (!ids.is_empty()).then(|| ids[script.below(ids.len())].clone())
    };
    Some(match script.below(8) {
        0..=2 => {
            let number = user.borrow_mut().new_content();
            let id = cloud.add_document(&folder, name, number);
            format!("drive: new document {name} = {number} as {id} in {folder}")
        }
        3 => {
            // Whoever has that name already.
            let number = user.borrow_mut().new_content();
            let id = cloud.add(&folder, name, Some(number));
            format!("drive: new {name} = {number} as {id} in {folder}, whatever is there")
        }
        4 => {
            let id = pick(cloud.nodes.keys().cloned().collect(), script)?;
            let node = &cloud.nodes[&id];
            let is_in = node.parent == folder || node.also_in.contains(&folder);
            // Never a folder: two of them could be in one another.
            if is_in || node.content.is_none() {
                return None;
            }
            let changed = cloud.touch();
            let node = cloud.nodes.get_mut(&id).unwrap();
            node.also_in.push(folder.clone());
            node.changed = changed;
            format!("drive: {id} is in {folder} too")
        }
        5 | 6 => {
            let by_itself = cloud.trash.iter().filter(|(_, (_, by_itself))| *by_itself);
            let ids = by_itself.map(|(id, _)| id.clone()).collect();
            let id = pick(ids, script)?;
            if !cloud.bring_back(&id) {
                return None;
            }
            format!("drive: {id} is taken out of the trash")
        }
        _ if script.one_in(2) => {
            let files = cloud
                .nodes
                .iter()
                .filter(|(_, node)| node.content.is_some());
            let id = pick(files.map(|(id, _)| id.clone()).collect(), script)?;
            cloud.lose(&id);
            format!("drive: {id} is not shown to this account any more")
        }
        _ => {
            let files = cloud
                .trash
                .iter()
                .filter(|(_, (node, _))| node.content.is_some());
            let id = pick(files.map(|(id, _)| id.clone()).collect(), script)?;
            cloud.purge(&id);
            format!("drive: {id} is deleted for good")
        }
    })
}

/// One change by somebody at the drive.
fn use_drive(fake: &Fake, user: &RefCell<User>, script: &mut Script) {
    let mut cloud = fake.cloud();
    if cloud.google && script.one_in(2) {
        let line = use_google(&mut cloud, user, script);
        drop(cloud);
        user.borrow_mut().log.extend(line);
        return;
    }
    let mut folders: Vec<String> = cloud
        .nodes
        .iter()
        .filter(|(_, node)| node.content.is_none())
        .map(|(id, _)| id.clone())
        .collect();
    folders.push(ROOT.to_owned());
    let folder = folders[script.below(folders.len())].clone();
    let name = NAMES[script.below(NAMES.len())];
    let ids: Vec<String> = cloud.nodes.keys().cloned().collect();
    let picked = (!ids.is_empty()).then(|| ids[script.below(ids.len())].clone());
    let is_free = !cloud.taken(&folder, name);
    let line = match (script.below(10), picked) {
        (0..=2, _) if is_free => {
            let number = user.borrow_mut().new_content();
            let id = cloud.add(&folder, name, Some(number));
            let node = cloud.nodes.get_mut(&id).unwrap();
            node.altered = script.one_in(8);
            node.hashed = node.altered || !script.one_in(6);
            format!("drive: new {name} = {number} as {id} in {folder}")
        }
        (3, _) if is_free => {
            let id = cloud.add(&folder, name, None);
            format!("drive: folder {name} as {id} in {folder}")
        }
        (4 | 5, Some(id)) if cloud.nodes[&id].content.is_some() => {
            let number = user.borrow_mut().new_content();
            cloud.edit(&id, number);
            format!("drive: edit {id} = {number}")
        }
        (6, Some(id)) => {
            cloud.remove(&id);
            format!("drive: delete {id}")
        }
        (7 | 8, Some(id)) if is_free && !cloud.inside(&folder, &id) => {
            cloud.relocate(&id, &folder, name);
            format!("drive: move {id} to {}", cloud.path(&id).display())
        }
        (9, Some(id)) => {
            let changed = cloud.touch();
            cloud.nodes.get_mut(&id).unwrap().changed = changed;
            format!("drive: another tag for {id}")
        }
        _ => return,
    };
    drop(cloud);
    user.borrow_mut().log.push(line);
}

#[derive(Debug, Clone, Copy)]
enum Event {
    Crash,
    /// The disk, or a database, fails.
    Fails,
    /// The system refuses, with this error: also after what the step wrote down before it acts.
    Refuses(i32),
    User,
    /// Somebody changes the drive.
    Drive,
    /// The same, and the change feed tells of it at once, or begins to.
    Fed,
    /// The engine hears that something changed here: a plan that runs is cut short.
    News,
    /// The engine is told to stop.
    Stop,
    /// The user chooses other folders.
    Chooses,
    /// The user decides about conflicts, or changes their mind.
    Decides,
    /// The user answers the safety stop that is shown.
    Answers,
}

fn unhook() {
    crate::STEPS.set(None);
    asya_drive_local::no_hook();
    let _ = never_stopped();
}

/// Where a test's crash was; a real panic is an error.
fn crash_name(crash: &(dyn Any + Send)) -> Result<&'static str, String> {
    if let Some(Crashed(what)) = crash.downcast_ref::<Crashed>() {
        return Ok(what);
    }
    let text = crash
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| crash.downcast_ref::<&str>().map(|&text| text.to_owned()));
    Err(format!("a panic: {}", text.unwrap_or_default()))
}

fn account() -> AccountKey {
    AccountKey::new(ACCOUNT).unwrap()
}

fn quiet_crashes() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !info.payload().is::<Crashed>() {
                before(info);
            }
        }));
    });
}

proptest! {
    #![proptest_config(ProptestConfig {
        max_shrink_iters: 0,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn nothing_is_lost_and_both_sides_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play(seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn two_computers_with_one_drive_lose_nothing_and_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play_two(seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_a_google_drive_nothing_is_lost_and_both_sides_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::google(seed), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    /// Somebody takes access away and gives it back, closes the library or a folder of it, and wants files to be checked out.
    #[test]
    fn with_a_library_of_a_site_nothing_is_lost_and_both_sides_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::library(seed), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_a_library_and_files_on_demand_nothing_is_lost(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::library(seed).on_demand(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_files_on_demand_nothing_is_lost_and_both_sides_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::new(seed).on_demand(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_files_on_demand_of_a_google_drive_nothing_is_lost(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::google(seed).on_demand(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_files_on_demand_as_on_windows_nothing_is_lost_and_both_sides_come_to_rest(
        seed in any::<u64>(),
    ) {
        if let Err(problem) = play_in(World::new(seed).like_explorer(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn with_files_on_demand_of_a_google_drive_as_on_windows_nothing_is_lost(seed in any::<u64>()) {
        if let Err(problem) = play_in(World::google(seed).like_explorer(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn two_computers_of_which_one_is_like_windows_lose_nothing(seed in any::<u64>()) {
        if let Err(problem) = play_two_in(World::new(seed).like_explorer(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn two_computers_of_which_one_has_files_on_demand_lose_nothing(seed in any::<u64>()) {
        if let Err(problem) = play_two_in(World::new(seed).on_demand(), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }

    #[test]
    fn two_computers_with_one_google_drive_lose_nothing_and_come_to_rest(seed in any::<u64>()) {
        if let Err(problem) = play_two_in(World::google(seed), seed) {
            return Err(TestCaseError::fail(problem));
        }
    }
}

/// What two users with a computer each do to one drive.
fn two_courses(pair: &mut [World; 2]) -> Result<(), String> {
    let mut workers = [pair[0].worker(), pair[1].worker()];
    let check = |pair: &[World; 2]| {
        for world in pair {
            world.check_here()?;
        }
        {
            let users = [pair[0].user.borrow(), pair[1].user.borrow()];
            check_there(&pair[0].fake, &[&users[0], &users[1]])?;
        }
        pair.iter().for_each(World::has_again);
        Ok::<_, String>(())
    };
    let mut kept = Script(pair[0].script.0 ^ 0x5e1);
    let settles = kept.one_in(2);
    let mut demands = Script(pair[0].script.0 ^ 0x9d1);
    let mut bins = Script(pair[0].script.0 ^ 0xb7f);
    let uses_bin = bins.one_in(2);
    for _ in 0..2 + pair[0].script.below(5) {
        for (at, worker) in workers.iter_mut().enumerate() {
            let world = &mut pair[at];
            for _ in 0..world.script.below(3) {
                world.user.borrow_mut().act(&LeftOut::default());
            }
            world.use_on_demand(&mut demands);
            if uses_bin {
                world.use_bin(&mut bins);
            }
            if settles {
                world.settle_conflicts(&mut kept);
            }
            world.weather();
            if !world.script.one_in(4) {
                world.feed();
            }
            world.tell(worker);
            let before = world.fake.cloud().recycled.clone();
            let end = worker.cycle();
            world.user.borrow_mut().log.push(format!("cycle: {end:?}"));
            pair[1 - at].was_deleted_elsewhere(&before);
            check(&*pair)?;
            pair[at].lists_conflicts(worker)?;
            pair[at].answer(worker)?;
        }
    }
    {
        let mut cloud = pair[0].fake.cloud();
        cloud.moods.clear();
        cloud.is_behind = false;
    }
    pair.iter().for_each(World::closes_all);
    two_come_to_rest(pair, &mut workers, &check)?;
    let is_untold = !pair[0].fake.cloud().untold.is_empty();
    if is_untold {
        // Of some things only the next full listing tells.
        for world in &*pair {
            *world.now.lock().unwrap() += crate::worker::LISTED_EVERY;
        }
        two_come_to_rest(pair, &mut workers, &check)?;
    }
    for (world, worker) in pair.iter().zip(&workers) {
        world.compare(worker)?;
    }
    Ok(())
}

/// Both engines work until neither has anything left to do.
fn two_come_to_rest(
    pair: &mut [World; 2],
    workers: &mut [Worker<Fake>; 2],
    check: &impl Fn(&[World; 2]) -> Result<(), String>,
) -> Result<(), String> {
    let mut quiet = 0;
    for _ in 0..80 {
        let before = pair[0].fake.cloud().clock;
        let mut is_quiet = true;
        for (at, worker) in workers.iter_mut().enumerate() {
            let recycled = pair[at].fake.cloud().recycled.clone();
            is_quiet &= pair[at].rests(worker)?;
            pair[1 - at].was_deleted_elsewhere(&recycled);
            check(&*pair)?;
        }
        is_quiet &= pair[0].fake.cloud().clock == before;
        quiet = if is_quiet { quiet + 1 } else { 0 };
        if quiet == 2 {
            break;
        }
    }
    if quiet < 2 {
        return Err("the two engines do not come to rest".to_owned());
    }
    Ok(())
}

fn play_two(seed: u64) -> Result<(), String> {
    play_two_in(World::new(seed), seed)
}

fn play_two_in(first: World, seed: u64) -> Result<(), String> {
    let second = World::beside(&first, seed ^ 0x77);
    {
        let mut cloud = first.fake.cloud();
        cloud.takes_ids |= Script(seed ^ 0x1d5).one_in(2);
        cloud.is_shared = true;
    }
    let mut pair = [first, second];
    for world in &mut pair {
        world.two_way = true;
        world.watched = world.script.one_in(2);
    }
    let result = catch_unwind(AssertUnwindSafe(|| two_courses(&mut pair)));
    let problem = match result {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(problem)) => problem,
        Err(crash) => crash_name(&*crash).map_or_else(|text| text, str::to_owned),
    };
    let logs = pair.each_ref().map(|world| {
        let log = world.user.borrow().log.join("\n");
        format!("{log}\nhas: {:?}", world.names())
    });
    let (one, other) = (&logs[0], &logs[1]);
    Err(format!(
        "seed {seed}: {problem}\nfirst:\n{one}\nsecond:\n{other}"
    ))
}

/// The user gives themselves the permission to write to `path`, which a library that takes no changes took away.
#[cfg(unix)]
fn insist(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = fs::metadata(path).unwrap().permissions();
    let mode = permissions.mode();
    if mode & 0o200 == 0 {
        permissions.set_mode(mode | 0o200);
        fs::set_permissions(path, permissions).unwrap();
    }
}

/// On Windows nothing takes it.
#[cfg(windows)]
fn insist(_: &Path) {}

/// The course of `seed`; what went wrong, with all that happened.
fn play(seed: u64) -> Result<(), String> {
    play_in(World::new(seed), seed)
}

fn play_in(mut world: World, seed: u64) -> Result<(), String> {
    quiet_crashes();
    let result = catch_unwind(AssertUnwindSafe(|| world.course()));
    unhook();
    let problem = match result {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(problem)) => problem,
        Err(crash) => crash_name(&*crash).map_or_else(|text| text, str::to_owned),
    };
    let log = world.user.borrow().log.join("\n");
    let names = world.names();
    let shown = world.shared.shown();
    let (activity, issues) = (&shown.activity, &shown.issues);
    let log = format!("{log}\nhere: {names:?}\ndone: {activity:?}\nissues: {issues:?}");
    Err(format!("seed {seed}: {problem}\n{log}"))
}

/// The user renames a file, the engine brings the drive's next version into it, and only then another file
/// comes to the old name: that one becomes the item's version, and the renamed one stays, as a file of its
/// own.
#[test]
fn a_file_that_was_renamed_before_the_drives_version_came_stays_beside_its_successor() {
    play(2_143_838_864_455_847_576).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The database's disk is full when a new file of this computer is on the drive already, and it is deleted there before the
/// next cycle: nobody knows here that it was the same one, so it stays.
#[test]
fn a_file_whose_upload_was_never_recorded_stays_when_it_is_deleted_there() {
    let seed = 15_236_754_590_859_907_171;
    play_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// An online-only file is trashed unread, comes again from the drive and is written to, and then the first one is taken out of
/// the trash: what the user wrote replaces the version it stands for, and the user is told where that is.
#[test]
fn what_stands_for_a_version_that_was_saved_over_is_told_of() {
    let seed = 15_238_491_891_470_584_921;
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same, where the drive's next version is a new file in the place of the deleted one.
#[test]
fn a_file_that_was_renamed_before_it_was_saved_anew_there_stays_beside_its_successor() {
    let seed = 14_031_460_309_137_067_059;
    play_in(World::google(seed), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// A document is not shown to the account any more, another is made in its place, and the user moves the page: the page
/// becomes the new document's, and what the stop asked about has its answer.
#[test]
fn a_page_whose_document_was_followed_by_another_is_the_others() {
    let seed = 7_504_290_639_653_045_715;
    play_in(World::google(seed).like_explorer(), seed)
        .unwrap_or_else(|problem| panic!("{problem}"));
}

/// A document that the drive does not give back is gone altogether a moment later.
#[test]
fn a_document_that_goes_for_good_while_it_is_asked_for_is_told_of() {
    let seed = 11_871_382_750_316_823_403;
    play_in(World::google(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// A file is renamed there to the name of one that is online only and gone there: it stays where it was until the user has decided
/// about that one.
#[test]
fn a_file_renamed_to_the_place_of_one_that_is_gone_there_waits_for_it() {
    let seed = 14_807_907_241_718_917_056;
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The user opens a file in the very moment its content is let into it.
#[test]
fn a_file_opened_while_its_content_arrives_does_not_stop_the_course() {
    let seed = 2_396_958_791_201_728_026;
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
    let seed = 1_398_581_098_454_738_360;
    play_in(World::google(seed).like_explorer(), seed)
        .unwrap_or_else(|problem| panic!("{problem}"));
}

/// A new file there has the name of a folder that was deleted there, and that stays here for an online-only file nobody has any more:
/// it comes when the user has decided about that one.
#[test]
fn a_file_in_the_place_of_a_folder_that_waits_for_the_user_waits_too() {
    let seed = 16_548_786_180_425_896_241;
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The user lets a document go, nobody hears that it went, and somebody takes it out of the trash: the user is asked anew.
#[test]
fn a_document_somebody_took_out_of_the_trash_again_does_not_go_on_the_old_word() {
    let seed = 6_105_962_482_027_528_631;
    play_in(World::google(seed), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// Two names that no drive tells apart are left one after the other, and one of the files comes to the place of the other: that
/// one stays here under its new name, and its item has the next version.
#[test]
fn a_file_in_the_place_of_one_that_was_moved_away_is_its_next_version() {
    let seed = 13_688_740_222_389_251_852;
    play_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The drive lists everything anew, and has a new file with the name of one that is online only, gone there, and here without its mark: the
/// empty file that stands for it does not go up.
#[test]
fn an_online_only_file_without_its_mark_does_not_go_up_after_a_resync() {
    let seed = 12_347_071_843_336_012_438;
    play_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// What stands for a file that is always kept here lies in the desktop's trash, and not in the folder: there is nothing
/// here to fill.
#[test]
fn a_kept_file_in_the_desktops_trash_is_not_filled() {
    let seed = 14_569_442_503_134_223_039;
    play_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
    let seed = 6_315_327_630_281_961_219;
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
    let seed = 5_590_380_428_470_279_612;
    play_in(World::google(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// Courses that found something, once and for all.
#[test]
fn courses_of_before_come_to_rest() {
    // A file waits for the name of one that waits itself, while a third is tried again later.
    let seed = 16_176_009_204_688_686_141;
    play_in(World::new(seed), seed).unwrap();
    // The page of a document in the place of one that is gone.
    let seed = 6_848_897_265_255_786_771;
    play_in(World::google(seed), seed).unwrap();
}

/// The file that was sent first is hidden before anybody could say how it stands, or a folder is not found while what was
/// in it is to come back.
#[test]
fn the_courses_of_a_library_that_did_not_end_once_end() {
    for seed in [5_290_635_379_298_678_202, 8_135_839_893_966_600_007] {
        play_in(World::library(seed), seed).unwrap();
        play_in(World::library(seed).on_demand(), seed).unwrap();
    }
    let seed = 14_115_163_764_521_638_960;
    play_in(World::library(seed).on_demand(), seed).unwrap();
}

/// `ENGINE_SEED=1234 cargo test -p asya-drive-engine -- --ignored one_course --nocapture`.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_course() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play(seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with a drive of Google's kind.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_google_course() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::google(seed), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with the library of a site.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_library_course() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::library(seed), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with the library of a site and files on demand.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_library_course_on_demand() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::library(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with files on demand.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_course_on_demand() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

#[test]
#[ignore = "plays the one course its environment names"]
fn one_google_course_on_demand() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::google(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

#[test]
#[ignore = "plays the one course its environment names"]
fn one_course_of_two_on_demand() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_two_in(World::new(seed).on_demand(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with files on demand as on Windows.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_course_as_on_windows() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::new(seed).like_explorer(), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same with a Google Drive.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_google_course_as_on_windows() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_in(World::google(seed).like_explorer(), seed)
        .unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same for two computers.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_course_of_two_as_on_windows() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_two_in(World::new(seed).like_explorer(), seed)
        .unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same for two computers.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_google_course_of_two() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_two_in(World::google(seed), seed).unwrap_or_else(|problem| panic!("{problem}"));
}

/// The same for the course of two computers.
#[test]
#[ignore = "plays the one course its environment names"]
fn one_course_of_two() {
    let seed = std::env::var("ENGINE_SEED").unwrap().parse().unwrap();
    play_two(seed).unwrap_or_else(|problem| panic!("{problem}"));
}

mod plain;
mod scenarios;

/// Who may write everywhere, as the administrator of a test machine with Windows, wrote through a broken link of the model's: what
/// was "made here" then lay outside the folder.
#[test]
fn a_broken_link_leads_nowhere_for_an_administrator_too() {
    let place = tempfile::tempdir().unwrap();
    let link = place.path().join("link");
    // On Windows not everybody may make one.
    if by_system::broken_link(&link).is_ok() {
        assert!(link.is_symlink() && !link.exists());
        assert!(fs::write(&link, "through it").is_err());
        assert!(!link.exists());
    }
    play_in(
        World::google(8_815_195_613_694_901_765).on_demand(),
        8_815_195_613_694_901_765,
    )
    .unwrap();
}
