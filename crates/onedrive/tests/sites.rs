//! Looking for `SharePoint` sites and their libraries, against a fake Graph that takes the token with the
//! permission for sites where it is needed, and the account's own everywhere else.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

mod common;

use asya_drive_onedrive::{
    BrowserSignInOptions, DriveId, Error, Found, Graph, LibrariesFrom, SCOPES, SharePointAddress,
    SiteId, SitesFrom, SitesProblem,
};
use common::{
    Account, AuthorizeRequest, DEVICE_CODE_PATH, FakeMicrosoft, Rotations, TOKEN_PATH, fixture,
    json, token_fixture,
};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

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
    assert!(nothing.sites.is_empty());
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
    let Found::There(library) = found else {
        panic!("{found:?}");
    };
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

#[tokio::test]
async fn a_device_code_can_ask_for_the_permission_too() {
    let fake = FakeMicrosoft::start().await;
    Mock::given(method("POST"))
        .and(path(DEVICE_CODE_PATH))
        .and(body_string_contains("Sites.Read.All"))
        .respond_with(json(200, &fixture("devicecode.json")))
        .expect(1)
        .mount(&fake.server)
        .await;
    fake.oauth.start_device_sign_in_for_sites().await.unwrap();
}
