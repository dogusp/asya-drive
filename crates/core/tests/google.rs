//! Google accounts through the core (DESIGN §18): the user's own client, adding an account and signing it
//! in again, a project whose Google Drive API is off, another secret, and that nothing of it is reachable
//! before it is switched on.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

mod common;

use std::time::{Duration, Instant};

use asya_drive_core::Core;
use asya_drive_ipc::{
    Backend as _, DaemonError, Event,
    types::{
        AccountState, AccountStatus, ClientDraft, ClientFileProblem, Expiry, FolderTreeStatus,
        GooglePage, Page, PastedAddress, SignInError, SignInStep, StatusReason, StorageError,
        TreeProblem,
    },
};
use asya_drive_test_bus::keyring::KeyringState;
use common::{
    BrowserBehaviour, Daemon, World, appears_under, caller,
    google::{
        CLIENT_ID, FakeGoogle, OTHER_CLIENT_ID, PROJECT, SECRET, add, add_with, client_file, draft,
        edit_account, file_with, try_add,
    },
    stored_sign_ins,
};

const GOOGLE: &str = "google";
const NEW_SECRET: &str = "GOCSPX-fake-secret-number-two";

async fn status(core: &Core, id: &str) -> AccountStatus {
    core.account_status(id.to_owned()).await.unwrap()
}

/// Waits until the account is as `accept` wants.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = status(core, id).await;
        if accept(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the account's tree was read to its end.
async fn read_whole(core: &Core, id: &str) -> FolderTreeStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.folder_tree_status(id.to_owned()).await.unwrap();
        if status.checked_at.is_some() && status.up_to_date && !status.reading {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// How an attempt went that ended signed in or failed.
type Went = (Vec<SignInStep>, Result<String, SignInError>);

/// Changes the client of `account` to `id` with `secret`: how the attempt went.
async fn change(daemon: &mut Daemon, account: &str, id: &str, secret: &str) -> Went {
    let draft = draft(&daemon.core, id, secret).await;
    change_to(daemon, account, &draft).await
}

/// The same with the client in `draft`.
async fn change_to(daemon: &mut Daemon, account: &str, draft: &str) -> Went {
    let begun = daemon
        .core
        .set_client(caller(1), account.to_owned(), draft.to_owned());
    let begun = begun.await.unwrap();
    daemon.events.sign_in(&begun).await
}

/// Gives `account` the new secret in `draft`, which is to be saved without a browser.
async fn save(daemon: &mut Daemon, account: &str, draft: &str) {
    let begun = daemon
        .core
        .set_client(caller(1), account.to_owned(), draft.to_owned());
    let begun = begun.await.unwrap();
    let saved = daemon.events.wait_for(|event| match event {
        Event::SignInProgress {
            id,
            step: SignInStep::Saved { account, goes_on },
            ..
        } if *id == begun => Some((account.clone(), *goes_on)),
        Event::SignInProgress {
            id,
            step: SignInStep::Failed(error),
            ..
        } if *id == begun => {
            panic!("{error:?}")
        }
        _ => None,
    });
    assert_eq!(saved.await, (account.to_owned(), false));
}

/// Signs `account` in again with the client it has.
#[allow(
    clippy::result_large_err,
    reason = "the error as the interface tells it"
)]
async fn sign_in_again(daemon: &mut Daemon, account: &str) -> Result<String, SignInError> {
    let begun = daemon
        .core
        .reauthenticate_account(caller(1), account.to_owned());
    let begun = begun.await.unwrap();
    daemon.events.sign_in(&begun).await.1
}

/// Whether the daemon still has caller 1's `draft`.
async fn is_kept(core: &Core, draft: &str) -> bool {
    let page = core.google_page(caller(1), None, Some(draft.to_owned()), GooglePage::Clients);
    match page.await {
        Ok(_) => true,
        Err(DaemonError::UnknownClient(_)) => false,
        Err(other) => panic!("{other:?}"),
    }
}

