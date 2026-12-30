//! What a user does with synced folders, each on a real drive. A scenario knows no provider: it changes
//! things here through a [`Machine`] and there through the [`Cloud`], and compares both sides.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs,
    path::Path,
    time::{Duration, Instant, UNIX_EPOCH},
};

use asya_drive_engine::{
    Answered, Done, Group, Issue, Limits, NameReason, StopReason, Verdict, Whose,
};
use asya_drive_state::ItemId;

use crate::{
    bench::{Bench, Node, Tree},
    by_system,
    cloud::{Cloud, Live, MODIFIED, Restored, Seen, ensure},
    machine::{FEED, FOR_HASHES, LIMIT, Machine, exactly, in_step, tree},
};

pub(crate) type Files<'a> = &'a [(&'a str, &'a [u8])];

/// Puts files on the drive, in the run's folder, as another device would. A path that ends with `/` is
/// an empty folder.
async fn fill<C: Cloud>(bench: &Bench<C>, files: Files<'_>) -> Live {
    let mut folders: HashMap<&str, ItemId> = HashMap::new();
    for (path, content) in files {
        let mut parent = bench.folder().clone();
        for (end, _) in path.match_indices('/') {
            let folder = &path[..end];
            parent = if let Some(known) = folders.get(folder) {
                known.clone()
            } else {
                let made = bench.cloud().make_folder(&parent, last(folder)).await?;
                folders.insert(folder, made.clone());
                made
            };
        }
        if !path.ends_with('/') {
            bench.cloud().put(&parent, last(path), content).await?;
        }
    }
    Ok(())
}

fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A computer in step with a drive that has `files`.
pub(crate) async fn synced<'b, C: Cloud>(
    bench: &'b Bench<C>,
    files: Files<'_>,
) -> Live<Machine<'b, C>> {
    fill(bench, files).await?;
    let mut machine = Machine::new(bench, "laptop").await?;
    machine.start().await?;
    in_step(&mut [&mut machine], exactly(tree::<C>(files))).await?;
    Ok(machine)
}

pub(crate) async fn id<C: Cloud>(bench: &Bench<C>, path: &str) -> Live<ItemId> {
    Ok(bench.at(path).await?.id)
}

/// Whether the drive has the very item at `path` that it had elsewhere.
pub(crate) async fn is_still<C: Cloud>(bench: &Bench<C>, path: &str, before: &ItemId) -> Live {
    let now = id(bench, path).await?;
    ensure(now == *before, || {
        format!("{path} is another item on the drive: its history and its links are lost")
    })
}

/// The conflict copies of `path` in `tree`.
fn copies<'t>(tree: &'t Tree, path: &str) -> Vec<&'t Node> {
    let (stem, extension) = path.rsplit_once('.').unwrap_or((path, ""));
    let (begin, end) = (format!("{stem} (conflict, "), format!(").{extension}"));
    let of_it = |found: &&String| found.starts_with(&begin) && found.ends_with(&end);
    let found = tree.keys().filter(of_it);
    found.filter_map(|path| tree.get(path)).collect()
}

/// Whether `path` and its one conflict copy have `one` and `other`, whichever has which.
pub(crate) fn both_kept<C: Cloud>(found: &Tree, path: &str, one: &[u8], other: &[u8]) -> Live {
    let (one, other) = (Node::file::<C>(one), Node::file::<C>(other));
    let copies = copies(found, path);
    let is_so = match (found.get(path), copies.as_slice()) {
        (Some(there), [copy]) => {
            (*there == one && **copy == other) || (*there == other && **copy == one)
        }
        _ => false,
    };
    ensure(is_so, || {
        format!("{path} does not have both versions, each once: {found:#?}")
    })
}

pub(crate) fn has<C: Cloud>(found: &Tree, path: &str, content: &[u8]) -> Live {
    ensure(found.get(path) == Some(&Node::file::<C>(content)), || {
        format!("{path} is not what it should be: {found:#?}")
    })
}

