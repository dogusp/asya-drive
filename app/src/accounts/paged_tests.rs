use asya_drive_ipc::types::{ActivityKind, ConflictVersion, KeptVersion};
use proptest::prelude::*;

use super::*;

fn entry(id: u64) -> ActivityEntry {
    ActivityEntry {
        id,
        kind: ActivityKind::Downloaded,
        name: Some(format!("{id}.txt")),
        folder: String::new(),
        count: 1,
        at: 0,
        moved_from: None,
        other_name: None,
        opened_by: None,
    }
}

fn item(id: u32) -> IssueItem {
    IssueItem {
        id: format!("{id:06}"),
        item: None,
        name: format!("{id}.txt"),
        folder: String::new(),
        reason: None,
        same_name: None,
        detail: None,
        trashed: None,
        local: true,
        since: i64::from(id),
        retry_at: None,
    }
}

/// What a daemon with these files answers.
fn page(files: &[u32], asked: &Cursor) -> (Vec<IssueItem>, bool) {
    let after = match asked {
        Cursor::After(id) => id.clone(),
        _ => String::new(),
    };
    let mut rows = files
        .iter()
        .map(|id| item(*id))
        .filter(|item| item.id > after);
    let taken: Vec<IssueItem> = rows.by_ref().take(PAGE as usize).collect();
    (taken, rows.next().is_some())
}

/// Answers all that `list` asks for; gives how many pages that took.
fn read(list: &mut Paged<IssueItem>, files: &[u32]) -> usize {
    let mut asked = 0;
    let mut next = list.due();
    while let Some(cursor) = next {
        asked += 1;
        assert!(asked < 100_000, "it never stops asking");
        let (rows, more) = page(files, &cursor);
        next = list.take(&cursor, rows, more).or_else(|| list.due());
    }
    asked
}

fn numbers(list: &Paged<IssueItem>) -> Vec<u32> {
    list.rows().map(|row| row.id.parse().unwrap()).collect()
}

fn look(files: &mut Paged<IssueItem>, first: u32, last: u32) {
    files.see(Some(&item(first).id), Some(&item(last).id));
}

#[test]
fn a_long_list_is_held_in_part() {
    let files: Vec<u32> = (0..100_000).collect();
    let mut list = Paged::default();
    assert!(!list.known());
    assert_eq!(read(&mut list, &files), 1, "one page until someone looks");
    assert!(list.known() && list.more());
    let mut top = 0;
    while top < 2_000 {
        look(&mut list, top, top + 15);
        read(&mut list, &files);
        let held = numbers(&list);
        assert!(held.len() <= PAGES * PAGE as usize);
        assert!(held.contains(&top) && held.contains(&(top + 15)));
        top += 15;
    }
    // And back to the first row.
    while top > 0 {
        top -= 15;
        look(&mut list, top, top + 15);
        read(&mut list, &files);
        assert!(numbers(&list).contains(&top));
    }
    assert_eq!(numbers(&list)[..3], [0, 1, 2]);
}

#[test]
fn an_empty_list_is_known_after_one_question() {
    let mut list = Paged::default();
    assert_eq!(read(&mut list, &[]), 1);
    assert!(list.known() && !list.more());
    assert_eq!(list.rows().count(), 0);
}

#[test]
fn what_is_on_screen_stays_while_rows_join_before_it() {
    let files: Vec<u32> = (0..3_000).map(|n| n * 2).collect();
    let mut list = Paged::default();
    read(&mut list, &files);
    for top in (0..2_000).step_by(20) {
        look(&mut list, top, top + 20);
        read(&mut list, &files);
    }
    // As many again join before what is held and in the middle of it.
    let all: Vec<u32> = (0..6_000).collect();
    list.renew();
    read(&mut list, &all);
    let held = numbers(&list);
    assert!(held.contains(&1_980) && held.contains(&2_000));
    assert!(held.windows(2).all(|two| two[1] == two[0] + 1), "no hole");
}

