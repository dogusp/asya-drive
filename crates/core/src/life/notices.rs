//! When a notification is shown, replaced and taken away again (DESIGN §11.1).
//!
//! The rules, all in [`Board`]: what needs the user has to stand for a few seconds first; each thing is
//! told once; when it says something else while it is on the screen it is replaced in place; when it is
//! settled it goes. Nothing is shown of what the user is looking at in the window. A desktop that shows no
//! notifications now is asked again later, in case it does then.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_desktop::{
    notifications::{Activated, Notification, NotificationKey, Notifications, Pressed},
    window::Window,
};
use asya_drive_ipc::{
    Event,
    types::{Page, RequestedPage},
};
use asya_drive_log::chain;
use tokio::sync::mpsc;
use tracing::debug;

use super::{
    open_window,
    settings::Told,
    words::{self, About, After, Stopped, Subject, Target, Wanted, short},
};
use crate::{
    file::LostFolder,
    shared::{Entry, Live, Shared, View},
    syncing::issues,
};

/// How long something may be gone and come back without being told again.
const FORGET: Duration = Duration::from_secs(60);

/// How long until a desktop that could not show a notification is asked again.
const RETRY: Duration = Duration::from_secs(60);

/// How often what depends on the calendar is looked at, such as "since yesterday".
const TICK: Duration = Duration::from_secs(10 * 60);

/// How long taking the notifications away may hold up the daemon's end.
const LAST_CALL: Duration = Duration::from_secs(1);

/// What is known of one notification.
#[derive(Debug)]
struct Entry {
    about: About,
    notification: Notification,
    target: Target,
    news: String,
    /// Since when it says this, or when the desktop may be asked again.
    since: Instant,
    /// What was told last.
    told: Option<String>,
    /// What is on the screen.
    shown: Option<Notification>,
    /// Since when it is settled.
    gone: Option<Instant>,
}

impl Entry {
    fn new(wanted: Wanted, now: Instant) -> Self {
        Self {
            about: wanted.about,
            notification: wanted.notification,
            target: wanted.target,
            news: wanted.news,
            since: now,
            told: None,
            shown: None,
            gone: None,
        }
    }
}

/// What is to be done now.
#[derive(Debug, Default)]
struct Step {
    show: Vec<(String, Notification)>,
    withdraw: Vec<String>,
    /// What the user has seen in the window.
    seen: Vec<(String, About)>,
    /// When to look again at the latest.
    next: Option<Instant>,
}

/// The notifications there are or could be, by their keys.
#[derive(Debug, Default)]
struct Board(HashMap<String, Entry>);

impl Board {
    /// Compares with what is `wanted` now; `looks_at` says whether the user has the page of a
    /// notification before them.
    fn step(
        &mut self,
        wanted: Vec<Wanted>,
        looks_at: impl Fn(&Target) -> bool,
        now: Instant,
    ) -> Step {
        let mut step = Step::default();
        for entry in self.0.values_mut() {
            // Until it is found among the wanted.
            entry.gone.get_or_insert(now);
        }
        for wanted in wanted {
            let (may_tell, after) = (wanted.may_tell, wanted.after);
            let key = wanted.key.clone();
            let entry = self
                .0
                .entry(key.clone())
                .or_insert_with(|| Entry::new(wanted.clone(), now));
            if let Some(gone) = entry.gone.take() {
                if now.saturating_duration_since(gone) >= FORGET {
                    *entry = Entry::new(wanted.clone(), now);
                }
                if entry.news != wanted.news || entry.notification != wanted.notification {
                    entry.since = entry.since.max(now);
                }
            }
            entry.about = wanted.about;
            entry.notification = wanted.notification;
            entry.target = wanted.target;
            entry.news = wanted.news;
            let is_told = entry.told.as_ref() == Some(&entry.news);
            if looks_at(&entry.target) {
                if !is_told {
                    entry.told = Some(entry.news.clone());
                }
                if !is_told || entry.shown.is_some() {
                    step.seen.push((key.clone(), entry.about));
                }
                if entry.shown.take().is_some() {
                    step.withdraw.push(key);
                }
                continue;
            }
            let is_outdated = entry
                .shown
                .as_ref()
                .is_some_and(|shown| *shown != entry.notification);
            // What is on the screen is kept true, also when there is nothing to be told anew.
            if (!may_tell && entry.shown.is_none()) || (is_told && !is_outdated) {
                continue;
            }
            // Only news has to stand for a while: a number on the screen that is wrong by now does not.
            let due = if may_tell { entry.since + after } else { now };
            if now < due {
                step.next = Some(step.next.map_or(due, |next| next.min(due)));
                continue;
            }
            step.show.push((key, entry.notification.clone()));
        }
        for (key, entry) in &mut self.0 {
            if entry.gone.is_some() && entry.shown.take().is_some() {
                step.withdraw.push(key.clone());
            }
        }
        self.0.retain(|_, entry| {
            entry
                .gone
                .is_none_or(|gone| now.saturating_duration_since(gone) < FORGET)
        });
        step
    }

