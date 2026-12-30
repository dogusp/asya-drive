//! The page of the files that changed in two places (DESIGN §10): what the user wants of them, and what
//! became of that. How the list is read is in [`super::lists`], and how a choice is taken back in
//! [`super::choosing`].
//!
//! - **A choice is about what the user saw.** It carries the state of both versions as they were on screen
//!   when the button was pressed, never one that was read later; the background service does nothing for
//!   another one.
//! - **Every choice can be taken back** for 8 seconds, whatever it is about.
//! - **"All" ends at the newest one that was on screen.** The background service takes the ids of the cards,
//!   so those further down that are not read yet are read first. One that came later stays in the list, and so
//!   does one that has no card.
//! - **What was not done is said**: on the card, when it shows, else in a toast that leads to the page.

use std::collections::HashSet;

use asya_drive_ipc::types::{
    CONFLICTS_MAX, ChangeResult, Conflict, ConflictAnswer, ConflictResult, KeptVersion, LeavingWait,
};

use super::{
    Account, Call, CallError, Machine, Offer, Page, Reply,
    lists::{
        FAILED, Kind, Listing, NOT_DONE, READING, READING_BEFORE, around, is_mark, not_read,
        reading, span,
    },
};
use crate::accounts::{
    conflicts::{self, Stands},
    format::Clock,
    paged::{Listed, Paged, Paging as _},
    service::Service,
    system::HERE,
    view::{Action, Button, ListRow, ListView},
};

/// The key of the row about those that can't be listed.
const NOT_FOUND: &str = "not found";

/// What the user wants of files that changed in two places.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Decision {
    /// Only one version of this conflict.
    Keep {
        /// Its id.
        conflict: u64,
        /// The state of both versions as they were on screen.
        generation: String,
        /// The version.
        keep: KeptVersion,
    },
    /// Both versions of this one.
    Both(u64),
    /// Both versions of all of these.
    All(Vec<u64>),
}

/// A decision, with what is said of it later: the conflict may have left the list by then.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Decided {
    /// What the user wants.
    pub decision: Decision,
    /// The name of the file; empty for several.
    pub name: String,
    /// This computer's version is on the drive too.
    pub uploaded: bool,
}

impl Decided {
    /// The button that was pressed for it, and on which card.
    fn pressed(&self) -> Option<(u64, Action)> {
        match &self.decision {
            Decision::Keep { conflict, keep, .. } => Some((*conflict, button_of(*keep))),
            Decision::Both(id) => Some((*id, Action::KeepBoth)),
            Decision::All(_) => None,
        }
    }

    /// The conflicts it takes out of the list.
    fn let_go(&self) -> &[u64] {
        match &self.decision {
            Decision::Keep { .. } => &[],
            Decision::Both(id) => std::slice::from_ref(id),
            Decision::All(ids) => ids,
        }
    }
}

const fn button_of(keep: KeptVersion) -> Action {
    match keep {
        KeptVersion::Local => Action::KeepHereVersion,
        KeptVersion::Remote | KeptVersion::Unknown => Action::KeepDriveVersion,
    }
}

/// The ids for **Keep both for all**, while they are read.
#[derive(Debug, Clone)]
struct Gathering {
    /// The call whose answer it goes on with.
    request: Option<u64>,
    ids: Vec<u64>,
}

/// The list on the page.
#[derive(Debug, Clone, Default)]
pub(super) struct ConflictList {
    pub(super) rows: Paged<Listed>,
    /// What keeps the account from doing what the user chooses.
    pub(super) waits_for: Option<LeavingWait>,
    /// Those of which the user chose a version that was another one by then.
    refused: HashSet<u64>,
    gathering: Option<Gathering>,
}

impl ConflictList {
    fn find(&self, id: u64) -> Option<&Conflict> {
        self.rows
            .rows()
            .filter_map(Listed::conflict)
            .find(|conflict| conflict.id == id)
    }

    /// How many conflicts of the held pages can't be listed.
    fn missing(&self) -> u64 {
        self.rows
            .rows()
            .map(|row| match row {
                Listed::Conflict(_) => 0,
                Listed::End { missing, .. } => *missing,
            })
            .fold(0, u64::saturating_add)
    }

