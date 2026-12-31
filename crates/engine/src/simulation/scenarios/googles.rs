//! What only a drive of Google's kind has (ARCHITECTURE §5).

use super::*;
use crate::{NameReason, view::Done};

pub(super) fn googles(seed: u64) -> World {
    let mut world = World::google(seed);
    world.two_way = true;
    world
}

/// The same with a file that stays, so that nothing looks as if all were gone.
fn with_a_file(seed: u64) -> World {
    let world = googles(seed);
    world.put(ROOT, "keep");
    world
}

/// A new document in `folder`.
fn document(world: &World, folder: &str, name: &str) -> String {
    let number = world.user.borrow_mut().new_content();
    world.fake.cloud().add_document(folder, name, number)
}

/// The groups the user is told of, each with its item's id.
fn told(worker: &Worker<Fake>) -> Vec<(Group, String)> {
    let issues = worker.view.issues.iter();
    issues
        .map(|issue| (issue.group, issue.id.clone().unwrap_or_default()))
        .collect()
}

pub(super) fn is_there(world: &World, id: &str) -> bool {
    world.fake.cloud().nodes.contains_key(id)
}

fn answer(world: &World, id: &str, answer: LinkAnswer) {
    let ids = [asya_drive_sync::RemoteId::new(id)];
    world.shared.desk().answer_links(&ids, answer);
    if answer == LinkAnswer::Trash {
        world.fake.cloud().given_up.insert(id.to_owned());
    }
}

/// At the first step `at` from now, `act`.
pub(super) fn at_step(at: &'static str, act: impl FnOnce() + 'static) {
    let mut act = Some(act);
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == at
            && let Some(act) = act.take()
        {
            act();
        }
        Ok(())
    })));
}

fn here(world: &World, path: &str) -> bool {
    world.path(path).exists()
}

#[test]
fn a_document_is_a_page_that_is_renamed_and_moved_with_it() {
    let mut world = googles(1);
    let id = document(&world, ROOT, "Plan");
    let folder = world.fake.cloud().add(ROOT, "folder", None);
    let mut worker = world.sync();
    assert_eq!(told(&worker), [(Group::Documents, id.clone())]);
    assert_eq!(world.names(), ["Plan.html", "folder"]);
    let bytes = fs::read(world.path("Plan.html")).unwrap();
    assert_eq!(bytes, page(&id, "Plan"));

    fs::rename(world.path("Plan.html"), world.path("folder/New.html")).unwrap();
    world.sync_with(&mut worker);
    {
        let cloud = world.fake.cloud();
        let node = &cloud.nodes[&id];
        assert_eq!(
            (node.parent.as_str(), node.name.as_str()),
            (&*folder, "New")
        );
    }
    // The page has the new name in it too.
    let bytes = fs::read(world.path("folder/New.html")).unwrap();
    assert_eq!(bytes, page(&id, "New"));

    world.fake.cloud().relocate(&id, ROOT, "There");
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.names(), ["There.html", "folder"]);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// Without its suffix no browser would open it.
#[test]
fn a_page_without_its_suffix_gets_its_name_back() {
    let mut world = googles(2);
    let id = document(&world, ROOT, "Plan");
    world.sync();
    fs::rename(world.path("Plan.html"), world.path("Plan")).unwrap();
    world.sync();
    assert_eq!(world.fake.cloud().nodes[&id].name, "Plan");
    assert_eq!(world.names(), ["Plan.html"]);
    assert_eq!(world.fake.cloud().uploads, 0, "it is no file of the drive");
}

#[test]
fn a_deleted_page_deletes_no_document_before_the_user_says_so() {
    let mut world = with_a_file(3);
    let id = document(&world, ROOT, "Plan");
    world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    let worker = world.sync();
    assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);
    drop(worker);
    // Nor after a restart, nor in time.
    world.restart();
    *world.now.lock().unwrap() += 100 * 24 * 3600;
    let mut worker = world.sync();
    assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);
    assert!(is_there(&world, &id) && !here(&world, "Plan.html"));

    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    assert!(world.fake.cloud().trash.contains_key(&id));
    assert_eq!(told(&worker), []);
    world.check().unwrap();
}

/// The word that it may go was about what the document was when the user was asked.
#[test]
fn a_document_that_was_edited_after_the_question_is_asked_about_again() {
    let mut world = with_a_file(44);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);

    world.edit_there(&id);
    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert!(is_there(&world, &id) && !here(&world, "Plan.html"));
    assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);

    // Whoever is asked once more knows of it. A new name is no edit.
    world.fake.cloud().relocate(&id, ROOT, "Plan B");
    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    assert!(world.fake.cloud().trash.contains_key(&id));
    assert_eq!(told(&worker), []);
    world.check().unwrap();
}

/// The same when the program was off in between, and the answer is the first thing after the start.
#[test]
fn a_document_that_was_edited_while_the_program_was_off_is_asked_about_again() {
    for is_known in [true, false] {
        let mut world = with_a_file(60);
        let id = document(&world, ROOT, "Plan");
        let mut worker = world.sync();
        fs::remove_file(world.path("Plan.html")).unwrap();
        world.sync_with(&mut worker);
        assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);
        drop(worker);
        world.restart();
        if is_known {
            world.edit_there(&id);
        } else {
            // Nobody knows what it was when the user was asked, as after an update of the program.
            let mut journal = Journal::open(&world.settings().journal).unwrap();
            let root = world.bound_id();
            assert_eq!(journal.asked_links(root).unwrap().len(), 1);
            journal.note_asked_links(root, &[], &[id.as_str()]).unwrap();
        }

        world.feed();
        let mut worker = world.worker();
        answer(&world, &id, LinkAnswer::Trash);
        world.sync_with(&mut worker);
        assert!(is_there(&world, &id), "{is_known}");
        assert_eq!(told(&worker), [(Group::LinkDeleted, id.clone())]);

        answer(&world, &id, LinkAnswer::Trash);
        world.sync_with(&mut worker);
        assert!(!is_there(&world, &id), "{is_known}");
        assert_eq!(told(&worker), []);
        world.sync_with(&mut worker);
        drop(worker);
        let journal = Journal::open(&world.settings().journal).unwrap();
        assert!(journal.asked_links(world.bound_id()).unwrap().is_empty());
        world.check().unwrap();
    }
}

/// Another file that the drive refuses stays a step of every plan, and says nothing of the name.
#[test]
fn what_waits_for_a_name_is_told_also_while_another_file_is_refused() {
    let mut world = with_a_file(61);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    world.write("refused");
    world.fake.cloud().moods = vec![Mood::Forbids];
    world.sync_with(&mut worker);
    let is_told = |worker: &Worker<Fake>, path: &str, group: Group| {
        let mut issues = worker.view.issues.iter();
        issues.any(|issue| (&*issue.path, issue.group) == (Path::new(path), group))
    };
    assert!(is_told(&worker, "refused", Group::NoPermission));

    fs::remove_file(world.path("Plan.html")).unwrap();
    world.fake.cloud().relocate(&id, ROOT, "New");
    let mine = world.write("New.html");
    world.sync_with(&mut worker);
    for _ in 0..2 {
        assert!(is_told(&worker, "refused", Group::NoPermission));
        assert!(
            is_told(&worker, "New.html", Group::RenameHere),
            "{:?}",
            worker.view.issues
        );
        assert!(told(&worker).contains(&(Group::LinkDeleted, id.clone())));
        // It stays told while nothing changes.
        world.sync_with(&mut worker);
    }
    assert_eq!(world.read("New.html"), Some(mine));
    assert!(is_there(&world, &id));
}

#[test]
fn a_deleted_page_comes_back_when_the_user_wants_it() {
    let mut world = with_a_file(4);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    answer(&world, &id, LinkAnswer::BringBack);
    world.sync_with(&mut worker);
    assert!(is_there(&world, &id) && here(&world, "Plan.html"));
    assert_eq!(told(&worker), [(Group::Documents, id)]);
}

