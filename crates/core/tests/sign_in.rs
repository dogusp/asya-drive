//! Signing in (DESIGN §7.3, §7.8) through the core, against a real GNOME Keyring on a private
//! bus, a fake Microsoft and a fake browser (`common`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use asya_drive_ipc::{
    Backend as _, DaemonError, Event,
    types::{AccountKind, AccountState, AccountSummary, SignInStep, StorageLevel, codes},
};
#[cfg(target_os = "linux")]
use asya_drive_test_bus::keyring::{FakePrompter, PromptAnswer};
use common::{
    Account, BrowserBehaviour, CodeAnswer, DEVICE_MESSAGE, KeyringState, OWN_CLIENT_ID, USER_CODE,
    World, caller, eventually, stored_sign_ins,
};

const ONEDRIVE: &str = "onedrive";

async fn sign_in(world: &World, daemon: &mut common::Daemon) -> String {
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let _ = world;
    end.unwrap()
}

#[tokio::test]
async fn a_new_account_is_stored_in_the_keyring_then_in_the_file_then_checked() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        Vec::<AccountSummary>::new()
    );

    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (steps, end) = daemon.events.sign_in(&id).await;
    let account = end.unwrap();
    assert_eq!(
        steps,
        [
            SignInStep::CheckingStore,
            SignInStep::BrowserOpened {
                host: "127.0.0.1".to_owned()
            },
            SignInStep::Succeeded {
                account: account.clone()
            },
        ]
    );
    // Progress goes only to the caller that started it.
    assert!(
        daemon
            .events
            .progress_recipients()
            .iter()
            .all(|to| *to == caller(1))
    );

    let accounts = daemon.core.list_accounts().await.unwrap();
    assert_eq!(accounts.len(), 1);
    let summary = &accounts[0];
    assert_eq!(summary.id, account);
    assert_eq!(summary.name, "OneDrive");
    assert_eq!(summary.kind, AccountKind::Personal);
    assert_eq!(summary.email, "person@example.com");
    assert_eq!(summary.state, AccountState::SetupNotFinished);
    assert!(!summary.setup_finished);

    // The refresh token is in the keyring, under the label DESIGN names, and nowhere on disk.
    let stored = stored_sign_ins(&world).await;
    assert_eq!(
        stored.get(&account),
        Some(&(
            "Asya Drive: OneDrive sign-in for person@example.com".to_owned(),
            "fake-refresh-token-1".to_owned()
        ))
    );
    assert!(!common::appears_under(
        world.state.path(),
        "fake-refresh-token"
    ));
    assert!(!common::appears_under(
        world.state.path(),
        "fake-access-token"
    ));
    let file = world.account_file_json();
    assert_eq!(file["accounts"][0]["id"], account.as_str());
    assert!(file["accounts"][0].get("pending").is_none());

    // The storage is read right after the sign-in.
    let core = daemon.core.clone();
    let checked = account.clone();
    eventually(|| {
        let core = core.clone();
        let account = checked.clone();
        async move {
            core.account_storage(account)
                .await
                .unwrap()
                .updated_at
                .is_some()
        }
    })
    .await;
    let storage = daemon.core.account_storage(account.clone()).await.unwrap();
    assert_eq!(storage.used, Some(110_514_176));
    assert_eq!(storage.total, Some(5_368_709_120));
    assert_eq!(storage.level, StorageLevel::Normal);
    assert_eq!(storage.last_error, None);
    let details = daemon.core.account_details(account.clone()).await.unwrap();
    assert!(details.builtin_client_id);

    // The window learnt of the new account.
    assert!(daemon.events.seen().contains(&Event::AccountsChanged));
    daemon.stop().await;
}

#[tokio::test]
async fn a_work_account_is_named_after_its_organisation() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Work);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon).await;
    let accounts = daemon.core.list_accounts().await.unwrap();
    assert_eq!(accounts[0].id, account);
    assert_eq!(accounts[0].name, "Contoso Test");
    assert_eq!(accounts[0].kind, AccountKind::Work);
    assert_eq!(accounts[0].email, "user@contoso.example");
    daemon.stop().await;
}

