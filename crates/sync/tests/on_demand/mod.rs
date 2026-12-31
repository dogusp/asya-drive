//! Files on demand (ARCHITECTURE §7): the plan for every rule about a file that is online only. How the
//! trees are written: `support`.

use std::collections::HashSet;

use asya_drive_sync::{
    Action, Before, Check, Choice, Hash, Identity, LocalFacts, LocalTree, Options, Plan, RemoteId,
    Side, Step, Timestamp, Version, plan,
};

use super::{
    alone, base_alone, decide, download_only, many,
    support::{Rules, base, binding, local, options, planned, remote},
    with,
};

fn on_demand() -> Options {
    with(|options| options.on_demand.on = true)
}

fn ids(numbers: &[u32]) -> HashSet<RemoteId> {
    numbers
        .iter()
        .map(|number| RemoteId::new(&number.to_string()))
        .collect()
}

/// A title, the base, the drive, the folder, and the plan.
type Case<'c> = (&'c str, &'c str, &'c str, &'c str, &'c [&'c str]);

fn check(options: &Options, cases: &[Case<'_>]) {
    for (what, before, there, here, expected) in cases {
        assert_eq!(planned(before, there, here, options), *expected, "{what}");
    }
}

/// The steps themselves, for what the lines of a plan do not say.
fn steps(before: &str, there: &str, here: &str, options: &Options) -> Vec<Step> {
    let (here, _) = local(here, 1, true);
    let there = remote(there, "root", true);
    let before = base(before, binding());
    plan(&before, &there, &here, options, &Rules::default()).steps
}

fn done(before: &str, there: &str, here: &str, options: &Options) -> Vec<String> {
    let (here, _) = local(here, 1, true);
    let there = remote(there, "root", true);
    let before = base(before, binding());
    let found = plan(&before, &there, &here, options, &Rules::default());
    let ids = found.wishes_done.iter();
    ids.map(|id| id.as_str().to_owned()).collect()
}

#[test]
fn what_is_new_there_is_shown_and_not_downloaded() {
    check(
        &on_demand(),
        &[
            (
                "new files, also in a new folder",
                "",
                "1 a=x | 2 d/ | 3 d/b=y",
                "",
                &["make here d for 2", "show 1 at a", "show 3 at d/b"],
            ),
            (
                "deleted here, edited there",
                "1 a=x !online",
                "1 a=new",
                "",
                &["show 1 at a"],
            ),
            (
                "nothing would tell its next version",
                "",
                "1 a=x !no-hash",
                "",
                &["download 1 to a"],
            ),
            (
                "it has no content of its own",
                "",
                "1 a.html=x !doc",
                "",
                &["download 1 to a.html"],
            ),
            (
                "what is here already stays, and gets the new version",
                "1 a=x",
                "1 a=new",
                "=",
                &["replace a with 1"],
            ),
        ],
    );
}

#[test]
fn an_online_only_file_follows_both_sides() {
    let deleted = "1 a=x !deleted";
    check(
        &on_demand(),
        &[
            ("nothing changed", "1 a=x !online", "=", "=", &[]),
            (
                "only its time changed",
                "1 a=x !online",
                "=",
                "1 a=x !online !touched",
                &["record a = 1"],
            ),
            (
                "edited there",
                "1 a=x !online",
                "1 a=new",
                "=",
                &["renew a as 1"],
            ),
            (
                "renamed there",
                "1 a=x !online",
                "1 b=x",
                "=",
                &["move here a to b"],
            ),
            (
                "renamed here",
                "1 a=x !online",
                "=",
                "1 b=x !online",
                &["move there 1 to ./b"],
            ),
            ("deleted here", "1 a=x !online", "=", "", &["recycle 1 +0"]),
            (
                "deleted there",
                "1 a=x !online",
                deleted,
                "=",
                &["unshow a Deleted"],
            ),
            (
                "deleted there and moved here: nothing is here that could go up",
                "1 a=x !online",
                deleted,
                "1 b=x !online",
                &["unshow b Deleted"],
            ),
            (
                "maybe deleted there",
                "1 a=x !online",
                "",
                "=",
                &["exists 1?"],
            ),
        ],
    );
}

#[test]
fn a_file_the_user_wrote_is_an_ordinary_changed_file() {
    check(
        &on_demand(),
        &[
            (
                "written to",
                "1 a=x !online",
                "=",
                "1 a=mine",
                &["update 1 from a"],
            ),
            (
                "saved by renaming",
                "1 a=x !online",
                "=",
                "51 a=mine",
                &["update 1 from a"],
            ),
            (
                "written to and edited there",
                "1 a=x !online",
                "1 a=drive",
                "1 a=mine",
                &["keep both 1 and a as a (conflict, laptop, 2026-12-22), forget 1 first"],
            ),
            (
                "written to and deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=mine",
                &["upload a to a, was 1"],
            ),
        ],
    );
}

#[test]
fn an_upload_begun_over_an_online_only_file_is_no_conflict_after_a_crash() {
    let found = steps("1 a=xyz !online", "1 a=xyz", "1 a=mine", &on_demand());
    let adopt = found[0].base.adopt.as_ref().unwrap();
    // As if the whole file had been here: else its size would say that the drive serves another.
    assert_eq!(adopt.local.size, 3);
    assert_eq!(adopt.local.mtime, Timestamp::NEVER);
    assert_eq!((&adopt.local_hash, &adopt.online), (&None, &None));
}

#[test]
fn a_version_is_told_by_the_hash_or_else_by_a_tag() {
    let there = remote("1 a=x", "root", true);
    let found = steps("", "1 a=x", "", &options());
    let Action::Download { remote, .. } = &found[0].action else {
        panic!("{found:?}");
    };
    let mut item = there.get(*remote).clone();
    (item.ctag, item.etag) = (Some("c".into()), Some("e".into()));
    assert_eq!(item.version(), Some(Version::new("hash:x")));
    item.hash = None;
    assert_eq!(item.version(), Some(Version::new("ctag:c")));
    item.ctag = None;
    assert_eq!(item.version(), Some(Version::new("etag:e")));
    item.link = true;
    assert_eq!(item.version(), None);
}

/// The base says online only, and the mark is not there.
#[test]
fn a_content_that_came_is_recorded_before_anything_else_is_done_with_it() {
    check(
        &on_demand(),
        &[
            ("fetched", "1 a=x !online", "=", "1 a=x", &["record a = 1"]),
            (
                "fetched, not hashed yet: only the hash can tell",
                "1 a=x !online",
                "=",
                "1 a=x !unhashed",
                &["hash a?"],
            ),
            (
                "fetched, not hashed yet and deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=x !unhashed",
                &["hash a?"],
            ),
            (
                "fetched and edited there",
                "1 a=x !online",
                "1 a=new",
                "1 a=x",
                &["settle a"],
            ),
            (
                "fetched and deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=x",
                &["settle a"],
            ),
        ],
    );
}

/// The mark is there, and the base says something else.
#[test]
fn a_mark_the_base_does_not_know_deletes_and_sends_nothing() {
    check(
        &on_demand(),
        &[
            (
                "freed, and the record was lost",
                "1 a=x",
                "=",
                "1 a=x !online",
                &["record a = 1"],
            ),
            (
                "freed, the record was lost, and edited there",
                "1 a=x",
                "1 a=new",
                "1 a=x !online",
                &["renew a as 1"],
            ),
            (
                "freed, the record was lost, and deleted there",
                "1 a=x",
                "1 a=x !deleted",
                "1 a=x !online",
                &["settle a"],
            ),
            (
                "another version",
                "1 a=x !online",
                "=",
                "1 a=x !online:old",
                &["renew a as 1"],
            ),
            (
                "another version, and deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=x !online:old",
                &["settle a"],
            ),
        ],
    );
}

#[test]
fn settling_writes_down_what_is_here() {
    let found = steps("1 a=x", "1 a=x !deleted", "1 a=x !online:old", &on_demand());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, Some(RemoteId::new("1")));
    // The base may not say so any more: a program opens a file at any moment.
    let checks = found[0].checks();
    let [Check::BaseAsPlanned(id, Before::Is(before))] = &*checks else {
        panic!("{found:?}");
    };
    assert_eq!(*id, RemoteId::new("1"));
    assert_eq!((before.local.size, &before.online), (1, &None));
    assert_eq!(before.local_hash, Some(Hash::new("x")));
    let adopt = found[0].base.adopt.as_ref().unwrap();
    assert_eq!(adopt.online, Some(Version::new("hash:old")));
    assert_eq!(adopt.local_hash, None);
    assert_eq!(
        adopt.local,
        LocalFacts {
            identity: Identity {
                fs_id: 1,
                inode: 1,
                birth: Some(Timestamp { sec: 1, nsec: 0 }),
            },
            size: 0,
            mtime: Timestamp { sec: 0, nsec: 0 },
        }
    );
    // The next plan decides.
    assert_eq!(
        planned(
            "1 a=x !online:old",
            "1 a=x !deleted",
            "1 a=x !online:old",
            &on_demand()
        ),
        ["unshow a Deleted"]
    );
}

#[test]
fn a_lost_mark_makes_no_empty_file_of_it() {
    check(
        &on_demand(),
        &[
            (
                "its mark is lost",
                "1 a=x !online",
                "=",
                "1 a=x !bare",
                &["renew a as 1"],
            ),
            (
                "its mark is lost, and it was moved here",
                "1 a=x !online",
                "=",
                "1 b=x !bare",
                &["move there 1 to ./b", "renew b as 1"],
            ),
            (
                "its mark is lost, and it was deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=x !bare",
                &["tell OnlineUnknown a"],
            ),
            (
                "its mark is lost, and a copy that has it lies in the item's place",
                "1 b=x !online",
                "=",
                "1 a=x !bare | 51 b=x !online !of:1",
                &[
                    "move there 1 to ./a",
                    "renew a as 1",
                    "tell OnlineUnknown b",
                ],
            ),
            (
                "it shows its size, is untouched, has no mark and reads as something else",
                "1 a=x !online !full",
                "=",
                "1 a=x !full !reads:zeros",
                &["tell OnlineUnknown a (1)"],
            ),
            (
                "the same, and deleted there",
                "1 a=x !online !full",
                "1 a=x !deleted",
                "1 a=x !full !reads:zeros",
                &["tell OnlineUnknown a"],
            ),
        ],
    );
}

#[test]
fn an_online_only_file_of_no_item_is_neither_sent_nor_taken_away() {
    check(
        &on_demand(),
        &[
            (
                "of an item nobody knows",
                "",
                "",
                "1 a=x !online",
                &["tell OnlineUnknown a"],
            ),
            (
                "a copy of one",
                "1 a=x !online",
                "=",
                "1 a=x !online | 51 b=x !online !of:1",
                &["tell OnlineUnknown b"],
            ),
            (
                "a copy of one whose content is here by now",
                "1 a=x",
                "=",
                "1 a=x | 51 b=x !online !of:1",
                &["tell OnlineUnknown b"],
            ),
        ],
    );
}

/// Somebody deletes a file on the drive and gives its name to another, of which the base knows nothing yet, as after a crash.
#[test]
fn what_takes_the_place_of_a_deleted_item_and_has_a_file_of_its_own_is_another_one() {
    check(
        &on_demand(),
        &[
            (
                "the file that has the name here is the user's by now",
                "3 E=x !online",
                "3 E=x !deleted | 2 E=y",
                "53 E=z | 2 b=y !online",
                &[
                    "move here E to E (conflict, laptop, 2026-12-22)",
                    "move here b to E",
                    "upload E (conflict, laptop, 2026-12-22) to E (conflict, laptop, 2026-12-22), was 3",
                    "record b = 2",
                ],
            ),
            (
                "what was deleted there is untouched here",
                "3 E=x !online",
                "3 E=x !deleted | 2 E=y",
                "3 E=x !online | 2 b=y !online",
                &["unshow E Deleted", "move here b to E", "record b = 2"],
            ),
            (
                "the next version, of which only the record was lost",
                "3 E=x !online",
                "3 E=x !deleted | 2 E=y",
                "3 E=y !online !of:2",
                &["record E = 2, was 3"],
            ),
        ],
    );
}

/// It was moved out of a folder that is synced again, and a link has the folder's name here. Its version is no more, so nothing opens
/// it, and it can be renewed only once the base knows its folder.
#[test]
fn an_online_only_file_that_cannot_get_into_its_folder_is_told() {
    check(
        &on_demand(),
        &[
            (
                "its folder cannot be made here",
                "",
                "1 d/ | 2 d/a=y",
                "2 a=x !online | 52 d=l !link",
                &["tell TakenHere  (1)", "tell Blocked a (2)", "tell Link d"],
            ),
            (
                "one with a content is a new file, and goes up from where it is",
                "",
                "1 d/ | 2 d/a=y",
                "2 a=x | 52 d=l !link",
                &["upload a to a", "tell TakenHere  (1)", "tell Link d"],
            ),
        ],
    );
}

/// A file that lost its mark has the name it is to get. It is not known yet, so no program gets its content.
#[test]
fn an_online_only_file_that_waits_for_a_name_is_told() {
    check(
        &on_demand(),
        &[(
            "the name is held by one that nobody knows",
            "2 b=y !online",
            "1 b=x | 2 b=y !deleted",
            "51 a=x !online !of:1 | 2 b=y !broken",
            &["settle b", "tell Blocked a (1)"],
        )],
    );
}

/// The user copied it with its mark and deleted the first one. What takes files away looks for the very one the base knows.
#[test]
fn a_copy_that_is_left_of_an_online_only_file_is_recorded_before_it_goes() {
    check(
        &on_demand(),
        &[
            (
                "it was deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "51 a=x !online !of:1",
                &["settle a"],
            ),
            (
                "it is there still",
                "1 a=x !online",
                "=",
                "51 a=x !online !of:1",
                &["record a = 1"],
            ),
        ],
    );
}

/// The drive lists everything anew and lost the item, and a new file has its name there. What stands for the old one has no content that
/// could go up beside the new one, whether it has its mark or not, and wherever it is.
#[test]
fn after_a_resync_what_stands_for_a_file_never_goes_up() {
    let options = with(|options| {
        options.on_demand.on = true;
        options.resync = Some(asya_drive_sync::Resync::UploadDifferences);
    });
    for here in [
        "1 a=x !bare",
        "1 a=x !online",
        "1 b=x !bare",
        "1 b=x !online",
    ] {
        for there in [
            "1 a=x !deleted | 2 a=y",
            "1 a=x !notfound | 2 a=y",
            "1 a=x !deleted | 2 a=y | 3 b=z",
            "1 a=x !notfound | 2 a=y | 3 b=z",
        ] {
            let plan = planned("1 a=x !online", there, here, &options);
            let sends = |line: &&String| line.contains("upload") || line.contains("both");
            assert_eq!(plan.iter().find(sends), None, "{here} | {there}: {plan:?}");
        }
    }
}

#[test]
fn without_a_base_the_marks_are_enough_to_find_the_items() {
    check(
        &on_demand(),
        &[
            (
                "in its place",
                "",
                "1 a=x",
                "51 a=x !online !of:1",
                &["record a = 1"],
            ),
            (
                "in its place, in an older version",
                "",
                "1 a=new",
                "51 a=x !online !of:1",
                &["renew a as 1"],
            ),
            (
                "moved here: the drive has the last word",
                "",
                "1 a=x",
                "51 b=x !online !of:1",
                &["move here b to a", "record b = 1"],
            ),
            (
                "of an item that was replaced there",
                "",
                "2 a=new",
                "51 a=x !online !of:1",
                &["renew a as 2"],
            ),
        ],
    );
}

#[test]
fn a_root_without_files_on_demand_fetches_what_is_missing() {
    check(
        &options(),
        &[
            ("turned off", "1 a=x !online", "=", "=", &["fetch 1 to a"]),
            (
                "turned off, and edited there",
                "1 a=x !online",
                "1 a=new",
                "=",
                &["fetch 1 to a"],
            ),
            ("new there", "", "1 a=x", "", &["download 1 to a"]),
        ],
    );
    // What is said about files on demand frees nothing then.
    let free = with(|options| options.on_demand.free = ids(&[1]));
    assert_eq!(planned("1 a=x", "=", "=", &free), [""; 0]);
    assert_eq!(done("1 a=x", "1 a=x", "1 a=x", &free), ["1"]);
}

#[test]
fn what_is_always_kept_here_is_fetched_with_all_that_is_in_it() {
    let keep = with(|options| {
        options.on_demand.on = true;
        options.on_demand.keep = ids(&[1]);
    });
    check(
        &keep,
        &[
            (
                "a folder in a folder",
                "1 d/ | 2 d/e/ | 3 d/e/a=x !online | 4 b=x !online",
                "=",
                "=",
                &["fetch 3 to d/e/a"],
            ),
            (
                "new in it",
                "1 d/",
                "1 d/ | 2 d/a=x | 3 b=x",
                "=",
                &["show 3 at b", "download 2 to d/a"],
            ),
            (
                "moved into it",
                "1 d/ | 2 a=x !online",
                "=",
                "1 d/ | 2 d/a=x !online",
                &["move there 2 to /1/a", "fetch 2 to d/a"],
            ),
            ("one file", "1 a=x !online", "=", "=", &["fetch 1 to a"]),
        ],
    );
}

#[test]
fn space_is_freed_only_of_what_the_drive_has() {
    let free = with(|options| {
        options.on_demand.on = true;
        options.on_demand.free = ids(&[1]);
    });
    check(
        &free,
        &[
            ("in step", "1 a=x | 2 b=y", "=", "=", &["free a"]),
            (
                "a folder",
                "1 d/ | 2 d/a=x | 3 b=y",
                "=",
                "=",
                &["free d/a"],
            ),
            (
                "changed here",
                "1 a=x",
                "=",
                "1 a=mine",
                &["update 1 from a"],
            ),
            ("changed there", "1 a=x", "1 a=new", "=", &["free a"]),
            ("open", "1 a=x", "=", "1 a=x !open", &[]),
            ("cannot be read", "1 a=x", "=", "1 a=x !unreadable", &[]),
            (
                "the drive gives no hash",
                "1 a=x",
                "1 a=x !no-hash",
                "=",
                &["replace a with 1"],
            ),
            (
                "the drive serves it otherwise than it says",
                "1 a=x !served:other",
                "1 a=x",
                "1 a=other",
                &[],
            ),
        ],
    );
    let kept = with(|options| {
        options.on_demand = free.on_demand.clone();
        options.on_demand.keep = ids(&[2]);
    });
    assert_eq!(
        planned("1 d/ | 2 d/a=x | 3 d/b=y", "=", "=", &kept),
        ["free d/b"]
    );
}

#[test]
fn freeing_looks_at_both_sides_and_the_content_right_before() {
    let free = with(|options| {
        options.on_demand.on = true;
        options.on_demand.free = ids(&[1]);
    });
    let found = steps("1 a=x", "1 a=x", "1 a=x", &free);
    let [step] = &*found else {
        panic!("{found:?}");
    };
    let Action::FreeSpace {
        remote,
        local,
        at,
        synced: None,
    } = &step.action
    else {
        panic!("{step:?}");
    };
    let planned = Check::BaseAsPlanned(RemoteId::new("1"), step.base.before.clone());
    assert_eq!(
        step.checks(),
        [
            Check::RemoteAsSeen(*remote),
            Check::LocalAsScanned(*local, at.clone()),
            Check::ContentMatches(*local, *remote),
            planned.clone(),
        ]
    );
    assert!(matches!(step.base.before, Before::Is(_)));
    assert!(step.base.facts);
    // A newer version is there, which is not downloaded for this. What is here still has to be the old one.
    let found = steps("1 a=x", "1 a=new", "1 a=x", &free);
    let [step] = &*found else {
        panic!("{found:?}");
    };
    let checks = step.checks();
    assert!(
        checks
            .iter()
            .any(|check| matches!(check, Check::ContentIs(_, hash) if *hash == Hash::new("x")))
    );
    assert!(checks.contains(&planned));
}

#[test]
fn a_wish_is_over_when_it_is_done_or_cannot_be() {
    let wish = |fetch: &[u32], free: &[u32]| {
        with(|options| {
            options.on_demand.on = true;
            options.on_demand.fetch = ids(fetch);
            options.on_demand.free = ids(free);
        })
    };
    let none: [&str; 0] = [];
    let online = "1 d/ | 2 d/a=x !online";
    let whole = "1 d/ | 2 d/a=x";
    // Under way, and done.
    assert_eq!(done(online, online, online, &wish(&[1], &[])), none);
    assert_eq!(done(whole, whole, whole, &wish(&[1], &[])), ["1"]);
    assert_eq!(done(whole, whole, whole, &wish(&[], &[1])), none);
    assert_eq!(done(online, online, online, &wish(&[], &[1])), ["1"]);
    // The nearest holds, and each ends for itself.
    let both = wish(&[2], &[1]);
    assert_eq!(planned(online, "=", "=", &both), ["fetch 2 to d/a"]);
    assert_eq!(done(online, online, online, &both), ["1"]);
    // In both, it is fetched.
    let twice = wish(&[2], &[2]);
    assert_eq!(planned(online, "=", "=", &twice), ["fetch 2 to d/a"]);
    // Changed here: it stays. And one of an item that is not there.
    let edited = "1 d/ | 2 d/a=mine";
    assert_eq!(
        done(whole, whole, edited, &wish(&[], &[1, 77])),
        ["1", "77"]
    );
}

#[test]
fn a_folder_goes_to_the_trash_without_what_is_online_only_in_it() {
    let before = "1 d/ | 2 d/a=x !online | 3 d/b=y";
    let deleted = "1 d/ !deleted | 2 d/a=x !deleted | 3 d/b=y !deleted";
    let excluded = "1 d/ !excluded | 2 d/a=x | 3 d/b=y";
    check(
        &on_demand(),
        &[
            (
                "deleted there",
                before,
                deleted,
                "=",
                &["unshow d/a Deleted", "trash d +1 Deleted"],
            ),
            (
                "no longer synced",
                before,
                excluded,
                "=",
                &["unshow d/a Excluded", "trash d +1 Excluded"],
            ),
        ],
    );
    let found = steps(before, deleted, before, &on_demand());
    assert_eq!(found[1].after, [asya_drive_sync::StepId(0)]);
    assert_eq!(found[0].base.deleted, Some(Side::Local));
    assert_eq!(found[0].base.remove, [RemoteId::new("2")]);
    assert!(
        found[0]
            .checks()
            .contains(&Check::RemoteGone(RemoteId::new("2")))
    );
    let found = steps(before, excluded, before, &on_demand());
    assert_eq!(found[0].base.deleted, None);
}

#[test]
fn deleting_many_online_only_files_stops_and_asks() {
    let online = |text: &str| text.replace("=x", "=x !online");
    let all = online(&many(100));
    let gone = (1..=100)
        .map(|number| {
            let gone = if number > 69 { " !deleted" } else { "" };
            format!("{number} f{number:04}=x{gone}")
        })
        .collect::<Vec<_>>()
        .join(" | ");
    let options = on_demand();
    assert_eq!(
        alone(&all, &all, &online(&many(69)), &options),
        ["stop: 31 of 100 Remote TooMany"]
    );
    assert_eq!(
        alone(&all, &gone, &all, &options),
        ["stop: 31 of 100 Local TooMany"]
    );
    let decided = |choice| {
        with(|options| {
            options.on_demand.on = true;
            options.decisions = decide(Side::Local, 100, choice);
            options.asked = (70..=100)
                .map(|number: u32| (Side::Local, RemoteId::new(&number.to_string())))
                .collect();
        })
    };
    let found = alone(&all, &gone, &all, &decided(Choice::Delete));
    assert_eq!(found.len(), 31, "{found:?}");
    assert!(found.iter().all(|line| line.starts_with("unshow ")));
    // Nothing is here that could be brought back, but it does not go either.
    let found = alone(&all, &gone, &all, &decided(Choice::BringBack));
    assert_eq!(found.len(), 31, "{found:?}");
    assert!(
        found
            .iter()
            .all(|line| line.starts_with("tell OnlineGone "))
    );
    // The answer holds for as long as it takes, and is over once the drive has the files again.
    let found = plan_alone(&all, &gone, &all, &decided(Choice::BringBack));
    assert!(found.is_empty() && !found.withheld);
    assert_eq!(found.still_asked.len(), 31);
    let found = plan_alone(&all, &all, &all, &decided(Choice::BringBack));
    assert!(found.is_empty() && found.still_asked.is_empty() && found.reports.is_empty());
    assert_eq!(found.came_back.len(), 31);
}

/// A plan whose trees do not have the twenty other files.
fn plan_alone(before: &str, there: &str, here: &str, options: &Options) -> Plan {
    let (here, _) = local(here, 1, false);
    let there = remote(there, "root", false);
    plan(
        &base_alone(before),
        &there,
        &here,
        options,
        &Rules::default(),
    )
}

#[test]
fn a_stop_says_which_of_its_files_are_online_only() {
    let before = "1 a=x !online | 2 b=y | 3 c=z !online";
    let there = "1 a=x !deleted | 2 b=y !deleted | 3 c=z";
    let found = plan_alone(before, there, before, &on_demand());
    let [stop] = &*found.stops else {
        panic!("{found:?}");
    };
    assert_eq!(stop.files, [RemoteId::new("1"), RemoteId::new("2")]);
    assert_eq!(stop.online, [RemoteId::new("1")]);
}

#[test]
fn what_an_answer_brings_back_and_is_online_only_stays_until_it_can_come() {
    let bring_back = with(|options| {
        options.on_demand.on = true;
        options.decisions = decide(Side::Local, 2, Choice::BringBack);
        options.asked = vec![(Side::Local, RemoteId::new("2"))];
    });
    check(
        &bring_back,
        &[
            (
                "deleted there",
                "2 a=x !online",
                "2 a=x !deleted",
                "=",
                &["tell OnlineGone a"],
            ),
            (
                "deleted there and moved here",
                "2 a=x !online",
                "2 a=x !deleted",
                "2 b=x !online",
                &["tell OnlineGone b"],
            ),
            (
                "maybe deleted there",
                "2 a=x !online",
                "",
                "=",
                &["exists 2?"],
            ),
            (
                "moved there into a folder that is not synced",
                "2 a=x !online",
                "1 d/ !excluded | 2 d/a=x",
                "=",
                &["tell OnlineGone a (2)"],
            ),
            (
                "in a folder that was deleted there",
                "1 d/ | 2 d/a=x !online",
                "1 d/ !deleted | 2 d/a=x !deleted",
                "=",
                // The folder can come back, and what is in it then has its place.
                &["forget 1", "make there d for d", "tell OnlineGone d/a"],
            ),
            (
                "deleted here after all",
                "2 a=x !online",
                "2 a=x !deleted",
                "",
                &["forget 2"],
            ),
        ],
    );
    // The whole drive looks empty: the answer ends the question for these too.
    let before = "1 a=x !online | 2 b=y !online";
    let there = "1 a=x !deleted | 2 b=y !deleted";
    let found = plan_alone(before, there, before, &bring_back);
    assert!(found.is_empty(), "{found:?}");
    // Download-only: "keep them here" is the same answer.
    let mut keeps = bring_back;
    keeps.mode = asya_drive_sync::Mode::DownloadOnly;
    assert_eq!(
        planned("2 a=x !online", "2 a=x !deleted", "=", &keeps),
        ["tell OnlineGone a"]
    );
}

#[test]
fn deletions_that_wait_for_the_base_count_for_the_stop() {
    // All of these were deleted there: twenty have their content here, and eleven were freed, which the base
    // does not know because the record was lost.
    let before = many(100);
    let line = |number: usize, flag: &str| format!("{number} f{number:04}=x{flag}");
    let tree = |flag: &dyn Fn(usize) -> &'static str| {
        let lines = (1..=100).map(|number| line(number, flag(number)));
        lines.collect::<Vec<_>>().join(" | ")
    };
    let gone = tree(&|number| if number > 69 { " !deleted" } else { "" });
    let here = tree(&|number| if number > 89 { " !online" } else { "" });
    let found = plan_alone(&before, &gone, &here, &on_demand());
    assert!(found.withheld && found.stops.is_empty() && !found.is_empty());
    assert_eq!(found.steps.len(), 11);
    let settles = |step: &Step| matches!(step.action, Action::RecordLocal { .. });
    assert!(found.steps.iter().all(settles));
    // Then it is certain, and the user is asked about all of them.
    let found = plan_alone(&here, &gone, &here, &on_demand());
    assert_eq!((found.stops.len(), found.steps.len()), (1, 0));
    assert_eq!(
        (found.stops[0].files.len(), found.stops[0].online.len()),
        (31, 11)
    );
    // Below the limit nothing is held up, nor when the user said so.
    let delete = with(|options| {
        options.on_demand.on = true;
        options.decisions = decide(Side::Local, 100, Choice::Delete);
    });
    let found = plan_alone(&before, &gone, &here, &delete);
    assert!(!found.withheld);
    assert_eq!(found.steps.len(), 31);
}

