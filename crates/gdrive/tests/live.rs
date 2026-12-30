//! Live tests against Google with the project's **test account** only (the `testing` skill). Never
//! run them with an account that holds real files. What you do by hand for the account, once, is in
//! `docs/DEVELOPMENT.md`, "The test accounts of the live tests".
//!
//! They are `#[ignore]`d, so `cargo test` and public CI skip them, and they do nothing unless
//! `ASYA_DRIVE_LIVE=1`. With it, `ASYA_DRIVE_LIVE_ACCOUNT` must be `google`, or every test fails
//! saying so.
//!
//! Once, put the client id and the client secret of a client of the test account's own (type "Desktop
//! app"; ARCHITECTURE §5, "The user's own client id", has the steps) into the Secret Service, where
//! the tests look for them; the command asks for each without showing it:
//!
//! ```text
//! secret-tool store --label "Asya Drive live tests: google, client-id" application asya-drive-live-tests account google item client-id
//! secret-tool store --label "Asya Drive live tests: google, client-secret" application asya-drive-live-tests account google item client-secret
//! ```
//!
//! Then sign in (interactive: the test prints the address to open and waits up to 10 minutes). The
//! second one is for a browser on another computer, and asks for the address of its last page:
//!
//! ```text
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=google cargo test -p asya-drive-gdrive --test live -- --ignored --nocapture --exact signing_in::live_sign_in_browser
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=google cargo test -p asya-drive-gdrive --test live -- --ignored --nocapture --exact signing_in::live_sign_in_pasted
//! ```
//!
//! and, for every change, the rest:
//!
//! ```text
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=google cargo test -p asya-drive-gdrive --test live -- --ignored --nocapture --skip live_sign_in --test-threads=1
//! ```
//!
//! The sign-in stores the refresh token, the user's `sub` and the time of the sign-in beside those two
//! (`item={refresh-token|subject|signed-in}`). Nothing is written to files. The engine's live tests
//! (`crates/engine/tests/live.rs`) use the same sign-in.
//!
//! `live_reading`, `live_downloads` and the tests of `live/signing_in.rs` only read. The others write, in a new folder inside the folder
//! "Asya Drive live tests" of My Drive, and move what they made to the trash, also when they fail. They only write to a drive that
//! was marked by hand as a test drive: the rule is `crates/onedrive/tests/live/test_drive.rs`, one for all
//! live tests. Its lock also keeps two programs from using the account at once. All print counts and
//! yes or no, never a name or an id. What each answers of the open questions about
//! Google's behaviour is in ARCHITECTURE §5 ("Checked live").

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr,
    reason = "a panic is how a test fails, and the notes are for the person running them"
)]

#[path = "live/signing_in.rs"]
mod signing_in;
#[path = "live/stored.rs"]
mod stored;
#[path = "../../onedrive/tests/live/test_drive.rs"]
mod test_drive;

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use asya_drive_gdrive::{
    Checked, Cursor, Destination, DownloadError, Error, FeedAnswer, FeedCursor, FileContent,
    FileVersion, GoogleDrive, Item, ItemAnswer, ItemChange, ItemId, ItemKind, Known, MyDrive, Name,
    Overtaken, Partial, Placement, ReadFrom, SMALL_UPLOAD_MAX, SessionUrl, Timestamp, Upload,
    UploadEnd, UploadRecord, UploadSession, UploadStart, UploadTo, WriteRefusal, Written,
};
use test_drive::{Contents, Kind, Listed, is_own_folder};

const FOLDER: &str = "Asya Drive live tests";

/// What a call gave, or a failed test that shows the error's code alone: Google's words may hold a
/// name or an id.
trait Told {
    type Given;

    fn told(self) -> Self::Given;
}

impl<T> Told for Result<T, Error> {
    type Given = T;

    #[track_caller]
    fn told(self) -> T {
        self.unwrap_or_else(|error| panic!("{}", error.code()))
    }
}

impl<T> Told for Result<T, DownloadError> {
    type Given = T;

    #[track_caller]
    fn told(self) -> T {
        self.unwrap_or_else(|error| match error {
            DownloadError::Provider(error) => panic!("{}", error.code()),
            // A fixed sentence.
            other => panic!("{other}"),
        })
    }
}

