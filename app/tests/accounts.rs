//! The account screens end to end but for QML: the window's link to the daemon and its account
//! link, on a private session bus, against a fake daemon that serves the real interface
//! (`support/fake_accounts.rs`).

#![cfg(target_os = "linux")] // The daemon that answers is one on a bus of the test's own.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests and their helpers: a panic is how a test fails"
)]

mod support;

use std::{
    collections::HashMap,
    os::fd::AsRawFd as _,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use asya_drive::{
    accounts::{
        self, Limits, Report,
        format::{Clock, LocalTime},
        machine::{ClientFile, Input},
        sealed::Sealed,
        tree::Mark,
        view::{Action, DialogKind, Look, RowKind, Screen, SignInStage, Switch, View, tabs},
        words::google::TypedId,
    },
    appearance::Choice,
    connection::{Bus, Link as Connection, Phase, Sessions, Status, Timeouts},
};
use asya_drive_ipc::types::GooglePage;
use asya_drive_test_bus::TestBus;
use support::{
    fake_accounts::{self, BUILT_IN, GOOGLE_CLIENT, SECRET_STATE, Served},
    systemd::Systemd,
};
use tokio::sync::{mpsc, watch};
use zbus::{OwnedVariant, Variant, interface, object_server::SignalEmitter};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Everything Asya Drive's own code logged in this program, at every level.
static LOGGED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Writes to [`LOGGED`].
struct ToMemory;

impl std::io::Write for ToMemory {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOGGED.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Records into [`LOGGED`] from now on, on every thread.
fn record_log() {
    use tracing_subscriber::{Layer as _, layer::SubscriberExt as _};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let ours = tracing_subscriber::filter::filter_fn(|metadata| {
            metadata.target().starts_with("asya_drive")
        });
        let layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(|| ToMemory)
            .with_filter(ours);
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
            .unwrap();
    });
}

/// A clock that stands still.
#[derive(Debug)]
struct Noon;

impl Clock for Noon {
    fn now(&self) -> i64 {
        1_797_940_800
    }

    fn local(&self, _seconds: i64) -> LocalTime {
        LocalTime {
            year: 2026,
            month: 12,
            day: 22,
            hour: 12,
            minute: 0,
        }
    }

    fn twelve_hour(&self) -> bool {
        false
    }
}

/// A window without its QML: both links, and what they report.
struct Window {
    accounts: accounts::Link,
    connection: Connection,
    reports: mpsc::UnboundedReceiver<Report>,
    statuses: mpsc::UnboundedReceiver<Status>,
    view: View,
    /// Everything reported besides views.
    others: Vec<Report>,
}

impl Window {
    fn open(bus: &TestBus, systemd: &Systemd, limits: Limits, remembered: Option<String>) -> Self {
        let runtime = tokio::runtime::Handle::current();
        let sessions: Sessions = watch::Sender::new(None);
        let (sender, reports) = mpsc::unbounded_channel();
        let accounts = accounts::Link::spawn(
            &runtime,
            sessions.subscribe(),
            Arc::new(Noon),
            limits,
            accounts::Remembered {
                account: remembered,
                ..accounts::Remembered::default()
            },
            move |report| {
                let _ = sender.send(report);
            },
        );
        let (sender, statuses) = mpsc::unbounded_channel();
        let connection = Connection::spawn_publishing(
            &runtime,
            Bus::Address(bus.address().to_owned()),
            systemd.check(),
            Timeouts::default(),
            sessions,
            move |status| {
                let _ = sender.send(status);
            },
        );
        Self {
            accounts,
            connection,
            reports,
            statuses,
            view: View::default(),
            others: Vec::new(),
        }
    }

    fn act(&self, action: Action) {
        self.accounts.send(Input::Act(action));
    }

    /// The first view `wanted` holds for.
    async fn until(&mut self, what: &str, wanted: impl Fn(&View) -> bool) -> &View {
        let outcome = tokio::time::timeout(TIMEOUT, async {
            while !wanted(&self.view) {
                match self.reports.recv().await.expect("the link ended") {
                    Report::View(view) => self.view = *view,
                    other => self.others.push(other),
                }
            }
        })
        .await;
        assert!(outcome.is_ok(), "no view with {what}: {:#?}", self.view);
        &self.view
    }

    /// The first report besides views that `wanted` holds for.
    async fn told(&mut self, what: &str, wanted: impl Fn(&Report) -> bool) {
        let outcome = tokio::time::timeout(TIMEOUT, async {
            while !self.others.iter().any(&wanted) {
                match self.reports.recv().await.expect("the link ended") {
                    Report::View(view) => self.view = *view,
                    other => self.others.push(other),
                }
            }
        })
        .await;
        assert!(outcome.is_ok(), "not told {what}: {:?}", self.others);
    }

