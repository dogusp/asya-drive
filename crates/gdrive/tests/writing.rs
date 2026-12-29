//! Writing to the fake: each write done once whatever is lost, only over what was known, and
//! uploads that go on after a restart without mixing two versions.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod fake_drive;

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asya_drive_gdrive::{
    Cursor, Destination, Error, FeedAnswer, FeedCursor, FileContent, GoogleDrive, Item, ItemAnswer,
    ItemChange, ItemKind, Known, MyDrive, Name, Overtaken, ReadFrom, RevisionId, SMALL_UPLOAD_MAX,
    SessionUrl, Timestamp, Upload, UploadEnd, UploadRecord, UploadSession, UploadStart, UploadTo,
    WriteRefusal, Written,
};
use common::{ROOT, Tokens, id};
use fake_drive::{Break, FakeDrive, Request, State};
use proptest::prelude::*;
use serde_json::json;

const UNIT: usize = 256 * 1024;

fn to(parent: &str, name: &str) -> Destination {
    Destination {
        parent: id(parent),
        name: Name::new(name),
    }
}

async fn item(drive: &MyDrive, which: &str) -> Item {
    match drive.item(&id(which)).await.unwrap() {
        ItemAnswer::Present(item) | ItemAnswer::Trashed(item) => *item,
        other => panic!("{other:?}"),
    }
}

async fn known(drive: &MyDrive, which: &str) -> Known {
    Known::of(&item(drive, which).await)
}

fn time() -> Timestamp {
    Timestamp::parse("2026-05-06T07:08:09.123Z").unwrap()
}

fn new_file(name: &str, content: &[u8]) -> Upload {
    Upload {
        to: UploadTo::New {
            id: id("new"),
            to: to(ROOT, name),
        },
        content: FileContent::of(content),
        modified: Some(time()),
        mime_type: None,
    }
}

fn replace(known: Known, content: &[u8]) -> Upload {
    Upload {
        to: UploadTo::Replace {
            item: id("f"),
            known,
        },
        ..new_file("", content)
    }
}

fn large(seed: u8) -> Vec<u8> {
    let length = usize::try_from(SMALL_UPLOAD_MAX).unwrap() + UNIT + 5;
    (0..length)
        .map(|n| u8::try_from(n % 251).unwrap() ^ seed)
        .collect()
}

async fn small(drive: &MyDrive, upload: &Upload, content: &[u8]) -> Written {
    let source = Arc::new(content.to_vec());
    match drive.start_upload(upload, &source).await.unwrap() {
        UploadStart::Ended(written) => written,
        UploadStart::Session(_) => panic!("a small file has no session"),
    }
}

async fn session(drive: &MyDrive, upload: &Upload, content: &[u8]) -> UploadSession {
    let source = Arc::new(content.to_vec());
    match drive.start_upload(upload, &source).await.unwrap() {
        UploadStart::Session(session) => *session,
        UploadStart::Ended(written) => panic!("{written:?}"),
    }
}

async fn go_on(drive: &MyDrive, session: &mut UploadSession, content: &[u8]) -> UploadEnd {
    let source = Arc::new(content.to_vec());
    drive
        .continue_upload(session, &source, &|_| {})
        .await
        .unwrap()
}

#[tokio::test]
async fn a_folder_is_made_once_whatever_is_lost() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    fake.next(Request::writes, Break::LostAfter);
    let made = drive
        .create_folder(&id("new"), &to(ROOT, "a"))
        .await
        .unwrap();
    assert!(matches!(made, Written::AlreadyThere(item) if item.kind == ItemKind::Folder));
    fake.next(Request::writes, Break::LostBefore);
    let made = drive
        .create_folder(&id("new2"), &to("new", "a"))
        .await
        .unwrap();
    assert!(matches!(made, Written::Done(_)));
    // Asked again after a restart.
    let again = drive
        .create_folder(&id("new2"), &to("new", "a"))
        .await
        .unwrap();
    assert!(matches!(again, Written::AlreadyThere(_)));
    assert_eq!(fake.state().items.len(), 3);
}

#[tokio::test]
async fn a_name_that_is_taken_is_never_doubled() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "Papers", ROOT);
        state.file("f", "it's\\ a.txt", ROOT, b"a");
        state.native("doc", "Plan", "document", ROOT);
        state.native("page", "Page.html", "document", ROOT);
        state.file("old", "gone.txt", ROOT, b"a");
        state.trash("old");
    }
    let drive = fake.drive();
    for (name, holder) in [
        ("Papers", Some("d")),
        ("it's\\ a.txt", Some("f")),
        // Only the document's link file has it.
        ("Plan.html", Some("doc")),
        ("Plan", None),
        // Linux tells these from it.
        ("plan.html", None),
        ("Plan.HTML", None),
        // A document that is called like a page is another file still.
        ("Page.html", None),
        ("Page.html.html", Some("page")),
        // Google's search may find it, and it is another name.
        ("papers", None),
        ("gone.txt", None),
    ] {
        let new = id(&format!("n{}", name.len()));
        let made = drive.create_folder(&new, &to(ROOT, name)).await.unwrap();
        match (made, holder) {
            (Written::Refused(WriteRefusal::NameTaken(item)), Some(holder)) => {
                assert_eq!(item.id, id(holder), "{name}");
            }
            (Written::Done(_), None) => {}
            (other, _) => panic!("{name}: {other:?}"),
        }
        let mut state = fake.state();
        state.items.remove(new.as_str());
    }
}