#[tokio::test]
async fn the_same_account_twice_is_already_added_and_its_tokens_are_dropped() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    let first = sign_in(&world, &mut daemon).await;

    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::ALREADY_ADDED);
    assert_eq!(error.account_id.as_deref(), Some(first.as_str()));
    assert!(
        error
            .details
            .starts_with("Asya Drive error: already_added\n")
    );

    assert_eq!(daemon.core.list_accounts().await.unwrap().len(), 1);
    let stored = stored_sign_ins(&world).await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[&first].1, "fake-refresh-token-1");
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_locked_keyring_is_unlocked_before_the_browser_opens() {
    let world = World::new(Some(KeyringState::Locked)).await;
    let prompter = FakePrompter::serve(world.bus(), [], PromptAnswer::keyring_password())
        .await
        .unwrap();
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (steps, end) = daemon.events.sign_in(&id).await;
    end.unwrap();
    assert_eq!(steps[0], SignInStep::CheckingStore);
    assert_eq!(steps[1], SignInStep::WaitingForKeyring);
    assert!(matches!(steps[2], SignInStep::BrowserOpened { .. }));
    assert!(prompter.log().opened >= 1);
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_keyring_left_locked_ends_the_sign_in_before_any_browser() {
    let world = World::new(Some(KeyringState::Locked)).await;
    let _prompter = FakePrompter::serve(world.bus(), [], PromptAnswer::Dismiss)
        .await
        .unwrap();
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (steps, end) = daemon.events.sign_in(&id).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::KEYRING_STILL_LOCKED);
    assert!(steps.contains(&SignInStep::WaitingForKeyring));
    assert_eq!(world.browser.opened(), Vec::<String>::new());
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        Vec::<AccountSummary>::new()
    );
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn with_no_keyring_one_is_created_first() {
    let world = World::new(Some(KeyringState::Empty)).await;
    let _prompter = FakePrompter::serve(world.bus(), [], PromptAnswer::keyring_password())
        .await
        .unwrap();
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (steps, end) = daemon.events.sign_in(&id).await;
    let account = end.unwrap();
    assert!(steps.contains(&SignInStep::CreatingKeyring), "{steps:?}");
    assert!(stored_sign_ins(&world).await.contains_key(&account));
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_keyring_creation_turned_down_is_no_keyring_open() {
    let world = World::new(Some(KeyringState::Empty)).await;
    let _prompter = FakePrompter::serve(world.bus(), [], PromptAnswer::Dismiss)
        .await
        .unwrap();
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    assert_eq!(end.unwrap_err().code, codes::NO_KEYRING_OPEN);
    assert_eq!(world.browser.opened(), Vec::<String>::new());
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn without_a_secret_service_nothing_is_signed_in() {
    let world = World::new(None).await;
    let mut daemon = world.core().await;
    let state = daemon.core.check_secret_store().await;
    assert_eq!(
        state.state,
        asya_drive_ipc::types::SecretStoreAvailability::Missing
    );
    assert_eq!(
        state.reason,
        Some(asya_drive_ipc::types::StatusReason::NotRunning)
    );
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::NO_SECRET_STORE);
    assert_eq!(
        error.reason,
        Some(asya_drive_ipc::types::StatusReason::NotRunning)
    );
    assert!(
        error
            .details
            .starts_with("Asya Drive error: no_secret_store\n")
    );
    assert_eq!(world.browser.opened(), Vec::<String>::new());
    daemon.stop().await;
}

#[tokio::test]
async fn when_no_browser_opens_the_address_can_be_copied_and_used() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world.browser.set(BrowserBehaviour::Fail);
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    daemon
        .events
        .wait_for(|event| {
            matches!(event, Event::SignInProgress { id: seen, step: SignInStep::BrowserFailed, .. } if *seen == id)
                .then_some(())
        })
        .await;
    // Only the caller that started it may read its address.
    assert!(matches!(
        daemon.core.sign_in_address(caller(2), id.clone()).await,
        Err(DaemonError::UnknownSignIn(_))
    ));
    let address = daemon
        .core
        .sign_in_address(caller(1), id.clone())
        .await
        .unwrap();
    assert_eq!(world.browser.opened(), std::slice::from_ref(&address));
    let reply = common::redirect(&address, &[("code", "fake-code")]).await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let (_, end) = daemon.events.sign_in(&id).await;
    end.unwrap();
    daemon.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_desktop_browser_opens_only_microsofts_sign_in_page() {
    // The production browser, on the private bus without a portal: it refuses an address that
    // is not Microsoft's sign-in page before asking anything, so the fake server's address
    // ends as "browser_failed" and stays available to copy.
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let env = asya_drive_core::Environment {
        store: world.store().await,
        browser: std::sync::Arc::new(asya_drive_core::DesktopBrowser::new(
            asya_drive_desktop::Browser::new(world.bus().connect().await.unwrap()),
        )),
        microsoft: std::sync::Arc::new(world.microsoft.clone()),
        state_folder: world.state_folder(),
        timing: world.timing,
        machine: world.machine(),
    };
    let (core, mut events) = asya_drive_core::Core::new(env);
    core.start().await.unwrap();
    let id = core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + common::WAIT;
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::SignInProgress { step, .. } = event {
            assert!(
                !matches!(step, SignInStep::BrowserOpened { .. }),
                "opened {step:?}"
            );
            if step == SignInStep::BrowserFailed {
                break;
            }
        }
    }
    core.cancel_sign_in(caller(1), id).await.unwrap();
    core.shutdown().await;
}