pub(crate) fn has_as_many(found: &Tree, items: usize) -> Live {
    ensure(found.len() == items, || {
        format!("there are {} items, not {items}: {found:#?}", found.len())
    })
}

pub(crate) fn is_in_the_trash<C: Cloud>(machine: &Machine<'_, C>, content: &[u8]) -> Live {
    let trashed = machine.trashed()?;
    ensure(trashed.iter().any(|file| file == content), || {
        "what the engine removed here is not in the trash".to_owned()
    })
}

pub(crate) async fn first_download<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[
        ("letter.txt", b"Dear reader"),
        ("empty.txt", b""),
        ("empty folder/", b""),
        ("one/two/three/deep.txt", b"deep"),
        (
            "G\u{fc}nl\u{fc}k \u{65e5}\u{8a18} \u{1f389}/\u{131}\u{15f}\u{131}k #1 100%.txt",
            b"light",
        ),
    ];
    let machine = synced(bench, files).await?;
    let found = fs::metadata(machine.at("letter.txt")).map_err(|error| error.to_string())?;
    let modified = found.modified().map_err(|error| error.to_string())?;
    let expected = UNIX_EPOCH + Duration::from_millis(MODIFIED.unsigned_abs());
    ensure(modified == expected, || {
        format!("a file came with another time: {modified:?}")
    })?;
    let issues = machine.issues()?;
    ensure(issues.is_empty(), || format!("{issues:#?}"))
}

/// Without a change on the drive that could cover for one that did not go up.
pub(crate) async fn changes_go_up<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, &[("notes.txt", b"first"), ("letter.txt", b"Dear")]).await?;
    let (notes, letter) = (
        id(bench, "notes.txt").await?,
        id(bench, "letter.txt").await?,
    );

    laptop.write("notes.txt", b"second version")?;
    laptop.write("new.txt", b"new")?;
    laptop.write("empty.txt", b"")?;
    laptop.write("Reports/2026/summary.txt", b"in new folders")?;
    let mut expected: [(&str, &[u8]); 5] = [
        ("notes.txt", b"second version"),
        ("letter.txt", b"Dear"),
        ("new.txt", b"new"),
        ("empty.txt", b""),
        ("Reports/2026/summary.txt", b"in new folders"),
    ];
    laptop.is_truly_up_to_date(&tree::<C>(&expected)).await?;
    is_still(bench, "notes.txt", &notes).await?;

    // As most editors save: a new file takes the place of the old one.
    laptop.write(".letter.txt.new", b"Dear reader")?;
    laptop.rename(".letter.txt.new", "letter.txt")?;
    expected[1].1 = b"Dear reader";
    laptop.is_truly_up_to_date(&tree::<C>(&expected)).await?;
    is_still(bench, "letter.txt", &letter).await?;
    let issues = laptop.issues()?;
    ensure(issues.is_empty(), || format!("{issues:#?}"))
}

/// More than three parts of an upload.
const LARGE: usize = 35 * 1024 * 1024;

