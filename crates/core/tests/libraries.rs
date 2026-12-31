//! `SharePoint` libraries below an account (ARCHITECTURE §5, "SharePoint libraries"): found with and without the
//! permission to look for sites, added once, kept over a restart, lost and found again, and ended alone or with their
//! account. Against a fake Microsoft (`common`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use asya_drive_core::sites::{
    Access, AddedLibrary, AddressLeadsTo, OutOfReach, Permission, SitesError, StartsWith, Writing,
};
use asya_drive_ipc::{
    Backend, DaemonError,
    types::{self, AccountState, SignOutResult, SignOutStep, TreeProblem, WhenStoreUnreachable},
};
use common::{
    Account, Daemon, DeltaReply, ItemReply, KeyringState, QuotaAnswer, RefreshAnswer, Unwritable,
    World, caller, deleted, eventually, file, folder, private_folder, root,
};
use serde_json::{Value, json};

const SITE: &str = "contoso.sharepoint.com,11111111-aaaa-4aaa-8aaa-000000000001,22222222-bbbb-4bbb-8bbb-000000000001";
const PLANS: &str = "b!LiBrArY0000000000000000000000000000000000000000000000000000000001";
const DRAWINGS: &str = "b!LiBrArY0000000000000000000000000000000000000000000000000000000002";
const ADDRESS: &str = "https://contoso.sharepoint.com/sites/plans/Shared%20Documents";

fn a_library(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "driveType": "documentLibrary", "webUrl": ADDRESS })
}

/// A site with two libraries, which the user follows.
fn publish(world: &World) {
    let site = json!({
        "id": SITE, "displayName": "Plans & Drawings", "webUrl": "https://contoso.sharepoint.com/sites/plans",
    });
    let all = [a_library(PLANS, "Documents"), a_library(DRAWINGS, "Old")];
    world.microsoft.script(|script| {
        let mut is = |path: String, body| script.answers.insert(path, (200, body));
        is(
            "me/followedSites".to_owned(),
            json!({ "value": [site.clone()] }),
        );
        is("sites".to_owned(), json!({ "value": [site.clone()] }));
        is(
            "sites/contoso.sharepoint.com:/sites/plans".to_owned(),
            site.clone(),
        );
        is(
            format!("sites/{SITE}/drives"),
            json!({ "value": all.clone() }),
        );
        for (id, library) in [PLANS, DRAWINGS].into_iter().zip(all) {
            is(format!("drives/{id}"), library);
        }
    });
}

/// Signs `account` in as a new account.
async fn sign_in(world: &World, daemon: &mut Daemon, account: Account) -> String {
    world.microsoft.script(|script| script.sign_in_as = account);
    let id = daemon
        .core
        .begin_sign_in(caller(1), "onedrive".to_owned(), None)
        .await
        .unwrap();
    let (_, end) = daemon.events.sign_in(&id).await;
    end.unwrap()
}

async fn world() -> World {
    let world = World::new(Some(KeyringState::Unlocked)).await;
    publish(&world);
    world
}

/// Adds the library with the drive `drive`.
async fn add(daemon: &Daemon, account: &str, drive: &str) -> String {
    let me = caller(1);
    let added = daemon.core.add_library(&me, account, drive, None);
    match added.await.unwrap() {
        AddedLibrary::New(id) => id,
        other => panic!("not added: {other:?}"),
    }
}

/// How often the changes of the library `drive` were asked for.
fn reads(world: &World, drive: &str) -> usize {
    world.microsoft.script(|script| {
        let of_library = script.delta_requests.iter();
        of_library.filter(|(asked, _)| asked == drive).count()
    })
}

/// Waits until they are asked for once more, having the user ask for it.
async fn until_read_again(world: &World, daemon: &Daemon, library: &str, drive: &str) {
    let before = reads(world, drive);
    eventually(|| async {
        daemon.core.check_now(library.to_owned()).await.unwrap();
        reads(world, drive) > before
    })
    .await;
}

async fn until_state(daemon: &Daemon, account: &str, state: AccountState) {
    eventually(|| async {
        let status = daemon.core.account_status(account.to_owned()).await;
        status.unwrap().state == state
    })
    .await;
}

/// How the sign-out of `account` ended.
async fn sign_out(daemon: &mut Daemon, account: &str, when: WhenStoreUnreachable) -> SignOutResult {
    let begun = daemon.core.sign_out(caller(1), account.to_owned(), when);
    let steps = daemon.events.sign_out(&begun.await.unwrap()).await;
    match steps.last() {
        Some(SignOutStep::Finished { result, .. }) => *result,
        other => panic!("no end: {other:?}"),
    }
}

/// Waits until the library shows `problem` with its drive.
async fn until_problem(daemon: &Daemon, library: &str, problem: Option<TreeProblem>) {
    eventually(|| async {
        let status = daemon.core.folder_tree_status(library.to_owned()).await;
        status.unwrap().problem == problem
    })
    .await;
}

#[tokio::test]
async fn a_library_is_found_added_once_and_kept() {
    let world = world().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (core, me) = (&daemon.core, caller(1));
    let access = core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::Granted);
    for words in ["", "plans"] {
        let found = core.find_sites(&me, &account, words, None).await.unwrap();
        assert_eq!(found.sites.len(), 1);
        assert_eq!(found.sites[0].id, SITE);
        assert_eq!(found.next, None);
    }
    let there = core.site_libraries(&me, &account, SITE, None);
    let there = there.await.unwrap().libraries;
    assert_eq!(there.len(), 2);
    assert_eq!((there[0].drive.as_str(), &there[0].added), (PLANS, &None));

    let library = add(&daemon, &account, PLANS).await;
    let all = core.list_libraries().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!((&all[0].id, &all[0].account), (&library, &account));
    // The site's title, which only the list of sites has.
    assert_eq!(all[0].site.as_deref(), Some("Plans & Drawings"));
    assert_eq!(all[0].library, "Documents");
    assert!(!all[0].setup_finished && !all[0].read_only);
    assert_eq!(all[0].state, AccountState::SetupNotFinished);
    // It is no account, and its folder tree is read as one's.
    assert_eq!(core.list_accounts().await.unwrap().len(), 1);
    until_problem(&daemon, &library, None).await;
    let proposed = core.proposed_sync_root(library.clone()).await.unwrap();
    let organisation = world.home().join("Contoso Test");
    assert_eq!(
        proposed,
        organisation
            .join("Plans & Drawings - Documents")
            .to_str()
            .unwrap()
    );

    // Only once, by whichever way it is found.
    let again = core.add_library(&me, &account, PLANS, None).await.unwrap();
    assert_eq!(again, AddedLibrary::Already(library.clone()));
    let there = core.site_libraries(&me, &account, SITE, None);
    let there = there.await.unwrap().libraries;
    let added = there[0].added.as_ref().unwrap();
    assert_eq!((&added.library, &added.path), (&library, &None));
    assert_eq!(world.account_file_json()["version"], 7);
    daemon.stop().await;

    let daemon = world.core().await;
    let all = daemon.core.list_libraries().await.unwrap();
    assert_eq!(all[0].id, library);
    until_problem(&daemon, &library, None).await;
    daemon.core.stop_library(&library).await.unwrap();
    assert_eq!(
        daemon.core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    let gone = daemon.core.account_status(library).await;
    assert!(matches!(gone, Err(DaemonError::UnknownAccount(_))));
    // Version 1.0.0 reads the file again.
    assert_eq!(world.account_file_json()["version"], 6);
    daemon.stop().await;
}