    /// The rows with these keys are the first and the last on screen.
    pub(super) fn see(&mut self, first: &str, last: &str) {
        let mut keys: Vec<String> = vec![READING_BEFORE.to_owned()];
        keys.extend(self.rows.rows().map(Listed::key));
        keys.extend([NOT_FOUND, READING, FAILED].map(str::to_owned));
        if let Some(shown) = span(&keys, first, last) {
            let mut rows = shown
                .iter()
                .filter(|key| !is_mark(key) && *key != NOT_FOUND);
            let from = rows.next();
            let to = rows.next_back().or(from);
            self.rows
                .see(from.map(String::as_str), to.map(String::as_str));
        }
    }
}

impl Machine {
    // ---- Coming and going -----------------------------------------------------------------

    /// **Review** in the banner, and the page a notification asks for.
    pub(super) fn review_conflicts(&mut self) {
        if let Some(id) = self.leads_on() {
            self.open_conflicts(id);
        }
    }

    /// The page of the conflicts of the account shown.
    pub(super) fn open_conflicts(&mut self, id: String) {
        self.page = Page::Conflicts;
        self.listing = Some(Listing {
            account: id,
            kind: Kind::Conflicts(ConflictList::default()),
        });
    }

    /// **Review** in the toast on screen.
    pub(super) fn see_conflicts(&mut self) {
        let Some(Offer::Conflicts(id)) = self.toasts.front().and_then(|said| said.offer.clone())
        else {
            return;
        };
        if self.dialog.is_some() {
            return;
        }
        if !self.lists_conflicts(&id) {
            self.show_account(&id);
            if self.current.as_ref() == Some(&id) {
                self.review_conflicts();
            }
            if !self.lists_conflicts(&id) {
                return;
            }
        }
        self.toasts.pop_front();
    }

    /// Whether the conflicts of this account are on screen.
    fn lists_conflicts(&self, id: &str) -> bool {
        self.conflict_list()
            .is_some_and(|(account, _)| account == id)
    }

    fn conflict_list(&self) -> Option<(&str, &ConflictList)> {
        match self.listing.as_ref()? {
            Listing {
                account,
                kind: Kind::Conflicts(list),
            } => Some((account.as_str(), list)),
            _ => None,
        }
    }

    fn conflict_list_of(&mut self, id: &str) -> Option<&mut ConflictList> {
        match self.listing.as_mut()? {
            Listing {
                account,
                kind: Kind::Conflicts(list),
            } if account.as_str() == id => Some(list),
            _ => None,
        }
    }

    /// Reads on when a page had no conflict to show: the window can't say then what of it is on screen.
    pub(super) fn read_past_nothing(&mut self) {
        if let Some(Listing {
            kind: Kind::Conflicts(list),
            ..
        }) = &mut self.listing
            && list.rows.more()
            && !list.rows.rows().any(|row| row.conflict().is_some())
        {
            let last = list.rows.rows().last().map(Listed::key);
            list.rows.see(last.as_deref(), last.as_deref());
        }
    }

    // ---- What the daemon says ---------------------------------------------------------------

    /// `ConflictsChanged`: the status counts them, and the list may have others.
    pub(super) fn conflicts_changed(&mut self, id: String) {
        if let Some(list) = self.conflict_list_of(&id) {
            list.rows.renew();
        }
        self.news(id, Call::Status);
    }

    // ---- What the user wants --------------------------------------------------------------

    /// A button of the card with this key, whose versions were on screen as `stamp`; for
    /// [`Action::KeepAllBoth`] the key is the one of the newest card there was.
    pub(super) fn act_on_conflict(&mut self, key: &str, stamp: &str, action: Action) {
        if self.dialog.is_some() {
            return;
        }
        let Some((account, list)) = self.conflict_list() else {
            return;
        };
        let Ok(id) = key.parse::<u64>() else { return };
        let account = account.to_owned();
        let conflict = list.find(id).cloned();
        let is_held = list.gathering.is_some() || self.marks_all(&account);
        let decision = match action {
            Action::ShowDriveVersion | Action::ShowHereVersion => {
                if let Some(conflict) = conflict {
                    let version = if action == Action::ShowHereVersion {
                        conflict.local
                    } else {
                        conflict.remote
                    };
                    let path = if version.folder.is_empty() {
                        version.name
                    } else {
                        format!("{}/{}", version.folder, version.name)
                    };
                    self.show_path(account, path);
                }
                return;
            }
            Action::KeepAllBoth => {
                self.gather(&account, id);
                return;
            }
            Action::KeepBoth => Decision::Both(id),
            Action::KeepDriveVersion | Action::KeepHereVersion => {
                let keep = if action == Action::KeepHereVersion {
                    KeptVersion::Local
                } else {
                    KeptVersion::Remote
                };
                let can = |conflict: &Conflict| {
                    conflict.offers.contains(&keep) && conflict.under_way.is_none()
                };
                if !conflict.as_ref().is_none_or(can) {
                    return;
                }
                Decision::Keep {
                    conflict: id,
                    generation: stamp.to_owned(),
                    keep,
                }
            }
            _ => return,
        };
        // What **Keep both for all** is about to do would take the seconds of this one, or decide it twice.
        if is_held {
            return;
        }
        // A double click, and a card whose choice is made.
        if self.stand_of(&account, id) != Stands::Open {
            return;
        }
        let decided = Decided {
            decision,
            name: conflict
                .as_ref()
                .map(|conflict| conflict.remote.name.clone())
                .unwrap_or_default(),
            uploaded: conflict.is_some_and(|conflict| conflict.uploaded),
        };
        self.decide(&account, decided);
    }