/// Whether live tests are switched on, with a note when they are not.
fn is_live() -> bool {
    if std::env::var("ASYA_DRIVE_LIVE").as_deref() != Ok("1") {
        eprintln!("ASYA_DRIVE_LIVE is not 1: live test not run");
        return false;
    }
    assert_eq!(
        std::env::var("ASYA_DRIVE_LIVE_ACCOUNT").as_deref(),
        Ok("google"),
        "ASYA_DRIVE_LIVE=1 needs ASYA_DRIVE_LIVE_ACCOUNT=google here"
    );
    test_drive::alone("google").unwrap_or_else(|why| panic!("{why}"));
    true
}

/// The test account's drive; `None` unless live tests are switched on.
async fn live() -> Option<MyDrive> {
    if !is_live() {
        return None;
    }
    let account = GoogleDrive::new(Arc::new(stored::session())).told();
    let identity = account.identity().await.told();
    Some(account.my_drive(identity.root))
}

/// Reads to the end of a sequence, counting pages.
async fn follow(
    drive: &MyDrive,
    known: &mut BTreeMap<ItemId, ItemChange>,
    mut from: Option<Cursor>,
) -> (Cursor, usize) {
    let mut pages = 0;
    loop {
        let read = from.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor);
        let page = match drive.feed_page(read).await.told() {
            FeedAnswer::Page(page) => page,
            FeedAnswer::Resync(reason) => panic!("{reason:?}"),
        };
        pages += 1;
        for change in page.items {
            known.insert(change.id().clone(), change);
        }
        match page.cursor {
            FeedCursor::Next(next) => from = Some(next),
            FeedCursor::Final(done) => return (done, pages),
        }
    }
}

fn done(written: Written) -> Item {
    match written {
        Written::Done(item) | Written::AlreadyThere(item) => *item,
        Written::OtherContent(_) => panic!("Google holds other content than was sent"),
        Written::Refused(refusal) => panic!("refused: {}", kind(&refusal)),
    }
}

/// A refusal without the item in it, which has a name.
fn kind(refusal: &WriteRefusal) -> String {
    let text = format!("{refusal:?}");
    text.split(['(', ' ']).next().unwrap_or_default().to_owned()
}

async fn new_id(drive: &MyDrive) -> ItemId {
    drive.account().new_ids(1).await.told().remove(0)
}

fn to(parent: &ItemId, name: &str) -> Destination {
    Destination {
        parent: parent.clone(),
        name: Name::new(name),
    }
}

fn listed(item: &Item) -> Listed<ItemId> {
    Listed {
        id: item.id.clone(),
        // In several folders is in none for certain.
        parent: match &item.placement {
            Placement::In(folder) => Some(folder.clone()),
            _ => None,
        },
        name: item.name.as_str().to_owned(),
        kind: match (&item.placement, &item.kind) {
            (Placement::Root, _) => Kind::Top,
            (_, ItemKind::Folder) => Kind::Folder,
            (_, ItemKind::File { .. } | ItemKind::Native(_)) => Kind::File,
            _ => Kind::Other,
        },
        size: match item.kind {
            // A document has none by its nature, unlike a file Google says nothing of.
            ItemKind::Native(_) => Some(0),
            _ => item.size,
        },
        is_own: item.owned_by_me == Some(true),
    }
}

/// What My Drive has, for the rule of all live tests that write.
async fn contents(drive: &MyDrive) -> Contents<ItemId> {
    let mut known = BTreeMap::new();
    follow(drive, &mut known, None).await;
    // The listing may leave the root out.
    let ItemAnswer::Present(root) = drive.item(drive.root()).await.told() else {
        panic!("the root is not there");
    };
    known.insert(root.id.clone(), ItemChange::Present(root));
    let all = known.values().filter_map(|change| match change {
        ItemChange::Present(item) => Some(listed(item)),
        _ => None,
    });
    let all = all.collect();
    let at_top = children(drive, drive.root()).await;
    Contents {
        all,
        at_top: at_top.iter().map(listed).collect(),
    }
}

async fn children(drive: &MyDrive, folder: &ItemId) -> Vec<Item> {
    let mut found = Vec::new();
    let mut next: Option<Cursor> = None;
    loop {
        let page = drive.children_page(folder, next.as_ref()).await.told();
        found.extend(page.items);
        next = page.next;
        if next.is_none() {
            return found;
        }
    }
}

