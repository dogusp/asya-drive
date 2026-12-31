//! `SharePoint` libraries over a real bus: a library's id where an account's is taken, the arguments' bounds, lists that
//! go on, adding and stopping, and a daemon that has none of it.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

use std::sync::Arc;

use asya_drive_ipc::{
    BUS_NAME, DaemonInterface, DaemonProxy, serve,
    testing::{FakeAccount, FakeBackend, FakeLibraries, FakeLibrary, FakeState},
    types::{
        Access, AccountDetails, AccountKind, AccountState, AccountStatus, AccountStorage,
        AccountSummary, AddLibraryAnswer, AddResult, AddressAnswer, AddressLeadsTo, FoundLibrary,
        FoundSite, LibraryHere, OutOfReach, PASTED_ADDRESS_MAX, PermissionAccess, SiteLibraryPage,
        SitePage, SitesAccessAnswer, SitesReason, SitesTrouble, StartFolder, StorageLevel, Writing,
    },
};
use asya_drive_test_bus::TestBus;

const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";
const LIBRARY: &str = "000000000000000000000000000000a1";
const NEXT: &str = "000000000000000000000000000000b2";
const SITE: &str = "example.sharepoint.com,1,2";
const FOLDER: &str = "/home/ada/Example/Marketing - Documents";

fn account() -> FakeAccount {
    FakeAccount {
        summary: AccountSummary {
            id: ACCOUNT.to_owned(),
            name: "Work".to_owned(),
            provider: "onedrive".to_owned(),
            kind: AccountKind::Work,
            email: "ada@example.com".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
        },
        status: AccountStatus::new(AccountState::UpToDate, "ada@example.com".to_owned()),
        storage: AccountStorage {
            used: None,
            total: None,
            level: StorageLevel::Normal,
            updated_at: None,
            checking: false,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        },
        details: AccountDetails {
            client_id: "ad35f57e-0000-0000-0000-000000000000".to_owned(),
            builtin_client_id: true,
            path: None,
        },
    }
}

fn library() -> FakeLibrary {
    let library = FakeLibrary::new(LIBRARY, &account(), "Marketing", "Documents");
    library.in_folder(FOLDER, AccountState::Waiting)
}

/// A daemon serving a fake core on a private bus.
async fn daemon() -> (TestBus, Arc<FakeBackend>) {
    let bus = TestBus::builder().start_or_fail();
    let connection = bus.connect().await.unwrap();
    let fake = Arc::new(FakeBackend::new(FakeState {
        accounts: vec![account()],
        libraries: FakeLibraries {
            list: vec![library()],
            ..FakeLibraries::default()
        },
        ..FakeState::default()
    }));
    let registration = serve(&connection, DaemonInterface::with_fake("1", fake.clone()))
        .await
        .unwrap();
    std::mem::forget(registration);
    (bus, fake)
}

async fn proxy(client: &zbus::Connection) -> DaemonProxy<'static> {
    #[expect(
        clippy::disallowed_methods,
        reason = "tests the daemon's own interface, on a private bus"
    )]
    let proxy = DaemonProxy::new(client, BUS_NAME).await.unwrap();
    proxy
}

/// The name the daemon refused a call under, without the common beginning.
fn refusal<T: std::fmt::Debug>(result: zbus::Result<T>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, _, _)) => {
            let name = name.to_string();
            let own = name.strip_prefix(asya_drive_ipc::ERROR_PREFIX);
            own.unwrap_or_else(|| panic!("{name}")).to_owned()
        }
        other => panic!("{other:?}"),
    }
}

/// What a client of 1.0.0 sees of a library: nothing. Whoever knows its id gets its status like an account's.
#[tokio::test]
async fn a_library_is_no_account_and_answers_like_one() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    assert_eq!(proxy.list_accounts().await.unwrap(), [account().summary]);
    let listed = proxy.list_libraries().await.unwrap();
    assert_eq!(listed, [library().summary]);
    assert_eq!(listed[0].name(), "Marketing - Documents");
    assert_eq!(listed[0].account, ACCOUNT);

    {
        let status = &mut fake.state().libraries.list[0].shown.status;
        status.out_of_reach = Some(OutOfReach::NoAccess);
        status.paused_with_account = Some(true);
    }
    let status = proxy.account_status(LIBRARY).await.unwrap();
    assert_eq!(status.out_of_reach, Some(OutOfReach::NoAccess));
    assert_eq!(status.paused_with_account, Some(true));
    assert_eq!(status.waits_for_account, None);
    let details = proxy.account_details(LIBRARY).await.unwrap();
    assert_eq!(details.path.as_deref(), Some(FOLDER));
    proxy.pause(LIBRARY).await.unwrap();
    proxy.sync_progress(LIBRARY).await.unwrap();
    proxy.conflicts(LIBRARY, 0, 1).await.unwrap();

    // What only an account has is refused, and what only a library has.
    let refused = [
        refusal(proxy.account_storage(LIBRARY).await),
        refusal(proxy.reauthenticate_account(LIBRARY).await),
        refusal(proxy.sign_out(LIBRARY, "refuse").await),
        refusal(proxy.sites_access(LIBRARY, false).await),
        refusal(proxy.add_library(LIBRARY, "b!abc", "", "").await),
        refusal(proxy.library_details(ACCOUNT).await),
        refusal(proxy.stop_library(ACCOUNT).await),
        refusal(proxy.cancel_library(ACCOUNT).await),
        refusal(proxy.try_writing_again(ACCOUNT).await),
        refusal(proxy.dismiss_read_only(ACCOUNT).await),
    ];
    assert_eq!(refused, ["InvalidArgument"; 10]);
}

