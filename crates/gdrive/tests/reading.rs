//! Reading a drive against the fake: the first listing and the change log as one sequence, one
//! item with proof, folders, and what happens when Google breaks off, asks to wait or refuses.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod fake_drive;

use std::collections::BTreeMap;
use std::sync::Arc;

use asya_drive_gdrive::{
    Cursor, Error, FeedAnswer, FeedCursor, FeedPage, GoogleDrive, ItemAnswer, ItemChange, MyDrive,
    ReadFrom, ResyncReason,
};
use common::{ROOT, SignedOut, Tokens, id};
use fake_drive::{Break, FakeDrive, Request};
use serde_json::json;

fn page(answer: FeedAnswer) -> FeedPage {
    match answer {
        FeedAnswer::Page(page) => page,
        FeedAnswer::Resync(reason) => panic!("{reason:?}"),
    }
}

/// Follows a sequence to its end, as the state database does: the last word on an item counts.
async fn follow(
    drive: &MyDrive,
    known: &mut BTreeMap<String, ItemChange>,
    mut from: Option<Cursor>,
) -> Cursor {
    loop {
        let read = from.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor);
        let page = page(drive.feed_page(read).await.unwrap());
        for change in page.items {
            known.insert(change.id().to_string(), change);
        }
        match page.cursor {
            FeedCursor::Next(next) => from = Some(next),
            FeedCursor::Final(done) => return done,
        }
    }
}

fn is(path: &'static str) -> impl Fn(&Request) -> bool + Send + 'static {
    move |request| request.method == "GET" && request.path == path
}

const LIST: &str = "/drive/v3/files";
const CHANGES: &str = "/drive/v3/changes";

#[tokio::test]
async fn what_changes_while_listing_is_not_missed() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.page_size = 2;
        for n in 0..6 {
            state.file(&format!("f{n}"), &format!("{n}.txt"), ROOT, b"old");
        }
    }
    // Between two pages: one that was listed changes, one goes, one that sorts before comes.
    fake.before(
        |request| request.path == LIST && request.query.contains_key("pageToken"),
        |state| {
            state.write("f0", b"new");
            state.delete("f1");
            state.file("a", "late.txt", ROOT, b"late");
        },
    );
    let mut known = BTreeMap::new();
    let drive = fake.drive();
    let done = follow(&drive, &mut known, None).await;

    let present = |id: &str| match &known[id] {
        ItemChange::Present(item) => item.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(present("f0").size, Some(3));
    assert_eq!(
        present("f0").content(),
        Some(asya_drive_gdrive::FileContent::of(b"new"))
    );
    assert!(matches!(known["f1"], ItemChange::Removed(_)));
    assert_eq!(present("a").name.as_str(), "late.txt");
    assert_eq!(present(ROOT).placement, asya_drive_gdrive::Placement::Root);
    for n in 2..6 {
        present(&format!("f{n}"));
    }

    // Afterwards only what changes.
    fake.state().trash("f5");
    let mut later = BTreeMap::new();
    let again = follow(&drive, &mut later, Some(done)).await;
    assert_eq!(later.len(), 1);
    assert!(matches!(
        later["f5"],
        ItemChange::Trashed {
            by_itself: Some(true),
            ..
        }
    ));
    let mut nothing = BTreeMap::new();
    assert_eq!(
        follow(&drive, &mut nothing, Some(again.clone())).await,
        again
    );
    assert!(nothing.is_empty());
}

#[tokio::test]
async fn the_logs_token_is_taken_before_the_first_page() {
    let fake = FakeDrive::start().await;
    follow(&fake.drive(), &mut BTreeMap::new(), None).await;
    let state = fake.state();
    let at = |path: &str| state.requests.iter().position(|r| r.path == path).unwrap();
    assert!(at("/drive/v3/changes/startPageToken") < at(LIST));
    assert!(at(LIST) < at(CHANGES));
    let list = &state.requests[at(LIST)];
    assert!(
        !list.query.contains_key("q"),
        "what is in the trash is listed as such"
    );
    assert_eq!(list.query["spaces"], "drive");
    let changes = &state.requests[at(CHANGES)];
    assert_eq!(changes.query["includeRemoved"], "true");
    assert_eq!(changes.query["includeCorpusRemovals"], "true");
    assert!(!changes.query.contains_key("restrictToMyDrive"));
}