fn refused<T: std::fmt::Debug>(answer: &Result<T, DaemonError>) {
    assert!(
        matches!(answer, Err(DaemonError::InvalidArgument(_))),
        "{answer:?}"
    );
}

#[tokio::test]
async fn nothing_of_google_is_there_before_it_is_switched_on() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let daemon = world.core().await;
    let core = &daemon.core;
    let providers = core.providers();
    assert_eq!(providers, [("onedrive".to_owned(), "OneDrive".to_owned())]);

    let id = "0123456789abcdef0123456789abcdef".to_owned();
    refused(&core.begin_sign_in(caller(1), GOOGLE.to_owned(), None).await);
    refused(&core.read_client_file(caller(1), file_with("{}")).await);
    refused(
        &core
            .check_client(caller(1), CLIENT_ID.to_owned(), file_with(SECRET))
            .await,
    );
    refused(&core.use_client_of(caller(1), id.clone()).await);
    refused(&core.drop_client(caller(1), id.clone()).await);
    refused(
        &core
            .google_page(caller(1), None, None, GooglePage::NewClient)
            .await,
    );
    refused(&core.set_client(caller(1), id.clone(), id.clone()).await);
    let begun = core.begin_sign_in_with_client(caller(1), GOOGLE.to_owned(), id);
    refused(&begun.await);
}

#[tokio::test]
async fn an_account_is_added_with_the_file_of_a_client() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    google.script(|script| script.lifetime = Some(604_799));
    let mut daemon = google.core(&world).await;
    assert_eq!(daemon.core.providers().len(), 2);
    let account = add(&mut daemon).await;

    let summary = daemon.core.list_accounts().await.unwrap().remove(0);
    assert_eq!(summary.provider, GOOGLE);
    assert_eq!(summary.name, "Google Drive");
    assert_eq!(summary.email, "person1@example.com");
    assert_eq!(summary.state, AccountState::SetupNotFinished);
    let shown = status(&daemon.core, &account).await;
    assert!(shown.sign_in_ends.is_some());
    assert_eq!(shown.expiry, Some(Expiry::TestingOrTimeLimit));

    // One item holds the client's secret and the sign-in; no file has either.
    let stored = stored_sign_ins(world.keyring()).await;
    let (label, item) = &stored[&account];
    assert_eq!(
        label,
        "Asya Drive: Google Drive sign-in for person1@example.com"
    );
    for part in [CLIENT_ID, SECRET, "1//fake-1-1"] {
        assert!(item.contains(part), "{part}");
    }
    read_whole(&daemon.core, &account).await;
    for secret in ["GOCSPX", "1//fake", "ya29"] {
        assert!(!appears_under(world.state.path(), secret), "{secret}");
        assert!(!format!("{:?}", daemon.events.seen()).contains(secret));
    }

    let folders = daemon
        .core
        .list_remote_folders(account.clone(), None, None, 500);
    let folders = folders.await.unwrap();
    let names: Vec<&str> = folders
        .subfolders
        .iter()
        .map(|folder| folder.name.as_str())
        .collect();
    assert_eq!(names, ["Pictures"]);
    let storage = daemon.core.account_storage(account.clone()).await.unwrap();
    assert_eq!(storage.total, Some(16_106_127_360));
    assert_eq!(storage.used, Some(3_221_225_472));
    assert_eq!(storage.used_in_trash, Some(1_048_576));
    assert_eq!(storage.used_in_drive, Some(1_073_741_824 - 1_048_576));

    // The next start reads the sign-in with its client, and nobody is asked anything.
    let opened = world.browser.opened().len();
    daemon.stop().await;
    let mut daemon = google.core(&world).await;
    read_whole(&daemon.core, &account).await;
    assert_eq!(world.browser.opened().len(), opened);
    assert!(google.script(|script| script.refreshes) >= 1);

    // The same person is not added twice.
    let twice = try_add(&mut daemon).await.unwrap_err();
    assert_eq!(twice.code, "already_added");
    assert_eq!(twice.account_id.as_deref(), Some(account.as_str()));
}

