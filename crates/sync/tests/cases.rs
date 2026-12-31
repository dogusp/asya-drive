//! The case table (`cases.txt`): every pair of changes, and the plan each must give.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

mod on_demand;
mod support;

use std::collections::HashSet;

use asya_drive_sync::{
    Action, Base, Check, Choice, Decision, Hash, Lately, Limits, LocalTree, Mode, Options, Plan,
    RemoteId, RemoteTree, Resync, Side, Step, StepId, StopReason, Timestamp, not_deleted, plan,
};
use support::{Rules, base, binding, local, options, planned, planned_by, remote, text};

/// Runs the table. With `ASYA_DRIVE_SYNC_CASES=print` it prints the plans as the table would have
/// them, for writing new cases: read every line before it goes into the file.
#[test]
fn every_case_gives_its_plan() {
    run_table(include_str!("cases.txt"), &Rules::default(), 100);
}

/// The same for what only a drive like Google's has.
#[test]
fn every_case_of_a_drive_with_documents_and_equal_names_gives_its_plan() {
    let rules = Rules {
        repeat: true,
        ..Rules::default()
    };
    run_table(include_str!("google.txt"), &rules, 30);
}

/// The same for what only a disk has that takes `a` and `A` for one name, with a drive that does so too and
/// with one that does not.
#[test]
fn every_case_of_a_disk_that_ignores_capitals_gives_its_plan() {
    for (table, repeat) in [
        (include_str!("folding.txt"), false),
        (include_str!("folding_google.txt"), true),
    ] {
        let rules = Rules {
            repeat,
            folds: true,
        };
        run_table(table, &rules, 4);
    }
}

/// Compares every case of `table`, which has more than `least`.
fn run_table(table: &str, rules: &Rules, least: usize) {
    let print = std::env::var_os("ASYA_DRIVE_SYNC_CASES").is_some_and(|value| value == "print");
    let mut wrong = Vec::new();
    let mut count = 0;
    for case in table.split("\n== ").skip(1) {
        let mut lines = case.lines().filter(|line| !line.is_empty());
        let title = lines.next().unwrap();
        let (mut base, mut there, mut here) = ("", "=", "=");
        let mut expected = Vec::new();
        for line in lines {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "base" => base = rest,
                "there" => there = rest,
                "here" => here = rest,
                ">" => expected.push(rest.to_owned()),
                _ => panic!("{title}: what is {line:?}?"),
            }
        }
        let found = planned_by(rules, base, there, here, &options());
        count += 1;
        if print {
            #[allow(
                clippy::print_stdout,
                reason = "asked for by hand, to write the cases down"
            )]
            {
                println!("== {title}\nbase {base}\nthere {there}\nhere {here}");
                for line in &found {
                    println!("> {line}");
                }
                println!();
            }
        } else if found != expected {
            wrong.push(format!(
                "{title}\n  expected {expected:#?}\n  found {found:#?}"
            ));
        }
    }
    assert!(count > least, "only {count} cases were read");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn with(change: impl FnOnce(&mut Options)) -> Options {
    let mut options = options();
    change(&mut options);
    options
}

fn download_only() -> Options {
    with(|options| options.mode = Mode::DownloadOnly)
}

/// Lines of a plan whose trees do not have the twenty other files.
fn alone(before: &str, there: &str, here: &str, options: &Options) -> Vec<String> {
    let remote = remote(there, "root", false);
    let (local, paths) = local(here, 1, false);
    let base = base_alone(before);
    text(
        &plan(&base, &remote, &local, options, &Rules::default()),
        &remote,
        &paths,
    )
}

fn base_alone(before: &str) -> asya_drive_sync::Base {
    let all = base(before, binding());
    let items = all
        .items()
        .iter()
        .filter(|item| !item.name.starts_with("other"))
        .cloned()
        .collect();
    asya_drive_sync::Base::new(binding(), items).unwrap()
}

