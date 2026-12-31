//! What only a Google drive has: documents, two items of one name, a trash that takes along what is in a
//! folder, and no request that says "only if nobody changed it" (ARCHITECTURE §6, "Google's own rules"). The
//! documents are made by the tests, in the run's own folder.

use std::{
    ffi::OsStr,
    fs, io,
    time::{Duration, Instant},
};

use asya_drive_engine::{Group, Issue, KeepAnswer, LinkAnswer};
use asya_drive_state::{ItemId, Keep, RemoteItem};
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::{
    bench::{Bench, Node, Tree},
    cloud::{Cloud as _, Live, ensure},
    google::{Google, Version},
    guard::everything,
    machine::{FEED, LIMIT, Machine, exactly, in_step, tree},
    pairs::{HERE, Pair, THERE, choose, conflicting, done, is_over, settled},
    scenarios::{Files, id, is_still, synced},
    watched::Moment,
};

#[allow(clippy::needless_pass_by_value, reason = "`map_err` hands it over")]
fn disk(error: io::Error) -> String {
    format!("a file of the sync folder: {error}")
}

/// Whether the user is told of `item` for this reason.
fn is_told(laptop: &Machine<'_, Google>, group: Group, item: &ItemId) -> Live<bool> {
    let issues = laptop.issues()?;
    let mut issues = issues.iter();
    Ok(issues.any(|issue| issue.group == group && issue.id.as_deref() == Some(item.as_str())))
}

/// Two files with one name both come, one under a number, and an edit of that one reaches its own file there, which
/// keeps its name.
pub(crate) async fn equal_names(bench: &Bench<Google>) -> Live {
    let cloud = bench.cloud();
    let run = bench.folder();
    cloud.put(run, "keep.txt", b"keep").await?;
    cloud.put(run, "same.txt", b"one").await?;
    let other = cloud.put(run, "other.txt", b"another").await?;
    cloud.rename_as_another(&other, "same.txt").await?;
    // The list of the drive may be behind. A computer that saw one of them alone would rightly take it.
    let began = Instant::now();
    loop {
        let all = everything(cloud).await?;
        let ours = all.iter().filter(|item| item.parent.as_ref() == Some(run));
        if ours.filter(|item| item.name == "same.txt").count() == 2 {
            break;
        }
        ensure(began.elapsed() < LIMIT, || {
            "Google does not list two files of one name".to_owned()
        })?;
        tokio::time::sleep(FEED).await;
    }

    let mut laptop = Machine::new(bench, "laptop").await?;
    laptop.start().await?;
    // Google's search may be behind the list.
    let began = Instant::now();
    let twins = loop {
        let there = cloud.children(run).await?.into_iter();
        let twins: Vec<_> = there.filter(|item| item.name == "same.txt").collect();
        if twins.len() == 2 {
            break twins;
        }
        ensure(began.elapsed() < LIMIT, || {
            "Google does not find two files of one name".to_owned()
        })?;
        tokio::time::sleep(FEED).await;
    };
    laptop.rest().await?;
    // The lowest id has the plain name, and Google makes the ids.
    let is_other_first = twins.iter().all(|twin| twin.id.as_str() >= other.as_str());
    let (plain, numbered): (&[u8], &[u8]) = if is_other_first {
        (b"another", b"one")
    } else {
        (b"one", b"another")
    };
    let here = laptop.here()?;
    let expected = tree::<Google>(&[
        ("keep.txt", b"keep"),
        ("same.txt", plain),
        ("same (2).txt", numbered),
    ]);
    ensure(here == expected, || {
        format!("two files of one name did not come both: {here:#?}")
    })?;
    for twin in &twins {
        let now = cloud.look(&twin.id).await?;
        // Google counts its versions up for changes of its own too.
        let is_same = now.is_some_and(|now| {
            (&now.name, &now.parent, &now.ctag) == (&twin.name, &twin.parent, &twin.ctag)
        });
        ensure(is_same, || {
            "a file whose name another has was changed on the drive".to_owned()
        })?;
    }

    laptop.write("same (2).txt", b"edited here")?;
    laptop.rest().await?;
    for twin in &twins {
        let now = cloud.look(&twin.id).await?;
        ensure(now.is_some_and(|now| now.name == "same.txt"), || {
            "a number was sent to the drive".to_owned()
        })?;
    }
    // Another name there is its name here.
    let numbered = twins
        .iter()
        .find(|twin| (twin.id == other) != is_other_first);
    if let Some(numbered) = numbered {
        cloud
            .relocate(&numbered.id, None, Some("other.txt"))
            .await?;
    }
    let expected = tree::<Google>(&[
        ("keep.txt", b"keep"),
        ("same.txt", plain),
        ("other.txt", b"edited here"),
    ]);
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    let issues = laptop.issues()?;
    ensure(issues.is_empty(), || format!("{issues:#?}"))
}