    /// The desktop shows it.
    fn is_shown(&mut self, key: &str) -> Option<About> {
        let entry = self.0.get_mut(key)?;
        entry.told = Some(entry.news.clone());
        entry.shown = Some(entry.notification.clone());
        Some(entry.about)
    }

    /// The desktop did not show it: it is tried again later.
    fn is_not_shown(&mut self, key: &str, now: Instant) {
        if let Some(entry) = self.0.get_mut(key) {
            entry.since = now + RETRY;
        }
    }

    /// The user pressed it, which takes it off the screen.
    fn pressed(&mut self, key: &str) -> Option<(Target, About)> {
        let entry = self.0.get_mut(key)?;
        entry.shown = None;
        Some((entry.target.clone(), entry.about))
    }
}

/// Whether one of the windows has the page of `target` before the user, or the account's page, which says
/// the same.
fn looks_at<'a>(views: impl IntoIterator<Item = &'a View>, target: &Target) -> bool {
    !target.only_here
        && views.into_iter().any(|view| {
            view.focused
                && view.account.as_ref() == Some(&target.account)
                && (view.page == target.page || view.page == Page::Account)
        })
}

/// What the notifications look at.
struct Subjects {
    all: Vec<Subject>,
    /// When something of it changes by itself.
    next: Option<Instant>,
    /// Accounts of which something is no longer told that the window still shows.
    settled: Vec<String>,
}

/// What the notifications look at now; `conflicts` says up to which entry of an account's activity the user
/// knows them.
fn subjects(shared: &Shared, conflicts: &HashMap<String, u64>) -> Subjects {
    let home = shared.env.machine.places.home.to_string_lossy();
    let (mut next, mut settled) = (None, Vec::new());
    let all = shared.with(|state| {
        // What comes from the account is told once, for the account: also when only its libraries have a folder.
        let with_libraries: HashSet<String> = state
            .all()
            .filter(|live| live.library.is_some() && live.has_folder())
            .map(|live| live.account.live.record.id.clone())
            .collect();
        let shown = state
            .all()
            .filter(|live| live.has_folder() || with_libraries.contains(&live.live.record.id));
        let ids: Vec<_> = shown
            .map(|live| (live.record.id.clone(), live.around()))
            .collect();
        ids.into_iter()
            .filter_map(|(id, around)| {
                let opening = state.live_mut(&id)?.opening_to_tell(around);
                next = [next, opening.next].into_iter().flatten().min();
                if opening.has_settled {
                    settled.push(id.clone());
                }
                let live = state.live(&id)?;
                let (status, stop) = (live.status(), live.stop_in_short());
                let Live { record, synced, .. } = live.live;
                let known = conflicts.get(&record.id).copied().unwrap_or(0);
                let path = record.folder.as_ref().map(|folder| folder.path.as_str());
                Some(Subject {
                    id,
                    name: record.name.clone(),
                    provider: live.service(),
                    is_library: live.library.is_some(),
                    read_only_since: live.library.and_then(|library| library.read_only_since),
                    has_libraries: with_libraries.contains(&record.id),
                    own_client: !live.account.own.client_id.is_builtin(),
                    path: short(path.unwrap_or_default(), &home),
                    status,
                    stop: stop.map(|(id, side, reason, count)| Stopped {
                        id,
                        lost_answers: synced.lost_answers,
                        side,
                        reason,
                        count,
                    }),
                    news: synced.news.clone(),
                    not_opened: opening.not_opened,
                    long: opening.long,
                    no_trash: synced.running && synced.trash.is_some(),
                    no_space: issues::wait_for_space(&synced.filed),
                    conflicts: synced
                        .log
                        .kept_both_since(known)
                        .map(|(count, newest)| (count, newest.clone())),
                    apart: issues::apart(&synced.filed, crate::unix_now()),
                })
            })
            .collect()
    });
    Subjects { all, next, settled }
}

