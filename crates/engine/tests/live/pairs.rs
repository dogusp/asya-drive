//! Conflicts whose two versions are both here, and the user's word for one of them (ARCHITECTURE §6,
//! "Conflicts").

use std::{
    path::Path,
    time::{Duration, Instant},
};

use asya_drive_engine::{Conflict, Done, KeepAnswer, Limits};
use asya_drive_state::{ConflictNote, ItemId, Keep, RemoteItem};

use crate::{
    bench::{Bench, Tree},
    cloud::{Cloud, Live, Restored, ensure},
    machine::{FEED, LIMIT, Machine, exactly, in_step, tree},
    scenarios::{
        both_kept, comes_back, has, has_as_many, id, is_in_the_trash, is_seen_in_the_bin, is_still,
        synced,
    },
};

/// The version from here.
pub(crate) const HERE: &[u8] = b"changed on the laptop";
/// The drive's.
pub(crate) const THERE: &[u8] = b"changed on the drive";
/// What somebody makes of the drive's later. Of the same size, and the tests' hand gives every version the
/// same time: neither of the two tells the versions apart.
const LATER: &[u8] = b"CHANGED on the drive";
const LATEST: &[u8] = b"changed on the DRIVE";

/// "plan.txt" with both versions, here and there.
pub(crate) struct Pair<'b, C: Cloud> {
    pub(crate) laptop: Machine<'b, C>,
    /// The item both are versions of.
    pub(crate) plan: ItemId,
    /// What the drive has of the version from here.
    pub(crate) copy: ItemId,
    /// What its user was shown.
    pub(crate) shown: Conflict,
}

/// Edits "plan.txt" on both sides, and waits until its user can choose.
pub(crate) async fn conflicting<C: Cloud>(bench: &Bench<C>) -> Live<Pair<'_, C>> {
    let mut laptop = synced(bench, &[("plan.txt", b"first"), ("keep.txt", b"keep")]).await?;
    let plan = id(bench, "plan.txt").await?;
    laptop.stop().await?;
    laptop.write("plan.txt", HERE)?;
    bench.cloud().replace(&plan, THERE).await?;
    // One deletion is more than these allow without a question: a version the user let go is none.
    laptop.limits = Limits::new(1, 1).ok_or("no safety limits")?;
    laptop.start().await?;
    in_step(&mut [&mut laptop], |found| {
        both_are_there::<C>(found, THERE)
    })
    .await?;
    is_still(bench, "plan.txt", &plan).await?;

    let shown = settled(&mut laptop).await?;
    let sizes = (shown.remote.size, shown.local.size);
    let is_right = shown.remote.path == bench.path().join("plan.txt")
        && sizes == (THERE.len() as u64, HERE.len() as u64)
        && shown.uploaded
        && !shown.reviewed
        && (shown.under_way, shown.note) == (None, None);
    ensure(is_right, || {
        format!("the conflict is shown wrongly: {shown:#?}")
    })?;
    let copy = (shown.local.path.strip_prefix(bench.path()).ok())
        .and_then(Path::to_str)
        .ok_or("the version from here is not in the run's folder")?;
    let copy = id(bench, copy).await?;
    Ok(Pair {
        laptop,
        plan,
        copy,
        shown,
    })
}

/// Whether "plan.txt" is what the drive has now, and the version from here is beside it.
fn both_are_there<C: Cloud>(found: &Tree, there: &[u8]) -> Live {
    has::<C>(found, "keep.txt", b"keep")?;
    has::<C>(found, "plan.txt", there)?;
    both_kept::<C>(found, "plan.txt", there, HERE)?;
    has_as_many(found, 3)
}

/// The one conflict there is.
fn only<C: Cloud>(laptop: &Machine<'_, C>) -> Live<Conflict> {
    let pairs = laptop.pairs()?;
    let one = <[Conflict; 1]>::try_from(pairs);
    one.map(|[pair]| pair)
        .map_err(|pairs| format!("there is not one conflict: {pairs:#?}"))
}

/// How long nothing of two versions may change until they count as settled: a drive may add a hash, or work on a
/// file it just got.
const QUIET: Duration = Duration::from_secs(30);

/// The same once it stays as it is. If the drive went on changing what stands for a version, no word of the user
/// would ever be taken.
pub(crate) async fn settled<C: Cloud>(laptop: &mut Machine<'_, C>) -> Live<Conflict> {
    let began = Instant::now();
    let mut shown = only(laptop)?;
    let mut listed = laptop.listed(&shown)?;
    let mut since = Instant::now();
    while since.elapsed() < QUIET {
        tokio::time::sleep(FEED).await;
        laptop.rest().await?;
        let now = only(laptop)?;
        let now_listed = laptop.listed(&now)?;
        if now.generation != shown.generation {
            eprintln!(
                "nobody touched the two versions, and the user has to look again: the drive changed {:?}",
                differ(&listed, &now_listed)
            );
            since = Instant::now();
        }
        ensure(began.elapsed() < LIMIT, || {
            "nobody touches the two versions, and they never stay the same".to_owned()
        })?;
        (shown, listed) = (now, now_listed);
    }
    Ok(shown)
}