#[tokio::test]
async fn a_refused_or_damaged_cursor_is_a_resync_and_never_an_empty_drive() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let done = follow(&drive, &mut BTreeMap::new(), None).await;
    fake.state().log_starts = 1000;
    let answer = drive.feed_page(ReadFrom::Cursor(&done)).await.unwrap();
    assert_eq!(answer, FeedAnswer::Resync(ResyncReason::Refused));

    for status in [400, 404, 410] {
        fake.next(is(LIST), Break::Error(status, "invalid", None));
        let page = Cursor::new("list:1:1p5").unwrap();
        let answer = drive.feed_page(ReadFrom::Cursor(&page)).await.unwrap();
        assert_eq!(
            answer,
            FeedAnswer::Resync(ResyncReason::Refused),
            "{status}"
        );
    }

    let sent = fake.count(|_| true);
    let damaged = Cursor::new("list:99:1p5").unwrap();
    let answer = drive.feed_page(ReadFrom::Cursor(&damaged)).await.unwrap();
    assert_eq!(answer, FeedAnswer::Resync(ResyncReason::Damaged));
    assert_eq!(fake.count(|_| true), sent, "nothing was sent for it");

    // Without a token there is nothing to refuse: an error.
    fake.next(is(LIST), Break::Error(400, "invalid", None));
    let start = drive.feed_page(ReadFrom::Start).await;
    assert!(matches!(start, Err(Error::Provider { .. })));
}

#[tokio::test]
async fn a_page_that_leads_to_itself_is_a_resync() {
    let fake = FakeDrive::start().await;
    let body = json!({ "changes": [], "nextPageToken": "7" }).to_string();
    fake.next(is(CHANGES), Break::Answer(200, body));
    let cursor = Cursor::new("changes:7").unwrap();
    let answer = fake
        .drive()
        .feed_page(ReadFrom::Cursor(&cursor))
        .await
        .unwrap();
    assert_eq!(answer, FeedAnswer::Resync(ResyncReason::Loop));
}

#[tokio::test]
async fn another_accounts_drive_is_never_listed() {
    let fake = FakeDrive::start().await;
    let other = common::account(&fake.uri).my_drive(id("OTHERROOT"));
    let start = other.feed_page(ReadFrom::Start).await;
    assert!(matches!(start, Err(Error::AnotherDrive)));
    assert!(matches!(
        other.item(&id("x")).await,
        Err(Error::AnotherDrive)
    ));
    assert_eq!(fake.count(|request| request.path == LIST), 0);
}

#[tokio::test]
async fn an_incomplete_listing_is_an_error() {
    let fake = FakeDrive::start().await;
    let body = json!({ "files": [], "incompleteSearch": true }).to_string();
    fake.next(is(LIST), Break::Answer(200, body));
    let start = fake.drive().feed_page(ReadFrom::Start).await;
    assert!(matches!(start, Err(Error::IncompleteListing)));
}

#[tokio::test]
async fn an_item_is_present_trashed_outside_or_gone() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "folder", ROOT);
        state.file("in", "a.txt", "d", b"a");
        state.file("shared", "b.txt", ROOT, b"b");
        state.items.get_mut("shared").unwrap().parents.clear();
    }
    let drive = fake.drive();
    let item = async |which: &str| drive.item(&id(which)).await.unwrap();
    assert!(matches!(item("in").await, ItemAnswer::Present(_)));
    assert!(matches!(item("shared").await, ItemAnswer::Outside(_)));
    fake.state().trash("d");
    // With its folder.
    assert!(matches!(item("in").await, ItemAnswer::Trashed(_)));
    fake.state().delete("in");
    assert_eq!(item("in").await, ItemAnswer::Gone);
}

