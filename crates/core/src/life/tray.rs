//! The tray icon (DESIGN §11.2): the state of all accounts in a few words, and what its menu does.

use std::sync::Arc;

use asya_drive_desktop::{
    Availability, Sentence,
    tray::{TrayCommand, TrayFolder, TrayIcon, TrayState},
    window::Window,
};
use asya_drive_ipc::{
    Event,
    types::{AccountState, AccountStatus, RequestedPage},
};
use asya_drive_log::chain;
use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

use super::{desktop::TrayPlace, open_window, words::files};
use crate::{
    Running,
    shared::{Entry, Shared},
};

/// That the place for the sign-ins is locked, as the system calls it.
const WAITING_FOR_KEYRING: &str = if cfg!(target_os = "macos") {
    "Waiting for your keychain"
} else if cfg!(windows) {
    "Waiting for your Credential Manager"
} else {
    "Waiting for your keyring"
};

/// What the tray shows of an account, or of a library below one.
#[derive(Debug, Clone)]
struct Account {
    id: String,
    name: String,
    /// It, or for a library the account above it.
    paused: bool,
    /// It is a library whose account has a folder itself: pausing that one pauses this one too.
    follows: bool,
    status: AccountStatus,
    /// Files on their way.
    transfers: u64,
}

fn accounts(shared: &Shared) -> Vec<Account> {
    shared.with(|state| {
        let accounts = state.all().filter(Entry::has_folder);
        accounts
            .map(|live| {
                let progress = live.progress();
                Account {
                    id: live.record.id.clone(),
                    name: live.record.name.clone(),
                    paused: live.is_paused(),
                    follows: live.library.is_some() && live.account.entry().has_folder(),
                    status: live.status(),
                    transfers: progress.downloading + progress.uploading,
                }
            })
            .collect()
    })
}

/// Whether the account needs its user: the states with the warning colour in DESIGN §5.2 and §5.6.
fn needs_the_user(status: &AccountStatus) -> bool {
    use asya_drive_ipc::types::{FolderProblem, TreeProblem};
    match status.state {
        AccountState::SignedOut
        | AccountState::SecretStoreMissing
        | AccountState::NoDefaultKeyring
        | AccountState::DriveReplaced
        | AccountState::SafetyStop
        | AccountState::FilesUnavailable
        | AccountState::DatabaseNewer
        | AccountState::Database
        | AccountState::SetupAgain
        | AccountState::DiskFull
        | AccountState::Unknown => true,
        AccountState::FolderProblem => {
            status.folder_problem != Some(FolderProblem::DiskNotConnected)
        }
        AccountState::Waiting => matches!(
            status.problem,
            Some(TreeProblem::DriveNotFound | TreeProblem::Unknown)
        ),
        _ => false,
    }
}

/// What the tray shows of all of them: what needs the user first, then what is going on.
fn shown(accounts: &[Account]) -> TrayState {
    let any = |state: AccountState| accounts.iter().any(|account| account.status.state == state);
    let sum = |of: fn(&AccountStatus) -> Option<u64>| -> u64 {
        let counts = accounts.iter().filter_map(|account| of(&account.status));
        counts.sum()
    };
    let to_fix = sum(|status| status.files_to_fix);
    let to_review = sum(|status| status.files_to_review);
    let transfers: u64 = accounts
        .iter()
        .filter(|account| account.status.state == AccountState::Syncing)
        .map(|account| account.transfers)
        .sum();
    let paused = !accounts.is_empty() && accounts.iter().all(|account| account.paused);
    let words = |icon, words: &str| (icon, Sentence::from(words));
    let (icon, summary) = if accounts
        .iter()
        .any(|account| needs_the_user(&account.status))
    {
        words(TrayIcon::Attention, "Needs attention")
    } else if any(AccountState::Syncing) && transfers > 0 {
        words(
            TrayIcon::Syncing,
            &format!("Syncing · {}", files(transfers)),
        )
    } else if any(AccountState::Syncing) {
        words(TrayIcon::Syncing, "Syncing")
    } else if to_fix > 0 {
        words(
            TrayIcon::Attention,
            &format!("{} can't sync", files(to_fix)),
        )
    } else if to_review > 0 {
        words(
            TrayIcon::Attention,
            &format!("{} to review", files(to_review)),
        )
    } else if paused {
        words(TrayIcon::Paused, "Paused")
    } else if any(AccountState::GettingReady) {
        words(TrayIcon::Syncing, "Getting ready")
    } else if any(AccountState::KeyringLocked) {
        words(TrayIcon::Idle, WAITING_FOR_KEYRING)
    } else if any(AccountState::Offline) {
        words(TrayIcon::Idle, "Offline")
    } else if any(AccountState::Metered) {
        words(TrayIcon::Idle, "Waiting for an unmetered network")
    } else if any(AccountState::FolderProblem) {
        words(TrayIcon::Idle, "Disk not connected")
    } else if any(AccountState::Waiting) {
        words(TrayIcon::Idle, "Waiting to check again")
    } else if accounts.is_empty() {
        words(TrayIcon::Idle, "Nothing to sync yet")
    } else {
        words(TrayIcon::Idle, "Up to date")
    };
    TrayState {
        icon,
        summary,
        paused,
        folders: accounts
            .iter()
            .map(|account| TrayFolder {
                account: account.id.clone(),
                name: account.name.clone(),
            })
            .collect(),
    }
}