#[tokio::test]
async fn several_accounts_of_both_providers_are_side_by_side() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let first = add(&mut daemon).await;
    let begun = daemon
        .core
        .begin_sign_in(caller(1), "onedrive".to_owned(), None);
    let begun = begun.await.unwrap();
    let onedrive = daemon.events.sign_in(&begun).await.1.unwrap();

    // The second one uses the client of the first; its secret comes from the password store.
    google.script(|script| script.person = 2);
    let used = daemon.core.use_client_of(caller(1), first.clone());
    let used = used.await.unwrap();
    assert_eq!(used.client_id.as_deref(), Some(CLIENT_ID));
    let begun =
        daemon
            .core
            .begin_sign_in_with_client(caller(1), GOOGLE.to_owned(), used.draft.unwrap());
    let begun = begun.await.unwrap();
    let second = daemon.events.sign_in(&begun).await.1.unwrap();

    let accounts = daemon.core.list_accounts().await.unwrap();
    let names: Vec<&str> = accounts
        .iter()
        .map(|account| account.name.as_str())
        .collect();
    assert_eq!(names, ["Google Drive", "OneDrive", "Google Drive 2"]);
    for account in [&first, &second] {
        read_whole(&daemon.core, account).await;
    }
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&second].1.contains(SECRET));
    assert!(!stored[&onedrive].1.contains(SECRET));

    // A client of one provider is none for an account of the other.
    let draft = draft(&daemon.core, CLIENT_ID, SECRET).await;
    let mixed = daemon
        .core
        .set_client(caller(1), onedrive.clone(), draft)
        .await;
    assert!(
        matches!(mixed, Err(DaemonError::InvalidArgument(_))),
        "{mixed:?}"
    );
    let mixed = daemon.core.set_client_id(caller(1), first, None).await;
    assert!(
        matches!(mixed, Err(DaemonError::InvalidArgument(_))),
        "{mixed:?}"
    );
    let none = daemon.core.use_client_of(caller(1), onedrive).await;
    assert!(
        matches!(none, Err(DaemonError::InvalidArgument(_))),
        "{none:?}"
    );
}

#[tokio::test]
async fn an_account_whose_api_is_off_goes_on_by_itself() {
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    // So that only the looks of an account that is shown can find it in time.
    world.timing.retry_min = Duration::from_secs(3600);
    world.timing.retry_max = Duration::from_secs(3600);
    world.timing.api_look = Duration::from_millis(50);
    let google = FakeGoogle::start(&world).await;
    google.script(|script| script.api_off = true);
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    let off = |status: &AccountStatus| status.problem == Some(TreeProblem::ApiNotEnabled);
    let shown = until(&daemon.core, &account, off).await;
    assert_eq!(shown.state, AccountState::SetupNotFinished);
    let project = daemon.core.account_problem(account.clone()).await.unwrap();
    assert_eq!(project.project.as_deref(), Some(PROJECT));
    let tree = daemon
        .core
        .folder_tree_status(account.clone())
        .await
        .unwrap();
    assert_eq!(tree.problem, Some(TreeProblem::ApiNotEnabled));
    let page = daemon.core.google_page(
        caller(1),
        Some(account.clone()),
        None,
        GooglePage::EnableApi,
    );
    assert!(page.await.unwrap().ends_with("?project=asya-drive-test-1"));

    let view = daemon
        .core
        .report_view(caller(1), Some(account.clone()), Page::Account, true);
    view.await.unwrap();
    google.script(|script| script.api_off = false);
    read_whole(&daemon.core, &account).await;
    let shown = status(&daemon.core, &account).await;
    assert_eq!(shown.problem, None);
    assert_eq!(world.browser.opened().len(), 1, "no new sign-in is needed");
}

