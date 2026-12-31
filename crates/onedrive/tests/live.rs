//! Live tests against Microsoft with the project's **test accounts** only (the `testing` skill).
//! Never run them with an account that holds real files. What you do by hand for each test account, once,
//! is in `docs/DEVELOPMENT.md`, "The test accounts of the live tests".
//!
//! They are `#[ignore]`d, so `cargo test` and public CI skip them, and they do nothing unless
//! `ASYA_DRIVE_LIVE=1`. With it, `ASYA_DRIVE_LIVE_ACCOUNT` must name the test account, or every test
//! fails saying so. Once per account, sign in through the browser (interactive: the test prints
//! the address to open and waits up to 10 minutes for the sign-in):
//!
//! ```text
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --exact live_browser_sign_in
//! ```
//!
//! then, for every change, the rest (one at a time: they share the stored refresh token, which
//! each refresh rotates):
//!
//! ```text
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --skip live_browser_sign_in --test-threads=1
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=work     cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --skip live_browser_sign_in --test-threads=1
//! ```
//!
//! - `ASYA_DRIVE_LIVE_ACCOUNT`: `personal` or `work` (work or school), the test account to use.
//! - `ASYA_DRIVE_LIVE_CLIENT_ID`: optional, a client id other than the built-in one.
//! - `ASYA_DRIVE_LIVE_LIBRARY`: optional, for `sites::…` with the work account: the address of a document
//!   library made for tests, copied from the browser. The permission to look for sites comes from
//!   `sites::live_browser_sign_in_for_sites`, and `SharePoint`'s for uploads from
//!   `sites::live_browser_sign_in_for_uploads`; both also need a person and are skipped with the other one.
//! - `ASYA_DRIVE_LIVE_DELETED_ITEM`: optional, the id of an item deleted by hand; it has to be gone.
//!
//! The refresh token and the account's identity live in the Secret Service only, under the
//! attributes `application=asya-drive-live-tests`, `account={personal|work}` and
//! `item={refresh-token|identity}`, read and written with `secret-tool` (libsecret).
//! `live_browser_sign_in` stores both; the other tests use them and store every rotated token.
//! Nothing is written to files. The tests of `live/writing.rs` (`writing::…`) write, in one folder
//! of their own, and only to a drive that was marked by hand as a test drive (`live/test_drive.rs`); no
//! other test changes anything in the account: they read the
//! profile, the drive, its items (the whole delta and the root's children), its small files' content
//! and the quota. They
//! print counts and ids only, never a file name, and of an error its code and HTTP status, never
//! Microsoft's own words (`live/told.rs`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    reason = "test helpers: a panic is how a test fails, and the notes are for the person running them"
)]

mod common;
#[path = "live/sign_in.rs"]
mod sign_in;
#[path = "live/sites.rs"]
mod sites;
#[path = "live/test_drive.rs"]
mod test_drive;
#[path = "live/told.rs"]
mod told;
#[path = "live/writing.rs"]
mod writing;

use std::collections::BTreeMap;

use asya_drive_onedrive::{
    AccountIdentity, BrowserSignInOptions, Checked, ChildrenFrom, DeltaAnswer, DeltaFrom,
    DeltaPageLink, DownloadError, DriveId, DriveItem, Error, FileHash, FileVersion, GoneProof,
    Graph, GraphLink, ItemAnswer, ItemChange, ItemId, ItemKind, Partial, QuickXorHasher,
    RefreshToken, RemoteFile, Session, VERIFICATION_ADDRESSES,
};
use sign_in::{
    account_attribute, client, live_account, store_refresh_token, store_secret, stored_identity,
    stored_session,
};
use told::told;

/// What a live test fails with: a sentence for the person running it.
type Live = Result<(), String>;