    fn decide(&mut self, account: &str, decided: Decided) {
        if let Some(list) = self.conflict_list_of(account)
            && let Some((id, _)) = decided.pressed()
        {
            list.refused.remove(&id);
        }
        // The newer choice takes the toast, and with it the way back of the older one.
        self.commit_changes(None);
        self.call(Call::Decide(account.to_owned(), decided));
    }

    /// **Keep both for all**, of those up to the one with the id `newest`.
    fn gather(&mut self, account: &str, newest: u64) {
        let sending = self.marks_all(account);
        let Some(list) = self.conflict_list_of(account) else {
            return;
        };
        if sending || list.gathering.is_some() {
            return;
        }
        list.gathering = Some(Gathering {
            request: None,
            ids: Vec::new(),
        });
        self.gather_before(account, newest.saturating_add(1));
    }

    fn gather_before(&mut self, account: &str, before: u64) {
        let request = self.call(Call::ConflictIds(account.to_owned(), before));
        if let Some(list) = self.conflict_list_of(account) {
            if request.is_none() {
                list.gathering = None;
            } else if let Some(gathering) = &mut list.gathering {
                gathering.request = request;
            }
        }
    }

    /// A page of the ids for **Keep both for all** came.
    pub(super) fn conflicts_named(
        &mut self,
        account: &str,
        request: u64,
        result: Result<Reply, CallError>,
    ) {
        // The connection ends, and `lose_decisions` follows.
        if matches!(result, Err(CallError::Lost)) {
            return;
        }
        let goes_on = self.conflict_list().is_some_and(|(listed, list)| {
            listed == account
                && list
                    .gathering
                    .as_ref()
                    .is_some_and(|gathering| gathering.request == Some(request))
        });
        if !goes_on {
            // Leaving the page gives it up. It isn't said while a newer one is being done.
            let newer = self.marks_all(account)
                || self
                    .conflict_list()
                    .is_some_and(|(listed, list)| listed == account && list.gathering.is_some());
            if !newer && self.account(account).is_some() {
                self.say_of_conflicts(account, conflicts::NOT_MARKED.to_owned());
            }
            return;
        }
        let Some(list) = self.conflict_list_of(account) else {
            return;
        };
        let Some(gathering) = &mut list.gathering else {
            return;
        };
        let page = match result {
            Ok(Reply::Conflicts(page)) => page,
            result => {
                list.gathering = None;
                let error = result.err().unwrap_or(CallError::Unsupported);
                self.not_done(account, &error, NOT_DONE);
                return;
            }
        };
        gathering.ids.extend(
            page.conflicts
                .iter()
                .filter(|conflict| conflict.under_way.is_none())
                .map(|conflict| conflict.id),
        );
        let is_full = gathering.ids.len() >= CONFLICTS_MAX;
        if let Some(before) = page.next.filter(|_| !is_full) {
            self.gather_before(account, before);
            return;
        }
        let mut ids = std::mem::take(&mut gathering.ids);
        list.gathering = None;
        // The rest stays in the list, and the toast has the number.
        ids.truncate(CONFLICTS_MAX);
        // One that has a choice of its own, sent or waiting, is decided already.
        ids.retain(|id| self.stand_of(account, *id) == Stands::Open);
        if ids.is_empty() {
            self.toast(conflicts::marked(0));
            return;
        }
        self.decide(
            account,
            Decided {
                decision: Decision::All(ids),
                name: String::new(),
                uploaded: false,
            },
        );
    }

    // ---- What became of it ----------------------------------------------------------------