/// Google says that a file has one folder only, and still has older ones in several. Whether a test can make
/// one is Google's to say, and is printed: what the engine does is checked for each answer.
pub(crate) async fn several_folders(bench: &Bench<Google>) -> Live {
    let files: Files<'_> = &[("a/file.txt", b"in a folder"), ("b/keep.txt", b"keep")];
    let mut laptop = synced(bench, files).await?;
    let cloud = bench.cloud();
    let file = id(bench, "a/file.txt").await?;
    let (a, b) = (id(bench, "a").await?, id(bench, "b").await?);

    let said = cloud.put_in_another_folder_too(&file, &b).await?;
    let mut folders = cloud.folders_of(&file).await?;
    eprintln!(
        "asked for a second folder for a file, Google answered {said}: it is in {} now",
        folders.len()
    );
    if folders == [a.clone()] {
        eprintln!("so a file in several folders is NOT shown by this run");
        return in_step(&mut [&mut laptop], exactly(tree::<Google>(files)))
            .await
            .map(drop);
    }
    if folders == [b.clone()] {
        eprintln!("so a file in several folders is NOT shown by this run, but that it is a move");
        let moved = tree::<Google>(&[
            ("a/", b""),
            ("b/file.txt", b"in a folder"),
            ("b/keep.txt", b"keep"),
        ]);
        in_step(&mut [&mut laptop], exactly(moved)).await?;
        return is_still(bench, "b/file.txt", &file).await;
    }

    let mut both = vec![a, b];
    both.sort();
    folders.sort();
    ensure(folders == both, || {
        "a file is in other folders than it was put into".to_owned()
    })?;
    let is_it = |issue: &Issue| {
        issue.group == Group::SeveralFolders && issue.id.as_deref() == Some(file.as_str())
    };
    laptop
        .until("a file in several folders", |view| {
            view.issues.iter().any(is_it)
        })
        .await?;
    laptop.rest().await?;
    let is_once = |laptop: &Machine<'_, Google>| {
        let content = |path: &str| fs::read(laptop.at(path)).ok();
        let expected = Some(b"in a folder".to_vec());
        // In the folder it was in before.
        ensure(
            content("a/file.txt") == expected && content("b/file.txt").is_none(),
            || "a file in several folders is not here once, where it was".to_owned(),
        )
    };
    is_once(&laptop)?;
    // Deleting it in one folder would delete it in all, so it comes back.
    laptop.remove("a/file.txt")?;
    laptop.rest().await?;
    is_once(&laptop)?;
    let mut now = cloud.folders_of(&file).await?;
    now.sort();
    ensure(now == both, || {
        "a file in several folders was taken out of one".to_owned()
    })
}

/// A document is a page here. Renaming and moving the page does it to the document, and the other way round.
pub(crate) async fn document_is_its_page(bench: &Bench<Google>) -> Live {
    let mut laptop = synced(bench, &[("keep.txt", b"keep"), ("folder/", b"")]).await?;
    let cloud = bench.cloud();
    let document = cloud.make_document(bench.folder(), "Plan").await?;
    let with = |path: &str, name: &str| -> Live<Tree> {
        let page = Google::page_of(&document, name)?;
        let files: Files<'_> = &[("keep.txt", b"keep"), ("folder/", b""), (path, &page)];
        Ok(tree::<Google>(files))
    };
    in_step(&mut [&mut laptop], exactly(with("Plan.html", "Plan")?)).await?;
    ensure(is_told(&laptop, Group::Documents, &document)?, || {
        "nobody is told that a document is only a page here".to_owned()
    })?;

    // The page says its document's name, so it is written anew.
    laptop.rename("Plan.html", "folder/New.html")?;
    in_step(&mut [&mut laptop], exactly(with("folder/New.html", "New")?)).await?;
    is_still(bench, "folder/New.html", &document).await?;

    let run = Some(bench.folder());
    cloud.relocate(&document, run, Some("There")).await?;
    in_step(&mut [&mut laptop], exactly(with("There.html", "There")?)).await?;
    is_still(bench, "There.html", &document).await
}