pub(crate) async fn large_file_goes_on<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, &[("keep.txt", b"keep")]).await?;
    // No two parts of it are the same.
    let content: Vec<u8> = (0_u64..)
        .flat_map(|n| n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes())
        .take(LARGE)
        .collect();
    laptop.write("large.bin", &content)?;
    laptop
        .until("a part that was sent", |view| {
            let mut transfers = view.transfers.iter();
            transfers.any(|file| file.is_upload && file.received > 0)
        })
        .await?;
    laptop.stop().await?;
    let address = laptop.upload_address()?;
    let address = address.ok_or("a stopped upload is not kept, or was over already")?;
    ensure(bench.find("large.bin").await?.is_none(), || {
        "the upload was over before it could be stopped".to_owned()
    })?;
    laptop.start().await?;
    laptop.finishes(&address, "large.bin").await?;
    let expected = tree::<C>(&[("keep.txt", b"keep"), ("large.bin", &content)]);
    laptop.is_truly_up_to_date(&expected).await?;

    // On a quick line the download may be over before it can be stopped.
    for _ in 0..3 {
        let mut desktop = Machine::new(bench, "desktop").await?;
        desktop.start().await?;
        desktop
            .until("a part that came", |view| {
                let mut transfers = view.transfers.iter();
                let is_begun = transfers.any(|file| !file.is_upload && file.received > 0);
                is_begun
                    || view
                        .activity
                        .iter()
                        .any(|done| last_name(&done.path) == "large.bin")
            })
            .await?;
        desktop.stop().await?;
        let parts = desktop.parts()?;
        let [(file, had)] = parts.as_slice() else {
            continue;
        };
        ensure(*had > 0, || "nothing of the download was kept".to_owned())?;
        desktop.start().await?;
        in_step(&mut [&mut desktop, &mut laptop], exactly(expected)).await?;
        // The part itself became the file.
        let is_same = desktop.inode("large.bin")? == *file;
        return ensure(is_same, || {
            "the download began again instead of going on".to_owned()
        });
    }
    Err("no download could be stopped halfway: the line is too quick for this file".to_owned())
}

fn last_name(path: &Path) -> &str {
    path.file_name().and_then(OsStr::to_str).unwrap_or_default()
}

pub(crate) async fn renames_and_moves<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(
        bench,
        &[
            ("a/one.txt", b"one"),
            ("a/two.txt", b"two"),
            ("b/three.txt", b"three"),
            ("top.txt", b"top"),
        ],
    )
    .await?;
    let folder = id(bench, "a").await?;
    let one = id(bench, "a/one.txt").await?;
    let three = id(bench, "b/three.txt").await?;
    let top = id(bench, "top.txt").await?;

    laptop.rename("top.txt", "b/moved.txt")?;
    laptop.rename("a", "renamed")?;
    let expected = tree::<C>(&[
        ("renamed/one.txt", b"one"),
        ("renamed/two.txt", b"two"),
        ("b/three.txt", b"three"),
        ("b/moved.txt", b"top"),
    ]);
    laptop.is_truly_up_to_date(&expected).await?;
    is_still(bench, "renamed", &folder).await?;
    is_still(bench, "renamed/one.txt", &one).await?;
    is_still(bench, "b/moved.txt", &top).await?;

    let (one_here, three_here) = (
        laptop.inode("renamed/one.txt")?,
        laptop.inode("b/three.txt")?,
    );
    let into = id(bench, "b").await?;
    let cloud = bench.cloud();
    let run = Some(bench.folder());
    cloud.relocate(&three, run, Some("three again.txt")).await?;
    cloud.relocate(&folder, Some(&into), None).await?;
    let expected = tree::<C>(&[
        ("b/renamed/one.txt", b"one"),
        ("b/renamed/two.txt", b"two"),
        ("three again.txt", b"three"),
        ("b/moved.txt", b"top"),
    ]);
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    let is_same = laptop.inode("b/renamed/one.txt")? == one_here
        && laptop.inode("three again.txt")? == three_here;
    ensure(is_same, || {
        "what was moved on the drive was downloaded again".to_owned()
    })
}

pub(crate) async fn case_only_renames<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[("Readme.txt", b"read"), ("photos/one.jpg", b"one")];
    let mut laptop = synced(bench, files).await?;
    let (file, folder) = (id(bench, "Readme.txt").await?, id(bench, "photos").await?);

    laptop.rename("Readme.txt", "README.txt")?;
    laptop.rename("photos", "Photos")?;
    let expected = tree::<C>(&[("README.txt", b"read"), ("Photos/one.jpg", b"one")]);
    laptop.is_truly_up_to_date(&expected).await?;
    is_still(bench, "README.txt", &file).await?;
    is_still(bench, "Photos", &folder).await?;

    let here = (laptop.inode("README.txt")?, laptop.inode("Photos")?);
    bench
        .cloud()
        .relocate(&file, None, Some("readme.txt"))
        .await?;
    bench
        .cloud()
        .relocate(&folder, None, Some("PHOTOS"))
        .await?;
    let expected = tree::<C>(&[("readme.txt", b"read"), ("PHOTOS/one.jpg", b"one")]);
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    let now = (laptop.inode("readme.txt")?, laptop.inode("PHOTOS")?);
    ensure(now == here, || {
        "a renaming on the drive made new files here".to_owned()
    })
}