/// What the drive lists otherwise than before, of all that stands for a version. Names only, no values.
fn differ(before: &[RemoteItem], now: &[RemoteItem]) -> Vec<&'static str> {
    let mut found = Vec::new();
    if before.len() != now.len() {
        found.push("whether there is a copy");
    }
    for (before, now) in before.iter().zip(now) {
        let parts = [
            ("the content tag", before.ctag == now.ctag),
            ("the hash", before.hash == now.hash),
            ("the size", before.size == now.size),
            ("the time", before.modified_ms == now.modified_ms),
            ("the name", before.name == now.name),
            ("the folder", before.parent == now.parent),
            ("the eTag", before.etag == now.etag),
        ];
        let others = parts.iter().filter(|(_, is_same)| !is_same);
        found.extend(others.map(|(what, _)| *what));
    }
    found
}

/// Waits until the user's word is done and both sides have `expected`. When that does not come, the note of the
/// conflict says why.
pub(crate) async fn done<C: Cloud>(laptop: &mut Machine<'_, C>, expected: Tree) -> Live {
    let Err(why) = in_step(&mut [&mut *laptop], exactly(expected)).await else {
        return Ok(());
    };
    let left = match only(laptop) {
        Ok(pair) => format!(
            "the conflict is still there, with {:?} under way and the note {:?}",
            pair.under_way, pair.note
        ),
        Err(why) => why,
    };
    Err(format!("the choice was taken, and not done: {left}\n{why}"))
}

/// Takes the user's word, and has to get `expected` for it.
pub(crate) fn choose<C: Cloud>(
    laptop: &Machine<'_, C>,
    shown: &Conflict,
    keep: Keep,
    expected: KeepAnswer,
) -> Live {
    let answer = laptop.keep(shown, keep)?;
    ensure(answer == expected, || {
        format!("the choice of a version, {keep:?}: {answer:?}, not {expected:?}")
    })
}

/// After the word for `keep` was done: it is told once, no pair is left, and nothing else is asked or told.
pub(crate) fn is_over<C: Cloud>(laptop: &Machine<'_, C>, keep: Keep) -> Live {
    let view = laptop.view()?;
    let told = (view.activity.iter()).filter(|done| done.what == Done::VersionKept(keep));
    let told = told.count();
    let (pairs, issues) = (laptop.pairs()?, laptop.issues()?);
    let is_right = told == 1 && pairs.is_empty() && issues.is_empty() && view.stop.is_none();
    ensure(is_right, || {
        format!(
            "a version was kept, told {told} times; left are {pairs:#?}, {issues:#?} and a question: {}",
            view.stop.is_some()
        )
    })
}

/// The drive's version is kept.
pub(crate) async fn the_drives_is_kept<C: Cloud>(bench: &Bench<C>) -> Live {
    one_is_kept(bench, Keep::Drive).await
}

/// The version from here is kept, as a new version of the same item.
pub(crate) async fn this_computers_is_kept<C: Cloud>(bench: &Bench<C>) -> Live {
    one_is_kept(bench, Keep::Here).await
}

async fn one_is_kept<C: Cloud>(bench: &Bench<C>, keep: Keep) -> Live {
    let Pair {
        mut laptop,
        plan,
        copy,
        shown,
    } = conflicting(bench).await?;
    let (chosen, other) = match keep {
        Keep::Drive => (THERE, HERE),
        Keep::Here => (HERE, THERE),
    };
    choose(&laptop, &shown, keep, KeepAnswer::Accepted)?;
    let expected = tree::<C>(&[("plan.txt", chosen), ("keep.txt", b"keep")]);
    done(&mut laptop, expected).await?;
    is_still(bench, "plan.txt", &plan).await?;
    is_over(&laptop, keep)?;
    is_in_the_trash(&laptop, other)?;
    let is_trashed = laptop.trashed()?.iter().any(|file| file == chosen);
    ensure(!is_trashed, || {
        "the version that was kept went to the trash".to_owned()
    })?;

    // Last, for it puts the copy back; and nobody is to sync that.
    laptop.stop().await?;
    let cloud = bench.cloud();
    let is_gone = cloud.look(&copy).await?.is_none();
    ensure(is_gone, || {
        "the drive still has the copy of the version from here".to_owned()
    })?;
    if let Restored::CannotTell(why) = cloud.restore(&copy).await? {
        let what = "one file called \"plan (conflict, laptop, …).txt\"";
        return is_seen_in_the_bin(bench, &why, what);
    }
    ensure(comes_back(bench, &copy).await?, || {
        "the copy did not come out of the recycle bin".to_owned()
    })?;
    let back = cloud.look(&copy).await?;
    let back = back.ok_or("the copy went again")?;
    ensure(cloud.content(&back).await? == HERE, || {
        "the copy in the recycle bin was not the version from here".to_owned()
    })
}