/// The plan under way was made without the answer, and ends with nothing left to do.
#[test]
fn an_answer_in_the_middle_of_a_cycle_counts_for_the_next() {
    let mut world = with_a_file(18);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    world.put(ROOT, "new");
    let (shared, one) = (Arc::clone(&world.shared), id.clone());
    world.fake.cloud().given_up.insert(id.clone());
    at_step("give a download its name", move || {
        let ids = [asya_drive_sync::RemoteId::new(&one)];
        shared.desk().answer_links(&ids, LinkAnswer::Trash);
    });
    world.sync_with(&mut worker);
    unhook();
    assert!(here(&world, "new") && !is_there(&world, &id));
    world.check().unwrap();
}

/// The document was about to go when the user wanted it back.
#[test]
fn the_last_answer_counts_until_the_document_goes() {
    let mut world = with_a_file(43);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    let ids = [asya_drive_sync::RemoteId::new(&id)];
    world.shared.desk().answer_links(&ids, LinkAnswer::Trash);
    let shared = Arc::clone(&world.shared);
    at_step("begin a round", move || {
        shared.desk().answer_links(&ids, LinkAnswer::BringBack);
    });
    world.sync_with(&mut worker);
    unhook();
    assert!(is_there(&world, &id) && here(&world, "Plan.html"));
    assert!(!world.fake.cloud().trash.contains_key(&id));
    world.check().unwrap();
}

/// A cycle that ended in the middle says nothing of what is missing here: the page is neither taken for
/// deleted anew nor made again.
#[test]
fn a_deleted_page_stays_a_question_after_a_crash() {
    let mut world = with_a_file(5);
    let id = document(&world, ROOT, "Plan");
    world.sync();
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync();
    world.put(ROOT, "new");
    world.feed();
    quiet_crashes();
    let mut worker = world.worker();
    crate::STEPS.set(Some(Box::new(|what| {
        if what == "record a round" {
            resume_unwind(Box::new(Crashed(what)));
        }
        Ok(())
    })));
    assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
    unhook();
    drop(worker);
    world.restart();
    let worker = world.sync();
    assert!(told(&worker).contains(&(Group::LinkDeleted, id.clone())));
    assert!(is_there(&world, &id) && !here(&world, "Plan.html"));
}

/// The files of a deleted folder go to the trash. A document in it waits for the answer, and with it every
/// folder it is in: a folder in the trash would take it along.
#[test]
fn a_folder_with_a_document_waits_for_the_answer() {
    let mut world = with_a_file(6);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "file");
    let id = document(&world, &folder, "Plan");
    let mut worker = world.sync();
    world.delete("d");
    world.sync_with(&mut worker);
    assert!(told(&worker).contains(&(Group::LinkDeleted, id.clone())));
    assert!(is_there(&world, &folder) && is_there(&world, &id));
    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 1);
    // Each went by itself, so nothing was taken along unseen.
    assert!(
        world
            .fake
            .cloud()
            .trash
            .values()
            .all(|(_, by_itself)| *by_itself)
    );
    world.check().unwrap();
}

#[test]
fn a_page_that_comes_back_from_the_trash_brings_its_document_back() {
    let mut world = with_a_file(7);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    let away = world.dir.path().join("home/away");
    fs::rename(world.path("Plan.html"), &away).unwrap();
    world.sync_with(&mut worker);
    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    fs::rename(&away, world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    assert!(is_there(&world, &id));
    world.agree().unwrap();
    assert_eq!(told(&worker), [(Group::Documents, id)]);
}

#[test]
fn a_copy_of_a_page_is_no_file_of_the_drive_and_can_take_its_place() {
    let mut world = googles(8);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    let copy = (Group::LinkCopy, String::new());
    assert!(told(&worker).contains(&copy));
    // A program that moves by copying does this.
    fs::remove_file(world.path("Plan.html")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes[&id].name, "copy");
    assert_eq!(told(&worker), [(Group::Documents, id)]);
    world.agree().unwrap();
}

/// Nobody takes a page for a content, also not in the place of a document that is gone: it is told, and the engine rests.
#[test]
fn a_copy_of_a_page_in_the_place_of_a_deleted_document_is_told() {
    let mut world = googles(152);
    let gone = document(&world, ROOT, "Gone");
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    world.fake.cloud().remove(&gone);
    fs::remove_file(world.path("Gone.html")).unwrap();
    fs::copy(world.path("Plan.html"), world.path("Gone.html")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(world.names(), ["Gone.html", "Plan.html"]);
    let told = told(&worker);
    assert!(told.contains(&(Group::LinkCopy, String::new())), "{told:?}");
    assert!(told.contains(&(Group::Documents, id)), "{told:?}");
}

/// A page that could not be read when the pages were looked for is no file of the user's all the same.
#[test]
fn a_copy_of_a_page_that_cannot_be_read_at_first_is_not_uploaded() {
    let mut world = googles(151);
    document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    let mut failed = false;
    on_steps(move |what| {
        let fails = what == "open a file" && !std::mem::replace(&mut failed, true);
        if fails { Err(EIO) } else { Ok(()) }
    });
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    assert!(told(&worker).contains(&(Group::LinkCopy, String::new())));
    assert_eq!(world.names(), ["Plan.html", "copy.html"]);
}

/// What the user wrote into a page is a file of theirs, and the page is made again.
#[test]
fn an_edited_page_is_kept_and_uploaded_beside_the_document() {
    let mut world = googles(9);
    let id = document(&world, ROOT, "Plan");
    world.sync();
    let mine = world.write("Plan.html");
    world.sync();
    let bytes = fs::read(world.path("Plan.html")).unwrap();
    assert_eq!(bytes, page(&id, "Plan"));
    assert_eq!(world.fake.cloud().uploads, 1);
    assert!(world.fake.cloud().ever.contains(&mine));
    world.agree().unwrap();
    world.check().unwrap();
}

#[test]
fn an_item_in_several_folders_is_edited_and_never_moved_or_deleted() {
    let mut world = with_a_file(10);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, _) = world.put(ROOT, "both");
    {
        let mut cloud = world.fake.cloud();
        let changed = cloud.touch();
        let node = cloud.nodes.get_mut(&id).unwrap();
        (node.also_in, node.changed) = (vec![folder.clone()], changed);
    }
    let mut worker = world.sync();
    assert_eq!(told(&worker), [(Group::SeveralFolders, id.clone())]);
    let mine = world.write("both");
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes[&id].content, Some(mine));

    fs::rename(world.path("both"), world.path("d/both")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.read("both"), Some(mine));
    fs::remove_file(world.path("both")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.read("both"), Some(mine));
    let cloud = world.fake.cloud();
    assert_eq!(cloud.nodes[&id].also_in, [folder]);
    assert!(cloud.trash.is_empty());
}

/// The drive names another of its folders first: that is no reason to move it here.
#[test]
fn an_item_in_several_folders_stays_where_it_was() {
    let mut world = with_a_file(12);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, number) = world.put(ROOT, "both");
    let mut worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        let changed = cloud.touch();
        let node = cloud.nodes.get_mut(&id).unwrap();
        (node.parent, node.also_in, node.changed) = (folder, vec![ROOT.to_owned()], changed);
    }
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), [(Group::SeveralFolders, id)]);
    assert_eq!(world.read("both"), Some(number));
    assert!(!world.path("d/both").exists());
    world.agree_but_for(&worker).unwrap();
}

/// What `id` is called on the drive.
fn called(world: &World, id: &str) -> String {
    world.fake.cloud().nodes[id].shown_name()
}

/// Two files called "a.txt" on the drive, in step, with what is in each: the second is "a (2).txt" here.
fn with_two_of_a_name(seed: u64) -> (World, [(String, usize); 2], Worker<Fake>) {
    let mut world = with_a_file(seed);
    let two = [world.put(ROOT, "a.txt"), world.put(ROOT, "a.txt")];
    let worker = world.sync();
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert_eq!(world.read("a.txt"), Some(two[0].1));
    assert_eq!(world.read("a (2).txt"), Some(two[1].1));
    world.agree().unwrap();
    (world, two, worker)
}

/// Synchronizes until the feed had its time to say who has a name that is taken, and did not: only then is it told.
fn sync_past_the_feed(world: &mut World, worker: &mut Worker<Fake>) {
    world.sync_with(worker);
    *world.now.lock().unwrap() += 6 * 60;
    world.sync_with(worker);
}