struct Notifier {
    shared: Arc<Shared>,
    notifications: Notifications,
    board: Board,
    /// Up to which entry of each account's activity the user knows of the conflicts.
    conflicts: HashMap<String, u64>,
}

/// Shows what needs the user, until the daemon stops.
pub(super) async fn run(
    shared: Arc<Shared>,
    notifications: Notifications,
    mut answers: mpsc::Receiver<Activated>,
    window: Arc<Window>,
) {
    let mut changes = shared.life.changes.subscribe();
    let stop = shared.stop.clone();
    let mut notifier = Notifier {
        shared,
        notifications,
        board: Board::default(),
        conflicts: HashMap::new(),
    };
    loop {
        changes.borrow_and_update();
        let next = tokio::select! {
            next = notifier.look() => next,
            () = stop.cancelled() => break,
        };
        let wait = next.map_or(TICK, |next| {
            next.saturating_duration_since(Instant::now()).min(TICK)
        });
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            // The sender lives in what this task holds: there is no error.
            _ = changes.changed() => {
                // A burst of changes is looked at once.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            answer = next_answer(&mut answers) => notifier.answered(&answer, &window).await,
            () = stop.cancelled() => break,
        }
    }
    // Pressing one would do nothing any more.
    let _ = tokio::time::timeout(LAST_CALL, notifier.notifications.withdraw_all()).await;
}

/// The next answer; never when there can be none any more.
async fn next_answer(answers: &mut mpsc::Receiver<Activated>) -> Activated {
    match answers.recv().await {
        Some(answer) => answer,
        None => std::future::pending().await,
    }
}

impl Notifier {
    /// Does what is due; when to look again.
    async fn look(&mut self) -> Option<Instant> {
        let timing = self.shared.env.timing;
        let after = After {
            state: timing.notice_after,
            files: timing.notice_files_after,
        };
        let Subjects {
            all: subjects,
            next: changes,
            settled,
        } = subjects(&self.shared, &self.conflicts);
        for account in settled {
            self.shared.emit(Event::FilesHereChanged(account));
        }
        self.forget(&subjects).await;
        let (told, online) = self
            .shared
            .life
            .with(|inner| (inner.kept.told.clone(), inner.online));
        let mut wanted = words::all(&subjects, &told, online, crate::unix_now(), after);
        let home = self.shared.env.machine.places.home.to_string_lossy();
        let lost = self.shared.with(|state| state.lost.clone());
        wanted.extend(lost.iter().map(|lost| words::of_the_lost(lost, &home)));
        let views: Vec<View> = self
            .shared
            .with(|state| state.views.values().cloned().collect());
        let now = Instant::now();
        let step = self
            .board
            .step(wanted, |target| looks_at(&views, target), now);
        for key in step.withdraw {
            if let Some(key) = NotificationKey::new(&key)
                && let Err(error) = self.notifications.withdraw(key).await
            {
                debug!(error = %chain(&error), "cannot take a notification away");
            }
        }
        for (key, about) in step.seen {
            self.told(&key, about, true).await;
        }
        let mut next = [step.next, changes].into_iter().flatten().min();
        for (key, notification) in step.show {
            let Some(name) = NotificationKey::new(&key) else {
                continue;
            };
            match self.notifications.show(name, notification).await {
                Ok(()) => {
                    if let Some(about) = self.board.is_shown(&key) {
                        self.told(&key, about, false).await;
                    }
                }
                Err(error) => {
                    debug!(error = %chain(&error), "the desktop shows no notification");
                    let now = Instant::now();
                    self.board.is_not_shown(&key, now);
                    let again = now + RETRY;
                    next = Some(next.map_or(again, |next| next.min(again)));
                }
            }
        }
        next
    }