/// Both versions stay, with the drive's now `there`, each still the item it was. The user is shown them anew,
/// with `note`.
async fn both_stay<C: Cloud>(
    bench: &Bench<C>,
    pair: &mut Pair<'_, C>,
    there: &[u8],
    note: Option<ConflictNote>,
) -> Live {
    let laptop = &mut pair.laptop;
    in_step(&mut [&mut *laptop], |found| {
        both_are_there::<C>(found, there)
    })
    .await?;
    is_still(bench, "plan.txt", &pair.plan).await?;
    let has_copy = bench.cloud().look(&pair.copy).await?.is_some();
    let trashed = laptop.trashed()?;
    let is_trashed = trashed.iter().any(|file| file == HERE || file == there);
    ensure(has_copy && !is_trashed, || {
        format!("a version went: the copy is there {has_copy}, one is in the trash {is_trashed}")
    })?;
    let view = laptop.view()?;
    let mut activity = view.activity.iter();
    let is_told = activity.any(|done| matches!(done.what, Done::VersionKept(_)));
    let now = settled(laptop).await?;
    let is_right = !is_told
        && now.key == pair.shown.key
        && now.generation != pair.shown.generation
        && now.uploaded
        && (now.under_way, now.note) == (None, note);
    ensure(is_right, || {
        format!("told that one was kept {is_told}, and shown: {now:#?}")
    })?;
    pair.shown = now;
    Ok(())
}

/// Waits until this computer knows that the drive's version is `content`.
async fn hears_of<C: Cloud>(pair: &mut Pair<'_, C>, content: &[u8]) -> Live {
    let hash = C::hash(content);
    let is_it = |item: &RemoteItem| item.hash.as_ref() == Some(&hash);
    pair.laptop.hears(&pair.plan, is_it).await
}

/// The drive's version changes after the user looked and before they choose: they did not see that one, so
/// neither word for the old pair does anything.
pub(crate) async fn changed_before_the_choice<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut pair = conflicting(bench).await?;
    // So that the file here is still the one that was shown: only the drive's side can tell.
    pair.laptop.stop().await?;
    bench.cloud().replace(&pair.plan, LATER).await?;
    hears_of(&mut pair, LATER).await?;
    for keep in [Keep::Drive, Keep::Here] {
        choose(&pair.laptop, &pair.shown, keep, KeepAnswer::Changed)?;
    }
    pair.laptop.start().await?;
    both_stay(bench, &mut pair, LATER, None).await
}

/// The same when this computer hears of the change only after it took the user's word.
pub(crate) async fn changed_after_the_choice<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut pair = conflicting(bench).await?;
    for (keep, there) in [(Keep::Drive, LATER), (Keep::Here, LATEST)] {
        pair.laptop.stop().await?;
        bench.cloud().replace(&pair.plan, there).await?;
        choose(&pair.laptop, &pair.shown, keep, KeepAnswer::Accepted)?;
        hears_of(&mut pair, there).await?;
        pair.laptop.start().await?;
        both_stay(bench, &mut pair, there, Some(ConflictNote::Changed)).await?;
    }
    Ok(())
}

/// This needs no account and runs with every `cargo test`.
mod tests {
    use asya_drive_state::{ItemKind, ItemState};

    use super::*;

    #[test]
    fn what_a_drive_changed_by_itself_is_named() {
        let one = RemoteItem {
            id: ItemId::new("plan").unwrap(),
            parent: Some(ItemId::new("run").unwrap()),
            also_in: Vec::new(),
            name: Some("plan.txt".to_owned()),
            kind: Some(ItemKind::File),
            size: Some(5),
            hash: None,
            etag: Some("1".to_owned()),
            ctag: Some("1".to_owned()),
            modified_ms: Some(5),
            state: ItemState::Present,
            held: false,
        };
        let same = [one.clone(), one.clone()];
        assert_eq!(differ(&same, &same), [] as [&str; 0]);
        let late = RemoteItem {
            hash: Some("abc".to_owned()),
            etag: Some("2".to_owned()),
            ..one.clone()
        };
        assert_eq!(
            differ(&same, &[one.clone(), late]),
            ["the hash", "the eTag"]
        );
        assert_eq!(differ(&same, &[one]), ["whether there is a copy"]);
    }

    #[test]
    fn neither_size_nor_time_tells_the_drives_versions_apart() {
        let all = [THERE, LATER, LATEST];
        assert!(all.iter().all(|one| one.len() == THERE.len()));
        assert!(THERE != LATER && LATER != LATEST && LATEST != THERE);
        assert_ne!(THERE.len(), HERE.len());
    }
}
