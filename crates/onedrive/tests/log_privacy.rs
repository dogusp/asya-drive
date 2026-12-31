//! What reading a drive writes to the log: item ids, never names, links or tokens.
//!
//! A program of its own with one test: `tracing` remembers for every log line whether anyone
//! listens, so a test beside it without a subscriber could switch a line off for this one.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use asya_drive_onedrive::{
    CheckedIn, DeltaAnswer, DeltaFrom, DriveId, Error, FileHash, FileVersion, Found, Graph,
    GraphLink, ItemId, LibrariesFrom, LinkRefusal, Partial, QuickXorHash, RemoteFile,
    RequiredColumns, SharePointAddress, SiteId, SitesFrom,
};
use common::{Account, FakeMicrosoft, json, token_fixture};
use tracing::field::{Field, Visit};
use tracing::span;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, ResponseTemplate};

const DRIVE: &str = "0a1b2c3d4e5f6a7b";

/// Keeps every event of our own crates, at every level, one per line.
struct Lines(Arc<Mutex<String>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{field}={value:?} ");
    }
}

impl tracing::Subscriber for Lines {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        // The sign-in and the transport are `asya-drive-auth`'s.
        let target = metadata.target();
        target.starts_with("asya_drive_onedrive") || target.starts_with("asya_drive_auth")
    }
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut lines = self.0.lock().unwrap();
        event.record(&mut Fields(&mut lines));
        lines.push('\n');
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