#[tokio::test]
async fn gone_needs_googles_own_word_twice() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"a");
    let drive = fake.drive();
    let path = "/drive/v3/files/f";
    fake.next(is(path), Break::Error(404, "notFound", None));
    assert!(matches!(
        drive.item(&id("f")).await,
        Ok(ItemAnswer::Present(_))
    ));
    // A 404 that is not Google's word about the item.
    for body in ["<html>Not Found</html>", "", r#"{"error":{"code":404}}"#] {
        fake.next(is(path), Break::Answer(404, body.to_owned()));
        assert!(matches!(
            drive.item(&id("f")).await,
            Err(Error::Provider { .. })
        ));
    }
    // An answer about another item.
    fake.next(is(path), Break::Answer(200, r#"{"id":"g"}"#.to_owned()));
    assert!(matches!(
        drive.item(&id("f")).await,
        Err(Error::InvalidResponse { .. })
    ));
}

#[tokio::test]
async fn a_folders_children_come_page_by_page() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.page_size = 2;
        state.folder("d", "folder", ROOT);
        for n in 0..5 {
            state.file(&format!("f{n}"), "same name.txt", "d", b"x");
        }
        state.trash("f4");
    }
    let drive = fake.drive();
    let (mut ids, mut next) = (Vec::new(), None);
    loop {
        let page = drive.children_page(&id("d"), next.as_ref()).await.unwrap();
        ids.extend(page.items.into_iter().map(|item| item.id.to_string()));
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    assert_eq!(ids, ["f0", "f1", "f2", "f3"]);
}

#[tokio::test]
async fn breaks_and_waits_are_met_here() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"a");
    let drive = fake.drive();
    let path = "/drive/v3/files/f";
    fake.next(is(path), Break::LostBefore);
    fake.next(is(path), Break::Error(403, "userRateLimitExceeded", None));
    fake.next(is(path), Break::Error(503, "backendError", Some("0")));
    assert!(matches!(
        drive.item(&id("f")).await,
        Ok(ItemAnswer::Present(_))
    ));
    assert_eq!(fake.count(is(path)), 4);

    fake.next(is(path), Break::Cut(10));
    fake.next(is(path), Break::Error(500, "backendError", None));
    assert!(matches!(
        drive.item(&id("f")).await,
        Ok(ItemAnswer::Present(_))
    ));

    for _ in 0..4 {
        fake.next(is(path), Break::Error(500, "backendError", None));
    }
    assert!(matches!(
        drive.item(&id("f")).await,
        Err(Error::Provider { .. })
    ));

    // Longer than is waited here.
    fake.next(
        is(path),
        Break::Error(429, "rateLimitExceeded", Some("600")),
    );
    let limited = drive.item(&id("f")).await;
    assert!(matches!(
        limited,
        Err(Error::Throttled { retry_after: Some(wait) }) if wait.as_secs() == 600
    ));
}

#[tokio::test]
async fn a_refused_token_is_renewed_once() {
    let fake = FakeDrive::start().await;
    let tokens = Tokens::new();
    let account = GoogleDrive::for_tests(&format!("{}/", fake.uri), tokens.clone()).unwrap();
    fake.state().token = "SECRETTOKEN2".to_owned();
    assert!(account.quota().await.is_ok());
    assert_eq!(tokens.renewals.load(std::sync::atomic::Ordering::SeqCst), 1);
    fake.state().token = "SOMETHINGELSE".to_owned();
    assert!(matches!(
        account.quota().await,
        Err(Error::SignInAgain { details: Some(_) })
    ));
    assert_eq!(tokens.renewals.load(std::sync::atomic::Ordering::SeqCst), 2);

    let out = GoogleDrive::for_tests(&format!("{}/", fake.uri), Arc::new(SignedOut)).unwrap();
    let sent = fake.count(|_| true);
    assert!(matches!(
        out.quota().await,
        Err(Error::SignInAgain { details: None })
    ));
    assert_eq!(fake.count(|_| true), sent);
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let fake = FakeDrive::start().await;
    fake.next(|_| true, Break::Error(302, "", None));
    let account = common::account(&fake.uri);
    assert!(matches!(account.quota().await, Err(Error::Provider { .. })));
    assert_eq!(fake.count(|_| true), 1);
}

#[tokio::test]
async fn the_account_its_quota_and_new_ids() {
    let fake = FakeDrive::start().await;
    let account = common::account(&fake.uri);
    let identity = account.identity().await.unwrap();
    assert_eq!(identity.root, id(ROOT));
    assert_eq!(identity.user_id, "0123456789");
    assert_eq!(identity.email.as_deref(), Some("test@example.com"));
    assert!(!format!("{identity:?}").contains("example"));
    assert_eq!(account.quota().await.unwrap().free(), Some(600));
    assert_eq!(account.new_ids(3).await.unwrap().len(), 3);
    assert_eq!(
        account.new_ids(0).await.unwrap(),
        [] as [asya_drive_gdrive::ItemId; 0]
    );
}