    /// Keeps what is not to be told again after a restart, and the conflicts the user has `seen`.
    async fn told(&mut self, key: &str, about: About, seen: bool) {
        let Some((kind, account)) = key.split_once('.') else {
            return;
        };
        let now = crate::unix_now();
        let remember = |change: fn(&mut Told, u64, i64), number: u64| {
            self.shared.life.with(|inner| {
                let told = inner.kept.told.entry(account.to_owned()).or_default();
                change(told, number, now);
            });
        };
        match about {
            About::Files(count) => remember(
                |told, files, now| (told.files, told.files_at) = (files, Some(now)),
                count,
            ),
            About::Stuck => remember(|told, _, now| told.stuck_at = Some(now), 0),
            About::ReadOnly(since) => self.shared.life.with(|inner| {
                let told = inner.kept.told.entry(account.to_owned()).or_default();
                told.read_only = Some(since);
            }),
            About::Stop(id) => remember(|told, id, _| told.stop = Some(id), id),
            About::Conflicts(last) => {
                if seen {
                    self.conflicts.insert(account.to_owned(), last);
                }
                return;
            }
            About::Group(group, newest) => self.shared.life.with(|inner| {
                let told = inner.kept.told.entry(account.to_owned()).or_default();
                told.groups.insert(group, newest);
                told.groups_at.insert(group, now);
            }),
            About::State
            | About::Store
            | About::Trash
            | About::Space
            | About::Asked
            | About::NotOpened
            | About::Download => return,
            About::Lost => {
                // The key ends with the folder's marker.
                if seen {
                    let marker = account;
                    self.shared.with(|state| {
                        let is_it = |lost: &LostFolder| {
                            lost.marker == marker && words::key_of(lost.kind()) == kind
                        };
                        state.lost.retain(|lost| !is_it(lost));
                    });
                    self.shared.persist_or_log().await;
                }
                return;
            }
        }
        self.shared.life.save_or_log().await;
    }

    /// Forgets what is kept of accounts that are gone and of safety stops that were answered, also when one was
    /// just being shown then, and counts from the fewer files there are now: a
    /// file that is added later is one more again.
    async fn forget(&mut self, subjects: &[Subject]) {
        let (ids, answered): (Vec<String>, Vec<Option<u64>>) = self.shared.with(|state| {
            (state.all())
                .map(|live| (live.record.id.clone(), live.synced.answered))
                .unzip()
        });
        self.conflicts.retain(|id, _| ids.contains(id));
        let changed = self.shared.life.with(|inner| {
            let told = &mut inner.kept.told;
            let before = told.len();
            told.retain(|id, _| ids.contains(id));
            let mut changed = told.len() != before;
            for (id, answered) in ids.iter().zip(answered) {
                if let Some(told) = told.get_mut(id)
                    && answered.is_some()
                    && told.stop == answered
                {
                    told.stop = None;
                    changed = true;
                }
            }
            for subject in subjects {
                if let (Some(told), Some(count)) =
                    (told.get_mut(&subject.id), subject.status.files_to_fix)
                    && count < told.files
                {
                    told.files = count;
                    changed = true;
                }
            }
            changed
        });
        if changed {
            self.shared.life.save_or_log().await;
        }
    }

