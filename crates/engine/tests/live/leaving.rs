//! Folders the user no longer syncs, and chooses again (ARCHITECTURE §6, "Excluding a folder"). Nothing of it is
//! a deletion on the drive.

use std::path::Path;

use asya_drive_engine::{Activity, Done, View};
use asya_drive_state::ItemId;

use crate::{
    bench::Bench,
    cloud::{Cloud, Live, ensure},
    machine::{FOR_HASHES, Machine, exactly, in_step, tree},
    scenarios::{Files, id, is_in_the_trash, is_still, synced},
};

const FILES: Files<'static> = &[
    ("keep 1.txt", b"keep 1"),
    ("keep 2.txt", b"keep 2"),
    ("trip/plan.txt", b"first plan"),
    ("trip/photos/one.jpg", b"one"),
];
/// All of the folder that leaves, itself included.
const TRIP: [&str; 4] = [
    "trip",
    "trip/plan.txt",
    "trip/photos",
    "trip/photos/one.jpg",
];

async fn ids<C: Cloud>(
    bench: &Bench<C>,
    paths: &[&'static str],
) -> Live<Vec<(&'static str, ItemId)>> {
    let mut found = Vec::new();
    for path in paths {
        found.push((*path, id(bench, path).await?));
    }
    Ok(found)
}

async fn are_still<C: Cloud>(bench: &Bench<C>, before: &[(&str, ItemId)]) -> Live {
    for (path, item) in before {
        is_still(bench, path, item).await?;
    }
    Ok(())
}

/// Since its engine started, it deleted nothing on the drive and asked nothing about it.
fn deleted_nothing_there(view: &View) -> Live {
    let mut activity = view.activity.iter();
    let is_deleted = activity.any(|done| done.what == Done::Recycled);
    ensure(!is_deleted && view.stop.is_none(), || {
        "a folder that was only left out here was to be deleted on the drive".to_owned()
    })
}

/// Whether the end of `folder` is told once and for the whole of it, after each of `sent` had gone up.
fn left_whole(activity: &[Activity], folder: &Path, sent: &[(Done, &str)]) -> Live {
    let is_end = |done: &&Activity| matches!(done.what, Done::RemovedHere { .. } | Done::Trashed);
    let ends: Vec<_> = (activity.iter().filter(is_end))
        .map(|done| (&done.what, done.path.as_path()))
        .collect();
    ensure(ends == [(&Done::RemovedHere { stayed: 0 }, folder)], || {
        format!("the end of a folder is not told once and as whole: {ends:?}")
    })?;
    let before: Vec<&Activity> = activity.iter().take_while(|done| !is_end(done)).collect();
    for (what, path) in sent {
        let path = folder.join(path);
        let is_sent = before
            .iter()
            .any(|done| done.what == *what && done.path == path);
        ensure(is_sent, || {
            format!(
                "{} was not sent before its folder went: {before:?}",
                path.display()
            )
        })?;
    }
    Ok(())
}

/// What is new in a folder goes up before the copy here goes to the trash, and all of it comes back.
pub(crate) async fn new_files_go_up_first<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, FILES).await?;
    let mut before = ids(bench, &TRIP).await?;
    // So that nothing is sent before the folder is left out.
    laptop.stop().await?;
    laptop.write("trip/plan.txt", b"second plan")?;
    laptop.write("trip/new.txt", b"new")?;
    laptop.write("trip/made/deep.txt", b"new and deep")?;
    laptop.leave_out("trip").await?;
    laptop.patience = FOR_HASHES;
    laptop.start().await?;

    let there = tree::<C>(&[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("trip/plan.txt", b"second plan"),
        ("trip/photos/one.jpg", b"one"),
        ("trip/new.txt", b"new"),
        ("trip/made/deep.txt", b"new and deep"),
    ]);
    let view = laptop.settles(&tree::<C>(&FILES[..2]), &there).await?;
    are_still(bench, &before).await?;
    deleted_nothing_there(&view)?;
    let sent = [
        (Done::UpdatedThere, "plan.txt"),
        (Done::Uploaded, "new.txt"),
        (Done::Uploaded, "made/deep.txt"),
    ];
    left_whole(&view.activity, &bench.path().join("trip"), &sent)?;
    let trashed: [&[u8]; 4] = [b"second plan", b"one", b"new", b"new and deep"];
    for content in trashed {
        is_in_the_trash(&laptop, content)?;
    }
    no_issues(&laptop)?;

    before.extend(ids(bench, &["trip/new.txt", "trip/made/deep.txt"]).await?);
    laptop.take_in("trip").await?;
    in_step(&mut [&mut laptop], exactly(there)).await?;
    are_still(bench, &before).await?;
    deleted_nothing_there(laptop.view()?.as_ref())?;
    no_issues(&laptop)
}