#[test]
fn files_of_one_name_come_under_names_of_their_own() {
    let mut world = googles(11);
    let (one, first) = world.put(ROOT, "same.html");
    let (other, second) = world.put(ROOT, "same.html");
    let third = document(&world, ROOT, "same");
    let (_, real) = world.put(ROOT, "same (2).html");
    let (slash, _) = world.put(ROOT, "a/b");
    let mut worker = world.sync();
    let expected = [
        "same (2).html",
        "same (3).html",
        "same (4).html",
        "same.html",
    ];
    assert_eq!(world.names(), expected);
    assert_eq!(world.read("same.html"), Some(first));
    assert_eq!(world.read("same (2).html"), Some(real));
    assert_eq!(world.read("same (3).html"), Some(second));
    assert!(is_page(&fs::read(world.path("same (4).html")).unwrap()));
    for id in [&one, &other, &third] {
        assert_eq!(called(&world, id), "same.html");
    }
    let told: Vec<_> = (worker.view.issues.iter())
        .filter(|issue| issue.group == Group::RenameThere)
        .map(|issue| (issue.id.clone().unwrap(), issue.name))
        .collect();
    assert_eq!(told, [(slash, Some(NameReason::Slash))]);
    // Nothing changes by itself afterwards.
    let before = world.map();
    world.sync_with(&mut worker);
    assert_eq!(world.map(), before);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// Folders with one name are not chosen between: what is in one of them would be somewhere else on every computer.
#[test]
fn of_folders_with_one_name_none_is_chosen_and_all_are_told() {
    let mut world = googles(13);
    let one = world.fake.cloud().add(ROOT, "same", None);
    let other = world.fake.cloud().add(ROOT, "same", None);
    let (_, number) = world.put(ROOT, "same");
    let worker = world.sync();
    assert_eq!(world.names(), ["same (2)"]);
    assert_eq!(world.read("same (2)"), Some(number));
    let same = Some(NameReason::SameName {
        count: 2,
        with_document: false,
    });
    let told: BTreeMap<_, _> = (worker.view.issues.iter())
        .map(|issue| (issue.id.clone().unwrap(), issue.name))
        .collect();
    assert_eq!(told, BTreeMap::from([(one, same), (other, same)]));
}

/// What the user does here with a numbered file reaches its own item, and no number reaches the drive.
#[test]
fn a_numbered_file_is_edited_moved_renamed_and_deleted_as_its_own_item() {
    let (mut world, [(one, first), (two, _)], mut worker) = with_two_of_a_name(14);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.sync_with(&mut worker);

    let edited = world.write("a (2).txt");
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes[&two].content, Some(edited));
    assert_eq!(world.fake.cloud().nodes[&one].content, Some(first));
    assert_eq!(called(&world, &two), "a.txt");

    // It keeps its number here, though nothing else has the name there.
    fs::rename(world.path("a (2).txt"), world.path("d/a (2).txt")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes[&two].parent, folder);
    assert_eq!(called(&world, &two), "a.txt");
    assert_eq!(world.read("d/a (2).txt"), Some(edited));
    world.agree().unwrap();

    // The name it has there anyway: nothing is sent, and it is called so from now on.
    fs::rename(world.path("d/a (2).txt"), world.path("d/a.txt")).unwrap();
    world.sync_with(&mut worker);
    world.sync_with(&mut worker);
    assert_eq!(world.read("d/a.txt"), Some(edited));
    assert_eq!(called(&world, &two), "a.txt");
    world.agree().unwrap();

    fs::rename(world.path("d/a.txt"), world.path("d/b.txt")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(called(&world, &two), "b.txt");
    world.agree().unwrap();

    world.delete("d/b.txt");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &two) && is_there(&world, &one));
    assert_eq!(world.read("a.txt"), Some(first));
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    world.agree().unwrap();
}

/// What happens to one of them on the drive renames none of the others here.
#[test]
fn what_happens_to_one_there_leaves_the_others_names_alone() {
    let (mut world, [(one, _), (two, second)], mut worker) = with_two_of_a_name(15);
    let (three, third) = world.put(ROOT, "a.txt");
    world.sync_with(&mut worker);
    assert_eq!(world.read("a (3).txt"), Some(third));
    // The one with the plain name gets another, and then goes.
    world.fake.cloud().relocate(&one, ROOT, "b.txt");
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a (2).txt", "a (3).txt", "b.txt", "keep"]);
    assert_eq!(world.read("a (2).txt"), Some(second));
    world.fake.cloud().remove(&three);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a (2).txt", "b.txt", "keep"]);
    // Only its own new name is one here.
    world.fake.cloud().relocate(&two, ROOT, "c.txt");
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["b.txt", "c.txt", "keep"]);
    assert_eq!(world.read("c.txt"), Some(second));
    world.agree().unwrap();
}

/// The program ends at any moment of giving the name and of the first steps after it.
#[test]
fn a_crash_gives_nobody_another_name() {
    let moments = [
        "write down the names here",
        "write the journal",
        "record a download",
        "close a line of the journal",
    ];
    for at in moments {
        for nth in 1..=3 {
            let mut world = with_a_file(16);
            let (one, first) = world.put(ROOT, "a.txt");
            let (two, second) = world.put(ROOT, "a.txt");
            let has_crashed = crash_at(&mut world, at, nth);
            assert!(has_crashed || nth > 1, "{at} {nth}");
            let worker = world.sync();
            assert_eq!(world.names(), ["a (2).txt", "a.txt", "keep"], "{at} {nth}");
            assert_eq!(world.read("a.txt"), Some(first), "{at} {nth}");
            assert_eq!(world.read("a (2).txt"), Some(second), "{at} {nth}");
            for id in [&one, &two] {
                assert_eq!(called(&world, id), "a.txt", "{at} {nth}");
            }
            assert_eq!(world.fake.cloud().uploads, 0, "{at} {nth}");
            assert!(worker.view.issues.is_empty(), "{at} {nth}");
        }
    }
}

/// The number is also kept while the file is in the trash, and nobody else's file is taken for it.
#[test]
fn a_numbered_file_comes_back_from_the_trash_as_what_it_was() {
    let mut world = googles(17).on_demand();
    world.put(ROOT, "keep");
    let (one, _) = world.put(ROOT, "a.txt");
    let (two, _) = world.put(ROOT, "a.txt");
    let mut worker = world.sync();
    let away = take_away(&world, "a (2).txt");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &two));
    fs::rename(&away, world.path("a (2).txt")).unwrap();
    world.sync_with(&mut worker);
    assert!(is_there(&world, &one) && is_there(&world, &two));
    assert_eq!(called(&world, &two), "a.txt");
    assert_eq!(world.names(), ["a (2).txt", "a.txt", "keep"]);
    world.agree().unwrap();
}

/// A place where the drive has the name already is refused there: the file stays here, and the user is told.
#[test]
fn a_numbered_file_moved_to_another_of_its_name_stays_and_is_told() {
    let (mut world, [_, (two, second)], mut worker) = with_two_of_a_name(18);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "a.txt");
    world.sync_with(&mut worker);
    fs::rename(world.path("a (2).txt"), world.path("d/a (2).txt")).unwrap();
    sync_past_the_feed(&mut world, &mut worker);
    assert_eq!(world.read("d/a (2).txt"), Some(second));
    assert_eq!(world.fake.cloud().nodes[&two].parent, ROOT);
    assert_eq!(told(&worker), [(Group::RenameHere, two.clone())]);
    let detail = worker.view.issues[0].detail.as_deref().unwrap();
    assert!(detail.contains("\u{201c}a.txt\u{201d}"), "{detail}");
    // Another name is the way out.
    fs::rename(world.path("d/a (2).txt"), world.path("d/b.txt")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(called(&world, &two), "b.txt");
    assert_eq!(world.fake.cloud().nodes[&two].parent, folder);
    world.agree().unwrap();
}

/// Only a numbered file has the name there: the user sees none of that name here, so it is told which one it is.
#[test]
fn a_new_file_with_the_drives_name_of_a_numbered_one_names_that_one() {
    let (mut world, [(one, _), (two, second)], mut worker) = with_two_of_a_name(320);
    world.fake.cloud().remove(&one);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a (2).txt", "keep"]);
    let mine = world.write("a.txt");
    sync_past_the_feed(&mut world, &mut worker);
    assert_eq!(world.read("a.txt"), Some(mine));
    assert_eq!(world.read("a (2).txt"), Some(second));
    assert_eq!(called(&world, &two), "a.txt");
    let issue = &worker.view.issues[0];
    assert_eq!(
        (issue.group, issue.path.as_path()),
        (Group::RenameHere, Path::new("a.txt"))
    );
    let detail = issue.detail.as_deref().unwrap();
    assert!(detail.contains("\u{201c}a (2).txt\u{201d}"), "{detail}");
    // Another name for either is the way out.
    fs::rename(world.path("a (2).txt"), world.path("b.txt")).unwrap();
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(called(&world, &two), "b.txt");
    world.agree().unwrap();
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
}