#[tokio::test]
async fn cancelling_ends_the_sign_in_and_stores_nothing() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world.browser.set(BrowserBehaviour::Hang);
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    daemon
        .events
        .wait_for(|event| {
            matches!(event, Event::SignInProgress { id: seen, step: SignInStep::BrowserOpened { .. }, .. } if *seen == id)
                .then_some(())
        })
        .await;
    // Another caller cannot cancel it.
    assert!(matches!(
        daemon.core.cancel_sign_in(caller(2), id.clone()).await,
        Err(DaemonError::UnknownSignIn(_))
    ));
    daemon
        .core
        .cancel_sign_in(caller(1), id.clone())
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::ABORTED);
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        Vec::<AccountSummary>::new()
    );
    assert!(stored_sign_ins(&world).await.is_empty());
    // The id is gone with it.
    assert!(matches!(
        daemon.core.cancel_sign_in(caller(1), id).await,
        Err(DaemonError::UnknownSignIn(_))
    ));
    daemon.stop().await;
}

#[tokio::test]
async fn a_caller_leaving_the_bus_cancels_its_sign_ins() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world.browser.set(BrowserBehaviour::Hang);
    let mut daemon = world.core().await;
    let id = daemon
        .core
        .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
        .await
        .unwrap();
    daemon
        .events
        .wait_for(|event| {
            matches!(event, Event::SignInProgress { id: seen, step: SignInStep::BrowserOpened { .. }, .. } if *seen == id)
                .then_some(())
        })
        .await;
    daemon.core.connection_closed(&caller(2));
    daemon.core.connection_closed(&caller(1));
    let (_, end) = daemon.events.sign_in(&id).await;
    assert_eq!(end.unwrap_err().code, codes::ABORTED);
    daemon.stop().await;
}

#[tokio::test]
async fn microsofts_answers_become_the_design_codes() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    for (error, description, code) in [
        (
            "access_denied",
            "AADSTS65004: User declined to consent to access the app.",
            codes::CANCELLED_BY_USER,
        ),
        (
            "access_denied",
            "AADSTS53003: Access has been blocked by Conditional Access policies.",
            codes::BLOCKED_BY_POLICY,
        ),
    ] {
        world.browser.set(BrowserBehaviour::Error(
            error.to_owned(),
            description.to_owned(),
        ));
        let id = daemon
            .core
            .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
            .await
            .unwrap();
        let (_, end) = daemon.events.sign_in(&id).await;
        let failed = end.unwrap_err();
        assert_eq!(failed.code, code, "{description}");
        assert!(
            failed
                .details
                .starts_with(&format!("Asya Drive error: {code}\n"))
        );
    }
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        Vec::<AccountSummary>::new()
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_users_own_client_id_is_used_and_kept() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    assert!(matches!(
        daemon
            .core
            .begin_sign_in(
                caller(1),
                ONEDRIVE.to_owned(),
                Some("not a guid".to_owned())
            )
            .await,
        Err(DaemonError::InvalidArgument(_))
    ));
    assert!(matches!(
        daemon
            .core
            .begin_sign_in(caller(1), "dropbox".to_owned(), None)
            .await,
        Err(DaemonError::InvalidArgument(_))
    ));
    let id = daemon
        .core
        .begin_sign_in(
            caller(1),
            ONEDRIVE.to_owned(),
            Some(OWN_CLIENT_ID.to_owned()),
        )
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let account = end.unwrap();
    let address = &world.browser.opened()[0];
    assert!(
        address.contains(&format!("client_id={OWN_CLIENT_ID}")),
        "{address}"
    );
    let requests = world
        .microsoft
        .script(|script| script.token_requests.clone());
    assert!(requests.iter().all(|(_, client)| client == OWN_CLIENT_ID));
    let details = daemon.core.account_details(account).await.unwrap();
    assert_eq!(details.client_id, OWN_CLIENT_ID);
    assert!(!details.builtin_client_id);
    daemon.stop().await;
}