/// Waits until the user is asked about `document`, whose page is gone here, and sees that nothing happened to
/// it on the drive.
async fn asked(laptop: &mut Machine<'_, Google>, cloud: &Google, document: &ItemId) -> Live {
    laptop
        .until("the question about a document", |view| {
            view.issues.iter().any(|issue| {
                issue.group == Group::LinkDeleted && issue.id.as_deref() == Some(document.as_str())
            })
        })
        .await?;
    laptop.rest().await?;
    let is_asked = is_told(laptop, Group::LinkDeleted, document)?;
    let is_there = cloud.look(document).await?.is_some();
    ensure(
        is_asked && is_there && !laptop.at("Plan.html").exists(),
        || {
            format!(
                "before the answer: asked {is_asked}, the document is there {is_there}, the page here {}",
                laptop.at("Plan.html").exists()
            )
        },
    )
}

fn answer(laptop: &Machine<'_, Google>, document: &ItemId, answer: LinkAnswer) -> Live {
    let taken = (laptop.engine()?).answer_links(std::slice::from_ref(document), answer);
    ensure(taken == 1, || {
        "the answer about a document was not taken".to_owned()
    })
}

/// The page of a document is deleted: the user is asked, and only the answer does anything. A page that comes
/// back from the desktop's trash brings its document back.
pub(crate) async fn deleted_page_asks(bench: &Bench<Google>) -> Live {
    let kept: Files<'_> = &[("keep 1.txt", b"keep 1"), ("keep 2.txt", b"keep 2")];
    let mut laptop = synced(bench, kept).await?;
    let cloud = bench.cloud();
    let document = cloud.make_document(bench.folder(), "Plan").await?;
    let page = Google::page_of(&document, "Plan")?;
    let mut whole = tree::<Google>(kept);
    whole.insert("Plan.html".to_owned(), Node::file::<Google>(&page));
    in_step(&mut [&mut laptop], exactly(whole.clone())).await?;

    laptop.remove("Plan.html")?;
    asked(&mut laptop, cloud, &document).await?;
    laptop.stop().await?;
    laptop.start().await?;
    asked(&mut laptop, cloud, &document).await?;
    answer(&laptop, &document, LinkAnswer::BringBack)?;
    in_step(&mut [&mut laptop], exactly(whole.clone())).await?;
    is_still(bench, "Plan.html", &document).await?;

    // Moved, as into the desktop's trash.
    let away = laptop.elsewhere("Plan.html");
    fs::rename(laptop.at("Plan.html"), &away).map_err(disk)?;
    asked(&mut laptop, cloud, &document).await?;
    answer(&laptop, &document, LinkAnswer::Trash)?;
    in_step(&mut [&mut laptop], exactly(tree::<Google>(kept))).await?;
    ensure(cloud.is_trashed(&document).await?, || {
        "the document is not in Google's trash".to_owned()
    })?;

    fs::rename(&away, laptop.at("Plan.html")).map_err(disk)?;
    in_step(&mut [&mut laptop], exactly(whole)).await?;
    is_still(bench, "Plan.html", &document).await
}

/// What a moment's act said, while the engine goes on. Nothing is proven by an act that never came.
async fn acted<T>(
    laptop: &mut Machine<'_, Google>,
    mut said: oneshot::Receiver<Live<T>>,
) -> Live<T> {
    let mut end = None;
    laptop
        .until("the moment this test waits for", |_| {
            end = heard(&mut said);
            end.is_some()
        })
        .await?;
    end.ok_or("the moment this test waits for never came")?
}

/// `None` while the act is not over.
fn heard<T>(said: &mut oneshot::Receiver<Live<T>>) -> Option<Live<T>> {
    match said.try_recv() {
        Ok(end) => Some(end),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Closed) => {
            Some(Err("what was to happen at a moment broke off".to_owned()))
        }
    }
}