#[tokio::test]
async fn another_secret_is_tried_and_saved_without_a_browser() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    read_whole(&daemon.core, &account).await;

    // One Google does not take changes nothing.
    let (_, end) = change(&mut daemon, &account, CLIENT_ID, NEW_SECRET).await;
    assert_eq!(end.unwrap_err().code, "client_secret_replaced_or_gone");
    assert!(
        stored_sign_ins(world.keyring()).await[&account]
            .1
            .contains(SECRET)
    );

    let replaced = google.script(|script| {
        script
            .secrets
            .insert(CLIENT_ID.to_owned(), NEW_SECRET.to_owned())
    });
    assert_eq!(replaced.as_deref(), Some(SECRET));
    daemon.stop().await;
    let mut daemon = google.core(&world).await;
    let out = |status: &AccountStatus| status.state == AccountState::SignedOut;
    let shown = until(&daemon.core, &account, out).await;
    assert_eq!(shown.reason, Some(StatusReason::ClientRefused));
    assert_eq!(
        shown.client_problem.as_deref(),
        Some("client_secret_replaced_or_gone")
    );

    let new = draft(&daemon.core, CLIENT_ID, NEW_SECRET).await;
    save(&mut daemon, &account, &new).await;
    assert!(!is_kept(&daemon.core, &new).await, "it was used");
    read_whole(&daemon.core, &account).await;
    let shown = status(&daemon.core, &account).await;
    assert_eq!(shown.state, AccountState::SetupNotFinished);
    assert_eq!(
        world.browser.opened().len(),
        1,
        "the browser was not needed"
    );
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains(NEW_SECRET));
    assert!(stored[&account].1.contains("1//fake-1-1"));
}

#[tokio::test]
async fn a_right_secret_of_a_sign_in_that_ended_goes_on_in_the_browser() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    google.script(|script| {
        script.ended = script.sign_ins;
        script
            .secrets
            .insert(CLIENT_ID.to_owned(), NEW_SECRET.to_owned());
    });
    // A no in the browser after the secret was saved: the client is there for another try.
    let new = draft(&daemon.core, CLIENT_ID, NEW_SECRET).await;
    let no = BrowserBehaviour::Error("access_denied".to_owned(), String::new());
    world.browser.set(no);
    let (_, end) = change_to(&mut daemon, &account, &new).await;
    assert_eq!(end.unwrap_err().code, "declined");
    assert!(is_kept(&daemon.core, &new).await);

    world.browser.set(BrowserBehaviour::SignIn);
    let (steps, end) = change_to(&mut daemon, &account, &new).await;
    assert_eq!(end.unwrap(), account);
    assert!(!is_kept(&daemon.core, &new).await);
    let saved = SignInStep::Saved {
        account: account.clone(),
        goes_on: true,
    };
    let at = steps.iter().position(|step| *step == saved).unwrap();
    assert!(
        matches!(steps[at + 1], SignInStep::BrowserOpened { .. }),
        "{steps:?}"
    );
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains("1//fake-1-2"));

    // The new sign-in has not ended: it renews itself.
    daemon.stop().await;
    let refreshes = google.script(|script| script.refreshes);
    let daemon = google.core(&world).await;
    read_whole(&daemon.core, &account).await;
    assert!(google.script(|script| script.refreshes) > refreshes);
}

#[tokio::test]
async fn a_new_secret_given_while_offline_changes_nothing_and_can_be_given_again() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    read_whole(&daemon.core, &account).await;
    google.script(|script| {
        script.offline = true;
        script
            .secrets
            .insert(CLIENT_ID.to_owned(), NEW_SECRET.to_owned());
    });
    let new = draft(&daemon.core, CLIENT_ID, NEW_SECRET).await;
    let (steps, end) = change_to(&mut daemon, &account, &new).await;
    assert_eq!(end.unwrap_err().code, "offline", "{steps:?}");
    let saved = |step: &SignInStep| matches!(step, SignInStep::Saved { .. });
    assert!(!steps.iter().any(saved), "{steps:?}");
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains(SECRET));
    assert!(!stored[&account].1.contains(NEW_SECRET));
    let shown = status(&daemon.core, &account).await;
    assert_eq!(shown.state, AccountState::SetupNotFinished);

    google.script(|script| script.offline = false);
    save(&mut daemon, &account, &new).await;
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains(NEW_SECRET));
    assert_eq!(world.browser.opened().len(), 1);
}