#[tokio::test]
async fn nothing_goes_into_a_folder_that_is_not_there() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.file("f", "f", ROOT, b"a");
        state.trash("d");
    }
    let drive = fake.drive();
    for parent in ["d", "f", "nowhere"] {
        let made = drive
            .create_folder(&id("new"), &to(parent, "a"))
            .await
            .unwrap();
        assert_eq!(made, Written::Refused(WriteRefusal::ParentGone), "{parent}");
    }
    // It goes between the look and the request.
    fake.state().folder("e", "e", ROOT);
    fake.before(Request::writes, |state| state.delete("e"));
    let made = drive
        .create_folder(&id("new"), &to("e", "a"))
        .await
        .unwrap();
    assert_eq!(made, Written::Refused(WriteRefusal::ParentGone));
}

#[tokio::test]
async fn an_id_that_is_someone_elses_is_said() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"a");
    let drive = fake.drive();
    let made = drive.create_folder(&id("f"), &to(ROOT, "b")).await.unwrap();
    assert!(matches!(made, Written::Refused(WriteRefusal::IdUsed(_))));
    // Taken between the look and the request.
    fake.before(Request::writes, |state| state.folder("n", "other", ROOT));
    let made = drive.create_folder(&id("n"), &to(ROOT, "b")).await.unwrap();
    assert!(
        matches!(made, Written::Refused(WriteRefusal::IdUsed(item)) if item.name.as_str() == "other")
    );
}

#[tokio::test]
async fn an_item_moves_and_is_renamed_from_where_it_was_known() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.file("f", "a.txt", ROOT, b"a");
        state.file("g", "taken.txt", "d", b"g");
    }
    let drive = fake.drive();
    let before = known(&drive, "f").await;
    fake.next(Request::writes, Break::LostAfter);
    let target = to("d", "b.txt");
    let moved = drive.relocate(&id("f"), &before, &target).await.unwrap();
    assert!(matches!(moved, Written::AlreadyThere(_)));
    let now = item(&drive, "f").await;
    assert_eq!(
        (now.name.as_str(), now.placement.only()),
        ("b.txt", Some(&id("d")))
    );
    // By now it is elsewhere than was known.
    let again = drive
        .relocate(&id("f"), &before, &to(ROOT, "c.txt"))
        .await
        .unwrap();
    assert!(matches!(again, Written::Refused(WriteRefusal::Changed(_))));
    let taken = drive
        .relocate(&id("f"), &known(&drive, "f").await, &to("d", "taken.txt"))
        .await
        .unwrap();
    assert!(matches!(
        taken,
        Written::Refused(WriteRefusal::NameTaken(_))
    ));
    let root = drive.relocate(&id(ROOT), &before, &target).await.unwrap();
    assert_eq!(root, Written::Refused(WriteRefusal::Root));
}

#[tokio::test]
async fn an_item_in_several_folders_is_renamed_and_neither_moved_nor_trashed() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.folder("e", "e", ROOT);
        state.file("f", "a.txt", ROOT, b"a");
        state
            .items
            .get_mut("f")
            .unwrap()
            .parents
            .push("d".to_owned());
    }
    let drive = fake.drive();
    let before = known(&drive, "f").await;
    let several = |written| matches!(written, Written::Refused(WriteRefusal::SeveralParents(_)));
    assert!(several(
        drive
            .relocate(&id("f"), &before, &to("e", "a.txt"))
            .await
            .unwrap()
    ));
    // It is there already.
    let there = drive
        .relocate(&id("f"), &before, &to("d", "a.txt"))
        .await
        .unwrap();
    assert!(matches!(there, Written::AlreadyThere(_)));
    assert!(several(drive.trash(&id("f"), &before, &[]).await.unwrap()));
    let renamed = drive
        .relocate(&id("f"), &before, &to("d", "b.txt"))
        .await
        .unwrap();
    assert!(matches!(renamed, Written::Done(_)));
    let before = known(&drive, "f").await;
    fake.next(Request::writes, Break::LostAfter);
    let renamed = drive
        .relocate(&id("f"), &before, &to("d", "c.txt"))
        .await
        .unwrap();
    assert!(matches!(renamed, Written::AlreadyThere(_)));
    assert_eq!(fake.state().items["f"].parents, [ROOT, "d"]);
}

#[tokio::test]
async fn only_what_was_known_goes_to_the_trash() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.file("f", "a.txt", "d", b"a");
    }
    let drive = fake.drive();
    let (folder, file) = (known(&drive, "d").await, known(&drive, "f").await);
    let full = drive.trash(&id("d"), &folder, &[]).await.unwrap();
    assert_eq!(full, Written::Refused(WriteRefusal::NotEmpty));

    fake.state().write("f", b"b");
    let changed = drive.trash(&id("f"), &file, &[]).await.unwrap();
    assert!(matches!(
        changed,
        Written::Refused(WriteRefusal::Changed(_))
    ));
    assert!(!fake.state().items["f"].trashed);

    let file = known(&drive, "f").await;
    fake.next(Request::writes, Break::LostAfter);
    let trashed = drive.trash(&id("f"), &file, &[]).await.unwrap();
    assert!(matches!(trashed, Written::AlreadyThere(_)));
    assert!(matches!(
        drive.trash(&id("d"), &folder, &[]).await.unwrap(),
        Written::Done(_)
    ));

    // The file's folder is in the trash, so it stays there with it.
    let kept = drive.restore(&id("f")).await.unwrap();
    assert!(matches!(kept, Written::Refused(WriteRefusal::Trashed(_))));
    assert!(matches!(
        drive.restore(&id("d")).await.unwrap(),
        Written::Done(_)
    ));
    assert!(matches!(
        drive.item(&id("f")).await.unwrap(),
        ItemAnswer::Present(_)
    ));

    fake.state().delete("f");
    let gone = drive.trash(&id("f"), &file, &[]).await.unwrap();
    assert_eq!(gone, Written::Refused(WriteRefusal::Gone));
}

