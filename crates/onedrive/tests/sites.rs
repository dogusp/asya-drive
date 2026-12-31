//! Looking for `SharePoint` sites and their libraries, against a fake Graph that takes the token with the
//! permission for sites where it is needed, and the account's own everywhere else. What a file's publication is and
//! checking one in are here too, as far as Graph's answers word for word matter; `writing.rs` has the rest.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

mod common;

use std::time::Duration;

use asya_drive_onedrive::{
    BrowserSignInOptions, CheckedIn, DriveId, Error, Found, Graph, ItemId, ItemName, LibrariesFrom,
    LibraryFolder, LibraryPlace, PublicationLevel, RequiredColumns, SCOPES, SharePointAddress,
    SiteId, SitesFrom, SitesProblem, WriteRefusal,
};
use common::{
    Account, AuthorizeRequest, FakeMicrosoft, Rotations, TOKEN_PATH, fixture, json, token_fixture,
};
use wiremock::matchers::{body_string_contains, header, method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// The account's own access token, and the one for looking for sites.
const OWN: &str = "fake-access-token-1";
const FOR_SITES: &str = "fake-sites-token";

const SITE: &str = "contoso.sharepoint.com,11111111-aaaa-4aaa-8aaa-000000000001,22222222-bbbb-4bbb-8bbb-000000000001";
const LIBRARY: &str = "b!LiBrArY0000000000000000000000000000000000000000000000000000000001";

async fn signed_in(account: Account) -> (FakeMicrosoft, Graph, Rotations) {
    let fake = FakeMicrosoft::start().await;
    let (session, rotations) = fake.signed_in_session(account).await;
    (fake, Graph::new(session), rotations)
}

/// The token endpoint answers a request for the permission for sites, and only such a one.
async fn on_sites_token(fake: &FakeMicrosoft, answer: ResponseTemplate, times: u64) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("Sites.Read.All"))
        .respond_with(answer)
        .up_to_n_times(times)
        .expect(times)
        .mount(&fake.server)
        .await;
}

fn sites_token(fake: &FakeMicrosoft) -> ResponseTemplate {
    json(
        200,
        &token_fixture("token-sites.json", &fake.client_id(), Account::Work),
    )
}

fn refusal(code: &str, number: u32) -> ResponseTemplate {
    json(
        400,
        &serde_json::json!({
            "error": code,
            "error_description": format!("AADSTS{number}: a message"),
            "error_codes": [number],
        })
        .to_string(),
    )
}

fn graph_error(status: u16, code: &str) -> ResponseTemplate {
    json(
        status,
        &serde_json::json!({ "error": { "code": code, "message": "a message" } }).to_string(),
    )
}

/// A page with its links on the fake Graph.
fn page(fake: &FakeMicrosoft, name: &str) -> ResponseTemplate {
    let graph = format!("{}/v1.0/", fake.server.uri());
    json(200, &fixture(name).replace("__GRAPH__", &graph))
}

fn address(text: &str) -> SharePointAddress {
    SharePointAddress::parse(text).unwrap()
}

/// How many requests reached Graph.
async fn graph_requests(fake: &FakeMicrosoft) -> usize {
    let received = fake.server.received_requests().await.unwrap();
    received
        .iter()
        .filter(|request| request.url.path().starts_with("/v1.0/"))
        .count()
}

