//! What this crate writes to the log: ids of items, counts and Google's reason words. Never a
//! name, a token, an address of an upload, a cursor or Google's messages.
//!
//! A program of its own with one test: `tracing` remembers for every log line whether anyone
//! listens, so a test beside it without a subscriber could switch a line off for this one.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod fake_drive;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use asya_drive_gdrive::{
    Cursor, Destination, FileContent, FileVersion, ItemAnswer, Known, Name, Partial, ReadFrom,
    SMALL_UPLOAD_MAX, Upload, UploadStart, UploadTo,
};
use common::{ROOT, id};
use fake_drive::{Break, FakeDrive, Request};
use serde_json::json;
use tracing::field::{Field, Visit};
use tracing::span;

/// Keeps every event of this crate, at every level, one per line.
struct Lines(Arc<Mutex<String>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{field}={value:?} ");
    }
}

impl tracing::Subscriber for Lines {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target().starts_with("asya_drive_gdrive")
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

fn media(request: &Request) -> bool {
    request.query.contains_key("alt")
}

#[tokio::test]
async fn nothing_private_is_logged() {
    let logged = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Lines(Arc::clone(&logged))).unwrap();
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.page_size = 2;
        state.file("ITEMID", "SECRETNAME.txt", ROOT, b"SECRETCONTENT");
        state.file("BADHASH", "SECRETNAME.txt", ROOT, b"x");
        state.items.get_mut("BADHASH").unwrap().says = json!({ "md5Checksum": "SECRETHASH" });
    }
    let drive = fake.drive();

    // Reading, with everything that goes wrong.
    fake.next(|_| true, Break::Error(403, "userRateLimitExceeded", None));
    fake.next(
        |_| true,
        Break::Error(500, "SECRETNAME in the reason", None),
    );
    fake.next(|_| true, Break::Error(401, "authError", None));
    fake.next(|_| true, Break::LostBefore);
    drive.feed_page(ReadFrom::Start).await.unwrap();
    for cursor in ["changes:SECRETCURSOR", "SECRETCURSOR"] {
        let cursor = Cursor::new(cursor).unwrap();
        drive.feed_page(ReadFrom::Cursor(&cursor)).await.unwrap();
    }
    drive.item(&id("nothing")).await.unwrap();

    // Fetching.
    let ItemAnswer::Present(item) = drive.item(&id("ITEMID")).await.unwrap() else {
        panic!("not there");
    };
    let version = FileVersion::of(&item).unwrap();
    for how in [Break::Cut(3), Break::Error(403, "cannotDownloadFile", None)] {
        fake.next(media, how);
    }
    let never = std::future::pending();
    let mut into = Vec::new();
    drive
        .download(
            &item.id,
            &version,
            &mut Partial::new(),
            &mut into,
            |_| {},
            never,
        )
        .await
        .unwrap_err();

    // Writing.
    let to = Destination {
        parent: id(ROOT),
        name: Name::new("SECRETNAME"),
    };
    fake.next(Request::writes, Break::LostAfter);
    fake.next(Request::writes, Break::Error(400, "invalid", None));
    drive.create_folder(&id("NEWID"), &to).await.unwrap();
    drive.trash(&item.id, &Known::of(&item), &[]).await.unwrap();
    let content = vec![b'x'; usize::try_from(SMALL_UPLOAD_MAX).unwrap() + 1];
    let upload = Upload {
        to: UploadTo::New {
            id: id("BIGID"),
            to: Destination {
                name: Name::new("SECRETNAME2"),
                ..to
            },
        },
        content: FileContent::of(&content),
        modified: None,
        mime_type: None,
    };
    let source = Arc::new(content);
    let UploadStart::Session(mut session) = drive.start_upload(&upload, &source).await.unwrap()
    else {
        panic!("no session");
    };
    fake.next(Request::is_part, Break::LostBefore);
    fake.next(Request::is_part, Break::Error(500, "backendError", None));
    drive
        .continue_upload(&mut session, &source, &|_| {})
        .await
        .unwrap();

    let logged = logged.lock().unwrap();
    for private in ["SECRET", "PRIVATE", "Bearer", "http://", "upload_id"] {
        for line in logged.lines() {
            assert!(!line.contains(private), "{private} is in the log: {line}");
        }
    }
    // It was listening.
    for expected in [
        "ITEMID",
        "NEWID",
        "userRateLimitExceeded",
        "asking an upload session",
    ] {
        assert!(
            logged.contains(expected),
            "{expected} is not in the log:\n{logged}"
        );
    }
}