#[tokio::test]
async fn the_permission_is_asked_for_in_a_sign_in_of_its_own() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let me = caller(1);
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::ConsentMissing);
    assert!(!access.own_client);
    let refused = daemon.core.find_sites(&me, &account, "", None).await;
    assert!(
        matches!(&refused, Err(SitesError::Permission(answer)) if answer.access == Access::ConsentMissing),
        "{refused:?}"
    );
    // The account is as well as before.
    let status = daemon.core.account_status(account.clone()).await.unwrap();
    assert_eq!(status.state, AccountState::SetupNotFinished);

    // Somebody else signs in: nothing changes.
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::OtherWork);
    let begin = async |daemon: &Daemon| {
        let begun = daemon
            .core
            .begin_permission(caller(1), &account, Permission::Sites);
        begun.await.unwrap()
    };
    let id = begin(&daemon).await;
    daemon.events.sign_in(&id).await.1.unwrap_err();
    let address = world.browser.opened().last().cloned().unwrap();
    assert!(address.contains("Sites.Read.All"), "{address}");
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::ConsentMissing);

    world.microsoft.script(|script| {
        script.sign_in_as = Account::Work;
        script.sites = Ok(());
    });
    let id = begin(&daemon).await;
    assert_eq!(daemon.events.sign_in(&id).await.1.unwrap(), account);
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::Granted);
    daemon.stop().await;
}

/// Asked without a browser afterwards, Microsoft says only that nobody agreed to it: who took that for the whole answer
/// would send the user back to the browser again and again.
#[tokio::test]
async fn a_permission_only_an_administrator_can_give_is_remembered_from_its_sign_in() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let refused = async |daemon: &mut Daemon, permission: Permission| {
        world
            .microsoft
            .script(|script| script.sign_in_refused = Some(90094));
        let begun = daemon
            .core
            .begin_permission(caller(1), &account, permission);
        let id = begun.await.unwrap();
        let error = daemon.events.sign_in(&id).await.1.unwrap_err();
        world
            .microsoft
            .script(|script| script.sign_in_refused = None);
        assert_eq!(error.code, "admin_consent_required");
        error.admin_consent_address.unwrap()
    };
    let address = refused(&mut daemon, Permission::Uploads).await;
    assert!(address.contains("MyFiles.Write"), "{address}");
    assert!(!address.contains("Sites.Read.All"), "{address}");
    // It says nothing of the other permission.
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::ConsentMissing);

    let address = refused(&mut daemon, Permission::Sites).await;
    assert!(address.contains("Sites.Read.All"), "{address}");
    assert!(!address.contains("MyFiles"), "{address}");
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::AdminApproval);
    assert_eq!(access.consent_address, Some(address));
    assert!(access.details.unwrap().contains("90094"));
    let found = daemon.core.find_sites(&caller(1), &account, "", None).await;
    assert!(
        matches!(&found, Err(SitesError::Permission(answer)) if answer.access == Access::AdminApproval),
        "{found:?}"
    );
    // The account keeps its sign-in.
    let status = daemon.core.account_status(account.clone()).await.unwrap();
    assert_eq!(status.state, AccountState::SetupNotFinished);

    // "Check again" asks Microsoft, and what it says counts.
    let access = daemon.core.sites_access(&account, true).await.unwrap();
    assert_eq!(access.access, Access::ConsentMissing);

    refused(&mut daemon, Permission::Sites).await;
    world.microsoft.script(|script| script.sites = Ok(()));
    let access = daemon.core.sites_access(&account, true).await.unwrap();
    assert_eq!(access.access, Access::Granted);
    daemon.stop().await;
}

#[tokio::test]
async fn an_administrators_approval_is_enough() {
    let world = world().await;
    world.microsoft.script(|script| script.sites = Err(90094));
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::AdminApproval);
    let address = access.consent_address.unwrap();
    assert!(address.contains("Sites.Read.All"), "{address}");
    assert!(access.details.unwrap().contains("90094"));

    world.microsoft.script(|script| script.sites = Ok(()));
    let access = daemon.core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::AdminApproval, "it is remembered");
    let access = daemon.core.sites_access(&account, true).await.unwrap();
    assert_eq!(access.access, Access::Granted);
    daemon.stop().await;
}

#[tokio::test]
async fn an_address_leads_to_a_library_without_the_permission() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (core, me) = (&daemon.core, caller(1));
    let at = async |address: &str| core.look_at_address(&me, &account, address).await.unwrap();
    assert_eq!(at("hello").await, AddressLeadsTo::NotSharePoint);
    assert_eq!(
        at("https://example.com/sites/plans").await,
        AddressLeadsTo::NotSharePoint
    );
    // Graph does not know it as a file or folder; the site itself cannot be looked at.
    assert_eq!(
        at("https://contoso.sharepoint.com/sites/plans").await,
        AddressLeadsTo::SiteNeedsPermission
    );
    world.microsoft.script(|script| script.sites = Ok(()));
    core.sites_access(&account, true).await.unwrap();
    let AddressLeadsTo::Site(site) = at("https://contoso.sharepoint.com/sites/plans").await else {
        panic!("no site");
    };
    assert_eq!(site.id, SITE);

    // Added without a list: the site's name is the one in the address.
    let other = caller(2);
    let start = StartsWith {
        id: "01FOLDER".to_owned(),
        name: Some("Plans".to_owned()),
    };
    let added = core.add_library(&other, &account, DRAWINGS, Some(start.clone()));
    let AddedLibrary::New(library) = added.await.unwrap() else {
        panic!("not added");
    };
    let all = core.list_libraries().await.unwrap();
    assert_eq!(all[0].site.as_deref(), Some("plans"));
    let details = core.library_details(&library).await.unwrap();
    assert_eq!(details.starts_with, Some(start));
    assert_eq!(details.address.as_deref(), Some(ADDRESS));
    assert_eq!(details.organisation.as_deref(), Some("Contoso Test"));
    assert_eq!(details.writing, Writing::NotKnown);

    // Nothing that is no library is added.
    let add = async |drive: &str| core.add_library(&other, &account, drive, None).await;
    assert_eq!(add("b!gone").await.unwrap(), AddedLibrary::Nothing);
    world.microsoft.script(|script| {
        let said = json!({ "error": { "code": "accessDenied", "message": "no" } });
        script
            .answers
            .insert("drives/b!closed".to_owned(), (403, said));
        let mut theirs = a_library("b!theirs", "OneDrive");
        theirs["driveType"] = json!("business");
        script
            .answers
            .insert("drives/b!theirs".to_owned(), (200, theirs));
    });
    assert_eq!(add("b!closed").await.unwrap(), AddedLibrary::NoAccess);
    assert_eq!(add("b!theirs").await.unwrap(), AddedLibrary::Nothing);
    let refused = add("a b").await;
    assert!(
        matches!(
            &refused,
            Err(SitesError::Refused(DaemonError::InvalidArgument(_)))
        ),
        "{refused:?}"
    );
    daemon.stop().await;
}