/// The daemon ended between writing the new client into the account file and the password store's answer, or
/// the store saved a sign-in though it said that it failed: the file names two clients, and the item is of
/// the second.
#[tokio::test]
async fn a_client_change_cut_short_goes_on_with_the_client_the_password_store_has() {
    for (has_new, signed_out) in [(false, false), (false, true), (true, false), (true, true)] {
        let world = World::new(Some(KeyringState::Unlocked)).await;
        let google = FakeGoogle::start(&world).await;
        let mut daemon = google.core(&world).await;
        let account = add(&mut daemon).await;
        let (named, there) = if has_new {
            let (_, end) = change(&mut daemon, &account, OTHER_CLIENT_ID, SECRET).await;
            end.unwrap();
            (CLIENT_ID, OTHER_CLIENT_ID)
        } else {
            (OTHER_CLIENT_ID, CLIENT_ID)
        };
        daemon.stop().await;
        edit_account(&world, |record| {
            record["client_id"] = named.into();
            record["other_client_ids"] = serde_json::json!([there]);
            if signed_out {
                record["signed_out"] = serde_json::json!({
                    "reason": "ended",
                    "details": "Asya Drive error: sign_in_again\n",
                });
            }
        });

        let mut daemon = google.core(&world).await;
        if signed_out {
            let shown = status(&daemon.core, &account).await;
            assert_eq!(shown.state, AccountState::SignedOut);
            // Another account can take the client over all the same.
            google.script(|script| script.person = 2);
            let used = daemon.core.use_client_of(caller(1), account.clone());
            let used = used.await.unwrap().draft.unwrap();
            let second = add_with(&mut daemon, &used).await.unwrap();
            let details = daemon.core.account_details(second).await.unwrap();
            assert_eq!(details.client_id, there);

            google.script(|script| script.person = 1);
            let again = sign_in_again(&mut daemon, &account).await;
            assert_eq!(again.unwrap(), account);
            for page in world.browser.opened().iter().rev().take(2) {
                assert!(page.contains(there), "{page}");
            }
        }
        read_whole(&daemon.core, &account).await;
        let details = daemon.core.account_details(account.clone()).await.unwrap();
        assert_eq!(details.client_id, there);
        daemon.stop().await;
        let record = world.account_file_json()["accounts"][0].clone();
        assert_eq!(record["client_id"], there);
        assert!(record.get("other_client_ids").is_none(), "{record}");
        // It was known of the client that was not kept.
        assert!(record.get("project").is_none(), "{record}");
    }
}

/// An older daemon, or one that has Google switched off, meets the account of a newer one.
#[tokio::test]
async fn an_account_whose_provider_is_off_says_so_and_is_kept() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    daemon.stop().await;
    let before = stored_sign_ins(world.keyring()).await;
    let refreshes = google.script(|script| script.refreshes);

    let mut daemon = world.core().await;
    let not_offered = Some(TreeProblem::ProviderNotOffered);
    let shown = until(&daemon.core, &account, |status| {
        status.problem == not_offered
    })
    .await;
    assert_eq!(shown.state, AccountState::SetupNotFinished);
    let tree = daemon.core.folder_tree_status(account.clone());
    assert_eq!(tree.await.unwrap().problem, not_offered);
    let storage = daemon.core.account_storage(account.clone()).await.unwrap();
    assert_eq!(storage.last_error, Some(StorageError::ProviderNotOffered));
    // Said before the password store is touched: nobody unlocks a keyring for nothing.
    let begun = daemon
        .core
        .reauthenticate_account(caller(1), account.clone());
    let (steps, end) = daemon.events.sign_in(&begun.await.unwrap()).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, "provider_not_offered");
    assert_eq!(steps, [SignInStep::Failed(error)]);
    daemon.stop().await;
    assert_eq!(world.browser.opened().len(), 1);
    assert_eq!(google.script(|script| script.refreshes), refreshes);
    assert_eq!(stored_sign_ins(world.keyring()).await, before);

    let daemon = google.core(&world).await;
    read_whole(&daemon.core, &account).await;
    let shown = status(&daemon.core, &account).await;
    assert_eq!(shown.problem, None);
}