    /// What the daemon said to a choice.
    pub(super) fn decision_answered(
        &mut self,
        id: &str,
        decided: Decided,
        result: Result<Reply, CallError>,
    ) {
        let answer = match result {
            Ok(Reply::Decided(answer)) => answer,
            result => {
                let error = result.err().unwrap_or(CallError::Unsupported);
                self.not_done(id, &error, NOT_DONE);
                return;
            }
        };
        let ConflictAnswer {
            result,
            change,
            count,
            waits_for,
        } = answer;
        match (result, change) {
            (ConflictResult::Waiting, Some(change)) => {
                let text = self.said_of(id, &decided, count, waits_for);
                self.conflict_waits(id, &change, decided, text);
            }
            (ConflictResult::Applied, _) => {
                let text = self.said_of(id, &decided, count, waits_for);
                self.toast(text);
                self.decision_holds(id, &decided);
                self.conflicts_changed(id.to_owned());
            }
            (result, _) => {
                self.decision_refused(id, &decided, result);
                self.conflicts_changed(id.to_owned());
            }
        }
    }

    fn said_of(
        &self,
        id: &str,
        decided: &Decided,
        count: u64,
        waits_for: Option<LeavingWait>,
    ) -> String {
        match &decided.decision {
            Decision::Keep { keep, .. } => {
                conflicts::kept(*keep, decided.uploaded, waits_for, self.service_of(id))
            }
            Decision::Both(_) => conflicts::kept_both(&decided.name),
            Decision::All(_) => conflicts::marked(count),
        }
    }

    /// The daemon did not do it: its versions are other ones, or it can't now.
    fn decision_refused(&mut self, id: &str, decided: &Decided, result: ConflictResult) {
        let text = conflicts::refused(result, self.service_of(id));
        if result == ConflictResult::Changed
            && let Some((conflict, _)) = decided.pressed()
            && let Some(list) = self.conflict_list_of(id)
            && list.find(conflict).is_some()
        {
            // The card says it, and a screen reader is told.
            list.refused.insert(conflict);
            self.list_news.send(text);
            return;
        }
        self.say_of_conflicts(id, text);
    }

    /// Says something about a choice, with the way to the page unless it shows.
    fn say_of_conflicts(&mut self, id: &str, text: String) {
        let offer = (!self.lists_conflicts(id)).then(|| Offer::Conflicts(id.to_owned()));
        self.say(text, offer, None);
    }

    /// The choice holds: the list shows it before it is read again.
    fn decision_holds(&mut self, id: &str, decided: &Decided) {
        let Some(list) = self.conflict_list_of(id) else {
            return;
        };
        if let Decision::Keep { conflict, keep, .. } = &decided.decision {
            list.rows.edit(|row| {
                if let Listed::Conflict(listed) = row
                    && listed.id == *conflict
                {
                    listed.under_way = Some(*keep);
                    listed.trouble = None;
                }
                true
            });
        } else {
            let gone: HashSet<u64> = decided.let_go().iter().copied().collect();
            list.rows.edit(|row| {
                row.conflict()
                    .is_none_or(|listed| !gone.contains(&listed.id))
            });
        }
    }

    /// The seconds of a choice are over, or it was taken back. `undoing`: the user wanted that.
    pub(super) fn decision_ended(
        &mut self,
        id: &str,
        decided: &Decided,
        undoing: bool,
        result: ChangeResult,
    ) {
        let refused = match result {
            ChangeResult::Applied => {
                self.decision_holds(id, decided);
                if undoing {
                    let text = if matches!(decided.decision, Decision::Keep { .. }) {
                        format!(
                            "It was too late to undo: the other copy is going to {}.",
                            HERE.trash
                        )
                    } else {
                        "It was too late to undo. Both copies are kept.".to_owned()
                    };
                    self.toast(text);
                }
                None
            }
            // The list says how it is.
            ChangeResult::Unknown => None,
            ChangeResult::Cancelled => {
                if undoing {
                    self.toast("Nothing was changed.".to_owned());
                }
                None
            }
            ChangeResult::Changed => Some(ConflictResult::Changed),
            ChangeResult::NotOffered => Some(ConflictResult::NotOffered),
            ChangeResult::UnderWay => Some(ConflictResult::UnderWay),
            ChangeResult::Failed => Some(ConflictResult::Unknown),
        };
        if let Some(result) = refused {
            self.decision_refused(id, decided, result);
        }
        self.conflicts_changed(id.to_owned());
    }