/// Somebody adds a file to a folder on the drive when what was in it is in the trash already and the folder is
/// next.
pub(crate) async fn added_while_deleted(bench: &Bench<Google>) -> Live {
    let files: Files<'_> = &[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("folder/old.txt", b"old"),
    ];
    let mut laptop = synced(bench, files).await?;
    let cloud = bench.cloud();
    let folder = id(bench, "folder").await?;
    let old = id(bench, "folder/old.txt").await?;
    let (sender, said) = oneshot::channel();
    let (other, into) = (cloud.clone(), folder.clone());
    cloud
        .moments()
        .at(Moment::Trash(folder.clone()), async move {
            // Nobody hears it when the test is over already.
            let _ = sender.send(other.put(&into, "new.txt", b"new").await);
        });

    laptop.remove("folder")?;
    let new = acted(&mut laptop, said).await?;
    let expected = tree::<Google>(&[
        ("keep 1.txt", b"keep 1"),
        ("keep 2.txt", b"keep 2"),
        ("folder/new.txt", b"new"),
    ]);
    in_step(&mut [&mut laptop], exactly(expected)).await?;
    is_still(bench, "folder", &folder).await?;
    is_still(bench, "folder/new.txt", &new).await?;
    ensure(cloud.is_trashed(&old).await?, || {
        "what was deleted here is not in Google's trash".to_owned()
    })
}

/// How long after the last part of an upload was made ready somebody else saves the file.
const DELAYS: [u64; 6] = [0, 100, 200, 400, 800, 1600];
/// More than goes in one request, so that the end of an upload can be seen coming.
const TWO_PARTS: usize = 1024 * 1024 + 300 * 1024;

fn content(round: usize) -> Vec<u8> {
    let seed = (round as u64 + 1) << 32;
    (seed..)
        .flat_map(|n| n.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes())
        .take(TWO_PARTS)
        .collect()
}

/// A file is saved here and there in the same moment, again and again at slightly different ones. Whoever
/// comes last, neither version may be lost, and one that lies only in the file's history under the version
/// from here has to be told. Where nobody was overtaken, nobody may be told so.
pub(crate) async fn saved_at_the_same_moment(bench: &Bench<Google>) -> Live {
    let mut laptop = synced(bench, &[("plan.bin", b"first"), ("keep.txt", b"keep")]).await?;
    let file = id(bench, "plan.bin").await?;
    let mut overtaken = 0;
    for (round, delay) in DELAYS.into_iter().enumerate() {
        let before = version_of(bench.cloud(), &file).await?;
        let (mine, theirs) = (content(round), format!("saved there {round}").into_bytes());
        let (sender, said) = oneshot::channel();
        let (other, item, saved) = (bench.cloud().clone(), file.clone(), theirs.clone());
        let moment = Moment::LastPart(file.clone());
        bench.cloud().moments().at(moment, async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let _ = sender.send(other.save_over(&item, &saved).await);
        });
        laptop.write("plan.bin", &mine)?;
        let version = acted(&mut laptop, said).await?;
        let round = Round {
            mine: &mine,
            theirs: &theirs,
            version: &version,
            before: &before,
        };
        let is_over = one_round(bench, &mut laptop, &file, round).await?;
        overtaken += usize::from(is_over);
    }
    eprintln!(
        "in {overtaken} of {} rounds an upload overtook what somebody saved. With 0 this run does NOT show \
         that it is told",
        DELAYS.len()
    );
    Ok(())
}

/// One round: the versions saved at the same moment, and what the file had before.
struct Round<'a> {
    mine: &'a [u8],
    theirs: &'a [u8],
    /// The version `theirs` is in the file's history.
    version: &'a str,
    /// The version both were made from.
    before: &'a str,
}

