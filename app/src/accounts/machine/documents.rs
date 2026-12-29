//! What the page "Files that can't sync" does with the documents of a Google account (DESIGN §18.8): the
//! links that were deleted here, the documents in the drive's trash, and the pages of the drive in the
//! browser.
//!
//! - **A button for all means those that are there now.** The daemon takes ids, so all of the group are read
//!   first, and sent as they were read. One that joins later is asked about by itself.
//! - **Nothing goes to the trash unseen.** **Move all to trash…** asks once more, with the number, and only
//!   while its page still shows.
//! - **What was taken is said**, by the number the daemon gives, never by the number that was sent.

use std::collections::HashSet;

use asya_drive_ipc::{
    DaemonError,
    types::{DOCUMENTS_MAX, IssueGroup, IssueSection, LinkAnswer},
};

use super::{
    Call, CallError, Dialog, Effect, Machine, Offer, Page, Reply,
    lists::{NOT_DONE, PAUSED},
};
use crate::accounts::{
    service::Service,
    states::counted,
    view::{Action, Button, DialogKind, DialogView},
    words,
};

/// What the user wants of documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wish {
    /// Their links, made again.
    BringBack,
    /// Them, in the drive's trash.
    Bin,
    /// Them, out of it.
    Restore,
}

impl Wish {
    const fn group(self) -> IssueGroup {
        match self {
            Self::BringBack | Self::Bin => IssueGroup::LinkDeleted,
            Self::Restore => IssueGroup::LinkInTrash,
        }
    }

    fn call(self, account: String, items: Vec<String>) -> Call {
        match self {
            Self::BringBack => Call::AnswerLinks(account, LinkAnswer::BringBack, items),
            Self::Bin => Call::AnswerLinks(account, LinkAnswer::Trash, items),
            Self::Restore => Call::RestoreDocuments(account, items),
        }
    }

    /// What `call` was for.
    const fn of(call: &Call) -> Option<Self> {
        match call {
            Call::AnswerLinks(_, LinkAnswer::BringBack, _) => Some(Self::BringBack),
            Call::AnswerLinks(_, LinkAnswer::Trash, _) => Some(Self::Bin),
            Call::RestoreDocuments(..) => Some(Self::Restore),
            _ => None,
        }
    }

    /// What is said once `count` were taken.
    fn done(self, count: u64, service: Service) -> String {
        if count == 0 {
            return "Nothing was changed: these documents don't wait for an answer any more."
                .to_owned();
        }
        match self {
            Self::BringBack => format!(
                "{} with the next sync.",
                counted(count, "link comes back", "links come back")
            ),
            Self::Bin => format!(
                "{} to {} with the next sync.",
                counted(count, "document goes", "documents go"),
                service.bin
            ),
            Self::Restore => format!(
                "Asya Drive asks {service} to restore {} with the next sync.",
                counted(count, "document", "documents")
            ),
        }
    }
}

/// How far a wish about all documents of a group is.
#[derive(Debug, Clone)]
enum Stage {
    /// They are read.
    Reading {
        section: IssueSection,
        items: Vec<String>,
    },
    /// They are sent.
    Sending { left: Vec<String>, taken: u64 },
}

/// A wish about all documents of a group; one at a time.
#[derive(Debug, Clone)]
pub(super) struct Work {
    account: String,
    wish: Wish,
    /// The call whose answer it goes on with.
    request: Option<u64>,
    stage: Stage,
}

impl Machine {
    /// Whether changes of the account go both ways.
    pub(super) fn goes_both_ways(&self, id: &str) -> bool {
        self.account(id)
            .and_then(|account| account.syncing.root.as_ref())
            .is_some_and(|root| root.two_way)
    }

    /// Whether something is being done with `item`, or with any document of the group.
    pub(super) fn documents_busy(&self, id: &str, group: IssueGroup, item: Option<&str>) -> bool {
        let all = self
            .work
            .as_ref()
            .is_some_and(|work| work.account == id && work.wish.group() == group);
        all || self.calls.values().any(|call| {
            let (Call::AnswerLinks(account, _, items) | Call::RestoreDocuments(account, items)) =
                call
            else {
                return false;
            };
            account == id
                && Wish::of(call).is_some_and(|wish| wish.group() == group)
                && item.is_none_or(|item| items.iter().any(|sent| sent == item))
        })
    }