/// A library that is taken away stops and says so; nothing of it is read meanwhile, and it goes on by itself.
#[tokio::test]
async fn a_library_that_cannot_be_opened_waits_until_it_can() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    let reads = || {
        world.microsoft.script(|script| {
            let of_library = script.delta_requests.iter();
            of_library.filter(|(drive, _)| drive == PLANS).count()
        })
    };
    eventually(|| async { reads() > 0 }).await;
    until_problem(&daemon, &library, None).await;

    let closed = json!({ "error": { "code": "accessDenied", "message": "no" } });
    world.microsoft.script(|script| {
        let path = format!("drives/{PLANS}");
        script.answers.insert(path, (403, closed));
    });
    daemon.core.check_now(library.clone()).await.unwrap();
    until_problem(&daemon, &library, Some(TreeProblem::DriveNotFound)).await;
    let before = reads();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(reads(), before);
    let details = daemon.core.library_details(&library).await.unwrap();
    assert_eq!(details.out_of_reach, Some(OutOfReach::NoAccess));
    assert!(!details.waits_for_account && !details.paused_with_account);
    // Its status says so too, and what holds it back beside that.
    let status = daemon.core.account_status(library.clone()).await.unwrap();
    assert_eq!(status.out_of_reach, Some(types::OutOfReach::NoAccess));
    assert_eq!(status.waits_for_account, None);
    daemon.core.pause(account.clone()).await.unwrap();
    let status = daemon.core.account_status(library.clone()).await.unwrap();
    assert_eq!(status.paused_with_account, Some(true));
    let status = daemon.core.account_status(account.clone()).await.unwrap();
    assert_eq!(
        (status.out_of_reach, status.paused_with_account),
        (None, None)
    );
    daemon.core.resume(account.clone()).await.unwrap();
    // The account itself is well.
    until_problem(&daemon, &account, None).await;

    publish(&world);
    until_problem(&daemon, &library, None).await;
    daemon.stop().await;
}

#[tokio::test]
async fn a_library_is_refused_what_is_its_accounts_and_ends_with_it() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    let core = &daemon.core;
    let refused = |result: Result<(), DaemonError>| {
        assert!(
            matches!(result, Err(DaemonError::InvalidArgument(_))),
            "{result:?}"
        );
    };
    refused(core.account_storage(library.clone()).await.map(drop));
    let defer = WhenStoreUnreachable::Defer;
    let out = core.sign_out(caller(1), library.clone(), defer).await;
    refused(out.map(drop));
    refused(core.stop_library(&account).await);
    refused(core.library_details(&account).await.map(drop));
    core.try_writing_again(&library).await.unwrap();

    let id = core.sign_out(caller(1), account, defer).await.unwrap();
    let steps = daemon.events.sign_out(&id).await;
    assert!(matches!(
        steps.last(),
        Some(SignOutStep::Finished {
            result: SignOutResult::Ok,
            ..
        })
    ));
    assert_eq!(
        daemon.core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    daemon.stop().await;
}

/// What the interface asks of the core gets the answers of the functions above.
#[tokio::test]
async fn the_interface_adds_and_stops_a_library() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (core, me) = (&daemon.core, caller(1));
    let found = Backend::find_sites(core, me.clone(), account.clone(), String::new(), None);
    let trouble = found.await.unwrap().trouble.unwrap();
    assert_eq!(trouble.reason, types::SitesReason::Permission);
    let access = trouble.permission.unwrap().access;
    assert_eq!(access, types::Access::ConsentMissing);
    let access = Backend::sites_access(core, account.clone(), false);
    let access = access.await.unwrap().access.unwrap().access;
    assert_eq!(access, types::Access::ConsentMissing);

    let there = Backend::site_libraries(core, me.clone(), account.clone(), SITE.to_owned(), None);
    assert_eq!(there.await.unwrap().libraries.len(), 2);
    let at = Backend::look_at_address(core, me.clone(), account.clone(), "hello".to_owned());
    let leads_to = at.await.unwrap().leads_to;
    assert_eq!(leads_to, Some(types::AddressLeadsTo::NotSharepoint));

    let start = types::StartFolder {
        id: "01FOLDER".to_owned(),
        name: Some("Plans".to_owned()),
    };
    let added = async || {
        let (me, start) = (me.clone(), Some(start.clone()));
        let added = Backend::add_library(core, me, account.clone(), PLANS.to_owned(), start);
        added.await.unwrap()
    };
    let first = added().await;
    assert_eq!(first.result, Some(types::AddResult::Added));
    let library = first.library.unwrap();
    let again = added().await;
    assert_eq!(again.result, Some(types::AddResult::AlreadyAdded));
    assert_eq!(again.library.as_ref(), Some(&library));
    let all = Backend::list_libraries(core).await.unwrap();
    assert_eq!((all.len(), &all[0].account), (1, &account));
    let details = Backend::library_details(core, library.clone());
    let details = details.await.unwrap();
    assert_eq!(details.starts_with, Some(start.clone()));
    assert_eq!(details.writing, types::Writing::NotKnown);
    let tried = Backend::try_writing_again(core, library.clone());
    tried.await.unwrap();
    let begun = Backend::begin_permission(core, me.clone(), account, types::Permission::Unknown);
    assert!(matches!(begun.await, Err(DaemonError::InvalidArgument(_))));

    Backend::stop_library(core, library).await.unwrap();
    assert_eq!(
        Backend::list_libraries(core).await.unwrap(),
        [] as [asya_drive_ipc::types::LibrarySummary; 0]
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_personal_account_has_no_sites() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Personal).await;
    let core = &daemon.core;
    let access = core.sites_access(&account, false).await.unwrap();
    assert_eq!(access.access, Access::Personal);
    let refused = core.add_library(&caller(1), &account, PLANS, None).await;
    assert!(
        matches!(refused, Err(SitesError::Permission(_))),
        "{refused:?}"
    );
    let begun = core.begin_permission(caller(1), &account, Permission::Sites);
    assert!(matches!(begun.await, Err(DaemonError::InvalidArgument(_))));
    daemon.stop().await;
}

/// A list goes on where it ended, by a word that only its caller can use. Who asks again gets no more of the question before,
/// and who left the bus gets nothing.
#[tokio::test]
async fn a_long_list_goes_on_and_a_new_question_ends_the_one_before() {
    let world = world().await;
    let more = format!("{}/v1.0/", world.microsoft.address());
    world.microsoft.script(|script| {
        script.sites = Ok(());
        let mut goes_on = |path: &str, next: &str, last: Value| {
            let (_, first) = script.answers.get_mut(path).unwrap();
            first["@odata.nextLink"] = json!(format!("{more}{next}"));
            let page = json!({ "value": [last] });
            script.answers.insert(next.to_owned(), (200, page));
        };
        let second = json!({ "id": SITE.replace('1', "3"), "displayName": "Archive" });
        goes_on("me/followedSites", "sites/more:/page", second);
        let drives = format!("sites/{SITE}/drives");
        let third = a_library("b!third", "Third");
        goes_on(&drives, &format!("{drives}/more"), third);
    });
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (core, me, other) = (&daemon.core, caller(1), caller(2));
    let first = core.find_sites(&me, &account, "", None).await.unwrap();
    let next = first.next.unwrap();
    let second = core.find_sites(&me, &account, "", Some(&next));
    let second = second.await.unwrap();
    assert_eq!(
        (second.sites[0].name.as_str(), second.next),
        ("Archive", None)
    );
    let first = core.site_libraries(&me, &account, SITE, None);
    let next_libraries = first.await.unwrap().next.unwrap();
    let second = core.site_libraries(&me, &account, SITE, Some(&next_libraries));
    let second = second.await.unwrap();
    assert_eq!(
        (second.libraries[0].name.as_str(), second.next),
        ("Third", None)
    );
    let theirs = core.find_sites(&other, &account, "", Some(&next)).await;
    assert!(theirs.is_err());
    let of_another_list = core.site_libraries(&me, &account, SITE, Some(&next));
    assert!(of_another_list.await.is_err());

    let (first, second) = tokio::join!(
        core.find_sites(&me, &account, "pla", None),
        core.find_sites(&me, &account, "plan", None),
    );
    assert!(matches!(first, Err(SitesError::Replaced)), "{first:?}");
    assert_eq!(second.unwrap().sites.len(), 1);
    core.connection_closed(&me);
    let late = core.find_sites(&me, &account, "", None).await;
    assert!(matches!(late, Err(SitesError::Replaced)), "{late:?}");
    daemon.stop().await;
}