/// Whether the version from here overtook the other.
async fn one_round(
    bench: &Bench<Google>,
    laptop: &mut Machine<'_, Google>,
    file: &ItemId,
    round: Round<'_>,
) -> Live<bool> {
    let cloud = bench.cloud();
    let ours = Node::file::<Google>(round.mine);
    let others = Node::file::<Google>(round.theirs);
    let found = in_step(&mut [&mut *laptop], |found: &Tree| {
        let now = found.get("plan.bin");
        ensure(now == Some(&ours) || now == Some(&others), || {
            format!("the file has neither version: {found:#?}")
        })
    })
    .await?;
    is_still(bench, "plan.bin", file).await?;
    let view = laptop.knows_whom_it_overtook().await?;

    let history = whole_history(cloud, file, round.version).await?;
    let place = |is_it: &dyn Fn(&Version) -> bool| history.iter().position(is_it);
    let hash = Google::hash(round.mine);
    let my_place = place(&|one| one.hash == hash);
    let their_place = place(&|one| one.id == round.version);
    let has_before = place(&|one| one.id == round.before).is_some();
    let content = cloud.old_content(file, round.version).await?;
    ensure(content == round.theirs, || {
        "the history has another content for the version saved there".to_owned()
    })?;
    if let Some(my_place) = my_place {
        let my_version = &history[my_place].id;
        let content = cloud.old_content(file, my_version).await?;
        ensure(content == round.mine, || {
            "the history has another content for the version from here".to_owned()
        })?;
    } else {
        // Refused in time: it is beside the other under its own name.
        ensure(found.values().any(|node| *node == ours), || {
            format!("the version from here is lost: {found:#?}")
        })?;
    }

    let is_over = my_place > their_place;
    let of_it = |issue: &&Issue| {
        NOTICES.contains(&issue.group) && issue.id.as_deref() == Some(file.as_str())
    };
    let told: Vec<Group> = (view.issues.iter().filter(of_it))
        .map(|issue| issue.group)
        .collect();
    // Without an upload there is nothing to ask the history about.
    told_rightly(is_over, has_before || my_place.is_none(), &told)?;
    // Read, up to these and no later ones, so that the next round has to tell anew.
    for issue in view.issues.iter().filter(of_it) {
        laptop.engine()?.dismiss_group(issue.group, issue.since);
    }
    laptop
        .until("that this was read", |view| {
            let mut issues = view.issues.iter();
            !issues.any(|issue| NOTICES.contains(&issue.group))
        })
        .await?;
    Ok(is_over)
}

const NOTICES: [Group; 2] = [Group::Overtaken, Group::MaybeOvertaken];

/// Whether `told` is what the user has to be told after a round. `is_known`: the history has the version that
/// both were made from, without which nobody can say what came after it.
fn told_rightly(is_over: bool, is_known: bool, told: &[Group]) -> Live {
    let is_right = match told {
        [] => !is_over,
        [Group::Overtaken] => is_over,
        // The history may have been too late for the engine.
        [Group::MaybeOvertaken] => is_over || !is_known,
        _ => false,
    };
    ensure(is_right, || {
        format!("somebody was overtaken: {is_over}; the user is told {told:?}")
    })
}

/// The history of `file` once it has `version`, and at its end the version the file has now: so it is known to
/// be in the order in which the versions came.
async fn whole_history(cloud: &Google, file: &ItemId, version: &str) -> Live<Vec<Version>> {
    let began = Instant::now();
    loop {
        let history = cloud.history(file).await?;
        let now = version_of(cloud, file).await?;
        if ends_with(&history, version, &now) {
            return Ok(history);
        }
        ensure(began.elapsed() < LIMIT, || {
            "the file's history lacks the version saved there, or does not end with the file's own \
             version"
                .to_owned()
        })?;
        tokio::time::sleep(FEED).await;
    }
}

fn ends_with(history: &[Version], version: &str, now: &str) -> bool {
    history.iter().any(|one| one.id == version) && history.last().is_some_and(|one| one.id == now)
}

async fn version_of(cloud: &Google, file: &ItemId) -> Live<String> {
    let now = cloud.look(file).await?;
    let version = now.and_then(|now| now.ctag);
    version.ok_or_else(|| "the file has no version".to_owned())
}

/// The version from here is kept: the other one is not only in this computer's trash, but also in the history of
/// the very file, right before it.
pub(crate) async fn kept_with_its_history(bench: &Bench<Google>) -> Live {
    let Pair {
        mut laptop,
        plan,
        shown,
        ..
    } = conflicting(bench).await?;
    let cloud = bench.cloud();
    let theirs = version_of(cloud, &plan).await?;
    choose(&laptop, &shown, Keep::Here, KeepAnswer::Accepted)?;
    let expected = tree::<Google>(&[("plan.txt", HERE), ("keep.txt", b"keep")]);
    done(&mut laptop, expected).await?;
    is_still(bench, "plan.txt", &plan).await?;
    is_over(&laptop, Keep::Here)?;

    let history = whole_history(cloud, &plan, &theirs).await?;
    let is_right = match history.as_slice() {
        [.., before, last] => before.id == theirs && last.hash == Google::hash(HERE),
        _ => false,
    };
    let is_whole = cloud.old_content(&plan, &theirs).await? == THERE;
    ensure(is_right && is_whole, || {
        format!(
            "of {} versions the last two are the drive's and the one from here: {is_right}; the drive's has \
             its content: {is_whole}",
            history.len()
        )
    })
}