pub(crate) async fn deletions<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(
        bench,
        &[
            ("keep 1.txt", b"keep 1"),
            ("keep 2.txt", b"keep 2"),
            ("keep 3.txt", b"keep 3"),
            ("folder/in it.txt", b"in it"),
            ("here.txt", b"deleted here"),
            ("there.txt", b"deleted there"),
            ("here, stopped.txt", b"deleted here while stopped"),
            ("there, stopped.txt", b"deleted there while stopped"),
        ],
    )
    .await?;
    let cloud = bench.cloud();
    let (here, folder) = (id(bench, "here.txt").await?, id(bench, "folder").await?);
    let in_it = id(bench, "folder/in it.txt").await?;
    let kept: [(&str, &[u8]); 3] = [
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("keep 3.txt", b"keep 3"),
    ];

    laptop.remove("here.txt")?;
    laptop.remove("folder")?;
    let mut expected = tree::<C>(&kept);
    let later: [(&str, &[u8]); 3] = [
        ("there.txt", b"deleted there"),
        ("here, stopped.txt", b"deleted here while stopped"),
        ("there, stopped.txt", b"deleted there while stopped"),
    ];
    for (path, content) in later {
        expected.insert(path.to_owned(), Node::file::<C>(content));
    }
    laptop.is_truly_up_to_date(&expected).await?;
    for item in [&here, &folder] {
        let is_gone = cloud.look(item).await?.is_none();
        ensure(is_gone, || {
            "the drive still has what was deleted".to_owned()
        })?;
    }

    cloud.recycle(&id(bench, "there.txt").await?).await?;
    expected.remove("there.txt");
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    is_in_the_trash(&laptop, b"deleted there")?;

    laptop.stop().await?;
    laptop.remove("here, stopped.txt")?;
    let gone_there = id(bench, "there, stopped.txt").await?;
    cloud.recycle(&gone_there).await?;
    laptop.start().await?;
    in_step(&mut [&mut laptop], exactly(tree::<C>(&kept))).await?;
    is_in_the_trash(&laptop, b"deleted there while stopped")?;

    // What was deleted here is in the drive's recycle bin, whole.
    for item in [&here, &folder] {
        if let Restored::CannotTell(why) = cloud.restore(item).await? {
            let what = "\"here.txt\" and \"folder\" with \"in it.txt\"";
            return is_seen_in_the_bin(bench, &why, what);
        }
    }
    // The file came back with its folder, or it went to the bin by itself before it.
    if !comes_back(bench, &in_it).await? {
        let restored = cloud.restore(&in_it).await?;
        ensure(matches!(restored, Restored::Yes), || {
            "the file of a deleted folder cannot be restored".to_owned()
        })?;
    }
    let mut back = kept.to_vec();
    back.push(("here.txt", b"deleted here"));
    back.push(("folder/in it.txt", b"in it"));
    in_step(&mut [&mut laptop], exactly(tree::<C>(&back))).await?;
    is_still(bench, "here.txt", &here).await?;
    is_still(bench, "folder/in it.txt", &in_it).await
}