fn no_issues<C: Cloud>(laptop: &Machine<'_, C>) -> Live {
    let issues = laptop.issues()?;
    ensure(issues.is_empty(), || format!("{issues:#?}"))
}

/// What went missing here while a folder was out is no deletion once it is chosen again: also when no engine
/// saw that it was out, for then it looks just like one.
pub(crate) async fn missing_files_come_again<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, FILES).await?;
    let before = ids(bench, &TRIP).await?;
    let whole = tree::<C>(FILES);
    for gone in ["trip/photos/one.jpg", "trip"] {
        laptop.stop().await?;
        laptop.leave_out("trip").await?;
        laptop.remove(gone)?;
        laptop.take_in("trip").await?;
        laptop.start().await?;
        in_step(&mut [&mut laptop], exactly(whole.clone())).await?;
        are_still(bench, &before).await?;
        deleted_nothing_there(laptop.view()?.as_ref())?;
    }

    // An engine saw it out, and without its files.
    laptop.stop().await?;
    laptop.leave_out("trip").await?;
    laptop.remove("trip")?;
    laptop.start().await?;
    let view = laptop.settles(&tree::<C>(&FILES[..2]), &whole).await?;
    deleted_nothing_there(&view)?;
    laptop.take_in("trip").await?;
    in_step(&mut [&mut laptop], exactly(whole.clone())).await?;
    are_still(bench, &before).await?;
    deleted_nothing_there(laptop.view()?.as_ref())?;
    no_issues(&laptop)?;

    // From here on it is a folder as any other, in which a deletion is one.
    let plan = id(bench, "trip/plan.txt").await?;
    laptop.remove("trip/plan.txt")?;
    let mut rest = whole;
    rest.remove("trip/plan.txt");
    in_step(&mut [&mut laptop], exactly(rest)).await?;
    let is_gone = bench.cloud().look(&plan).await?.is_none();
    ensure(is_gone, || {
        "a file deleted in a folder that is synced again is still on the drive".to_owned()
    })
}

/// This needs no account and runs with every `cargo test`.
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_went_before_its_new_file_was_sent_is_an_error() {
        let one = |what: Done, path: &str| Activity {
            what,
            path: Path::new("run").join(path),
            at: 0,
            cycle: 1,
        };
        let sent = || one(Done::Uploaded, "trip/new.txt");
        let end = |stayed| one(Done::RemovedHere { stayed }, "trip");
        let part = one(Done::Trashed, "trip/new.txt");
        let is_right = |activity: &[Activity]| {
            let new = [(Done::Uploaded, "new.txt")];
            left_whole(activity, Path::new("run/trip"), &new).is_ok()
        };
        assert!(is_right(&[sent(), end(0)]));
        // Too late, not at all, not whole, told twice, or for each part.
        assert!(!is_right(&[end(0), sent()]));
        assert!(!is_right(&[end(0)]));
        assert!(!is_right(&[sent()]));
        assert!(!is_right(&[sent(), end(1)]));
        assert!(!is_right(&[sent(), end(0), end(0)]));
        assert!(!is_right(&[sent(), part, end(0)]));
    }
}