/// After a lost answer the caller asks what became of it, and nothing goes to the trash for that.
#[tokio::test]
async fn looking_into_the_trash_puts_nothing_there() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.file("f", "a.txt", "d", b"a");
    }
    let drive = fake.drive();
    for item in ["d", "f"] {
        assert_eq!(drive.look_in_trash(&id(item), &[]).await.unwrap(), None);
        assert!(!fake.state().items[item].trashed);
    }

    fake.state().trash("f");
    let file = drive.look_in_trash(&id("f"), &[]).await.unwrap();
    assert!(matches!(file, Some(Written::AlreadyThere(_))));
    fake.state().trash("d");
    let folder = drive.look_in_trash(&id("d"), &[]).await.unwrap();
    assert!(matches!(folder, Some(Written::AlreadyThere(_))));
    assert!(fake.state().items["d"].trashed);

    // This one went along: known, it stays; unknown, the folder comes out for it.
    fake.state().items.get_mut("f").unwrap().trashed = false;
    let known = drive.look_in_trash(&id("d"), &[id("f")]).await.unwrap();
    assert!(matches!(known, Some(Written::AlreadyThere(_))));
    let along = drive.look_in_trash(&id("d"), &[]).await.unwrap();
    assert_eq!(along, Some(Written::Refused(WriteRefusal::NotEmpty)));
    assert!(!fake.state().items["d"].trashed);

    fake.state().delete("f");
    let gone = drive.look_in_trash(&id("f"), &[]).await.unwrap();
    assert_eq!(gone, Some(Written::Refused(WriteRefusal::Gone)));
}

/// A folder `d` with nothing in it that the search shows, and what is known of it.
async fn with_folder() -> (FakeDrive, MyDrive, Known) {
    let fake = FakeDrive::start().await;
    fake.state().folder("d", "d", ROOT);
    let drive = fake.drive();
    let before = known(&drive, "d").await;
    (fake, drive, before)
}

/// The search for what went to the trash with a folder.
fn in_the_trash(request: &Request) -> bool {
    (request.query.get("q")).is_some_and(|search| search.contains("trashed = true"))
}

fn is_there(fake: &FakeDrive) -> bool {
    let state = fake.state();
    !state.items["d"].trashed && !state.items["late"].trashed
}

#[tokio::test]
async fn what_comes_into_a_folder_in_the_last_moment_brings_it_back() {
    let (fake, drive, before) = with_folder().await;
    fake.before(Request::writes, |state| state.file("late", "a", "d", b"a"));
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));
    assert_eq!(fake.count(Request::writes), 2, "to the trash and back");
}

#[tokio::test]
async fn what_the_search_shows_too_late_brings_the_folder_back() {
    let (fake, drive, before) = with_folder().await;
    fake.state().search_falls_behind();
    fake.state().file("late", "a", "d", b"a");
    // The search is behind for the look, and no longer afterwards.
    fake.before(Request::writes, State::search_catches_up);
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));
}

#[tokio::test]
async fn what_the_search_still_shows_keeps_the_folder_for_now() {
    let (fake, drive, before) = with_folder().await;
    fake.state().file("late", "a", "d", b"a");
    fake.state().search_falls_behind();
    let file = known(&drive, "late").await;
    let trashed = drive.trash(&id("late"), &file, &[]).await.unwrap();
    assert!(matches!(trashed, Written::Done(_)));
    // The answer is as old as the search: it still describes the file as not in the trash.
    fake.state().items.get_mut("late").unwrap().says = json!({ "trashed": false });
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    fake.state().items.get_mut("late").unwrap().says = json!({});
    fake.state().search_catches_up();
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert!(matches!(trashed, Written::Done(_)));
}

/// The whole sequence from `from`: what it says, and where it ends.
async fn changes(drive: &MyDrive, mut from: Option<Cursor>) -> (Vec<ItemChange>, Cursor) {
    let mut all = Vec::new();
    loop {
        let read = from.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor);
        let FeedAnswer::Page(page) = drive.feed_page(read).await.unwrap() else {
            panic!("a resync");
        };
        all.extend(page.items);
        match page.cursor {
            FeedCursor::Next(next) => from = Some(next),
            FeedCursor::Final(end) => return (all, end),
        }
    }
}

/// What the caller has to do when both searches are behind: the change log says it.
#[tokio::test]
async fn what_no_search_shows_is_in_the_change_log() {
    let (fake, drive, before) = with_folder().await;
    let (_, cursor) = changes(&drive, None).await;
    fake.state().search_falls_behind();
    fake.state().file("late", "a", "d", b"a");
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert!(matches!(trashed, Written::Done(_)));
    let (changes, _) = changes(&drive, Some(cursor)).await;
    let is_seen = changes.iter().any(|change| {
        matches!(change, ItemChange::Trashed { item, by_itself: Some(false) }
            if item.id == id("late") && item.placement.is_in(&id("d")))
    });
    assert!(is_seen, "{changes:?}");
    let back = drive.restore(&id("d")).await.unwrap();
    assert!(matches!(back, Written::Done(_)));
    assert!(is_there(&fake));
}