    /// The daemon went away, and with it what was to become of choices of these accounts.
    pub(super) fn lose_decisions(&mut self, mut accounts: Vec<String>) {
        if let Some(Listing {
            kind: Kind::Conflicts(list),
            ..
        }) = &mut self.listing
            && list.gathering.take().is_some()
        {
            self.toast(conflicts::NOT_MARKED.to_owned());
        }
        accounts.sort_unstable();
        accounts.dedup();
        for id in accounts {
            self.say_of_conflicts(
                &id,
                "Asya Drive can't tell whether your choice about files that changed in two places was \
                 saved."
                    .to_owned(),
            );
        }
    }

    // ---- How they stand -------------------------------------------------------------------

    /// The choices about conflicts of `id` that are on their way to the daemon.
    fn sent_decisions(&self, id: &str) -> impl Iterator<Item = &Decided> {
        self.calls.values().filter_map(move |call| match call {
            Call::Decide(account, decided) if account == id => Some(decided),
            _ => None,
        })
    }

    /// Whether **Keep both for all** is being done.
    fn marks_all(&self, id: &str) -> bool {
        self.sent_decisions(id)
            .any(|decided| matches!(decided.decision, Decision::All(_)))
    }

    /// How the conflict stands besides what the daemon says of it.
    fn stand_of(&self, id: &str, conflict: u64) -> Stands {
        let kept = self
            .waiting_conflicts(id)
            .find_map(|decided| match &decided.decision {
                Decision::Keep {
                    conflict: of, keep, ..
                } if *of == conflict => Some(Stands::Keeps(*keep)),
                _ => None,
            });
        kept.or_else(|| {
            self.sent_decisions(id)
                .filter_map(Decided::pressed)
                .find(|(of, _)| *of == conflict)
                .map(|(_, action)| Stands::Sending(action))
        })
        .unwrap_or_default()
    }

    // ---- What is drawn --------------------------------------------------------------------

    /// The page with the list.
    pub(super) fn conflicts_view(
        &self,
        account: &Account,
        list: &ConflictList,
        view: ListView,
        clock: &dyn Clock,
    ) -> (ListView, Vec<ListRow>) {
        let id = account.id();
        let is_held = list.gathering.is_some() || self.marks_all(id);
        // Out of the list unless the user takes that back.
        let hidden: HashSet<u64> = self
            .waiting_conflicts(id)
            .flat_map(Decided::let_go)
            .copied()
            .collect();
        let mut rows: Vec<ListRow> = list
            .rows
            .rows()
            .filter_map(Listed::conflict)
            .filter(|conflict| !hidden.contains(&conflict.id))
            .map(|conflict| {
                let stands = match self.stand_of(id, conflict.id) {
                    Stands::Open if is_held => Stands::Held,
                    stands => stands,
                };
                conflicts::row(
                    conflict,
                    stands,
                    list.refused.contains(&conflict.id),
                    list.waits_for,
                    Service::of(&account.summary),
                    clock,
                )
            })
            .collect();
        let newest = rows.first().map(|row| row.key.clone());
        let missing = list.missing();
        let mut empty =
            "When a file changes in two places, Asya Drive keeps both copies and lists them \
                         here."
                .to_owned();
        if list.rows.known() {
            if list.rows.failed() {
                rows.push(not_read());
            } else if list.rows.more() && (hidden.is_empty() || !rows.is_empty()) {
                rows.push(reading(READING));
            } else if missing > 0 && rows.is_empty() {
                empty = conflicts::missing(missing, false, list.waits_for);
            } else if missing > 0 {
                rows.push(conflicts::note(
                    NOT_FOUND,
                    conflicts::missing(missing, true, list.waits_for),
                ));
            }
        }
        if list.rows.earlier() {
            rows.insert(0, reading(READING_BEFORE));
        }
        let view = ListView {
            title: "Conflicts",
            // Over an empty list it would name files there are none of.
            body: newest
                .as_ref()
                .map(|_| conflicts::body(list.waits_for))
                .unwrap_or_default(),
            all: newest
                .as_ref()
                .map(|_| {
                    Button::new("Keep both for all", Action::KeepAllBoth)
                        .busy(list.gathering.is_some() || self.marks_all(id))
                })
                .unwrap_or_default(),
            newest: newest.unwrap_or_default(),
            ..view
        };
        let title = if missing > 0 {
            "No conflicts to show"
        } else {
            "No conflicts"
        };
        let mut view = around(
            view,
            list.rows.known(),
            list.rows.failed(),
            rows.is_empty(),
            ("files", title, empty.as_str()),
        );
        if view.empty_button.action == Some(Action::ReadAgain) {
            view.empty_title = "Couldn't read the list of conflicts";
        }
        (view, rows)
    }
}