    async fn phase(&mut self, phase: Phase) -> Status {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let status = self.statuses.recv().await.expect("the link ended");
                if status.phase == phase {
                    return status;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the connection never became {phase:?}"))
    }
}

/// A bus with a fake daemon that takes this test for the window.
async fn daemon(bus: &TestBus) -> Served {
    daemon_of(bus, "0.0.1").await
}

/// The same, of this version.
async fn daemon_of(bus: &TestBus, version: &str) -> Served {
    let connection = bus.connect().await.unwrap();
    fake_accounts::serve(connection, version, [std::env::current_exe().unwrap()])
        .await
        .unwrap()
}

async fn systemd(bus: &TestBus) -> Systemd {
    Systemd::serve(bus, Path::new(env!("CARGO_TARGET_TMPDIR"))).await
}

fn say(daemon: &Served, line: &str) {
    daemon.backend.command(line).unwrap();
}

/// Waits until the fake was asked something `wanted` holds for.
async fn asked(daemon: &Served, what: &str, wanted: impl Fn(&str) -> bool) {
    tokio::time::timeout(TIMEOUT, async {
        while !daemon.backend.calls().iter().any(|call| wanted(call)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never asked {what}: {:?}", daemon.backend.calls()));
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one account's life, step after step")]
async fn a_first_account_is_added_signed_in_again_renamed_and_signed_out() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;

    // Adding: the steps arrive before the call has answered, and none is lost.
    window.act(Action::AddAccount);
    window
        .until("the flow", |view| view.screen == Screen::AddAccount)
        .await;
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::CopySignInAddress);
    window
        .told("the address", |report| {
            matches!(report, Report::CopyAddress(address) if address.as_str().contains(SECRET_STATE))
        })
        .await;
    say(&daemon, "sign-in ok");
    let view = window
        .until("its folder", |view| {
            view.screen == Screen::Folder && view.setup.can_start
        })
        .await;
    assert!(view.setup.who.starts_with("Signed in as "));
    assert_eq!(view.setup.path.value, "/srv/example/OneDrive");
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.toast.text, "Address copied");
    let shown = Input::ToastShown(view.toast.serial);
    window.accounts.send(shown);

    // The path that is typed is looked at, and starts.
    window
        .accounts
        .send(Input::TypeFolder("/srv/example/Mine".to_owned()));
    window
        .until("that it is looked at", |view| {
            view.setup.result.look == Look::Checking
        })
        .await;
    window
        .until("the typed folder", |view| view.setup.can_start)
        .await;
    asked(&daemon, "about the typed folder", |call| {
        call.starts_with("CheckSyncRoot(") && call.ends_with(", /srv/example/Mine)")
    })
    .await;
    window.act(Action::ToFolders);
    let view = window
        .until("the folders, with what they come to", |view| {
            view.screen == Screen::Choose
                && view.choose.can_apply
                && view.choose.summary.text.starts_with("Downloads ")
                && view.list_rows.len() == 4
        })
        .await;
    assert_eq!(view.choose.step, "Step 3 of 3");
    window
        .accounts
        .send(Input::TurnRow("folder photos".to_owned()));
    window
        .until("the box without its mark", |view| {
            unchecked(view, "folder photos")
        })
        .await;
    window.act(Action::StartSyncing);
    asked(&daemon, "to sync without the photos", |call| {
        call.starts_with("FinishSetup(") && call.ends_with(", photos)")
    })
    .await;
    let view = window
        .until("the account that syncs", |view| {
            view.screen == Screen::Account
                && view.account.title == "Up to date"
                && !view.folder.path.is_empty()
        })
        .await;
    assert!(view.toast.text.contains("/srv/example/Mine"));
    assert_eq!(view.folder.path, "/srv/example/OneDrive");

    // Microsoft ends the sign-in; the page follows by itself, and signing in again mends it.
    say(&daemon, "state 1 signed_out ended");
    window
        .until("signed out", |view| {
            view.account.title == "Sign in to keep syncing" && !view.account.details.is_empty()
        })
        .await;
    say(&daemon, "sign-in waiting");
    window.act(Action::SignIn);
    window
        .until("the dialog", |view| {
            view.dialog.kind == DialogKind::SignIn && view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    say(&daemon, "sign-in ok");
    window
        .until("signed in again", |view| {
            view.dialog.kind == DialogKind::None && view.account.title == "Up to date"
        })
        .await;

    let id = window.view.rows[0].id.clone();
    window
        .accounts
        .send(Input::Rename(id.clone(), "  Home ".to_owned()));
    window
        .until("the new name", |view| view.rows[0].name.contains("Home"))
        .await;

    // Signing out, in Settings, waits for the keyring, then the account leaves.
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ACCOUNTS));
    window
        .until("Settings", |view| view.screen == Screen::Settings)
        .await;
    say(&daemon, "sign-out keyring");
    window.accounts.send(Input::AskSignOut(id));
    window
        .until("the question", |view| {
            view.dialog.kind == DialogKind::SignOut
        })
        .await;
    window.act(Action::SignOut);
    window
        .until("the keyring", |view| {
            view.dialog.title == "Unlock your keyring"
        })
        .await;
    say(&daemon, "sign-out ok");
    let view = window
        .until("the welcome page again", |view| {
            view.screen == Screen::Welcome && view.dialog.kind == DialogKind::None
        })
        .await;
    assert_eq!(view.rows, []);
    window
        .told("to remember none", |report| {
            *report == Report::Remember(None)
        })
        .await;
}

fn unchecked(view: &View, key: &str) -> bool {
    view.list_rows
        .iter()
        .any(|row| row.key == key && row.tree.mark == Some(Mark::Unchecked))
}

/// A window on the folders of an account that syncs, with the photos and the work unchecked.
async fn choosing(bus: &TestBus, systemd: &Systemd, daemon: &Served) -> Window {
    say(daemon, "accounts Personal");
    say(daemon, "folder 1 /srv/example/OneDrive");
    let mut window = Window::open(bus, systemd, Limits::default(), None);
    window
        .until("up to date", |view| view.account.title == "Up to date")
        .await;
    window.act(Action::ChooseFolders);
    window
        .until("the folders", |view| {
            view.screen == Screen::Choose && view.list_rows.len() == 4
        })
        .await;
    for key in ["folder photos", "folder work"] {
        window.accounts.send(Input::TurnRow(key.to_owned()));
    }
    window
        .until("what it removes", |view| {
            unchecked(view, "folder work")
                && view.choose.summary.text.starts_with("Removes 2 folders")
        })
        .await;
    window
}

/// Folders are chosen, taken back, and chosen again; what the daemon tells of it reaches the page.
#[tokio::test(flavor = "multi_thread")]
async fn folders_are_chosen_and_the_choice_is_taken_back() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = choosing(&bus, &systemd, &daemon).await;

    // The daemon is not sure yet; a moment later it is.
    say(&daemon, "busy ApplySelection");
    window.act(Action::ApplyFolders);
    window
        .until("that it can be tried again", |view| {
            view.choose.note_button.action == Some(Action::ApplyFolders)
        })
        .await;
    say(&daemon, "mend ApplySelection");
    window.act(Action::ApplyFolders);
    let view = window
        .until("the toast", |view| {
            view.screen == Screen::Account && view.toast.stays
        })
        .await;
    assert_eq!(view.toast.text, "Removing 2 folders from this computer");
    let serial = view.toast.serial;
    asked(&daemon, "to wait 8 seconds", |call| {
        call.starts_with("ApplySelection(")
            && call.contains(", photos work, ")
            && call.ends_with(", 8)")
    })
    .await;
    window.accounts.send(Input::ToastHeld(serial, true));
    asked(&daemon, "to hold it", |call| {
        call.starts_with("HoldPendingChange(")
    })
    .await;
    window.accounts.send(Input::ToastHeld(serial, false));
    asked(&daemon, "to go on", |call| {
        call.starts_with("ReleasePendingChange(")
    })
    .await;
    window.act(Action::Undo);
    let view = window
        .until("that it was taken back", |view| {
            view.toast.text == "Nothing was changed."
        })
        .await;
    let shown = Input::ToastShown(view.toast.serial);
    window.accounts.send(shown);

    window.act(Action::ChooseFolders);
    window
        .until("the folders as they were", |view| {
            view.screen == Screen::Choose
                && view.list_rows.len() == 4
                && !unchecked(view, "folder photos")
        })
        .await;
    window
        .accounts
        .send(Input::TurnRow("folder photos".to_owned()));
    window
        .until("what it removes", |view| {
            view.choose.summary.text.starts_with("Removes 1 folder ")
        })
        .await;
    window.act(Action::ApplyFolders);
    window
        .until("the second toast", |view| view.toast.stays)
        .await;
    say(&daemon, "change applied");
    say(&daemon, "leaving 1 1 paused");
    window
        .until("that the folder waits", |view| {
            view.toast.serial == 0
                && view.folder.leaving
                    == "1 folder is waiting to be removed from this computer until you resume."
        })
        .await;
}

/// The user pressed Apply: a window that closes within the 8 seconds has it made.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_waits_is_made_as_the_window_closes() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = choosing(&bus, &systemd, &daemon).await;
    window.act(Action::ApplyFolders);
    window.until("the toast", |view| view.toast.stays).await;
    let Window { accounts, .. } = window;
    tokio::task::spawn_blocking(move || accounts.finish())
        .await
        .unwrap();
    let calls = daemon.backend.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("CommitPendingChange(")),
        "{calls:?}"
    );
}

/// The signals of syncing reach the page, and what the page asks for reaches the daemon.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_syncs_is_followed_paused_and_shown() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("up to date", |view| view.account.title == "Up to date")
        .await;
    say(&daemon, "activity 1 8");
    let view = window
        .until("the activity", |view| view.activity.rows.len() == 6)
        .await
        .clone();
    let entry = view.activity.rows[0].id.clone();
    window
        .accounts
        .send(Input::ShowFile(view.account.id, entry));
    asked(&daemon, "to show the file", |call| {
        call.starts_with("ShowInFolder(") && call.ends_with("/Notes 8.txt)")
    })
    .await;

    say(&daemon, "progress 1 9000 512");
    say(&daemon, "state 1 syncing");
    window
        .until("the transfers", |view| {
            view.transfers.rows.len() == 3 && view.rows[0].state == "Syncing 9,000 files"
        })
        .await;
    window.act(Action::Pause);
    window
        .until("paused", |view| view.account.title == "Paused")
        .await;
    window.act(Action::Resume);
    window
        .until("going on", |view| view.account.title == "Up to date")
        .await;
    say(&daemon, "counts 1 2 0");
    window
        .until("the files that do not sync", |view| {
            view.rows[0].state == "2 files can't sync"
        })
        .await;

    say(&daemon, "shows failed");
    window.act(Action::OpenFolder);
    window
        .until("that no file manager opened", |view| {
            view.toast.button.action == Some(Action::CopyPath)
        })
        .await;
    window.act(Action::CopyPath);
    window
        .told("the path", |report| {
            *report == Report::Copy("/srv/example/OneDrive".to_owned())
        })
        .await;
}

/// The files that do not sync, read on as the reader goes, and what their buttons ask.
#[tokio::test(flavor = "multi_thread")]
async fn the_files_that_do_not_sync_are_read_page_by_page() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "issues 1 refused fix 2000");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the banner", |view| {
            view.screen == Screen::Account && view.banners.rows.len() == 1
        })
        .await;
    window.act(Action::ReviewFiles);
    let files = |view: &View| {
        view.list_rows
            .iter()
            .filter(|row| row.kind == RowKind::File)
            .count()
    };
    let view = window.until("the first page", |view| files(view) > 0).await;
    let first = files(view);
    let group = view.list_rows[1].key.clone();
    let last = view
        .list_rows
        .iter()
        .rfind(|row| row.kind == RowKind::File)
        .unwrap()
        .key
        .clone();
    window.accounts.send(Input::RowsSeen(last.clone(), last));
    window
        .until("the next page", |view| files(view) > first)
        .await;
    window.accounts.send(Input::PressRow(group));
    asked(&daemon, "to try them again", |call| {
        call.starts_with("RetrySyncIssues(") && call.ends_with(", Refused)")
    })
    .await;
    say(&daemon, "issues 1 refused fix 0");
    window
        .until("nothing left", |view| {
            view.list.empty_title == "Everything syncs"
        })
        .await;
}