#[tokio::test]
async fn a_folder_whose_check_broke_off_is_checked_when_asked_again() {
    let (fake, drive, before) = with_folder().await;
    fake.before(Request::writes, |state| state.file("late", "a", "d", b"a"));
    for _ in 0..4 {
        fake.next(in_the_trash, Break::Error(500, "backendError", None));
    }
    let broken = drive.trash(&id("d"), &before, &[]).await;
    assert!(matches!(broken, Err(Error::Provider { .. })));
    assert!(fake.state().items["d"].trashed);
    let again = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(again, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));

    // Not having seen all of it is not having seen nothing.
    fake.state().delete("late");
    fake.before(Request::writes, |state| state.endless_search = true);
    let endless = drive.trash(&id("d"), &before, &[]).await;
    assert!(matches!(endless, Err(Error::IncompleteListing)));
}

/// More pages than an empty search may have, all of what was put into the trash one by one.
#[tokio::test]
async fn a_folder_with_very_much_in_the_trash_is_looked_through_to_the_end() {
    let (fake, drive, before) = with_folder().await;
    {
        let mut state = fake.state();
        for number in 0..120 {
            let child = format!("c{number:03}");
            state.file(&child, &child, "d", b"a");
            state.trash(&child);
        }
        state.page_size = 1;
    }
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert!(matches!(trashed, Written::Done(_)), "{trashed:?}");
    assert_eq!(fake.count(in_the_trash), 120);
    let back = drive.restore(&id("d")).await.unwrap();
    assert!(matches!(back, Written::Done(_)), "{back:?}");

    // What went along is on the last page.
    fake.before(Request::writes, |state| state.file("late", "a", "d", b"a"));
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));
    assert_eq!(fake.count(in_the_trash), 120 + 121);
}

/// The third page would be the first one again, and what is on the others stays unseen.
#[tokio::test]
async fn a_search_that_goes_round_in_circles_has_not_seen_everything() {
    let (fake, drive, before) = with_folder().await;
    for next in ["p1", "p2", "p1"] {
        let page = json!({ "files": [], "nextPageToken": next });
        fake.next(in_the_trash, Break::Answer(200, page.to_string()));
    }
    let circle = drive.trash(&id("d"), &before, &[]).await;
    assert!(
        matches!(circle, Err(Error::IncompleteListing)),
        "{circle:?}"
    );
    assert_eq!(fake.count(in_the_trash), 3);
}

/// Ever new page tokens, and always the same item.
#[tokio::test]
async fn a_search_that_brings_nothing_new_comes_to_an_end() {
    let (fake, drive, before) = with_folder().await;
    fake.state().file("c", "c", "d", b"a");
    fake.state().trash("c");
    fake.before(Request::writes, |state| state.repeating_search = true);
    let trashed = drive.trash(&id("d"), &before, &[]).await;
    assert!(
        matches!(trashed, Err(Error::IncompleteListing)),
        "{trashed:?}"
    );
    // The first page had something new.
    assert_eq!(fake.count(in_the_trash), 101);
}

/// Half of a `403` does not say whether Google wants it slower or not at all.
#[tokio::test]
async fn an_error_that_does_not_come_whole_refuses_nothing() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let cut = || Break::CutError(403, "userRateLimitExceeded");
    // What is read.
    fake.state().folder("e", "e", ROOT);
    fake.next(|request| !request.writes(), cut());
    assert_eq!(item(&drive, "e").await.id, id("e"));
    // A write.
    fake.next(Request::writes, cut());
    let made = drive.create_folder(&id("d"), &to(ROOT, "d")).await.unwrap();
    assert!(matches!(made, Written::Done(_)), "{made:?}");
    assert_eq!(fake.count(Request::writes), 2);
    // A part of an upload: the session goes on.
    let content = large(1);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    let writes = fake.count(Request::writes);
    fake.next(Request::is_part, cut());
    let end = go_on(&drive, &mut upload, &content).await;
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
    assert_eq!(fake.state().content("new"), content);
    let parts = fake.count(Request::is_part);
    assert_eq!(fake.count(Request::writes), writes + parts, "one session");
}

/// The one item is tried later. "Offline" would stop every other one with it.
#[tokio::test]
async fn a_refusal_that_never_comes_whole_is_about_one_item() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let cut = || Break::CutError(403, "insufficientFilePermissions");
    let is_unheard = |error: &Error| matches!(error, Error::InvalidResponse { .. });
    for _ in 0..4 {
        fake.next(Request::writes, cut());
    }
    let target = to(ROOT, "d");
    let made = drive.create_folder(&id("d"), &target).await.unwrap_err();
    assert!(is_unheard(&made), "{made:?}");
    // The drive was asked after the last of them.
    assert!(!fake.state().requests.last().unwrap().writes());

    // By then the connection is gone.
    let gone = Arc::new(AtomicBool::new(false));
    for _ in 0..3 {
        fake.next(Request::writes, cut());
    }
    let goes = Arc::clone(&gone);
    fake.before(Request::writes, move |_| goes.store(true, Relaxed));
    fake.next(Request::writes, cut());
    for _ in 0..4 {
        let gone = Arc::clone(&gone);
        let reads = move |request: &Request| !request.writes() && gone.load(Relaxed);
        fake.next(reads, Break::LostBefore);
    }
    let made = drive.create_folder(&id("d"), &target).await.unwrap_err();
    assert!(matches!(made, Error::Offline { .. }), "{made:?}");
    fake.state().forget_breaks();

    // An upload session, which is still good afterwards.
    let content = large(1);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    let to_session = |request: &Request| request.method == "PUT";
    for _ in 0..4 {
        fake.next(to_session, cut());
    }
    let source = Arc::new(content.clone());
    let end = drive.continue_upload(&mut upload, &source, &|_| {}).await;
    let end = end.unwrap_err();
    assert!(is_unheard(&end), "{end:?}");
    assert_eq!(fake.state().requests.last().unwrap().method, "GET");
    let end = go_on(&drive, &mut upload, &content).await;
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
}