/// At Google a new name changes neither the content nor its revision: still it is another file than the one the
/// user was shown. They look again, and then their word is taken.
pub(crate) async fn renamed_before_the_choice(bench: &Bench<Google>) -> Live {
    let Pair {
        mut laptop,
        plan,
        shown,
        ..
    } = conflicting(bench).await?;
    let cloud = bench.cloud();
    let version = version_of(cloud, &plan).await?;
    // So that the file here is still the one that was shown: only the drive's side can tell.
    laptop.stop().await?;
    cloud.relocate(&plan, None, Some("final.txt")).await?;
    ensure(version_of(cloud, &plan).await? == version, || {
        "a new name made a new version of the content: this test shows nothing".to_owned()
    })?;
    let is_renamed = |item: &RemoteItem| item.name.as_deref() == Some("final.txt");
    laptop.hears(&plan, is_renamed).await?;
    for keep in [Keep::Drive, Keep::Here] {
        choose(&laptop, &shown, keep, KeepAnswer::Changed)?;
    }
    laptop.start().await?;
    let copy = shown.local.path.file_name().and_then(OsStr::to_str);
    let copy = copy.ok_or("the copy has no name")?;
    let both = tree::<Google>(&[("final.txt", THERE), (copy, HERE), ("keep.txt", b"keep")]);
    in_step(&mut [&mut laptop], exactly(both)).await?;

    let now = settled(&mut laptop).await?;
    let is_right = now.key == shown.key
        && now.generation != shown.generation
        && now.remote.path == bench.path().join("final.txt");
    ensure(is_right, || {
        format!("after a new name the conflict is shown as {now:#?}")
    })?;
    choose(&laptop, &now, Keep::Drive, KeepAnswer::Accepted)?;
    let one = tree::<Google>(&[("final.txt", THERE), ("keep.txt", b"keep")]);
    done(&mut laptop, one).await?;
    is_still(bench, "final.txt", &plan).await?;
    is_over(&laptop, Keep::Drive)
}

/// This needs no account and runs with every `cargo test`.
mod tests {
    use super::*;

    #[test]
    fn each_round_has_a_content_of_its_own_that_goes_in_two_parts() {
        let all: std::collections::HashSet<Vec<u8>> = (0..DELAYS.len()).map(content).collect();
        assert_eq!(all.len(), DELAYS.len());
        let most = usize::try_from(asya_drive_gdrive::SMALL_UPLOAD_MAX).unwrap();
        assert!(all.iter().all(|one| one.len() > most));
    }

    #[test]
    fn only_who_was_overtaken_is_told() {
        let (yes, maybe) = (Group::Overtaken, Group::MaybeOvertaken);
        for is_known in [true, false] {
            assert!(told_rightly(false, is_known, &[]).is_ok());
            assert!(told_rightly(false, is_known, &[yes]).is_err());
            assert!(told_rightly(true, is_known, &[]).is_err());
            for one in [yes, maybe] {
                assert!(told_rightly(true, is_known, &[one]).is_ok());
            }
            assert!(told_rightly(true, is_known, &[yes, maybe]).is_err());
            let said = told_rightly(false, is_known, &[maybe]);
            assert_eq!(said.is_ok(), !is_known);
        }
    }

    #[test]
    fn a_history_counts_only_whole_and_in_its_order() {
        let history = ["1", "2", "3"].map(|id| Version {
            id: id.to_owned(),
            hash: String::new(),
        });
        assert!(ends_with(&history, "2", "3"));
        assert!(ends_with(&history, "3", "3"));
        // The newest first, or without one of the two.
        assert!(!ends_with(&history, "2", "1"));
        assert!(!ends_with(&history, "4", "3"));
        assert!(!ends_with(&history, "2", "4"));
        assert!(!ends_with(&[], "2", "3"));
    }

    #[test]
    fn an_act_that_broke_off_proves_nothing() {
        let (sender, mut said) = oneshot::channel::<Live<u8>>();
        assert_eq!(heard(&mut said), None);
        drop(sender);
        assert!(heard(&mut said).is_some_and(|end| end.is_err()));
        let (sender, mut said) = oneshot::channel::<Live<u8>>();
        sender.send(Ok(1)).unwrap();
        assert_eq!(heard(&mut said), Some(Ok(1)));
    }
}