/// Signed out before Google was switched off: signing in would not help, and the account says that.
#[tokio::test]
async fn a_signed_out_account_whose_provider_is_off_says_so() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    daemon.stop().await;
    edit_account(&world, |record| {
        record["signed_out"] = serde_json::json!({
            "reason": "ended",
            "details": "Asya Drive error: sign_in_again\n",
        });
    });

    let daemon = world.core().await;
    let not_offered = Some(TreeProblem::ProviderNotOffered);
    let shown = until(&daemon.core, &account, |status| {
        status.problem == not_offered
    })
    .await;
    assert_eq!(shown.state, AccountState::SignedOut);
    assert_eq!(shown.reason, Some(StatusReason::Ended));
    daemon.stop().await;

    // Where Google is on, there is a sign-in to offer again.
    let daemon = google.core(&world).await;
    let shown = status(&daemon.core, &account).await;
    assert_eq!(
        (shown.state, shown.problem),
        (AccountState::SignedOut, None)
    );
}

/// Google's device codes are not for a whole Drive, so none is asked for.
#[tokio::test]
async fn there_is_no_device_code_at_google() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    let core = &daemon.core;
    let new = core.begin_device_sign_in(caller(1), GOOGLE.to_owned(), None);
    let again = core.reauthenticate_with_device_code(caller(1), account.clone(), None);
    let id = Some(asya_drive_onedrive::ClientId::builtin().to_string());
    let other = core.reauthenticate_with_device_code(caller(1), account, id);
    for refused in [new.await, again.await, other.await] {
        assert!(
            matches!(&refused, Err(DaemonError::InvalidArgument(said)) if said.contains("no device codes")),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn another_client_needs_a_sign_in_and_the_old_one_stays_until_then() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;

    // Somebody else signs in: refused, and nothing of theirs is kept.
    google.script(|script| script.person = 2);
    let (_, end) = change(&mut daemon, &account, OTHER_CLIENT_ID, SECRET).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, "different_account");
    assert_eq!(error.other_email.as_deref(), Some("person2@example.com"));
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains("1//fake-1-1"));
    assert!(stored[&account].1.contains(CLIENT_ID));

    google.script(|script| script.person = 1);
    let (_, end) = change(&mut daemon, &account, OTHER_CLIENT_ID, SECRET).await;
    assert_eq!(end.unwrap(), account);
    let details = daemon.core.account_details(account.clone()).await.unwrap();
    assert_eq!(details.client_id, OTHER_CLIENT_ID);
    assert!(!details.builtin_client_id);
    let stored = stored_sign_ins(world.keyring()).await;
    assert!(stored[&account].1.contains(OTHER_CLIENT_ID));
    read_whole(&daemon.core, &account).await;
}

#[tokio::test]
async fn signing_in_again_takes_the_client_from_the_password_store() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let account = add(&mut daemon).await;
    let again = sign_in_again(&mut daemon, &account).await;
    assert_eq!(again.unwrap(), account);
    assert!(world.browser.opened()[1].contains("login_hint=person1"));

    // With the item gone the client has to be given again.
    let key = asya_drive_secrets::AccountKey::new(account.as_str()).unwrap();
    let store = world.store().await;
    store.delete(&key, std::future::pending()).await.unwrap();
    let again = sign_in_again(&mut daemon, &account).await;
    assert_eq!(again.unwrap_err().code, "client_missing");
    assert_eq!(
        world.browser.opened().len(),
        2,
        "no page was opened in vain"
    );
    let (_, end) = change(&mut daemon, &account, CLIENT_ID, SECRET).await;
    assert_eq!(end.unwrap(), account);
    read_whole(&daemon.core, &account).await;
}

