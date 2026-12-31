//! Asya Drive's sync planner (ARCHITECTURE §6): pure code that compares the base, the remote tree
//! and the local tree, and gives a [`Plan`]. It reads and changes nothing itself.
//!
//! # How a plan is made
//!
//! 1. **Which items are one item** (`merge`): the base's items are found on the remote side by
//!    id, and here by identity (file system id, inode, birth time) or, for a file saved by
//!    renaming, by place; what is left on both sides at the same place becomes one item too.
//! 2. **What becomes of each**: each side is compared with the base, never with the other. A
//!    change wins over a deletion; two changes of one content keep both versions; a deletion needs
//!    proof; a folder goes only when everything in it goes.
//! 3. **Names** (`naming`): who gets a name both want, and what one side cannot hold.
//! 4. **Order** (`order`): steps that can run one by one, deletions last.
//!
//! The same input always gives the same plan, and two sides in step give an empty one.
//!
//! # Running a plan
//!
//! A step is done when its [`checks`](Step::checks) hold right before it, and does nothing when
//! one does not. **A plan is never resumed:** after a crash, or a step that did nothing, the next
//! plan is made from what is there. That works because every step can be cut short anywhere: what
//! was done but not recorded looks as if both sides had made the same change, which only needs
//! recording. Four things are written down *before* a step acts, for the same reason:
//! [`BaseUpdate::forget`], [`BaseUpdate::adopt`], the name an [`Interim`] renaming gives, and the
//! mark [`BaseItem::removing`] on everything a deletion takes away.
//!
//! # Files on demand
//!
//! A file can be *online only* (ARCHITECTURE §7): shown here, without its content. It is that only where
//! the system's mark ([`LocalItem::online`]) and the base ([`BaseItem::online`]) name the same version of
//! the same item. Such a file is no content: never compared, hashed, sent or kept as a second version, so
//! what was deleted on the drive goes here even when it was moved here, unless the user, asked about it, said
//! that it stays ([`Choice::BringBack`]). Moving and deleting it here are
//! the user's doing, as for any file. When mark and base disagree the file is neither deleted nor sent:
//! the base, or the mark, is put right first and the next plan decides. A crash in the middle of
//! any of these steps leaves just such a disagreement. A root without them ([`OnDemand::on`]) gets all
//! content that is missing, and plans nothing else otherwise than it always did.

use std::collections::HashSet;

mod input;
mod merge;
mod names;
mod naming;
mod order;
mod plan;

#[cfg(feature = "fuzzing")]
pub mod simulation;

pub use input::{
    Base, BaseItem, Binding, Existence, Hash, Identity, InputError, Interim, Kind, Lately,
    LocalFacts, LocalHash, LocalItem, LocalKind, LocalRef, LocalTree, OnlineMark, RemoteId,
    RemoteItem, RemoteKind, RemoteRef, RemoteTree, Scan, Side, Timestamp, Version,
};
pub use names::{NameRules, conflict_name_of};
pub use plan::{
    Action, Adopt, BaseUpdate, Before, Check, Choice, DOUBTED_FILES, Decision, Limits, LocalPath,
    Mode, OnDemand, Options, Plan, Question, Reason, RemoteFolder, Report, Resync, Step, StepId,
    Stop, StopReason, Why,
};

use input::{NONE, at};
use merge::{Fate, Merge};

/// Compares the three trees and says what to do now.
///
/// `remote` must come from a settled state of the provider's change feed, read after everything
/// earlier plans did there; `local` from one scan. Older ones cost only steps that find their
/// checks failing. `rules` are the ones `remote` was made with.
#[must_use]
pub fn plan(
    base: &Base,
    remote: &RemoteTree,
    local: &LocalTree,
    options: &Options,
    rules: &dyn NameRules,
) -> Plan {
    plan_with(base, remote, local, options, rules, false)
}