/// Documents whose links were deleted come back or go to the trash, all of them after a question, and one
/// in the trash is seen in the browser.
#[tokio::test(flavor = "multi_thread")]
async fn documents_are_answered_for_and_seen_in_the_browser() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let (_portal, addresses) = portal(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Google_Drive");
    say(&daemon, "folder 1 /srv/example/Google");
    say(&daemon, "both-ways 1 on");
    // More than one call reads.
    say(&daemon, "issues 1 link_deleted fix 700");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the banner", |view| {
            view.screen == Screen::Account && view.banners.rows.len() == 1
        })
        .await;
    window.act(Action::ReviewFiles);
    let view = window
        .until("the documents", |view| {
            view.list_rows.iter().any(|row| row.kind == RowKind::File)
        })
        .await
        .clone();
    let group = view.list_rows[1].key.clone();
    window
        .accounts
        .send(Input::PressRow(view.list_rows[2].key.clone()));
    asked(&daemon, "to bring one back", |call| {
        call.starts_with("AnswerDeletedLinks(") && call.ends_with(", BringBack, 1)")
    })
    .await;
    window
        .until("that it does", |view| {
            view.toast.text == "1 link comes back with the next sync."
        })
        .await;
    window
        .accounts
        .send(Input::ActOnRow(group, Action::BinDocuments));
    window
        .until("the question", |view| {
            view.dialog.title == "Move 699 documents to the trash on Google Drive?"
        })
        .await;
    window.act(Action::ConfirmBin);
    asked(&daemon, "to move the others", |call| {
        call.starts_with("AnswerDeletedLinks(") && call.ends_with(", Trash, 699)")
    })
    .await;
    window
        .until("nothing left", |view| {
            view.list.empty_title == "Everything syncs"
        })
        .await;

    say(&daemon, "issues 1 link_in_trash fix 1");
    let view = window
        .until("the document in the trash", |view| {
            view.list_rows.iter().any(|row| row.kind == RowKind::File)
        })
        .await
        .clone();
    let file = view.list_rows[2].key.clone();
    window
        .accounts
        .send(Input::ActOnRow(file.clone(), Action::SeeOnWeb));
    window.accounts.send(Input::ActOnRow(
        view.list_rows[1].key.clone(),
        Action::SeeWebTrash,
    ));
    assert_eq!(
        opened(&addresses, 2).await,
        [
            "https://drive.google.com/drive/trash",
            "https://drive.google.com/open?id=made-up-00000000",
        ]
    );
    window.accounts.send(Input::PressRow(file));
    asked(&daemon, "to restore it", |call| {
        call.starts_with("RestoreDocuments(") && call.ends_with(", 1)")
    })
    .await;
}

/// Files that changed in two places: the choice reaches the daemon with what was on screen, can be taken
/// back, and "all" names every one of them.
#[tokio::test(flavor = "multi_thread")]
async fn conflicts_are_decided_and_taken_back() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    // More than one page of the list, and more than one of the ids.
    say(&daemon, "conflicts 1 700");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the banner", |view| {
            view.screen == Screen::Account && view.banners.rows.len() == 1
        })
        .await;
    window.act(Action::ReviewConflicts);
    let view = window
        .until("the cards", |view| !view.list_rows.is_empty())
        .await;
    assert_eq!(view.screen, Screen::Conflicts);
    let first = view.list_rows[0].clone();
    assert_eq!(first.key, "700");
    let stamp = first.conflict.unwrap().stamp;
    window.accounts.send(Input::ActOnConflict(
        first.key.clone(),
        stamp,
        Action::KeepDriveVersion,
    ));
    asked(&daemon, "to keep one", |call| {
        call.starts_with("KeepConflictVersion(") && call.ends_with(", 700, g700, Remote, 8)")
    })
    .await;
    window
        .until("the way back", |view| {
            view.toast.button.action == Some(Action::Undo)
        })
        .await;
    window.act(Action::Undo);
    window
        .until("that nothing was done", |view| {
            view.toast.text == "Nothing was changed."
        })
        .await;

    // The file changed, and the page heard of it: the card is about the new one.
    say(&daemon, "conflict 1 700 newer");
    window
        .until("the newer one", |view| {
            view.list_rows
                .first()
                .and_then(|row| row.conflict.as_ref())
                .is_some_and(|conflict| conflict.stamp == "g700n")
        })
        .await;

    window.accounts.send(Input::ActOnConflict(
        first.key,
        String::new(),
        Action::KeepAllBoth,
    ));
    asked(&daemon, "to keep both of all", |call| {
        call.starts_with("ReviewConflicts(") && call.ends_with(", 700, 8)")
    })
    .await;
    window
        .until("an empty list", |view| {
            view.list.empty_title == "No conflicts"
        })
        .await;
    // The seconds are over.
    say(&daemon, "change applied");
    window.act(Action::Back);
    window
        .until("no banner", |view| {
            view.screen == Screen::Account && view.banners.rows.is_empty()
        })
        .await;
}

/// What is asked of a safety stop reaches the daemon with the stop that was on the page.
#[tokio::test(flavor = "multi_thread")]
async fn a_safety_stop_is_reviewed_and_answered() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "stop 1 local limit 1204");
    say(&daemon, "stop-more 1 remote limit 700");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the stop", |view| {
            view.account.primary.action == Some(Action::ReviewStop)
        })
        .await;
    window.act(Action::ReviewStop);
    let view = window
        .until("the question", |view| {
            view.screen == Screen::Stop && view.stop.cards.len() == 2 && !view.stop.files.is_empty()
        })
        .await;
    let first = view.stop.id.clone();
    let answers: Vec<&'static str> = view.stop.cards.iter().map(|card| card.choice).collect();
    // One of another stop is not sent.
    window
        .accounts
        .send(Input::AnswerStop("0".repeat(32), answers[1].to_owned()));
    window
        .accounts
        .send(Input::AnswerStop(first.clone(), answers[1].to_owned()));
    asked(&daemon, "for the deletions", |call| {
        call.starts_with("ResolveSafetyStop(")
            && call.ends_with(&format!("{first}, ApplyDeletions)"))
    })
    .await;
    let view = window
        .until("the other one", |view| {
            !view.stop.id.is_empty() && view.stop.id != first && !view.stop.held
        })
        .await;
    assert_ne!(view.stop.note, "");
    let second = view.stop.id.clone();
    window
        .accounts
        .send(Input::AnswerStop(second, answers[0].to_owned()));
    window
        .until("going on", |view| {
            view.screen == Screen::Account && view.account.title == "Up to date"
        })
        .await;
    let answered = daemon.backend.calls();
    let answered = answered
        .iter()
        .filter(|call| call.starts_with("ResolveSafetyStop("));
    assert_eq!(answered.count(), 2);
}

/// An answer takes its time: the page stays by the stop until it is carried out, and asks again when it was
/// lost.
#[tokio::test(flavor = "multi_thread")]
async fn an_answered_stop_stays_until_it_is_carried_out() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "both-ways 1 on");
    say(&daemon, "stop-answers last");
    say(&daemon, "stop 1 local limit 1204");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the stop", |view| {
            view.account.primary.action == Some(Action::ReviewStop)
        })
        .await;
    window.act(Action::ReviewStop);
    let stop = window
        .until("the question", |view| view.stop.cards.len() == 2)
        .await
        .stop
        .clone();
    let answer = Input::AnswerStop(stop.id.clone(), stop.cards[0].choice.to_owned());
    window.accounts.send(answer.clone());
    let view = window
        .until("the answer to hold", |view| view.stop.answered)
        .await;
    assert_eq!((view.screen, &view.stop.id), (Screen::Stop, &stop.id));

    say(&daemon, "stop-answered 1 lost");
    window
        .until("the question again", |view| {
            view.stop.cards.len() == 2 && !view.stop.held && !view.stop.note.is_empty()
        })
        .await;
    window.accounts.send(answer);
    window
        .until("the second answer to hold", |view| view.stop.answered)
        .await;
    say(&daemon, "stop-answered 1 done");
    window
        .until("going on", |view| view.screen == Screen::Account)
        .await;
}

/// The stops are read again, with the next one first, before the daemon has replied.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_reply_to_an_answer_does_not_lock_the_next_stop() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "stop 1 local limit 1204");
    say(&daemon, "stop-more 1 remote limit 700");
    say(&daemon, "delay ResolveSafetyStop");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the stop", |view| {
            view.account.primary.action == Some(Action::ReviewStop)
        })
        .await;
    window.act(Action::ReviewStop);
    let first = window
        .until("the question", |view| view.stop.cards.len() == 2)
        .await
        .stop
        .clone();
    window.accounts.send(Input::AnswerStop(
        first.id.clone(),
        first.cards[0].choice.to_owned(),
    ));
    let view = window
        .until("the other one", |view| {
            !view.stop.id.is_empty() && view.stop.id != first.id
        })
        .await;
    assert!(!view.stop.held);
    assert_eq!(view.toast.text, "", "nothing is said before the reply");
    say(&daemon, "answer ResolveSafetyStop");
    let view = window
        .until("what the answer did", |view| !view.toast.text.is_empty())
        .await
        .clone();
    assert!(!view.stop.held);
    assert_eq!(view.stop.note, "One more to look at.");
    window.accounts.send(Input::AnswerStop(
        view.stop.id,
        view.stop.cards[0].choice.to_owned(),
    ));
    window
        .until("going on", |view| view.screen == Screen::Account)
        .await;
}