/// `404` ends a session, whether or not the rest of the answer comes.
#[tokio::test]
async fn a_session_that_is_not_there_is_over_at_once() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(1);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    let to_session = |request: &Request| request.method == "PUT";
    fake.next(to_session, Break::CutError(404, "notFound"));
    let end = go_on(&drive, &mut upload, &content).await;
    assert_eq!(end, UploadEnd::StartAgain);
    assert_eq!(fake.count(to_session), 1);
}

#[tokio::test]
async fn a_folder_somebody_else_trashed_stays_there_with_what_was_known() {
    let (fake, drive, before) = with_folder().await;
    fake.state().file("late", "a", "d", b"a");
    fake.state().trash("d");
    let known = [id("late")];
    let trashed = drive.trash(&id("d"), &before, &known).await.unwrap();
    assert!(matches!(trashed, Written::AlreadyThere(_)));
    assert!(fake.state().items["d"].trashed);
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));
}

#[tokio::test]
async fn what_somebody_took_out_of_the_trash_is_not_lost_with_its_folder() {
    let (fake, drive, before) = with_folder().await;
    fake.state().file("late", "a", "d", b"a");
    let file = known(&drive, "late").await;
    let trashed = drive.trash(&id("late"), &file, &[]).await.unwrap();
    assert!(matches!(trashed, Written::Done(_)));
    // Somebody takes it out again on the web, and the search does not see it yet.
    fake.state().search_falls_behind();
    fake.state().items.get_mut("late").unwrap().trashed = false;
    fake.state().changed("late");
    fake.before(Request::writes, State::search_catches_up);
    // Not even a caller that names it, against the rule, takes it along.
    let known = [id("late")];
    let trashed = drive.trash(&id("d"), &before, &known).await.unwrap();
    assert_eq!(trashed, Written::Refused(WriteRefusal::NotEmpty));
    assert!(is_there(&fake));
}

#[tokio::test]
async fn a_folder_that_cannot_come_back_says_what_it_took_along() {
    let fake = FakeDrive::start().await;
    fake.state().folder("p", "p", ROOT);
    fake.state().folder("d", "d", "p");
    let drive = fake.drive();
    let before = known(&drive, "d").await;
    fake.before(Request::writes, |state| {
        state.file("late", "a", "d", b"a");
        state.trash("p");
    });
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    let along = vec![id("late")];
    assert_eq!(trashed, Written::Refused(WriteRefusal::TookAlong(along)));
}

#[tokio::test]
async fn a_folder_is_empty_only_when_nothing_at_all_is_said_to_be_in_it() {
    let (fake, drive, before) = with_folder().await;
    let not_empty = Written::Refused(WriteRefusal::NotEmpty);
    // Google may give an empty page and say that there is another.
    let body = json!({ "files": [], "nextPageToken": "p1" }).to_string();
    fake.next(
        |request| request.query.contains_key("q"),
        Break::Answer(200, body),
    );
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, not_empty);
    // Something in it that is not in My Drive.
    fake.state().file("s", "s", "d", b"s");
    fake.state().items.get_mut("s").unwrap().says = json!({ "driveId": "SHARED" });
    let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
    assert_eq!(trashed, not_empty);
    assert_eq!(fake.count(Request::writes), 0);
}

#[tokio::test]
async fn a_folder_whose_contents_are_hidden_is_not_an_empty_one() {
    let (fake, drive, before) = with_folder().await;
    fake.state().file("f", "a.txt", "d", b"a");
    let hidden = Written::Refused(WriteRefusal::ContentsHidden);
    for says in [json!({ "canListChildren": false }), json!({})] {
        fake.state().items.get_mut("d").unwrap().says = json!({ "capabilities": says });
        let trashed = drive.trash(&id("d"), &before, &[]).await.unwrap();
        assert_eq!(trashed, hidden);
    }
    let says = json!({ "capabilities": { "canListChildren": false } });
    fake.state().items.get_mut("d").unwrap().says = says;
    let made = drive.create_folder(&id("new"), &to("d", "a.txt")).await;
    assert_eq!(made.unwrap(), hidden);
    let children = drive.children_page(&id("d"), None).await;
    assert!(matches!(children, Err(Error::ContentsHidden)));
    assert_eq!(fake.count(Request::writes), 0);
}

#[tokio::test]
async fn a_name_is_not_free_when_the_search_never_ends() {
    let fake = FakeDrive::start().await;
    fake.state().endless_search = true;
    let made = fake.drive().create_folder(&id("new"), &to(ROOT, "a")).await;
    assert!(matches!(made, Err(Error::IncompleteListing)));
    assert_eq!(fake.count(|r| r.query.contains_key("q")), 100);
    assert_eq!(fake.count(Request::writes), 0);
}

