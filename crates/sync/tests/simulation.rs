//! Random courses of events on both sides ([`asya_drive_sync::simulation`]): nothing is lost and
//! both sides come to rest, and the same courses find every fault planted on purpose.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use asya_drive_sync::simulation::{
    Bug, Seen, run, run_on, run_online, run_online_on, run_read_only,
};
use proptest::prelude::*;

proptest! {
    #[test]
    fn nothing_is_lost_and_both_sides_agree(
        bytes in proptest::collection::vec(any::<u8>(), 0..1000),
    ) {
        if let Err(error) = run(&bytes, Bug::None) {
            return Err(TestCaseError::fail(error));
        }
    }

    #[test]
    fn nothing_is_lost_where_the_disk_ignores_capitals(
        bytes in proptest::collection::vec(any::<u8>(), 0..1000),
    ) {
        if let Err(error) = run_on(&bytes, Bug::None, true) {
            return Err(TestCaseError::fail(error));
        }
    }

    /// No online-only file is ever taken for a content, nothing is lost with one, and the plan after the
    /// last one is empty.
    #[test]
    fn nothing_is_lost_with_files_on_demand(
        bytes in proptest::collection::vec(any::<u8>(), 0..1000),
    ) {
        if let Err(error) = run_online(&bytes, Bug::None) {
            return Err(TestCaseError::fail(error));
        }
    }

    #[test]
    fn nothing_is_lost_with_files_on_demand_where_the_disk_ignores_capitals(
        bytes in proptest::collection::vec(any::<u8>(), 0..1000),
    ) {
        if let Err(error) = run_online_on(&bytes, Bug::None, true) {
            return Err(TestCaseError::fail(error));
        }
    }

    /// Of a drive that takes no changes nothing is changed, what is made here stays, and what the drive has
    /// is here in the end, also what was deleted or edited here.
    #[test]
    fn a_drive_that_takes_no_changes_is_here_whole_and_nothing_is_lost(
        bytes in proptest::collection::vec(any::<u8>(), 0..1000),
        online in any::<bool>(),
    ) {
        if let Err(error) = run_read_only(&bytes, Bug::None, online) {
            return Err(TestCaseError::fail(error));
        }
    }
}

/// A crash cut a deletion short before it was counted, and its folder is left out right after: it counts all the same.
#[test]
fn a_deletion_in_a_folder_left_out_after_a_crash_is_counted() {
    let bytes = include_bytes!("courses/left_out_after_a_crash.bin");
    if let Err(error) = run_online_on(bytes, Bug::None, true) {
        panic!("{error}");
    }
}

/// An online-only file is moved into a folder that cannot be synced, a program copies it there and the first
/// one is deleted: the item stays on the drive for the copy, which is told with its folder.
#[test]
fn a_copy_of_an_online_only_file_in_a_told_folder_stands_for_it() {
    let bytes = include_bytes!("courses/a_mark_copied_into_a_told_folder.bin");
    if let Err(error) = run_online_on(bytes, Bug::None, true) {
        panic!("{error}");
    }
}

/// The same bytes on every machine: a planted fault has to be found, not found by luck.
fn course(seed: u64) -> Vec<u8> {
    course_of(seed, 600)
}

fn course_of(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_be_bytes()[0]
        })
        .collect()
}

/// Does `work` for each seed, on all processors, and gives the answers in the seeds' order.
fn for_each<T: Send>(seeds: &[u64], work: impl Fn(u64) -> T + Sync) -> Vec<T> {
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    let next = AtomicUsize::new(0);
    let answers = Mutex::new(Vec::with_capacity(seeds.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let answer = work(*seed);
                    answers.lock().unwrap().push((*seed, answer));
                }
            });
        }
    });
    let mut answers = answers.into_inner().unwrap();
    answers.sort_by_key(|(seed, _)| seeds.iter().position(|known| known == seed));
    answers.into_iter().map(|(_, answer)| answer).collect()
}

#[test]
fn the_courses_reach_everything() {
    let mut all = Seen::default();
    let seeds: Vec<u64> = (1..=2400).collect();
    for seen in for_each(&seeds, |seed| {
        run(&course(seed), Bug::None).unwrap_or_else(|error| panic!("{seed}: {error}"))
    }) {
        all.plans += seen.plans;
        all.steps += seen.steps;
        all.refused += seen.refused;
        all.crashes += seen.crashes;
        all.stops += seen.stops;
        all.asked += seen.asked;
        all.conflicts += seen.conflicts;
        all.trashed += seen.trashed;
        all.recycled += seen.recycled;
        all.interim += seen.interim;
        all.spared += seen.spared;
        all.forgotten += seen.forgotten;
    }
    println!("{all:?}");
    for (what, count) in [
        ("refused", all.refused),
        ("crashes", all.crashes),
        ("stops", all.stops),
        ("asked", all.asked),
        ("conflicts", all.conflicts),
        ("trashed", all.trashed),
        ("recycled", all.recycled),
        ("interim", all.interim),
        ("spared", all.spared),
        ("forgotten", all.forgotten),
    ] {
        assert!(count > 20, "{what}: {count}");
    }
}

/// The same bytes on every machine, with a drive that takes no changes.
#[test]
fn the_courses_end_with_a_drive_that_takes_no_changes() {
    let seeds: Vec<u64> = (1..=2400).collect();
    let mut conflicts = 0;
    for seen in for_each(&seeds, |seed| {
        run_read_only(&course(seed), Bug::None, seed % 2 == 0)
            .unwrap_or_else(|error| panic!("{seed}: {error}"))
    }) {
        assert_eq!(seen.recycled, 0, "something was deleted there");
        conflicts += seen.conflicts;
    }
    assert!(conflicts > 20, "{conflicts}");
}