/// Changes here reach the drive only after the user agreed.
#[tokio::test(flavor = "multi_thread")]
async fn syncing_both_ways_is_agreed_to() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "both-ways 1 off");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("that it only downloads", |view| {
            view.folder.both_ways.action == Some(Action::SyncBothWays)
        })
        .await;
    window.act(Action::SyncBothWays);
    let view = window
        .until("the question", |view| {
            view.dialog.kind == DialogKind::Folder
        })
        .await;
    let question = view.dialog.question;
    assert!(view.dialog.body.contains("deleted on OneDrive too"));
    let asked_yet = |daemon: &Served| {
        daemon
            .backend
            .calls()
            .iter()
            .any(|call| call.starts_with("SyncBothWays("))
    };
    assert!(!asked_yet(&daemon));
    window.accounts.send(Input::AnswerFolder(question));
    window
        .until("both ways", |view| {
            view.dialog.kind == DialogKind::None && view.folder.note.is_empty()
        })
        .await;
    assert!(asked_yet(&daemon));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_stops_the_sign_in_in_the_daemon() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;
    window.act(Action::AddAccount);
    window
        .accounts
        .send(Input::TypeClientId(BUILT_IN.to_uppercase()));
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::CancelSetup);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;
    asked(&daemon, "to cancel", |call| {
        call.starts_with("CancelSignIn(")
    })
    .await;
    let calls = daemon.backend.calls();
    assert!(
        calls.contains(&format!("BeginSignIn(onedrive, {BUILT_IN})")),
        "{calls:?}"
    );
}

/// Each way the daemon refuses to start a sign-in, over the bus, has its page.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_of_a_sign_in_have_their_pages() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;
    window.act(Action::AddAccount);
    for (refusal, title) in [
        ("too_many_accounts", "Asya Drive can't add more accounts"),
        ("too_many_sign_ins", "Too many sign-ins at once"),
        ("refused_failed", "Sign-in couldn't start"),
    ] {
        say(&daemon, &format!("sign-in {refusal}"));
        window.act(Action::StartSignIn);
        window
            .until(refusal, |view| view.sign_in.title == title)
            .await;
    }
    say(&daemon, "sign-in not_allowed");
    window.act(Action::StartSignIn);
    window
        .until("the refusal's dialog", |view| {
            view.dialog.kind == DialogKind::Refused
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_that_cannot_be_listed_never_show_the_welcome_page() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "list-fails");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    let view = window
        .until("anything", |view| view.screen != Screen::Loading)
        .await;
    assert_eq!(view.screen, Screen::Unavailable);
    assert!(view.unavailable.detail.contains("cannot be read"));
    say(&daemon, "accounts Personal");
    say(&daemon, "list-works");
    window.act(Action::LoadAccounts);
    window
        .until("the account", |view| view.screen == Screen::Account)
        .await;
}

/// The daemon stops in the middle of a sign-in; another comes, and the window is back on the
/// account it showed, with nothing left of the attempt.
#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_lost_in_the_middle_leaves_nothing_behind() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let first = daemon(&bus).await;
    say(&first, "accounts Personal Work");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.phase(Phase::Running).await;
    window
        .until("both accounts", |view| view.rows.len() == 2)
        .await;
    let second = window.view.rows[1].id.clone();
    window.accounts.send(Input::Show(second));
    window
        .until("the second", |view| view.current == Some(1))
        .await;
    say(&first, "state 2 signed_out ended");
    window
        .until("signed out", |view| {
            view.account.title == "You're signed out"
        })
        .await;
    window.act(Action::SignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;

    drop(first);
    window.phase(Phase::Stopped).await;
    let second = daemon(&bus).await;
    say(&second, "accounts Personal Work");
    window.phase(Phase::Running).await;
    let view = window
        .until("the second account again", |view| {
            view.screen == Screen::Account
                && view.current == Some(1)
                && view.account.title == "Finish setting up"
        })
        .await;
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(view.sign_in.stage, SignInStage::Ready);
}

/// A daemon that stops answering takes the window to "isn't answering", and **Try again** back.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_an_answer_shows_not_answering() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    let limits = Limits {
        read: Duration::from_millis(500),
        change: Duration::from_millis(500),
        ..Limits::default()
    };
    let mut window = Window::open(&bus, &systemd, limits, None);
    window
        .until("the account", |view| view.screen == Screen::Account)
        .await;
    say(&daemon, "hang CheckNow");
    window.act(Action::CheckNow);
    window.phase(Phase::NotAnswering).await;
    window.connection.start_again();
    window.phase(Phase::Running).await;
    window
        .until("the account again", |view| {
            view.screen == Screen::Account && view.account.ready
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_hears_what_the_window_shows() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal Work");
    let second = format!("{:032x}", 2);
    let mut window = Window::open(&bus, &systemd, Limits::default(), Some(second.clone()));
    window.accounts.send(Input::Focused(true));
    window
        .until("the remembered account", |view| view.current == Some(1))
        .await;
    let wanted = format!("ReportView({second}, Account, true)");
    tokio::time::timeout(TIMEOUT, async {
        while daemon.backend.view().as_ref() != Some(&wanted) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the daemon heard {:?}", daemon.backend.view()));
}

/// Each setting reaches the daemon, and what changes elsewhere reaches the window.
#[tokio::test(flavor = "multi_thread")]
async fn the_settings_are_kept_by_the_daemon() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "settings appearance dark");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    // The first page waits for the settings; whose account it is may be known before.
    let view = window
        .until("the account", |view| view.screen == Screen::Account)
        .await;
    assert_eq!(view.appearance, Choice::Dark, "before its first page");
    window.act(Action::OpenSettings);
    window
        .until("Settings", |view| view.screen == Screen::Settings)
        .await;

    let send = |window: &Window, input| window.accounts.send(input);
    send(&window, Input::Switch(Switch::Login, true));
    send(&window, Input::Switch(Switch::Tray, false));
    send(&window, Input::Switch(Switch::Metered, false));
    send(&window, Input::ChooseAppearance(Choice::Light));
    for call in [
        "SetStartAtLogin(true)",
        "SetShowTray(false)",
        "SetPauseOnMetered(false)",
        "SetAppearance(Light)",
    ] {
        asked(&daemon, call, |asked| asked == call).await;
    }
    window
        .until("what was set", |view| {
            let settings = &view.settings;
            settings.login.on == Some(true)
                && !settings.login.busy
                && settings.tray.on == Some(false)
                && settings.metered.on == Some(false)
                && view.appearance == Choice::Light
        })
        .await;

    say(&daemon, "settings login unknown");
    say(&daemon, "settings tray on");
    window
        .until("what another program set", |view| {
            view.settings.login.on.is_none() && view.settings.tray.on == Some(true)
        })
        .await;

    say(&daemon, "fail SetShowTray");
    send(&window, Input::Switch(Switch::Tray, false));
    window
        .until("that it was not saved", |view| {
            view.toast.text.contains("couldn't save") && view.settings.tray.on == Some(true)
        })
        .await;
}

/// The page is taken at the start and at every signal, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_was_asked_for_is_opened() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal Work");
    say(&daemon, "folder 2 /srv/example/Work");
    say(&daemon, "page activity 2");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the first page", |view| {
            matches!(view.screen, Screen::Account | Screen::Activity)
        })
        .await;
    assert_eq!(window.view.current, Some(1), "no other page came first");
    window
        .until("its activity", |view| view.screen == Screen::Activity)
        .await;

    say(&daemon, "state 1 signed_out ended");
    say(&daemon, "sign-in waiting");
    say(&daemon, "page account 1 sign-in");
    window
        .until("the sign-in", |view| {
            view.current == Some(0) && view.dialog.kind == DialogKind::SignIn
        })
        .await;
}

/// **Quit**, and a daemon that is told to quit by something else, close the window.
#[tokio::test(flavor = "multi_thread")]
async fn the_window_closes_as_the_daemon_quits() {
    for own in [true, false] {
        let bus = TestBus::builder().start_or_fail();
        let systemd = systemd(&bus).await;
        let daemon = daemon(&bus).await;
        say(&daemon, "accounts Personal");
        let mut window = Window::open(&bus, &systemd, Limits::default(), None);
        window.until("the account", |view| view.account.ready).await;
        if own {
            window.act(Action::OpenSettings);
            window.act(Action::Quit);
            asked(&daemon, "to quit", |call| call == "Quit()").await;
        } else {
            say(&daemon, "quitting");
        }
        window
            .told("to close", |report| matches!(report, Report::Quit))
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn large_files_are_let_go() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    say(&daemon, "state 1 metered");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("what it waits for", |view| {
            view.account.secondary.action == Some(Action::SyncAnyway)
        })
        .await;
    window.act(Action::SyncAnyway);
    window
        .until("that it goes on", |view| view.account.title == "Syncing")
        .await;
}

/// The sign-in address holds the attempt's `state`, and an account's address is the user's: at no
/// level does either reach the window's log, whatever the user does with them.
#[tokio::test(flavor = "multi_thread")]
async fn neither_the_sign_in_address_nor_an_email_is_logged() {
    record_log();
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;
    window.act(Action::AddAccount);
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::CopySignInAddress);
    window
        .told("the address", |report| {
            matches!(report, Report::CopyAddress(_))
        })
        .await;
    say(&daemon, "sign-in ok");
    window
        .until("its folder", |view| view.screen == Screen::Folder)
        .await;
    say(&daemon, "folder 1 /srv/example/OneDrive");
    let identity = window
        .until("the account", |view| {
            view.screen == Screen::Account && view.account.ready
        })
        .await
        .account
        .identity
        .clone();
    let email = identity.split(' ').next().unwrap().to_owned();
    assert!(email.contains('@'), "{identity}");
    say(&daemon, "state 1 signed_out admin_consent_required");
    window
        .until("the state", |view| {
            view.account.secondary.action == Some(Action::CopyRequest)
        })
        .await;
    window.act(Action::CopyRequest);
    window
        .told("the request", |report| matches!(report, Report::Copy(..)))
        .await;

    let logged = String::from_utf8(LOGGED.lock().unwrap().clone()).unwrap();
    assert!(!logged.is_empty(), "nothing was recorded");
    for secret in [SECRET_STATE, email.as_str(), "login.microsoftonline.com"] {
        let line = logged.lines().find(|line| line.contains(secret));
        assert_eq!(line, None, "{secret} was logged");
    }
}