#[tokio::test]
async fn a_document_is_renamed_and_moved_by_its_name_on_the_disk() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.folder("d", "d", ROOT);
        state.native("doc", "Plan", "document", ROOT);
        state.native("other", "Budget", "spreadsheet", "d");
        state.file("link", "Report.html", "d", b"a");
        state.file("plain", "Notes", "d", b"a");
    }
    let drive = fake.drive();
    for (name, holder) in [
        ("Report", Some("link")),
        ("Budget", Some("other")),
        // The document would be "Notes.html".
        ("Notes", None),
    ] {
        let before = known(&drive, "doc").await;
        let moved = drive.relocate(&id("doc"), &before, &to("d", name)).await;
        match (moved.unwrap(), holder) {
            (Written::Refused(WriteRefusal::NameTaken(item)), Some(holder)) => {
                assert_eq!(item.id, id(holder), "{name}");
            }
            (Written::Done(_), None) => {}
            (other, _) => panic!("{name}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_change_in_the_last_moment_shows_in_the_answer() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"a");
    let drive = fake.drive();
    let before = known(&drive, "f").await;
    fake.before(Request::writes, |state| state.write("f", b"new"));
    let Written::Done(trashed) = drive.trash(&id("f"), &before, &[]).await.unwrap() else {
        panic!("not done");
    };
    assert_eq!(trashed.content(), Some(FileContent::of(b"new")));
    assert!(matches!(
        drive.restore(&id("f")).await.unwrap(),
        Written::Done(_)
    ));

    // Overwritten: the file's history shows whose version is under ours.
    let before = known(&drive, "f").await;
    fake.before(Request::writes, |state| state.write("f", b"theirs"));
    let upload = replace(before.clone(), b"ours");
    let Written::Done(ours) = small(&drive, &upload, b"ours").await else {
        panic!("not done");
    };
    let before = before.content.unwrap().revision.unwrap();
    let overtaken = async |known: &RevisionId| {
        let ours = ours.revision().unwrap();
        drive.overtaken(&id("f"), known, ours).await.unwrap()
    };
    let Overtaken::Versions(theirs) = overtaken(&before).await else {
        panic!("not noticed");
    };
    assert_eq!(theirs.len(), 1);
    assert_eq!(overtaken(&theirs[0]).await, Overtaken::Nobody);
    // A history without the version that was known, and one without ours, say nothing.
    let newest = {
        let mut state = fake.state();
        let revisions = &mut state.items.get_mut("f").unwrap().revisions;
        let newest = revisions.pop();
        revisions.retain(|(revision, _)| *revision != before.as_str());
        newest
    };
    assert_eq!(overtaken(&theirs[0]).await, Overtaken::NotKnown);
    (fake.state().items.get_mut("f").unwrap().revisions).extend(newest);
    assert_eq!(overtaken(&before).await, Overtaken::NotKnown);
}

#[tokio::test]
async fn a_time_is_set_for_the_content_it_belongs_to() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"a");
    let drive = fake.drive();
    let before = known(&drive, "f").await;
    let set = drive.set_modified(&id("f"), &before, time()).await.unwrap();
    assert!(matches!(set, Written::Done(item) if item.modified == Some(time())));
    let again = drive.set_modified(&id("f"), &before, time()).await.unwrap();
    assert!(matches!(again, Written::AlreadyThere(_)));
    fake.state().write("f", b"b");
    let changed = drive.set_modified(&id("f"), &before, time()).await.unwrap();
    assert!(matches!(
        changed,
        Written::Refused(WriteRefusal::Changed(_))
    ));
}

#[tokio::test]
async fn small_files_are_sent_whole() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    for (name, content) in [
        ("empty", &b""[..]),
        ("lines", b"\r\n--x\r\n\r\n"),
        ("a", b"\0\xff"),
    ] {
        fake.next(Request::writes, Break::LostAfter);
        let written = small(&drive, &new_file(name, content), content).await;
        assert!(matches!(written, Written::AlreadyThere(_)), "{name}");
        assert_eq!(fake.state().content("new"), content);
        assert_eq!(item(&drive, "new").await.modified, Some(time()));
        fake.state().delete("new");
    }
    // It was saved after it was hashed.
    let written = small(&drive, &new_file("a", b"abc"), b"abd").await;
    assert_eq!(written, Written::Refused(WriteRefusal::LocalChanged));
    let written = small(&drive, &new_file("a", b"abc"), b"ab").await;
    assert_eq!(written, Written::Refused(WriteRefusal::LocalChanged));
    assert!(!fake.state().items.contains_key("new"));
}

#[tokio::test]
async fn new_content_goes_only_over_what_was_known() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"old");
    let drive = fake.drive();
    let before = known(&drive, "f").await;
    fake.state().write("f", b"theirs");
    let written = small(&drive, &replace(before.clone(), b"ours"), b"ours").await;
    assert!(matches!(
        written,
        Written::Refused(WriteRefusal::Changed(_))
    ));
    assert_eq!(fake.state().content("f"), b"theirs");
    let written = small(&drive, &replace(before, b"theirs"), b"theirs").await;
    assert!(matches!(written, Written::AlreadyThere(_)));
    // Renamed meanwhile, it is still the same content: the new name stays.
    let before = known(&drive, "f").await;
    fake.state().items.get_mut("f").unwrap().name = "b.txt".to_owned();
    let written = small(&drive, &replace(before, b"ours"), b"ours").await;
    assert!(matches!(written, Written::Done(item) if item.name.as_str() == "b.txt"));
    assert_eq!(fake.state().items["f"].mime, "text/plain", "the type stays");
}

#[tokio::test]
async fn a_file_never_becomes_a_google_document() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let mut upload = new_file("a", b"a");
    upload.mime_type = Some("application/vnd.google-apps.document".to_owned());
    small(&drive, &upload, b"a").await;
    assert_eq!(fake.state().items["new"].mime, "application/octet-stream");
}