    async fn answered(&mut self, answer: &Activated, window: &Arc<Window>) {
        let key = answer.key.as_str();
        let Some((target, about)) = self.board.pressed(key) else {
            return;
        };
        self.told(key, about, true).await;
        let is_button = answer.pressed == Pressed::Button;
        if let Some(fetch) = target.stops.filter(|_| is_button) {
            self.stop(&target.account, fetch);
            return;
        }
        let signs_in = target.signs_in && is_button;
        let is_there = self
            .shared
            .with(|state| state.live(&target.account).is_some());
        let of_the_files = target.page == Page::FilesHere;
        let page = RequestedPage {
            // A window of before this page opens the account's.
            page: Some(if of_the_files {
                Page::Account
            } else {
                target.page
            }),
            // It can be gone by now.
            account: is_there.then_some(target.account),
            sign_in: signs_in.then_some(true),
            files_here: of_the_files.then_some(true),
        };
        open_window(&self.shared, window, page, answer.token.clone());
    }

    /// Ends the download `fetch`. The program gets an error, and nobody is told: the user knows.
    fn stop(&self, account: &str, fetch: u64) {
        let sync = self
            .shared
            .with(|state| Some(Arc::clone(&state.live(account)?.sync)));
        if let Some(sync) = sync {
            sync.shelf.stop_fetch(fetch);
            self.shared
                .emit(Event::SyncProgressChanged(account.to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::{AccountState, IssueGroup, StopReason, StopSide};

    use super::{words::tests::subject, *};

    const STATE: Duration = Duration::from_secs(5);
    const FILES: Duration = Duration::from_secs(60);

    fn wanted(subjects: &[Subject]) -> Vec<Wanted> {
        let after = After {
            state: STATE,
            files: FILES,
        };
        words::all(subjects, &std::collections::BTreeMap::new(), None, 0, after)
    }

    fn replaced() -> Subject {
        subject(AccountState::DriveReplaced)
    }

    fn files(count: u64) -> Subject {
        let mut subject = subject(AccountState::UpToDate);
        subject.status.files_to_fix = Some(count);
        subject
    }

    fn step(board: &mut Board, subjects: &[Subject], now: Instant) -> Step {
        let step = board.step(wanted(subjects), |_| false, now);
        for (key, _) in &step.show {
            board.is_shown(key);
        }
        step
    }

    #[test]
    fn a_thing_that_stands_is_told_once() {
        let (mut board, begin) = (Board::default(), Instant::now());
        let first = step(&mut board, &[replaced()], begin);
        assert_eq!(
            first.show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        assert_eq!(first.next, Some(begin + STATE));
        assert_eq!(step(&mut board, &[replaced()], begin + STATE).show.len(), 1);
        for later in 6..100 {
            let later = step(
                &mut board,
                &[replaced()],
                begin + Duration::from_secs(later),
            );
            assert!(later.show.is_empty() && later.withdraw.is_empty());
        }
        // Settled: it goes.
        let settled = begin + Duration::from_secs(100);
        let gone = step(&mut board, &[subject(AccountState::UpToDate)], settled);
        assert_eq!(gone.withdraw.len(), 1);
        // Back at once: nothing new. Back much later: another time.
        let soon = step(&mut board, &[replaced()], settled + STATE * 2);
        assert_eq!(
            soon.show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        step(&mut board, &[], settled + STATE * 3);
        let later = settled + STATE * 3 + FORGET;
        assert_eq!(
            step(&mut board, &[replaced()], later).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        assert_eq!(step(&mut board, &[replaced()], later + STATE).show.len(), 1);
    }

    /// Whoever moved the hidden folder away is told once where it was.
    #[test]
    fn files_that_are_gone_are_told_once_with_their_place() {
        let lost = crate::file::LostFolder {
            account: "a".to_owned(),
            name: "Work".to_owned(),
            marker: "0".repeat(32),
            storage: "/home/ada/.OneDrive (Asya Drive)".to_owned(),
            at: 0,
            kept: false,
            unsure: false,
            waits: None,
        };
        let wanted = || vec![words::of_the_lost(&lost, "/home/ada")];
        let (mut board, now) = (Board::default(), Instant::now());
        let first = board.step(wanted(), |_| false, now);
        let [(key, notification)] = first.show.as_slice() else {
            panic!("{first:?}");
        };
        assert!(NotificationKey::new(key).is_some());
        assert!(format!("{notification:?}").contains(".OneDrive (Asya Drive)"));
        board.is_shown(key);
        let later = board.step(wanted(), |_| false, now + FORGET * 5);
        assert!(later.show.is_empty() && later.withdraw.is_empty());
        // The account's page says nothing of it: who looks at that has not read it.
        let view = View {
            account: Some("a".to_owned()),
            page: Page::Account,
            focused: true,
        };
        assert!(!looks_at([&view], &wanted()[0].target));
    }

    /// A notification on the screen has the number of now, and none comes for fewer than were told.
    #[test]
    fn a_number_on_the_screen_goes_down_with_the_files() {
        let id = subject(AccountState::UpToDate).id;
        let known = Told {
            groups: [(IssueGroup::LinkDeleted, 100)].into(),
            ..Told::default()
        };
        let known = std::collections::BTreeMap::from([(id, known)]);
        let links = |count, newest| {
            let mut subject = subject(AccountState::UpToDate);
            subject.apart = vec![(IssueGroup::LinkDeleted, count, newest)];
            let after = After {
                state: STATE,
                files: FILES,
            };
            words::all(&[subject], &known, None, 1000, after)
        };
        let show = |board: &mut Board, wanted, now| {
            let show = board.step(wanted, |_| false, now).show;
            for (key, _) in &show {
                board.is_shown(key);
            }
            show
        };
        let (mut board, begin) = (Board::default(), Instant::now());
        // A later one than was told of.
        assert_eq!(
            show(&mut board, links(3, 200), begin),
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        assert_eq!(
            show(&mut board, links(3, 200), begin + STATE),
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        let now = begin + FILES;
        assert_eq!(show(&mut board, links(3, 200), now).len(), 1);
        // Two were answered, the newest among them.
        let fewer = show(&mut board, links(1, 90), now + STATE);
        assert_eq!(fewer.len(), 1);
        let title = format!("{:?}", fewer[0].1.title);
        assert!(title.contains("1 link to a Google document"), "{title}");
        assert_eq!(
            show(&mut board, links(1, 90), now + STATE * 2),
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        // Off the screen, it stays off.
        let key = fewer[0].0.clone();
        board.pressed(&key);
        assert_eq!(
            show(&mut board, links(1, 80), now + STATE * 3),
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
    }

    /// Told before a restart, a safety stop is not told again, however long it stands. The next one is.
    #[test]
    fn a_safety_stop_of_before_is_not_told_again() {
        let stopped = |id| {
            let mut subject = subject(AccountState::SafetyStop);
            subject.stop = Some(Stopped {
                id,
                lost_answers: 0,
                side: StopSide::Remote,
                reason: StopReason::Limit,
                count: 600,
            });
            subject
        };
        let known = Told {
            stop: Some(7),
            ..Told::default()
        };
        let known = std::collections::BTreeMap::from([(stopped(7).id, known)]);
        let (mut board, begin) = (Board::default(), Instant::now());
        let mut show = |id, now| {
            let after = After {
                state: STATE,
                files: FILES,
            };
            let wanted = words::all(&[stopped(id)], &known, None, 1000, after);
            board.step(wanted, |_| false, now).show.len()
        };
        for steps in 0..4 {
            assert_eq!(show(7, begin + STATE * steps), 0);
        }
        let next = begin + STATE * 4;
        assert_eq!((show(8, next), show(8, next + STATE)), (0, 1));
    }

    /// The engine began anew at once, and the answer was lost: the user believes that it is settled.
    #[test]
    fn a_safety_stop_whose_answer_was_lost_is_told_again_at_once() {
        let stopped = |lost_answers| {
            let mut subject = subject(AccountState::SafetyStop);
            subject.stop = Some(Stopped {
                id: 7,
                lost_answers,
                side: StopSide::Remote,
                reason: StopReason::Limit,
                count: 600,
            });
            [subject]
        };
        let (mut board, begin) = (Board::default(), Instant::now());
        assert_eq!(
            step(&mut board, &stopped(0), begin).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        assert_eq!(step(&mut board, &stopped(0), begin + STATE).show.len(), 1);
        let answered = begin + STATE * 2;
        let gone = step(&mut board, &[subject(AccountState::Syncing)], answered);
        assert_eq!(gone.withdraw.len(), 1);
        // The same engine still has the answer, or nobody gave one.
        assert_eq!(
            step(&mut board, &stopped(0), answered).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        let lost = answered + STATE;
        assert_eq!(
            step(&mut board, &stopped(1), lost).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        assert_eq!(step(&mut board, &stopped(1), lost + STATE).show.len(), 1);
        let later = lost + STATE * 2;
        assert_eq!(
            step(&mut board, &stopped(1), later).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
    }

    #[test]
    fn what_passes_is_never_told() {
        let (mut board, mut now) = (Board::default(), Instant::now());
        for _ in 0..50 {
            assert_eq!(
                step(&mut board, &[replaced()], now).show,
                [] as [(String, asya_drive_desktop::notifications::Notification); 0]
            );
            now += STATE / 2;
            let gone = step(&mut board, &[], now);
            assert!(gone.show.is_empty() && gone.withdraw.is_empty());
            now += FORGET;
        }
    }

    /// A count that goes up all the time is told when it stands still.
    #[test]
    fn files_are_told_when_no_more_come() {
        let (mut board, begin) = (Board::default(), Instant::now());
        let mut now = begin;
        for count in 1..20 {
            assert_eq!(
                step(&mut board, &[files(count)], now).show,
                [] as [(String, asya_drive_desktop::notifications::Notification); 0]
            );
            now += FILES / 2;
        }
        assert_eq!(
            step(&mut board, &[files(19)], now).show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        let still = step(&mut board, &[files(19)], now + FILES);
        assert_eq!(still.show.len(), 1);
    }

    #[test]
    fn what_the_user_looks_at_is_not_shown() {
        let (mut board, now) = (Board::default(), Instant::now());
        let seen = board.step(wanted(&[replaced()]), |_| true, now);
        assert_eq!(seen.seen.len(), 1);
        // The window is closed: they know.
        let later = step(&mut board, &[replaced()], now + STATE * 9);
        assert!(later.show.is_empty() && later.seen.is_empty());
    }

    #[test]
    fn looking_at_it_takes_it_away() {
        let (mut board, now) = (Board::default(), Instant::now());
        step(&mut board, &[replaced()], now);
        assert_eq!(step(&mut board, &[replaced()], now + STATE).show.len(), 1);
        let seen = board.step(wanted(&[replaced()]), |_| true, now + STATE * 2);
        assert_eq!((seen.withdraw.len(), seen.show.len()), (1, 0));
    }

    #[test]
    fn a_desktop_that_shows_nothing_is_asked_again_later() {
        let (mut board, now) = (Board::default(), Instant::now());
        board.step(wanted(&[replaced()]), |_| false, now);
        let due = now + STATE;
        let show = board.step(wanted(&[replaced()]), |_| false, due).show;
        board.is_not_shown(&show[0].0, due);
        let soon = board.step(wanted(&[replaced()]), |_| false, due + STATE * 2);
        assert_eq!(
            soon.show,
            [] as [(String, asya_drive_desktop::notifications::Notification); 0]
        );
        let later = board.step(wanted(&[replaced()]), |_| false, due + RETRY + STATE);
        assert_eq!(later.show.len(), 1);
    }

    #[test]
    fn only_a_focused_window_on_the_right_page_counts() {
        let target = Target {
            account: "a".to_owned(),
            page: Page::Files,
            signs_in: false,
            stops: None,
            only_here: false,
        };
        let view = |account: &str, page, focused| View {
            account: Some(account.to_owned()),
            page,
            focused,
        };
        for (view, looks) in [
            (view("a", Page::Files, true), true),
            (view("a", Page::Account, true), true),
            (view("a", Page::Files, false), false),
            (view("b", Page::Files, true), false),
            (view("a", Page::Settings, true), false),
        ] {
            assert_eq!(looks_at([&view], &target), looks, "{view:?}");
        }
    }
}