/// The OpenURI portal, which opens everything and keeps the addresses.
struct Portal {
    addresses: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "org.freedesktop.portal.OpenURI")]
impl Portal {
    #[zbus(name = "OpenURI")]
    #[allow(
        clippy::needless_pass_by_value,
        clippy::unnecessary_wraps,
        reason = "zbus hands the arguments over by value, and the portal's method can fail"
    )]
    fn open_uri(
        &self,
        parent: &str,
        address: &str,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        assert_eq!(parent, "", "the window has no handle to give");
        self.addresses.lock().unwrap().push(address.to_owned());
        Ok(respond(connection, &header, &options, Vec::new()))
    }

    /// Shows a file in its folder; what is kept is where the file is.
    #[allow(
        clippy::needless_pass_by_value,
        clippy::unnecessary_wraps,
        reason = "as open_uri"
    )]
    fn open_directory(
        &self,
        parent: &str,
        file: zbus::OwnedFd,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        assert_eq!(parent, "", "the window has no handle to give");
        let place = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).unwrap();
        self.addresses
            .lock()
            .unwrap()
            .push(place.to_str().unwrap().to_owned());
        Ok(respond(connection, &header, &options, Vec::new()))
    }
}

/// The `FileChooser` portal of a user who always saves at the same address, and keeps the names that
/// were proposed.
struct Chooser {
    address: String,
    proposed: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "org.freedesktop.portal.FileChooser")]
impl Chooser {
    #[allow(
        clippy::needless_pass_by_value,
        clippy::unnecessary_wraps,
        reason = "as open_uri"
    )]
    fn save_file(
        &self,
        parent: &str,
        title: &str,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        assert_eq!((parent, title), ("", "Save diagnostics"));
        let name = options
            .get("current_name")
            .and_then(|name| <&str>::try_from(name).ok())
            .unwrap_or_default();
        self.proposed.lock().unwrap().push(name.to_owned());
        Ok(respond(
            connection,
            &header,
            &options,
            vec![self.address.clone()],
        ))
    }

    /// Files are chosen: always these two, one of which is not on this computer.
    #[allow(
        clippy::needless_pass_by_value,
        clippy::unnecessary_wraps,
        reason = "as open_uri"
    )]
    fn open_file(
        &self,
        parent: &str,
        title: &str,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        assert_eq!((parent, title), ("", "Choose files"));
        let on = |name: &str| {
            options
                .get(name)
                .and_then(|value| bool::try_from(value).ok())
        };
        assert_eq!((on("multiple"), on("directory")), (Some(true), Some(false)));
        self.proposed.lock().unwrap().push(title.to_owned());
        Ok(respond(
            connection,
            &header,
            &options,
            vec![self.address.clone(), "sftp://example.com/a.txt".to_owned()],
        ))
    }
}

/// The path of the request a portal answers a call with.
fn request_path(
    header: &zbus::message::Header<'_>,
    options: &HashMap<String, OwnedVariant>,
) -> zbus::OwnedObjectPath {
    let token = options
        .get("handle_token")
        .and_then(|token| <&str>::try_from(token).ok())
        .unwrap_or("t");
    let sender = header.sender().unwrap().trim_start_matches(':');
    let sender = sender.replace('.', "_");
    zbus::OwnedObjectPath::try_from(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
    .unwrap()
}

/// The request a portal answers with, whose response follows: done, with the addresses that were chosen
/// if there are any.
fn respond(
    connection: &zbus::Connection,
    header: &zbus::message::Header<'_>,
    options: &HashMap<String, OwnedVariant>,
    chosen: Vec<String>,
) -> zbus::OwnedObjectPath {
    let sender = header.sender().unwrap().to_owned();
    let request = request_path(header, options);
    let path = request.clone();
    let connection = connection.clone();
    tokio::spawn(async move {
        // After the reply, as the portal does.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let emitter = SignalEmitter::new(&connection, path)
            .unwrap()
            .set_destination(sender.into());
        let results: HashMap<&str, Variant<'_>> = (!chosen.is_empty())
            .then(|| ("uris", Variant::from(chosen)))
            .into_iter()
            .collect();
        emitter
            .emit(
                "org.freedesktop.portal.Request",
                "Response",
                &(0_u32, results),
            )
            .await
            .unwrap();
    });
    request
}

/// Serves the portal on `bus` as long as the connection lives; the addresses it opened.
async fn portal(bus: &TestBus) -> (zbus::Connection, Arc<Mutex<Vec<String>>>) {
    let addresses = Arc::new(Mutex::new(Vec::new()));
    let connection = bus.connect().await.unwrap();
    connection
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            Portal {
                addresses: Arc::clone(&addresses),
            },
        )
        .await
        .unwrap();
    connection
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .unwrap();
    (connection, addresses)
}

/// Waits until the portal opened `count` addresses; all of them, sorted.
async fn opened(addresses: &Mutex<Vec<String>>, count: usize) -> Vec<String> {
    tokio::time::timeout(TIMEOUT, async {
        while addresses.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("opened only {:?}", addresses.lock().unwrap()));
    let mut opened = addresses.lock().unwrap().clone();
    opened.sort();
    opened
}

/// Only two kinds of address ever reach a browser: the sign-in page the daemon gives, checked,
/// and the project's own.
#[tokio::test(flavor = "multi_thread")]
async fn addresses_open_through_the_portal() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let (_portal, addresses) = portal(&bus).await;
    let _daemon = daemon(&bus).await;
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| view.screen == Screen::Welcome)
        .await;
    window.act(Action::OpenSource);
    window.act(Action::AddAccount);
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::OpenSignInAddress);
    let opened = opened(&addresses, 2).await;
    assert_eq!(opened[0], "https://github.com/dogusp/asya-drive");
    assert!(opened[1].starts_with("https://login.microsoftonline.com/common/oauth2/"));
}

/// From the button on the About tab to the archive in the file the user chose, shown in its folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_is_saved_where_the_user_says_and_shown_there() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().canonicalize().unwrap().join("report.tar.gz");
    let (portal, addresses) = portal(&bus).await;
    let proposed = Arc::new(Mutex::new(Vec::new()));
    portal
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            Chooser {
                address: format!("file://{}", place.display()),
                proposed: Arc::clone(&proposed),
            },
        )
        .await
        .unwrap();
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Secret_Project");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.until("the account", |view| view.account.ready).await;
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ABOUT));
    window.act(Action::SaveDiagnostics);
    let text = |view: &View| -> String {
        let files = &view.dialog.diagnostics.files;
        files.iter().map(|file| file.text.as_str()).collect()
    };
    let view = window
        .until("the report", |view| {
            view.dialog.kind == DialogKind::Diagnostics && !view.dialog.diagnostics.rows.is_empty()
        })
        .await;
    assert!(!text(view).contains("Secret Project"));
    window.accounts.send(Input::IncludeNames(true));
    window
        .until("the names", |view| {
            !view.dialog.diagnostics.preparing && text(view).contains("Secret Project")
        })
        .await;

    // The daemon forgot it meanwhile: another one shows, and nothing is saved unseen.
    say(&daemon, "forget-reports");
    window.act(Action::SaveReport);
    window
        .until("that it was prepared again", |view| {
            view.dialog.trouble.contains("prepared again") && !view.dialog.diagnostics.preparing
        })
        .await;
    assert_eq!(std::fs::read_to_string(&place).unwrap(), "");
    window.act(Action::SaveReport);
    let view = window
        .until("that it is saved", |view| {
            view.dialog.kind == DialogKind::None && view.toast.text == "Diagnostics saved"
        })
        .await;
    assert_eq!(view.toast.button.action, Some(Action::ShowSaved));
    let archive = std::fs::read_to_string(&place).unwrap();
    assert!(archive.starts_with("report "), "{archive}");
    assert_eq!(
        *proposed.lock().unwrap(),
        ["asya-drive-diagnostics-2026-12-22.tar.gz"; 2]
    );
    window.act(Action::ShowSaved);
    assert_eq!(opened(&addresses, 1).await, [place.to_str().unwrap()]);
}