#[tokio::test]
async fn an_address_from_another_device_goes_on_with_the_sign_in() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world.browser.set(BrowserBehaviour::Hang);
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let draft = draft(&daemon.core, CLIENT_ID, SECRET).await;
    let begun = daemon
        .core
        .begin_sign_in_with_client(caller(1), GOOGLE.to_owned(), draft);
    let begun = begun.await.unwrap();
    daemon
        .events
        .wait_for(|event| match event {
            Event::SignInProgress {
                step: SignInStep::BrowserOpened { .. },
                ..
            } => Some(()),
            _ => None,
        })
        .await;
    let page = daemon
        .core
        .sign_in_address(caller(1), begun.clone())
        .await
        .unwrap();
    let asked = url::Url::parse(&page).unwrap();
    let of = |name: &str| {
        let mut pairs = asked.query_pairs();
        pairs.find(|(key, _)| key == name).unwrap().1.into_owned()
    };
    let address = format!(
        "{}/?state={}&code=fake-code",
        of("redirect_uri"),
        of("state")
    );

    let core = &daemon.core;
    let submit = |who: u32, text: &str| {
        core.submit_sign_in_address(caller(who), begun.clone(), text.to_owned())
    };
    let others = submit(2, &address).await;
    assert!(
        matches!(others, Err(DaemonError::UnknownSignIn(_))),
        "{others:?}"
    );
    assert_eq!(
        submit(1, "fake-code").await.unwrap(),
        PastedAddress::NotTheAddress
    );
    assert_eq!(submit(1, &address).await.unwrap(), PastedAddress::Taken);
    daemon.events.sign_in(&begun).await.1.unwrap();
}

#[tokio::test]
async fn a_client_is_checked_and_kept_for_its_caller_alone() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let daemon = google.core(&world).await;
    let core = &daemon.core;
    let web = file_with(&client_file("web", CLIENT_ID, SECRET));
    let said = core.read_client_file(caller(1), web).await.unwrap();
    let not_desktop = ClientDraft {
        problem: Some(ClientFileProblem::NotDesktop),
        ..ClientDraft::default()
    };
    assert_eq!(said, not_desktop);

    let checked = core.check_client(caller(1), CLIENT_ID.to_owned(), file_with(SECRET));
    let checked = checked.await.unwrap();
    assert_eq!((checked.id_problem, checked.secret_problem), (None, None));
    let kept = checked.draft.unwrap();
    let page =
        |who: u32| core.google_page(caller(who), None, Some(kept.clone()), GooglePage::Clients);
    page(1).await.unwrap();
    let others = page(2).await;
    assert!(
        matches!(others, Err(DaemonError::UnknownClient(_))),
        "{others:?}"
    );
    let begun = core.begin_sign_in_with_client(caller(2), GOOGLE.to_owned(), kept.clone());
    let others = begun.await;
    assert!(
        matches!(others, Err(DaemonError::UnknownClient(_))),
        "{others:?}"
    );

    core.drop_client(caller(2), kept.clone()).await.unwrap();
    page(1).await.unwrap();
    core.connection_closed(&caller(1));
    let gone = page(1).await;
    assert!(
        matches!(gone, Err(DaemonError::UnknownClient(_))),
        "{gone:?}"
    );
    // Gone already is no error.
    core.drop_client(caller(1), kept.clone()).await.unwrap();
}

#[tokio::test]
async fn a_no_on_googles_page_ends_the_sign_in() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let no = BrowserBehaviour::Error("access_denied".to_owned(), String::new());
    world.browser.set(no);
    // The client stays for another try, and goes once it has worked.
    let client = draft(&daemon.core, CLIENT_ID, SECRET).await;
    let end = add_with(&mut daemon, &client).await;
    assert_eq!(end.unwrap_err().code, "declined");
    assert!(is_kept(&daemon.core, &client).await);

    world.browser.set(BrowserBehaviour::SignIn);
    let account = add_with(&mut daemon, &client).await.unwrap();
    assert!(!is_kept(&daemon.core, &client).await);
    read_whole(&daemon.core, &account).await;
}