/// What is told of a numbered file goes by its name here: under the drive's the user would look at another one.
#[test]
fn a_numbered_file_is_told_of_under_its_name_here() {
    let (mut world, [_, (two, _)], mut worker) = with_two_of_a_name(321);
    world.write("a (2).txt");
    let theirs = world.user.borrow_mut().new_content();
    let (fake, item) = (world.fake.clone(), two.clone());
    at_step("the drive looked at the file", move || {
        fake.cloud().edit(&item, theirs);
    });
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(told(&worker), [(Group::Overtaken, two)]);
    assert_eq!(worker.view.issues[0].path, Path::new("a (2).txt"));
}

/// While a numbered file is in our trash its number is nobody else's: neither has to get another name when it is back.
#[test]
fn the_number_of_a_file_in_the_trash_is_not_given_again() {
    let mut world = googles(322).on_demand();
    world.put(ROOT, "keep");
    world.put(ROOT, "a.txt");
    let (two, second) = world.put(ROOT, "a.txt");
    let mut worker = world.sync();
    let away = take_away(&world, "a (2).txt");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &two));
    let (three, third) = world.put(ROOT, "a.txt");
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a (3).txt", "a.txt", "keep"]);
    fs::rename(&away, world.path("a (2).txt")).unwrap();
    world.sync_with(&mut worker);
    assert!(is_there(&world, &two) && is_there(&world, &three));
    let names = ["a (2).txt", "a (3).txt", "a.txt", "keep"];
    assert_eq!(world.names(), names);
    world.agree().unwrap();
    for (name, number) in [("a (2).txt", second), ("a (3).txt", third)] {
        let bytes = world.plain().unwrap().read(&world.path(name)).unwrap();
        assert_eq!(number_of(&bytes), Some(number), "{name}");
    }
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// A numbered file is moved here to where the drive gets one that is really called so. It gets a conflict name, and the
/// drive one made from its own name there, wherever the program ends meanwhile.
#[test]
fn a_conflict_name_tells_the_drive_nothing_of_a_number() {
    let moments = [
        "",
        "move something there",
        "write down a name here",
        "record a step",
    ];
    for at in moments {
        let (mut world, [_, (two, second)], mut worker) = with_two_of_a_name(323);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.sync_with(&mut worker);
        fs::rename(world.path("a (2).txt"), world.path("d/a (2).txt")).unwrap();
        let (real, theirs) = world.put(&folder, "a (2).txt");
        if at.is_empty() {
            world.sync_with(&mut worker);
        } else {
            drop(worker);
            let has_crashed = crash_at(&mut world, at, 1);
            assert!(has_crashed || at == "record a step", "{at}");
            worker = world.sync();
        }
        assert!(
            worker.view.issues.is_empty(),
            "{at}: {:?}",
            worker.view.issues
        );
        assert_eq!(world.fake.cloud().nodes[&two].parent, folder, "{at}");
        let own = called(&world, &two);
        assert!(own.starts_with("a (conflict, "), "{at}: {own}");
        assert_eq!(called(&world, &real), "a (2).txt", "{at}");
        assert_eq!(world.read("d/a (2).txt"), Some(theirs), "{at}");
        let here = world.names();
        let mut conflicts = here.iter().filter(|name| name.contains("(conflict, "));
        let conflict = conflicts.next().unwrap();
        assert_eq!(world.read(conflict), Some(second), "{at}");
        assert_eq!(conflicts.next(), None, "{at}");
        if at.is_empty() {
            assert!(conflict.starts_with("d/a (2) (conflict, "), "{conflict}");
        }
        world.agree().unwrap();
        assert_eq!(world.fake.cloud().uploads, 0, "{at}");
        // Nothing of it is left to do.
        world.sync_with(&mut worker);
        assert_eq!((world.names(), called(&world, &two)), (here, own), "{at}");
    }
}

/// A folder comes with the name of a file that is synced. Folders keep their names, so the file here gives way, and stays
/// what it is; also when the program ends in between, and when the file cannot be renamed at first.
#[test]
fn a_file_gives_way_to_a_folder_of_its_name() {
    let moments = [
        "",
        "refused",
        "write down the names here",
        "record a step",
        "write the journal",
    ];
    for at in moments {
        let mut world = with_a_file(324);
        let (id, number) = world.put(ROOT, "x");
        let mut worker = world.sync();
        let folder = world.fake.cloud().add(ROOT, "x", None);
        let (_, inside) = world.put(&folder, "in");
        match at {
            "" => world.sync_with(&mut worker),
            "refused" => {
                world.feed();
                refuse(&["rename an item"]);
                drop(worker.cycle());
                unhook();
                assert_eq!(world.read("x"), Some(number), "it is where it was");
                *world.now.lock().unwrap() += 25 * 3600;
                world.sync_with(&mut worker);
            }
            at => {
                drop(worker);
                assert!(crash_at(&mut world, at, 1), "{at}");
                worker = world.sync();
            }
        }
        let mut names = world.names();
        names.sort();
        assert_eq!(names, ["keep", "x", "x (2)", "x/in"], "{at}");
        assert_eq!(world.read("x (2)"), Some(number), "{at}");
        assert_eq!(world.read("x/in"), Some(inside), "{at}");
        assert_eq!(called(&world, &id), "x", "{at}");
        assert_eq!(world.fake.cloud().uploads, 0, "{at}");
        assert!(
            worker.view.issues.is_empty(),
            "{at}: {:?}",
            worker.view.issues
        );
        world.agree().unwrap();
        world.check().unwrap();
    }
}

/// Where nothing goes to the drive the names are given all the same, and stay.
#[test]
fn files_of_one_name_come_to_a_folder_that_only_downloads() {
    let mut world = World::google(325);
    world.put(ROOT, "keep");
    let (one, first) = world.put(ROOT, "a.txt");
    let (two, second) = world.put(ROOT, "a.txt");
    let mut worker = world.sync();
    assert_eq!(world.names(), ["a (2).txt", "a.txt", "keep"]);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    world.agree().unwrap();
    // The drive's changes find each, and the one that is left keeps its number.
    let newer = world.user.borrow_mut().new_content();
    world.fake.cloud().edit(&two, newer);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a.txt"), Some(first));
    assert_eq!(world.read("a (2).txt"), Some(newer));
    world.fake.cloud().remove(&one);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a (2).txt", "keep"]);
    world.agree().unwrap();
    let cloud = world.fake.cloud();
    assert_eq!(cloud.uploads, 0);
    assert!(cloud.nodes[&two].history.contains(&second));
}

/// Names that differ only in capitals are one on Windows' and a Mac's disks, and two on Linux'.
#[test]
fn names_that_the_disk_takes_for_one_come_as_it_can_have_them() {
    let mut world = with_a_file(326);
    let (one, first) = world.put(ROOT, "a.txt");
    let (two, second) = world.put(ROOT, "A.txt");
    let mut worker = world.sync();
    let is_one = world.path("KEEP").exists();
    let other = if is_one { "A (2).txt" } else { "A.txt" };
    let mut expected = ["a.txt", other, "keep"];
    expected.sort_unstable();
    assert_eq!(world.names(), expected);
    assert_eq!(world.read("a.txt"), Some(first));
    assert_eq!(world.read(other), Some(second));
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    world.agree().unwrap();
    // An edit goes to its own item, and none of the names there changes.
    let mine = world.write(other);
    world.sync_with(&mut worker);
    {
        let cloud = world.fake.cloud();
        assert_eq!(cloud.nodes[&two].content, Some(mine));
        assert_eq!(cloud.nodes[&one].content, Some(first));
    }
    assert_eq!(called(&world, &one), "a.txt");
    assert_eq!(called(&world, &two), "A.txt");
    world.agree().unwrap();
}