#[tokio::test]
async fn followed_sites_are_listed_page_by_page_with_a_token_of_their_own() {
    let (fake, graph, rotations) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/followedSites"))
        .and(query_param("$skiptoken", "fake-page-2"))
        .and(header(
            "authorization",
            format!("Bearer {FOR_SITES}").as_str(),
        ))
        .respond_with(json(200, r#"{"value":[]}"#))
        .expect(1)
        .mount(&fake.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/followedSites"))
        .and(query_param(
            "$select",
            "id,displayName,name,webUrl,isPersonalSite",
        ))
        .and(header(
            "authorization",
            format!("Bearer {FOR_SITES}").as_str(),
        ))
        .respond_with(page(&fake, "sites-followed.json"))
        .expect(1)
        .mount(&fake.server)
        .await;

    let first = graph.sites_page(SitesFrom::Followed).await.unwrap();
    // Not the personal one, nor the one without an id.
    let names: Vec<&str> = first.sites.iter().map(|site| site.name.as_str()).collect();
    assert_eq!(names, ["Plans & Drawings", "team-two"]);
    assert_eq!(first.sites[0].id.as_str(), SITE);
    assert_eq!(
        first.sites[0].address.as_deref(),
        Some("https://contoso.sharepoint.com/sites/plans")
    );
    let next = first.next.unwrap();
    let last = graph.sites_page(SitesFrom::Link(&next)).await.unwrap();
    assert!(last.sites.is_empty() && last.next.is_none());

    // The refresh token that came with it is the account's next one, and its own access token stays.
    assert_eq!(rotations.seen(), ["fake-refresh-token-sites"]);
    let own = graph.session().access_token().await.unwrap();
    assert_eq!(own.expose_secret(), OWN);
}

#[tokio::test]
async fn a_search_sends_the_words_as_one_value() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/sites"))
        .and(query_param("search", "plans & 50% + more#"))
        .and(header(
            "authorization",
            format!("Bearer {FOR_SITES}").as_str(),
        ))
        .respond_with(json(
            200,
            &format!(r#"{{"value":[{{"id":"{SITE}","displayName":"Plans"}}]}}"#),
        ))
        .expect(1)
        .mount(&fake.server)
        .await;
    let found = graph
        .sites_page(SitesFrom::Search("  plans & 50% + more# "))
        .await
        .unwrap();
    assert_eq!(found.sites.len(), 1);
    assert_eq!(found.sites[0].address, None);

    let nothing = graph.sites_page(SitesFrom::Search(" \t")).await.unwrap();
    assert_eq!(nothing.sites, [] as [asya_drive_onedrive::Site; 0]);
    assert_eq!(graph_requests(&fake).await, 1);
}

#[tokio::test]
async fn a_refusal_says_who_can_help_and_is_kept() {
    for (code, number, problem) in [
        ("invalid_grant", 65001, SitesProblem::ConsentMissing),
        ("invalid_grant", 90094, SitesProblem::AdminApproval),
        ("invalid_scope", 70011, SitesProblem::NotRegistered),
        ("invalid_grant", 53003, SitesProblem::Blocked),
    ] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        on_sites_token(&fake, refusal(code, number), 1).await;
        fake.on_graph("me/drive", OWN, json(200, &fixture("drive-quota.json")))
            .await;
        for _ in 0..2 {
            let error = graph.sites_page(SitesFrom::Followed).await.unwrap_err();
            let Error::SitesPermission { problem: said, .. } = &error else {
                panic!("{number}: {error:?}");
            };
            assert_eq!(*said, problem, "{number}");
            assert!(error.code().starts_with("sites_"), "{number}");
            assert!(!error.to_string().contains("a message"), "{number}");
            assert!(error.details_text().unwrap().contains(&number.to_string()));
        }
        // It is no trouble of the account.
        assert!(!graph.session().is_stopped().await, "{number}");
        graph.quota().await.unwrap();
        assert_eq!(graph_requests(&fake).await, 1, "{number}");
    }
}

#[tokio::test]
async fn a_refusal_is_asked_about_again_when_the_user_checks() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, refusal("invalid_grant", 90094), 1).await;
    assert!(graph.sites_page(SitesFrom::Followed).await.is_err());
    // The administrator approved it meanwhile.
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let renewed = token_fixture("token-refreshed.json", &fake.client_id(), Account::Work);
    fake.on_refresh(json(200, &renewed), 1).await;
    fake.on_graph("me/followedSites", FOR_SITES, json(200, r#"{"value":[]}"#))
        .await;
    graph.session().refresh_now().await.unwrap();
    graph.sites_page(SitesFrom::Followed).await.unwrap();
}

#[tokio::test]
async fn a_token_that_grants_less_is_not_used() {
    let (fake, graph, rotations) = signed_in(Account::Work).await;
    // Microsoft answers with what the account agreed to before.
    let less = token_fixture("token-refreshed.json", &fake.client_id(), Account::Work);
    on_sites_token(&fake, json(200, &less), 1).await;
    let refused = graph.sites_page(SitesFrom::Followed).await;
    assert!(
        matches!(
            refused,
            Err(Error::SitesPermission {
                problem: SitesProblem::ConsentMissing,
                details: None
            })
        ),
        "{refused:?}"
    );
    assert_eq!(graph_requests(&fake).await, 0);
    // The refresh token in that answer counts all the same.
    assert_eq!(rotations.seen(), ["fake-refresh-token-2"]);
}

#[tokio::test]
async fn a_personal_account_is_told_without_asking_microsoft() {
    let (fake, graph, _) = signed_in(Account::Personal).await;
    let site = address("https://contoso.sharepoint.com/sites/plans");
    let before = fake.server.received_requests().await.unwrap().len();
    let personal = |error: &Error| {
        matches!(
            error,
            Error::SitesPermission {
                problem: SitesProblem::PersonalAccount,
                ..
            }
        )
    };
    assert!(personal(
        &graph.sites_page(SitesFrom::Followed).await.unwrap_err()
    ));
    assert!(personal(&graph.site_at(&site).await.unwrap_err()));
    let after = fake.server.received_requests().await.unwrap().len();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_token_graph_refuses_is_replaced_once_and_the_sign_in_stays() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 2).await;
    fake.on_graph(
        "me/followedSites",
        FOR_SITES,
        graph_error(401, "InvalidAuthenticationToken"),
    )
    .await;
    let refused = graph.sites_page(SitesFrom::Followed).await;
    assert!(
        matches!(
            &refused,
            Err(Error::SitesPermission {
                problem: SitesProblem::Blocked,
                details: Some(details),
            }) if details.http_status == Some(401)
        ),
        "{refused:?}"
    );
    assert_eq!(graph_requests(&fake).await, 2);
    assert!(!graph.session().is_stopped().await);
    let own = graph.session().access_token().await.unwrap();
    assert_eq!(own.expose_secret(), OWN);
    // Graph took neither, and no message about that may show the last one, nor the account's own.
    let held = graph.session().held_access_tokens();
    let held: Vec<&str> = held
        .iter()
        .map(asya_drive_onedrive::AccessToken::expose_secret)
        .collect();
    assert_eq!(held, [OWN, FOR_SITES]);
}

#[tokio::test]
async fn a_link_off_graph_and_a_page_without_an_end_are_refused() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let own_link = format!(
        "{}/v1.0/me/followedSites?$skiptoken=again",
        fake.server.uri()
    );
    let with_next = |next: &str| {
        json(
            200,
            &format!(r#"{{"value":[],"@odata.nextLink":"{next}"}}"#),
        )
    };
    Mock::given(method("GET"))
        .and(path("/v1.0/me/followedSites"))
        .respond_with(with_next("https://evil.example/v1.0/me/followedSites"))
        .up_to_n_times(1)
        .mount(&fake.server)
        .await;
    let result = graph.sites_page(SitesFrom::Followed).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );

    fake.on_graph("me/followedSites", FOR_SITES, with_next(&own_link))
        .await;
    let next = graph.sites_page(SitesFrom::Followed).await.unwrap().next;
    let result = graph.sites_page(SitesFrom::Link(&next.unwrap())).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_site_is_found_by_its_address() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    fake.on_graph(
        "sites/contoso.sharepoint.com:/sites/plans",
        FOR_SITES,
        json(200, &fixture("site.json")),
    )
    .await;
    fake.on_graph(
        "sites/contoso.sharepoint.com",
        FOR_SITES,
        json(200, &format!(r#"{{"id":"{SITE}"}}"#)),
    )
    .await;
    for (name, answer) in [
        ("gone", graph_error(404, "itemNotFound")),
        ("closed", graph_error(403, "accessDenied")),
    ] {
        let site = format!("sites/contoso.sharepoint.com:/sites/{name}");
        fake.on_graph(&site, FOR_SITES, answer).await;
    }

    let at = async |text: &str| graph.site_at(&address(text)).await.unwrap();
    let Found::There(site) =
        at("https://contoso.sharepoint.com/sites/plans/Shared%20Documents").await
    else {
        panic!("not found");
    };
    assert_eq!(
        (site.id.as_str(), site.name.as_str()),
        (SITE, "Plans & Drawings")
    );
    // The root site may have no title.
    let Found::There(root) = at("https://contoso.sharepoint.com/").await else {
        panic!("not found");
    };
    assert_eq!(root.name, "contoso.sharepoint.com");
    assert_eq!(
        at("https://contoso.sharepoint.com/sites/gone").await,
        Found::Nothing
    );
    assert_eq!(
        at("https://contoso.sharepoint.com/sites/closed").await,
        Found::NoAccess
    );
    let before = graph_requests(&fake).await;
    for elsewhere in [
        "https://contoso.sharepoint.com/:f:/s/plans/Abc?e=1",
        "https://contoso-my.sharepoint.com/personal/user_contoso_example",
    ] {
        assert_eq!(at(elsewhere).await, Found::SomethingElse);
    }
    assert_eq!(graph_requests(&fake).await, before);
}

#[tokio::test]
async fn a_sites_libraries_need_no_other_permission() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let encoded = SITE.replace(',', "%2C");
    fake.on_graph(
        &format!("sites/{encoded}/drives"),
        OWN,
        json(200, &fixture("site-drives.json")),
    )
    .await;
    let site = SiteId::new(SITE).unwrap();
    let page = graph
        .libraries_page(LibrariesFrom::Site(&site))
        .await
        .unwrap();
    // Not the OneDrive, nor the one without an id; a library without a name has the one in its address.
    let names: Vec<&str> = (page.libraries.iter())
        .map(|library| library.name.as_str())
        .collect();
    assert_eq!(names, ["Documents", "Old drawings"]);
    assert_eq!(page.libraries[0].drive.as_str(), LIBRARY);
    assert_eq!(
        page.libraries[0].site_in_address().as_deref(),
        Some("plans")
    );
    assert_eq!(page.next, None);
}

#[tokio::test]
async fn a_library_is_found_by_its_address_without_the_permission() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let text = "https://contoso.sharepoint.com/sites/plans/Shared%20Documents";
    // Microsoft's own encoding: base64url of the address, without padding, after `u!`.
    let token = {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
    };
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/shares/u!{token}/driveItem")))
        .and(query_param(
            "$select",
            "id,name,root,folder,parentReference",
        ))
        .and(header("authorization", format!("Bearer {OWN}").as_str()))
        .respond_with(json(200, &fixture("share-item.json")))
        .expect(1)
        .mount(&fake.server)
        .await;
    fake.on_graph(
        &format!("drives/{LIBRARY}"),
        OWN,
        json(200, &fixture("drive-library.json")),
    )
    .await;
    let found = graph
        .library_at(&address(&format!("{text}/Forms/AllItems.aspx?viewid=1")))
        .await
        .unwrap();
    let Found::There(LibraryPlace {
        library, folder, ..
    }) = found
    else {
        panic!("{found:?}");
    };
    assert_eq!(folder, None);
    assert_eq!(library.drive.as_str(), LIBRARY);
    assert_eq!(library.name, "Documents");
    // Looking at a link accepts nothing.
    let received = fake.server.received_requests().await.unwrap();
    assert!(
        received
            .iter()
            .all(|request| !request.headers.contains_key("prefer"))
    );
}