    /// The button of one document.
    pub(super) fn wish_for(&mut self, id: String, wish: Wish, item: String) {
        if self.documents_busy(&id, wish.group(), Some(&item)) {
            return;
        }
        if self.is_paused(&id) {
            self.toast(PAUSED.to_owned());
            return;
        }
        self.call(wish.call(id, vec![item]));
    }

    /// The button for all of a group.
    pub(super) fn wish_for_all(&mut self, id: String, wish: Wish, section: IssueSection) {
        if self.documents_busy(&id, wish.group(), None) {
            return;
        }
        if self.work.is_some() {
            self.toast(words::STILL_WORKING.to_owned());
            return;
        }
        if self.is_paused(&id) {
            self.toast(PAUSED.to_owned());
            return;
        }
        self.work = Some(Work {
            account: id,
            wish,
            request: None,
            stage: Stage::Reading {
                section,
                items: Vec::new(),
            },
        });
        self.read_ids(None);
    }

    fn read_ids(&mut self, after: Option<String>) {
        let Some(Work {
            account,
            wish,
            stage: Stage::Reading { section, .. },
            ..
        }) = &self.work
        else {
            return;
        };
        let call = Call::IssueIds(account.clone(), wish.group(), *section, after);
        self.go_on_with(call);
    }

    /// Makes the next call of the work, which ends when there is nobody to ask.
    fn go_on_with(&mut self, call: Call) {
        let request = self.call(call);
        if request.is_none() {
            self.work = None;
        } else if let Some(work) = &mut self.work {
            work.request = request;
        }
    }

    /// A page of the documents came.
    pub(super) fn ids_read(&mut self, request: u64, result: Result<Reply, CallError>) {
        let Some(work) = self
            .work
            .as_mut()
            .filter(|work| work.request == Some(request))
        else {
            return;
        };
        let Stage::Reading { items, .. } = &mut work.stage else {
            return;
        };
        match result {
            Ok(Reply::IssueItems(page)) => {
                let after = page
                    .items
                    .last()
                    .filter(|_| page.more)
                    .map(|last| last.id.clone());
                items.extend(page.items.into_iter().filter_map(|item| item.item));
                if after.is_some() {
                    self.read_ids(after);
                } else {
                    self.all_read();
                }
            }
            result => {
                let id = work.account.clone();
                self.work = None;
                self.not_done(&id, &problem(result), NOT_DONE);
            }
        }
    }

    /// All documents of the group are known.
    fn all_read(&mut self) {
        let Some(Work {
            account,
            wish,
            stage: Stage::Reading { mut items, .. },
            ..
        }) = self.work.take()
        else {
            return;
        };
        let mut seen = HashSet::new();
        items.retain(|item| seen.insert(item.clone()));
        if items.is_empty() {
            self.wish_ended(&account, wish, 0);
        } else if wish == Wish::Bin {
            // Nobody is asked about a page they have left.
            let here = self.page == Page::Files
                && self.current.as_ref() == Some(&account)
                && self.dialog.is_none();
            if here {
                let question = self.next_question();
                self.dialog = Some(Dialog::Documents {
                    account,
                    items,
                    question,
                });
            }
        } else {
            self.send(account, wish, items);
        }
    }

    /// **Move to trash** in the dialog.
    pub(super) fn confirm_bin(&mut self) {
        if !matches!(self.dialog, Some(Dialog::Documents { .. })) || self.work.is_some() {
            return;
        }
        if let Some(Dialog::Documents { account, items, .. }) = self.dialog.take() {
            self.send(account, Wish::Bin, items);
        }
    }

    fn send(&mut self, account: String, wish: Wish, left: Vec<String>) {
        self.work = Some(Work {
            account,
            wish,
            request: None,
            stage: Stage::Sending { left, taken: 0 },
        });
        self.send_next();
    }

    /// Sends as many as one call takes.
    fn send_next(&mut self) {
        let Some(Work {
            account,
            wish,
            stage: Stage::Sending { left, .. },
            ..
        }) = &mut self.work
        else {
            return;
        };
        let rest = left.split_off(left.len().min(DOCUMENTS_MAX));
        let items = std::mem::replace(left, rest);
        let call = wish.call(account.clone(), items);
        self.go_on_with(call);
    }