/// What the base has and is not here, though nobody deleted it by that: it went missing in a folder
/// the user had left out, where they were told that nothing on the drive is deleted by it. Those are
/// the folders that are left out now, as `remote` says, and the `returned` ones, which were and have
/// been chosen again since the base was last compared with a whole scan. An item counts as in such a
/// folder when the base has it there or the drive has it there now.
///
/// The base has to forget them before the next [`plan`] is made: what is still on the drive then comes
/// again, if its folder is synced. `local` has to come from a scan that began after the folders
/// returned; of one that proves nothing missing this says nothing either, and they stay `returned`.
#[must_use]
pub fn not_deleted<S: std::hash::BuildHasher>(
    base: &Base,
    remote: &RemoteTree,
    local: &LocalTree,
    returned: &HashSet<RemoteId, S>,
    resync: Option<Resync>,
    rules: &dyn NameRules,
) -> Vec<RemoteId> {
    merge::not_deleted(base, remote, local, returned, resync, rules)
}

/// [`plan`]. `careless` is for the simulation only: it brings back the rule of an earlier planner,
/// by which a folder that is no longer synced left the base without a look at what was moved out of
/// it, and what had no folder there any more counted as still in it.
pub(crate) fn plan_with(
    base: &Base,
    remote: &RemoteTree,
    local: &LocalTree,
    options: &Options,
    rules: &dyn NameRules,
    careless: bool,
) -> Plan {
    if !local.present {
        return Plan {
            stops: vec![Stop {
                side: Side::Remote,
                reason: StopReason::FolderMissing,
                files: Vec::new(),
                online: Vec::new(),
                synced: files(&base.items),
            }],
            withheld: true,
            ..Plan::default()
        };
    }
    // Another folder at the path: nothing that was synced before says anything about it.
    let fresh_base = base.binding.local_root != local.item(0).facts.identity;
    let root = &remote.item(remote.root).id;
    let old_root = (!fresh_base && base.binding.remote_root != *root)
        .then(|| base.binding.remote_root.clone());
    let lately = if fresh_base {
        Lately::default()
    } else {
        base.lately
    };
    let mut merge = Merge::new(base, fresh_base, remote, local, options, rules, careless);
    let (stops, withheld) = safety(&mut merge, lately);
    let still_asked = still_asked(&merge);
    let came_back = came_back(&merge);
    let names = naming::name(&mut merge);
    let mut waiting = Vec::new();
    let ordered = if withheld {
        order::settling(&merge, &names)
    } else {
        let (ordered, stuck) = order::steps(&merge, &names);
        if merge.questions.is_empty() {
            let told = merge.reports.len();
            for node in stuck {
                merge.report_node(node, Reason::Blocked);
            }
            merge.tell_unsaid();
            if !ordered.is_empty() {
                // One of the steps may still clear the way.
                waiting = merge.reports.split_off(told);
            }
        }
        ordered
    };
    let wishes_done = if withheld {
        Vec::new()
    } else {
        merge.wishes_done()
    };
    let mut questions = merge.questions;
    questions.sort_unstable_by(|a, b| match (a, b) {
        (Question::Hash(a), Question::Hash(b)) => a.cmp(b),
        (Question::Exists(a), Question::Exists(b)) => a.cmp(b),
        (Question::Hash(_), _) => std::cmp::Ordering::Less,
        _ => std::cmp::Ordering::Greater,
    });
    questions.dedup();
    let mut reports = merge.reports;
    reports.sort_by_key(|report| (report.local, report.remote));
    reports.dedup();
    if !waiting.is_empty() {
        let told: HashSet<_> = reports
            .iter()
            .map(|report| (report.local, report.remote))
            .collect();
        waiting.retain(|report| !told.contains(&(report.local, report.remote)));
        waiting.sort_by_key(|report| (report.local, report.remote));
    }
    Plan {
        fresh_base,
        old_root,
        stops,
        withheld,
        still_asked,
        came_back,
        wishes_done,
        questions,
        steps: ordered,
        reports,
        waiting,
    }
}

fn files(items: &[BaseItem]) -> usize {
    items.iter().filter(|item| item.kind == Kind::File).count()
}

/// What the user was asked about and is not done with ([`Plan::still_asked`]).
fn still_asked(merge: &Merge<'_>) -> Vec<(Side, RemoteId)> {
    if merge.options.asked.is_empty() {
        return Vec::new();
    }
    let open = merge.nodes.iter().filter(|node| {
        node.base != NONE && (node.fate == Fate::Frozen || merge.deletes(node).is_some())
    });
    // What comes back leaves the base first.
    let open = open
        .map(|node| node.base)
        .chain(merge.dropped.iter().copied());
    let ids: HashSet<&RemoteId> = open.map(|base| &merge.base[at(base)].id).collect();
    let asked = merge.options.asked.iter();
    asked.filter(|(_, id)| ids.contains(id)).cloned().collect()
}