/// Where any pasted address leads when Graph answers `item` to it.
async fn led_to(fake: &FakeMicrosoft, graph: &Graph, item: &str) -> Found<LibraryPlace> {
    Mock::given(method("GET"))
        .and(path_regex("^/v1.0/shares/u![A-Za-z0-9_-]+/driveItem$"))
        .respond_with(json(200, item))
        .up_to_n_times(1)
        .mount(&fake.server)
        .await;
    graph
        .library_at(&address("https://contoso.sharepoint.com/:f:/s/plans/Abc"))
        .await
        .unwrap()
}

fn folder_of(found: Found<LibraryPlace>) -> Option<LibraryFolder> {
    match found {
        Found::There(place) => place.folder,
        other => panic!("{other:?}"),
    }
}

fn names(path: Option<&[ItemName]>) -> Option<Vec<&str>> {
    path.map(|path| path.iter().map(ItemName::as_str).collect())
}

#[tokio::test]
async fn an_address_of_a_folder_says_which_folder() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let library = json(200, &fixture("drive-library.json"));
    fake.on_graph(&format!("drives/{LIBRARY}"), OWN, library)
        .await;
    let found = led_to(&fake, &graph, &fixture("share-folder.json")).await;
    let folder = folder_of(found).unwrap();
    assert_eq!(folder.id.as_str(), "01AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA3");
    assert_eq!(folder.name.as_ref().map(ItemName::as_str), Some("Floor 1"));
    assert_eq!(
        names(folder.path.as_deref()),
        Some(vec!["Old & new", "Floor 1"])
    );
    // The share and the library: nothing else is asked.
    assert_eq!(graph_requests(&fake).await, 2);

    // A file, whose folder Graph names by its id alone.
    let item = |id: &str, rest: &str| {
        format!(r#"{{"id":"{id}","parentReference":{{"driveId":"{LIBRARY}"{rest}"#)
    };
    let in_folder = |parent: &str| {
        let file = item("X", &format!(r#","id":"{parent}"}}"#));
        format!(r#"{file},"name":"a.txt","file":{{}}}}"#)
    };
    let plans = item("P", r#","id":"R","path":"/drives/x/root:"}"#);
    let plans = format!(r#"{plans},"name":"Plans","folder":{{}}}}"#);
    fake.on_graph(&format!("drives/{LIBRARY}/items/P"), OWN, json(200, &plans))
        .await;
    let root = format!(r#"{},"name":"root","root":{{}}}}"#, item("R", "}"));
    fake.on_graph(&format!("drives/{LIBRARY}/items/R"), OWN, json(200, &root))
        .await;
    let folder = folder_of(led_to(&fake, &graph, &in_folder("P")).await).unwrap();
    assert_eq!(folder.id.as_str(), "P");
    assert_eq!(names(folder.path.as_deref()), Some(vec!["Plans"]));
    // One that lies outside all folders.
    assert_eq!(
        folder_of(led_to(&fake, &graph, &in_folder("R")).await),
        None
    );

    // A folder of which Graph names nothing above: the top, or one whose parent the user may not see.
    let alone = |id: &str| format!(r#"{},"name":"Plans","folder":{{}}}}"#, item(id, "}"));
    assert_eq!(folder_of(led_to(&fake, &graph, &alone("R")).await), None);
    let answer = json(200, &alone("H"));
    fake.on_graph(&format!("drives/{LIBRARY}/items/H"), OWN, answer)
        .await;
    let folder = folder_of(led_to(&fake, &graph, &alone("H")).await).unwrap();
    assert_eq!((folder.id.as_str(), folder.path), ("H", None));
}

#[tokio::test]
async fn a_folder_in_somebodys_onedrive_is_no_library() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let drive = r#"{"id":"b!Another","driveType":"business","name":"OneDrive"}"#;
    fake.on_graph("drives/b!Another", OWN, json(200, drive))
        .await;
    let file = r#"{"id":"X","name":"a","parentReference":{"driveId":"b!Another","id":"P"}}"#;
    assert_eq!(led_to(&fake, &graph, file).await, Found::SomethingElse);
    // Its folder is nobody's question then.
    assert_eq!(graph_requests(&fake).await, 2);
}

#[tokio::test]
async fn an_address_of_nothing_is_no_error() {
    for (answer, expected) in [
        (graph_error(404, "itemNotFound"), Some(Found::Nothing)),
        (graph_error(400, "invalidRequest"), Some(Found::Nothing)),
        (graph_error(403, "accessDenied"), Some(Found::NoAccess)),
        // Not a word about the user's access.
        (graph_error(403, "activityLimitReached"), None),
    ] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        Mock::given(method("GET"))
            .respond_with(answer)
            .mount(&fake.server)
            .await;
        let result = graph
            .library_at(&address("https://contoso.sharepoint.com/sites/plans/x"))
            .await;
        match expected {
            Some(expected) => assert_eq!(result.unwrap(), expected),
            None => assert!(matches!(result, Err(Error::Provider { .. })), "{result:?}"),
        }
    }
}

#[tokio::test]
async fn another_drive_is_never_taken_for_the_library() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let drive = DriveId::new("b!Another").unwrap();
    let on = async |answer: String| {
        Mock::given(method("GET"))
            .and(path("/v1.0/drives/b!Another"))
            .respond_with(json(200, &answer))
            .up_to_n_times(1)
            .mount(&fake.server)
            .await;
    };
    on(fixture("drive-library.json")).await;
    let result = graph.library(&drive).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
    on(r#"{"id":"b!Another","driveType":"business","name":"OneDrive"}"#.to_owned()).await;
    assert_eq!(graph.library(&drive).await.unwrap(), Found::SomethingElse);
}

#[tokio::test]
async fn only_the_sign_in_for_sites_asks_for_the_permission() {
    assert!(!SCOPES.contains("Sites."));
    let fake = FakeMicrosoft::start().await;
    let options = BrowserSignInOptions {
        login_hint: Some("user@contoso.example".to_owned()),
    };
    let ordinary = fake.oauth.start_browser_sign_in(&options).await.unwrap();
    assert_eq!(AuthorizeRequest::from(&ordinary).params["scope"], SCOPES);

    let attempt = fake
        .oauth
        .start_browser_sign_in_for_sites(&options)
        .await
        .unwrap();
    let request = AuthorizeRequest::from(&attempt);
    assert_eq!(request.params["scope"], format!("{SCOPES} Sites.Read.All"));
    assert_eq!(request.params["login_hint"], "user@contoso.example");
    // Without the permission in the answer the sign-in is good all the same.
    let answer = token_fixture("token.json", &fake.client_id(), Account::Work);
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &answer))
        .expect(1)
        .mount(&fake.server)
        .await;
    let finish = tokio::spawn(attempt.finish());
    request.redirect_with_code("fake-code").await;
    finish.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_administrators_approval_is_told_by_the_sign_in_for_sites() {
    let fake = FakeMicrosoft::start().await;
    let attempt = fake
        .oauth
        .start_browser_sign_in_for_sites(&BrowserSignInOptions::default())
        .await
        .unwrap();
    let request = AuthorizeRequest::from(&attempt);
    let finish = tokio::spawn(attempt.finish());
    request
        .redirect_with_error(
            "access_denied",
            "AADSTS90094: The grant requires admin permission.",
        )
        .await;
    let result = finish.await.unwrap();
    assert!(
        matches!(result, Err(Error::AdminConsentRequired { .. })),
        "{result:?}"
    );
}

/// `SharePoint`'s permission for uploads, as a sign-in names it.
const FOR_UPLOADS: &str = "00000003-0000-0ff1-ce00-000000000000/MyFiles.Write";

#[tokio::test]
async fn the_sign_in_for_uploads_asks_for_two_resources_and_gets_graphs_tokens() {
    assert!(!SCOPES.contains("MyFiles"));
    let fake = FakeMicrosoft::start().await;
    let options = BrowserSignInOptions {
        login_hint: Some("user@contoso.example".to_owned()),
    };
    let attempt = fake
        .oauth
        .start_browser_sign_in_for_uploads(&options)
        .await
        .unwrap();
    let request = AuthorizeRequest::from(&attempt);
    assert_eq!(request.params["scope"], format!("{SCOPES} {FOR_UPLOADS}"));
    assert_eq!(request.params["login_hint"], "user@contoso.example");
    let answer = token_fixture("token.json", &fake.client_id(), Account::Work);
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(json(200, &answer))
        .expect(1)
        .mount(&fake.server)
        .await;
    let finish = tokio::spawn(attempt.finish());
    request.redirect_with_code("fake-code").await;
    let tokens = finish.await.unwrap().unwrap();
    assert_eq!(tokens.access_token().expose_secret(), OWN);
    // The token endpoint takes the scopes of one resource only.
    let received = fake.server.received_requests().await.unwrap();
    let form: Vec<(String, String)> = form_urlencoded::parse(&received[0].body)
        .into_owned()
        .collect();
    let scope = form.iter().find(|(name, _)| name == "scope").unwrap();
    assert_eq!(scope.1, SCOPES);
}

#[tokio::test]
async fn an_administrators_approval_is_told_by_the_sign_in_for_uploads() {
    let fake = FakeMicrosoft::start().await;
    let attempt = fake
        .oauth
        .start_browser_sign_in_for_uploads(&BrowserSignInOptions::default())
        .await
        .unwrap();
    let request = AuthorizeRequest::from(&attempt);
    let finish = tokio::spawn(attempt.finish());
    request
        .redirect_with_error(
            "access_denied",
            "AADSTS90094: The grant requires admin permission.",
        )
        .await;
    let result = finish.await.unwrap();
    assert!(
        matches!(result, Err(Error::AdminConsentRequired { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn the_required_columns_of_a_library_are_read_with_the_token_for_sites() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let library = DriveId::new(LIBRARY).unwrap();
    let columns = format!("/v1.0/drives/{LIBRARY}/list/columns");
    let bearer = format!("Bearer {FOR_SITES}");
    Mock::given(method("GET"))
        .and(path(columns.as_str()))
        .and(query_param("$skiptoken", "fake-page-2"))
        .and(header("authorization", bearer.as_str()))
        .respond_with(json(200, r#"{"value":[{"name":"B","required":true}]}"#))
        .expect(1)
        .mount(&fake.server)
        .await;
    // On one page, and then with another one after it.
    let mut first: serde_json::Value =
        serde_json::from_str(&fixture("library-columns.json")).unwrap();
    let mut pages = vec![first.to_string()];
    first["@odata.nextLink"] = serde_json::json!(format!(
        "{}{columns}?$skiptoken=fake-page-2",
        fake.server.uri()
    ));
    pages.push(first.to_string());
    for page in pages {
        Mock::given(method("GET"))
            .and(path(columns.as_str()))
            .and(query_param(
                "$select",
                "id,name,displayName,required,readOnly",
            ))
            .and(header("authorization", bearer.as_str()))
            .respond_with(json(200, &page))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fake.server)
            .await;
    }
    let required = |names: &[&str]| {
        RequiredColumns::Required(names.iter().map(|name| (*name).to_owned()).collect())
    };
    // Not the file's own name, which every library requires.
    assert_eq!(
        graph.required_columns(&library).await.unwrap(),
        required(&["Project number"])
    );
    assert_eq!(
        graph.required_columns(&library).await.unwrap(),
        required(&["Project number", "B"])
    );
}

#[tokio::test]
async fn without_the_permission_the_required_columns_are_not_known() {
    let library = DriveId::new(LIBRARY).unwrap();
    for (number, problem) in [
        (65001, SitesProblem::ConsentMissing),
        (90094, SitesProblem::AdminApproval),
    ] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        on_sites_token(&fake, refusal("invalid_grant", number), 1).await;
        assert_eq!(
            graph.required_columns(&library).await.unwrap(),
            RequiredColumns::NotKnown(problem)
        );
        assert_eq!(graph_requests(&fake).await, 0);
    }
    let (fake, graph, _) = signed_in(Account::Personal).await;
    assert_eq!(
        graph.required_columns(&library).await.unwrap(),
        RequiredColumns::NotKnown(SitesProblem::PersonalAccount)
    );
    assert_eq!(graph_requests(&fake).await, 0);
}

#[tokio::test]
async fn columns_that_cannot_be_read_are_never_none_required() {
    let library = DriveId::new(LIBRARY).unwrap();
    let columns = format!("drives/{LIBRARY}/list/columns");
    for status in [403, 404] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        on_sites_token(&fake, sites_token(&fake), 1).await;
        fake.on_graph(&columns, FOR_SITES, graph_error(status, "accessDenied"))
            .await;
        let result = graph.required_columns(&library).await;
        assert!(
            matches!(&result, Err(Error::Provider { details }) if details.http_status == Some(status)),
            "{result:?}"
        );
    }
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    // Every page names the same next one.
    let again = format!("{}/v1.0/{columns}?$skiptoken=again", fake.server.uri());
    let page = serde_json::json!({ "value": [], "@odata.nextLink": again }).to_string();
    fake.on_graph(&columns, FOR_SITES, json(200, &page)).await;
    let result = graph.required_columns(&library).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
    assert_eq!(graph_requests(&fake).await, 2);
}

#[tokio::test]
async fn a_sites_token_of_another_account_ends_the_session_unused() {
    let (fake, graph, rotations) = signed_in(Account::Work).await;
    let id = fake.client_id();
    let theirs = token_fixture("token-sites.json", &id, Account::OtherWorkUser);
    on_sites_token(&fake, json(200, &theirs), 1).await;
    for _ in 0..2 {
        let result = graph.sites_page(SitesFrom::Followed).await;
        assert!(matches!(result, Err(Error::AccountMismatch)), "{result:?}");
    }
    assert_eq!(graph_requests(&fake).await, 0);
    assert_eq!(rotations.seen(), [] as [String; 0]);
    assert!(graph.session().is_stopped().await);
    assert!(graph.session().held_access_tokens().is_empty());
}

/// Words that may mean the whole sign-in: `invalid_grant` with a number nobody knows, and
/// `interaction_required`.
const PERHAPS_ALL: [&str; 2] = ["invalid_grant", "interaction_required"];

#[tokio::test]
async fn a_refusal_that_may_mean_the_sign_in_is_about_sites_when_the_account_still_refreshes() {
    for code in PERHAPS_ALL {
        let (fake, graph, rotations) = signed_in(Account::Work).await;
        on_sites_token(&fake, refusal(code, 999_999), 1).await;
        let renewed = token_fixture("token-refreshed.json", &fake.client_id(), Account::Work);
        fake.on_refresh(json(200, &renewed), 1).await;
        // The second time from what is kept.
        for _ in 0..2 {
            let result = graph.sites_page(SitesFrom::Followed).await;
            assert!(
                matches!(
                    &result,
                    Err(Error::SitesPermission {
                        problem: SitesProblem::ConsentMissing,
                        details: Some(_),
                    })
                ),
                "{code}: {result:?}"
            );
        }
        assert!(!graph.session().is_stopped().await, "{code}");
        assert_eq!(rotations.seen(), ["fake-refresh-token-2"], "{code}");
        let own = graph.session().access_token().await.unwrap();
        assert_eq!(own.expose_secret(), "fake-access-token-2", "{code}");
    }
}

#[tokio::test]
async fn a_refusal_that_means_the_sign_in_ends_it() {
    for code in PERHAPS_ALL {
        let (fake, graph, _) = signed_in(Account::Work).await;
        on_sites_token(&fake, refusal(code, 999_999), 1).await;
        let expired = fixture("error-refresh-expired.json");
        fake.on_refresh(json(400, &expired), 1).await;
        for _ in 0..2 {
            let result = graph.sites_page(SitesFrom::Followed).await;
            assert!(
                matches!(result, Err(Error::SignInAgain { .. })),
                "{code}: {result:?}"
            );
        }
        assert!(graph.session().is_stopped().await, "{code}");
        assert_eq!(graph_requests(&fake).await, 0, "{code}");
    }
}

const FILE: &str = "01FAKEITEM0000000000000000000001";

/// The questions about sites and libraries that Graph can slow down.
#[derive(Clone, Copy, Debug)]
enum Call {
    Followed,
    Shares,
    Columns,
    CheckIn,
}

impl Call {
    /// The request that is slowed down, and the answer it gets in the end.
    fn request(self) -> (&'static str, &'static str, String) {
        match self {
            Self::Followed => ("GET", "/followedSites$", r#"{"value":[]}"#.to_owned()),
            Self::Shares => ("GET", "/driveItem$", fixture("share-item.json")),
            Self::Columns => ("GET", "/list/columns$", r#"{"value":[]}"#.to_owned()),
            Self::CheckIn => ("POST", "/checkin$", "{}".to_owned()),
        }
    }

    async fn make(self, graph: &Graph) -> Result<(), Error> {
        let library = DriveId::new(LIBRARY).unwrap();
        match self {
            Self::Followed => graph.sites_page(SitesFrom::Followed).await.map(drop),
            Self::Shares => {
                let text = "https://contoso.sharepoint.com/sites/plans/Shared%20Documents";
                graph.library_at(&address(text)).await.map(drop)
            }
            Self::Columns => graph.required_columns(&library).await.map(drop),
            Self::CheckIn => {
                let done = graph.check_in(&library, &ItemId::new(FILE).unwrap()).await;
                done.map(|done| assert_eq!(done, CheckedIn::Done))
            }
        }
    }
}

/// Graph, where `call` is answered with `slowed` first and then as it should be.
async fn slowed_down(call: Call, slowed: ResponseTemplate) -> (FakeMicrosoft, Graph) {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let sites = json(
        200,
        &token_fixture("token-sites.json", &fake.client_id(), Account::Work),
    );
    if matches!(call, Call::Followed | Call::Columns) {
        on_sites_token(&fake, sites, 1).await;
    }
    let (verb, ending, answer) = call.request();
    let asked = || Mock::given(method(verb)).and(path_regex(ending));
    asked()
        .respond_with(slowed)
        .up_to_n_times(1)
        .expect(1)
        .mount(&fake.server)
        .await;
    asked()
        .respond_with(json(200, &answer))
        .mount(&fake.server)
        .await;
    let library = json(200, &fixture("drive-library.json"));
    fake.on_graph(&format!("drives/{LIBRARY}"), OWN, library)
        .await;
    let out = format!(r#"{{"id":"{FILE}","publication":{{"level":"checkout"}}}}"#);
    let file = format!("drives/{LIBRARY}/items/{FILE}");
    fake.on_graph(&file, OWN, json(200, &out)).await;
    (fake, graph)
}

/// How often the request of `call` was sent.
async fn sent(fake: &FakeMicrosoft, call: Call) -> usize {
    let (verb, ending, _) = call.request();
    let ending = ending.trim_end_matches('$');
    let received = fake.server.received_requests().await.unwrap();
    received
        .iter()
        .filter(|request| request.method.as_str() == verb && request.url.path().ends_with(ending))
        .count()
}

#[tokio::test]
async fn a_limit_is_waited_out_or_told_with_how_long() {
    for call in [Call::Followed, Call::Shares, Call::Columns, Call::CheckIn] {
        for status in [429, 503] {
            let answer = || json(status, &fixture(&format!("graph-error-{status}.json")));
            let long = answer().insert_header("Retry-After", "120");
            let (fake, graph) = slowed_down(call, long).await;
            let result = call.make(&graph).await;
            assert!(
                matches!(result, Err(Error::Throttled { retry_after: Some(wait) })
                    if wait == Duration::from_secs(120)),
                "{call:?} {status}: {result:?}"
            );
            assert_eq!(sent(&fake, call).await, 1, "{call:?} {status}");

            let short = answer().insert_header("Retry-After", "0");
            let (fake, graph) = slowed_down(call, short).await;
            let result = call.make(&graph).await;
            assert!(result.is_ok(), "{call:?} {status}: {result:?}");
            assert_eq!(sent(&fake, call).await, 2, "{call:?} {status}");
        }
    }
}

#[tokio::test]
async fn a_sites_libraries_are_followed_page_by_page_on_graph_alone() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    let site = SiteId::new(SITE).unwrap();
    let drives = format!("/v1.0/sites/{}/drives", SITE.replace(',', "%2C"));
    let own = format!("Bearer {OWN}");
    let link = |token: &str| format!("{}{drives}?$skiptoken={token}", fake.server.uri());
    let page = |name: &str, next: Option<&str>| {
        let mut page = serde_json::json!({
            "value": [{ "id": format!("b!{name}"), "name": name, "driveType": "documentLibrary" }],
        });
        if let Some(next) = next {
            page["@odata.nextLink"] = next.into();
        }
        json(200, &page.to_string())
    };
    for (token, answer) in [
        ("last", page("Two", None)),
        ("again", page("Same", Some(&link("again")))),
    ] {
        Mock::given(method("GET"))
            .and(path(drives.as_str()))
            .and(query_param("$skiptoken", token))
            .and(header("authorization", own.as_str()))
            .respond_with(answer)
            .expect(1)
            .mount(&fake.server)
            .await;
    }
    let first = async |next: &str| {
        Mock::given(method("GET"))
            .and(path(drives.as_str()))
            .and(query_param("$select", "id,name,driveType,webUrl"))
            .and(header("authorization", own.as_str()))
            .respond_with(page("One", Some(next)))
            .up_to_n_times(1)
            .expect(1)
            .mount(&fake.server)
            .await;
        graph.libraries_page(LibrariesFrom::Site(&site)).await
    };

    let one = first(&link("last")).await.unwrap();
    assert_eq!(one.libraries[0].name, "One");
    let next = one.next.unwrap();
    let two = graph.libraries_page(LibrariesFrom::Link(&next)).await;
    let two = two.unwrap();
    assert_eq!(two.libraries[0].name, "Two");
    assert_eq!(two.next, None);

    let next = first(&link("again")).await.unwrap().next.unwrap();
    let endless = graph.libraries_page(LibrariesFrom::Link(&next)).await;
    let elsewhere = first("https://evil.example/v1.0/sites/x/drives").await;
    for result in [endless, elsewhere] {
        assert!(
            matches!(result, Err(Error::InvalidResponse { .. })),
            "{result:?}"
        );
    }
}

/// Whether `result` is Graph's own refusal with this status.
fn is_refused<T>(result: &Result<T, Error>, status: u16) -> bool {
    matches!(result, Err(Error::Provider { details }) if details.http_status == Some(status))
}

#[tokio::test]
async fn a_site_that_is_closed_or_gone_is_no_empty_list() {
    let site = SiteId::new(SITE).unwrap();
    let drives = format!("sites/{}/drives", SITE.replace(',', "%2C"));
    for (status, code) in [(403, "accessDenied"), (404, "itemNotFound")] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        fake.on_graph(&drives, OWN, graph_error(status, code)).await;
        let result = graph.libraries_page(LibrariesFrom::Site(&site)).await;
        assert!(is_refused(&result, status), "{result:?}");
    }
}

#[tokio::test]
async fn a_library_that_cannot_be_opened_is_told_from_one_that_is_gone() {
    let library = DriveId::new(LIBRARY).unwrap();
    let ask = async |answer: ResponseTemplate| {
        let (fake, graph, _) = signed_in(Account::Work).await;
        let drive = format!("drives/{LIBRARY}");
        fake.on_graph(&drive, OWN, answer).await;
        graph.library(&library).await
    };
    for (answer, expected) in [
        (graph_error(404, "itemNotFound"), Found::Nothing),
        (graph_error(403, "accessDenied"), Found::NoAccess),
        // Any other `403` too, with a code of its own or none.
        (graph_error(403, "notAllowed"), Found::NoAccess),
        (json(403, "<html>"), Found::NoAccess),
    ] {
        assert_eq!(ask(answer).await.unwrap(), expected);
    }
    // But not Graph's limits, nor what the app itself may not do.
    for code in ["activityLimitReached", "Authorization_RequestDenied"] {
        let result = ask(graph_error(403, code)).await;
        assert!(is_refused(&result, 403), "{code}: {result:?}");
    }
    for answer in ["{}", r#"{"id":"b!Another","driveType":"business"}"#] {
        let result = ask(json(200, answer)).await;
        assert!(
            matches!(result, Err(Error::InvalidResponse { .. })),
            "{answer}: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_files_publication_is_what_graph_says_or_an_error() {
    let (library, file) = (DriveId::new(LIBRARY).unwrap(), ItemId::new(FILE).unwrap());
    let ask = async |answer: ResponseTemplate| {
        let (fake, graph, _) = signed_in(Account::Work).await;
        Mock::given(method("GET"))
            .and(path(format!("/v1.0/drives/{LIBRARY}/items/{FILE}")))
            .and(query_param("$select", "id,publication"))
            .and(header("authorization", format!("Bearer {OWN}").as_str()))
            .respond_with(answer)
            .expect(1)
            .mount(&fake.server)
            .await;
        graph.publication(&library, &file).await
    };
    for (status, code) in [(404, "itemNotFound"), (403, "accessDenied")] {
        let result = ask(graph_error(status, code)).await;
        assert!(is_refused(&result, status), "{result:?}");
    }
    // A level of later is neither of the two.
    let later = format!(r#"{{"id":"{FILE}","publication":{{"level":"awaitingApproval"}}}}"#);
    let said = ask(json(200, &later)).await.unwrap();
    assert_eq!(said.unwrap().level, PublicationLevel::Unknown);
    let silent = format!(r#"{{"id":"{FILE}"}}"#);
    assert_eq!(ask(json(200, &silent)).await.unwrap(), None);
}

/// Only "published", and somebody else's id, keep a file from being checked in: the library itself refuses what may not be.
#[tokio::test]
async fn a_file_of_which_little_is_known_is_checked_in() {
    let (library, file) = (DriveId::new(LIBRARY).unwrap(), ItemId::new(FILE).unwrap());
    for publication in [
        r#","publication":{"level":"awaitingApproval"}"#,
        "",
        r#","publication":{"level":"checkout","checkedOutBy":{"user":{"displayName":"Alex Doe"}}}"#,
    ] {
        let (fake, graph, _) = signed_in(Account::Work).await;
        let item = format!("drives/{LIBRARY}/items/{FILE}");
        let said = format!(r#"{{"id":"{FILE}"{publication}}}"#);
        fake.on_graph(&item, OWN, json(200, &said)).await;
        let check_in = async |answer: ResponseTemplate| {
            Mock::given(method("POST"))
                .and(path(format!("/v1.0/{item}/checkin")))
                .and(header("authorization", format!("Bearer {OWN}").as_str()))
                .respond_with(answer)
                .up_to_n_times(1)
                .expect(1)
                .mount(&fake.server)
                .await;
            graph.check_in(&library, &file).await.unwrap()
        };
        let locked = check_in(graph_error(423, "resourceLocked")).await;
        assert_eq!(
            locked,
            CheckedIn::Refused(WriteRefusal::Locked),
            "{publication}"
        );
        let done = check_in(ResponseTemplate::new(204)).await;
        assert_eq!(done, CheckedIn::Done, "{publication}");
    }
}

#[tokio::test]
async fn columns_are_not_known_when_graph_takes_no_token_for_them() {
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 2).await;
    let columns = format!("drives/{LIBRARY}/list/columns");
    let refused = graph_error(401, "InvalidAuthenticationToken");
    fake.on_graph(&columns, FOR_SITES, refused).await;
    let library = DriveId::new(LIBRARY).unwrap();
    assert_eq!(
        graph.required_columns(&library).await.unwrap(),
        RequiredColumns::NotKnown(SitesProblem::Blocked)
    );
    assert_eq!(graph_requests(&fake).await, 2);
    assert!(!graph.session().is_stopped().await);
}

#[tokio::test]
async fn columns_are_read_on_graph_alone_and_not_for_ever() {
    let library = DriveId::new(LIBRARY).unwrap();
    let columns = format!("drives/{LIBRARY}/list/columns");
    let with_next = |next: &str| {
        let page = serde_json::json!({
            "value": [{ "name": "A", "required": false }],
            "@odata.nextLink": next,
        });
        json(200, &page.to_string())
    };
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let elsewhere = with_next("https://evil.example/v1.0/drives/x/list/columns");
    fake.on_graph(&columns, FOR_SITES, elsewhere).await;
    let result = graph.required_columns(&library).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
    assert_eq!(graph_requests(&fake).await, 1);

    // Every page names another one after it.
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let base = format!("{}/v1.0/{columns}?$skiptoken=", fake.server.uri());
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/{columns}")))
        .respond_with(move |request: &Request| {
            let mut pairs = request.url.query_pairs();
            let number: Option<u32> = pairs
                .find(|(name, _)| name == "$skiptoken")
                .and_then(|(_, value)| value.parse().ok());
            with_next(&format!("{base}{}", number.unwrap_or(0) + 1))
        })
        .mount(&fake.server)
        .await;
    let result = graph.required_columns(&library).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
    assert_eq!(graph_requests(&fake).await, 20);
}

#[tokio::test]
async fn a_redirect_from_graph_takes_no_token_along() {
    let elsewhere = MockServer::start().await;
    let (fake, graph, _) = signed_in(Account::Work).await;
    on_sites_token(&fake, sites_token(&fake), 1).await;
    let target = format!("{}/v1.0/me/followedSites", elsewhere.uri());
    Mock::given(path_regex("^/v1.0/"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", target.as_str()))
        .mount(&fake.server)
        .await;
    let library = DriveId::new(LIBRARY).unwrap();
    let text = "https://contoso.sharepoint.com/sites/plans";
    let sites = graph.sites_page(SitesFrom::Followed).await;
    assert!(is_refused(&sites, 302), "{sites:?}");
    let site = graph.site_at(&address(text)).await;
    assert!(is_refused(&site, 302), "{site:?}");
    let drive = graph.library(&library).await;
    assert!(is_refused(&drive, 302), "{drive:?}");
    let place = graph.library_at(&address(text)).await;
    assert!(is_refused(&place, 302), "{place:?}");
    let columns = graph.required_columns(&library).await;
    assert!(is_refused(&columns, 302), "{columns:?}");
    assert_eq!(graph_requests(&fake).await, 5);
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
}