#[test]
fn a_mark_is_only_recorded_when_the_base_says_what_it_said() {
    let before_of = |before: &str, there: &str, here: &str| {
        let found = steps(before, there, here, &on_demand());
        assert_eq!(found.len(), 1, "{found:?}");
        found[0].base.before.clone()
    };
    // The base did not have it, or had it as online only, or as a content.
    let marked = "1 a=x !online";
    assert_eq!(before_of("", "1 a=x", marked), Before::Absent);
    let touched = "1 a=x !online !touched";
    for (before, there, here) in [
        (marked, "1 a=x", touched),
        (marked, "1 a=x", "1 a=x"),
        (marked, "1 a=new", marked),
        ("1 a=x", "1 a=x", marked),
    ] {
        let before = before_of(before, there, here);
        assert!(matches!(before, Before::Is(_)), "{here}: {before:?}");
    }
    // Without anything online only there is nothing to compare.
    let before = before_of("1 a=x", "1 a=x", "1 a=x !touched");
    assert_eq!(before, Before::Any);
}

#[test]
fn what_nobody_can_tell_from_the_version_is_fetched_again() {
    check(
        &on_demand(),
        &[
            (
                "filled in place, no hash from the drive, and the record was lost",
                "1 a=x !online !full !no-base-hash",
                "1 a=x !no-hash",
                "1 a=x !full",
                &["fetch 1 to a"],
            ),
            (
                "the same, not hashed yet",
                "1 a=x !online !full !no-base-hash",
                "1 a=x !no-hash",
                "1 a=x !full !unhashed",
                &["fetch 1 to a"],
            ),
            (
                "the same, and deleted there",
                "1 a=x !online !full !no-base-hash",
                "1 a=x !deleted",
                "1 a=x !full",
                &["tell OnlineUnknown a"],
            ),
            (
                "written to since",
                "1 a=x !online !full !no-base-hash",
                "1 a=x !no-hash",
                "1 a=mine",
                &["keep both 1 and a as a (conflict, laptop, 2026-12-22), forget 1 first"],
            ),
            (
                "empty, and not as it was: a lost mark, or a program emptied it",
                "1 a=x !online",
                "=",
                "1 a=x !bare !touched",
                &["fetch 1 to a"],
            ),
            (
                "the same, and deleted there",
                "1 a=x !online",
                "1 a=x !deleted",
                "1 a=x !bare !touched",
                &["tell OnlineUnknown a"],
            ),
        ],
    );
}