/// Whether the drive has `item` again, a moment after its folder was restored.
pub(crate) async fn comes_back<C: Cloud>(bench: &Bench<C>, item: &ItemId) -> Live<bool> {
    for _ in 0..5 {
        if bench.cloud().look(item).await?.is_some() {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Ok(false)
}

/// Of a drive that cannot be asked, and says `why`: only a person can see that its recycle bin has `what`.
pub(crate) fn is_seen_in_the_bin<C: Cloud>(bench: &Bench<C>, why: &str, what: &str) -> Live {
    let seen = std::env::var("ASYA_DRIVE_LIVE_BIN_SEEN");
    let look = format!(
        "{why}, so it is not proven that deleted files can be got back. Look into the recycle bin of the {} \
         account in the web page: it has to have {what}, all from \"{}\"",
        bench.cloud().account(),
        bench.path().display()
    );
    seen_by_a_person(seen.ok().as_deref(), &look)
}

/// What only a person can see is right when a person `said` so, and nothing else proves it.
fn seen_by_a_person(said: Option<&str>, look: &str) -> Live {
    ensure(said == Some("1"), || {
        format!("{look}. If it has, run this test again with ASYA_DRIVE_LIVE_BIN_SEEN=1")
    })?;
    eprintln!("taken as seen by a person: {look}");
    Ok(())
}

pub(crate) async fn edited_on_both_sides<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, &[("plan.txt", b"first"), ("keep.txt", b"keep")]).await?;
    let plan = id(bench, "plan.txt").await?;
    laptop.stop().await?;
    laptop.write("plan.txt", b"changed on the laptop")?;
    bench
        .cloud()
        .replace(&plan, b"changed on the drive")
        .await?;
    laptop.start().await?;
    in_step(&mut [&mut laptop], |found: &Tree| {
        has::<C>(found, "keep.txt", b"keep")?;
        has::<C>(found, "plan.txt", b"changed on the drive")?;
        both_kept::<C>(
            found,
            "plan.txt",
            b"changed on the drive",
            b"changed on the laptop",
        )?;
        has_as_many(found, 3)
    })
    .await?;
    is_still(bench, "plan.txt", &plan).await
}

pub(crate) async fn an_edit_wins_over_a_deletion<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[
        ("gone here.txt", b"first"),
        ("gone there.txt", b"first"),
        ("keep.txt", b"keep"),
    ];
    let mut laptop = synced(bench, files).await?;
    let cloud = bench.cloud();
    laptop.stop().await?;
    laptop.remove("gone here.txt")?;
    laptop.write("gone there.txt", b"changed here")?;
    let edited = id(bench, "gone here.txt").await?;
    cloud.replace(&edited, b"changed there").await?;
    cloud.recycle(&id(bench, "gone there.txt").await?).await?;
    laptop.start().await?;
    let expected = tree::<C>(&[
        ("gone here.txt", b"changed there"),
        ("gone there.txt", b"changed here"),
        ("keep.txt", b"keep"),
    ]);
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    is_still(bench, "gone here.txt", &edited).await
}