/// What the user was asked about, decided, and is on both sides again ([`Plan::came_back`]).
fn came_back(merge: &Merge<'_>) -> Vec<(Side, RemoteId)> {
    let decided = merge.options.decisions.iter();
    let decided: Vec<_> = decided
        .filter(|decided| merge.is_asked(decided.side, &decided.id))
        .collect();
    if decided.is_empty() {
        return Vec::new();
    }
    // One that somebody moved, there, into a folder that is not synced goes from here all the same.
    let back = merge.nodes.iter().filter(|node| {
        node.base != NONE && node.fate == Fate::Keep && node.has_local() && node.has_remote()
    });
    let ids: HashSet<&RemoteId> = back.map(|node| &merge.base[at(node.base)].id).collect();
    let back = decided.iter().filter(|decided| ids.contains(&decided.id));
    back.map(|decided| (decided.side, decided.id.clone()))
        .collect()
}

/// The safety limits: the stops, and whether nothing may be done now. Deletions not proven yet, those that
/// wait until the base or a mark is put right, and those of the last hours count too, or a mass deletion in
/// many parts would pass below the limits. A file the user was asked about is never deleted without an
/// answer, whatever the limits say by now. Where a deletion may be none, fewer need an answer
/// ([`Options::doubts_deletions`]).
fn safety(merge: &mut Merge<'_>, lately: Lately) -> (Vec<Stop>, bool) {
    let synced = files(merge.base);
    // What there was before those deletions.
    let before = synced + lately.local + lately.remote;
    let empty = merge.remote.order.is_empty();
    let mut stops = Vec::new();
    let mut withheld = false;
    for side in [Side::Local, Side::Remote] {
        let mut asked = 0;
        let mut done = match side {
            Side::Local => lately.local,
            Side::Remote => lately.remote,
        };
        let mut pending: Vec<&RemoteId> = Vec::new();
        let mut online: Vec<RemoteId> = Vec::new();
        let doubts = merge.options.doubts_deletions && side == Side::Local;
        let mut went_with_folder = false;
        for (index, node) in (0..).zip(&merge.nodes) {
            // Deleted before a crash, and not recorded yet.
            done += usize::from(merge.was_deleted(index) == Some(side));
            if node.folder || node.base == NONE {
                continue;
            }
            let id = &merge.base[at(node.base)].id;
            let ask =
                side == Side::Local && node.fate == Fate::Frozen && (node.doomed || node.settles);
            let counts = ask || merge.deletes(node) == Some(side);
            let is_open = empty && side == Side::Local;
            if counts && (is_open || !merge.agreed(side, node)) {
                asked += usize::from(ask);
                pending.push(id);
                went_with_folder |= merge.is_folder_gone(node);
                if merge.is_online(index) {
                    online.push(id.clone());
                }
            }
        }
        let reason = if side == Side::Local && empty && !pending.is_empty() {
            StopReason::LooksEmpty
        } else if pending.iter().any(|id| merge.is_asked(side, id))
            || !pending.is_empty() && merge.options.limits.exceeded(done + pending.len(), before)
            || doubts
                && !pending.is_empty()
                && (went_with_folder || done + pending.len() > plan::DOUBTED_FILES)
        {
            StopReason::TooMany
        } else {
            continue;
        };
        withheld = true;
        // The user is asked only about what is certain; until then there are the questions.
        if reason == StopReason::LooksEmpty || asked == 0 {
            let mut files: Vec<RemoteId> = pending.into_iter().cloned().collect();
            files.sort_unstable();
            online.sort_unstable();
            stops.push(Stop {
                side,
                reason,
                files,
                online,
                synced,
            });
        }
    }
    if stops
        .iter()
        .any(|stop| stop.reason == StopReason::LooksEmpty)
    {
        // Asking for every single item would not say more than asking for all of them again.
        merge
            .questions
            .retain(|question| matches!(question, Question::Hash(_)));
    }
    (stops, withheld)
}