#[test]
fn a_version_overtaken_in_the_same_moment_is_told_until_it_was_read() {
    let mut world = googles(12);
    let (id, _) = world.put(ROOT, "file");
    let mut worker = world.sync();
    let mine = world.write("file");
    let theirs = world.user.borrow_mut().new_content();
    let (fake, item) = (world.fake.clone(), id.clone());
    at_step("the drive looked at the file", move || {
        fake.cloud().edit(&item, theirs);
    });
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(told(&worker), [(Group::Overtaken, id.clone())]);
    let cloud = world.fake.cloud();
    assert_eq!(cloud.nodes[&id].content, Some(mine));
    assert!(cloud.nodes[&id].history.contains(&theirs));
    drop(cloud);
    assert_eq!(
        world.database.store().uploads(world.root).unwrap(),
        [] as [String; 0]
    );

    // Another group's answer says nothing of it.
    worker.note(Message::Dismiss(Group::ChangedInTrash, i64::MAX));
    world.sync_with(&mut worker);
    assert_eq!(told(&worker).len(), 1);
    worker.note(Message::Dismiss(Group::Overtaken, i64::MAX));
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), []);
}

/// The question is written down before the base has the new version, so no crash forgets it.
#[test]
fn who_was_overtaken_is_asked_after_a_crash_too() {
    quiet_crashes();
    for at in ["record what was changed there", "end what may be overtaken"] {
        let mut world = googles(13);
        let (id, _) = world.put(ROOT, "file");
        world.sync();
        world.write("file");
        let theirs = world.user.borrow_mut().new_content();
        world.feed();
        let (fake, item) = (world.fake.clone(), id.clone());
        let mut is_edited = false;
        let mut worker = world.worker();
        crate::STEPS.set(Some(Box::new(move |what| {
            if what == "the drive looked at the file" && !is_edited {
                is_edited = true;
                fake.cloud().edit(&item, theirs);
            }
            if what == at {
                resume_unwind(Box::new(Crashed(what)));
            }
            Ok(())
        })));
        let crashed = (0..5).any(|_| {
            world.feed();
            catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err()
        });
        unhook();
        assert!(crashed, "{at} never came");
        drop(worker);
        world.restart();
        let worker = world.sync();
        assert_eq!(told(&worker), [(Group::Overtaken, id)], "{at}");
    }
}

/// Between the look into a folder and the request that puts it into the trash somebody adds a file.
#[test]
fn a_folder_that_took_something_along_comes_out_of_the_trash() {
    for is_behind in [false, true] {
        let mut world = with_a_file(14);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.put(&folder, "old");
        let mut worker = world.sync();
        world.delete("d");
        let new = world.user.borrow_mut().new_content();
        world.fake.cloud().is_behind = is_behind;
        let (fake, parent) = (world.fake.clone(), folder.clone());
        // The first look is for the file in it, the second for the folder.
        let mut looks = 0;
        crate::STEPS.set(Some(Box::new(move |what| {
            looks += usize::from(what == "the drive looked into the folder");
            if what == "the drive looked into the folder" && looks == 2 {
                fake.cloud().add(&parent, "new", Some(new));
            }
            Ok(())
        })));
        world.sync_with(&mut worker);
        unhook();
        assert_eq!(world.read("d/new"), Some(new), "{is_behind}");
        assert!(is_there(&world, &folder));
        assert!(!here(&world, "d/old"));
        let was_told = worker
            .view
            .activity
            .iter()
            .any(|one| one.what == Done::Kept);
        assert_eq!(was_told, is_behind, "found by the feed alone");
        world.agree().unwrap();
        world.check().unwrap();
    }
}

/// The folder above went to the trash too, so nothing can be taken out.
#[test]
fn what_went_along_and_cannot_come_back_is_told() {
    let mut world = with_a_file(15);
    let top = world.fake.cloud().add(ROOT, "top", None);
    let folder = world.fake.cloud().add(&top, "d", None);
    world.put(&top, "stays");
    let mut worker = world.sync();
    world.delete("top/d");
    let new = world.user.borrow_mut().new_content();
    let fake = world.fake.clone();
    let mut step = 0;
    let at = Rc::new(RefCell::new(String::new()));
    let (added, above) = (Rc::clone(&at), top.clone());
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "the drive looked into the folder" && step == 0 {
            step = 1;
            *added.borrow_mut() = fake.cloud().add(&folder, "new", Some(new));
        } else if what == "the drive did it" && step == 1 {
            step = 2;
            fake.cloud().remove(&above);
        }
        Ok(())
    })));
    world.sync_with(&mut worker);
    unhook();
    let id = at.borrow().clone();
    assert!(
        told(&worker).contains(&(Group::TookAlong, id)),
        "{:?}",
        told(&worker)
    );
    is_told_of_google(&world.fake.cloud(), &worker.issues.list()).unwrap();
}

/// The answer to a request for the trash was lost. It is asked again, and nothing goes twice.
#[test]
fn a_folder_whose_way_to_the_trash_nobody_heard_of_comes_to_its_end() {
    quiet_crashes();
    for at in [
        "write down what goes to the trash there",
        "put something into the trash there",
        "the drive did it",
        "record what went to the trash there",
        "record what was changed there",
    ] {
        for nth in 1..=3 {
            let mut world = with_a_file(16);
            let folder = world.fake.cloud().add(ROOT, "d", None);
            world.put(&folder, "a");
            world.put(&folder, "b");
            world.sync();
            world.delete("d");
            world.feed();
            let mut worker = world.worker();
            let mut met = 0;
            crate::STEPS.set(Some(Box::new(move |what| {
                met += usize::from(what == at);
                if what == at && met == nth {
                    resume_unwind(Box::new(Crashed(what)));
                }
                Ok(())
            })));
            for _ in 0..5 {
                world.feed();
                if catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err() {
                    break;
                }
            }
            unhook();
            drop(worker);
            world.restart();
            let mut worker = world.sync();
            world.agree().unwrap();
            world.check().unwrap();
            // What had not gone yet came again: a cycle that did not end proves no deletion. Then the user
            // deletes it once more.
            if world.path("d").exists() {
                world.delete("d");
                world.sync_with(&mut worker);
            }
            assert_eq!(world.fake.cloud().nodes.len(), 1, "{at} {nth}");
            assert_eq!(world.names(), ["keep"]);
            assert_eq!(told(&worker), []);
            world.check().unwrap();
        }
    }
}

/// While its files went to the trash one after the other, the user put the folder back.
#[test]
fn what_is_put_back_here_after_it_went_to_the_trash_there_is_new() {
    let mut world = with_a_file(17);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, number) = world.put(&folder, "a");
    let mut worker = world.sync();
    let away = world.dir.path().join("home/away");
    fs::rename(world.path("d"), &away).unwrap();
    world.user.borrow_mut().let_go.insert(number);
    let (back, new) = (world.path("d"), world.fake.clone());
    let mut met = 0;
    let other = world.user.borrow_mut().new_content();
    crate::STEPS.set(Some(Box::new(move |what| {
        met += usize::from(what == "the drive did it");
        if what == "the drive did it" && met == 1 {
            // Something new keeps the folder there, and the user has it again.
            new.cloud().add(&folder, "other", Some(other));
            fs::rename(&away, &back).unwrap();
        }
        Ok(())
    })));
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(world.read("d/a"), Some(number));
    assert_eq!(world.read("d/other"), Some(other));
    world.agree().unwrap();
}

/// The user takes `path` away, and can bring it back.
pub(super) fn take_away(world: &World, path: &str) -> PathBuf {
    let away = world.dir.path().join("home/away");
    let path = world.path(path);
    let numbers = world.user.borrow().numbers(&path).unwrap();
    world.user.borrow_mut().let_go.extend(numbers);
    fs::rename(path, &away).unwrap();
    away
}

/// Cycles until the step `at` comes for the `nth` time, where the program ends; whether it came.
pub(super) fn crash_at(world: &mut World, at: &'static str, nth: usize) -> bool {
    quiet_crashes();
    world.feed();
    let mut worker = world.worker();
    let mut met = 0;
    crate::STEPS.set(Some(Box::new(move |what| {
        met += usize::from(what == at);
        if what == at && met == nth {
            resume_unwind(Box::new(Crashed(what)));
        }
        Ok(())
    })));
    let crashed = (0..5).any(|_| {
        world.feed();
        catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err()
    });
    unhook();
    drop(worker);
    world.restart();
    crashed
}

