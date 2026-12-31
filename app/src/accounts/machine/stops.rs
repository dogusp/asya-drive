//! The safety page (DESIGN §6): Asya Drive has stopped because far more files than usual would be
//! deleted, and the user decides.
//!
//! An answer is for exactly the files that were on the page. It carries the stop the window showed
//! when the button was pressed; for another one nothing is sent. The daemon checks that once more.
//! Whatever became of an answer, the stops are read again, and the page says what they are now.

use std::time::Duration;

use asya_drive_ipc::{
    DaemonError,
    types::{AccountState, SafetyStop, StopAnswer, StopChoice, StopFile, StopSort},
};

use super::{
    Call, CallError, Dialog, Effect, Machine, Page, Reply, Timer,
    lists::{Kind, Listing},
};
use crate::accounts::{
    libraries::NOTHING_DELETED,
    paged::Paged,
    service::Service,
    stops,
    view::{Action, Button, StopView},
    words,
};
use crate::text::from_outside;

/// The first files the page shows.
pub(super) const PREVIEW: u32 = 5;

/// How long it takes at least until it is asked again whether an answer is carried out.
const REST: Duration = Duration::from_secs(2);

/// The safety page of an account.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is one thing that happened to the page; they are no states of one thing"
)]
pub(super) struct StopPage {
    account: String,
    /// The stop on the page.
    shown: Option<SafetyStop>,
    /// Its first files, once they are read.
    preview: Vec<StopFile>,
    /// The stops could not be read, and nothing is shown.
    failed: bool,
    /// What went differently from what the user expected.
    note: &'static str,
    /// The answers under way, each with the stop it is for. Another stop may be on the page, and
    /// answered too, before the daemon has replied.
    answering: Vec<(SafetyStop, StopChoice)>,
    /// The stop on the page, or the one that was there before the stops could not be read, is
    /// answered: that it is gone is no news, and it takes no second answer.
    settled: bool,
    /// The daemon went away since the stop was read: it may not have looked for it yet.
    restarted: bool,
    /// Whether the answer is carried out was asked a moment ago.
    resting: bool,
}

impl StopPage {
    /// The answer under way to the stop on the page.
    fn answer(&self) -> Option<StopChoice> {
        let shown = self.shown.as_ref()?;
        self.answering
            .iter()
            .find(|(stop, _)| stop.id == shown.id)
            .map(|(_, choice)| *choice)
    }
}

impl Machine {
    /// **Review** in the header.
    pub(super) fn review_stop(&mut self) {
        if let Some(id) = self.leads_on() {
            self.page = Page::Stop;
            self.stop = Some(StopPage {
                account: id.clone(),
                shown: None,
                preview: Vec::new(),
                failed: false,
                note: "",
                answering: Vec::new(),
                settled: false,
                restarted: false,
                resting: false,
            });
            self.read(Call::Stops(id));
        }
    }

    /// **Review all**.
    pub(super) fn review_stop_files(&mut self) {
        if self.page == Page::Stop
            && self.dialog.is_none()
            && let Some(page) = &self.stop
            && let Some(stop) = &page.shown
        {
            self.listing = Some(Listing {
                account: page.account.clone(),
                kind: Kind::StopFiles {
                    stop: stop.id.clone(),
                    sort: StopSort::Name,
                    files: Paged::default(),
                },
            });
            self.page = Page::StopFiles;
        }
    }

    /// The stop on the safety page.
    pub(super) fn shown_stop(&self) -> Option<&SafetyStop> {
        self.stop.as_ref()?.shown.as_ref()
    }

    /// The safety page goes with its account, and is forgotten when it is left.
    pub(super) fn settle_stop(&mut self) {
        let on_page = matches!(self.page, Page::Stop | Page::StopFiles);
        let own = self
            .stop
            .as_ref()
            .is_some_and(|page| self.current.as_deref() == Some(page.account.as_str()));
        // What keeps the folder or the record from being used comes first: nothing is answered until then.
        let blocked = self.stop.as_ref().is_some_and(|page| {
            self.account(&page.account).is_some_and(|account| {
                matches!(
                    account.summary.state,
                    AccountState::FolderProblem
                        | AccountState::FilesUnavailable
                        | AccountState::MovingFiles
                        | AccountState::Database
                        | AccountState::DatabaseNewer
                )
            })
        });
        if on_page && (!own || blocked) {
            self.page = Page::Account;
        }
        if !on_page || !own || blocked {
            self.stop = None;
        }
        self.close_old_question();
    }