#[test]
fn another_way_to_tell_a_version_is_no_other_version() {
    check(
        &on_demand(),
        &[
            (
                "the drive gives a hash by now",
                "1 a=x !online:ctag:7",
                "1 a=x",
                "=",
                &[],
            ),
            (
                "and another content",
                "1 a=x !online:ctag:7",
                "1 a=new",
                "=",
                &["renew a as 1"],
            ),
        ],
    );
}

#[test]
fn no_wish_waits_for_what_never_comes() {
    let none: [&str; 0] = [];
    let free = |options: &mut Options| {
        options.on_demand.on = true;
        options.on_demand.free = ids(&[1]);
    };
    let two_way = with(free);
    let mut one_way = download_only();
    free(&mut one_way);
    // A newer version there: freed with this very plan, so it is over with the next.
    assert_eq!(done("1 a=x", "1 a=new", "1 a=x", &two_way), none);
    // Written to, and not recorded: it stays, and in download-only it is never recorded.
    let (online, whole) = ("1 a=x !online", "1 a=x");
    assert_eq!(done(online, whole, "1 a=mine", &one_way), ["1"]);
    for options in [&two_way, &one_way] {
        assert_eq!(done(online, whole, "1 a=mine !unreadable", options), ["1"]);
        assert_eq!(done(online, whole, "1 a=x !unhashed", options), none);
    }
    // No name for what might have to be put aside.
    let fetch = |of: &[u32], limit: usize| {
        with(|options| {
            options.on_demand.on = true;
            options.on_demand.fetch = ids(of);
            options.path_limit = limit;
        })
    };
    assert_eq!(done(online, whole, online, &fetch(&[1], 4000)), none);
    assert_eq!(done(online, whole, online, &fetch(&[1], 12)), ["1"]);
    // More may be in the folder than was listed.
    let there = "1 d/ | 2 d/a=x !unlisted";
    let all = fetch(&[1], 4000);
    assert_eq!(planned("1 d/", there, "1 d/", &all), ["exists 2?"]);
    assert_eq!(done("1 d/", there, "1 d/", &all), none);
    assert_eq!(done("1 d/", "1 d/", "1 d/", &all), ["1"]);
}