/// A folder with a file and the document "Plan", which went to the trash with an answer, and where the user
/// has the folder now; the folder's and the document's ids.
fn with_a_folder_in_the_trash(seed: u64) -> (World, PathBuf, String, String) {
    let mut world = with_a_file(seed);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "file");
    let id = document(&world, &folder, "Plan");
    let mut worker = world.sync();
    let away = take_away(&world, "d");
    world.sync_with(&mut worker);
    answer(&world, &id, LinkAnswer::Trash);
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 1);
    (world, away, folder, id)
}

/// Google takes nothing out of a folder that is in the trash, or puts it somewhere else.
#[test]
fn a_folder_that_comes_back_brings_its_documents_back() {
    for comes_out_alone in [false, true] {
        let (mut world, away, folder, id) = with_a_folder_in_the_trash(19);
        world.fake.cloud().comes_out_alone = comes_out_alone;
        fs::rename(&away, world.path("d")).unwrap();
        let worker = world.sync();
        assert!(is_there(&world, &id) && is_there(&world, &folder));
        assert_eq!(world.fake.cloud().nodes[&id].parent, folder);
        assert_eq!(world.names(), ["d", "d/Plan.html", "d/file", "keep"]);
        assert_eq!(told(&worker), [(Group::Documents, id)]);
        world.agree().unwrap();
        world.check().unwrap();
    }
}

#[test]
fn a_folder_that_comes_back_does_so_after_a_crash_too() {
    for at in [
        "take a folder out of the trash there",
        "take a document out of the trash there",
        "the drive did it",
        "record what was changed there",
        "record a round",
    ] {
        for nth in 1..=3 {
            let (mut world, away, _, id) = with_a_folder_in_the_trash(20);
            fs::rename(&away, world.path("d")).unwrap();
            crash_at(&mut world, at, nth);
            let worker = world.sync();
            assert!(is_there(&world, &id), "{at} {nth}");
            assert_eq!(told(&worker), [(Group::Documents, id)], "{at} {nth}");
            world.agree().unwrap();
        }
    }
}

/// The change feed tells of the trashing before its answer was recorded, or in its place.
#[test]
fn a_page_brings_its_document_back_when_nobody_heard_that_it_went() {
    for at in ["the drive did it", "record what was changed there"] {
        let mut world = with_a_file(21);
        let id = document(&world, ROOT, "Plan");
        let mut worker = world.sync();
        let away = take_away(&world, "Plan.html");
        world.sync_with(&mut worker);
        drop(worker);
        answer(&world, &id, LinkAnswer::Trash);
        assert!(crash_at(&mut world, at, 1), "{at}");
        assert!(!is_there(&world, &id));
        fs::rename(&away, world.path("Plan.html")).unwrap();
        let worker = world.sync();
        assert!(is_there(&world, &id), "{at}");
        assert_eq!(told(&worker), [(Group::Documents, id)], "{at}");
        world.agree().unwrap();
    }
}

/// The user lets a document go, and nobody hears what came of the request. When it never arrived, the word still holds. When the
/// document went and somebody took it out again, the word was about what it was before: the user is asked anew.
#[test]
fn a_word_for_a_document_holds_until_it_was_in_the_trash_once() {
    for has_arrived in [false, true] {
        let mut world = with_a_file(52);
        let id = document(&world, ROOT, "Plan");
        let mut worker = world.sync();
        fs::remove_file(world.path("Plan.html")).unwrap();
        world.sync_with(&mut worker);
        answer(&world, &id, LinkAnswer::Trash);
        let fake = world.fake.clone();
        at_step("put something into the trash there", move || {
            let mood = if has_arrived {
                Mood::Unheard
            } else {
                Mood::Offline
            };
            fake.cloud().moods = vec![mood];
        });
        let offline = Err(Halt::Drive(DriveError::Offline));
        while worker.cycle() != offline {
            world.feed();
        }
        unhook();
        assert_eq!(is_there(&world, &id), !has_arrived);
        if has_arrived {
            assert!(world.fake.cloud().bring_back(&id));
        }
        world.sync_with(&mut worker);
        assert_eq!(is_there(&world, &id), has_arrived);
        let asked = has_arrived.then(|| (Group::LinkDeleted, id.clone()));
        assert_eq!(told(&worker), Vec::from_iter(asked));

        // And the new word is a word like the first.
        answer(&world, &id, LinkAnswer::Trash);
        world.sync_with(&mut worker);
        assert!(!is_there(&world, &id));
        assert_eq!(told(&worker), []);
        world.check().unwrap();
    }
}

/// What was only about to go is not put into the trash without a new plan.
#[test]
fn what_was_about_to_go_stays_when_it_is_wanted_again() {
    for is_renamed_there in [false, true] {
        let mut world = with_a_file(22);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (file, number) = world.put(&folder, "file");
        world.sync();
        let away = take_away(&world, "d");
        // The file goes first.
        let at = "put something into the trash there";
        assert!(crash_at(&mut world, at, 1));
        let asked = world.database.store().tree(world.drive).asked_trash();
        assert_eq!(asked.unwrap().len(), 1);
        if is_renamed_there {
            world.fake.cloud().relocate(&file, ROOT, "saved");
        } else {
            fs::rename(&away, world.path("d")).unwrap();
        }
        world.sync();
        let asked = world.database.store().tree(world.drive).asked_trash();
        assert_eq!(asked.unwrap(), [] as [asya_drive_state::RemoteItem; 0]);
        assert!(is_there(&world, &file), "{is_renamed_there}");
        let path = if is_renamed_there { "saved" } else { "d/file" };
        assert_eq!(world.read(path), Some(number));
        world.agree().unwrap();
        world.check().unwrap();
    }
}

/// Somebody else put the document into the trash. A copy of its page says so, and brings it back only when
/// the user asks for that.
#[test]
fn a_copy_of_the_page_of_a_trashed_document_is_told_and_can_bring_it_back() {
    let mut world = with_a_file(23);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    world.fake.cloud().remove(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["copy.html", "keep"]);
    let in_trash = [(Group::LinkInTrash, id.clone())];
    assert_eq!(told(&worker), in_trash);
    assert_eq!(worker.view.issues[0].detail, None, "nobody asked for it");
    worker.note(Message::Retry);
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), in_trash);
    assert!(!is_there(&world, &id));

    assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 1);
    world.sync_with(&mut worker);
    assert!(is_there(&world, &id) && here(&world, "Plan.html"));
    let both = [(Group::Documents, id), (Group::LinkCopy, String::new())];
    assert_eq!(told(&worker), both);
    assert!(world.shared.desk().wanted.is_empty());
}

/// Also while the page itself stays, because the user changed it and changes only come from the drive.
#[test]
fn a_copy_beside_a_changed_page_is_told_while_only_downloading() {
    let mut world = with_a_file(27);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    drop(worker);
    world.two_way = false;
    world.write("Plan.html");
    world.fake.cloud().remove(&id);
    let mut worker = world.sync();
    for _ in 0..2 {
        assert!(here(&world, "Plan.html") && here(&world, "copy.html"));
        assert!(told(&worker).contains(&(Group::LinkInTrash, id.clone())));
        world.sync_with(&mut worker);
    }
}

/// The document's folder was put into the trash by somebody else, who may have had a reason.
#[test]
fn a_document_in_somebody_elses_trashed_folder_is_told_until_it_is_back() {
    for comes_out_alone in [false, true] {
        let mut world = with_a_file(24);
        world.fake.cloud().comes_out_alone = comes_out_alone;
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.put(&folder, "stays");
        let id = document(&world, &folder, "Plan");
        let mut worker = world.sync();
        let away = take_away(&world, "d/Plan.html");
        world.sync_with(&mut worker);
        answer(&world, &id, LinkAnswer::Trash);
        world.sync_with(&mut worker);
        world.fake.cloud().remove(&folder);
        world.sync_with(&mut worker);
        fs::rename(&away, world.path("Plan.html")).unwrap();
        // It is not even asked for: some drives would put it somewhere else, without its folder.
        let ended = world.fake.cloud().ended;
        world.sync_with(&mut worker);
        for _ in 0..2 {
            assert_eq!(told(&worker), [(Group::LinkInTrash, id.clone())]);
            // With one the window would not offer to restore it.
            assert_eq!(worker.view.issues[0].detail, None, "nobody asked for it");
            assert_eq!(world.fake.cloud().ended, ended);
            assert!(!is_there(&world, &id) && !is_there(&world, &folder));
            *world.now.lock().unwrap() += 2 * 24 * 3600;
            world.sync_with(&mut worker);
        }
        // The user asks for it: then the folder comes out too.
        assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 1);
        world.sync_with(&mut worker);
        assert!(is_there(&world, &id) && is_there(&world, &folder));
        assert!(here(&world, "d/Plan.html") && here(&world, "d/stays"));
        assert!(
            !told(&worker)
                .iter()
                .any(|(group, _)| *group == Group::LinkInTrash)
        );
    }
}