/// Not with the error's own words, which have the e-mail address in them.
fn is_same(stored: &AccountIdentity, now: &AccountIdentity) -> Live {
    stored
        .ensure_same_account(now)
        .map_err(|error| told(&error))
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, a test account and a person at the browser"]
async fn live_browser_sign_in() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let oauth = client();
    let attempt = oauth
        .start_browser_sign_in(&BrowserSignInOptions::default())
        .await
        .map_err(|error| told(&error))?;
    assert_eq!(attempt.sign_in_url().host(), "login.microsoftonline.com");
    eprintln!(
        "Open this address and sign in with the {} test account:\n{}",
        account_attribute(kind),
        attempt.sign_in_url().as_str()
    );
    let tokens = attempt.finish().await.map_err(|error| told(&error))?;
    assert_eq!(tokens.client_id(), oauth.client_id());
    store_refresh_token(kind, tokens.refresh_token());
    let session = Session::new(tokens, move |token| store_refresh_token(kind, token));
    let graph = Graph::new(session);
    let identity = graph
        .account_identity()
        .await
        .map_err(|error| told(&error))?;
    assert_eq!(identity.kind(), kind);
    store_secret(
        kind,
        "identity",
        serde_json::to_string(&identity).unwrap().as_bytes(),
    );
    let quota = graph.quota().await.map_err(|error| told(&error))?;
    eprintln!(
        "signed in: kind {:?}, drive type {:?}, quota state {:?}",
        identity.kind(),
        identity.drive_type(),
        quota.state
    );
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and a stored test account sign-in"]
async fn live_refresh_rotates_and_the_identity_stays_the_same() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, stored, rotated) = stored_session(kind)?;
    let graph = Graph::new(session.clone());
    let first = graph
        .account_identity()
        .await
        .map_err(|error| told(&error))?;
    assert_eq!(first.kind(), kind);
    // What the daemon does on every start, before any sync.
    is_same(&stored, &first)?;
    session.refresh_now().await.map_err(|error| told(&error))?;
    let second = graph
        .account_identity()
        .await
        .map_err(|error| told(&error))?;
    assert!(first.same_account(&second));
    assert!(first.ensure_same_account(&second).is_ok());
    // Microsoft rotates refresh tokens on every refresh; each one was stored.
    assert!(rotated.try_iter().count() >= 1);
    // The stored identity survives a round trip through its stored form.
    let round_trip: AccountIdentity =
        serde_json::from_str(&serde_json::to_string(&first).unwrap()).unwrap();
    assert!(round_trip.same_account(&second));
    Ok(())
}

/// The caller loses patience at once; the refresh goes on, and the token it brings is stored and
/// good.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and a stored test account sign-in"]
async fn live_a_refresh_given_up_by_its_caller_is_finished() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, stored, rotated) = stored_session(kind)?;
    let given_up =
        tokio::time::timeout(std::time::Duration::from_millis(1), session.refresh_now()).await;
    assert!(given_up.is_err());
    // Waits for the refresh.
    assert!(!session.is_stopped().await);
    assert_eq!(rotated.try_iter().count(), 1);
    let identity = Graph::new(session)
        .account_identity()
        .await
        .map_err(|error| told(&error))?;
    is_same(&stored, &identity)?;
    assert_eq!(rotated.try_iter().count(), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and a stored test account sign-in"]
async fn live_quota_has_microsofts_shape() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, _, _) = stored_session(kind)?;
    let quota = Graph::new(session)
        .quota()
        .await
        .map_err(|error| told(&error))?;
    assert!(quota.used.is_some(), "{quota:?}");
    if let (Some(total), Some(remaining)) = (quota.total, quota.remaining) {
        assert!(remaining <= total, "{quota:?}");
    }
    assert!(
        quota.state.is_none() || quota.state_kind().is_some(),
        "{quota:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1"]