#[tokio::test]
async fn only_four_sign_ins_run_at_once() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    world.browser.set(BrowserBehaviour::Hang);
    let daemon = world.core().await;
    let mut ids = Vec::new();
    for _ in 0..asya_drive_core::MAX_SIGN_INS {
        ids.push(
            daemon
                .core
                .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
                .await
                .unwrap(),
        );
    }
    assert!(matches!(
        daemon
            .core
            .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
            .await,
        Err(DaemonError::TooManySignIns(_))
    ));
    daemon.stop().await;
}

#[tokio::test]
async fn unknown_accounts_are_refused_everywhere() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let daemon = world.core().await;
    let nobody = "0123456789abcdef0123456789abcdef".to_owned();
    let unknown = |result: Result<(), DaemonError>| {
        assert!(
            matches!(result, Err(DaemonError::UnknownAccount(_))),
            "{result:?}"
        );
    };
    unknown(daemon.core.account_status(nobody.clone()).await.map(drop));
    unknown(daemon.core.account_storage(nobody.clone()).await.map(drop));
    unknown(daemon.core.account_details(nobody.clone()).await.map(drop));
    unknown(daemon.core.check_now(nobody.clone()).await);
    unknown(
        daemon
            .core
            .reauthenticate_account(caller(1), nobody.clone())
            .await
            .map(drop),
    );
    unknown(
        daemon
            .core
            .set_client_id(caller(1), nobody.clone(), None)
            .await
            .map(drop),
    );
    unknown(
        daemon
            .core
            .rename_account(nobody.clone(), "Name".to_owned())
            .await
            .map(drop),
    );
    unknown(
        daemon
            .core
            .sign_out(
                caller(1),
                nobody.clone(),
                asya_drive_ipc::types::WhenStoreUnreachable::Refuse,
            )
            .await
            .map(drop),
    );
    unknown(
        daemon
            .core
            .report_view(
                caller(1),
                Some(nobody),
                asya_drive_ipc::types::Page::Account,
                true,
            )
            .await,
    );
    daemon.stop().await;
}

/// What a failed sign-in shows has nothing of its secrets, should Microsoft's message repeat
/// them: the PKCE verifier (by its length), the `state` (known), and the tokens (known). Nor has
/// it characters that hide or turn text.
#[tokio::test]
async fn a_failed_sign_in_shows_none_of_its_secrets() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    let mut attempts = Vec::new();
    for turn in 0..3 {
        match turn {
            0 => world.microsoft.script(|script| script.echo_secrets = true),
            1 => world.microsoft.script(|script| {
                script.echo_secrets = false;
                script.echo_secrets_of_graph = true;
            }),
            _ => world.browser.set(BrowserBehaviour::Hang),
        }
        let opened = world.browser.opened().len();
        let id = daemon
            .core
            .begin_sign_in(caller(1), ONEDRIVE.to_owned(), None)
            .await
            .unwrap();
        if turn == 2 {
            eventually(|| {
                let opens = world.browser.opened().len() > opened;
                async move { opens }
            })
            .await;
            let address = world.browser.opened().pop().unwrap();
            let url = url::Url::parse(&address).unwrap();
            let (_, state) = url.query_pairs().find(|(name, _)| name == "state").unwrap();
            // Inside a longer run: only who knows it takes out no more than it.
            let message = format!("AADSTS1: \u{202e}state-{state}-ends");
            common::redirect(
                &address,
                &[("error", "server_error"), ("error_description", &message)],
            )
            .await;
        }
        let (_, end) = daemon.events.sign_in(&id).await;
        attempts.push(end.unwrap_err().details);
    }
    assert!(
        attempts[0].contains("AADSTS70008: refused [removed] here"),
        "{}",
        attempts[0]
    );
    assert!(
        attempts[1].contains("The token [removed] is not wanted here"),
        "{}",
        attempts[1]
    );
    assert!(
        attempts[2].contains("AADSTS1: state-[removed]-ends"),
        "{}",
        attempts[2]
    );
    assert_eq!(daemon.core.list_accounts().await.unwrap(), Vec::new());
    daemon.stop().await;
}