/// Fetches item `ID1` past an expired address and a server error, both with a talkative body.
async fn download_through_a_secret_address(fake: &FakeMicrosoft, graph: &Graph, drive: &DriveId) {
    let item = ItemId::new("ID1").unwrap();
    let version = FileVersion {
        size: Some(4),
        hash: FileHash::Known(QuickXorHash::of(b"data")),
        etag: None,
        ctag: None,
    };
    Mock::given(method("GET"))
        .and(path(format!("/v1.0/drives/{DRIVE}/items/ID1/content")))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "location",
            format!("{}/SECRETLINK", fake.server.uri()).as_str(),
        ))
        .mount(&fake.server)
        .await;
    for (status, body) in [(403, "PRIVATE"), (500, "PRIVATE"), (200, "data")] {
        Mock::given(method("GET"))
            .and(path("/SECRETLINK"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .up_to_n_times(1)
            .mount(&fake.server)
            .await;
    }
    graph
        .download(
            RemoteFile {
                drive,
                item: &item,
                version: &version,
                held: None,
            },
            &mut Partial::new(),
            &mut Vec::new(),
            |_| {},
            std::future::pending(),
        )
        .await
        .unwrap();
}

/// Every question about sites, a library's columns and a checked out file, answered with names. Gives back what a debug
/// line would show of the answers.
async fn look_at_a_library() -> String {
    let fake = FakeMicrosoft::start().await;
    let (session, _) = fake.signed_in_session(Account::Work).await;
    let graph = Graph::new(session);
    let sites = token_fixture("token-sites.json", &fake.client_id(), Account::Work);
    fake.on_refresh(json(200, &sites), 1).await;
    let site = r#"{"id":"private.example,1,2","displayName":"PRIVATE","webUrl":"https://private.sharepoint.com/sites/PRIVATE"}"#;
    let out = r#"{"id":"ID1","publication":{"level":"checkout","checkedOutBy":{"user":{"displayName":"PRIVATE"}}}}"#;
    for (asked, answer) in [
        ("/me/followedSites$", format!(r#"{{"value":[{site}]}}"#)),
        ("/sites/private[^/]*:/sites/PRIVATE$", site.to_owned()),
        (
            "/driveItem$",
            r#"{"id":"F","name":"PRIVATE","folder":{},"parentReference":{"driveId":"b!1","id":"P","path":"/drives/b!1/root:/PRIVATE"}}"#.to_owned(),
        ),
        (
            "/drives/b!1$",
            r#"{"id":"b!1","name":"PRIVATE","driveType":"documentLibrary","webUrl":"https://private.sharepoint.com/PRIVATE"}"#.to_owned(),
        ),
        (
            "/list/columns$",
            r#"{"value":[{"name":"PRIVATE","required":true}]}"#.to_owned(),
        ),
        ("/items/ID1$", out.to_owned()),
    ] {
        Mock::given(method("GET"))
            .and(path_regex(asked))
            .respond_with(json(200, &answer))
            .mount(&fake.server)
            .await;
    }
    let refused = r#"{"error":{"code":"invalidRequest","message":"PRIVATE"}}"#;
    Mock::given(method("POST"))
        .and(path_regex("/checkin$"))
        .respond_with(json(400, refused))
        .mount(&fake.server)
        .await;

    let (library, item) = (DriveId::new("b!1").unwrap(), ItemId::new("ID1").unwrap());
    let pasted = SharePointAddress::parse("https://private.sharepoint.com/sites/PRIVATE").unwrap();
    let sites = graph.sites_page(SitesFrom::Followed).await.unwrap();
    assert_eq!(sites.sites.len(), 1);
    let site = graph.site_at(&pasted).await.unwrap();
    assert!(matches!(site, Found::There(_)));
    let place = graph.library_at(&pasted).await.unwrap();
    assert!(matches!(place, Found::There(_)));
    let columns = graph.required_columns(&library).await.unwrap();
    assert!(matches!(&columns, RequiredColumns::Required(names) if names.len() == 1));
    let publication = graph.publication(&library, &item).await.unwrap();
    assert!(publication.is_some());
    let checked_in = graph.check_in(&library, &item).await.unwrap();
    assert!(matches!(checked_in, CheckedIn::Refused(_)));
    format!("{sites:?} {site:?} {place:?} {columns:?}")
}

/// `logged` is what the test's subscriber keeps.
async fn libraries_are_logged_without_names(
    fake: &FakeMicrosoft,
    graph: &Graph,
    logged: &Mutex<String>,
) {
    // Libraries and the addresses they are found by name who the user works for.
    Mock::given(method("GET"))
        .and(path("/v1.0/sites/h,1,2/drives".replace(',', "%2C")))
        .respond_with(json(
            200,
            r#"{"value":[{"id":"b!1","name":"PRIVATE","driveType":"documentLibrary"}]}"#,
        ))
        .mount(&fake.server)
        .await;
    logged.lock().unwrap().clear();
    let site = SiteId::new("h,1,2").unwrap();
    let page = graph.libraries_page(LibrariesFrom::Site(&site)).await;
    assert_eq!(page.unwrap().libraries.len(), 1);
    let pasted = SharePointAddress::parse("https://private.sharepoint.com/sites/PRIVATE").unwrap();
    // The fake server knows nothing of it.
    assert_eq!(graph.library_at(&pasted).await.unwrap(), Found::Nothing);
    let lines = logged.lock().unwrap().clone();
    assert!(lines.contains("libraries=1"), "{lines}");
    for private in ["PRIVATE", "private", "fake-access-token"] {
        assert!(!lines.contains(private), "{lines}");
    }

    logged.lock().unwrap().clear();
    let shown = look_at_a_library().await;
    let lines = logged.lock().unwrap().clone();
    assert!(lines.contains("sites=1"), "{lines}");
    assert!(lines.contains("required=1"), "{lines}");
    for private in [
        "PRIVATE",
        "private",
        "fake-access-token",
        "fake-refresh-token",
        "fake-sites-token",
    ] {
        assert!(!lines.contains(private), "{lines}");
        assert!(!shown.contains(private), "{shown}");
    }
}

#[tokio::test]
async fn reading_a_drive_logs_ids_never_names_links_or_tokens() {
    let logged = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Lines(Arc::clone(&logged))).unwrap();

    let fake = FakeMicrosoft::start().await;
    let graph = Graph::new(fake.signed_in_session(Account::Personal).await.0);
    let drive = DriveId::new(DRIVE).unwrap();
    let delta_path = format!("/v1.0/drives/{DRIVE}/root/delta");
    let link = |token: &str| {
        GraphLink::new(&format!("{}{delta_path}?token={token}", fake.server.uri())).unwrap()
    };
    let serve = async |token: &str, response: ResponseTemplate| {
        Mock::given(method("GET"))
            .and(path(delta_path.as_str()))
            .and(query_param("token", token))
            .respond_with(response)
            .mount(&fake.server)
            .await;
    };
    let page = |item: &str| {
        json(
            200,
            &format!(
                r#"{{"value":[{item}],"@odata.deltaLink":"{}"}}"#,
                link("SECRETLINK").as_str()
            ),
        )
    };

    let long = format!(r#"{{"id":"ID1{}","name":"PRIVATE"}}"#, " x".repeat(50_000));
    // Each item, and whether its page is refused.
    let items = [
        (
            r#"{"id":"ID1","name":"PRIVATE/NAME","parentReference":{"id":"p"}}"#,
            false,
        ),
        (r#"{"id":"ID1","name":"PRIVATE"}"#, false),
        (
            r#"{"id":"ID1","name":"PRIVATE","file":{"hashes":{"quickXorHash":"bad"}},"parentReference":{"id":"p"}}"#,
            false,
        ),
        (
            r#"{"id":"ID1","name":"PRIVATE","parentReference":{"id":"p","driveId":"ffffffffffffffff"}}"#,
            false,
        ),
        (
            r#"{"id":"ID1","name":"PRIVATE","root":{},"deleted":{}}"#,
            true,
        ),
        (r#"{"id":"ID1\nforged line","name":"PRIVATE"}"#, true),
        (&long, true),
    ];
    for (index, (item, refused)) in items.into_iter().enumerate() {
        let token = format!("SECRETLINK{index}");
        serve(&token, page(item)).await;
        logged.lock().unwrap().clear();
        let result = graph
            .delta_page(&drive, DeltaFrom::Link(&link(&token)))
            .await;
        assert_eq!(
            matches!(result, Err(Error::InvalidResponse { .. })),
            refused,
            "{index}"
        );
        let lines = logged.lock().unwrap().clone();
        assert!(lines.contains("ID1"), "{index}: {lines}");
        assert!(!lines.contains("\nforged"), "{index}: {lines}");
        assert!(lines.len() < 1_000, "{index}: {} bytes", lines.len());
        for private in ["PRIVATE", "SECRETLINK", "fake-access-token"] {
            assert!(!lines.contains(private), "{index}: {lines}");
        }
    }

    // A download logs its item, never the address it comes from, whatever happens to it.
    logged.lock().unwrap().clear();
    download_through_a_secret_address(&fake, &graph, &drive).await;
    let lines = logged.lock().unwrap().clone();
    assert!(lines.contains("ID1"), "{lines}");
    for private in ["PRIVATE", "SECRETLINK", "fake-access-token"] {
        assert!(!lines.contains(private), "{lines}");
    }

    libraries_are_logged_without_names(&fake, &graph, &logged).await;

    // A refused link says why, not which.
    serve(
        "SECRETLINK-gone",
        json(
            404,
            r#"{"error":{"code":"itemNotFound","message":"PRIVATE"}}"#,
        ),
    )
    .await;
    logged.lock().unwrap().clear();
    let result = graph
        .delta_page(&drive, DeltaFrom::Link(&link("SECRETLINK-gone")))
        .await;
    assert!(
        matches!(
            result,
            Ok(DeltaAnswer::LinkRefused(LinkRefusal::Answered(_)))
        ),
        "{result:?}"
    );
    let lines = logged.lock().unwrap().clone();
    assert!(lines.contains("itemNotFound"), "{lines}");
    for private in ["PRIVATE", "SECRETLINK", "fake-access-token"] {
        assert!(!lines.contains(private), "{lines}");
    }
}