/// Runs `test` with a new, empty folder inside the tests' own, once the drive has proven to be a test drive.
/// **Every test that writes does it in here.** Its folder goes to the trash also when the test panics, and what
/// a program that was killed left goes before the next test.
async fn in_workplace(drive: &MyDrive, test: impl AsyncFnOnce(ItemId)) {
    // One at a time, also without `--test-threads=1`: what another test is using looks like a leftover.
    static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _alone = ALONE.lock().await;
    let proven = test_drive::prove(async || Ok(contents(drive).await)).await;
    let (top, marker) = proven.unwrap_or_else(|why| panic!("{why}"));
    let id = new_id(drive).await;
    let made = drive.create_folder(&id, &to(&top, FOLDER)).await.told();
    let home = match made {
        Written::Refused(WriteRefusal::NameTaken(item)) => {
            assert!(
                is_own_folder(&listed(&item), FOLDER, &top),
                "nothing was done: \"{FOLDER}\" is no folder of the account's own"
            );
            item.id
        }
        written => done(written).id,
    };
    for left in children(drive, &home).await {
        // Google's search may be behind: what counts is the folder as it is now.
        let ItemAnswer::Present(left) = drive.item(&left.id).await.told() else {
            continue;
        };
        // No folder that a person made is called by its id.
        if is_own_folder(&listed(&left), left.id.as_str(), &home) {
            clear(drive, &home, &left.id).await;
        }
    }
    let id = new_id(drive).await;
    // Its id as its name: no two runs meet.
    let run = drive
        .create_folder(&id, &to(&home, id.as_str()))
        .await
        .told();
    let run = done(run).id;

    let end = caught(test(run.clone())).await;
    let ItemAnswer::Present(marker) = drive.item(&marker).await.told() else {
        panic!("the marker is gone: the run's folder stays");
    };
    assert!(
        test_drive::is_marker(&listed(&marker), &top),
        "the marker is none any more: the run's folder stays"
    );
    clear(drive, &home, &run).await;
    if let Err(panic) = end {
        resume_unwind(panic);
    }
}

/// What `test` ended with, or its panic, whose words were printed already.
async fn caught(test: impl Future<Output = ()>) -> std::thread::Result<()> {
    let mut test = pin!(test);
    // It is not polled again after a panic.
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| test.as_mut().poll(cx))) {
            Ok(polled) => polled.map(Ok),
            Err(panic) => Poll::Ready(Err(panic)),
        },
    )
    .await
}

/// Moves a folder of these tests to the trash with all that is in it, the deepest first. What is not in
/// `parent` any more was moved by somebody and stays; the same for all that is inside.
async fn clear(drive: &MyDrive, parent: &ItemId, folder: &ItemId) {
    // Google's search may be behind.
    for _ in 0..10 {
        let ItemAnswer::Present(item) = drive.item(folder).await.told() else {
            return;
        };
        if !is_in(&item, parent) {
            return;
        }
        for inside in children(drive, folder).await {
            if matches!(inside.kind, ItemKind::Folder) {
                Box::pin(clear(drive, folder, &inside.id)).await;
            } else if let ItemAnswer::Present(now) = drive.item(&inside.id).await.told()
                && is_in(&now, folder)
            {
                trash(drive, &inside.id).await;
            }
        }
        match drive.trash(folder, &Known::of(&item), &[]).await.told() {
            Written::Refused(WriteRefusal::NotEmpty) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            written => {
                done(written);
                return;
            }
        }
    }
    panic!("the folder never became empty");
}

/// Whether an item, as Google has it now, is in this folder and no other.
fn is_in(item: &Item, folder: &ItemId) -> bool {
    matches!(&item.placement, Placement::In(parent) if parent == folder)
}

async fn trash(drive: &MyDrive, id: &ItemId) {
    // Google's search may still show what was trashed a moment ago.
    for _ in 0..10 {
        let ItemAnswer::Present(item) = drive.item(id).await.told() else {
            return;
        };
        match drive.trash(id, &Known::of(&item), &[]).await.told() {
            Written::Refused(WriteRefusal::NotEmpty) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            written => {
                done(written);
                return;
            }
        }
    }
    panic!("the folder never became empty");
}

fn new_file(id: &ItemId, parent: &ItemId, name: &str, content: &[u8]) -> Upload {
    Upload {
        to: UploadTo::New {
            id: id.clone(),
            to: to(parent, name),
        },
        content: FileContent::of(content),
        modified: Timestamp::parse("2026-01-02T03:04:05.678Z"),
        mime_type: None,
    }
}