#[test]
fn what_is_read_again_takes_the_place_of_the_old_in_one_step() {
    let files: Vec<u32> = (0..250).collect();
    let mut list = Paged::default();
    read(&mut list, &files);
    look(&mut list, 80, 99);
    read(&mut list, &files);
    look(&mut list, 180, 199);
    read(&mut list, &files);
    assert_eq!(list.rows().count(), 250);
    list.renew();
    let first = list.due().unwrap();
    let changed: Vec<u32> = (0..250).filter(|n| n % 2 == 0).collect();
    let (rows, more) = page(&changed, &first);
    let second = list.take(&first, rows, more).unwrap();
    assert_eq!(list.rows().count(), 250, "still the old ones");
    // News meanwhile: once more afterwards.
    list.renew();
    let (rows, more) = page(&changed, &second);
    assert_eq!(list.take(&second, rows, more), None);
    assert_eq!(numbers(&list), changed);
    assert_eq!(list.due(), Some(Cursor::Start));
}

#[test]
fn a_question_that_fails_is_asked_again_only_on_request() {
    let mut list: Paged<IssueItem> = Paged::default();
    let cursor = list.due().unwrap();
    assert_eq!(list.due(), None, "one at a time");
    list.fail(&Cursor::Before(3));
    assert!(!list.failed(), "not what was asked");
    list.fail(&cursor);
    assert!(list.failed() && !list.known());
    assert_eq!(list.due(), None);
    list.retry();
    assert_eq!(read(&mut list, &[1, 2]), 1);
    assert_eq!(numbers(&list), [1, 2]);
}

#[test]
fn an_answer_to_another_question_is_dropped() {
    let mut list = Paged::default();
    let cursor = list.due().unwrap();
    list.restart();
    assert_eq!(list.take(&cursor, vec![item(1)], false), None);
    assert_eq!(list.rows().count(), 0);
    assert_eq!(list.due(), Some(Cursor::Start));
}

#[test]
fn a_daemon_that_repeats_itself_is_not_asked_for_ever() {
    let mut list = Paged::default();
    let start = list.due().unwrap();
    list.take(&start, vec![item(1), item(2)], true);
    look(&mut list, 1, 2);
    let next = list.due().unwrap();
    list.take(&next, vec![item(1), item(2)], true);
    assert_eq!(numbers(&list), [1, 2]);
    assert_eq!(list.due(), None);
}

#[test]
fn a_list_that_counts_down_and_one_that_never_changes_go_on_too() {
    let mut list = Paged::default();
    list.take(&Cursor::Start, vec![entry(9)], true);
    assert_eq!(list.rows().count(), 0, "nothing was asked");
    let start = list.due().unwrap();
    list.take(&start, vec![entry(9), entry(8)], true);
    list.see(Some("9"), Some("8"));
    assert_eq!(list.due(), Some(Cursor::Before(8)));

    let file = |name: &str| StopFile {
        name: name.to_owned(),
        folder: "Photos".to_owned(),
        size: None,
        online_only: None,
    };
    let mut list = Paged::default();
    let start = list.due().unwrap();
    list.take(&start, vec![file("a"), file("b")], true);
    list.see(Some("Photos/a"), None);
    let next = list.due().unwrap();
    assert_eq!(next, Cursor::Offset(2));
    list.take(&next, vec![file("c")], true);
    list.see(Some("Photos/c"), None);
    assert_eq!(list.due(), Some(Cursor::Offset(3)));
}

fn conflict(id: u64) -> Conflict {
    let version = ConflictVersion {
        folder: String::new(),
        name: format!("{id}.txt"),
        size: 1,
        modified_at: 0,
    };
    Conflict {
        id,
        generation: "g".to_owned(),
        remote: version.clone(),
        local: version,
        uploaded: false,
        happened_at: 0,
        offers: vec![KeptVersion::Remote],
        under_way: None,
        trouble: None,
    }
}

fn listed(ids: &[u64], next: Option<u64>, not_found: u64) -> (Vec<Listed>, bool) {
    Listed::of(ConflictPage {
        conflicts: ids.iter().copied().map(conflict).collect(),
        next,
        not_found,
        waits_for: None,
    })
}

fn ids(list: &Paged<Listed>) -> Vec<u64> {
    list.rows()
        .filter_map(Listed::conflict)
        .map(|conflict| conflict.id)
        .collect()
}

/// The daemon leaves out files it doesn't find, so a page can be empty with more after it.
#[test]
fn a_page_without_a_conflict_leads_to_the_next() {
    let mut list: Paged<Listed> = Paged::default();
    assert_eq!(list.due(), Some(Cursor::Start));
    let (rows, more) = listed(&[], Some(40), 3);
    list.take(&Cursor::Start, rows, more);
    assert!(list.known() && list.more());
    let end = list.rows().last().map(Paging::key);
    list.see(end.as_deref(), end.as_deref());
    assert_eq!(list.due(), Some(Cursor::Before(40)));
    let (rows, more) = listed(&[39, 12], None, 1);
    list.take(&Cursor::Before(40), rows, more);
    assert!(!list.more());
    assert_eq!(ids(&list), [39, 12]);
    assert_eq!(list.unlisted(), 4);
}