#[test]
fn of_several_marks_of_an_item_the_one_in_its_place_counts() {
    assert_eq!(
        planned(
            "",
            "1 d/ | 2 d/a=x",
            "50 b=x !online !of:2 | 51 d/ | 52 d/a=x !online !of:2",
            &on_demand()
        ),
        ["record d = 1", "record d/a = 2", "tell OnlineUnknown b"]
    );
}

#[test]
fn a_missing_folder_is_never_a_deletion_of_what_is_online_only() {
    let before = base("1 a=x !online", binding());
    let there = remote("1 a=x", "root", true);
    let found = plan(
        &before,
        &there,
        &LocalTree::missing(),
        &on_demand(),
        &Rules::default(),
    );
    assert!(found.withheld && found.steps.is_empty());
    // Nor is one that could not be read whole.
    assert_eq!(
        planned("1 a=x !online", "=", "0 .=", &on_demand()),
        ["tell Unreadable "]
    );
}

#[test]
fn download_only_shows_and_renews_without_changing_the_drive() {
    let mut options = download_only();
    options.on_demand.on = true;
    check(
        &options,
        &[
            ("new there", "", "1 a=x", "", &["show 1 at a"]),
            (
                "edited there",
                "1 a=x !online",
                "1 a=new",
                "=",
                &["renew a as 1"],
            ),
            ("moved here", "1 a=x !online", "=", "1 b=x !online", &[]),
            ("deleted here", "1 a=x !online", "=", "", &[]),
        ],
    );
}