    /// The daemon said for how many documents of `call` it takes the wish.
    pub(super) fn documents_answered(
        &mut self,
        request: u64,
        call: &Call,
        result: Result<Reply, CallError>,
    ) {
        let (Call::AnswerLinks(id, ..) | Call::RestoreDocuments(id, _)) = call else {
            return;
        };
        let Some(wish) = Wish::of(call) else { return };
        let now = match &result {
            Ok(Reply::Taken(count)) => Some(u64::from(*count)),
            _ => None,
        };
        let mut count = now.unwrap_or(0);
        if let Some(Work {
            stage: Stage::Sending { left, taken },
            ..
        }) = self
            .work
            .as_mut()
            .filter(|work| work.request == Some(request))
        {
            *taken = taken.saturating_add(count);
            count = *taken;
            if now.is_some() && !left.is_empty() {
                self.send_next();
                return;
            }
            self.work = None;
        }
        // What was taken before a failure holds.
        if now.is_some() || count > 0 {
            self.wish_ended(id, wish, count);
        }
        if now.is_none() {
            match problem(result) {
                // Its mode changed under the page, which had the button until then.
                CallError::Refused(DaemonError::OnlyDownloads(_)) => {
                    let text = format!(
                        "This account only downloads, so Asya Drive can't restore documents on {}. \
                         Restore them in its trash.",
                        self.service_of(id)
                    );
                    self.say(text, Some(Offer::Trash(id.clone())), None);
                    self.read_all(id);
                }
                error => self.not_done(id, &error, NOT_DONE),
            }
        }
    }

    fn wish_ended(&mut self, id: &str, wish: Wish, count: u64) {
        let text = wish.done(count, self.service_of(id));
        self.toast(text);
        // The daemon says so with a signal as well; the page need not wait for it.
        self.issues_changed(id.to_owned());
    }

    /// **Open on Google Drive** of this item, and **Open Google Drive's trash** for `None`.
    pub(super) fn see_on_web(&mut self, id: String, item: Option<String>) {
        let call = Call::WebPage(id, item);
        // A double click asks once.
        if !self.calling(&call) {
            self.call(call);
        }
    }

    /// **Open Google Drive's trash** in the toast on screen.
    pub(super) fn see_trash(&mut self) {
        let Some(Offer::Trash(id)) = self.toasts.front().and_then(|said| said.offer.clone()) else {
            return;
        };
        self.toasts.pop_front();
        self.see_on_web(id, None);
    }

    pub(super) fn web_page_given(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::GooglePage(address)) => self.effects.push(Effect::OpenGoogle(address)),
            result => self.not_done(
                id,
                &problem(result),
                "Asya Drive couldn't get the address of this page. Try again.",
            ),
        }
    }

    /// The connection ended. What was not answered may have been taken: the page is read again and shows
    /// it. The question goes as well, since its documents may not be the ones there are by then.
    pub(super) fn lose_work(&mut self) {
        self.work = None;
        if matches!(self.dialog, Some(Dialog::Documents { .. })) {
            self.dialog = None;
        }
    }

    /// The question before all documents go to the trash.
    pub(super) fn documents_view(&self, account: &str, count: usize, question: u32) -> DialogView {
        let service = self.service_of(account);
        let (stay, them) = if count == 1 {
            ("It stays", "it")
        } else {
            ("They stay", "them")
        };
        let count = u64::try_from(count).unwrap_or(u64::MAX);
        DialogView {
            kind: DialogKind::Documents,
            question,
            title: format!(
                "Move {} to {}?",
                counted(count, "document", "documents"),
                service.bin
            ),
            body: format!(
                "{stay} there for 30 days. After that {} deletes {them} for good.",
                service.company
            ),
            cancel: Button::new("Cancel", Action::CloseDialog),
            primary: Button::new(service.move_to_bin, Action::ConfirmBin),
            danger: true,
            ..DialogView::default()
        }
    }
}

/// Why a call that did not answer as it should failed.
fn problem(result: Result<Reply, CallError>) -> CallError {
    result.err().unwrap_or(CallError::Unsupported)
}