async fn live_a_made_up_refresh_token_is_sign_in_again() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let identity = stored_identity(kind)?;
    let oauth = client();
    let client_id = *oauth.client_id();
    let session = Session::from_refresh_token(
        oauth,
        &client_id,
        RefreshToken::new("not-a-refresh-token".to_owned()),
        &identity,
        |_| panic!("nothing to rotate"),
    )
    .unwrap();
    let result = session.refresh_now().await;
    assert!(
        matches!(result, Err(Error::SignInAgain { .. })),
        "{}",
        told(&result)
    );
    // Remembered: asking again does not reach Microsoft, and says the same.
    assert!(matches!(
        session.refresh_now().await,
        Err(Error::SignInAgain { .. })
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1"]
async fn live_device_code_points_at_microsoft() -> Live {
    if live_account()?.is_none() {
        return Ok(());
    }
    let attempt = client()
        .start_device_sign_in()
        .await
        .map_err(|error| told(&error))?;
    let address = url::Url::parse(attempt.verification_uri()).unwrap();
    // Exactly one of the known addresses (the client refuses anything else; this checks that
    // Microsoft's real answer is on the list).
    assert!(
        VERIFICATION_ADDRESSES.iter().any(|&(host, path)| {
            address.host_str() == Some(host)
                && address.path() == path
                && address.query().is_none()
                && address.fragment().is_none()
        }),
        "{address}"
    );
    assert_ne!(attempt.user_code(), "");
    attempt.cancel_handle().cancel();
    assert!(matches!(attempt.finish().await, Err(Error::Aborted)));
    Ok(())
}

/// The drive's whole delta from the start: each id's last state, the final delta link and how
/// many pages it took. A resync during it starts over, once.
async fn enumerate(
    graph: &Graph,
    drive: &DriveId,
    added_folders: bool,
) -> Result<(BTreeMap<ItemId, ItemChange>, GraphLink, usize), String> {
    let mut items = BTreeMap::new();
    let mut link: Option<GraphLink> = None;
    let mut restarted = false;
    for pages in 1..=100_000 {
        let from = link.as_ref().map_or(DeltaFrom::Start, DeltaFrom::Link);
        let answer = if added_folders {
            graph.delta_page_with_added_folders(drive, from).await
        } else {
            graph.delta_page(drive, from).await
        };
        match answer.map_err(|error| format!("delta page {pages}: {}", told(&error)))? {
            DeltaAnswer::Page(page) => {
                for item in page.items {
                    items.insert(item.id().clone(), item);
                }
                match page.link {
                    DeltaPageLink::Next(next) => link = Some(next),
                    DeltaPageLink::Final(delta) => return Ok((items, delta, pages)),
                }
            }
            DeltaAnswer::Resync(kind) if !restarted => {
                eprintln!("a resync ({kind:?}) during a full enumeration; starting over once");
                restarted = true;
                items.clear();
                link = None;
            }
            DeltaAnswer::Resync(kind) => return Err(format!("a second resync: {kind:?}")),
            DeltaAnswer::LinkRefused(refusal) => {
                return Err(format!(
                    "page {pages}'s link was refused: {}",
                    told(&refusal)
                ));
            }
        }
    }
    Err("the delta never ended after 100000 pages".to_owned())
}

/// The id of the only root of a full enumeration.
fn only_root(items: &BTreeMap<ItemId, ItemChange>) -> Result<ItemId, String> {
    let roots: Vec<&ItemId> = items
        .values()
        .filter_map(|item| match item {
            ItemChange::Present(item) if item.kind == ItemKind::Root => Some(&item.id),
            _ => None,
        })
        .collect();
    match roots.as_slice() {
        [root] => Ok((*root).clone()),
        other => Err(format!("a full enumeration listed {} roots", other.len())),
    }
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and a stored test account sign-in"]
async fn live_delta_enumerates_the_whole_drive() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, identity, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let drive = DriveId::new(identity.drive_id()).map_err(|error| error.to_string())?;
    let (items, delta, pages) = enumerate(&graph, &drive, false).await?;
    let root = only_root(&items)?;

    let (mut folders, mut files, mut deleted, mut packages, mut shortcuts, mut unknown) =
        (0, 0, 0, 0, 0, 0);
    let (mut hashed, mut unhashed) = (0, 0);
    for item in items.values() {
        let item = match item {
            ItemChange::Present(item) => item,
            ItemChange::Deleted(_) => {
                deleted += 1;
                continue;
            }
            // Graph documents a name and a parent for every item; one without is a finding.
            ItemChange::Unusable(item) => {
                return Err(format!("item {} is unusable: {:?}", item.id, item.reason));
            }
        };
        match &item.kind {
            ItemKind::Root => continue,
            ItemKind::Folder { .. } => folders += 1,
            ItemKind::File { hash, .. } => {
                files += 1;
                match hash {
                    FileHash::Known(_) => hashed += 1,
                    FileHash::Missing => unhashed += 1,
                    // Graph's hash text is documented; one we cannot read is a finding.
                    _ => return Err(format!("a malformed quickXorHash on item {}", item.id)),
                }
            }
            ItemKind::Package { .. } => packages += 1,
            ItemKind::Shortcut(_) => shortcuts += 1,
            _ => unknown += 1,
        }
        // Delta lists the whole hierarchy: every parent is in it, and is something that holds
        // items.
        let parent = item
            .parent
            .as_ref()
            .ok_or("a non-root item without a parent")?;
        match items.get(&parent.id) {
            Some(ItemChange::Present(holder))
                if matches!(
                    holder.kind,
                    ItemKind::Root | ItemKind::Folder { .. } | ItemKind::Package { .. }
                ) => {}
            other => {
                return Err(format!(
                    "item {}'s parent {} is not a folder in the enumeration: {}",
                    item.id,
                    parent.id,
                    told(&other)
                ));
            }
        }
        if parent.path.is_some() {
            return Err(
                "delta carried a parent path, which Graph documents it never does".to_owned(),
            );
        }
    }
    eprintln!(
        "{pages} pages; root {root}; {folders} folders, {files} files ({hashed} with a quickXorHash, \
         {unhashed} without), {packages} packages, {shortcuts} shortcuts, {unknown} of no known \
         kind, {deleted} deleted"
    );
    if unknown != 0 {
        return Err(format!("{unknown} items had none of the facets"));
    }

    // The delta link asks for the changes since: the account is not touched, so a short
    // sequence (often empty) that ends with a new delta link.
    let mut link = delta;
    for page in 1..=1000 {
        match graph
            .delta_page(&drive, DeltaFrom::Link(&link))
            .await
            .map_err(|error| format!("changes page {page}: {}", told(&error)))?
        {
            DeltaAnswer::Page(changes) => match changes.link {
                DeltaPageLink::Next(next) => link = next,
                DeltaPageLink::Final(_) => {
                    eprintln!("the changes since took {page} pages");
                    return Ok(());
                }
            },
            DeltaAnswer::Resync(kind) => {
                return Err(format!("a fresh delta link asked for a resync: {kind:?}"));
            }
            DeltaAnswer::LinkRefused(refusal) => {
                return Err(format!(
                    "a fresh delta link was refused: {}",
                    told(&refusal)
                ));
            }
        }
    }
    Err("the changes never ended".to_owned())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and a stored test account sign-in"]
async fn live_root_children_agree_with_delta() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, identity, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let drive = DriveId::new(identity.drive_id()).map_err(|error| error.to_string())?;
    let (items, _, _) = enumerate(&graph, &drive, false).await?;
    let root = only_root(&items)?;

    let mut children = Vec::new();
    let mut not_in_delta = 0;
    let mut next: Option<GraphLink> = None;
    for page in 1..=10_000 {
        let from = next.as_ref().map_or(ChildrenFrom::Root, ChildrenFrom::Link);
        let listed = graph
            .children_page(&drive, from)
            .await
            .map_err(|error| format!("children page {page}: {}", told(&error)))?;
        if let Some(item) = listed.unusable.first() {
            return Err(format!("child {} is unusable: {:?}", item.id, item.reason));
        }
        children.extend(listed.items);
        next = listed.next;
        if next.is_none() {
            break;
        }
    }
    // The same ids, byte for byte, as delta's: items are matched by id across both.
    for child in &children {
        let parent = child.parent.as_ref().ok_or("a child without a parent")?;
        if parent.id != root {
            return Err(format!(
                "child {} names parent {}, not the root {root}",
                child.id, parent.id
            ));
        }
        match items.get(&child.id) {
            Some(ItemChange::Present(item))
                if item.name == child.name && item.kind == child.kind => {}
            // The Personal Vault is reported to appear in a children listing with none of the
            // facets, and not in delta (ARCHITECTURE §5, "Personal Vault"). Counted, so a run
            // says what the account showed; an item of any known kind must be in delta.
            None if child.kind == ItemKind::Unknown => not_in_delta += 1,
            other => {
                return Err(format!(
                    "child {} is not the same in delta: {:?}",
                    child.id,
                    other.map(ItemChange::id)
                ));
            }
        }
    }
    let in_delta = items
        .values()
        .filter(|item| {
            matches!(item, ItemChange::Present(item)
                if item.parent.as_ref().is_some_and(|parent| parent.id == root))
        })
        .count();
    if in_delta + not_in_delta != children.len() {
        return Err(format!(
            "the root has {} children listed, {not_in_delta} of them not in delta, and {in_delta} \
             in delta",
            children.len()
        ));
    }
    eprintln!(
        "the root's {} children agree with delta, but for {not_in_delta} of no known kind that \
         delta does not list",
        children.len()
    );
    Ok(())
}

/// Whether delta lists the shared folders the user added to their OneDrive, with and without
/// `Prefer: Include-Feature=AddToOneDrive` (ARCHITECTURE §5, "Headers"). The test account has one
/// such folder, added by hand; what each way lists is printed, and the decision not to send the
/// header holds only while it changes nothing.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, a stored test account sign-in and an added shared folder"]
async fn live_added_shared_folders_with_and_without_the_header() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, identity, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let drive = DriveId::new(identity.drive_id()).map_err(|error| error.to_string())?;
    let mut listed = Vec::new();
    for added_folders in [false, true] {
        let (items, _, _) = enumerate(&graph, &drive, added_folders).await?;
        let shortcuts = items
            .values()
            .filter(|item| {
                matches!(item, ItemChange::Present(item) if matches!(item.kind, ItemKind::Shortcut(_)))
            })
            .count();
        eprintln!(
            "with the header: {added_folders}; {} items, {shortcuts} shortcuts",
            items.len()
        );
        listed.push((shortcuts, items.into_keys().collect::<Vec<_>>()));
    }
    if listed[0].0 == 0 && listed[1].0 == 0 {
        return Err(
            "no shared folder either way: add one to the test account, or delta leaves it out \
             whatever is asked"
                .to_owned(),
        );
    }
    if listed[0] != listed[1] {
        return Err(
            "the header changes what delta lists: decide again whether to send it".to_owned(),
        );
    }
    Ok(())
}

/// The largest file the live tests fetch, and the most they fetch in all.
const LIVE_FILE_CAP: u64 = 64 * 1024 * 1024;
const LIVE_TOTAL_CAP: u64 = 256 * 1024 * 1024;

/// The test account's files small enough to fetch, as delta lists them.
async fn small_files(graph: &Graph, drive: &DriveId) -> Result<Vec<DriveItem>, String> {
    let (items, _, _) = enumerate(graph, drive, false).await?;
    let mut total = 0;
    Ok(items
        .into_values()
        .filter_map(|item| match item {
            ItemChange::Present(item) if matches!(item.kind, ItemKind::File { .. }) => Some(item),
            _ => None,
        })
        .filter(|item| {
            let size = item.size.unwrap_or(u64::MAX);
            let fits = size <= LIVE_FILE_CAP && total + size <= LIVE_TOTAL_CAP;
            if fits {
                total += size;
            }
            fits
        })
        .collect())
}

/// Every small file of the account is fetched, whole and in two halves: Graph's hash is ours, the
/// address Graph redirects to keeps to our rule, and a restart goes on where it stopped. A file
/// whose content is not what Graph describes (Office files, Live Photos: ARCHITECTURE §5,
/// "Downloads") is printed by id; were every file so, our hash would be wrong.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, a stored test account sign-in and files in the account"]
async fn live_downloads_match_graphs_hash_and_resume() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, identity, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let drive = DriveId::new(identity.drive_id()).map_err(|error| error.to_string())?;
    let files = small_files(&graph, &drive).await?;
    if files.is_empty() {
        return Err("the test account has no file to fetch: put a few in it".to_owned());
    }
    let (mut matched, mut unhashed, mut differing) = (0, 0, 0);
    for item in &files {
        let version = FileVersion::of(item).ok_or("not a file")?;
        let file = RemoteFile {
            drive: &drive,
            item: &item.id,
            version: &version,
            held: None,
        };
        let mut whole = Vec::new();
        let done = graph
            .download(
                file,
                &mut Partial::new(),
                &mut whole,
                |_| {},
                std::future::pending(),
            )
            .await;
        match done {
            Ok(done) if done.checked == Checked::Hash => matched += 1,
            Ok(done) if matches!(done.checked, Checked::AsServed { .. }) => {
                eprintln!(
                    "item {}: served as {} bytes, described as {:?}",
                    item.id, done.size, version.size
                );
                differing += 1;
                continue;
            }
            Ok(_) => unhashed += 1,
            Err(DownloadError::ContentDiffers { size, .. }) => {
                eprintln!("item {}: the content differs (size {size:?})", item.id);
                differing += 1;
                continue;
            }
            Err(error) => return Err(format!("item {}: {}", item.id, told(&error))),
        }
        // As after a restart: the first half read back, the rest fetched with a range.
        let mut again = whole[..whole.len() / 2].to_vec();
        let mut hasher = QuickXorHasher::new();
        hasher.update(&again);
        graph
            .download(
                file,
                &mut Partial::from_written(hasher),
                &mut again,
                |_| {},
                std::future::pending(),
            )
            .await
            .map_err(|error| format!("item {}, resumed: {}", item.id, told(&error)))?;
        if again != whole {
            return Err(format!("item {}: resumed to other bytes", item.id));
        }
    }
    eprintln!(
        "{matched} files match Graph's hash, {unhashed} have none, {differing} differ from what \
         Graph describes"
    );
    if matched == 0 {
        return Err("no file matched Graph's hash".to_owned());
    }
    Ok(())
}