/// Begins adding an account with a device code, as the command line does.
async fn with_a_code(daemon: &common::Daemon, client_id: Option<&str>) -> String {
    let client_id = client_id.map(str::to_owned);
    daemon
        .core
        .begin_device_sign_in(caller(1), ONEDRIVE.to_owned(), client_id)
        .await
        .unwrap()
}

/// The step that tells the code, with the time left checked.
fn code_told(steps: &[SignInStep]) -> &SignInStep {
    let told = steps
        .iter()
        .find(|step| matches!(step, SignInStep::DeviceCode { .. }))
        .unwrap();
    let SignInStep::DeviceCode {
        address,
        code,
        expires_at,
    } = told
    else {
        unreachable!()
    };
    assert_eq!(address, "https://microsoft.com/devicelogin");
    assert_eq!(code, USER_CODE);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let left = expires_at - i64::try_from(now.as_secs()).unwrap();
    assert!((1..=900).contains(&left), "{left}");
    told
}

#[tokio::test]
async fn a_device_code_adds_an_account_without_any_browser() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Pending);
    let id = with_a_code(&daemon, Some(OWN_CLIENT_ID)).await;
    daemon
        .events
        .wait_for(|event| {
            matches!(
                event,
                Event::SignInProgress {
                    step: SignInStep::DeviceCode { .. },
                    ..
                }
            )
            .then_some(())
        })
        .await;
    // It waits until the code was used; there is no page to copy the address of.
    let page = daemon.core.sign_in_address(caller(1), id.clone()).await;
    assert!(matches!(page, Err(DaemonError::Busy(_))), "{page:?}");
    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Used);
    let (steps, end) = daemon.events.sign_in(&id).await;
    let account = end.unwrap();
    assert_eq!(
        steps,
        [
            SignInStep::CheckingStore,
            code_told(&steps).clone(),
            SignInStep::Succeeded {
                account: account.clone()
            },
        ]
    );
    assert!(!format!("{steps:?}").contains(DEVICE_MESSAGE));
    // The code is told to the one that asked for it and to nobody else, and nothing opened.
    let told = daemon.events.progress_recipients();
    assert!(told.iter().all(|to| *to == caller(1)));
    assert_eq!(world.browser.opened(), [] as [String; 0]);

    let given = world.microsoft.script(|script| script.codes_given.clone());
    assert_eq!(given, [OWN_CLIENT_ID]);
    let details = daemon.core.account_details(account.clone()).await.unwrap();
    assert_eq!(details.client_id, OWN_CLIENT_ID);
    let stored = stored_sign_ins(&world).await;
    assert_eq!(stored[&account].1, "fake-refresh-token-1");
    daemon.stop().await;
}

#[tokio::test]
async fn a_device_code_that_leads_nowhere_says_why_and_stores_nothing() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    for (answer, code) in [
        (CodeAnswer::Declined, codes::CANCELLED_BY_USER),
        (CodeAnswer::Expired, codes::TIMED_OUT),
        (CodeAnswer::Blocked, codes::BLOCKED_BY_POLICY),
    ] {
        world.microsoft.script(|script| script.code = answer);
        let id = with_a_code(&daemon, None).await;
        let (steps, end) = daemon.events.sign_in(&id).await;
        code_told(&steps);
        let error = end.unwrap_err();
        assert_eq!(error.code, code, "{answer:?}");
        assert!(!error.details.contains("fake-device-code"), "{error:?}");
        assert!(!error.details.contains(DEVICE_MESSAGE), "{error:?}");
    }
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        [] as [asya_drive_ipc::types::AccountSummary; 0]
    );
    assert!(stored_sign_ins(&world).await.is_empty());
    daemon.stop().await;
}