#[tokio::test]
async fn a_large_file_goes_up_in_parts_past_every_break() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    fake.next(Request::is_part, Break::Keep(UNIT));
    fake.next(Request::is_part, Break::LostBefore);
    fake.next(Request::is_part, Break::LostAfter);
    fake.next(Request::is_part, Break::Error(503, "backendError", None));
    fake.next(Request::is_part, Break::LostAfter);
    let end = go_on(&drive, &mut upload, &content).await;
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
    assert_eq!(fake.state().content("new"), content);
    // The last part follows a look, and is small.
    let state = fake.state();
    let last = state.requests.iter().rposition(Request::is_part).unwrap();
    assert!(state.requests[last].body.len() <= UNIT);
    assert_eq!(state.requests[last - 1].method, "GET");
}

#[tokio::test]
async fn an_upload_that_gets_no_further_ends() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    // Once is met here.
    fake.next(Request::is_part, Break::Keep(UNIT));
    fake.next(Request::is_part, Break::Keep(0));
    for _ in 0..20 {
        fake.next(
            |request| {
                let range = request.headers.get("content-range");
                request.is_part() && range.is_some_and(|r| !r.starts_with("bytes 0-"))
            },
            Break::Keep(0),
        );
    }
    let source = Arc::new(content.clone());
    let result = drive.continue_upload(&mut upload, &source, &|_| {}).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "{result:?}"
    );
    let sent = fake.count(Request::is_part);
    assert_eq!(sent, 5, "one that got further, and four that did not");

    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    fake.state().forget_breaks();
    fake.next(Request::is_part, Break::Keep(0));
    let end = go_on(&drive, &mut upload, &content).await;
    assert!(matches!(end, UploadEnd::Written(Written::Done(_))));
    assert_eq!(fake.state().content("new"), content);
}

#[tokio::test]
async fn an_upload_waits_longer_every_time_it_is_told_to() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    for _ in 0..4 {
        fake.next(
            |request| request.method == "PUT",
            Break::Error(403, "userRateLimitExceeded", None),
        );
    }
    let source = Arc::new(content);
    let result = drive.continue_upload(&mut upload, &source, &|_| {}).await;
    // The tests' steps are 5 ms, 10 ms and 20 ms, each with up to 5 ms more by chance.
    assert!(
        matches!(
            result,
            Err(Error::Throttled { retry_after: Some(wait) }) if wait >= Duration::from_millis(20)
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_part_that_takes_too_long_is_followed_by_smaller_ones() {
    let fake = FakeDrive::start().await;
    let account = GoogleDrive::for_tests_of_slowness(
        &format!("{}/", fake.uri),
        Tokens::new(),
        Duration::from_secs(5),
        (1, Duration::from_secs(60)),
    );
    let drive = account.unwrap().my_drive(id(ROOT));
    let content = vec![7; 36 * UNIT];
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    fake.next(Request::is_part, Break::Hang);
    let end = go_on(&drive, &mut upload, &content).await;
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
    let state = fake.state();
    let parts: Vec<_> = (state.requests.iter())
        .filter(|request| request.is_part())
        .map(|request| request.body.len() / UNIT)
        .collect();
    assert_eq!(parts, [32, 16, 16, 3, 1]);
}

#[tokio::test]
async fn a_finished_session_need_not_say_what_it_made() {
    let fake = FakeDrive::start().await;
    fake.state().silent_sessions = true;
    let drive = fake.drive();
    let content = large(0);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    for _ in 0..2 {
        let end = go_on(&drive, &mut upload, &content).await;
        assert!(matches!(end, UploadEnd::Written(Written::AlreadyThere(_))));
    }
    assert_eq!(fake.state().content("new"), content);
}

#[tokio::test]
async fn a_session_refused_for_no_known_reason_is_over() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    for (status, reason) in [(403, "forbidden"), (403, ""), (410, "gone")] {
        let mut upload = session(&drive, &new_file("big", &content), &content).await;
        fake.next(Request::is_part, Break::Error(status, reason, None));
        let end = go_on(&drive, &mut upload, &content).await;
        assert_eq!(end, UploadEnd::StartAgain, "{status} {reason}");
    }
}

#[tokio::test]
async fn a_change_before_the_last_part_stops_it() {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.txt", ROOT, b"old");
    let drive = fake.drive();
    let content = large(0);
    let upload = replace(known(&drive, "f").await, &content);
    let mut session = session(&drive, &upload, &content).await;
    fake.before(Request::is_part, |state| state.write("f", b"theirs"));
    let end = go_on(&drive, &mut session, &content).await;
    assert!(matches!(
        end,
        UploadEnd::Written(Written::Refused(WriteRefusal::Changed(_)))
    ));
    assert_eq!(fake.state().content("f"), b"theirs");
}

#[tokio::test]
async fn a_restart_goes_on_from_the_stored_record() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let upload = new_file("big", &content);
    let mut first = session(&drive, &upload, &content).await;
    let stored: Mutex<Option<UploadRecord>> = Mutex::new(None);
    // Google keeps a piece of the first part, and then the connection is gone for good.
    fake.next(Request::is_part, Break::Keep(UNIT));
    for _ in 0..4 {
        fake.next(|request| request.method == "PUT", Break::LostBefore);
    }
    let source = Arc::new(content.clone());
    let progress = |record: &UploadRecord| *stored.lock().unwrap() = Some(record.clone());
    let result = drive.continue_upload(&mut first, &source, &progress).await;
    assert!(matches!(result, Err(Error::Offline { .. })), "{result:?}");
    assert_eq!(stored.lock().unwrap().as_ref(), Some(first.record()));

    let address = first.url().expose_secret().to_owned();
    let restart = || {
        let url = SessionUrl::new(address.clone()).unwrap();
        UploadSession::stored(url, stored.lock().unwrap().clone().unwrap())
    };
    // A file that was saved meanwhile is not joined to what is there.
    let end = go_on(&drive, &mut restart(), &large(1)).await;
    assert_eq!(end, UploadEnd::StartAgain);
    let end = go_on(&drive, &mut restart(), &content).await;
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
    assert_eq!(fake.state().content("new"), content);
}