    /// **Delete {n} files for everyone?** closes when the stop it is about ended, was answered, is another one or can't
    /// be read: an answer would do nothing, and without its stop the question has no words.
    fn close_old_question(&mut self) {
        let Some(Dialog::DeleteForEveryone { account, stop, .. }) = &self.dialog else {
            return;
        };
        let holds = self.stop.as_ref().is_some_and(|page| {
            page.account == *account
                && page
                    .shown
                    .as_ref()
                    .is_some_and(|shown| shown.id == *stop && !shown.answered)
                && page.answer().is_none()
                && !page.settled
        });
        if !holds {
            self.dialog = None;
            self.toast(NOTHING_DELETED.to_owned());
        }
    }

    /// The account of the page has changed, and its stops may have too.
    pub(super) fn follow_stops(&mut self, id: &str) {
        if self.stop.as_ref().is_some_and(|page| page.account == id) {
            self.read(Call::Stops(id.to_owned()));
        }
    }

    /// `SyncProgressChanged` of `id`: the answer that is carried out may be done, which nothing else says.
    /// A long run says so all the time, so it is asked at most every [`REST`].
    pub(super) fn watch_answer(&mut self, id: &str) {
        let is_carried_out = self.stop.as_ref().is_some_and(|page| {
            page.account == id && page.shown.as_ref().is_some_and(|stop| stop.answered)
        });
        if is_carried_out {
            self.rest_before_look();
        }
    }

    /// Looks at the stop on the page again after [`REST`], once however often this is wanted meanwhile.
    fn rest_before_look(&mut self) {
        if let Some(page) = &mut self.stop
            && !page.resting
        {
            page.resting = true;
            self.effects.push(Effect::Wait(Timer::StopRest, REST));
        }
    }

    /// The time of [`Timer::StopRest`] is over.
    pub(super) fn look_at_answer(&mut self) {
        if let Some(page) = &mut self.stop
            && page.resting
        {
            page.resting = false;
            let id = page.account.clone();
            self.read(Call::Stops(id));
        }
    }

    /// The daemon is gone: whether it still took an answer is not known.
    pub(super) fn lose_stop(&mut self) {
        if let Some(page) = &mut self.stop {
            page.restarted = true;
            page.resting = false;
            // An answer that was taken may not have been carried out either: the same stop can come back.
            if !page.answering.is_empty() || page.settled {
                page.answering.clear();
                page.settled = false;
                page.note = stops::UNCLEAR;
            }
            page.failed = false;
        }
    }

    pub(super) fn read_stops_again(&mut self) {
        if let Some(page) = &mut self.stop {
            page.failed = false;
            let id = page.account.clone();
            self.read(Call::Stops(id));
        }
    }