fn many(count: usize) -> String {
    (1..=count)
        .map(|number| format!("{number} f{number:04}=x"))
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn download_only_never_changes_the_drive() {
    let options = download_only();
    for (what, before, there, here, expected) in [
        ("edited here", "1 a=x", "=", "1 a=new", vec![]),
        ("created here", "", "=", "1 a=x", vec![]),
        ("deleted here", "1 a=x", "=", "", vec![]),
        ("renamed here", "1 a=x", "=", "1 b=x", vec![]),
        (
            "created there",
            "",
            "1 d/ | 2 d/a=x",
            "",
            vec!["make here d for 1", "download 2 to d/a"],
        ),
        (
            "edited there",
            "1 a=x",
            "1 a=new",
            "=",
            vec!["replace a with 1"],
        ),
        (
            "renamed there",
            "1 a=x",
            "1 b=x",
            "=",
            vec!["move here a to b"],
        ),
        (
            "deleted there",
            "1 a=x",
            "1 a=x !deleted",
            "=",
            vec!["trash a +0 Deleted"],
        ),
        (
            "edited on both",
            "1 a=x",
            "1 a=new",
            "1 a=mine",
            vec!["keep both 1 and a as a (conflict, laptop, 2026-12-22), forget 1 first"],
        ),
    ] {
        assert_eq!(planned(before, there, here, &options), expected, "{what}");
    }
}

/// A drive that takes no changes: its version of every item is here, what the user did stays beside it, and
/// they are told what is only here.
#[test]
fn of_a_drive_that_takes_no_changes_everything_comes_back_and_nothing_is_overwritten() {
    let options = with(|options| options.mode = Mode::ReadOnly);
    let both = "keep both 1 and a as a (conflict, laptop, 2026-12-22), forget 1 first";
    for (what, before, there, here, expected) in [
        ("nothing", "1 a=x", "=", "=", vec![]),
        ("edited here", "1 a=x", "=", "1 a=new", vec![both]),
        ("edited on both", "1 a=x", "1 a=new", "1 a=mine", vec![both]),
        (
            "edited there",
            "1 a=x",
            "1 a=new",
            "=",
            vec!["replace a with 1"],
        ),
        (
            "renamed there",
            "1 a=x",
            "1 b=x",
            "=",
            vec!["move here a to b"],
        ),
        (
            "deleted there",
            "1 a=x",
            "1 a=x !deleted",
            "=",
            vec!["trash a +0 Deleted"],
        ),
        ("created here", "", "=", "51 a=x", vec!["tell ReadOnly a"]),
        (
            "a folder with a file created here",
            "",
            "=",
            "51 d/ | 52 d/a=x",
            vec!["tell ReadOnly d/a"],
        ),
        (
            "an empty folder created here",
            "",
            "=",
            "51 d/",
            vec!["tell ReadOnly d"],
        ),
        (
            "renamed here",
            "1 a=x",
            "=",
            "1 b=x",
            vec!["tell ReadOnly b (1)"],
        ),
    ] {
        let found = planned(before, there, here, &options);
        assert_eq!(found, expected, "{what}");
    }
}

/// What is missing here is downloaded again, with its folder, and never deleted there.
#[test]
fn what_was_deleted_here_comes_back_from_a_drive_that_takes_no_changes() {
    let options = with(|options| options.mode = Mode::ReadOnly);
    for (before, here, comes) in [
        ("1 a=x", "", vec!["download 1 to a"]),
        (
            "1 d/ | 2 d/a=x",
            "",
            vec!["make here d for 1", "download 2 to d/a"],
        ),
        ("1 d/ | 2 d/a=x", "1 d/", vec!["download 2 to d/a"]),
    ] {
        let found = planned(before, "=", here, &options);
        for step in comes {
            let is_there = found.iter().any(|line| line.starts_with(step));
            assert!(is_there, "{step} is not in {found:?}");
        }
        let changes = ["recycle", "upload", "update", "move there", "make there"];
        let is_change = |line: &String| changes.iter().any(|word| line.starts_with(word));
        assert!(!found.iter().any(is_change), "{found:?}");
    }
}

/// What the user edited stays when the drive's own is deleted, and what is lost there stays too.
#[test]
fn what_is_gone_from_a_drive_that_takes_no_changes_takes_no_edit_with_it() {
    let options = with(|options| options.mode = Mode::ReadOnly);
    let found = planned("1 a=x", "1 a=x !deleted", "1 a=new", &options);
    assert!(
        !found.iter().any(|line| line.starts_with("trash")),
        "{found:?}"
    );
    assert!(
        found.iter().any(|line| line.contains("ReadOnly a")),
        "{found:?}"
    );
}

#[test]
fn a_file_deleted_there_and_edited_here_stays_in_download_only() {
    let found = planned("1 a=x", "1 a=x !deleted", "1 a=new", &download_only());
    assert!(
        found.iter().all(|line| line.starts_with("forget")),
        "{found:?}"
    );
}

#[test]
fn first_sync_with_files_already_there_deletes_nothing() {
    // The same on both sides, only there, only here, and different.
    let found = alone(
        "",
        "1 same=x | 2 there=x | 3 d/ | 4 d/other.txt=drive",
        "51 same=x | 52 here=y | 53 d/ | 54 d/other.txt=mine",
        &options(),
    );
    assert_eq!(
        found,
        [
            "download 2 to there",
            "record d = 3",
            "upload here to here",
            "record same = 1",
            "keep both 4 and d/other.txt as other (conflict, laptop, 2026-12-22).txt",
        ]
    );
}

#[test]
fn a_folder_that_is_another_one_empties_the_base_and_deletes_nothing() {
    let before = base("1 a=x | 2 b=y", binding());
    let there = remote("1 a=x | 2 b=y", "root", true);
    let (here, paths) = local("51 a=x", 2, true);
    let found = plan(&before, &there, &here, &options(), &Rules::default());
    assert!(found.fresh_base);
    assert!(
        found
            .steps
            .iter()
            .all(|step| matches!(step.action, Action::Record { .. } | Action::Download { .. }))
    );
    assert!(text(&found, &there, &paths).contains(&"download 2 to b".to_owned()));
}

#[test]
fn a_missing_folder_stops_everything() {
    let before = base("1 a=x", binding());
    let there = remote("1 a=x", "root", true);
    let found = plan(
        &before,
        &there,
        &LocalTree::missing(),
        &options(),
        &Rules::default(),
    );
    assert_eq!(found.stops.len(), 1);
    assert_eq!(found.stops[0].reason, StopReason::FolderMissing);
    assert_eq!(found.steps, []);
}

#[test]
fn a_root_with_a_new_id_keeps_its_items() {
    let before = base("1 a=x | 2 d/ | 3 d/b=y", binding());
    let there = remote("1 a=x | 2 d/ | 3 d/b=y", "new-root", true);
    let (here, paths) = local("1 a=x | 2 d/ | 3 d/b=y", 1, true);
    let found = plan(&before, &there, &here, &options(), &Rules::default());
    assert!(!found.is_empty());
    assert_eq!(
        text(&found, &there, &paths),
        ["the drive's folder was root"]
    );
}

#[test]
fn a_drive_listed_with_new_ids_keeps_its_files() {
    let options = with(|options| options.resync = Some(Resync::UploadDifferences));
    let found = planned(
        "1 a=x | 2 d/ | 3 d/b=y",
        "71 a=x | 72 d/ | 73 d/b=y",
        "=",
        &options,
    );
    assert_eq!(
        found,
        [
            "record a = 71, was 1",
            "record d = 72, was 2",
            "record d/b = 73, was 3"
        ]
    );
}

#[test]
fn what_a_resync_does_not_list_is_uploaded_again_or_asked_for() {
    let upload = with(|options| options.resync = Some(Resync::UploadDifferences));
    // The drive may only have left it out, so it is asked first.
    assert_eq!(planned("1 a=x", "", "=", &upload), ["exists 1?"]);
    assert_eq!(
        planned("1 a=x", "1 a=x !notfound", "=", &upload),
        ["upload a to a, was 1"]
    );
    // Unless the drive listed it as deleted.
    assert_eq!(
        planned("1 a=x", "1 a=x !deleted", "=", &upload),
        ["trash a +0 Deleted"]
    );
    let apply = with(|options| options.resync = Some(Resync::ApplyDifferences));
    assert_eq!(planned("1 a=x", "", "=", &apply), ["exists 1?"]);
}

#[test]
fn a_mass_deletion_stops_and_asks() {
    let before = many(100);
    let few = many(70);
    let more = many(69);
    let deleted = |kept: usize| {
        (1..=100)
            .map(|number| {
                let gone = if number > kept { " !deleted" } else { "" };
                format!("{number} f{number:04}=x{gone}")
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let options = options();
    // Exactly the limit passes, one more does not; on either side.
    assert_eq!(alone(&before, &before, &few, &options).len(), 30);
    assert_eq!(
        alone(&before, &before, &more, &options),
        ["stop: 31 of 100 Remote TooMany"]
    );
    assert_eq!(alone(&before, &deleted(70), &before, &options).len(), 30);
    assert_eq!(
        alone(&before, &deleted(69), &before, &options),
        ["stop: 31 of 100 Local TooMany"]
    );
    // The number counts as well as the share.
    let five = with(|options| options.limits = Limits::new(90, 5).unwrap());
    assert_eq!(
        alone(&before, &before, &many(94), &five),
        ["stop: 6 of 100 Remote TooMany"]
    );
    // Moving them all is no deletion.
    let moved = format!("900 d/ | {}", before.replace(" f", " d/f"));
    assert_eq!(alone(&before, &before, &moved, &options).len(), 101);
}

/// Where the drive may only hide what it calls gone: more than twenty files, or a folder with a file in it.
#[test]
fn where_a_deletion_may_be_none_few_of_them_stop_and_ask() {
    let doubts = with(|options| options.doubts_deletions = true);
    let before = many(100);
    let gone = |kept: usize| {
        let files = (1..=100).map(|number| {
            let gone = if number > kept { " !deleted" } else { "" };
            format!("{number} f{number:04}=x{gone}")
        });
        files.collect::<Vec<_>>().join(" | ")
    };
    assert_eq!(alone(&before, &gone(80), &before, &doubts).len(), 20);
    assert_eq!(
        alone(&before, &gone(79), &before, &doubts),
        ["stop: 21 of 100 Local TooMany"]
    );
    assert_eq!(alone(&before, &gone(79), &before, &options()).len(), 21);
    // What the user deletes here they know of.
    assert_eq!(alone(&before, &before, &many(79), &doubts).len(), 21);
    // Those of the last day count too.
    let base = base_alone(&before).deleted_lately(Lately {
        local: 5,
        remote: 0,
    });
    let there = remote(&gone(84), "root", false);
    let (here, paths) = local(&before, 1, false);
    let found = plan(&base, &there, &here, &doubts, &Rules::default());
    assert_eq!(
        text(&found, &there, &paths),
        ["stop: 16 of 100 Local TooMany"]
    );
    // A folder with a single file in it, however deep; an empty one is nothing.
    for (before, there) in [
        ("1 d/ | 2 d/a=x", "1 d/ !deleted | 2 d/a=x !deleted"),
        (
            "1 d/ | 2 d/e/ | 3 d/e/a=x",
            "1 d/ | 2 d/e/ !deleted | 3 d/e/a=x !deleted",
        ),
    ] {
        let found = planned(before, there, "=", &doubts);
        assert_eq!(found, ["stop: 1 of 21 Local TooMany"], "{there}");
        assert_eq!(planned(before, there, "=", &options()).len(), 1);
    }
    let found = planned("1 d/", "1 d/ !deleted", "=", &doubts);
    assert_eq!(found, ["trash d +0 Deleted"]);
    let found = planned("1 d/ | 2 d/a=x", "1 d/ | 2 d/a=x !deleted", "=", &doubts);
    assert_eq!(found, ["trash d/a +0 Deleted"]);
    // The answer is the user's word, as for any other stop.
    let decided = with(|options| {
        options.doubts_deletions = true;
        options.decisions = vec![Decision {
            side: Side::Local,
            id: RemoteId::new("2"),
            choice: Choice::Delete,
        }];
    });
    let there = "1 d/ !deleted | 2 d/a=x !deleted";
    let found = planned("1 d/ | 2 d/a=x", there, "=", &decided);
    assert_eq!(found, ["trash d +1 Deleted"]);
}

/// The drive did not find these once, and nobody knows yet whether they are gone. What the user did not touch is as it was.
#[test]
fn a_change_of_what_the_drive_does_not_show_at_the_moment_is_told() {
    let before = "1 a=x | 2 b=y | 3 d/ | 4 d/in=z | 5 e=w";
    let there = "1 a=x !waiting | 2 b=y !waiting | 3 d/ !waiting | 4 d/in=z !waiting | 5 e=w";
    let doubts = with(|options| options.doubts_deletions = true);
    let told = |here: &str, options: &Options| planned(before, there, here, options);
    assert_eq!(told("=", &doubts), Vec::<String>::new());
    let edited = "1 a=mine | 2 b=y | 3 d/ | 4 d/in=z | 5 e=w";
    assert_eq!(told(edited, &doubts), ["tell Unseen a (1)"]);
    let renamed = "1 z=x | 2 b=y | 3 d/ | 4 d/in=z | 5 e=w";
    assert_eq!(told(renamed, &doubts), ["tell Unseen z (1)"]);
    // Of a folder that holds something new, once.
    let new = "1 a=x | 2 b=y | 3 d/ | 4 d/in=z | 51 d/new=n | 52 d/more=m | 5 e=w";
    assert_eq!(told(new, &doubts), ["tell Unseen d (3)"]);
    let touched = "1 a=x !touched !unhashed | 2 b=y | 3 d/ | 4 d/in=z | 5 e=w";
    assert_eq!(told(touched, &doubts), ["hash a?"]);
    // Deleted here it only waits.
    assert_eq!(
        told("2 b=y | 3 d/ | 4 d/in=z | 5 e=w", &doubts),
        Vec::<String>::new()
    );
    // Any other drive says for good what is gone, and while only downloading nothing goes up.
    for options in [
        options(),
        with(|options| {
            options.doubts_deletions = true;
            options.mode = Mode::DownloadOnly;
        }),
    ] {
        assert_eq!(told(edited, &options), Vec::<String>::new());
    }
}

/// A file whose time alone changed is no version of the user's: it is read before anybody is given a copy of it.
#[test]
fn of_a_drive_that_takes_no_changes_what_may_be_untouched_is_read_first() {
    let options = with(|options| options.mode = Mode::ReadOnly);
    for there in ["=", "1 a=new", "1 a=y"] {
        let found = planned("1 a=x", there, "1 a=x !touched !unhashed", &options);
        assert_eq!(found, ["hash a?"], "{there}");
    }
    let found = planned("1 a=x", "1 a=new", "1 a=x !touched", &options);
    assert_eq!(found, ["replace a with 1"]);
}

#[test]
fn deletions_not_proven_yet_count_and_are_asked_for_first() {
    let found = alone(&many(100), &many(60), &many(100), &options());
    assert_eq!(found.len(), 40);
    assert!(
        found.iter().all(|line| line.starts_with("exists ")),
        "{found:?}"
    );
}

#[test]
fn a_drive_that_looks_empty_never_deletes() {
    let all = many(10);
    let stopped = ["stop: 10 of 10 Local LooksEmpty"];
    let gone = all.replace("=x", "=x !deleted");
    assert_eq!(alone(&all, &gone, &all, &options()), stopped);
    assert_eq!(alone(&all, "", &all, &options()), stopped);
    let decided = with(|options| options.decisions = decide(Side::Local, 10, Choice::Delete));
    assert_eq!(alone(&all, &gone, &all, &decided), stopped);
    let back = with(|options| options.decisions = decide(Side::Local, 10, Choice::BringBack));
    let found = alone(&all, &gone, &all, &back);
    assert_eq!(
        found
            .iter()
            .filter(|line| line.starts_with("upload"))
            .count(),
        10
    );
}

fn decide(side: Side, count: usize, choice: Choice) -> Vec<Decision> {
    (1..=count)
        .map(|number| Decision {
            side,
            id: RemoteId::new(&number.to_string()),
            choice,
        })
        .collect()
}

#[test]
fn the_answer_to_a_stop_is_done() {
    let all = many(4);
    let delete = with(|options| options.decisions = decide(Side::Remote, 4, Choice::Delete));
    let found = alone(&all, &all, "", &delete);
    assert_eq!(
        found,
        [
            "recycle 1 +0",
            "recycle 2 +0",
            "recycle 3 +0",
            "recycle 4 +0"
        ]
    );
    let back = with(|options| options.decisions = decide(Side::Remote, 4, Choice::BringBack));
    let found = alone(&all, &all, "", &back);
    assert_eq!(
        found
            .iter()
            .filter(|line| line.starts_with("download"))
            .count(),
        4
    );
    assert!(!found.iter().any(|line| line.starts_with("recycle")));
}

#[test]
fn a_conflict_name_that_is_taken_gets_a_number() {
    let found = planned(
        "1 a.txt=x",
        "1 a.txt=drive | 2 A (Conflict, laptop, 2026-12-22).txt=z",
        "1 a.txt=mine | 53 a (conflict, laptop, 2026-12-22, 2).txt=w",
        &options(),
    );
    assert!(
        found.contains(
            &"keep both 1 and a.txt as a (conflict, laptop, 2026-12-22, 3).txt, forget 1 first"
                .to_owned()
        ),
        "{found:?}"
    );
}

#[test]
fn a_path_that_would_be_too_long_is_reported() {
    let short = with(|options| options.path_limit = 10);
    let found = planned("", "1 folder/ | 2 folder/long.txt=x", "", &short);
    assert_eq!(found, ["make here folder for 1", "tell PathTooLong  (2)"]);
}

/// Every deletion looks again at what proves it, and at everything that goes with it.
#[test]
fn a_deletion_checks_its_proof_and_what_is_inside() {
    let before = "1 d/ | 2 d/a=x";
    let run = |there: &str, here: &str| -> (Plan, RemoteTree) {
        let there = remote(there, "root", true);
        let (here, _) = local(here, 1, true);
        (
            plan(
                &base(before, binding()),
                &there,
                &here,
                &options(),
                &Rules::default(),
            ),
            there,
        )
    };
    let (found, _) = run("1 d/ !deleted | 2 d/a=x !deleted", before);
    let checks = found.steps[0].checks();
    assert!(checks.contains(&Check::RemoteGone(RemoteId::new("1"))));
    assert!(
        checks.iter().any(
            |check| matches!(check, Check::LocalHoldsOnly(_, contents) if contents.len() == 1)
        )
    );
    assert_eq!(found.steps[0].base.remove.len(), 2);
    let (found, _) = run(before, "");
    let checks = found.steps[0].checks();
    assert!(checks.iter().any(
        |check| matches!(check, Check::LocalStillAbsent(path, _) if path.path().ends_with("d/a"))
    ));
    assert!(
        checks.iter().any(
            |check| matches!(check, Check::RemoteHoldsOnly(_, contents) if contents.len() == 1)
        )
    );
}

/// `before` and `here` with a hundred files each, `gone` of them deleted here, after others were
/// deleted there lately.
fn after_others(gone: usize, lately: usize) -> Vec<String> {
    let before = many(100);
    let there = remote(&before, "root", false);
    let (here, paths) = local(&many(100 - gone), 1, false);
    let base = base_alone(&before).deleted_lately(Lately {
        local: 0,
        remote: lately,
    });
    let found = plan(&base, &there, &here, &options(), &Rules::default());
    text(&found, &there, &paths)
}

fn ids(numbers: impl IntoIterator<Item = usize>) -> Vec<RemoteId> {
    let numbers = numbers.into_iter();
    numbers.map(|n| RemoteId::new(&n.to_string())).collect()
}

/// Neither the clock nor a smaller number ends a question: only the answer does, or that nothing of it would
/// be deleted.
#[test]
fn what_was_asked_is_not_deleted_without_an_answer() {
    let before = many(100);
    let asked = |numbers: Vec<usize>| {
        let asked = ids(numbers).into_iter().map(|id| (Side::Remote, id));
        with(|options| options.asked = asked.collect())
    };
    let missing = |gone: usize, options: &Options| {
        let there = remote(&before, "root", false);
        let (here, _) = local(&many(100 - gone), 1, false);
        plan(
            &base_alone(&before),
            &there,
            &here,
            options,
            &Rules::default(),
        )
    };
    // One of them is enough, and the stop is about everything that would be deleted.
    let found = missing(2, &asked(vec![7, 100]));
    assert!(found.withheld && found.steps.is_empty());
    assert_eq!(found.stops.len(), 1);
    let stop = &found.stops[0];
    assert_eq!(
        (stop.side, stop.reason),
        (Side::Remote, StopReason::TooMany)
    );
    let mut files = stop.files.clone();
    files.sort_unstable();
    let mut both = ids([99, 100]);
    both.sort_unstable();
    assert_eq!(files, both);
    // All of it is here again: the others go below the limits.
    let found = missing(2, &asked(vec![7, 8]));
    assert_eq!((found.stops.len(), found.steps.len()), (0, 2));
    assert!(!found.withheld);
    // It was asked about on the other side.
    let other = with(|options| options.asked = vec![(Side::Local, RemoteId::new("100"))]);
    assert_eq!(missing(2, &other).steps.len(), 2);
    // Every one that was asked about is decided.
    let mut decided = asked(vec![99, 100]);
    let decide = |id: &str| Decision {
        side: Side::Remote,
        id: RemoteId::new(id),
        choice: Choice::Delete,
    };
    decided.decisions = vec![decide("99"), decide("100")];
    assert_eq!(missing(2, &decided).steps.len(), 2);
    decided.decisions.pop();
    let found = missing(2, &decided);
    assert_eq!(found.stops[0].files, ids([100]));
    assert!(found.steps.is_empty(), "nor is the one with an answer");
}

/// Until the drive says what became of them nobody can be asked, and nothing is done.
#[test]
fn what_is_not_certain_yet_withholds_the_plan_without_a_stop() {
    let before = many(3);
    let base = base_alone(&before);
    let (here, _) = local(&before, 1, false);
    let there = "1 f0001=x | 2 f0002=x !unlisted | 3 f0003=x !unlisted";
    let there = remote(there, "root", false);
    let asked = with(|options| options.asked = vec![(Side::Local, RemoteId::new("3"))]);
    let found = plan(&base, &there, &here, &asked, &Rules::default());
    assert!(found.withheld && found.stops.is_empty() && found.steps.is_empty());
    assert!(!found.questions.is_empty() && !found.is_empty());
    assert_eq!(found.still_asked, asked.asked);
}

/// A question is over when nothing of it is left to do, however it was answered.
#[test]
fn a_question_is_over_when_its_answer_is_carried_out() {
    let before = many(10);
    let base = base_alone(&before);
    let there = remote(&before, "root", false);
    let asked = |choice: Option<Choice>| {
        with(|options| {
            options.asked = vec![(Side::Remote, RemoteId::new("10"))];
            options.decisions = choice
                .map(|choice| Decision {
                    side: Side::Remote,
                    id: RemoteId::new("10"),
                    choice,
                })
                .into_iter()
                .collect();
        })
    };
    let still = |here: &str, options: &Options| {
        let (here, _) = local(here, 1, false);
        let found = plan(&base, &there, &here, options, &Rules::default());
        (!found.still_asked.is_empty(), found.steps.len())
    };
    assert_eq!(still(&many(9), &asked(None)), (true, 0));
    assert_eq!(still(&many(9), &asked(Some(Choice::Delete))), (true, 1));
    let (is_open, steps) = still(&many(9), &asked(Some(Choice::BringBack)));
    assert!(is_open && steps > 0);
    // It is here again, whatever becomes of another.
    let others = before.replace("1 f0001=x | ", "");
    assert_eq!(still(&before, &asked(None)), (false, 0));
    assert_eq!(still(&others, &asked(None)), (false, 1));
    // The base does not have it any more: it was deleted, or is a new file.
    let gone = base_alone(&many(9));
    let (here, _) = local(&many(9), 1, false);
    let there = remote(&many(9), "root", false);
    let found = plan(&gone, &there, &here, &asked(None), &Rules::default());
    assert!(found.still_asked.is_empty() && found.is_empty());
    // Each file by itself: one is back, and the other is still missing.
    let mut both = asked(None);
    let others = both.asked.clone();
    both.asked.insert(0, (Side::Remote, RemoteId::new("1")));
    let there = remote(&before, "root", false);
    let found = plan(&base, &there, &here, &both, &Rules::default());
    assert_eq!(found.still_asked, others);
}

/// What was decided about a file that is on both sides again is over, also while a part of the folder cannot be
/// looked at.
#[test]
fn what_came_back_is_named_though_not_everything_was_seen() {
    let before = "1 d/ | 2 d/a=x | 3 b=y | 4 c=z";
    let base = base_alone(before);
    let there = remote("1 d/ | 2 d/a=x | 3 b=y", "root", false);
    let (here, _) = local("1 d/ !partial | 3 b=y | 4 c=z", 1, false);
    let options = with(|options| {
        options.asked = ["2", "3", "4"]
            .map(|id| (Side::Local, RemoteId::new(id)))
            .into();
        // "d/a" and "c" are not on both sides, as far as anybody knows; nobody asked about "1".
        options.decisions = ["1", "2", "3", "4"]
            .map(|id| Decision {
                side: Side::Local,
                id: RemoteId::new(id),
                choice: Choice::Delete,
            })
            .into();
    });
    let found = plan(&base, &there, &here, &options, &Rules::default());
    assert_eq!(found.came_back, [(Side::Local, RemoteId::new("3"))]);
}

#[test]
fn what_was_deleted_lately_counts_too() {
    // 30 % of the 120 files there were before.
    assert_eq!(after_others(16, 20).len(), 16);
    assert_eq!(after_others(17, 20), ["stop: 17 of 100 Remote TooMany"]);
    // Nothing left to delete is nothing to ask.
    assert_eq!(after_others(0, 90), [""; 0]);
    // The other side has its own count.
    let before = many(100);
    let there = remote(&before, "root", false);
    let (here, _) = local(&many(75), 1, false);
    let base = base_alone(&before).deleted_lately(Lately {
        local: 40,
        remote: 0,
    });
    let found = plan(&base, &there, &here, &options(), &Rules::default());
    assert_eq!((found.stops.len(), found.steps.len()), (0, 25));
}

#[test]
fn deletions_waiting_for_a_hash_count() {
    let before = many(100);
    let gone = before.replace("=x", "=x !deleted") + " | 900 stays=x";
    let here = before.replace("=x", "=x !touched !unhashed");
    let found = alone(&before, &gone, &here, &options());
    let asks = found.iter().filter(|line| line.starts_with("hash "));
    assert_eq!(asks.count(), 100, "{found:?}");
    // One of them proven would be deleted alone, were the others not counted.
    let one = here.replacen(" !touched !unhashed", "", 1);
    let found = alone(&before, &gone, &one, &options());
    assert!(
        !found.iter().any(|line| line.starts_with("trash")),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|line| line.starts_with("stop")),
        "{found:?}"
    );
}

#[test]
fn only_an_exclusion_the_user_chose_is_not_counted() {
    let inside = many(100).replace(" f", " d/f");
    // The folder with all of them is excluded.
    let all = format!("900 d/ | {inside}");
    let excluded = all.replacen("d/ ", "d/ !excluded ", 1);
    let found = alone(&all, &excluded, &all, &options());
    assert_eq!(found, ["trash d +100 Excluded"]);
    // They are moved there into one that is.
    let before = format!("900 d/ | {}", many(100));
    let here = many(100);
    let found = alone(&before, &excluded, &here, &options());
    assert_eq!(found, ["stop: 100 of 100 Local TooMany"]);
    let back = with(|options| options.decisions = decide(Side::Local, 100, Choice::BringBack));
    let found = alone(&before, &excluded, &here, &back);
    assert!(
        !found.iter().any(|line| line.starts_with("trash")),
        "{found:?}"
    );
    let delete = with(|options| options.decisions = decide(Side::Local, 100, Choice::Delete));
    let found = alone(&before, &excluded, &here, &delete);
    let trashed = found.iter().filter(|line| line.starts_with("trash"));
    assert_eq!(trashed.count(), 100, "{found:?}");
}

/// Such an item leaves the base before its folder does. Once it stayed in there without one, and the
/// next plan took it for a part of the excluded folder and moved it to the trash.
#[test]
fn download_only_leaves_what_was_moved_out_of_an_excluded_folder() {
    let options = download_only();
    for (before, there, here, forgotten) in [
        (
            "1 d/ | 2 d/a=x | 3 d/b=y",
            "1 d/ !excluded | 2 d/a=x | 3 d/b=y",
            "1 d/ | 2 a=x | 3 d/b=y",
            vec!["forget 2"],
        ),
        (
            "1 d/ | 2 d/a=x | 3 d/b=y",
            "1 d/ !excluded | 2 d/a=x | 3 d/b=y",
            "1 d/ | 2 a=new | 3 d/b=y",
            vec!["forget 2"],
        ),
        (
            "1 d/ | 2 d/a/ | 4 d/a/c=x | 3 d/b=y",
            "1 d/ !excluded | 2 d/a/ | 4 d/a/c=x | 3 d/b=y",
            "1 d/ | 2 a/ | 4 a/c=x | 3 d/b=y",
            vec!["forget 4", "forget 2"],
        ),
    ] {
        let rest = vec!["trash d +1 Excluded", "tell InExcluded a (2)"];
        let expected = [forgotten, rest].concat();
        assert_eq!(planned(before, there, here, &options), expected);
    }
}

/// Only this computer follows: nothing goes up, so what is only here stays, and the folder with it once
/// the rest is gone.
#[test]
fn download_only_keeps_what_is_only_here_in_an_excluded_folder() {
    let options = download_only();
    let here = "1 d/ | 2 d/a=x | 53 d/mine=z | 54 d/n/ | 2054 d/n/b=y";
    let there = "1 d/ !excluded | 2 d/a=x";
    let told = [
        "tell InExcluded d/mine",
        "tell InExcluded d/n",
        "tell InExcluded d/n/b",
    ];
    assert_eq!(
        planned("1 d/ | 2 d/a=x", there, here, &options),
        [&["trash d/a +0 Excluded"][..], &told].concat()
    );
    let here = here.replace(" | 2 d/a=x", "");
    assert_eq!(
        planned("1 d/", there, &here, &options),
        [&["forget 1", "tell HoldsUnsynced d (1)"][..], &told].concat()
    );
}

/// Everything that stays leaves the base in one step: after a part of it the rest would look new, and go
/// up beside what the drive has.
#[test]
fn what_stays_of_an_excluded_folder_leaves_the_base_at_once() {
    let before = "1 d/ | 2 d/a=x | 3 d/e/ | 4 d/e/b=y";
    let there = "1 d/ !excluded | 2 d/a=new | 3 d/e/ | 4 d/e/b=new";
    let found = plan_of(before, there, before);
    let [step] = &*found.steps else {
        panic!("{found:?}");
    };
    assert_eq!(step.base.forget, Some(RemoteId::new("1")));
    let mut others: Vec<&str> = step.base.remove.iter().map(RemoteId::as_str).collect();
    others.sort_unstable();
    assert_eq!(others, ["2", "3", "4"]);
    // Nobody deleted them.
    assert_eq!(step.base.deleted, None);
}

/// What is missing here in a folder that is, or was, left out: by the base, the drive, the folder here
/// and the folders that were chosen again.
#[test]
fn what_went_missing_in_a_folder_that_was_left_out_is_not_deleted() {
    let all = "1 d/ | 2 d/a=x | 3 d/e/ | 4 d/e/b=y | 5 c=z";
    let out = all.replacen("d/ ", "d/ !excluded ", 1);
    for (before, there, here, returned, expected) in [
        // Nothing was ever left out.
        (all, all, "5 c=z", "", ""),
        // It is left out now.
        (all, &*out, "5 c=z", "", "1 2 3 4"),
        (all, &*out, "1 d/ | 2 d/a=x", "", "3 4"),
        // It was, and only what is in it counts.
        (all, all, "1 d/ | 3 d/e/ | 4 d/e/b=y", "1", "2"),
        (all, all, "", "1", "1 2 3 4"),
        // One in it was.
        (all, all, "", "3", "3 4"),
        // Moved away here, which is a move.
        (
            all,
            all,
            "5 c=z | 53 f/ | 1 f/d/ | 2 f/d/a=x | 3 f/d/e/ | 4 f/d/e/b=y",
            "1",
            "",
        ),
        // Moved out of it on the drive, or into it.
        (
            all,
            "1 d/ | 2 a=x | 3 d/e/ | 4 d/e/b=y | 5 c=z",
            "1 d/ | 3 d/e/ | 4 d/e/b=y | 5 c=z",
            "1",
            "2",
        ),
        (
            all,
            "1 d/ | 2 d/a=x | 3 d/e/ | 4 d/e/b=y | 5 d/c=z",
            "1 d/ | 2 d/a=x | 3 d/e/ | 4 d/e/b=y",
            "1",
            "5",
        ),
        // The folder is gone from the drive, and from the base.
        (all, "2 a=x | 5 c=z", "5 c=z", "1", "1 2 3 4"),
        // The limit: one that was moved into it here, and went with it before anybody looked, is not known
        // to have been in there. It counts as deleted.
        (
            "1 d/ | 2 d/a=x | 3 c/ | 4 c/f=y",
            "1 d/ !excluded | 2 d/a=x | 3 c/ | 4 c/f=y",
            "3 c/",
            "",
            "1 2",
        ),
        // Nobody looked at everything.
        (all, all, "5 c=z | 0 .=", "1", ""),
        (all, all, "missing", "1", ""),
        // Asya Drive took it away.
        (
            "1 d/ | 2 d/a=x !removing-here",
            "1 d/ | 2 d/a=x",
            "1 d/",
            "1",
            "",
        ),
    ] {
        let returned = returned.split(' ').filter(|id| !id.is_empty());
        let found = not_deleted(
            &base(before, binding()),
            &remote(there, "root", true),
            &local(here, 1, true).0,
            &returned.map(RemoteId::new).collect::<HashSet<_>>(),
            None,
            &Rules::default(),
        );
        let found: Vec<&str> = found.iter().map(RemoteId::as_str).collect();
        assert_eq!(found.join(" "), expected, "{there}, {here}");
    }
}

/// The folder was left out, moved from and deleted while nobody looked, then chosen again: the base has
/// forgotten it, and not the file the user had moved out of it. That stays where it was moved.
#[test]
fn what_was_moved_out_of_a_folder_the_base_forgot_stays_there() {
    let forgotten = |there: &str, here: &str| {
        // The base without the folder: the file still names it.
        let all = base("1 d/ | 2 d/a=x", binding());
        let items = all.items().iter().filter(|item| item.id.as_str() != "1");
        let base = Base::new(binding(), items.cloned().collect()).unwrap();
        let there = remote(there, "root", true);
        let (local, paths) = local(here, 1, true);
        let plan = plan(&base, &there, &local, &options(), &Rules::default());
        text(&plan, &there, &paths)
    };
    assert_eq!(
        forgotten("1 d/ | 2 d/a=x", "2 a=x"),
        ["make here d for 1", "move there 2 to /a"]
    );
    // Somebody moved it there meanwhile: the drive has the last word, as ever.
    assert_eq!(
        forgotten("1 d/ | 2 b=x", "2 a=x"),
        ["move here a to b", "make here d for 1"]
    );
}

/// A file the drive gives no hash of cannot be compared: it waits for one, and then stays and says why.
#[test]
fn a_file_without_a_hash_there_waits_and_then_stays_in_an_excluded_folder() {
    let before = "1 d/ | 2 d/a=x !no-hash";
    let there = "1 d/ !excluded | 2 d/a=x !no-hash";
    let waits = with(|options| options.awaits_hashes = true);
    assert_eq!(planned(before, there, "=", &waits), Vec::<String>::new());
    let told = [
        "forget 1 with 2",
        "tell HoldsUnsynced d (1)",
        "tell NoHash d/a (2)",
    ];
    assert_eq!(planned(before, there, "=", &options()), told);
    assert_eq!(planned(before, there, "=", &download_only()), told);
    // With the folder gone from the base it is still told, for the same reason.
    for options in [options(), download_only()] {
        let later = planned("", there, "51 d/ | 52 d/a=x", &options);
        assert!(later.contains(&"tell NoHash d/a".to_owned()), "{later:?}");
        assert!(!later.iter().any(|line| line.starts_with("trash")));
    }
    // Once there is a hash it goes.
    assert_eq!(
        planned(before, "1 d/ !excluded | 2 d/a=x", "=", &waits),
        ["trash d +1 Excluded"]
    );
}

/// What stays of a folder is told as long as it is there, also where nothing is uploaded.
#[test]
fn download_only_goes_on_telling_what_stayed_of_an_excluded_folder() {
    let there = "1 d/ !excluded | 2 d/a=x";
    let here = "51 d/ | 52 d/a=mine | 53 d/n/ | 54 d/n/b=y";
    let found = planned("", there, here, &download_only());
    assert_eq!(found, ["tell InExcluded d/a", "tell InExcluded d/n/b"]);
}

/// The base after `steps`, which only take items out of it.
fn left_by<'s>(before: &Base, steps: impl Iterator<Item = &'s Step>) -> Base {
    let mut items = before.items().to_vec();
    for step in steps {
        assert_eq!((&step.base.place, step.base.facts), (&None, false));
        items.retain(|item| {
            step.base.forget.as_ref() != Some(&item.id) && !step.base.remove.contains(&item.id)
        });
    }
    Base::new(binding(), items).unwrap()
}

/// What was moved out of an excluded folder and cannot follow on the drive, then the plans after the
/// first: after all of it, and after each of its steps with only those it waits for.
#[test]
fn what_was_moved_out_of_an_excluded_folder_is_not_trashed_by_a_later_plan() {
    let file = "1 d/ | 2 d/a=x | 3 d/b=y";
    let folder = "1 d/ | 2 d/a/ | 4 d/a/c=x | 3 d/b=y";
    // The mode, the base, what is outside of the folder here, and what is told at the end.
    let (down, both) = (download_only(), options());
    for (options, before, outside, told) in [
        (&down, file, "2 a=x", vec![]),
        (&down, file, "2 a=new", vec![]),
        (&down, file, "2 a=x !unhashed", vec![]),
        (&down, folder, "2 a/ | 4 a/c=x", vec![]),
        (&both, file, "2 a:b=x", vec!["tell LocalName a:b"]),
        (&both, file, "2 a:b=new", vec!["tell LocalName a:b"]),
        (
            &both,
            folder,
            "2 a:b/ | 4 a:b/c=x",
            vec!["tell LocalName a:b"],
        ),
        (
            &both,
            file,
            "54 x:y/ | 2 x:y/a=x",
            vec!["tell LocalName x:y"],
        ),
        // A package has the name there.
        (&both, file, "2 p=x", vec!["tell TakenThere p"]),
    ] {
        let there = before.replacen("d/", "d/ !excluded", 1) + " | 5 p=package !other";
        let before = base(before, binding());
        let there = remote(&there, "root", true);
        let all = format!("1 d/ | 3 d/b=y | {outside}");
        let found = plan(
            &before,
            &there,
            &local(&all, 1, true).0,
            options,
            &Rules::default(),
        );
        let trashes = |step: &Step| matches!(step.action, Action::TrashLocal { .. });
        let next = |steps: Vec<&Step>| {
            let is_gone = steps.iter().any(|step| trashes(step));
            let (here, paths) = local(if is_gone { outside } else { &all }, 1, true);
            let base = left_by(&before, steps.into_iter());
            let next = plan(&base, &there, &here, options, &Rules::default());
            (text(&next, &there, &paths), next)
        };
        assert!(found.steps.iter().any(trashes), "{outside}: {found:?}");
        let last = u32::try_from(found.steps.len()).unwrap();
        for cut in (0..last).map(StepId) {
            let ran = |other: &StepId| *other == cut || waits(&found, cut, *other);
            let steps = (0..last).map(StepId).filter(ran);
            let (lines, next) = next(steps.map(|id| &found.steps[id.0 as usize]).collect());
            for step in &next.steps {
                if let Action::TrashLocal { at, .. } = &step.action {
                    assert!(at.path().starts_with("d"), "{outside}, {cut:?}: {lines:?}");
                }
            }
        }
        let (lines, next) = next(found.steps.iter().collect());
        assert_eq!(lines, told, "{outside}");
        assert!(next.is_empty());
    }
}

/// The folder waits for the move on the drive, which can fail: until it is done, only the folder in
/// the base says that the item was moved out of it.
#[test]
fn an_excluded_folder_leaves_the_base_after_what_was_moved_out_of_it() {
    let before = "1 d/ | 2 d/a=x | 3 d/b=y";
    let there = "1 d/ !excluded | 2 d/a=x | 3 d/b=y";
    for here in [
        "1 d/ | 2 a=x | 3 d/b=y",
        "1 d/ | 2 a=new | 3 d/b=y",
        "1 d/ | 53 n/ | 2 n/a=x | 3 d/b=y",
        // The folder itself is gone here, so it is only forgotten.
        "2 a=x",
    ] {
        let found = plan_of(before, there, here);
        let (moved, _) = step(&found, |action| matches!(action, Action::MoveRemote { .. }));
        let folder = RemoteId::new("1");
        let leaves = |step: &Step| {
            step.base.remove.contains(&folder) || step.base.forget.as_ref() == Some(&folder)
        };
        let mut steps = (0..).map(StepId).zip(&found.steps);
        let (left, _) = steps.find(|(_, step)| leaves(step)).unwrap();
        assert!(waits(&found, left, moved), "{here}: {found:?}");
    }
}

/// A base from before, or one that lost the folder in any other way.
#[test]
fn an_item_whose_folder_left_the_base_is_never_trashed_for_an_excluded_one() {
    let all = base("1 d/ | 2 d/a=x", binding());
    let items = all.items().iter().filter(|item| item.id.as_str() != "1");
    let before = Base::new(binding(), items.cloned().collect()).unwrap();
    let there = remote("1 d/ !excluded | 2 d/a=x", "root", true);
    for options in [options(), download_only()] {
        for here in [
            "2 a=x",
            "1 d/ | 2 a=x",
            "1 d/ | 2 a=x !unhashed",
            "1 d/ | 2 d/a=x",
            "53 n/ | 2 n/a=x",
        ] {
            let (here, paths) = local(here, 1, true);
            let found = plan(&before, &there, &here, &options, &Rules::default());
            let lines = text(&found, &there, &paths);
            assert!(lines.contains(&"forget 2".to_owned()), "{lines:?}");
            let trashes = |step: &Step| matches!(step.action, Action::TrashLocal { .. });
            assert!(!found.steps.iter().any(trashes), "{lines:?}");
        }
    }
}

/// Without birth times a renamed file is a new one and a deleted one with the same number. Only once
/// the base has the new one does the number no longer speak against the deletion.
#[test]
fn a_deletion_waits_for_the_items_that_have_its_number() {
    let recycles = |action: &Action| matches!(action, Action::DeleteRemote { .. });
    let found = plan_of("1 a=x !no-birth", "1 a=x", "1 b=x !no-birth");
    let (upload, _) = step(&found, |action| matches!(action, Action::Upload { .. }));
    assert!(waits(&found, step(&found, recycles).0, upload));
    // A folder waits for everything that was in it.
    let found = plan_of(
        "1 d/ !no-birth | 2 d/a=x !no-birth",
        "1 d/ | 2 d/a=x",
        "1 e/ !no-birth | 2 e/a=x !no-birth",
    );
    let (upload, _) = step(&found, |action| matches!(action, Action::Upload { .. }));
    assert!(waits(&found, step(&found, recycles).0, upload));
}

/// Only a capital changed in a name, without birth times: the new name is that of the old item on
/// the drive, so neither could go first.
#[test]
fn a_changed_capital_without_birth_times_comes_to_rest() {
    let before = base("1 a=x !no-birth", binding());
    let there = remote("1 a=x", "root", true);
    let (here, paths) = local("1 A=x !no-birth", 1, true);
    let first = plan(&before, &there, &here, &options(), &Rules::default());
    assert_eq!(text(&first, &there, &paths), ["forget 1"]);
    let before = left_by(&before, first.steps.iter());
    let second = plan(&before, &there, &here, &options(), &Rules::default());
    assert_eq!(
        text(&second, &there, &paths),
        ["move here A to a", "record A = 1"]
    );
}

fn plan_of(before: &str, there: &str, here: &str) -> Plan {
    let there = remote(there, "root", true);
    let (here, _) = local(here, 1, true);
    plan(
        &base(before, binding()),
        &there,
        &here,
        &options(),
        &Rules::default(),
    )
}

/// The path is the one the folder has here now, not the one the base has.
#[test]
fn a_deletion_is_proven_at_the_path_the_folder_has_now() {
    let found = plan_of("1 d/ | 2 d/a=x", "1 d/ | 2 d/a=x", "1 d:x/");
    let checks: Vec<Check> = found.steps.iter().flat_map(Step::checks).collect();
    let absent = checks.iter().find_map(|check| match check {
        Check::LocalStillAbsent(path, identity) => Some((path.path(), identity.inode)),
        _ => None,
    });
    assert_eq!(absent, Some(("d:x/a".into(), 2)));
}

fn step(found: &Plan, is: impl Fn(&Action) -> bool) -> (StepId, &Step) {
    (0..)
        .map(StepId)
        .zip(&found.steps)
        .find(|(_, step)| is(&step.action))
        .unwrap()
}

/// Whether `later` waits for `earlier`, itself or through others.
fn waits(found: &Plan, later: StepId, earlier: StepId) -> bool {
    found.steps[later.0 as usize]
        .after
        .iter()
        .any(|step| *step == earlier || waits(found, *step, earlier))
}

#[test]
fn a_folder_moves_after_every_step_whose_path_goes_through_it() {
    let found = plan_of(
        "1 d/ | 2 x/ | 3 y=x | 4 e/",
        "4 f/ | 1 e/ | 2 d/ | 3 e/y=x",
        "1 d/ | 2 x/ | 3 y=x | 4 e/",
    );
    let move_from = |name: &'static str| {
        step(&found, move |action| {
            matches!(action, Action::MoveLocal { from, .. } if from.name.to_str() == Some(name))
        })
        .0
    };
    assert!(waits(&found, move_from("d"), move_from("y")));
    assert!(waits(&found, move_from("x"), move_from("d")));
}

/// Folders turned inside out: no order of the steps ever has the base say that each is in the other.
#[test]
fn a_place_is_recorded_after_that_of_its_folder() {
    let found = plan_of(
        "1 a/ | 2 a/b/ | 3 a/f=x",
        "2 b/ | 1 b/a/ | 3 b/a/f=x",
        "2 b/ | 1 b/a/ | 3 b/a/f=x",
    );
    let recorded = |id: &str| {
        (0..)
            .map(StepId)
            .zip(&found.steps)
            .find(|(_, step)| step.id == Some(RemoteId::new(id)) && step.base.place.is_some())
            .unwrap()
            .0
    };
    assert!(waits(&found, recorded("1"), recorded("2")));
    // Where the folder itself is still inside it by the base, the place has to wait.
    let found = plan_of(
        "1 a/ | 2 a/b/ | 3 a/f=x",
        "1 a/ !deleted | 2 b/ | 3 a/f=x !deleted",
        "2 b/ | 1 b/a/ | 3 b/a/f=x",
    );
    let (_, made) = step(&found, |action| {
        matches!(action, Action::CreateRemoteFolder { .. })
    });
    assert_eq!(made.base.place, None);
}

/// Without birth times only its place tells what became of a file.
#[test]
fn a_file_whose_folder_left_the_base_is_not_deleted_without_birth_times() {
    let kept = |text: &str| {
        let items = base(text, binding()).items().to_vec();
        let items = items.into_iter().filter(|item| item.id.as_str() != "1");
        asya_drive_sync::Base::new(binding(), items.collect()).unwrap()
    };
    let run = |before: &str| {
        let before = kept(before);
        let there = remote("1 lost+found/ | 2 lost+found/a=x", "root", true);
        let (here, _) = local("", 1, true);
        let found = plan(&before, &there, &here, &options(), &Rules::default());
        let deletes = |step: &Step| matches!(step.action, Action::DeleteRemote { .. });
        found.steps.iter().any(deletes)
    };
    assert!(!run("1 lost+found/ | 2 lost+found/a=x !no-birth"));
    assert!(run("1 lost+found/ | 2 lost+found/a=x"));
}

#[test]
fn what_is_forgotten_goes_before_what_takes_its_place() {
    for (before, there, here) in [
        ("1 a=x !removing-here", "1 a=x !deleted | 2 a=y", "52 a=z"),
        ("1 c/ | 2 d/", "1 e/ | 2 d/ !deleted", "2 e/"),
    ] {
        let found = plan_of(before, there, here);
        let (forget, _) = step(&found, |action| *action == Action::Forget);
        let (other, _) = step(&found, |action| {
            matches!(action, Action::KeepBoth { .. } | Action::Record { .. })
        });
        assert!(waits(&found, other, forget), "{found:?}");
    }
}

/// A step that fails leaves the base as good as it was.
#[test]
fn an_upload_or_a_download_over_a_file_never_forgets_its_item_first() {
    // The file was saved by renaming, and the old one is still here.
    let found = plan_of("1 a=x", "1 a=x", "51 a=new | 1 a~=x");
    let (_, update) = step(&found, |action| matches!(action, Action::Update { .. }));
    let adopt = update.base.adopt.as_ref().unwrap();
    assert_eq!(update.base.forget, None);
    assert_eq!(adopt.local.identity.inode, 51);
    assert_eq!(adopt.local.mtime, Timestamp::NEVER);
    assert_eq!(adopt.local_hash, None);
    // The same with a newer version there: here nothing was changed.
    let found = plan_of("1 a=x", "1 a=new", "51 a=x | 1 a~=x");
    let (_, replace) = step(&found, |action| matches!(action, Action::Replace { .. }));
    let adopt = replace.base.adopt.as_ref().unwrap();
    assert_eq!(replace.base.forget, None);
    assert_eq!(adopt.local.identity.inode, 51);
    assert_eq!(adopt.local_hash, Some(Hash::new("x")));
}

/// What is left of a file Asya Drive deleted before a crash may be another hard link of it, which is
/// one item with a new file on the drive by now. The deletion counts all the same.
#[test]
fn a_deletion_before_a_crash_counts_when_a_hard_link_is_left() {
    let options = with(|options| options.limits = Limits::new(50, 10).unwrap());
    let found = alone(
        "1 a=x !removing-here | 2 b=y | 3 c=z",
        "1 a=x !deleted | 2 b=y !deleted | 3 c=z | 4 d=n",
        "1 d=x | 2 b=y | 3 c=z",
        &options,
    );
    assert_eq!(found, ["stop: 1 of 3 Local TooMany"]);
}

#[test]
fn a_conflict_name_fits_the_path_limit() {
    let short = with(|options| options.path_limit = 40);
    let long = "a-name-of-thirty-letters-or-so";
    let found = planned(
        &format!("1 {long}=x"),
        &format!("1 {long}=drive"),
        &format!("1 {long}=here"),
        &short,
    );
    let [line] = &found[..] else {
        panic!("{found:?}")
    };
    let copy = line.split(" as ").nth(1).unwrap();
    let copy = copy.trim_end_matches(", forget 1 first");
    assert!(copy.len() <= 40 && copy.contains("(conflict"), "{copy}");
}

/// Every file gets the name of the next one, and the last one's new name is taken: looked at again
/// one by one, without starting over for each.
#[test]
fn a_long_chain_of_names_blocked_at_its_end_is_quick() {
    let count = 20_000;
    let named = |shift: usize| {
        (1..=count)
            .map(|number| format!("{} f{:04}=x", 10_000 + number, number + shift))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let (before, there) = (named(0), named(1));
    let here = format!("{before} | 90001 f{:04}=x !link", count + 1);
    let there = remote(&there, "root", false);
    let (here, _) = local(&here, 1, false);
    let start = std::time::Instant::now();
    let found = plan(
        &base_alone(&before),
        &there,
        &here,
        &options(),
        &Rules::default(),
    );
    assert_eq!(found.steps, []);
    assert!(found.reports.len() >= count);
    // A second at most, were it not for the slowest of machines.
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

/// What follows from the user's word about pages that were deleted here: it holds for the documents it
/// names, never for another, and is no reason to stop.
#[test]
fn a_deleted_page_is_followed_only_by_what_the_user_said() {
    let rules = Rules {
        repeat: true,
        ..Rules::default()
    };
    let decide = |id: &str, choice| {
        with(|options| {
            options.limits = Limits::new(1, 1).unwrap();
            options.decisions = vec![Decision {
                side: Side::Remote,
                id: RemoteId::new(id),
                choice,
            }];
        })
    };
    let before = "2 d/ | 1 d/Plan.html=p !doc !page:1 | 3 d/Notes.html=n !doc !page:3";
    let found = |options: &Options| planned_by(&rules, before, "=", "", options);
    assert_eq!(
        found(&decide("1", Choice::Delete)),
        ["recycle 1 +0", "tell LinkDeleted  (3)"]
    );
    let back = found(&decide("1", Choice::BringBack));
    for line in ["make here d for 2", "download 1 to d/Plan.html"] {
        assert!(back.iter().any(|found| found == line), "{back:?}");
    }
    assert!(back.iter().any(|line| line == "tell LinkDeleted  (3)"));
    assert!(!back.iter().any(|line| line.starts_with("recycle")));
    // While only downloading nothing is asked, since nothing goes to the drive.
    let quiet = download_only();
    assert_eq!(found(&quiet), Vec::<String>::new());
    let both = with(|options| {
        options.decisions = ["1", "3"]
            .map(|id| Decision {
                side: Side::Remote,
                id: RemoteId::new(id),
                choice: Choice::Delete,
            })
            .to_vec();
    });
    assert_eq!(found(&both), ["recycle 2 +2"]);
}

/// The document waits for the user's answer, and no question to the drive or the disk is out: what wants its name is told
/// why it does not go up.
#[test]
fn what_waits_for_a_name_that_waits_for_the_user_is_told() {
    let before = "1 Plan.html=p !doc !page:1";
    let found = planned(before, "1 New.html=n !doc", "51 New.html=z", &options());
    assert_eq!(found.len(), 2, "{found:?}");
    for line in ["tell LinkDeleted  (1)", "tell TakenThere New.html"] {
        assert!(found.iter().any(|found| found == line), "{found:?}");
    }
    // While there is a step, which may never be done, it is given beside the reports.
    let found = plan_of(before, "1 New.html=n !doc", "51 New.html=z | 52 other=o");
    assert_eq!(found.steps.len(), 1, "{found:?}");
    let reasons = |reports: &[asya_drive_sync::Report]| {
        let reasons = reports.iter().map(|report| report.reason);
        reasons.collect::<Vec<_>>()
    };
    assert_eq!(
        reasons(&found.reports),
        [asya_drive_sync::Reason::LinkDeleted]
    );
    assert_eq!(
        reasons(&found.waiting),
        [asya_drive_sync::Reason::TakenThere]
    );
}

/// The first page was removed and a copy of it is left, somewhere else: that is the page now.
#[test]
fn a_copy_takes_the_place_of_a_page_that_is_gone() {
    let rules = Rules {
        repeat: true,
        ..Rules::default()
    };
    let before = "1 Plan.html=p !doc !page:1 | 2 d/";
    let here = "51 d/Plan.html=p !page:1 | 2 d/";
    let found = planned_by(&rules, before, "=", here, &options());
    assert!(
        found.contains(&"move there 1 to /2/Plan.html".to_owned()),
        "{found:?}"
    );
    assert!(
        !found
            .iter()
            .any(|line| line.starts_with("tell") || line.starts_with("recycle")),
        "{found:?}"
    );
}

/// The user put the page of another document over an ordinary file. Nothing takes a page for a content: it is told,
/// and not planned again and again.
#[test]
fn a_page_in_the_place_of_a_file_is_told_and_never_sent() {
    let rules = Rules {
        repeat: true,
        ..Rules::default()
    };
    let found = |there: &str, options: &Options| {
        planned_by(&rules, "1 a=x", there, "1 a=p !page:9", options)
    };
    assert_eq!(found("=", &options()), ["tell LinkCopy a (1)"]);
    assert_eq!(
        found("1 a=x !deleted", &options()),
        ["forget 1", "tell LinkCopy a"]
    );
    // The drive's new version comes, and the page stays beside it.
    assert_eq!(
        found("1 a=y", &options()),
        ["keep both 1 and a as a (conflict, laptop, 2026-12-22), forget 1 first"]
    );
}

/// After a resync that may have lost something, an ordinary file is uploaded again. A page would bring
/// nothing back.
#[test]
fn a_page_is_never_uploaded_after_a_resync() {
    let rules = Rules {
        repeat: true,
        ..Rules::default()
    };
    let options = with(|options| options.resync = Some(Resync::UploadDifferences));
    let before = "1 Plan.html=p !doc !page:1";
    for there in ["1 Plan.html=p !doc !notfound", "1 New.html=n !doc"] {
        let found = planned_by(&rules, before, there, "=", &options);
        assert!(
            !found
                .iter()
                .any(|line| line.starts_with("upload") || line.starts_with("keep both")),
            "{found:?}"
        );
    }
}
