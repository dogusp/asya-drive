//! `SharePoint` libraries below an account (ARCHITECTURE §5, "SharePoint libraries"): found with and without the
//! permission to look for sites, added once, kept over a restart, lost and found again, and ended alone or with their
//! account. Against a fake Microsoft (`common`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use asya_drive_core::sites::{
    Access, AddedLibrary, AddressLeadsTo, OutOfReach, Permission, SitesError, StartsWith, Writing,
};
use asya_drive_ipc::{
    Backend as _, DaemonError,
    types::{AccountState, SignOutResult, SignOutStep, TreeProblem, WhenStoreUnreachable},
};
use common::{Account, Daemon, KeyringState, World, caller, eventually};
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
    let added = daemon.core.add_library(&caller(1), account, drive, None);
    match added.await.unwrap() {
        AddedLibrary::New(id) => id,
        other => panic!("not added: {other:?}"),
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
    assert!(daemon.core.list_libraries().await.unwrap().is_empty());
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
    assert!(daemon.core.list_libraries().await.unwrap().is_empty());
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