    /// The stops of the account were read, or could not be.
    pub(super) fn stops_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let Some(page) = self.stop.as_mut().filter(|page| page.account == id) else {
            return;
        };
        let first = match result {
            // One that is answered asks nothing: it comes after what still has to be decided.
            Ok(Reply::Stops(mut stops)) => {
                stops.sort_by_key(|stop| stop.answered);
                stops.into_iter().next()
            }
            Err(CallError::Lost) => return,
            Err(CallError::Refused(
                DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.page = Page::Account;
                self.read_accounts();
                return;
            }
            Ok(_) | Err(_) => {
                // What was on the page may not hold any more: nothing is to be answered.
                page.shown = None;
                page.preview.clear();
                page.failed = true;
                self.leave_stop_files();
                return;
            }
        };
        page.failed = false;
        let Some(stop) = first else {
            if !page.answering.is_empty() {
                // The reply is on its way and says what the answer did; the stops are read again
                // then.
                return;
            }
            // A daemon that has just started may not have looked yet: that is no end.
            let told = page.settled || page.restarted;
            self.page = Page::Account;
            if !told {
                self.toast(stops::ENDED.to_owned());
            }
            self.read_all(id);
            return;
        };
        page.restarted = false;
        let same = page.shown.as_ref().is_some_and(|shown| shown.id == stop.id);
        let answered = stop.answered;
        let was_answered = same && page.shown.as_ref().is_some_and(|shown| shown.answered);
        if same {
            if answered && [stops::CHANGED, stops::UNCLEAR].contains(&page.note) {
                // It is known now.
                page.note = "";
            } else if page.settled && !answered {
                // The answer was lost before it was carried out: it is asked again.
                page.note = stops::UNCLEAR;
            }
            page.settled = answered;
            page.shown = Some(stop);
        } else {
            if page.settled {
                page.note = stops::ONE_MORE;
            } else if page.answer().is_some() {
                // Whether the answer or something else ended it is not known until the reply.
                page.note = "";
            } else if page.shown.is_some() {
                page.note = stops::CHANGED;
            }
            page.settled = answered;
            page.preview.clear();
            page.shown = Some(stop);
            self.leave_stop_files();
        }
        if answered {
            self.leave_stop_files();
            if !was_answered {
                // It can have been carried out while this was read, and its signal is gone then.
                self.rest_before_look();
            }
        } else {
            self.read_preview();
        }
    }

    /// The files of a stop that is not on the page any more are not what is decided about.
    fn leave_stop_files(&mut self) {
        if self.page == Page::StopFiles {
            self.page = Page::Stop;
        }
    }

    fn read_preview(&mut self) {
        if let Some(page) = &self.stop
            && page.preview.is_empty()
            && let Some(stop) = &page.shown
        {
            let call = Call::StopPreview(page.account.clone(), stop.id.clone());
            self.read(call);
        }
    }

    /// The first files of the stop; without them the page still asks its question.
    pub(super) fn preview_read(&mut self, stop: &str, result: Result<Reply, CallError>) {
        if let Ok(Reply::StopFiles(files)) = result
            && let Some(page) = &mut self.stop
            && page.shown.as_ref().is_some_and(|shown| shown.id == stop)
        {
            page.preview = files.files;
        }
    }

    /// An answer: `stop` is the one the window showed when it was given.
    pub(super) fn answer_stop(&mut self, stop: &str, choice: &str) {
        if self.page != Page::Stop || self.dialog.is_some() || !self.online {
            return;
        }
        let Some(choice) = stops::choice_from(choice) else {
            return;
        };
        // What other people would lose too is asked once more.
        let asks = self
            .stop
            .as_ref()
            .filter(|page| page.answer().is_none())
            .and_then(|page| {
                let shown = page.shown.as_ref().filter(|shown| {
                    shown.id == stop
                        && stops::takes(shown, choice)
                        && stops::deletes_for_others(shown, choice, self.service_of(&page.account))
                })?;
                Some((page.account.clone(), shown.id.clone()))
            });
        if let Some((account, stop)) = asks {
            let question = self.next_question();
            self.dialog = Some(Dialog::DeleteForEveryone {
                account,
                stop,
                question,
            });
            return;
        }
        self.give_answer(stop, choice);
    }

    /// Sends an answer, if the stop on the page is still the one it is for.
    /// Whether it was sent.
    pub(super) fn give_answer(&mut self, stop: &str, choice: StopChoice) -> bool {
        let Some(page) = &mut self.stop else {
            return false;
        };
        let takes = page
            .shown
            .as_ref()
            .is_some_and(|shown| shown.id == stop && stops::takes(shown, choice));
        if !takes || page.answer().is_some() || page.settled {
            return false;
        }
        let Some(shown) = page.shown.clone() else {
            return false;
        };
        page.answering.push((shown, choice));
        page.note = "";
        let call = Call::AnswerStop(page.account.clone(), stop.to_owned(), choice);
        self.call(call).is_some()
    }