/// What the user put into their own OneDrive as a shortcut leads to the library and to the folder in it.
#[tokio::test]
async fn a_shortcut_in_the_own_drive_leads_to_a_library() {
    let world = world().await;
    let shortcut = |id: &str, name: &str, drive: &str| {
        let mut item = folder(id, "ROOT", name);
        item.as_object_mut().unwrap().remove("folder");
        item["remoteItem"] = json!({
            "id": "01TARGET", "folder": {}, "parentReference": { "driveId": drive },
        });
        item
    };
    let drawings = shortcut("SHORT1", "Our drawings", DRAWINGS);
    // A folder of a colleague's own OneDrive is one too, and leads to no library.
    let theirs = shortcut("SHORT2", "Notes of Grace", "b!grace");
    world.microsoft.script(|script| {
        for item in [&drawings, &theirs] {
            let id = item["id"].as_str().unwrap().to_owned();
            script.items.insert(id, ItemReply::Is(item.clone()));
        }
        let all = vec![root(), folder("DOC", "ROOT", "Documents"), drawings, theirs];
        script.delta.insert("", DeltaReply::Last(all, "listed"));
    });
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (core, me) = (&daemon.core, caller(1));
    eventually(|| async { core.library_shortcuts(&me, &account).await.is_ok() }).await;
    let found = core.library_shortcuts(&me, &account).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].item.as_str(), found[0].name.as_str()),
        ("SHORT1", "Our drawings")
    );
    assert_eq!(found[0].library.drive, DRAWINGS);
    assert_eq!(found[0].folder, "01TARGET");
    assert_eq!(found[0].site.as_deref(), Some("plans"));
    daemon.stop().await;
}

/// SharePoint's permission for large uploads is asked for in a sign-in of its own as well.
#[tokio::test]
async fn the_permission_for_uploads_is_asked_for() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let begun = daemon
        .core
        .begin_permission(caller(1), &account, Permission::Uploads);
    let id = begun.await.unwrap();
    assert_eq!(daemon.events.sign_in(&id).await.1.unwrap(), account);
    let address = world.browser.opened().last().cloned().unwrap();
    // The number of SharePoint itself, not of Microsoft Graph.
    assert!(
        address.contains("00000003-0000-0ff1-ce00-000000000000"),
        "{address}"
    );
    assert!(!address.contains("Sites.Read.All"), "{address}");
    assert_eq!(daemon.core.list_accounts().await.unwrap().len(), 1);
    daemon.stop().await;
}

/// Nothing changes when the account file cannot be written: no library is added, none ends, and one that is only read
/// stays so.
#[tokio::test]
async fn what_cannot_be_written_is_not_done() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    {
        let _unwritable = Unwritable::new(&world);
        let me = caller(1);
        let added = daemon.core.add_library(&me, &account, PLANS, None);
        let refused = added.await;
        assert!(
            matches!(&refused, Err(SitesError::Refused(DaemonError::Failed(_)))),
            "{refused:?}"
        );
        assert_eq!(
            daemon.core.list_libraries().await.unwrap(),
            [] as [asya_drive_core::sites::LibrarySummary; 0]
        );
    }
    let library = add(&daemon, &account, PLANS).await;
    {
        let _unwritable = Unwritable::new(&world);
        let refused = daemon.core.stop_library(&library).await;
        assert!(
            matches!(refused, Err(DaemonError::Failed(_))),
            "{refused:?}"
        );
    }
    assert_eq!(daemon.core.list_libraries().await.unwrap().len(), 1);
    until_read_again(&world, &daemon, &library, PLANS).await;
    daemon.stop().await;

    // An upload once said that every file has to be checked out first.
    let mut file = world.account_file_json();
    file["libraries"][0]["writing"] = json!("check_out");
    std::fs::write(world.account_file(), file.to_string()).unwrap();
    let daemon = world.core().await;
    let writing = async || {
        let details = daemon.core.library_details(&library).await;
        details.unwrap().writing
    };
    assert_eq!(writing().await, Writing::CheckOut);
    assert!(daemon.core.list_libraries().await.unwrap()[0].read_only);
    {
        let _unwritable = Unwritable::new(&world);
        let refused = daemon.core.try_writing_again(&library).await;
        assert!(
            matches!(refused, Err(DaemonError::Failed(_))),
            "{refused:?}"
        );
        assert_eq!(writing().await, Writing::CheckOut);
    }
    daemon.core.try_writing_again(&library).await.unwrap();
    assert_eq!(writing().await, Writing::NotKnown);
    eventually(|| {
        let written = world.account_file_json()["libraries"][0].clone();
        async move { written.get("writing").is_none() }
    })
    .await;
    daemon.stop().await;
}

/// The folder a setup starts with is forgotten once it is finished, and only then.
#[tokio::test]
async fn the_folder_to_start_with_is_kept_until_the_setup_is_finished() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let start = StartsWith {
        id: "01FOLDER".to_owned(),
        name: Some("Plans".to_owned()),
    };
    let (core, me) = (&daemon.core, caller(1));
    let added = core.add_library(&me, &account, PLANS, Some(start.clone()));
    let AddedLibrary::New(library) = added.await.unwrap() else {
        panic!("not added");
    };
    let path = world.home().join("Plans");
    let finish = async || {
        let path = path.to_str().unwrap().to_owned();
        let checked = core.check_sync_root(me.clone(), library.clone(), path);
        let token = checked.await.unwrap().check_token.unwrap();
        let finished = core.finish_setup(me.clone(), library.clone(), token, Vec::new());
        finished.await.unwrap().result
    };
    let starts_with = async || {
        let details = core.library_details(&library).await;
        details.unwrap().starts_with
    };
    {
        let _unwritable = Unwritable::new(&world);
        assert_ne!(finish().await, types::SetupResult::Ok);
        assert_eq!(starts_with().await, Some(start));
    }
    assert_eq!(finish().await, types::SetupResult::Ok);
    assert_eq!(starts_with().await, None);
    assert!(core.list_libraries().await.unwrap()[0].setup_finished);
    daemon.stop().await;
}