/// Windows' and macOS' disks: the same courses, where `a` and `A` cannot both be in a folder.
#[test]
fn the_courses_end_on_a_disk_that_ignores_capitals_too() {
    let seeds: Vec<u64> = (1..=2400).collect();
    for_each(&seeds, |seed| {
        run_on(&course(seed), Bug::None, true).unwrap_or_else(|error| panic!("{seed}: {error}"))
    });
}

#[test]
fn the_courses_with_files_on_demand_reach_everything() {
    let mut all = Seen::default();
    let seeds: Vec<u64> = (1..=2400).collect();
    for seen in for_each(&seeds, |seed| {
        run_online(&course(seed), Bug::None).unwrap_or_else(|error| panic!("{seed}: {error}"))
    }) {
        all.shown += seen.shown;
        all.renewed += seen.renewed;
        all.fetched += seen.fetched;
        all.freed += seen.freed;
        all.unshown += seen.unshown;
        all.settled += seen.settled;
        all.opened += seen.opened;
        all.emptied += seen.emptied;
        all.broken += seen.broken;
        all.stayed += seen.stayed;
        all.kept_aside += seen.kept_aside;
        all.crashes += seen.crashes;
        all.conflicts += seen.conflicts;
    }
    println!("{all:?}");
    for (what, count) in [
        ("shown", all.shown),
        ("renewed", all.renewed),
        ("fetched", all.fetched),
        ("freed", all.freed),
        ("unshown", all.unshown),
        ("settled", all.settled),
        ("opened", all.opened),
        ("crashes", all.crashes),
        ("conflicts", all.conflicts),
        ("emptied", all.emptied),
    ] {
        assert!(count > 20, "{what}: {count}");
    }
    // It takes more than one thing going wrong for these.
    for (what, count) in [
        ("broken", all.broken),
        ("stayed", all.stayed),
        ("kept aside", all.kept_aside),
    ] {
        assert!(count > 0, "{what} was never reached");
    }
}

#[test]
fn the_courses_with_files_on_demand_end_on_a_disk_that_ignores_capitals_too() {
    let seeds: Vec<u64> = (1..=2400).collect();
    for_each(&seeds, |seed| {
        run_online_on(&course(seed), Bug::None, true)
            .unwrap_or_else(|error| panic!("{seed}: {error}"))
    });
}

#[test]
fn every_fault_planted_in_files_on_demand_is_found() {
    for bug in [
        Bug::MarksUnseen,
        Bug::FreesUnchecked,
        Bug::RenewsUnchecked,
        Bug::RemovesUnchecked,
        Bug::RecordsStale,
    ] {
        let found = (1..=40_000).find(|seed| {
            let bytes = course(*seed);
            run_online(&bytes, bug).is_err() && run_online(&bytes, Bug::None).is_ok()
        });
        println!("{bug:?}: found by course {found:?}");
        assert!(found.is_some(), "{bug:?} was not found");
    }
}

#[test]
fn a_disk_that_ignores_capitals_has_to_be_known_as_one() {
    let found = (1..=2400).find(|seed| {
        let bytes = course(*seed);
        run_on(&bytes, Bug::CapitalsUnknown, true).is_err()
            && run_on(&bytes, Bug::None, true).is_ok()
    });
    assert!(found.is_some(), "nothing went wrong without knowing it");
}

/// Far more happens in these, and an earlier engine did not come to an end in the first two.
/// Courses beyond the ones above that did not end once, on every kind of disk.
#[test]
fn the_courses_that_did_not_end_once_end() {
    let seeds = [6644, 19422, 19545, 27225, 31548];
    for_each(&seeds, |seed| {
        for ignores_capitals in [false, true] {
            run_on(&course(seed), Bug::None, ignores_capitals)
                .unwrap_or_else(|error| panic!("{seed}, {ignores_capitals}: {error}"));
            run_online_on(&course(seed), Bug::None, ignores_capitals)
                .unwrap_or_else(|error| panic!("{seed} online, {ignores_capitals}: {error}"));
        }
    });
}

#[test]
fn long_courses_end_too() {
    let seeds: Vec<u64> = [1_031_471, 2_399_485].into_iter().chain(1..=100).collect();
    for_each(&seeds, |seed| {
        for length in [1200, 3000] {
            if let Err(error) = run(&course_of(seed, length), Bug::None) {
                panic!("{seed}: {error}");
            }
        }
    });
}

#[test]
fn every_planted_fault_is_found() {
    // Each with the course that finds it now; when the engine changes, another one may have to.
    for (bug, known) in [
        (Bug::NoChecks, 11),
        (Bug::TrustOmissions, 10),
        (Bug::TrustPartialScans, 67),
        (Bug::FoldersUnseen, 32),
        (Bug::OverwriteConflicts, 2),
        (Bug::MissingHashIsEqual, 2),
        (Bug::ForgetsLate, 968),
        (Bug::DeletesUnmarked, 11488),
        (Bug::NoStops, 3),
        (Bug::DeletionsForgotten, 54),
        (Bug::QuestionsForgotten, 3),
        (Bug::MovedOutForgotten, 1810),
        (Bug::LeftOutIsDeleted, 385),
    ] {
        // Only a course that is fine without the fault shows anything.
        let found = std::iter::once(known).chain(1..=40_000).find(|seed| {
            let bytes = course(*seed);
            run(&bytes, bug).is_err() && run(&bytes, Bug::None).is_ok()
        });
        println!("{bug:?}: found by course {found:?}");
        assert!(found.is_some(), "{bug:?} was not found");
    }
}