#[tokio::test]
async fn a_session_that_is_over_says_whether_the_file_is_there() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let upload = new_file("big", &content);
    let mut over = session(&drive, &upload, &content).await;
    fake.state().forget_sessions();
    assert_eq!(
        go_on(&drive, &mut over, &content).await,
        UploadEnd::StartAgain
    );

    // The last answer was lost, and then a week went by.
    let mut done = session(&drive, &upload, &content).await;
    let end = go_on(&drive, &mut done, &content).await;
    assert!(matches!(end, UploadEnd::Written(Written::Done(_))));
    fake.state().forget_sessions();
    let end = go_on(&drive, &mut done, &content).await;
    assert!(matches!(end, UploadEnd::Written(Written::AlreadyThere(_))));
}

#[tokio::test]
async fn a_file_saved_while_it_goes_up_is_never_mixed() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    let mut upload = session(&drive, &new_file("big", &content), &content).await;
    let end = go_on(&drive, &mut upload, &large(1)).await;
    assert_eq!(
        end,
        UploadEnd::Written(Written::Refused(WriteRefusal::LocalChanged))
    );
    assert!(!fake.state().items.contains_key("new"));
}

#[tokio::test]
async fn what_google_refuses_is_said() {
    let fake = FakeDrive::start().await;
    let drive = fake.drive();
    let content = large(0);
    for (reason, refusal) in [
        ("storageQuotaExceeded", WriteRefusal::QuotaFull),
        (
            "activeItemCreationLimitExceeded",
            WriteRefusal::TooManyItems,
        ),
        ("myDriveHierarchyDepthLimitExceeded", WriteRefusal::TooDeep),
    ] {
        fake.next(Request::writes, Break::Error(403, reason, None));
        let made = drive
            .create_folder(&id("new"), &to(ROOT, "a"))
            .await
            .unwrap();
        assert_eq!(made, Written::Refused(refusal.clone()));
        let mut upload = session(&drive, &new_file("big", &content), &content).await;
        fake.next(Request::is_part, Break::Error(403, reason, None));
        let end = go_on(&drive, &mut upload, &content).await;
        assert_eq!(end, UploadEnd::Written(Written::Refused(refusal)));
    }
    fake.next(
        Request::writes,
        Break::Error(403, "insufficientPermissions", None),
    );
    let made = drive.create_folder(&id("new"), &to(ROOT, "a")).await;
    assert!(matches!(made, Err(Error::PermissionsNotGranted { .. })));
    fake.next(
        Request::writes,
        Break::Error(403, "userRateLimitExceeded", None),
    );
    let made = drive
        .create_folder(&id("new"), &to(ROOT, "a"))
        .await
        .unwrap();
    assert!(matches!(made, Written::Done(_)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever is lost, and however often it is asked again: one item, whole, or an error.
    #[test]
    fn a_new_file_is_there_once_and_whole(
        breaks in proptest::collection::vec(0..6_u8, 0..8),
        is_silent in any::<bool>(),
        is_large in any::<bool>(),
        restarts in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let fake = FakeDrive::start().await;
            let drive = fake.drive();
            fake.state().silent_sessions = is_silent;
            let content = if is_large { large(0) } else { b"small".to_vec() };
            for kind in breaks {
                fake.next(|request| request.method != "GET", match kind {
                    0 => Break::LostBefore,
                    1 => Break::LostAfter,
                    2 => Break::Error(500, "backendError", None),
                    3 => Break::Error(403, "rateLimitExceeded", None),
                    4 => Break::Keep(0),
                    _ => Break::Error(503, "backendError", Some("0")),
                });
            }
            let upload = new_file("a", &content);
            let source = Arc::new(content.clone());
            let mut open: Option<UploadSession> = None;
            for _ in 0..20 {
                let end = match &mut open {
                    None => match drive.start_upload(&upload, &source).await {
                        Ok(UploadStart::Session(session)) => {
                            open = Some(*session);
                            continue;
                        }
                        Ok(UploadStart::Ended(written)) => UploadEnd::Written(written),
                        Err(_) => continue,
                    },
                    Some(session) => {
                        match drive.continue_upload(session, &source, &|_| {}).await {
                            Ok(end) => end,
                            Err(_) if restarts => {
                                let url = session.url().clone();
                                let record = session.record().clone();
                                open = Some(UploadSession::stored(url, record));
                                continue;
                            }
                            Err(_) => continue,
                        }
                    }
                };
                match end {
                    UploadEnd::Written(Written::Done(_) | Written::AlreadyThere(_)) => {
                        assert_eq!(fake.state().content("new"), content);
                        assert_eq!(fake.state().items.len(), 2);
                        return;
                    }
                    UploadEnd::StartAgain => open = None,
                    UploadEnd::Written(other) => panic!("{other:?}"),
                }
            }
            panic!("it never ended");
        });
    }
}