async fn send(drive: &MyDrive, upload: &Upload, content: &[u8]) -> Written {
    let source = Arc::new(content.to_vec());
    match drive.start_upload(upload, &source).await.told() {
        UploadStart::Ended(written) => written,
        UploadStart::Session(mut session) => {
            match drive
                .continue_upload(&mut session, &source, &|_| {})
                .await
                .told()
            {
                UploadEnd::Written(written) => written,
                UploadEnd::StartAgain => panic!("the session ended"),
            }
        }
    }
}

async fn fetch(drive: &MyDrive, item: &Item) -> (Vec<u8>, Checked) {
    let version = FileVersion::of(item).unwrap();
    let (mut partial, mut into) = (Partial::new(), Vec::new());
    let never = std::future::pending();
    let done = drive
        .download(&item.id, &version, &mut partial, &mut into, |_| {}, never)
        .await
        .told();
    (into, done.checked)
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_reading() {
    let Some(drive) = live().await else { return };
    let quota = drive.account().quota().await.told();
    eprintln!("a storage limit: {}", quota.limit.is_some());

    let mut known = BTreeMap::new();
    let (end, pages) = follow(&drive, &mut known, None).await;
    let count = |which: fn(&ItemChange) -> bool| known.values().filter(|c| which(c)).count();
    eprintln!(
        "{pages} pages: {} present, {} in the trash, {} outside, {} removed",
        count(|c| matches!(c, ItemChange::Present(_))),
        count(|c| matches!(c, ItemChange::Trashed { .. })),
        count(|c| matches!(c, ItemChange::Outside(_))),
        count(|c| matches!(c, ItemChange::Removed(_))),
    );
    let folders: BTreeSet<_> = known
        .values()
        .filter_map(|change| match change {
            ItemChange::Present(item) => Some(item),
            _ => None,
        })
        .filter(|item| match &item.placement {
            Placement::Root => false,
            Placement::In(parent) => !known.contains_key(parent),
            Placement::InSeveral(parents) => parents.iter().all(|p| !known.contains_key(p)),
            Placement::Unknown => true,
        })
        .map(|item| &item.id)
        .collect();
    eprintln!("{} items are in no folder that was listed", folders.len());
    let ItemAnswer::Present(root) = drive.item(drive.root()).await.told() else {
        panic!("the root is not there");
    };
    assert_eq!(root.placement, Placement::Root);

    let mut later = BTreeMap::new();
    let (again, _) = follow(&drive, &mut later, Some(end)).await;
    eprintln!("{} changes since", later.len());
    // Made-up tokens: refused as ours are when they have ended.
    for cursor in ["changes:not-a-token", "list:1:1not-a-token"] {
        let cursor = Cursor::new(cursor).unwrap();
        let answer = drive.feed_page(ReadFrom::Cursor(&cursor)).await.told();
        assert!(matches!(answer, FeedAnswer::Resync(_)));
    }
    follow(&drive, &mut later, Some(again)).await;
    // An id nobody has.
    let nobody = new_id(&drive).await;
    assert_eq!(drive.item(&nobody).await.told(), ItemAnswer::Gone);
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_downloads() {
    let Some(drive) = live().await else { return };
    let mut known = BTreeMap::new();
    follow(&drive, &mut known, None).await;
    let mut fetched = 0;
    for change in known.values() {
        let ItemChange::Present(item) = change else {
            continue;
        };
        if FileVersion::of(item).is_none() || item.size.is_none_or(|size| size > 1024 * 1024) {
            continue;
        }
        let (content, checked) = fetch(&drive, item).await;
        assert_eq!(checked, Checked::Hash);
        assert_eq!(item.content(), Some(FileContent::of(&content)));
        fetched += 1;
        if fetched == 20 {
            break;
        }
    }
    eprintln!("{fetched} files fetched");
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_writing() {
    let Some(drive) = live().await else { return };
    let mut known = BTreeMap::new();
    let (start, _) = follow(&drive, &mut known, None).await;
    in_workplace(&drive, async |work| writes(&drive, start, work).await).await;
}

async fn writes(drive: &MyDrive, start: Cursor, work: ItemId) {
    // A folder made twice is one.
    let folder = new_id(drive).await;
    let place = to(&work, "a folder's \\ name");
    done(drive.create_folder(&folder, &place).await.told());
    let again = drive.create_folder(&folder, &place).await.told();
    assert!(matches!(again, Written::AlreadyThere(_)));
    let other = new_id(drive).await;
    let taken = drive.create_folder(&other, &place).await.told();
    eprintln!(
        "a name is found right after it was made: {}",
        matches!(taken, Written::Refused(WriteRefusal::NameTaken(_)))
    );
    if let Written::Done(item) = taken {
        trash(drive, &item.id).await;
    }

    // Files: empty, small, and new content for one.
    let empty = new_id(drive).await;
    let made = done(send(drive, &new_file(&empty, &folder, "empty.txt", b""), b"").await);
    assert_eq!(made.size, Some(0));
    let small = new_id(drive).await;
    let upload = new_file(&small, &folder, "small.txt", b"one\r\n");
    let made = done(send(drive, &upload, b"one\r\n").await);
    assert_eq!(made.modified, upload.modified);
    assert_eq!(fetch(drive, &made).await.0, b"one\r\n");
    let replaced = Upload {
        to: UploadTo::Replace {
            item: small.clone(),
            known: Known::of(&made),
        },
        content: FileContent::of(b"two"),
        modified: None,
        mime_type: None,
    };
    let now = done(send(drive, &replaced, b"two").await);
    assert_ne!(now.revision(), made.revision());
    let overtaken = drive
        .overtaken(&small, made.revision().unwrap(), now.revision().unwrap())
        .await
        .told();
    // Not `Nobody` when Google merges versions that follow each other quickly.
    eprintln!(
        "the version before is in the history: {}",
        overtaken == Overtaken::Nobody
    );
    let stale = Upload {
        content: FileContent::of(b"three"),
        ..replaced
    };
    let stale = send(drive, &stale, b"three").await;
    assert!(matches!(stale, Written::Refused(WriteRefusal::Changed(_))));

    // A rename and a move, and whether they touch the time.
    let moved = drive
        .relocate(&small, &Known::of(&now), &to(&work, "moved.txt"))
        .await
        .told();
    let moved = done(moved);
    eprintln!("a move keeps the time: {}", moved.modified == now.modified);
    assert_eq!(moved.revision(), now.revision());
    let time = Timestamp::parse("2025-12-31T23:59:59.001Z").unwrap();
    let set = drive
        .set_modified(&small, &Known::of(&moved), time)
        .await
        .told();
    assert_eq!(done(set).modified, Some(time));

    // The trash and back, and what the change log says of all this.
    let full = drive.create_folder(&folder, &place).await.told();
    let full = drive
        .trash(&folder, &Known::of(&done(full)), &[])
        .await
        .told();
    assert!(matches!(full, Written::Refused(WriteRefusal::NotEmpty)));
    trash(drive, &empty).await;
    assert!(matches!(
        drive.item(&empty).await.told(),
        ItemAnswer::Trashed(_)
    ));
    done(drive.restore(&empty).await.told());
    trash(drive, &empty).await;
    trash(drive, &small).await;
    trash(drive, &folder).await;
    trash(drive, &work).await;
    // The log may be a moment behind.
    tokio::time::sleep(Duration::from_secs(10)).await;
    let mut later = BTreeMap::new();
    follow(drive, &mut later, Some(start)).await;
    for id in [&empty, &small, &folder, &work] {
        assert!(matches!(later.get(id), Some(ItemChange::Trashed { .. })));
    }
}

/// A change of `item` in the log after `from`, asked for until it is there; how many seconds it took.
async fn change_of(drive: &MyDrive, item: &ItemId, from: &Cursor) -> (ItemChange, usize) {
    for second in 0..120 {
        let mut later = BTreeMap::new();
        follow(drive, &mut later, Some(from.clone())).await;
        if let Some(change @ ItemChange::Trashed { .. }) = later.remove(item) {
            return (change, second);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the change log never says that the item is in the trash");
}

/// A folder emptied by what the search says takes nothing along unnoticed: a file made right before
/// the folder goes to the trash is noticed there, or by the change log.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_a_folder_takes_nothing_along_unnoticed() {
    let Some(drive) = live().await else { return };
    let mut known = BTreeMap::new();
    let (start, _) = follow(&drive, &mut known, None).await;
    in_workplace(&drive, async |work| {
        takes_nothing_along(&drive, &start, work).await;
    })
    .await;
}

async fn takes_nothing_along(drive: &MyDrive, start: &Cursor, work: ItemId) {
    let mut behind = 0;
    for round in 0..5 {
        let (folder, late) = (new_id(drive).await, new_id(drive).await);
        let name = format!("folder {round}");
        let made = drive.create_folder(&folder, &to(&work, &name)).await;
        let made = done(made.told());
        done(
            send(
                drive,
                &new_file(&late, &folder, "late.txt", b"late"),
                b"late",
            )
            .await,
        );
        match drive.trash(&folder, &Known::of(&made), &[]).await.told() {
            Written::Refused(WriteRefusal::NotEmpty) => {}
            Written::Done(_) => {
                behind += 1;
                let (change, seconds) = change_of(drive, &late, start).await;
                eprintln!("both searches were behind; in the log after {seconds} s");
                assert!(!matches!(
                    change,
                    ItemChange::Trashed {
                        by_itself: Some(true),
                        ..
                    }
                ));
                done(drive.restore(&folder).await.told());
            }
            other => {
                done(other);
                panic!("the folder was in the trash already");
            }
        }
        for id in [&folder, &late] {
            assert!(matches!(
                drive.item(id).await.told(),
                ItemAnswer::Present(_)
            ));
        }
        trash(drive, &late).await;
        trash(drive, &folder).await;
    }
    eprintln!("both searches were behind in {behind} of 5 rounds");
    trash(drive, &work).await;
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_upload_after_a_restart() {
    let Some(drive) = live().await else { return };
    in_workplace(&drive, async |work| {
        goes_on_after_a_restart(&drive, work).await;
    })
    .await;
}

async fn goes_on_after_a_restart(drive: &MyDrive, work: ItemId) {
    let length = usize::try_from(SMALL_UPLOAD_MAX).unwrap() * 10;
    let content: Vec<u8> = (0..length)
        .map(|n| u8::try_from(n % 251).unwrap())
        .collect();
    let id = new_id(drive).await;
    let upload = new_file(&id, &work, "large.bin", &content);
    let source = Arc::new(content.clone());
    let UploadStart::Session(mut session) = drive.start_upload(&upload, &source).await.told()
    else {
        panic!("no session");
    };
    // The program ends when the second part is about to go.
    let stored: Mutex<Vec<UploadRecord>> = Mutex::new(Vec::new());
    let (stop, mut stopped) = tokio::sync::mpsc::channel(1);
    let progress = |record: &UploadRecord| {
        let mut stored = stored.lock().unwrap();
        stored.push(record.clone());
        if stored.len() == 2 {
            let _ = stop.try_send(());
        }
    };
    tokio::select! {
        biased;
        _ = stopped.recv() => {}
        _ = drive.continue_upload(&mut session, &source, &progress) => {}
    }
    let address = session.url().expose_secret().to_owned();
    let record = stored.lock().unwrap().last().cloned().unwrap();
    let mut session = UploadSession::stored(SessionUrl::new(address).unwrap(), record);
    let end = drive
        .continue_upload(&mut session, &source, &|_| {})
        .await
        .told();
    let UploadEnd::Written(written) = end else {
        panic!("the session ended");
    };
    let item = done(written);
    assert_eq!(fetch(drive, &item).await.0, content);
    // The finished session, asked again. `Done` means that it still describes its file.
    let end = drive
        .continue_upload(&mut session, &source, &|_| {})
        .await
        .told();
    eprintln!(
        "a finished session describes its file: {}",
        matches!(end, UploadEnd::Written(Written::Done(_)))
    );
    assert!(matches!(
        end,
        UploadEnd::Written(Written::Done(_) | Written::AlreadyThere(_))
    ));
    trash(drive, &id).await;
    trash(drive, &work).await;
}

/// This needs no account and runs with every `cargo test`.
#[tokio::test]
async fn a_test_that_panics_comes_back_so_that_its_folder_can_go() {
    let panics = async {
        tokio::task::yield_now().await;
        // Nobody gives a test so many arguments.
        std::env::args().nth(1_000_000).unwrap();
    };
    assert!(caught(panics).await.is_err());
    assert!(caught(tokio::task::yield_now()).await.is_ok());
}