/// A sign-out that did not happen leaves the libraries at work.
#[tokio::test]
async fn the_libraries_go_on_after_a_sign_out_that_failed() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    until_read_again(&world, &daemon, &library, PLANS).await;
    {
        let _unwritable = Unwritable::new(&world);
        let result = sign_out(&mut daemon, &account, WhenStoreUnreachable::Defer).await;
        assert_eq!(result, SignOutResult::Failed);
    }
    assert_eq!(daemon.core.list_libraries().await.unwrap()[0].id, library);
    until_read_again(&world, &daemon, &library, PLANS).await;
    // Nothing of it is still marked as ending.
    daemon.core.stop_library(&library).await.unwrap();
    daemon.stop().await;
}

/// The same for one that was refused, as no password store answered.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_libraries_stay_after_a_sign_out_that_was_refused() {
    let mut world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    world.session.keyring.as_mut().unwrap().kill();
    let result = sign_out(&mut daemon, &account, WhenStoreUnreachable::Refuse).await;
    assert_eq!(result, SignOutResult::NoSecretStore);
    let all = daemon.core.list_libraries().await.unwrap();
    assert_eq!((all.len(), &all[0].id), (1, &library));
    daemon.core.stop_library(&library).await.unwrap();
    assert_eq!(
        daemon.core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    daemon.stop().await;
}

/// When Microsoft ends the sign-in the libraries wait for it, and go on with the new one.
#[tokio::test]
async fn the_libraries_wait_for_the_sign_in_and_go_on_with_the_new_one() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    daemon.stop().await;

    world
        .microsoft
        .script(|script| script.refresh = RefreshAnswer::Expired);
    let mut daemon = world.core().await;
    until_state(&daemon, &account, AccountState::SignedOut).await;
    let details = daemon.core.library_details(&library).await.unwrap();
    assert!(details.waits_for_account);
    let before = reads(&world, PLANS);
    let me = caller(1);
    let refused = daemon.core.add_library(&me, &account, DRAWINGS, None);
    assert!(matches!(refused.await, Err(SitesError::NotSignedIn)));

    world.microsoft.script(|script| {
        script.refresh = RefreshAnswer::Rotate;
        script.sign_in_as = Account::Work;
    });
    let begun = daemon
        .core
        .reauthenticate_account(caller(1), account.clone());
    let id = begun.await.unwrap();
    assert_eq!(daemon.events.sign_in(&id).await.1.unwrap(), account);
    eventually(|| std::future::ready(reads(&world, PLANS) > before)).await;
    let details = daemon.core.library_details(&library).await.unwrap();
    assert!(!details.waits_for_account);
    assert_eq!(daemon.core.list_libraries().await.unwrap().len(), 1);
    daemon.stop().await;
}

/// The user's own OneDrive was replaced: that is nothing to a site's libraries.
#[tokio::test]
async fn a_replaced_onedrive_leaves_the_libraries_alone() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    daemon.stop().await;
    world
        .microsoft
        .script(|script| script.graph_as = Some(Account::WorkNewDrive));
    let daemon = world.core().await;
    eventually(|| {
        let account = world.account_file_json()["accounts"][0].to_string();
        std::future::ready(account.contains("b!ZyXwVuTsRqPoNmLkJiHgFeDcBa9876543210"))
    })
    .await;
    until_read_again(&world, &daemon, &library, PLANS).await;
    until_problem(&daemon, &library, None).await;
    let details = daemon.core.library_details(&library).await.unwrap();
    assert_eq!(
        (details.out_of_reach, details.waits_for_account),
        (None, false)
    );
    let file = world.account_file_json();
    assert_eq!(file["libraries"][0]["drive_id"], PLANS);
    daemon.stop().await;
}

/// "Check now" on a library looks at its account as well, and never asks before the time Microsoft gave that one.
#[tokio::test]
async fn a_look_at_a_library_minds_its_account() {
    let mut world = world().await;
    world.timing.check_now_gap = std::time::Duration::ZERO;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    until_read_again(&world, &daemon, &library, PLANS).await;
    let asked = || world.microsoft.script(|script| script.quota_requests);
    let before = asked();
    eventually(|| async {
        daemon.core.check_now(library.clone()).await.unwrap();
        asked() > before
    })
    .await;

    world
        .microsoft
        .script(|script| script.quota = QuotaAnswer::Throttled(3600));
    daemon.core.check_now(account.clone()).await.unwrap();
    eventually(|| async {
        let storage = daemon.core.account_storage(account.clone()).await;
        storage.unwrap().last_error == Some(types::StorageError::Throttled)
    })
    .await;
    // What was under way before that may still come.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let before = (asked(), reads(&world, PLANS));
    daemon.core.check_now(library.clone()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!((asked(), reads(&world, PLANS)), before);
    daemon.stop().await;
}

/// Files the user may not see any more are asked about, and each refusal is an answer: the library as a whole works.
#[tokio::test]
async fn items_without_access_are_no_trouble_of_the_library() {
    let mut world = world().await;
    world.timing.changes = std::time::Duration::from_millis(100);
    let names: Vec<String> = (0..20).map(|n| format!("F{n}")).collect();
    world.microsoft.script(|script| {
        let mut all = vec![root(), folder("DOC", "ROOT", "Documents")];
        for name in &names {
            all.push(file(name, "DOC", name, 5));
            script.items.insert(name.clone(), ItemReply::Status(403));
        }
        script.delta.insert("", DeltaReply::Last(all, "listed"));
    });
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let library = add(&daemon, &account, PLANS).await;
    until_problem(&daemon, &library, None).await;
    // The folder went, and nothing is said of what was in it.
    world.microsoft.script(|script| {
        let gone = vec![deleted("DOC", "ROOT")];
        script
            .delta
            .insert("listed", DeltaReply::Last(gone, "gone"));
    });
    let rounds = || {
        world.microsoft.script(|script| {
            let after = script.delta_requests.iter();
            after
                .filter(|(drive, token)| drive == PLANS && token == "gone")
                .count()
        })
    };
    eventually(|| std::future::ready(rounds() >= 3)).await;
    let asked = world
        .microsoft
        .script(|script| script.item_requests.clone());
    assert!(names.iter().all(|name| asked.contains(name)));
    let status = daemon.core.folder_tree_status(library.clone()).await;
    assert_eq!(status.unwrap().problem, None);
    let details = daemon.core.library_details(&library).await.unwrap();
    assert_eq!(details.out_of_reach, None);
    daemon.stop().await;
}

/// No answer to a question about sites shows a secret, whatever Microsoft repeats.
#[tokio::test]
async fn an_answer_about_sites_shows_no_secret() {
    let world = world().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let message = "not with fake-refresh-token-1 or fake-access-token-1 here";
    let said = json!({ "error": { "code": "invalidRequest", "message": message } });
    world.microsoft.script(|script| {
        let path = format!("sites/{SITE}/drives");
        script.answers.insert(path, (400, said));
    });
    let me = caller(1);
    let answer = daemon.core.site_libraries(&me, &account, SITE, None);
    let Err(SitesError::NoAnswer(details)) = answer.await else {
        panic!("an answer");
    };
    let shown = "not with [removed] or [removed] here";
    assert!(details.contains(shown), "{details}");

    // Both tokens are renewed while the question is asked, and are hidden too.
    world.microsoft.script(|script| {
        let [access, refresh] = script.end_access();
        let message = format!("not with {access} or {refresh} here");
        let said = json!({ "error": { "code": "invalidRequest", "message": message } });
        let path = format!("sites/{SITE}/drives");
        script.answers.insert(path, (400, said));
    });
    let me = caller(1);
    let answer = daemon.core.site_libraries(&me, &account, SITE, None);
    let Err(SitesError::NoAnswer(details)) = answer.await else {
        panic!("an answer");
    };
    assert!(details.contains(shown), "{details}");

    // The token for looking for sites, which a question gets by itself, is none of the sign-in's.
    world.microsoft.script(|script| script.sites = Ok(()));
    let access = daemon.core.sites_access(&account, true).await.unwrap();
    assert_eq!(access.access, Access::Granted);
    let found = daemon.core.find_sites(&me, &account, "", None);
    assert_eq!(found.await.unwrap().sites.len(), 1);
    let message = format!(
        "not with {} here",
        world.microsoft.last_sites_token().await.unwrap()
    );
    let said = json!({ "error": { "code": "invalidRequest", "message": message } });
    world.microsoft.script(|script| {
        let path = format!("sites/{SITE}/drives");
        script.answers.insert(path, (400, said));
    });
    let me = caller(1);
    let answer = daemon.core.site_libraries(&me, &account, SITE, None);
    let Err(SitesError::NoAnswer(details)) = answer.await else {
        panic!("an answer");
    };
    assert!(details.contains("not with [removed] here"), "{details}");
    daemon.stop().await;
}

/// The world of a library with one file, `c.txt`, in which every look at it is made at once.
async fn world_with_a_file() -> World {
    let mut world = world().await;
    world.timing.check_now_gap = Duration::ZERO;
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F3", "ROOT", "c.txt", "gamma")];
        script.delta.insert("", DeltaReply::Last(files, "first"));
        script.new_files_are = Some("published");
    });
    world
}