/// Keeps the icon while the setting asks for it, until the daemon stops.
pub(super) async fn run(shared: Arc<Shared>, place: TrayPlace, window: Arc<Window>) {
    let mut changes = shared.life.changes.subscribe();
    loop {
        changes.borrow_and_update();
        if shared.life.with(|inner| inner.kept.show_tray) {
            show(&shared, &place, &window).await;
            // Dropping the icon took it away.
            tell(&shared, None);
        }
        if shared.stop.is_cancelled() {
            return;
        }
        tokio::select! {
            // The sender lives in what this task holds: there is no error.
            _ = changes.changed() => {}
            () = shared.stop.cancelled() => return,
        }
    }
}

/// Shows the icon until the setting changes or the daemon stops.
async fn show(shared: &Arc<Shared>, place: &TrayPlace, window: &Arc<Window>) {
    let mut changes = shared.life.changes.subscribe();
    let (tray, mut commands) = place.show(shown(&accounts(shared)));
    let mut availability = tray.availability();
    loop {
        changes.borrow_and_update();
        if !shared.life.with(|inner| inner.kept.show_tray) {
            return;
        }
        tray.update(shown(&accounts(shared)));
        tell(shared, is_there(&mut availability));
        tokio::select! {
            command = next(&mut commands) => {
                let page = RequestedPage::default();
                match command.command {
                    TrayCommand::OpenWindow => open_window(shared, window, page, command.token),
                    TrayCommand::Pause => pause(shared, true),
                    TrayCommand::Resume => pause(shared, false),
                    TrayCommand::OpenFolder(account) => {
                        let token = command.token.map(|token| token.as_str().to_owned());
                        open_folder(shared, account, token);
                    }
                    TrayCommand::Quit => shared.emit(Event::Quitting),
                }
            }
            Ok(()) = availability.changed() => {}
            _ = changes.changed() => {}
            () = shared.stop.cancelled() => return,
        }
    }
}

/// The next command; never without a tray.
async fn next(
    commands: &mut mpsc::Receiver<asya_drive_desktop::tray::TrayEvent>,
) -> asya_drive_desktop::tray::TrayEvent {
    match commands.recv().await {
        Some(command) => command,
        None => std::future::pending().await,
    }
}

fn is_there(availability: &mut watch::Receiver<Availability>) -> Option<bool> {
    match &*availability.borrow_and_update() {
        Availability::Starting => None,
        Availability::Available => Some(true),
        Availability::Unavailable(_) => Some(false),
    }
}

/// Notes whether there is a tray, for the settings.
fn tell(shared: &Shared, there: Option<bool>) {
    let before = shared
        .life
        .with(|inner| std::mem::replace(&mut inner.tray, there));
    if before != there {
        debug!(?there, "whether the desktop has a tray");
        shared.emit(Event::SettingsChanged);
    }
}