/// GitHub is asked when the user presses the button, and at no other time.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_version_is_looked_for_and_its_page_opens() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let (_portal, addresses) = portal(&bus).await;
    // Only one of the window's own version is asked.
    let daemon = daemon_of(&bus, asya_drive::VERSION).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "package rpm_dnf 10");
    say(&daemon, "new-version newer 1.2.0 2");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the account", |view| view.screen == Screen::Account)
        .await;
    window.act(Action::OpenAbout);
    let view = window
        .until("the About tab", |view| {
            view.screen == Screen::Settings
                && view.tab == tabs::ABOUT
                && view.new_version.check.action == Some(Action::CheckVersion)
        })
        .await;
    assert_eq!(view.installed, "Installed from an .rpm package");
    // The service has heard that the tab shows, and nothing about a version with it.
    tokio::time::timeout(TIMEOUT, async {
        while !daemon
            .backend
            .view()
            .is_some_and(|view| view.contains("Settings"))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the service hears of {:?}", daemon.backend.view()));
    let about_version = |daemon: &Served| {
        daemon
            .backend
            .calls()
            .iter()
            .filter(|call| call.contains("NewVersion"))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(about_version(&daemon), [] as [String; 0]);

    // Ended here at once, though the service answers neither.
    say(&daemon, "hang CheckNewVersion");
    window.act(Action::CheckVersion);
    window
        .until("the check", |view| {
            view.new_version.check.action == Some(Action::CancelVersion)
        })
        .await;
    asked(&daemon, "for a version", |call| call == "CheckNewVersion()").await;
    window.act(Action::CancelVersion);
    window
        .until("the end of the check", |view| {
            view.new_version.check.action == Some(Action::CheckVersion)
        })
        .await;
    asked(&daemon, "to end it", |call| call == "CancelNewVersion()").await;
    say(&daemon, "answer CheckNewVersion");

    window.act(Action::CheckVersion);
    let view = window
        .until("the newer version", |view| view.new_version.newer)
        .await;
    assert!(
        view.new_version
            .title
            .starts_with("Asya Drive 1.2.0 is out, released on")
    );
    assert_eq!(
        view.new_version.command,
        "sudo dnf install ./asya-drive*.rpm"
    );
    window.act(Action::OpenVersion);
    assert_eq!(
        opened(&addresses, 1).await,
        ["https://github.com/dogusp/asya-drive/releases/tag/v1.2.0"]
    );
}

/// The `FileChooser` portal of a user who does not answer; what became of its requests.
struct Undecided {
    seen: Arc<Mutex<Vec<&'static str>>>,
}

#[interface(name = "org.freedesktop.portal.FileChooser")]
impl Undecided {
    #[allow(
        clippy::needless_pass_by_value,
        reason = "zbus hands the arguments over by value"
    )]
    async fn save_file(
        &self,
        parent: &str,
        title: &str,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
        // Named without an underscore, as the interface itself reads them from the message.
        let _ = (parent, title);
        let path = request_path(&header, &options);
        let request = Request {
            seen: Arc::clone(&self.seen),
        };
        connection.object_server().at(path.clone(), request).await?;
        self.seen.lock().unwrap().push("opened");
        Ok(path)
    }
}

/// A request that waits for the user.
struct Request {
    seen: Arc<Mutex<Vec<&'static str>>>,
}

#[interface(name = "org.freedesktop.portal.Request")]
impl Request {
    fn close(&self) {
        self.seen.lock().unwrap().push("closed");
    }
}

/// The desktop's chooser does not outlive the dialog it was opened from.
#[tokio::test(flavor = "multi_thread")]
async fn the_chooser_closes_with_the_dialog_about_the_report() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let (portal, _addresses) = portal(&bus).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    portal
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            Undecided {
                seen: Arc::clone(&seen),
            },
        )
        .await
        .unwrap();
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.until("the account", |view| view.account.ready).await;
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ABOUT));
    window.act(Action::SaveDiagnostics);
    window
        .until("the report", |view| {
            view.dialog.kind == DialogKind::Diagnostics && !view.dialog.diagnostics.rows.is_empty()
        })
        .await;
    window.act(Action::SaveReport);
    let until = async |wanted: &[&str]| {
        tokio::time::timeout(TIMEOUT, async {
            while *seen.lock().unwrap() != wanted {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{:?}, not {wanted:?}", seen.lock().unwrap()));
    };
    until(&["opened"]).await;
    window.act(Action::CloseDialog);
    window
        .until("no dialog", |view| view.dialog.kind == DialogKind::None)
        .await;
    until(&["opened", "closed"]).await;
}

/// A client's file, as Google gives it; made up.
const CLIENT_FILE: &str = r#"{"installed":{"client_id":"123456789012-madeup.apps.googleusercontent.com","project_id":"asya-drive-made-up","client_secret":"GOCSPX-madeupsecret"}}"#;

fn sealed(text: &str) -> Sealed {
    Sealed::new(text.to_owned()).unwrap()
}

/// On the page of a Google client, where accounts of two services can be added.
async fn at_google(bus: &TestBus, systemd: &Systemd, daemon: &Served) -> Window {
    say(daemon, "providers two");
    let mut window = Window::open(bus, systemd, Limits::default(), None);
    window
        .until("the welcome page", |view| {
            view.screen == Screen::Welcome && view.services.several
        })
        .await;
    window.act(Action::AddAccount);
    window
        .until("which service", |view| view.screen == Screen::Services)
        .await;
    window
        .accounts
        .send(Input::ChooseService("google".to_owned()));
    window
        .until("Google's tasks", |view| view.screen == Screen::GoogleClient)
        .await;
    window
}

/// The client's secret goes from the file to the daemon, and is nowhere else: in no view, in no other
/// report, in no argument on the bus and in no line of the log.
#[tokio::test(flavor = "multi_thread")]
async fn a_google_account_is_added_with_the_file_of_a_client() {
    record_log();
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = at_google(&bus, &systemd, &daemon).await;

    window
        .accounts
        .send(Input::ClientFile(ClientFile::Given(sealed(
            "{\"web\": {}}",
        ))));
    window
        .until("that it is of another type", |view| {
            view.google.result.look == Look::Error
        })
        .await;
    window
        .accounts
        .send(Input::ClientFile(ClientFile::Given(sealed(CLIENT_FILE))));
    let view = window
        .until("the client", |view| view.google.ready)
        .await
        .clone();
    assert_eq!(daemon.backend.received(), CLIENT_FILE);
    assert!(!format!("{view:?}").contains("GOCSPX"));

    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::CopySignInAddress);
    window
        .told("Google's address", |report| {
            matches!(report, Report::CopyAddress(address)
                if address.as_str().starts_with("https://accounts.google.com/o/oauth2/v2/auth?"))
        })
        .await;
    say(&daemon, "sign-in ok");
    let view = window
        .until("its folder", |view| {
            view.screen == Screen::Folder && view.setup.can_start
        })
        .await;
    assert!(
        view.setup.who.contains("robin@example.net"),
        "{}",
        view.setup.who
    );
    asked(&daemon, "to sign in with the client", |call| {
        call.starts_with("BeginSignInWithClient(google, ")
    })
    .await;
    assert_eq!(daemon.backend.drafts(), 0, "the client is the account's");

    let calls = daemon.backend.calls();
    assert!(
        !calls.iter().any(|call| call.contains("GOCSPX")),
        "{calls:?}"
    );
    let others = format!("{:?}", window.others);
    assert!(!others.contains("GOCSPX"), "{others}");
    let logged = String::from_utf8(LOGGED.lock().unwrap().clone()).unwrap();
    let line = logged.lines().find(|line| line.contains("GOCSPX"));
    assert_eq!(line, None, "the secret was logged");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_of_a_google_account_gets_a_new_secret() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "providers two");
    say(&daemon, "accounts Google_Drive");
    say(&daemon, "folder 1 /srv/example/Google");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.until("the account", |view| view.account.ready).await;
    let account = window.view.rows[0].id.clone();
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ACCOUNTS));
    window.accounts.send(Input::CardShown(account.clone()));
    asked(&daemon, "for its client", |call| {
        call.starts_with("AccountDetails(")
    })
    .await;
    window.accounts.send(Input::ChangeClientId(account.clone()));
    window
        .until("the dialog", |view| {
            view.dialog.kind == DialogKind::GoogleClient
        })
        .await;
    let type_secret = |window: &Window| {
        window.act(Action::EditClient);
        window.accounts.send(Input::TypeClient(
            TypedId::of(GOOGLE_CLIENT),
            sealed("GOCSPX-another"),
        ));
    };

    // The same client: only its secret is saved.
    type_secret(&window);
    window
        .until("that it can be saved", |view| {
            view.google.ready && view.dialog.primary.text == "Save"
        })
        .await;
    assert_eq!(daemon.backend.received(), "GOCSPX-another");
    say(&daemon, "sign-in saved");
    window.act(Action::SaveClient);
    window
        .until("that it is saved", |view| {
            view.dialog.kind == DialogKind::None && view.toast.text == "New secret saved"
        })
        .await;

    // The sign-in had ended too: the browser opens for it.
    window.accounts.send(Input::ChangeClientId(account));
    window
        .until("the dialog again", |view| {
            view.dialog.kind == DialogKind::GoogleClient
        })
        .await;
    type_secret(&window);
    window
        .until("that it can be saved", |view| view.google.ready)
        .await;
    say(&daemon, "sign-in goes_on");
    window.act(Action::SaveClient);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting && view.dialog.kind == DialogKind::SignIn
        })
        .await;
    let shown = Input::ToastShown(window.view.toast.serial);
    window.accounts.send(shown);
    say(&daemon, "sign-in ok");
    window
        .until("that it is signed in", |view| {
            view.dialog.kind == DialogKind::None && view.toast.text == "Signed in"
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn googles_pages_open_through_the_portal() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let (_portal, addresses) = portal(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = at_google(&bus, &systemd, &daemon).await;
    window.act(Action::GooglePage(GooglePage::NewClient));
    window
        .until("that it was opened", |view| view.google.made)
        .await;
    window
        .accounts
        .send(Input::ClientFile(ClientFile::Given(sealed(CLIENT_FILE))));
    window.until("the client", |view| view.google.ready).await;
    window.act(Action::GooglePage(GooglePage::EnableApi));
    let opened = opened(&addresses, 2).await;
    assert_eq!(
        opened,
        [
            "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com?project=asya-drive-made-up",
            "https://console.cloud.google.com/auth/overview/personal",
        ]
    );
}

/// What an account of Google Drive needs is on its page: the end of its sign-in, a client Google
/// refuses, and an API that is off, which ends by itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_google_account_says_what_it_needs() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Google_Drive");
    say(&daemon, "folder 1 /srv/example/Google");
    say(&daemon, "ends 1 5 testing_or_time_limit");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("when the sign-in ends", |view| {
            view.banners
                .rows
                .iter()
                .any(|banner| banner.text.starts_with("This sign-in ends on "))
        })
        .await;
    say(&daemon, "expired 1 time_limit");
    window
        .until("that it ended", |view| {
            view.account.detail.starts_with("You allowed the access")
        })
        .await;
    say(&daemon, "client-refused 1 client_deleted");
    window
        .until("the client's fault", |view| {
            view.account.primary.action == Some(Action::ChangeClient)
                && view.account.title == "This client was deleted"
        })
        .await;
    say(&daemon, "api-off 1 asya-drive-made-up");
    window
        .until("the switch", |view| {
            view.account.title == "The Google Drive API is off"
                && view.account.detail.contains("asya-drive-made-up")
        })
        .await;
    say(&daemon, "state 1 up_to_date");
    window
        .until("that it goes on", |view| view.account.title == "Up to date")
        .await;
}

/// One call without an answer takes the page away, not the sign-in in the browser: finished
/// there meanwhile, it is said whose account was added.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_finished_while_the_window_reconnects_is_named() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    let limits = Limits {
        read: Duration::from_secs(5),
        change: Duration::from_millis(500),
        ..Limits::default()
    };
    let mut window = Window::open(&bus, &systemd, limits, None);
    window.until("the account", |view| view.account.ready).await;
    window.act(Action::CheckNow);
    asked(&daemon, "to check", |call| call.starts_with("CheckNow(")).await;
    window.act(Action::AddAccount);
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    say(&daemon, "hang RenameAccount");
    let first = window.view.rows[0].id.clone();
    window
        .accounts
        .send(Input::Rename(first, "Home".to_owned()));
    window.phase(Phase::NotAnswering).await;
    say(&daemon, "sign-in ok");
    // The name is sent again, and this time it is answered.
    say(&daemon, "answer RenameAccount");
    // Its end is on the bus before the window asks again.
    tokio::time::sleep(Duration::from_millis(200)).await;
    window.connection.start_again();
    let view = window
        .until("whose account it is", |view| {
            view.toast.text.starts_with("Signed in as ")
        })
        .await;
    assert!(view.toast.text.contains("sam@example.edu"));
    assert_eq!(view.current, Some(1));
    assert_eq!(view.screen, Screen::Account);
    // The name that went unanswered is not lost.
    window
        .until("the new name", |view| {
            view.rows.first().is_some_and(|row| row.name == "Home")
        })
        .await;
}