#[tokio::test]
async fn arguments_are_checked_before_the_core_sees_them() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    for id in ["", "x", "../../etc", &ACCOUNT.to_uppercase()] {
        let refused = [
            refusal(proxy.library_details(id).await),
            refusal(proxy.sites_access(id, true).await),
            refusal(proxy.begin_permission(id, "sites").await),
            refusal(proxy.find_sites(id, "", "").await),
            refusal(proxy.site_libraries(id, SITE, "").await),
            refusal(proxy.look_at_address(id, "https://example.com").await),
            refusal(proxy.library_shortcuts(id).await),
            refusal(proxy.add_library(id, "b!abc", "", "").await),
            refusal(proxy.stop_library(id).await),
            refusal(proxy.cancel_library(id).await),
            refusal(proxy.try_writing_again(id).await),
            refusal(proxy.dismiss_read_only(id).await),
        ];
        assert_eq!(refused, ["UnknownAccount"; 12], "{id}");
    }
    let long = "a".repeat(PASTED_ADDRESS_MAX + 1);
    let refused = [
        refusal(proxy.begin_permission(ACCOUNT, "everything").await),
        refusal(proxy.begin_permission(ACCOUNT, "unknown").await),
        refusal(proxy.begin_permission(ACCOUNT, "").await),
        refusal(proxy.find_sites(ACCOUNT, &long, "").await),
        // How a list goes on is a word of the daemon's, never an address.
        refusal(
            proxy
                .find_sites(ACCOUNT, "", "https://example.com/?a")
                .await,
        ),
        refusal(proxy.site_libraries(ACCOUNT, "", "").await),
        refusal(proxy.site_libraries(ACCOUNT, "a b", "").await),
        refusal(proxy.site_libraries(ACCOUNT, SITE, "x").await),
        refusal(proxy.add_library(ACCOUNT, "", "", "").await),
        refusal(proxy.add_library(ACCOUNT, "a\nb", "", "").await),
        refusal(proxy.add_library(ACCOUNT, "b!abc", "", "Plans").await),
        refusal(proxy.add_library(ACCOUNT, "b!abc", "01A", &long).await),
    ];
    assert_eq!(refused, ["InvalidArgument"; 12]);
    let refused = proxy.add_library(ACCOUNT, "b!abc", "a b", "Plans").await;
    assert_eq!(refusal(refused), "UnknownFolder");
    // Too long for an address: that is an answer, and nobody is asked.
    let answer = proxy.look_at_address(ACCOUNT, &long).await.unwrap();
    assert_eq!(answer, AddressAnswer::new(AddressLeadsTo::NotSharepoint));
    assert_eq!(fake.state().calls, Vec::<String>::new());
}