    /// What became of it.
    pub(super) fn stop_answered(
        &mut self,
        id: &str,
        stop: &str,
        choice: StopChoice,
        result: &Result<Reply, CallError>,
    ) {
        if matches!(result, Err(CallError::Lost)) {
            // The connection ends, and `lose_stop` follows.
            return;
        }
        let service = self.service_of(id);
        let done = matches!(result, Ok(Reply::StopAnswer(StopAnswer::Ok)));
        let refused = matches!(result, Err(CallError::Refused(DaemonError::NotAllowed(_))));
        let mut said = None;
        if let Some(page) = self.stop.as_mut().filter(|page| page.account == id) {
            let answered = page
                .answering
                .iter()
                .position(|(answered, _)| answered.id == stop)
                .map(|index| page.answering.remove(index));
            let on_page = page.shown.as_ref().is_some_and(|shown| shown.id == stop);
            // The user may have answered the next one already: that is what the page is about.
            let moved_on = !page.answering.is_empty();
            if done {
                said = answered.map(|(stop, _)| stops::answered(&stop, choice, service));
                if on_page || page.shown.is_none() {
                    page.settled = true;
                } else if !moved_on {
                    page.note = stops::ONE_MORE;
                }
            } else if !refused {
                let note = match result {
                    Ok(Reply::StopAnswer(StopAnswer::Changed))
                    | Err(CallError::Refused(DaemonError::UnknownStop(_))) => stops::CHANGED,
                    Ok(Reply::StopAnswer(StopAnswer::NotOffered)) => stops::NOT_OFFERED,
                    Err(CallError::Refused(DaemonError::Busy(_))) => words::STILL_WORKING,
                    Err(CallError::Refused(_)) => stops::NOT_DONE,
                    // Of another version: what it did is not known.
                    Ok(_) | Err(_) => stops::UNCLEAR,
                };
                if moved_on {
                    // The note is beside the next one's cards, which it is not about.
                    said = Some(
                        if note == stops::UNCLEAR {
                            stops::EARLIER_UNCLEAR
                        } else {
                            stops::EARLIER_NOT_DONE
                        }
                        .to_owned(),
                    );
                } else {
                    page.note = note;
                }
            }
        }
        if let Some(said) = said {
            self.toast(said);
        }
        if refused && self.dialog.is_none() {
            self.dialog = Some(Dialog::Refused);
        }
        self.follow_stops(id);
        self.read(Call::Status(id.to_owned()));
    }

    pub(super) fn stop_view(&self) -> StopView {
        let Some(page) = &self.stop else {
            return StopView::default();
        };
        let Some(account) = self.account(&page.account) else {
            return StopView::default();
        };
        let caption = from_outside(&account.summary.name);
        let Some(stop) = &page.shown else {
            return StopView {
                caption,
                loading: !page.failed,
                title: if page.failed {
                    "Asya Drive can't say what stopped syncing".to_owned()
                } else {
                    "Syncing stopped to keep your files safe".to_owned()
                },
                body: if page.failed {
                    "The background service couldn't give the list. Nothing is deleted meanwhile."
                        .to_owned()
                } else {
                    String::new()
                },
                check: if page.failed {
                    Button::new("Try again", Action::ReadAgain)
                } else {
                    Button::default()
                },
                ..StopView::default()
            };
        };
        let service = Service::of(&account.summary);
        if stop.answered {
            let [title, body] = stops::under_way(stop, service);
            return StopView {
                caption,
                id: stop.id.clone(),
                title,
                body,
                held: true,
                answered: true,
                ..StopView::default()
            };
        }
        let checking = self.calling(&Call::CheckNow(page.account.clone()));
        StopView {
            caption,
            id: stop.id.clone(),
            loading: false,
            note: if page.note.is_empty() && page.settled {
                stops::UNDER_WAY
            } else {
                page.note
            }
            .to_owned(),
            title: stops::title(stop, service),
            body: stops::body(stop, service),
            cards: stops::cards(stop, page.answer(), service),
            held: page.answer().is_some() || page.settled,
            answered: false,
            check: stops::check(stop, checking),
            files_title: stops::list_title(stop, service),
            files: page.preview.iter().map(stops::file_row).collect(),
            all: if page.preview.is_empty() {
                Button::default()
            } else {
                stops::all(stop, page.preview.len())
            },
            foot: stops::foot(stop, service),
        }
    }
}