pub(crate) async fn two_computers<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[
        ("doc.txt", b"first"),
        ("name.txt", b"first"),
        ("keep.txt", b"keep"),
    ];
    let mut laptop = synced(bench, files).await?;
    let mut desktop = Machine::new(bench, "desktop").await?;
    desktop.start().await?;
    let same = exactly(tree::<C>(files));
    in_step(&mut [&mut laptop, &mut desktop], same).await?;

    // The laptop is first to be online again.
    laptop.stop().await?;
    desktop.stop().await?;
    laptop.write("doc.txt", b"from the laptop")?;
    laptop.rename("name.txt", "renamed.txt")?;
    desktop.write("doc.txt", b"from the desktop")?;
    desktop.write("name.txt", b"changed on the desktop")?;
    laptop.start().await?;
    laptop.rest().await?;
    desktop.start().await?;
    in_step(&mut [&mut laptop, &mut desktop], |found: &Tree| {
        has::<C>(found, "doc.txt", b"from the laptop")?;
        both_kept::<C>(found, "doc.txt", b"from the laptop", b"from the desktop")?;
        has::<C>(found, "renamed.txt", b"changed on the desktop")?;
        has::<C>(found, "keep.txt", b"keep")?;
        has_as_many(found, 4)
    })
    .await?;

    // Both at once, and nobody can say who is first.
    laptop.write("both.txt", b"of the laptop")?;
    desktop.write("both.txt", b"of the desktop")?;
    if C::NAMES_REPEAT
        && let Some(twins) = twins(bench, [&mut laptop, &mut desktop], "both.txt").await?
    {
        for machine in [&mut laptop, &mut desktop] {
            for twin in &twins {
                told_to_rename(machine, "both.txt", twin).await?;
            }
        }
        // As the user is told to.
        let cloud = bench.cloud();
        cloud.relocate(&twins[1].id, None, Some("two.txt")).await?;
        in_step(&mut [&mut laptop, &mut desktop], |found: &Tree| {
            let (one, other) = (found.get("both.txt"), found.get("two.txt"));
            let laptops = Node::file::<C>(b"of the laptop");
            let desktops = Node::file::<C>(b"of the desktop");
            let (laptops, desktops) = (Some(&laptops), Some(&desktops));
            let is_so = (one, other) == (laptops, desktops) || (one, other) == (desktops, laptops);
            ensure(is_so, || {
                format!("one of two new files is lost: {found:#?}")
            })?;
            has_as_many(found, 6)
        })
        .await?;
        return Ok(());
    }
    in_step(&mut [&mut laptop, &mut desktop], |found: &Tree| {
        both_kept::<C>(found, "both.txt", b"of the laptop", b"of the desktop")?;
        has_as_many(found, 6)
    })
    .await?;
    Ok(())
}

/// The two items called `name` in the run's folder, when both computers made one at the same moment; `None`
/// when one of them saw the other's in time and kept both under two names.
async fn twins<C: Cloud>(
    bench: &Bench<C>,
    machines: [&mut Machine<'_, C>; 2],
    name: &str,
) -> Live<Option<[Seen; 2]>> {
    let [one, other] = machines;
    let began = Instant::now();
    loop {
        one.rest().await?;
        other.rest().await?;
        let there = bench.cloud().children(bench.folder()).await?;
        let copy = format!("{} (conflict, ", name.trim_end_matches(".txt"));
        if there.iter().any(|item| item.name.starts_with(&copy)) {
            return Ok(None);
        }
        let same: Vec<Seen> = there.into_iter().filter(|item| item.name == name).collect();
        if let Ok(twins) = <[Seen; 2]>::try_from(same) {
            return Ok(Some(twins));
        }
        ensure(began.elapsed() < LIMIT, || {
            format!("the drive does not get what two computers wrote into {name}")
        })?;
        tokio::time::sleep(FEED).await;
    }
}

/// Waits until the user is told that `item` there is one of two called `name`.
pub(crate) async fn told_to_rename<C: Cloud>(
    machine: &mut Machine<'_, C>,
    name: &str,
    item: &Seen,
) -> Live {
    let count = Some(NameReason::SameName {
        count: 2,
        with_document: false,
    });
    let said = format!("that {name} is there twice");
    let is_it = |issue: &Issue| {
        issue.group == Group::RenameThere
            && issue.id.as_deref() == Some(item.id.as_str())
            && issue.name == count
    };
    let told = machine.until(&said, |view| view.issues.iter().any(is_it));
    told.await.map(drop)
}

pub(crate) async fn merge<C: Cloud>(bench: &Bench<C>) -> Live {
    let there: Files<'_> = &[
        ("same.txt", b"the same on both"),
        ("folder/differs.txt", b"as on the drive"),
        ("folder/only there.txt", b"only there"),
    ];
    fill(bench, there).await?;
    let same = bench.at("same.txt").await?;
    let differs = id(bench, "folder/differs.txt").await?;
    let here: Files<'_> = &[
        ("same.txt", b"the same on both"),
        ("folder/differs.txt", b"as on the laptop"),
        ("folder/only here.txt", b"only here"),
    ];
    let mut laptop = Machine::with(bench, "laptop", here).await?;
    laptop.start().await?;
    in_step(&mut [&mut laptop], |found: &Tree| {
        has::<C>(found, "same.txt", b"the same on both")?;
        has::<C>(found, "folder/differs.txt", b"as on the drive")?;
        both_kept::<C>(
            found,
            "folder/differs.txt",
            b"as on the drive",
            b"as on the laptop",
        )?;
        has::<C>(found, "folder/only there.txt", b"only there")?;
        has::<C>(found, "folder/only here.txt", b"only here")?;
        // With the folder.
        has_as_many(found, 6)
    })
    .await?;
    is_still(bench, "folder/differs.txt", &differs).await?;
    let now = bench.at("same.txt").await?;
    ensure((&now.id, &now.ctag) == (&same.id, &same.ctag), || {
        "a file that was the same on both sides was sent again".to_owned()
    })?;
    let view = laptop.view()?;
    let deleted = |done: &Done| matches!(done, Done::Trashed | Done::Recycled);
    let mut activity = view.activity.iter();
    let was_deleted = activity.any(|activity| deleted(&activity.what));
    ensure(!was_deleted && laptop.trashed()?.is_empty(), || {
        format!(
            "joining two folders deleted something: {:#?}",
            view.activity
        )
    })
}