/// One item by id: a listed one is there and the same; a made-up one, near a real id, is gone; and
/// in a made-up drive nothing is. Graph's codes for a missing item are documented, their use
/// here is not: this settles them. (An id in use before, of an item deleted by hand, can be given
/// in `ASYA_DRIVE_LIVE_DELETED_ITEM`; it has to be gone too.)
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, a stored test account sign-in and files in the account"]
async fn live_one_item_is_there_or_gone() -> Live {
    let Some(kind) = live_account()? else {
        return Ok(());
    };
    let (session, identity, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let drive = DriveId::new(identity.drive_id()).map_err(|error| error.to_string())?;
    let files = small_files(&graph, &drive).await?;
    let listed = files.first().ok_or("the test account has no file")?;
    match graph.item(&drive, &listed.id).await {
        Ok(ItemAnswer::Present(item)) => {
            let (ours, theirs) = (FileVersion::of(listed), FileVersion::of(&item));
            let (Some(ours), Some(theirs)) = (ours, theirs) else {
                return Err("a file by delta is not one by id".to_owned());
            };
            if item.id != listed.id || !ours.same_content(&theirs) {
                return Err(format!("item {} differs from delta's", listed.id));
            }
            eprintln!(
                "by id and by delta: the same eTag: {}, a cTag in delta: {}, the same cTag: {}",
                ours.etag == theirs.etag,
                ours.ctag.is_some(),
                ours.ctag == theirs.ctag
            );
        }
        other => return Err(format!("a listed item: {}", told(&other))),
    }

    // The last character changed: a well-formed id that no item has.
    let text = listed.id.as_str();
    let last = if text.ends_with('7') { '6' } else { '7' };
    let near = format!("{}{last}", &text[..text.len() - 1]);
    let mut missing = vec![];
    if !files.iter().any(|file| file.id.as_str() == near) {
        missing.push(near);
    }
    missing.extend(std::env::var("ASYA_DRIVE_LIVE_DELETED_ITEM"));
    for id in missing {
        let id = ItemId::new(&id).map_err(|error| error.to_string())?;
        match graph.item(&drive, &id).await {
            Ok(ItemAnswer::Gone(GoneProof::NotFound)) => {}
            other => return Err(format!("missing item {id}: {}", told(&other))),
        }
    }

    let text = identity.drive_id();
    let last = if text.ends_with('7') { '6' } else { '7' };
    let other_drive = DriveId::new(&format!("{}{last}", &text[..text.len() - 1]))
        .map_err(|error| error.to_string())?;
    match graph.item(&other_drive, &listed.id).await {
        Err(error) => {
            eprintln!("in a drive that is not there: {}", told(&error));
            Ok(())
        }
        Ok(answer) => Err(format!("in a drive that is not there: {}", told(&answer))),
    }
}