/// The page is replaced because a call went unanswered: the name in its field and the sentence on
/// screen are not lost with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_and_a_toast_outlive_the_page() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    let limits = Limits {
        read: Duration::from_secs(5),
        change: Duration::from_millis(500),
        ..Limits::default()
    };
    let mut window = Window::open(&bus, &systemd, limits, None);
    window.until("the account", |view| view.account.ready).await;
    window.act(Action::AddAccount);
    window.act(Action::StartSignIn);
    window
        .until("the browser", |view| {
            view.sign_in.stage == SignInStage::Waiting
        })
        .await;
    window.act(Action::CopySignInAddress);
    let said = window
        .until("that it was copied", |view| view.toast.serial != 0)
        .await
        .toast
        .clone();
    say(&daemon, "sign-in ok");
    window
        .until("its folder", |view| view.screen == Screen::Folder)
        .await;
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ACCOUNTS));
    let id = window.view.rows[0].id.clone();
    window
        .accounts
        .send(Input::TypeName(id.clone(), "Home".to_owned()));
    say(&daemon, "hang CheckNow");
    window.accounts.send(Input::CheckAccount(id.clone()));
    window.phase(Phase::NotAnswering).await;
    let renamed = format!("RenameAccount({id}, Home)");
    assert!(!daemon.backend.calls().contains(&renamed));
    say(&daemon, "answer CheckNow");
    window.connection.start_again();
    let view = window
        .until("the new name", |view| {
            view.rows.first().is_some_and(|row| row.name == "Home")
        })
        .await;
    assert_eq!(view.toast, said);
    let times = daemon.backend.calls();
    assert_eq!(times.iter().filter(|call| **call == renamed).count(), 1);
}

/// A name being typed as the window closes is with the daemon before the program ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_typed_last_is_saved_before_the_window_ends() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.until("the account", |view| view.account.ready).await;
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ACCOUNTS));
    let id = window.view.rows[0].id.clone();
    window
        .accounts
        .send(Input::TypeName(id.clone(), "Home".to_owned()));
    let Window { accounts, .. } = window;
    let started = std::time::Instant::now();
    tokio::task::spawn_blocking(move || accounts.finish())
        .await
        .unwrap();
    let renamed = format!("RenameAccount({id}, Home)");
    assert!(daemon.backend.calls().contains(&renamed));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "it did not wait"
    );
}

/// A daemon that does not answer holds the window's end for two seconds, not longer.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_daemon_does_not_keep_the_window_from_ending() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "hang RenameAccount");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window.until("the account", |view| view.account.ready).await;
    let id = window.view.rows[0].id.clone();
    window.accounts.send(Input::Rename(id, "Home".to_owned()));
    let Window { accounts, .. } = window;
    let ended = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || accounts.finish()),
    );
    ended.await.expect("the end waits for ever").unwrap();
}

// ---- Files on demand (DESIGN §20) ---------------------------------------------------------------------

/// A window with an account whose files download when they are opened, on its page.
async fn on_demand(bus: &TestBus, systemd: &Systemd, daemon: &Served) -> Window {
    say(daemon, "accounts Personal");
    say(daemon, "folder 1 /srv/example/OneDrive");
    say(daemon, "files-of 1 opened 12 36 1200 3 40");
    say(daemon, "kept 1 Music Work/Plan.odt");
    let mut window = Window::open(bus, systemd, Limits::default(), None);
    window
        .until("how much is here", |view| {
            // The numbers can be there before everything else is, and the page shows them only then.
            view.screen == Screen::Account
                && view.folder.here == "12 GB on this computer · 36 GB online only"
        })
        .await;
    window
}

/// A background service of before has none of it: the window looks as it did, and asks once.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_without_files_on_demand_is_followed_as_before() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "folder 1 /srv/example/OneDrive");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("up to date", |view| view.account.title == "Up to date")
        .await;
    asked(&daemon, "how files are kept", |call| {
        call.starts_with("FilesHere(")
    })
    .await;
    say(&daemon, "state 1 paused");
    let view = window
        .until("that it is paused", |view| {
            view.account.title.contains("aused")
        })
        .await;
    assert_eq!(view.folder.here, "");
    assert_eq!(view.folder.manage.action, None);
    let calls = daemon.backend.calls();
    let times = calls.iter().filter(|call| call.starts_with("FilesHere("));
    assert_eq!(times.count(), 1, "{calls:?}");
}

