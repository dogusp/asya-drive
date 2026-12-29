//! Every call against recorded answers in Google's shapes (`tests/fixtures/README.md`), with the
//! request it has to send.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use asya_drive_gdrive::{
    Error, FeedAnswer, FeedCursor, FeedPage, FileContent, ItemAnswer, ItemChange, ItemKind,
    NameIssue, NativeKind, OutsideReason, Placement, ReadFrom,
};
use common::{ROOT, account, fixture, id, my_drive};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockBuilder, MockServer, ResponseTemplate};

const FILE: &str = "1FileAaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn answer(status: u16, name: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(fixture(name), "application/json; charset=UTF-8")
}

fn get(at: &str) -> MockBuilder {
    Mock::given(method("GET"))
        .and(path(at))
        .and(header("authorization", "Bearer SECRETTOKEN1"))
}

fn page(answer: FeedAnswer) -> FeedPage {
    match answer {
        FeedAnswer::Page(page) => page,
        FeedAnswer::Resync(reason) => panic!("{reason:?}"),
    }
}

#[tokio::test]
async fn the_account() {
    let server = MockServer::start().await;
    get("/drive/v3/about")
        .respond_with(answer(200, "about.json"))
        .mount(&server)
        .await;
    get("/drive/v3/files/root")
        .respond_with(answer(200, "root.json"))
        .mount(&server)
        .await;
    get("/drive/v3/files/generateIds")
        .and(query_param("count", "2"))
        .and(query_param("space", "drive"))
        .respond_with(answer(200, "generated-ids.json"))
        .mount(&server)
        .await;
    let account = account(&server.uri());
    let identity = account.identity().await.unwrap();
    assert_eq!(identity.root, id(ROOT));
    assert_eq!(identity.display_name.as_deref(), Some("Test Person"));
    let quota = account.quota().await.unwrap();
    assert_eq!(quota.free(), Some(12_884_901_888));
    assert_eq!(quota.usage_in_trash, Some(1_048_576));
    assert_eq!(account.new_ids(2).await.unwrap().len(), 2);
}

#[tokio::test]
async fn the_whole_sequence() {
    let server = MockServer::start().await;
    for at in ["/drive/v3/files/root", "/drive/v3/files/ROOTFOLDERID"] {
        get(at)
            .respond_with(answer(200, "root.json"))
            .mount(&server)
            .await;
    }
    get("/drive/v3/changes/startPageToken")
        .respond_with(answer(200, "start-page-token.json"))
        .mount(&server)
        .await;
    get("/drive/v3/files")
        .and(query_param_is_missing("pageToken"))
        .and(query_param("corpora", "user"))
        .and(query_param("pageSize", "1000"))
        .respond_with(answer(200, "files-page-1.json"))
        .mount(&server)
        .await;
    get("/drive/v3/files")
        .and(query_param("pageToken", "~!!~AI9FV7T-made-up_page.token=="))
        .respond_with(answer(200, "files-page-2.json"))
        .mount(&server)
        .await;
    get("/drive/v3/changes")
        .and(query_param("pageToken", "4711"))
        .respond_with(answer(200, "changes-page.json"))
        .mount(&server)
        .await;

    let drive = my_drive(&server.uri());
    let first = page(drive.feed_page(ReadFrom::Start).await.unwrap());
    let FeedCursor::Next(next) = first.cursor else {
        panic!("a listing is not the end")
    };
    let [
        ItemChange::Present(root),
        ItemChange::Present(notes),
        ItemChange::Present(plan),
    ] = &first.items[..]
    else {
        panic!("{:?}", first.items)
    };
    assert_eq!(root.placement, Placement::Root);
    assert_eq!(notes.content(), Some(FileContent::of(b"abc")));
    assert_eq!(plan.kind, ItemKind::Native(NativeKind::Document));
    assert_eq!(
        (plan.size, plan.local_name()),
        (None, Err(NameIssue::Slash))
    );

    let second = page(drive.feed_page(ReadFrom::Cursor(&next)).await.unwrap());
    let [
        ItemChange::Present(shortcut),
        ItemChange::Outside(shared),
        ItemChange::Present(old),
    ] = &second.items[..]
    else {
        panic!("{:?}", second.items)
    };
    assert!(
        matches!(&shortcut.kind, ItemKind::Shortcut { target: Some(target), .. } if *target == id(FILE))
    );
    assert_eq!(shared.reason, OutsideReason::NoParent);
    assert!(matches!(&old.placement, Placement::InSeveral(parents) if parents.len() == 2));

    let FeedCursor::Next(next) = second.cursor else {
        panic!("the changes since the start are still to come")
    };
    let third = page(drive.feed_page(ReadFrom::Cursor(&next)).await.unwrap());
    assert!(matches!(third.cursor, FeedCursor::Final(_)));
    assert!(matches!(
        &third.items[..],
        [
            ItemChange::Removed(_),
            ItemChange::Trashed {
                by_itself: Some(true),
                ..
            }
        ]
    ));
}

#[tokio::test]
async fn an_item_that_is_gone() {
    let server = MockServer::start().await;
    get(&format!("/drive/v3/files/{FILE}"))
        .respond_with(answer(404, "error-404.json"))
        .expect(2)
        .mount(&server)
        .await;
    get("/drive/v3/files/root")
        .respond_with(answer(200, "root.json"))
        .expect(1)
        .mount(&server)
        .await;
    let answer = my_drive(&server.uri()).item(&id(FILE)).await.unwrap();
    assert_eq!(answer, ItemAnswer::Gone);
}

#[tokio::test]
async fn errors_in_googles_words() {
    for (status, name, code) in [
        (401, "error-401.json", "sign_in_again"),
        (403, "error-403-user-rate-limit.json", "throttled"),
        (403, "error-403-file-permissions.json", "provider_error"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(answer(status, name))
            .mount(&server)
            .await;
        let error: Error = my_drive(&server.uri()).item(&id(FILE)).await.unwrap_err();
        assert_eq!(error.code(), code);
        assert!(!error.to_string().contains(FILE));
        if let Some(details) = error.details() {
            assert_eq!(details.http_status, Some(status));
        }
    }
}