/// Pauses every account that has a folder, or goes on with all of them.
fn pause(shared: &Arc<Shared>, paused: bool) {
    let running = Running {
        shared: Arc::clone(shared),
    };
    // A library that was paused by itself stays so when only its account goes on, but not when everything does.
    let ids: Vec<String> = accounts(shared)
        .into_iter()
        .filter(|account| !(paused && account.follows))
        .map(|account| account.id)
        .collect();
    shared.spawn(async move {
        for id in ids {
            if let Err(error) = running.set_paused(&id, paused).await {
                warn!(account = %id, error = %chain(&error), paused, "cannot pause an account, or go on with it");
            }
        }
    });
}

fn open_folder(shared: &Arc<Shared>, account: String, token: Option<String>) {
    let running = Running {
        shared: Arc::clone(shared),
    };
    shared.spawn(async move {
        match running.open_sync_root(&account, token).await {
            Ok(result) => debug!(account = %account, ?result, "opened a folder from the tray"),
            Err(error) => {
                warn!(account = %account, error = %chain(&error), "cannot open an account's folder");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(state: AccountState) -> Account {
        Account {
            id: "1".to_owned(),
            name: "Work".to_owned(),
            paused: state == AccountState::Paused,
            follows: false,
            status: AccountStatus::new(state, "ada@example.org".to_owned()),
            transfers: 0,
        }
    }

    fn summary(accounts: &[Account]) -> (TrayIcon, String) {
        let state = shown(accounts);
        (state.icon, state.summary.to_text(100))
    }

    #[test]
    fn what_needs_the_user_comes_first() {
        let mut syncing = account(AccountState::Syncing);
        syncing.transfers = 3;
        let is = |icon, words: &str| (icon, words.to_owned());
        assert_eq!(
            summary(&[syncing.clone(), account(AccountState::SignedOut)]),
            is(TrayIcon::Attention, "Needs attention")
        );
        assert_eq!(
            summary(&[account(AccountState::UpToDate), syncing.clone()]),
            is(TrayIcon::Syncing, "Syncing · 3 files")
        );
        syncing.transfers = 0;
        assert_eq!(summary(&[syncing]), is(TrayIcon::Syncing, "Syncing"));
        let mut one = account(AccountState::UpToDate);
        assert_eq!(
            summary(std::slice::from_ref(&one)),
            is(TrayIcon::Idle, "Up to date")
        );
        // Nothing in these waits to sync, but the user is asked or told something.
        one.status.files_to_fix = Some(0);
        one.status.files_to_review = Some(2);
        assert_eq!(
            summary(&[one.clone(), account(AccountState::Paused)]),
            is(TrayIcon::Attention, "2 files to review")
        );
        one.status.files_to_fix = Some(1);
        assert_eq!(
            summary(&[one]),
            is(TrayIcon::Attention, "1 file can't sync")
        );
        assert_eq!(summary(&[]), is(TrayIcon::Idle, "Nothing to sync yet"));
    }

    /// A disk that is not connected needs nobody, and a wait for the provider passes.
    #[test]
    fn a_wait_is_no_alarm() {
        use asya_drive_ipc::types::{FolderProblem, TreeProblem};
        let mut disk = account(AccountState::FolderProblem);
        disk.status.folder_problem = Some(FolderProblem::DiskNotConnected);
        assert_eq!(shown(&[disk.clone()]).icon, TrayIcon::Idle);
        disk.status.folder_problem = Some(FolderProblem::Missing);
        assert_eq!(shown(&[disk]).icon, TrayIcon::Attention);
        let mut waiting = account(AccountState::Waiting);
        waiting.status.problem = Some(TreeProblem::Throttled);
        assert_eq!(shown(&[waiting.clone()]).icon, TrayIcon::Idle);
        waiting.status.problem = Some(TreeProblem::DriveNotFound);
        assert_eq!(shown(&[waiting]).icon, TrayIcon::Attention);
    }

    /// "Resume" is offered only when there is nothing left to pause.
    #[test]
    fn paused_is_when_all_are() {
        let paused = account(AccountState::Paused);
        let state = shown(&[paused.clone(), account(AccountState::UpToDate)]);
        assert!(!state.paused);
        assert_eq!(state.folders.len(), 2);
        let state = shown(&[paused]);
        assert!(state.paused);
        assert_eq!(state.icon, TrayIcon::Paused);
        assert!(!shown(&[]).paused);
    }
}