#[test]
fn a_page_whose_document_is_gone_for_good_says_so() {
    let mut world = with_a_file(25);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    let detail = |worker: &Worker<Fake>| {
        let mut issues = worker.view.issues.iter();
        let copy = issues.find(|issue| issue.group == Group::LinkCopy);
        copy.unwrap().detail.clone()
    };
    assert_eq!(detail(&worker), None);
    world.fake.cloud().lose(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["copy.html", "keep"]);
    assert!(detail(&worker).is_some());
}

/// The folder is here again while its many files go to the trash one after the other.
#[test]
fn a_folder_put_back_during_its_deletion_keeps_what_did_not_go_yet() {
    let mut world = with_a_file(26);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    for name in 0..30 {
        world.put(&folder, &format!("{name:02}"));
    }
    // Else it would be asked whether so many are to go.
    for name in 0..10 {
        world.put(ROOT, &format!("stays {name}"));
    }
    let mut worker = world.sync();
    let whole = world.map();
    let away = take_away(&world, "d");
    let back = world.path("d");
    let mut met = 0;
    crate::STEPS.set(Some(Box::new(move |what| {
        met += usize::from(what == "the drive did it");
        if what == "the drive did it" && met == 11 {
            fs::rename(&away, &back).unwrap();
        }
        Ok(())
    })));
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(world.map(), whole);
    world.agree().unwrap();
    let cloud = world.fake.cloud();
    assert!(cloud.nodes.contains_key(&folder));
    assert!(
        (11..=16).contains(&cloud.trash.len()),
        "{}",
        cloud.trash.len()
    );
}

#[test]
fn a_large_folder_goes_to_the_trash_whole() {
    let mut world = with_a_file(27);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let below = world.fake.cloud().add(&folder, "e", None);
    for name in 0..20 {
        let parent = if name < 5 { &folder } else { &below };
        world.put(parent, &format!("{name:02}"));
    }
    for name in 0..5 {
        world.put(ROOT, &format!("stays {name}"));
    }
    let mut worker = world.sync();
    world.delete("d");
    world.sync_with(&mut worker);
    let cloud = world.fake.cloud();
    assert_eq!((cloud.nodes.len(), cloud.trash.len()), (6, 22));
    assert!(cloud.trash.values().all(|(_, by_itself)| *by_itself));
    drop(cloud);
    assert_eq!(told(&worker), []);
    world.check().unwrap();
}

/// The base has the new version already, by the plan or by the change feed, and nobody was asked whom it
/// overtook.
#[test]
fn who_was_overtaken_is_asked_when_the_base_knows_the_version_already() {
    let mut world = googles(28);
    let (id, _) = world.put(ROOT, "file");
    world.sync();
    world.write("file");
    let theirs = world.user.borrow_mut().new_content();
    quiet_crashes();
    let mut worker = world.worker();
    let (fake, item) = (world.fake.clone(), id.clone());
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "the drive looked at the file" {
            fake.cloud().edit(&item, theirs);
        }
        if what == "the drive did it" {
            resume_unwind(Box::new(Crashed(what)));
        }
        Ok(())
    })));
    assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
    unhook();
    drop(worker);
    world.restart();
    world.feed();
    {
        let mut store = world.database.store();
        let item = store
            .tree(world.drive)
            .item(&item_id(&id))
            .unwrap()
            .unwrap();
        let local = store
            .base_item(world.root, &item.id)
            .unwrap()
            .unwrap()
            .local;
        let kind = asya_drive_state::BaseKind::File;
        let facts = crate::send::facts_of(&item, kind, local, item.hash.clone());
        let update = asya_drive_state::BaseUpdate {
            id: Some(item.id),
            facts: Some(facts),
            ..asya_drive_state::BaseUpdate::default()
        };
        store.update_base(world.root, &update).unwrap();
    }
    let worker = world.sync();
    assert_eq!(told(&worker), [(Group::Overtaken, id)]);
}

/// Google says the same of what was deleted for good and of what this account may not see any more.
#[test]
fn what_the_drive_does_not_show_any_more_stays_here() {
    for two_way in [false, true] {
        let mut world = with_a_file(29);
        world.two_way = two_way;
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (id, number) = world.put(&folder, "file");
        let (other, _) = world.put(&folder, "other");
        let mut worker = world.sync();
        world.fake.cloud().lose(&id);
        world.sync_with(&mut worker);
        assert_eq!(world.read("d/file"), Some(number));
        assert_eq!(told(&worker), [(Group::LeftDrive, id.clone())]);
        assert!(worker.view.issues[0].detail.is_some());
        assert!(world.trashed().is_empty());

        // What its trash had is deleted, and goes here too, but not what is lost with it.
        world.fake.cloud().remove(&folder);
        world.feed();
        world.fake.cloud().purge(&other);
        world.sync_with(&mut worker);
        assert_eq!(world.names(), ["d", "d/file", "keep"]);
        assert_eq!(world.fake.cloud().uploads, 0);

        // Deleted here as well, it is over.
        world.delete("d/file");
        world.sync_with(&mut worker);
        assert_eq!(told(&worker), []);
        let base = world.database.store().base_item(world.root, &item_id(&id));
        assert!(base.unwrap().is_none());
    }
}

/// Somebody saved the file in the moment it went to the trash, and nobody heard the answer; the next
/// question has none either.
#[test]
fn what_was_changed_in_the_last_moment_comes_out_of_the_trash_later_too() {
    let mut world = with_a_file(30);
    let (id, _) = world.put(ROOT, "file");
    world.sync();
    world.delete("file");
    assert!(crash_at(&mut world, "the drive did it", 1));
    let theirs = world.user.borrow_mut().new_content();
    {
        let mut cloud = world.fake.cloud();
        cloud.ever.insert(theirs);
        let (node, _) = cloud.trash.get_mut(&id).unwrap();
        node.content = Some(theirs);
        node.history.push(theirs);
        cloud.moods = vec![Mood::Fails];
    }
    world.sync();
    assert!(is_there(&world, &id));
    assert_eq!(world.read("file"), Some(theirs));
    world.agree().unwrap();
}

/// Two files of one name: that one is deleted says nothing of the other.
#[test]
fn another_file_of_the_same_name_is_not_taken_for_the_deleted_one() {
    for is_trashed_by_us in [false, true] {
        let mut world = with_a_file(31);
        let (one, number) = world.put(ROOT, "a");
        world.sync();
        world.delete("a");
        if is_trashed_by_us {
            assert!(crash_at(&mut world, "record what was changed there", 1));
        } else {
            world.fake.cloud().remove(&one);
        }
        let other = world.fake.cloud().add(ROOT, "a", Some(number));
        world.sync();
        assert!(!is_there(&world, &one));
        assert!(is_there(&world, &other), "{is_trashed_by_us}");
        assert_eq!(world.read("a"), Some(number));
        world.agree().unwrap();
    }
}

/// Somebody empties the trash before this computer has done what the trashing asks for.
#[test]
fn what_was_in_the_trash_is_deleted_also_when_it_is_emptied() {
    for two_way in [false, true] {
        let mut world = with_a_file(32);
        world.two_way = two_way;
        let (id, _) = world.put(ROOT, "file");
        let doc = document(&world, ROOT, "Plan");
        let mut worker = world.sync();
        for one in [&id, &doc] {
            world.fake.cloud().remove(one);
        }
        world.feed();
        for one in [&id, &doc] {
            world.fake.cloud().purge(one);
        }
        world.feed();
        let is_in_trash = {
            let store = world.database.store();
            store.tree(world.drive).is_in_trash(&item_id(&id)).unwrap()
        };
        assert!(!is_in_trash);
        world.sync_with(&mut worker);
        assert_eq!(world.names(), ["keep"]);
        assert_eq!(told(&worker), []);
        world.check().unwrap();
    }
}