pub(crate) async fn many_deletions_ask<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("folder/1.txt", b"file 1"),
        ("folder/2.txt", b"file 2"),
        ("folder/3.txt", b"file 3"),
        ("folder/4.txt", b"file 4"),
        ("folder/5.txt", b"file 5"),
    ];
    let mut laptop = synced(bench, files).await?;
    laptop.stop().await?;
    laptop.limits = Limits::new(90, 3).ok_or("no safety limits")?;
    laptop.start().await?;
    laptop.rest().await?;
    let all = tree::<C>(files);

    laptop.remove("folder")?;
    answer(&mut laptop, Whose::There, Verdict::Restore, |_, there| {
        exactly(all.clone())(there)
    })
    .await?;
    in_step(&mut [&mut laptop], exactly(all.clone())).await?;

    let folder = id(bench, "folder").await?;
    bench.cloud().recycle(&folder).await?;
    answer(&mut laptop, Whose::Here, Verdict::Delete, |here, _| {
        exactly(all.clone())(here)
    })
    .await?;
    in_step(&mut [&mut laptop], exactly(tree::<C>(&files[..2]))).await?;
    for (_, content) in &files[2..] {
        is_in_the_trash(&laptop, content)?;
    }
    Ok(())
}

/// Waits for the question about the five files of a folder, sees that nothing went meanwhile, and
/// answers it. `is_whole` is given what is here and what is on the drive.
async fn answer<C: Cloud>(
    machine: &mut Machine<'_, C>,
    deletes: Whose,
    verdict: Verdict,
    is_whole: impl Fn(&Tree, &Tree) -> Live,
) -> Live {
    let view = machine
        .until("a safety stop", |view| view.stop.is_some())
        .await?;
    let stop = view.stop.as_ref().ok_or("no safety stop")?;
    let is_right =
        (stop.deletes, stop.reason, stop.files.len()) == (deletes, StopReason::TooMany, 5);
    ensure(is_right, || format!("another question: {stop:#?}"))?;
    is_whole(&machine.here()?, &machine.there().await?)?;
    let answered = machine.engine()?.answer(stop.id, verdict);
    ensure(answered == Answered::Accepted, || {
        format!("the answer was not taken: {answered:?}")
    })
}

