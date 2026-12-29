//! Fetching content from the fake: broken off, changed on the way, continued after a restart,
//! refused. Whatever happens, "done" is said only of the right bytes.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod fake_drive;

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::time::Duration;

use asya_drive_gdrive::{
    Checked, DownloadError, Downloaded, Error, FileContent, FileVersion, GoogleDrive, ItemAnswer,
    Md5Hasher, MyDrive, Partial, PartialFile, Refusal,
};
use common::{ROOT, Tokens, id};
use fake_drive::{Break, FakeDrive, Request};
use proptest::prelude::*;
use serde_json::{Value, json};

fn content(length: usize) -> Vec<u8> {
    (0..length)
        .map(|n| u8::try_from(n * n % 251).unwrap())
        .collect()
}

fn media(request: &Request) -> bool {
    request.query.get("alt").is_some_and(|alt| alt == "media")
}

async fn version(drive: &MyDrive, which: &str) -> FileVersion {
    match drive.item(&id(which)).await.unwrap() {
        ItemAnswer::Present(item) => FileVersion::of(&item).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// A drive with the file `f`, its version, and nothing fetched yet.
async fn with_file(bytes: &[u8], says: Value) -> (FakeDrive, MyDrive, FileVersion) {
    let fake = FakeDrive::start().await;
    fake.state().file("f", "a.bin", ROOT, bytes);
    fake.state().items.get_mut("f").unwrap().says = says;
    let drive = fake.drive();
    let version = version(&drive, "f").await;
    (fake, drive, version)
}

async fn fetch(
    drive: &MyDrive,
    version: &FileVersion,
    partial: &mut Partial,
    into: &mut Vec<u8>,
) -> Result<Downloaded, DownloadError> {
    let never = std::future::pending();
    drive
        .download(&id("f"), version, partial, into, |_| {}, never)
        .await
}

#[tokio::test]
async fn a_download_goes_on_where_it_broke_off() {
    let bytes = content(5000);
    let (fake, drive, version) = with_file(&bytes, json!({})).await;
    fake.next(media, Break::Cut(1000));
    fake.next(media, Break::LostBefore);
    fake.next(media, Break::Cut(2500));
    fake.next(media, Break::Error(429, "rateLimitExceeded", None));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let done = fetch(&drive, &version, &mut partial, &mut into)
        .await
        .unwrap();
    assert_eq!(done.checked, Checked::Hash);
    assert_eq!(into, bytes);
    assert!(!partial.can_continue());
    let ranges: Vec<_> = (fake.state().requests.iter())
        .filter(|request| media(request))
        .map(|request| request.headers.get("range").cloned().unwrap_or_default())
        .collect();
    assert_eq!(
        ranges,
        [
            "",
            "bytes=1000-",
            "bytes=1000-",
            "bytes=3500-",
            "bytes=3500-"
        ]
    );
}

#[tokio::test]
async fn two_versions_never_become_one_file() {
    let (fake, drive, version) = with_file(&content(4000), json!({})).await;
    fake.next(media, Break::Cut(1000));
    // The same length, so that only the hash can tell.
    let new = vec![7; 4000];
    let saved = new.clone();
    fake.before(
        |request| request.headers.contains_key("range"),
        move |state| state.write("f", &saved),
    );
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let current = match fetch(&drive, &version, &mut partial, &mut into).await {
        Err(DownloadError::Changed { current }) => *current,
        other => panic!("{other:?}"),
    };
    assert!(!partial.can_continue());
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    fetch(&drive, &current, &mut partial, &mut into)
        .await
        .unwrap();
    assert_eq!(into, new);
}

#[tokio::test]
async fn a_file_with_another_length_is_not_even_begun() {
    let (fake, drive, version) = with_file(&content(4000), json!({})).await;
    fake.state().write("f", &content(10));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(matches!(result, Err(DownloadError::Changed { .. })));
    assert_eq!(into, [] as [u8; 0]);
}

#[tokio::test]
async fn content_that_is_not_what_google_describes_is_said() {
    let says = json!({ "md5Checksum": "00000000000000000000000000000000" });
    let (fake, drive, version) = with_file(&content(4000), says).await;
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(
        matches!(result, Err(DownloadError::ContentDiffers)),
        "{result:?}"
    );
    // In pieces it could be the pieces' fault.
    fake.next(media, Break::Cut(100));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(
        matches!(result, Err(DownloadError::PartialUnusable)),
        "{result:?}"
    );
}

#[tokio::test]
async fn without_a_hash_the_revision_has_to_stay() {
    let bytes = content(3000);
    let (fake, drive, version) = with_file(&bytes, json!({ "md5Checksum": null })).await;
    fake.next(media, Break::Cut(500));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let done = fetch(&drive, &version, &mut partial, &mut into)
        .await
        .unwrap();
    assert_eq!(done.checked, Checked::RevisionOnly);
    assert_eq!(into, bytes);

    // Changed between the first piece and the second, and nothing but the revision shows it.
    fake.next(media, Break::Cut(500));
    fake.before(
        |request| request.headers.contains_key("range"),
        |state| state.write("f", &[1; 3000]),
    );
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(
        matches!(result, Err(DownloadError::Changed { .. })),
        "{result:?}"
    );
    assert!(!partial.can_continue());

    // What a restart left behind belongs to nothing that can be shown.
    let current = self::version(&drive, "f").await;
    let mut hasher = Md5Hasher::new();
    hasher.update(&[1; 10]);
    let result = fetch(
        &drive,
        &current,
        &mut Partial::from_written(hasher),
        &mut vec![1; 10],
    )
    .await;
    assert!(matches!(result, Err(DownloadError::PartialUnusable)));
}

/// As [`fetch`], cancelled when `at` bytes are written.
async fn fetch_until(
    drive: &MyDrive,
    version: &FileVersion,
    partial: &mut Partial,
    into: &mut Vec<u8>,
    at: u64,
) -> Result<Downloaded, DownloadError> {
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let mut stop = Some(stop);
    let progress = |progress: asya_drive_gdrive::Progress| {
        if progress.received >= at
            && let Some(stop) = stop.take()
        {
            let _ = stop.send(());
        }
    };
    let cancel = async {
        let _ = stopped.await;
    };
    drive
        .download(&id("f"), version, partial, into, progress, cancel)
        .await
}

#[tokio::test]
async fn a_file_without_a_hash_cancelled_after_its_last_byte_is_only_checked() {
    let bytes = content(3000);
    let (fake, drive, version) = with_file(&bytes, json!({ "md5Checksum": null })).await;
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch_until(&drive, &version, &mut partial, &mut into, 3000).await;
    assert!(matches!(result, Err(DownloadError::Cancelled)));
    assert!(partial.can_continue());
    // The check may break off as well, and costs no byte. The look before it is answered.
    let look = |request: &Request| request.path.ends_with("/f") && !media(request);
    fake.next(look, Break::NoRange);
    for _ in 0..4 {
        fake.next(look, Break::Error(500, "backendError", None));
    }
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(matches!(result, Err(DownloadError::Provider(_))));
    assert!(partial.can_continue());
    let done = fetch(&drive, &version, &mut partial, &mut into).await;
    assert_eq!(done.unwrap().checked, Checked::RevisionOnly);
    assert_eq!(into, bytes);
    assert_eq!(fake.count(media), 1);
}

#[tokio::test]
async fn a_range_behind_the_end_is_not_the_files_fault_without_its_length() {
    let bytes = content(3000);
    let says = json!({ "md5Checksum": null, "size": null });
    let (_fake, drive, version) = with_file(&bytes, says).await;
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let result = fetch_until(&drive, &version, &mut partial, &mut into, 3000).await;
    assert!(matches!(result, Err(DownloadError::Cancelled)));
    // Everything is written, and nobody can tell: Google has nothing behind it.
    let result = fetch(&drive, &version, &mut partial, &mut into).await;
    assert!(
        matches!(result, Err(DownloadError::PartialUnusable)),
        "{result:?}"
    );
    assert!(!partial.can_continue());
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let done = fetch(&drive, &version, &mut partial, &mut into).await;
    assert_eq!(done.unwrap().checked, Checked::RevisionOnly);
    assert_eq!(into, bytes);
}

#[tokio::test]
async fn a_range_refused_inside_a_file_is_a_content_that_differs() {
    let (fake, drive, version) = with_file(&content(3000), json!({})).await;
    fake.next(media, Break::Cut(100));
    fake.next(
        media,
        Break::Error(416, "requestedRangeNotSatisfiable", None),
    );
    let result = fetch(&drive, &version, &mut Partial::new(), &mut Vec::new()).await;
    assert!(
        matches!(result, Err(DownloadError::ContentDiffers)),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_server_that_ignores_the_range_gives_no_byte_twice() {
    for says in [json!({}), json!({ "md5Checksum": null })] {
        let bytes = content(3000);
        let (fake, drive, version) = with_file(&bytes, says).await;
        fake.next(media, Break::Cut(1000));
        fake.next(media, Break::NoRange);
        let mut into = Vec::new();
        fetch(&drive, &version, &mut Partial::new(), &mut into)
            .await
            .unwrap();
        assert_eq!(into, bytes);
        assert_eq!(fake.count(media), 2);
    }
}

#[tokio::test]
async fn an_answer_for_another_range_or_encoded_is_refused() {
    // Without a hash nothing else would show it.
    let (fake, drive, version) = with_file(&content(3000), json!({ "md5Checksum": null })).await;
    for header in [
        ("Content-Range", "bytes 400-2999/3000"),
        ("Content-Range", "bytes 0-2999/3000"),
        ("Content-Range", "bytes 500-499/3000"),
        ("Content-Range", ""),
        ("Content-Encoding", "gzip"),
    ] {
        fake.next(media, Break::Cut(500));
        fake.next(media, Break::Header(header.0, header.1));
        let mut into = Vec::new();
        let result = fetch(&drive, &version, &mut Partial::new(), &mut into).await;
        assert!(
            matches!(
                result,
                Err(DownloadError::Provider(Error::InvalidResponse { .. }))
            ),
            "{header:?}: {result:?}"
        );
        assert_eq!(into.len(), 500);
    }
}

#[tokio::test]
async fn a_download_that_would_never_end_is_interrupted() {
    let (fake, _, version) = with_file(&content(3000), json!({})).await;
    // More in no time than any server can give: the first piece is too slow.
    let account = GoogleDrive::for_tests_of_slowness(
        &format!("{}/", fake.uri),
        Tokens::new(),
        Duration::from_secs(60),
        (u64::MAX, Duration::ZERO),
    );
    let drive = account.unwrap().my_drive(id(ROOT));
    let mut partial = Partial::new();
    let result = fetch(&drive, &version, &mut partial, &mut Vec::new()).await;
    assert!(matches!(result, Err(DownloadError::Interrupted)));
    assert!(partial.can_continue());
    assert_eq!(fake.count(media), 1);
}

/// An error whose body never comes would hold the download's place for ever. And a `403` without it may
/// be a rate limit: taken for a refusal, it would keep the file away until it changes.
#[tokio::test]
async fn an_error_that_does_not_come_whole_is_asked_again() {
    let bytes = content(3000);
    let (fake, _, version) = with_file(&bytes, json!({})).await;
    let account = GoogleDrive::for_tests_of_slowness(
        &format!("{}/", fake.uri),
        Tokens::new(),
        Duration::from_secs(3),
        (0, Duration::from_secs(60)),
    );
    let drive = account.unwrap().my_drive(id(ROOT));

    fake.next(media, Break::HangInError(500));
    fake.next(media, Break::HangInError(403));
    fake.next(media, Break::CutError(403, "userRateLimitExceeded"));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let fetched = fetch(&drive, &version, &mut partial, &mut into);
    let done = tokio::time::timeout(Duration::from_secs(60), fetched)
        .await
        .unwrap();
    assert_eq!(done.unwrap().checked, Checked::Hash);
    assert_eq!(into, bytes);
    assert_eq!(fake.count(media), 4);
}

/// With a server that never says the whole of it the download ends, as something to try again.
#[tokio::test]
async fn an_error_that_never_comes_whole_is_no_refusal() {
    let (fake, drive, version) = with_file(&content(3000), json!({})).await;
    for _ in 0..50 {
        fake.next(media, Break::CutError(403, "insufficientFilePermissions"));
    }
    let mut partial = Partial::new();
    let result = fetch(&drive, &version, &mut partial, &mut Vec::new()).await;
    assert!(
        matches!(result, Err(DownloadError::Interrupted)),
        "{result:?}"
    );
    // Said whole, it is one.
    fake.state().forget_breaks();
    let refusal = Break::Error(403, "insufficientFilePermissions", None);
    fake.next(media, refusal);
    let result = fetch(&drive, &version, &mut partial, &mut Vec::new()).await;
    assert!(
        matches!(
            &result,
            Err(DownloadError::Refused {
                refusal: Refusal::NotAllowed,
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_leftover_that_is_too_long_is_not_the_files_fault() {
    let bytes = content(3000);
    let (fake, drive, version) = with_file(&bytes, json!({})).await;
    for length in [3000, 5000] {
        let mut into = vec![9; length];
        let mut hasher = Md5Hasher::new();
        hasher.update(&into);
        let mut partial = Partial::from_written(hasher);
        let result = fetch(&drive, &version, &mut partial, &mut into).await;
        assert!(
            matches!(result, Err(DownloadError::PartialUnusable)),
            "{length}: {result:?}"
        );
        assert!(!partial.can_continue());
    }
    assert_eq!(fake.count(media), 0);
}

#[tokio::test]
async fn a_temporary_file_somebody_else_wrote_to_is_not_finished() {
    let bytes = content(9000);
    let (_fake, drive, version) = with_file(&bytes, json!({})).await;
    let file = tempfile::tempfile().unwrap();
    let other = file.try_clone().unwrap();
    let mut partial = PartialFile::open(file).await.unwrap();
    let progress = |progress: asya_drive_gdrive::Progress| {
        if progress.received == 9000 {
            other.set_len(9001).unwrap();
        }
    };
    let never = std::future::pending;
    let result = partial
        .download(&drive, &id("f"), &version, progress, never())
        .await;
    assert!(matches!(result, Err(DownloadError::Write(_))), "{result:?}");
    let done = partial
        .download(&drive, &id("f"), &version, |_| {}, never())
        .await;
    assert_eq!(done.unwrap().size, 9000);
}

#[tokio::test]
async fn a_file_google_does_not_describe_is_refused() {
    let says = json!({ "md5Checksum": null, "headRevisionId": null });
    let (fake, drive, version) = with_file(b"abc", says).await;
    let result = fetch(&drive, &version, &mut Partial::new(), &mut Vec::new()).await;
    assert!(matches!(
        result,
        Err(DownloadError::Refused {
            refusal: Refusal::NotDescribed,
            ..
        })
    ));
    assert_eq!(fake.count(media), 0);
}

#[tokio::test]
async fn refusals_have_their_reasons_and_spare_the_partial() {
    let (fake, drive, version) = with_file(&content(3000), json!({})).await;
    for (reason, expected) in [
        ("cannotDownloadAbusiveFile", Refusal::Abusive),
        ("fileNotDownloadable", Refusal::NotAFile),
        ("downloadQuotaExceeded", Refusal::QuotaExceeded),
        ("cannotDownloadFile", Refusal::NotAllowed),
        ("insufficientFilePermissions", Refusal::NotAllowed),
    ] {
        fake.next(media, Break::Cut(100));
        fake.next(media, Break::Error(403, reason, None));
        let (mut partial, mut into) = (Partial::new(), Vec::new());
        match fetch(&drive, &version, &mut partial, &mut into).await {
            Err(DownloadError::Refused {
                refusal,
                details: Some(details),
            }) => {
                assert_eq!(refusal, expected);
                assert_eq!(details.reason, reason);
            }
            other => panic!("{other:?}"),
        }
        assert!(partial.can_continue());
        assert_eq!(partial.received(), 100);
    }
    let acknowledged = fake.count(|request| request.query.contains_key("acknowledgeAbuse"));
    assert_eq!(acknowledged, 0);
    fake.next(media, Break::Error(403, "domainPolicy", None));
    let result = fetch(&drive, &version, &mut Partial::new(), &mut Vec::new()).await;
    assert!(matches!(
        result,
        Err(DownloadError::Provider(Error::BlockedByPolicy { .. }))
    ));
}

#[tokio::test]
async fn a_file_that_is_gone_is_proven_and_one_in_the_trash_still_comes() {
    let bytes = content(100);
    let (fake, drive, version) = with_file(&bytes, json!({})).await;
    fake.state().trash("f");
    let mut into = Vec::new();
    fetch(&drive, &version, &mut Partial::new(), &mut into)
        .await
        .unwrap();
    assert_eq!(into, bytes);
    fake.state().delete("f");
    let result = fetch(&drive, &version, &mut Partial::new(), &mut Vec::new()).await;
    assert!(matches!(result, Err(DownloadError::Gone)));
}

#[tokio::test]
async fn an_empty_file_needs_no_request() {
    let (fake, drive, version) = with_file(b"", json!({})).await;
    let mut into = Vec::new();
    let done = fetch(&drive, &version, &mut Partial::new(), &mut into)
        .await
        .unwrap();
    assert_eq!((done.size, into.len(), fake.count(media)), (0, 0, 0));
}

#[tokio::test]
async fn a_cancelled_download_can_go_on() {
    let bytes = content(3000);
    let (fake, drive, version) = with_file(&bytes, json!({})).await;
    fake.next(media, Break::Cut(1000));
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let mut stop = Some(stop);
    let progress = |_| {
        if let Some(stop) = stop.take() {
            let _ = stop.send(());
        }
    };
    let cancel = async {
        let _ = stopped.await;
    };
    let result = drive
        .download(
            &id("f"),
            &version,
            &mut partial,
            &mut into,
            progress,
            cancel,
        )
        .await;
    assert!(matches!(result, Err(DownloadError::Cancelled)));
    assert!(partial.can_continue());
    assert_eq!(partial.received(), into.len() as u64);
    fetch(&drive, &version, &mut partial, &mut into)
        .await
        .unwrap();
    assert_eq!(into, bytes);
}

#[tokio::test]
async fn a_partial_file_goes_on_after_a_restart() {
    let bytes = content(9000);
    let (fake, drive, version) = with_file(&bytes, json!({})).await;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes[..4000]).unwrap();
    let mut partial = PartialFile::open(file).await.unwrap();
    assert_eq!(partial.received(), 4000);
    let never = std::future::pending;
    let done = partial
        .download(&drive, &id("f"), &version, |_| {}, never())
        .await
        .unwrap();
    assert_eq!(done.size, 9000);
    assert_eq!(
        fake.count(|request| request.headers.contains_key("range")),
        1
    );
    let mut file = partial.into_file().await.unwrap();
    let mut read = Vec::new();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.read_to_end(&mut read).unwrap();
    assert_eq!(read, bytes);

    // One that a crash damaged is found at the end, emptied, and fetched again.
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&[9; 4000]).unwrap();
    let mut partial = PartialFile::open(file).await.unwrap();
    let result = partial
        .download(&drive, &id("f"), &version, |_| {}, never())
        .await;
    assert!(matches!(result, Err(DownloadError::PartialUnusable)));
    partial
        .download(&drive, &id("f"), &version, |_| {}, never())
        .await
        .unwrap();
    let mut file = partial.into_file().await.unwrap();
    let mut read = Vec::new();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.read_to_end(&mut read).unwrap();
    assert_eq!(read, bytes);
}

/// A full disk.
struct Full;

impl tokio::io::AsyncWrite for Full {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::StorageFull.into()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_failed_write_ends_the_partial() {
    let (_fake, drive, version) = with_file(&content(100), json!({})).await;
    let mut partial = Partial::new();
    let never = std::future::pending();
    let result = drive
        .download(&id("f"), &version, &mut partial, &mut Full, |_| {}, never)
        .await;
    assert!(matches!(result, Err(DownloadError::Write(_))));
    assert!(!partial.can_continue());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However the answers break and whenever the file is saved: done means the version asked
    /// for, byte for byte.
    #[test]
    fn done_means_the_version_asked_for(
        length in 1..4000_usize,
        breaks in proptest::collection::vec((0..4_u8, 0..4000_usize), 0..6),
        saved_at in proptest::option::of(0..6_usize),
        // Up to longer than the file.
        kept in 0..5000_usize,
        is_damaged in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let bytes = content(length);
            let (fake, drive, version) = with_file(&bytes, json!({})).await;
            for (at, (kind, cut)) in breaks.into_iter().enumerate() {
                if saved_at == Some(at) {
                    fake.before(media, move |state| state.write("f", &vec![3; length]));
                }
                fake.next(media, match kind {
                    0 => Break::LostBefore,
                    1 => Break::Error(500, "backendError", None),
                    2 => Break::Error(403, "rateLimitExceeded", None),
                    _ => Break::Cut(cut),
                });
            }
            let mut into = content(kept);
            if is_damaged && let Some(first) = into.first_mut() {
                *first ^= 1;
            }
            let mut hasher = Md5Hasher::new();
            hasher.update(&into);
            let mut partial = Partial::from_written(hasher);
            for _ in 0..10 {
                match fetch(&drive, &version, &mut partial, &mut into).await {
                    Ok(done) => {
                        assert_eq!(into, bytes);
                        assert_eq!(Some(done.size), version.size);
                        assert_eq!(Some(FileContent::of(&into)), version.content());
                        return;
                    }
                    Err(DownloadError::Changed { .. }) => {
                        assert!(saved_at.is_some());
                        return;
                    }
                    Err(DownloadError::ContentDiffers) => panic!("Google gave what it described"),
                    Err(_) if partial.can_continue() => {
                        assert_eq!(partial.received(), into.len() as u64);
                    }
                    Err(_) => {
                        partial = Partial::new();
                        into.clear();
                    }
                }
            }
            panic!("it never ended");
        });
    }
}