#[test]
fn a_safety_stop_stays_when_the_trash_is_emptied() {
    let mut world = googles(33);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..6)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for id in &ids[..4] {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.files.len(), 4);
    for id in &ids[..4] {
        world.fake.cloud().purge(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let still = worker.view.stop.clone().unwrap();
    assert_eq!((still.id, still.files.len()), (stop.id, 4));
    assert_eq!(told(&worker), []);
    assert_eq!(world.names().len(), 6);
    let answered = world.shared.desk().answer(stop.id, Verdict::Delete);
    assert_eq!(answered, Answered::Accepted);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["f4", "f5"]);
}

/// Nothing tells that a document left the trash for good, after a full listing. The drive says so when it is asked for it,
/// and then the user is told that at once, and not that it is in the trash.
#[test]
fn a_document_that_is_gone_for_good_is_told_so_as_soon_as_the_drive_is_asked() {
    for (seed, by_word) in [(742, false), (743, true)] {
        let mut world = with_a_file(seed);
        let id = document(&world, ROOT, "Plan");
        let mut worker = world.sync();
        let away = if by_word {
            // Somebody else puts the document there, and a copy of its page stays here.
            fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
            world.sync_with(&mut worker);
            world.fake.cloud().remove(&id);
            None
        } else {
            let away = take_away(&world, "Plan.html");
            world.sync_with(&mut worker);
            answer(&world, &id, LinkAnswer::Trash);
            Some(away)
        };
        world.sync_with(&mut worker);
        assert!(world.fake.cloud().trash.contains_key(&id));
        world.fake.cloud().purge(&id);
        world.resync(ResyncKind::ApplyDifferences);
        world.sync_with(&mut worker);
        match away {
            Some(away) => fs::rename(&away, world.path("Plan.html")).unwrap(),
            None => assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 1),
        }
        world.sync_with(&mut worker);
        let gone = (worker.view.issues.iter()).filter(|issue| issue.group == Group::LinkCopy);
        assert!(gone.clone().count() == 1 && gone.clone().all(|issue| issue.detail.is_some()));
        assert!(
            told(&worker)
                .iter()
                .all(|(group, _)| *group != Group::LinkInTrash)
        );
        let store = world.database.store();
        assert!(!store.tree(world.drive).is_in_trash(&item_id(&id)).unwrap());
    }
}

/// A plan made without the answer would make another folder of the name.
#[test]
fn a_folder_that_comes_back_is_not_made_anew_when_an_answer_fails() {
    // The folder's answer, or the document's.
    for before in 0..2 {
        let (mut world, away, folder, id) = with_a_folder_in_the_trash(34);
        let mut moods = vec![Mood::Fails];
        moods.extend(std::iter::repeat_n(Mood::Fine, before));
        world.fake.cloud().moods = moods;
        fs::rename(&away, world.path("d")).unwrap();
        let worker = world.sync();
        let cloud = world.fake.cloud();
        let named: Vec<&String> = cloud
            .nodes
            .iter()
            .filter(|(_, node)| node.name == "d")
            .map(|(id, _)| id)
            .collect();
        assert_eq!(named, [&folder], "{before}");
        assert_eq!(cloud.nodes[&id].parent, folder);
        drop(cloud);
        assert_eq!(told(&worker), [(Group::Documents, id)], "{before}");
        world.agree().unwrap();
    }
}

/// The document's own folder, which the engine put there, stays: then the document is not asked for either.
#[test]
fn a_document_whose_folder_the_drive_does_not_give_back_stays_with_it() {
    for comes_out_alone in [false, true] {
        let (mut world, away, folder, id) = with_a_folder_in_the_trash(718);
        world.fake.cloud().comes_out_alone = comes_out_alone;
        fs::rename(away.join("Plan.html"), world.path("Plan.html")).unwrap();
        let ended = world.fake.cloud().ended;
        world.fake.cloud().moods = vec![Mood::Forbids];
        let mut worker = world.sync();
        assert_eq!(told(&worker), [(Group::LinkInTrash, id.clone())]);
        assert!(!is_there(&world, &id) && !is_there(&world, &folder));
        assert_eq!(world.fake.cloud().ended, ended);
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        assert!(is_there(&world, &id) && is_there(&world, &folder));
        // The base did not have the folder when the document came out, so the page beside it is a copy.
        assert!(here(&world, "d/Plan.html") && here(&world, "Plan.html"));
        let copy = (Group::LinkCopy, String::new());
        assert_eq!(told(&worker), [(Group::Documents, id), copy]);
    }
}

/// It is asked for again after a minute, then ever more rarely, and in between not at all.
#[test]
fn a_page_without_an_answer_does_not_keep_the_rest_from_syncing_for_ever() {
    let (mut world, away, _, id) = with_a_folder_in_the_trash(35);
    fs::rename(&away, world.path("d")).unwrap();
    let number = world.write("new");
    let mut worker = world.worker();
    for _ in 0..3 {
        for left in 0..2 {
            world.fake.cloud().moods = vec![Mood::Fails];
            world.feed();
            assert_eq!(worker.cycle(), Ok(Next::Waits));
            assert_eq!(world.fake.cloud().moods.len(), left, "one request");
            assert_eq!(world.fake.cloud().uploads, 0);
            assert_eq!(told(&worker), [(Group::LinkInTrash, id.clone())]);
        }
        *world.now.lock().unwrap() = worker.wakes.unwrap();
    }
    world.fake.cloud().moods = vec![Mood::Fails];
    world.feed();
    worker.cycle().unwrap();
    let is_new = |node: &Node| node.name == "new" && node.content == Some(number);
    assert!(world.fake.cloud().nodes.values().any(is_new));
    // It is asked for again all the same.
    *world.now.lock().unwrap() += 3600;
    world.sync_with(&mut worker);
    assert!(is_there(&world, &id));
}

#[test]
fn the_word_for_a_document_does_not_outlive_its_page() {
    let mut world = with_a_file(36);
    let id = document(&world, ROOT, "Plan");
    let mut worker = world.sync();
    fs::copy(world.path("Plan.html"), world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    world.fake.cloud().remove(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 1);
    let away = take_away(&world, "copy.html");
    world.sync_with(&mut worker);
    assert!(world.shared.desk().wanted.is_empty());
    fs::rename(&away, world.path("copy.html")).unwrap();
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    assert_eq!(told(&worker), [(Group::LinkInTrash, id.clone())]);

    // Nor is it kept for later while the root only downloads.
    assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 1);
    drop(worker);
    world.two_way = false;
    world.sync();
    assert!(world.shared.desk().wanted.is_empty());
    assert_eq!(world.shared.desk().want(vec![item_id(&id)]), 0);
    assert!(!is_there(&world, &id));
}

/// After everything had to be listed again, what the drive does not have is new here. Not so where it may
/// only have taken the access away.
#[test]
fn what_is_lost_and_was_never_listed_is_not_uploaded() {
    let mut world = with_a_file(37);
    world.sync();
    let number = synced_and_never_listed(&world, "lost", "lost");
    world.fake.cloud().nodes.remove("i77");
    let page = page("i78", "Plan");
    fs::write(world.path("Plan.html"), &page).unwrap();
    was_synced(&world, "Plan.html", "i78", &page, "c0".to_owned());
    world.resync(ResyncKind::UploadDifferences);
    let mut worker = world.sync();
    assert!(!is_resync_open(&world));
    world.sync_with(&mut worker);
    assert_eq!(world.read("lost"), Some(number));
    assert_eq!(world.fake.cloud().uploads, 0);
    let told = told(&worker);
    assert!(told.contains(&(Group::LeftDrive, "i77".to_owned())));
    assert!(!told.contains(&(Group::LeftDrive, "i78".to_owned())));
    let store = world.database.store();
    let is_known = |id: &str| {
        let item = store.base_item(world.root, &item_id(id));
        item.unwrap().is_some()
    };
    assert!(is_known("i77"));
    // Of a document only the page would be left, which is worth nothing.
    assert!(!is_known("i78"));
}