/// The setup with files that download when they are opened, which the account then does.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_is_set_up_to_download_files_when_they_are_opened() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    say(&daemon, "accounts Personal");
    say(&daemon, "files possible");
    let mut window = Window::open(&bus, &systemd, Limits::default(), None);
    window
        .until("the account", |view| {
            !view.rows.is_empty() && view.account.ready
        })
        .await;
    window.act(Action::ContinueSetup);
    let view = window
        .until("the choice", |view| {
            view.screen == Screen::Folder && view.setup.files.shows && view.setup.can_start
        })
        .await;
    assert!(view.setup.files.when_opened.selected);
    window.act(Action::ToFolders);
    window
        .until("the folders", |view| {
            view.screen == Screen::Choose && view.choose.can_apply
        })
        .await;
    window
        .accounts
        .send(Input::TurnRow("folder photos".to_owned()));
    window
        .until("the box without its mark", |view| {
            unchecked(view, "folder photos")
        })
        .await;
    window.act(Action::StartSyncing);
    asked(&daemon, "to show without the photos", |call| {
        call.starts_with("FinishSetupAs(") && call.ends_with(", photos, WhenOpened)")
    })
    .await;
    window
        .until("the way to its files", |view| {
            view.folder.manage.action == Some(Action::ManageFiles)
        })
        .await;
}

/// What is always kept, and what is freed, reach the background service as they were meant; each can be
/// taken back, and what came of it is said.
#[tokio::test(flavor = "multi_thread")]
#[allow(
    clippy::too_many_lines,
    reason = "one visit to the page, step after step"
)]
async fn files_are_kept_and_space_is_freed_and_taken_back() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = on_demand(&bus, &systemd, &daemon).await;
    window.act(Action::ManageFiles);
    let view = window
        .until("what is always kept", |view| view.files.kept.len() == 2)
        .await;
    assert_eq!(view.screen, Screen::FilesHere);
    assert_eq!(view.files.kept[1].icon, "file");

    window.accounts.send(Input::StopKeeping("Music".to_owned()));
    asked(&daemon, "to keep it no longer", |call| {
        call.starts_with("SetAlwaysKept(") && call.ends_with(", Drive, /Music, false, 8)")
    })
    .await;
    window
        .until("the way back", |view| {
            view.files.kept.len() == 1 && view.toast.button.action == Some(Action::Undo)
        })
        .await;
    window.act(Action::Undo);
    window
        .until("that nothing was done", |view| {
            view.files.kept.len() == 2 && view.toast.text == "Nothing was changed."
        })
        .await;
    let shown = Input::ToastShown(window.view.toast.serial);
    window.accounts.send(shown);

    say(&daemon, "frees 2048 600");
    window.act(Action::FreeAll);
    asked(&daemon, "to free all", |call| {
        call.starts_with("FreeUpSpace(") && call.ends_with(", Drive, , 8)")
    })
    .await;
    window
        .until("that it waits", |view| {
            view.toast.text == "Freeing up 2 GB" && view.files.free_all.busy
        })
        .await;
    // The seconds are over.
    say(&daemon, "change applied");
    window
        .until("what stayed", |view| {
            view.toast.text == "Freed up 2 GB. 600 files stayed on this computer."
        })
        .await;
    window.act(Action::WhyStayed);
    let view = window
        .until("the files that stayed", |view| {
            view.dialog.kind == DialogKind::Stayed
        })
        .await;
    assert_eq!(view.dialog.stayed.len(), 500);
    assert_eq!(view.dialog.body, "These are the first 500 of 600.");
}

/// Files come from the desktop's own chooser, and one that isn't on this computer is said to be none.
#[tokio::test(flavor = "multi_thread")]
async fn files_to_keep_are_chosen_in_the_desktops_chooser() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let (portal, _addresses) = portal(&bus).await;
    let proposed = Arc::new(Mutex::new(Vec::new()));
    portal
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            Chooser {
                address: "file:///srv/example/OneDrive/A%20plan.txt".to_owned(),
                proposed: Arc::clone(&proposed),
            },
        )
        .await
        .unwrap();
    let mut window = on_demand(&bus, &systemd, &daemon).await;
    window.act(Action::ManageFiles);
    window
        .until("what is always kept", |view| view.files.kept.len() == 2)
        .await;
    window.act(Action::KeepFiles);
    asked(&daemon, "to keep the file", |call| {
        call.starts_with("SetAlwaysKept(")
            && call.ends_with(", Local, /srv/example/OneDrive/A plan.txt, true, 0)")
    })
    .await;
    window
        .until("it in the list", |view| {
            view.files.kept.iter().any(|row| row.key == "A plan.txt")
        })
        .await;
    assert_eq!(*proposed.lock().unwrap(), ["Choose files"]);
    window
        .until("that the other is none", |view| {
            view.toast.text.starts_with("Choose files inside ")
        })
        .await;
}

/// How files are kept is changed in Settings, in both directions, and stopped.
#[tokio::test(flavor = "multi_thread")]
async fn how_files_are_kept_is_changed_and_stopped() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = on_demand(&bus, &systemd, &daemon).await;
    let id = window.view.rows[0].id.clone();
    window.act(Action::OpenSettings);
    window.accounts.send(Input::Tab(tabs::ACCOUNTS));
    window
        .until("the row", |view| {
            view.screen == Screen::Settings
                && view.rows[0].files_button.action == Some(Action::ChangeFiles)
        })
        .await;
    window
        .accounts
        .send(Input::ActOnAccount(id.clone(), Action::ChangeFiles));
    let view = window
        .until("the question", |view| {
            view.dialog.kind == DialogKind::ChangeFiles
        })
        .await;
    assert!(view.dialog.body.contains("1,200 files, 36 GB"));

    say(&daemon, "changes-files in_use Writer");
    window.act(Action::ConfirmChangeFiles);
    window
        .until("who has files open", |view| {
            view.dialog.trouble.contains("Writer") && view.dialog.primary.text == "Try again"
        })
        .await;
    say(&daemon, "changes-files well");
    window.act(Action::ConfirmChangeFiles);
    window
        .until("that everything downloads", |view| {
            view.dialog.kind == DialogKind::None
                && view.rows[0].files_button.action == Some(Action::StopEverything)
        })
        .await;
    window
        .accounts
        .send(Input::ActOnAccount(id, Action::StopEverything));
    asked(&daemon, "to stop", |call| {
        call.starts_with("ChangeFiles(") && call.ends_with(", WhenOpened, false)")
    })
    .await;
    window
        .until("that it stopped", |view| {
            view.rows[0].files_button.action == Some(Action::ChangeFiles)
                && view.toast.text == "Stopped. Files that were downloaded stay here."
        })
        .await;
}

/// A file that was opened shows with its program and can be stopped; one that couldn't be opened is said
/// until it is dismissed.
#[tokio::test(flavor = "multi_thread")]
async fn files_that_were_opened_are_followed() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let daemon = daemon(&bus).await;
    let mut window = on_demand(&bus, &systemd, &daemon).await;
    say(&daemon, "fetch 1 Plan.odt Writer");
    let view = window
        .until("the file", |view| !view.transfers.rows.is_empty())
        .await;
    assert!(view.transfers.rows[0].by.contains("Writer"));
    let fetch = view.transfers.rows[0].fetch.clone();
    window.accounts.send(Input::StopFetch(fetch));
    asked(&daemon, "to stop it", |call| {
        call.starts_with("StopFetch(") && call.ends_with(", 1)")
    })
    .await;
    window
        .until("no file", |view| view.transfers.rows.is_empty())
        .await;

    say(&daemon, "not-opened 1 offline 1 Plan.odt");
    window
        .until("that it needs the internet", |view| {
            view.banners
                .rows
                .iter()
                .any(|banner| banner.text.contains("needs the internet"))
        })
        .await;
    window.act(Action::DismissNotOpened);
    window
        .until("no banner", |view| view.banners.rows.is_empty())
        .await;
}

/// The service ends while space waits to be freed: nothing is claimed of it, and the page of a service that
/// is gone says what it means for the folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_is_gone_leaves_no_claim_about_freed_space() {
    let bus = TestBus::builder().start_or_fail();
    let systemd = systemd(&bus).await;
    let first = daemon(&bus).await;
    let mut window = on_demand(&bus, &systemd, &first).await;
    window.act(Action::ManageFiles);
    window
        .until("the page", |view| view.files.kept.len() == 2)
        .await;
    window.act(Action::FreeAll);
    window
        .until("that it waits", |view| {
            view.toast.button.action == Some(Action::Undo)
        })
        .await;
    drop(first);
    window
        .until("what it means for the folder", |view| {
            !view.stopped_note.is_empty()
        })
        .await;
    window
        .until("that nobody can tell", |view| {
            view.toast.text == "Asya Drive can't tell how much space was freed."
        })
        .await;
}