/// Whether the library wants a column filled in for every file.
fn wants_a_column(world: &World, required: bool) {
    let columns = json!({ "value": [{ "name": "Project", "required": required }] });
    world.microsoft.script(|script| {
        let path = format!("drives/{PLANS}/list/columns");
        script.answers.insert(path, (200, columns));
    });
}

/// Adds the library [`PLANS`] and has it in step with a folder; both of them.
async fn synced(world: &World, daemon: &Daemon, account: &str) -> (String, PathBuf) {
    let folder = world.home().join("Plans");
    let library = synced_in(daemon, account, &folder).await;
    (library, folder)
}

/// The same with the folder `folder`: the library.
async fn synced_in(daemon: &Daemon, account: &str, folder: &Path) -> String {
    let library = add(daemon, account, PLANS).await;
    set_up_at(daemon, &library, folder).await;
    assert_eq!(fs::read_to_string(folder.join("c.txt")).unwrap(), "gamma");
    library
}

/// Sets `library` up with `folder` and waits until it is in step.
async fn set_up_at(daemon: &Daemon, library: &str, folder: &Path) {
    let core = &daemon.core;
    eventually(|| async {
        let status = core.folder_tree_status(library.to_owned()).await.unwrap();
        status.up_to_date && status.complete
    })
    .await;
    let path = folder.to_str().unwrap().to_owned();
    let check = core.check_sync_root(caller(1), library.to_owned(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let answer = core.finish_setup(caller(1), library.to_owned(), token, Vec::new());
    assert_eq!(answer.await.unwrap().result, types::SetupResult::Ok);
    until_state(daemon, library, AccountState::UpToDate).await;
}

/// Whether it is news that no change can reach `library`.
async fn is_news(daemon: &Daemon, library: &str) -> bool {
    let details = daemon.core.library_details(library).await.unwrap();
    details.read_only_news
}

/// A setup that is given up ends its library, and never one that was set up meanwhile.
#[tokio::test]
async fn only_a_library_that_is_not_set_up_is_given_up() {
    let world = world_with_a_file().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let unfinished = add(&daemon, &account, PLANS).await;
    assert!(core.cancel_library(&unfinished).await.unwrap());
    assert_eq!(
        core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    let gone = core.cancel_library(&unfinished).await;
    assert!(matches!(gone, Err(DaemonError::UnknownAccount(_))));
    let refused = core.cancel_library(&account).await;
    assert!(matches!(refused, Err(DaemonError::InvalidArgument(_))));

    let (library, folder) = synced(&world, &daemon, &account).await;
    assert!(!core.cancel_library(&library).await.unwrap());
    let all = core.list_libraries().await.unwrap();
    assert_eq!((all.len(), &all[0].id), (1, &library));
    assert!(folder.join("c.txt").exists());
    // Nothing of it is marked as ending.
    core.stop_library(&library).await.unwrap();
    daemon.stop().await;
}

/// Waits until it is known that `library` is `writing`, having it looked at meanwhile.
async fn until_writing(daemon: &Daemon, library: &str, writing: Writing) {
    eventually(|| async {
        daemon.core.check_now(library.to_owned()).await.unwrap();
        let details = daemon.core.library_details(library).await.unwrap();
        details.writing == writing
    })
    .await;
}

async fn until_can_be_written(file: &Path, can: bool) {
    let is_read_only = || fs::metadata(file).unwrap().permissions().readonly();
    eventually(|| std::future::ready(is_read_only() != can)).await;
}

fn changes(world: &World) -> Vec<String> {
    world.microsoft.script(|script| script.changes.clone())
}

/// The first file goes up alone. Others see it, so the library takes changes, which is known at the next start too.
#[tokio::test]
async fn changes_reach_a_library_once_one_file_showed_that_they_can() {
    let world = world_with_a_file().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    let details = daemon.core.library_details(&library).await.unwrap();
    assert_eq!(details.writing, Writing::NotKnown);
    fs::write(folder.join("new.txt"), "made here").unwrap();
    until_writing(&daemon, &library, Writing::Possible).await;
    assert_eq!(changes(&world), ["new new.txt"]);
    fs::write(folder.join("second.txt"), "made here too").unwrap();
    eventually(|| async {
        daemon.core.check_now(library.clone()).await.unwrap();
        changes(&world).len() == 2
    })
    .await;
    assert_eq!(changes(&world)[1], "new second.txt");
    daemon.stop().await;
    assert_eq!(
        world.account_file_json()["libraries"][0]["writing"],
        "possible"
    );
}

/// A library that wants details filled in is only read, and says so. Tried again, after somebody changed that, it takes what
/// waited.
#[tokio::test]
async fn a_library_that_wants_details_is_only_read_until_it_is_tried_again() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    until_writing(&daemon, &library, Writing::RequiredColumns).await;
    assert!(daemon.core.list_libraries().await.unwrap()[0].read_only);
    // News until the user has read it.
    assert!(is_news(&daemon, &library).await);
    for _ in 0..2 {
        daemon.core.dismiss_read_only(&library).await.unwrap();
        assert!(!is_news(&daemon, &library).await);
    }
    let refused = daemon.core.dismiss_read_only(&account).await;
    assert!(matches!(refused, Err(DaemonError::InvalidArgument(_))));
    let theirs = folder.join("c.txt");
    if cfg!(unix) {
        until_can_be_written(&theirs, false).await;
    }
    fs::write(folder.join("mine.txt"), "made here").unwrap();
    until_read_again(&world, &daemon, &library, PLANS).await;
    until_read_again(&world, &daemon, &library, PLANS).await;
    assert_eq!(changes(&world), Vec::<String>::new());

    // The library still wants them: nothing was sent to find that out.
    daemon.core.try_writing_again(&library).await.unwrap();
    until_writing(&daemon, &library, Writing::RequiredColumns).await;
    assert_eq!(changes(&world), Vec::<String>::new());
    // It was found out anew.
    assert!(is_news(&daemon, &library).await);

    wants_a_column(&world, false);
    daemon.core.try_writing_again(&library).await.unwrap();
    until_writing(&daemon, &library, Writing::Possible).await;
    assert_eq!(changes(&world), ["new mine.txt"]);
    assert!(!is_news(&daemon, &library).await);
    until_can_be_written(&theirs, true).await;
    daemon.stop().await;
    let record = world.account_file_json()["libraries"][0].clone();
    assert_eq!(record["writing"], "possible");
    assert_eq!(record.get("tries_again"), None);
    assert_eq!(record.get("read_only_since"), None);
}

/// Nobody but the user sees a file that stays checked out. The first shows it: it is checked in, and no other follows, also
/// after a restart.
#[tokio::test]
async fn a_library_that_keeps_new_files_checked_out_gets_no_more() {
    let world = world_with_a_file().await;
    world
        .microsoft
        .script(|script| script.new_files_are = Some("checkout"));
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    fs::write(folder.join("first.txt"), "1").unwrap();
    until_writing(&daemon, &library, Writing::CheckOut).await;
    eventually(|| std::future::ready(changes(&world).len() == 2)).await;
    let done = changes(&world);
    assert_eq!(done[0], "new first.txt");
    assert!(done[1].starts_with("check in "), "{done:?}");
    fs::write(folder.join("second.txt"), "2").unwrap();
    until_read_again(&world, &daemon, &library, PLANS).await;
    daemon.stop().await;

    let daemon = world.core().await;
    let details = daemon.core.library_details(&library).await.unwrap();
    assert_eq!(details.writing, Writing::CheckOut);
    assert!(details.read_only_news);
    daemon.core.dismiss_read_only(&library).await.unwrap();
    until_read_again(&world, &daemon, &library, PLANS).await;
    until_read_again(&world, &daemon, &library, PLANS).await;
    assert_eq!(changes(&world), done);
    assert_eq!(fs::read_to_string(folder.join("second.txt")).unwrap(), "2");
    assert!(!is_news(&daemon, &library).await);
    daemon.stop().await;
    let record = world.account_file_json()["libraries"][0].clone();
    assert_eq!(record.get("read_only_since"), None);
}

/// The files of a library that is only read cannot be written to. They are the user's own once it is synced no more.
#[cfg(unix)]
#[tokio::test]
async fn the_files_can_be_written_to_after_a_library_is_stopped() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    let file = folder.join("c.txt");
    until_can_be_written(&file, false).await;
    daemon.core.stop_library(&library).await.unwrap();
    until_can_be_written(&file, true).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "gamma");
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// A library that is only read gets another folder: the files in the one before are the user's own, those in the new one can
/// only be read, and nothing reaches the site.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_library_that_is_only_read_can_have_another_folder() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    let before = folder.join("c.txt");
    until_can_be_written(&before, false).await;

    let core = &daemon.core;
    let other = world.home().join("Other");
    let path = other.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(1), library.clone(), path);
    let token = found.await.unwrap().check_token.unwrap();
    let used = core.use_sync_root(caller(1), library.clone(), token);
    assert_eq!(used.await.unwrap().result, types::SetupResult::Ok);
    let now = other.join("c.txt");
    eventually(|| async {
        core.check_now(library.clone()).await.unwrap();
        now.exists()
    })
    .await;
    until_can_be_written(&now, false).await;
    until_can_be_written(&before, true).await;
    for file in [&before, &now] {
        assert_eq!(fs::read_to_string(file).unwrap(), "gamma");
    }
    until_state(&daemon, &library, AccountState::UpToDate).await;
    let details = core.library_details(&library).await.unwrap();
    assert_eq!(details.writing, Writing::RequiredColumns);
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// The disk of a library that is synced no more is not there, and the computer goes off meanwhile. Its files can be written
/// to once the disk is back, and only then the library's database goes, which knows them.
#[cfg(unix)]
#[tokio::test]
async fn files_on_a_disk_that_is_away_can_be_written_to_once_it_is_back() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (disk, away) = (world.home().join("disk"), world.home().join("away"));
    fs::create_dir(&disk).unwrap();
    let library = synced_in(&daemon, &account, &disk.join("Plans")).await;
    until_can_be_written(&disk.join("Plans/c.txt"), false).await;

    // The path leads nowhere, as without the disk.
    fs::rename(&disk, &away).unwrap();
    daemon.core.stop_library(&library).await.unwrap();
    assert_eq!(
        daemon.core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    let waits = || {
        let file = world.account_file_json();
        assert_eq!(file["version"], 7);
        assert_eq!(file["leaving_folders"][0]["account"], library.as_str());
        assert_eq!(file["leaving_folders"][0]["gives_back"], PLANS);
        assert_eq!(file["pending_database_deletions"], json!([library]));
    };
    waits();
    daemon.stop().await;
    waits();

    let daemon = world.core().await;
    // Longer than it takes to try once more.
    tokio::time::sleep(Duration::from_millis(600)).await;
    waits();
    until_can_be_written(&away.join("Plans/c.txt"), false).await;
    fs::rename(&away, &disk).unwrap();
    let file = disk.join("Plans/c.txt");
    until_can_be_written(&file, true).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "gamma");
    let is_empty = |value: &Value| value.as_array().is_none_or(Vec::is_empty);
    eventually(|| {
        let file = world.account_file_json();
        let done =
            is_empty(&file["leaving_folders"]) && is_empty(&file["pending_database_deletions"]);
        std::future::ready(done && file["version"] == 6)
    })
    .await;
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// Who may not open a library any more keeps the files of it, and it goes on once they may.
#[tokio::test]
async fn a_library_that_was_taken_away_keeps_its_files() {
    let world = world_with_a_file().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    let closed = json!({ "error": { "code": "accessDenied", "message": "no" } });
    world.microsoft.script(|script| {
        let path = format!("drives/{PLANS}");
        script.answers.insert(path, (403, closed));
    });
    fs::write(folder.join("mine.txt"), "made here").unwrap();
    eventually(|| async {
        daemon.core.check_now(library.clone()).await.unwrap();
        let status = daemon.core.account_status(library.clone()).await.unwrap();
        status.out_of_reach == Some(types::OutOfReach::NoAccess)
    })
    .await;
    assert_eq!(fs::read_to_string(folder.join("c.txt")).unwrap(), "gamma");

    publish(&world);
    until_writing(&daemon, &library, Writing::Possible).await;
    until_state(&daemon, &library, AccountState::UpToDate).await;
    assert_eq!(fs::read_to_string(folder.join("c.txt")).unwrap(), "gamma");
    assert_eq!(changes(&world), ["new mine.txt"]);
    daemon.stop().await;
}