/// The command line that is stopped, or whose user presses Ctrl+C, leaves nothing that waits for the code.
#[tokio::test]
async fn a_device_code_is_given_up_with_its_caller() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Pending);
    for leaves in [false, true] {
        let id = with_a_code(&daemon, None).await;
        daemon
            .events
            .wait_for(|event| {
                matches!(event, Event::SignInProgress { id: seen, step: SignInStep::DeviceCode { .. }, .. } if *seen == id)
                    .then_some(())
            })
            .await;
        let other = daemon.core.cancel_sign_in(caller(2), id.clone()).await;
        assert!(matches!(other, Err(DaemonError::UnknownSignIn(_))));
        if leaves {
            daemon.core.caller_left(&caller(1));
        } else {
            let cancelled = daemon.core.cancel_sign_in(caller(1), id.clone()).await;
            cancelled.unwrap();
        }
        let (_, end) = daemon.events.sign_in(&id).await;
        assert_eq!(end.unwrap_err().code, codes::ABORTED);
    }
    // Used after that, the code gives the tokens to nobody: no request asks for them.
    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Used);
    let asked = |world: &World| world.microsoft.script(|script| script.token_requests.len());
    let settled = std::time::Duration::from_millis(50);
    tokio::time::sleep(settled).await;
    let before = asked(&world);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(asked(&world), before);
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        [] as [asya_drive_ipc::types::AccountSummary; 0]
    );
    daemon.stop().await;
}

/// Stopped while a code waits, the daemon ends at once, and nobody is signed in when the code is used later.
#[tokio::test]
async fn a_device_code_is_given_up_with_the_daemon() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Pending);
    with_a_code(&daemon, None).await;
    let shown = |event: &Event| {
        let is_code = matches!(
            event,
            Event::SignInProgress {
                step: SignInStep::DeviceCode { .. },
                ..
            }
        );
        is_code.then_some(())
    };
    daemon.events.wait_for(shown).await;
    let stopped = tokio::time::timeout(common::WAIT, daemon.stop()).await;
    assert!(stopped.is_ok(), "the daemon waits for the code");

    world
        .microsoft
        .script(|script| script.code = CodeAnswer::Used);
    let asked = |world: &World| world.microsoft.script(|script| script.token_requests.len());
    let before = asked(&world);
    // Longer than the time between two questions.
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(asked(&world), before);
    assert!(stored_sign_ins(&world).await.is_empty());
    let daemon = world.core().await;
    assert_eq!(
        daemon.core.list_accounts().await.unwrap(),
        [] as [asya_drive_ipc::types::AccountSummary; 0]
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_device_code_of_an_account_that_is_there_adds_nothing() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    let first = sign_in(&world, &mut daemon).await;
    let id = with_a_code(&daemon, None).await;
    let (steps, end) = daemon.events.sign_in(&id).await;
    code_told(&steps);
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::ALREADY_ADDED);
    assert_eq!(error.account_id.as_deref(), Some(first.as_str()));
    assert_eq!(daemon.core.list_accounts().await.unwrap().len(), 1);
    // The account keeps the sign-in it has: nothing of the new one is stored.
    let stored = stored_sign_ins(&world).await;
    assert_eq!(stored.keys().collect::<Vec<_>>(), [&first]);
    daemon.stop().await;
}

#[tokio::test]
async fn a_device_code_signs_in_again_only_as_the_same_account() {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon).await;
    let stored = stored_sign_ins(&world).await;

    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Work);
    let begun = daemon
        .core
        .reauthenticate_with_device_code(caller(1), account.clone(), None);
    let id = begun.await.unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    let error = end.unwrap_err();
    assert_eq!(error.code, codes::DIFFERENT_ACCOUNT);
    assert_eq!(error.other_email.as_deref(), Some("user@contoso.example"));
    assert_eq!(stored_sign_ins(&world).await, stored);

    // As the same one it goes on, with another client when one was given.
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Personal);
    let other = Some(OWN_CLIENT_ID.to_owned());
    for (client, used) in [(None, false), (other, true), (None, true)] {
        let begun = daemon
            .core
            .reauthenticate_with_device_code(caller(1), account.clone(), client);
        let id = begun.await.unwrap();
        let (_, end) = daemon.events.sign_in(&id).await;
        assert_eq!(end.unwrap(), account);
        let details = daemon.core.account_details(account.clone()).await.unwrap();
        assert_eq!(details.client_id == OWN_CLIENT_ID, used);
    }
    let core = &daemon.core;
    let unknown = core.reauthenticate_with_device_code(caller(1), "f".repeat(32), None);
    assert!(matches!(unknown.await, Err(DaemonError::UnknownAccount(_))));
    let malformed =
        core.begin_device_sign_in(caller(1), ONEDRIVE.to_owned(), Some("not one".to_owned()));
    assert!(matches!(
        malformed.await,
        Err(DaemonError::InvalidArgument(_))
    ));
    daemon.stop().await;
}