/// Those that can't be listed are counted in the pages that were let go, too, and in none of them twice.
#[test]
fn what_cannot_be_listed_is_counted_over_the_whole_list() {
    let pages = PAGES as u64 + 3;
    // Every page has a hundred conflicts, and three that were not found.
    let answer = |asked: &Cursor| {
        let after = match asked {
            Cursor::Before(id) => id / 1_000 - 1,
            _ => pages - 1,
        };
        let numbers: Vec<u64> = (1..=u64::from(PAGE)).rev().collect();
        let ids: Vec<u64> = numbers.iter().map(|n| after * 1_000 + n).collect();
        listed(&ids, (after > 0).then_some(after * 1_000), 3)
    };
    let mut list: Paged<Listed> = Paged::default();
    let read = |list: &mut Paged<Listed>| {
        let mut next = list.due();
        while let Some(cursor) = next {
            let (rows, more) = answer(&cursor);
            next = list.take(&cursor, rows, more).or_else(|| list.due());
        }
    };
    let look = |list: &mut Paged<Listed>, last: bool| {
        let row = if last {
            list.rows().last()
        } else {
            list.rows().next()
        };
        let key = row.map(Paging::key);
        list.see(key.as_deref(), key.as_deref());
    };
    read(&mut list);
    while list.more() {
        look(&mut list, true);
        read(&mut list);
    }
    assert!(list.earlier());
    assert_eq!(list.unlisted(), 3 * pages);
    // Read once more, and back at the top.
    list.renew();
    read(&mut list);
    assert_eq!(list.unlisted(), 3 * pages);
    while list.earlier() {
        look(&mut list, false);
        read(&mut list);
    }
    assert!(list.more());
    assert_eq!(list.unlisted(), 3 * PAGES as u64);
}

#[test]
fn what_is_known_to_be_so_shows_before_the_list_is_read_again() {
    let mut list: Paged<Listed> = Paged::default();
    list.due();
    let (rows, more) = listed(&[9, 8, 7], None, 0);
    list.take(&Cursor::Start, rows, more);
    list.see(Some("9"), Some("8"));
    list.edit(|row| {
        if let Listed::Conflict(conflict) = row
            && conflict.id == 8
        {
            conflict.under_way = Some(KeptVersion::Local);
        }
        row.conflict().is_none_or(|conflict| conflict.id != 9)
    });
    assert_eq!(ids(&list), [8, 7]);
    let kept = list.rows().next().and_then(Listed::conflict).unwrap();
    assert_eq!(kept.under_way, Some(KeptVersion::Local));
}

proptest! {
    /// Wherever the reader goes and whatever comes and goes meanwhile, the rows held are the
    /// daemon's, without a hole or a repeat, once every question is answered.
    #[test]
    fn the_rows_held_are_the_daemons(
        steps in prop::collection::vec(
            (0u32..3_000, prop::collection::vec((0u32..3_000, any::<bool>()), 0..40)),
            1..25,
        ),
    ) {
        let mut files: std::collections::BTreeSet<u32> = (0..3_000).step_by(3).collect();
        let mut list = Paged::default();
        for (at, changes) in steps {
            for (file, here) in changes {
                if here {
                    files.insert(file);
                } else {
                    files.remove(&file);
                }
            }
            let now: Vec<u32> = files.iter().copied().collect();
            list.renew();
            read(&mut list, &now);
            let held = numbers(&list);
            if !held.is_empty() {
                let row = at as usize % held.len();
                look(&mut list, held[row], held[(row + 12).min(held.len() - 1)]);
                read(&mut list, &now);
            }
            let held = numbers(&list);
            prop_assert!(held.len() <= PAGES * PAGE as usize);
            prop_assert_eq!(held.is_empty(), now.is_empty());
            if let (Some(first), Some(last)) = (held.first(), held.last()) {
                let expected: Vec<u32> = files.range(*first..=*last).copied().collect();
                prop_assert_eq!(&held, &expected);
                prop_assert_eq!(list.more(), files.range(last + 1..).next().is_some());
            }
        }
    }
}