/// Whether the drive was asked to change anything.
async fn nothing_reaches(world: &World, daemon: &Daemon, library: &str, drive: &str) {
    for _ in 0..2 {
        until_read_again(world, daemon, library, drive).await;
    }
    assert_eq!(changes(world), Vec::<String>::new());
}

/// Two libraries of one account: each has its own files in its own folder, and one that takes no changes says nothing of the
/// other.
#[tokio::test(flavor = "multi_thread")]
async fn two_libraries_sync_side_by_side() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| {
        script.sites = Ok(());
        let files = vec![root(), script.put("D1", "ROOT", "house.txt", "a plan")];
        let page = DeltaReply::Last(files, "drawn");
        script.delta_of.insert((DRAWINGS, ""), page);
        let columns = json!({ "value": [{ "name": "Project", "required": false }] });
        let path = format!("drives/{DRAWINGS}/list/columns");
        script.answers.insert(path, (200, columns));
    });
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (plans, of_plans) = synced(&world, &daemon, &account).await;
    let of_drawings = world.home().join("Drawings");
    let drawings = add(&daemon, &account, DRAWINGS).await;
    set_up_at(&daemon, &drawings, &of_drawings).await;
    let house = of_drawings.join("house.txt");
    assert_eq!(fs::read_to_string(&house).unwrap(), "a plan");
    assert!(!of_drawings.join("c.txt").exists());
    assert!(!of_plans.join("house.txt").exists());
    if cfg!(unix) {
        until_can_be_written(&of_plans.join("c.txt"), false).await;
        until_can_be_written(&house, true).await;
    }

    // What comes to one of them comes to that one alone.
    world.microsoft.script(|script| {
        let files = vec![script.put("D2", "ROOT", "garden.txt", "another")];
        let page = DeltaReply::Last(files, "drawn more");
        script.delta_of.insert((DRAWINGS, "drawn"), page);
    });
    let garden = of_drawings.join("garden.txt");
    eventually(|| async {
        daemon.core.check_now(drawings.clone()).await.unwrap();
        garden.exists()
    })
    .await;
    until_read_again(&world, &daemon, &plans, PLANS).await;
    assert!(!of_plans.join("garden.txt").exists());

    // One ends, and the other goes on.
    daemon.core.stop_library(&plans).await.unwrap();
    until_read_again(&world, &daemon, &drawings, DRAWINGS).await;
    until_state(&daemon, &drawings, AccountState::UpToDate).await;
    assert_eq!(fs::read_to_string(of_plans.join("c.txt")).unwrap(), "gamma");
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// A folder that already holds files is merged with a library: both versions of what differs stay, and what only the user has
/// goes up.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_files_is_merged_with_a_library() {
    let world = world_with_a_file().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let folder = world.home().join("Mine");
    private_folder(&folder);
    fs::write(folder.join("c.txt"), "my own").unwrap();
    fs::write(folder.join("only here.txt"), "stays").unwrap();
    let library = add(&daemon, &account, PLANS).await;
    set_up_at(&daemon, &library, &folder).await;
    until_writing(&daemon, &library, Writing::Possible).await;
    eventually(|| async {
        daemon.core.check_now(library.clone()).await.unwrap();
        let all = changes(&world);
        all.contains(&"new only here.txt".to_owned())
    })
    .await;
    let held: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| fs::read_to_string(path).unwrap_or_default())
        .collect();
    for content in ["my own", "gamma", "stays"] {
        assert!(held.contains(&content.to_owned()), "{content}: {held:?}");
    }
    // The site's own version is as it was: nothing was written over it, and nothing deleted.
    let done = changes(&world);
    assert!(done.iter().all(|one| one.starts_with("new ")), "{done:?}");
    daemon.stop().await;
}

