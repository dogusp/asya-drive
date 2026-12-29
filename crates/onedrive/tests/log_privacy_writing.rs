//! What writing to a drive writes to the log: item ids, never names, content, upload addresses or
//! tokens. A program of its own with one test, for the reason `log_privacy.rs` gives.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    unreachable_pub,
    missing_docs,
    reason = "test helpers: a panic is how a test fails, and not every helper is used here"
)]

mod common;
mod fake_drive;

use std::fmt::Write as _;
use std::io;
use std::sync::{Arc, Mutex};

use asya_drive_onedrive::{
    Destination, DriveId, Error, FileContent, ItemId, ItemName, QuickXorHash, SMALL_UPLOAD_MAX,
    Upload, UploadSource, UploadStart, UploadTo,
};
use fake_drive::{DRIVE, FakeDrive, Fault, ROOT, SENT_TOKEN, WORK_DRIVE};
use tracing::field::{Field, Visit};
use tracing::span;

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

/// A file too large to go without a session. Nothing here gets as far as its end.
struct Zeros;

impl UploadSource for Zeros {
    fn read_exact_at(&self, buffer: &mut [u8], _: u64) -> io::Result<()> {
        buffer.fill(0);
        Ok(())
    }
}

/// What a refusal shows of itself when Microsoft's answer quotes the refresh token it was sent: the
/// error of a large file, which keeps the answer, in every way it can be printed.
async fn a_quoting_refusal() -> String {
    let fake = FakeDrive::start_sharepoint().await;
    let drive = DriveId::new(WORK_DRIVE).unwrap();
    let upload = Upload {
        to: UploadTo::New(Destination {
            parent: ItemId::new(ROOT).unwrap(),
            name: ItemName::new("PRIVATE").unwrap(),
        }),
        content: FileContent {
            size: SMALL_UPLOAD_MAX + 1,
            hash: QuickXorHash::of(b""),
        },
        modified: None,
    };
    let started = fake.graph.start_upload(&drive, &upload).await.unwrap();
    let UploadStart::Session(mut session) = started else {
        panic!("no session");
    };
    let quoting = serde_json::json!({
        "error": "invalid_grant",
        "error_description": format!("AADSTS65001: no consent, sent {SENT_TOKEN}, bye"),
        "error_codes": [65001],
        "trace_id": SENT_TOKEN,
    });
    fake.state().sharepoint_refusals.push_back((400, quoting));
    let source = Arc::new(Zeros);
    let error = fake
        .graph
        .continue_upload(&mut session, &source, &|_| {})
        .await
        .unwrap_err();
    // The answer is in the error, without the token it quoted: were the text left out as a whole,
    // the caller's search for the token would prove nothing.
    let Error::UploadPermission {
        details: Some(details),
        ..
    } = &error
    else {
        panic!("another error");
    };
    let sent = fake.state().tokens_asked.last().unwrap().1.clone();
    assert!(sent.starts_with("fake-refresh-token"));
    assert!(details.message.contains("no consent, sent "));
    assert!(details.message.ends_with(", bye"));
    format!("{error:?} {error} {}", error.details_text().unwrap())
}

/// Uploads to `SharePoint` with its own token: one that works, one that is refused, and no token.
async fn with_a_token() -> String {
    let fake = FakeDrive::start_sharepoint().await;
    let drive = DriveId::new(WORK_DRIVE).unwrap();
    let data = b"PRIVATE content".to_vec();
    let source = Arc::new(data.clone());
    let mut said = String::new();
    for number in 0..3 {
        let content = FileContent {
            size: data.len() as u64,
            hash: QuickXorHash::of(&data),
        };
        let upload = Upload {
            to: UploadTo::New(Destination {
                parent: ItemId::new(ROOT).unwrap(),
                name: ItemName::new(&format!("PRIVATE{number}")).unwrap(),
            }),
            content,
            modified: None,
        };
        let started = fake.graph.start_upload(&drive, &upload).await.unwrap();
        let UploadStart::Session(mut session) = started else {
            panic!("no session");
        };
        if number > 0 {
            let mut state = fake.state();
            state.good_tokens.clear();
            let quoting = serde_json::json!({
                "error": "invalid_grant",
                "error_description": format!("AADSTS65001: no consent, {SENT_TOKEN}"),
                "error_codes": [65001],
            });
            state.sharepoint_refusals.push_back((400, quoting));
        }
        let end = fake
            .graph
            .continue_upload(&mut session, &source, &|_| {})
            .await;
        let _ = write!(said, "{end:?} {session:?} {:?}", fake.graph);
        let refused = fake.graph.session().refresh_now().await;
        let _ = write!(said, "{refused:?}");
    }
    // What the drive itself says of the file is the caller's.
    said.replace("PRIVATE0", "")
        .replace("PRIVATE1", "")
        .replace("PRIVATE2", "")
}

#[tokio::test]
async fn writing_logs_ids_never_names_addresses_or_tokens() {
    let logged = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Lines(Arc::clone(&logged))).unwrap();
    let fake = FakeDrive::start().await;
    let drive = DriveId::new(DRIVE).unwrap();
    let data = b"PRIVATE content".to_vec();
    let source = Arc::new(data.clone());
    let mut said = String::new();
    // Each fault at the first part, then a server that puts the file elsewhere, one that alters
    // it, and an address of somebody else.
    let faults = [
        Fault::LostBefore,
        Fault::LostAfter,
        Fault::FailedAfter(500),
        Fault::Refuse(401),
        Fault::Refuse(403),
        Fault::Refuse(416),
        Fault::Fine,
        Fault::Fine,
        Fault::Fine,
    ];
    for (number, fault) in faults.into_iter().enumerate() {
        let name = format!("PRIVATE{number}");
        let upload = Upload {
            to: UploadTo::New(Destination {
                parent: ItemId::new(ROOT).unwrap(),
                name: ItemName::new(&name).unwrap(),
            }),
            content: FileContent {
                size: data.len() as u64,
                hash: QuickXorHash::of(&data),
            },
            modified: None,
        };
        {
            let mut state = fake.state();
            match number {
                6 => state.mistaken = Some((name, "PRIVATE elsewhere".to_owned())),
                7 => state.alters = true,
                8 => state.session_host = Some("https://SECRET.evil.example".to_owned()),
                _ => {}
            }
        }
        let mut started = fake.graph.start_upload(&drive, &upload).await.unwrap();
        let UploadStart::Session(session) = &mut started else {
            panic!("no session");
        };
        // Debug output ends up in logs too.
        let _ = write!(said, "{session:?}");
        fake.state().faults = [fault].into();
        let end = fake.graph.continue_upload(session, &source, &|_| {}).await;
        if let Err(error) = end {
            let _ = write!(said, "{error:?} {error}");
        }
        fake.state().faults.clear();
        let _ = fake.graph.upload_small(&drive, &upload, &source).await;
    }
    said.push_str(&with_a_token().await);
    said.push_str(&a_quoting_refusal().await);
    said.push_str(&logged.lock().unwrap());
    assert!(said.contains("made another content"), "{said}");
    assert!(said.contains("not one of Microsoft's"), "{said}");
    assert!(said.contains("no access token for uploads"), "{said}");
    for private in [
        "PRIVATE",
        "SECRET",
        "fake-access-token",
        "fake-refresh-token",
        "fake-sharepoint-token",
        "contoso",
    ] {
        assert!(!said.contains(private), "{private}: {said}");
    }
}