pub(crate) async fn refused_names<C: Cloud>(bench: &Bench<C>) -> Live {
    let mut laptop = synced(bench, &[("Case.txt", b"with a capital")]).await?;
    // Windows takes the names itself that a drive refuses.
    let refused = if cfg!(windows) { &[] } else { C::REFUSED };
    let mut names: Vec<OsString> = refused.iter().map(OsString::from).collect();
    names.extend(by_system::odd_name());
    // Elsewhere it is the file that is there already.
    let is_another = cfg!(target_os = "linux");
    let mut expected = tree::<C>(&[("Case.txt", b"with a capital")]);
    if C::NAMES_REPEAT && is_another {
        // Another name there as here.
        let content = b"without a capital";
        laptop.write("case.txt", content)?;
        expected.insert("case.txt".to_owned(), Node::file::<C>(content));
    } else if is_another {
        // The drive takes it for the one it has.
        names.push(OsString::from("case.txt"));
    }
    let failed = |error: std::io::Error| format!("a file with an odd name: {error}");
    for (n, name) in names.iter().enumerate() {
        fs::write(laptop.at(name), format!("content {n}")).map_err(failed)?;
        laptop.only_here.insert(name.to_string_lossy().into_owned());
    }
    laptop.is_truly_up_to_date(&expected).await?;
    let issues = laptop.issues()?;
    for name in &names {
        let is_told = issues
            .iter()
            .any(|issue| issue.group == Group::RenameHere && issue.path == bench.path().join(name));
        ensure(is_told && laptop.at(name).exists(), || {
            format!(
                "{} is not told to need another name: {issues:#?}",
                name.display()
            )
        })?;
    }

    for (n, name) in names.iter().enumerate() {
        let good = format!("good {n}.txt");
        fs::rename(laptop.at(name), laptop.at(&good)).map_err(failed)?;
        expected.insert(good, Node::file::<C>(format!("content {n}").as_bytes()));
    }
    laptop.only_here.clear();
    laptop.is_truly_up_to_date(&expected).await?;
    let issues = laptop.issues()?;
    ensure(issues.is_empty(), || format!("{issues:#?}"))
}

/// Choosing not to sync a folder takes its copy away here and nothing on the drive, also when the copy
/// here went before the engine heard of it.
pub(crate) async fn left_out<C: Cloud>(bench: &Bench<C>) -> Live {
    let files: Files<'_> = &[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("first/a.txt", b"in the first"),
        ("second/b.txt", b"in the second"),
    ];
    let mut laptop = synced(bench, files).await?;
    let all = tree::<C>(files);
    let left = tree::<C>(&[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("second/b.txt", b"in the second"),
    ]);
    let is_right = |here: &Tree, there: &Tree, expected: &Tree| {
        exactly(all.clone())(there)?;
        ensure(here == expected, || {
            format!("this computer has {here:#?}, not {expected:#?}")
        })
    };

    laptop.patience = FOR_HASHES;
    laptop.leave_out("first").await?;
    laptop.rest().await?;
    is_right(&laptop.here()?, &bench.there().await?, &left)?;
    is_in_the_trash(&laptop, b"in the first")?;

    laptop.stop().await?;
    laptop.leave_out("second").await?;
    laptop.remove("second")?;
    laptop.start().await?;
    laptop.rest().await?;
    let kept = tree::<C>(&files[..2]);
    is_right(&laptop.here()?, &bench.there().await?, &kept)?;
    // Nor later, when the base has forgotten it.
    laptop.stop().await?;
    laptop.start().await?;
    laptop.rest().await?;
    is_right(&laptop.here()?, &bench.there().await?, &kept)
}

/// These need no account and run with every `cargo test`.
mod tests {
    use super::*;

    #[test]
    fn what_nobody_looked_at_is_not_proven() {
        for said in [None, Some(""), Some("0"), Some("yes")] {
            let end = seen_by_a_person(said, "look there");
            assert!(end.is_err_and(|why| why.starts_with("look there")));
        }
        assert_eq!(seen_by_a_person(Some("1"), "look there"), Ok(()));
    }
}