#[tokio::test]
async fn sites_are_found_page_by_page_and_a_trouble_is_an_answer() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let site = |name: &str| FoundSite {
        id: SITE.to_owned(),
        name: name.to_owned(),
        address: Some("https://example.sharepoint.com/sites/marketing".to_owned()),
    };
    let first = SitePage {
        sites: vec![site("Marketing")],
        next: Some(NEXT.to_owned()),
        trouble: None,
    };
    let second = SitePage {
        sites: vec![site("Market\u{202e} research")],
        ..SitePage::default()
    };
    let refused = PermissionAccess {
        access: Access::AdminApproval,
        own_client: false,
        consent_address: Some("https://login.microsoftonline.com/x/adminconsent".to_owned()),
        details: None,
    };
    let in_the_way = SitePage {
        trouble: Some(SitesTrouble {
            permission: Some(refused.clone()),
            ..SitesTrouble::new(SitesReason::Permission)
        }),
        ..SitePage::default()
    };
    let libraries = SiteLibraryPage {
        libraries: vec![FoundLibrary {
            drive: "b!abc".to_owned(),
            name: "Documents".to_owned(),
            address: None,
            added: Some(LibraryHere {
                library: LIBRARY.to_owned(),
                path: Some(FOLDER.to_owned()),
            }),
            also_with: Some(vec!["Grace's work".to_owned()]),
        }],
        ..SiteLibraryPage::default()
    };
    {
        let mut state = fake.state();
        let known = &mut state.libraries;
        known.sites.insert("market".to_owned(), first.clone());
        let goes_on = format!("market|{NEXT}");
        known.sites.insert(goes_on, second.clone());
        known.sites.insert(String::new(), in_the_way.clone());
        known.of_site.insert(SITE.to_owned(), libraries.clone());
        known.access = SitesAccessAnswer {
            access: Some(refused),
            trouble: None,
        };
    }
    let page = proxy.find_sites(ACCOUNT, "market", "").await.unwrap();
    assert_eq!(page, first);
    let page = proxy.find_sites(ACCOUNT, "market", NEXT).await.unwrap();
    assert_eq!(page, second);
    let page = proxy.find_sites(ACCOUNT, "", "").await.unwrap();
    assert_eq!(page, in_the_way);
    let page = proxy.site_libraries(ACCOUNT, SITE, "").await.unwrap();
    assert_eq!(page, libraries);
    let access = proxy.sites_access(ACCOUNT, true).await.unwrap();
    assert_eq!(access, fake.state().libraries.access);
    // Every question names its caller: what goes on is that one's only.
    let me = client.unique_name().unwrap().to_string();
    let callers = fake.state().callers[..4].to_vec();
    assert_eq!(callers, vec![Some(me); 4]);
}

#[tokio::test]
async fn a_library_is_added_tried_again_and_stopped() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let answer = proxy.add_library(ACCOUNT, "b!abc", "01A", "Plans").await;
    let expected = AddLibraryAnswer {
        result: Some(AddResult::Added),
        library: Some(FakeLibraries::NEW.to_owned()),
        trouble: None,
    };
    assert_eq!(answer.unwrap(), expected);
    let details = proxy.library_details(FakeLibraries::NEW).await.unwrap();
    let folder = StartFolder {
        id: "01A".to_owned(),
        name: Some("Plans".to_owned()),
    };
    assert_eq!(details.starts_with, Some(folder));
    let listed = proxy.list_libraries().await.unwrap();
    assert_eq!(listed.len(), 2);
    assert!(!listed[1].setup_finished);

    {
        let known = &mut fake.state().libraries.list[0];
        known.summary.read_only = true;
        known.details.writing = Writing::CheckOut;
        known.details.read_only_news = Some(true);
    }
    let details = proxy.library_details(LIBRARY).await.unwrap();
    assert_eq!(details.read_only_news, Some(true));
    proxy.dismiss_read_only(LIBRARY).await.unwrap();
    let details = proxy.library_details(LIBRARY).await.unwrap();
    assert_eq!(details.read_only_news, None);
    assert_eq!(details.writing, Writing::CheckOut);
    proxy.try_writing_again(LIBRARY).await.unwrap();
    let details = proxy.library_details(LIBRARY).await.unwrap();
    assert_eq!(details.writing, Writing::NotKnown);
    assert!(!proxy.list_libraries().await.unwrap()[0].read_only);

    // Only the one whose setup isn't finished can be given up.
    assert!(!proxy.cancel_library(LIBRARY).await.unwrap());
    assert!(proxy.cancel_library(&listed[1].id).await.unwrap());
    let left = proxy.list_libraries().await.unwrap();
    assert_eq!((left.len(), left[0].id.as_str()), (1, LIBRARY));

    proxy.stop_library(LIBRARY).await.unwrap();
    assert_eq!(refusal(proxy.stop_library(LIBRARY).await), "UnknownAccount");
    assert_eq!(
        proxy.list_libraries().await.unwrap(),
        [] as [asya_drive_ipc::types::LibrarySummary; 0]
    );
}

#[tokio::test]
async fn a_daemon_without_libraries_says_so() {
    let (bus, fake) = daemon().await;
    fake.state().libraries.unsupported = true;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    assert_eq!(refusal(proxy.list_libraries().await), "NotSupported");
    let refused = proxy.look_at_address(ACCOUNT, "https://example.com").await;
    assert_eq!(refusal(refused), "NotSupported");
    // Everything else goes on.
    assert_eq!(proxy.list_accounts().await.unwrap().len(), 1);
}