/// Signing out ends the engines of the libraries too. Every file stays, can be written to, and nothing the user does in the
/// folder later reaches the site.
#[tokio::test(flavor = "multi_thread")]
async fn signing_out_ends_a_library_that_syncs() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (_, folder) = synced(&world, &daemon, &account).await;
    let file = folder.join("c.txt");
    if cfg!(unix) {
        until_can_be_written(&file, false).await;
    }
    let result = sign_out(&mut daemon, &account, WhenStoreUnreachable::Defer).await;
    assert_eq!(result, SignOutResult::Ok);
    assert_eq!(
        daemon.core.list_libraries().await.unwrap(),
        [] as [asya_drive_core::sites::LibrarySummary; 0]
    );
    until_can_be_written(&file, true).await;
    let is_empty = |value: &Value| value.as_array().is_none_or(Vec::is_empty);
    eventually(|| {
        let file = world.account_file_json();
        let is_over =
            is_empty(&file["leaving_folders"]) && is_empty(&file["pending_database_deletions"]);
        std::future::ready(is_over)
    })
    .await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "gamma");
    let before = reads(&world, PLANS);
    fs::remove_file(&file).unwrap();
    fs::write(folder.join("mine.txt"), "made here").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(reads(&world, PLANS), before);
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// Everybody who uses a site loses what is deleted there, so far fewer files than in the user's own drive stop a library and
/// ask: here 21 of 120, which is below the usual limit.
#[tokio::test(flavor = "multi_thread")]
async fn fewer_deletions_stop_a_library() {
    let world = world_with_a_file().await;
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let name = |n: usize| format!("{n:03}.txt");
    world.microsoft.script(|script| {
        let files = (0..120).map(|n| script.put(&format!("N{n}"), "ROOT", &name(n), "text"));
        let mut files: Vec<_> = files.collect();
        files.insert(0, root());
        files.push(script.put("F3", "ROOT", "c.txt", "gamma"));
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let (library, folder) = synced(&world, &daemon, &account).await;
    fs::write(folder.join("new.txt"), "made here").unwrap();
    until_writing(&daemon, &library, Writing::Possible).await;
    until_state(&daemon, &library, AccountState::UpToDate).await;
    let before = changes(&world);

    for n in 0..21 {
        fs::remove_file(folder.join(name(n))).unwrap();
    }
    eventually(|| async {
        daemon.core.check_now(library.clone()).await.unwrap();
        let status = daemon.core.account_status(library.clone()).await.unwrap();
        status.state == AccountState::SafetyStop
    })
    .await;
    let stop = daemon.core.safety_stops(library.clone()).await.unwrap();
    assert_eq!(stop[0].count, 21);
    assert_eq!(changes(&world), before);
    daemon.stop().await;
}

/// The programs are removed: nobody could give the files of a library their write permission back later. They stay so, and
/// nothing goes to the site.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_files_can_be_written_to_after_the_programs_are_removed() {
    let world = world_with_a_file().await;
    world.microsoft.script(|script| script.sites = Ok(()));
    wants_a_column(&world, true);
    let mut daemon = world.core().await;
    let account = sign_in(&world, &mut daemon, Account::Work).await;
    let (library, folder) = synced(&world, &daemon, &account).await;
    let file = folder.join("c.txt");
    until_can_be_written(&file, false).await;
    nothing_reaches(&world, &daemon, &library, PLANS).await;
    let done = daemon.core.make_ready_for_removal(0).await.unwrap();
    assert!(done.done && done.folders.is_empty(), "{done:?}");
    let is_read_only = || fs::metadata(&file).unwrap().permissions().readonly();
    assert!(!is_read_only());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!is_read_only());
    assert_eq!(fs::read_to_string(&file).unwrap(), "gamma");
    daemon.stop().await;

    // Installed again, the library goes on as before.
    let daemon = world.core().await;
    until_can_be_written(&file, false).await;
    nothing_reaches(&world, &daemon, &library, PLANS).await;
    daemon.stop().await;
}
