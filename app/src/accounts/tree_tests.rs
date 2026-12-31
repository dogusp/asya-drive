use proptest::prelude::*;

use super::*;

/// A folder as the daemon lists it.
fn folder(id: &str, name: &str) -> RemoteSubfolder {
    RemoteSubfolder {
        id: id.to_owned(),
        name: name.to_owned(),
        contents: Some(FolderContents::default()),
        ..RemoteSubfolder::default()
    }
}

fn parent(id: &str, name: &str) -> RemoteSubfolder {
    RemoteSubfolder {
        has_subfolders: true,
        ..folder(id, name)
    }
}

fn page(subfolders: Vec<RemoteSubfolder>) -> RemoteFolderPage {
    RemoteFolderPage {
        files: 3,
        file_bytes: 1024,
        subfolders,
        ..RemoteFolderPage::default()
    }
}

/// Answers the next question, which is about `of`, with `subfolders`, and that nothing else is there.
fn gives(tree: &mut Tree, of: &str, subfolders: Vec<RemoteSubfolder>) {
    let ask = tree.next_ask(0).expect("a folder is to be read");
    assert_eq!((ask.folder.as_str(), ask.others), (of, false));
    tree.asked(&ask, 1);
    tree.folders_read(1, page(subfolders));
    // A large one waits until the user comes to its end.
    tree.read_on(of);
    let ask = tree.next_ask(0).expect("the rest of it follows");
    assert_eq!((ask.folder.as_str(), ask.others), (of, true));
    tree.asked(&ask, 2);
    tree.others_read(2, RemoteOtherPage::default());
}

/// A tree whose top level is there.
fn with(stored: &[&str], top: Vec<RemoteSubfolder>) -> Tree {
    let mut tree = Tree::new(stored.iter().map(|id| (*id).to_owned()).collect());
    tree.read_again();
    gives(&mut tree, TOP, top);
    tree
}

/// The rows as `level name mark`, with what is read or failed in brackets.
fn shown(tree: &Tree) -> Vec<String> {
    tree.walk()
        .into_iter()
        .map(|walked| {
            let what = match walked.row {
                TreeRow::Node { node, mark, .. } => {
                    let mark = match mark {
                        Some(Mark::Checked) => "+",
                        Some(Mark::Partly) => "~",
                        Some(Mark::Unchecked) => "-",
                        None => "?",
                    };
                    format!("{mark} {}", node.name)
                }
                TreeRow::Reading { count, .. } => format!("({count})"),
                TreeRow::Failed { .. } => "(failed)".to_owned(),
            };
            format!("{} {what}", walked.level)
        })
        .collect()
}

#[test]
fn folders_come_sorted_as_people_sort_them_and_only_when_all_are_there() {
    let mut tree = Tree::new(Vec::new());
    assert!(!tree.is_known());
    tree.read_again();
    let ask = tree.next_ask(0).unwrap();
    assert!(tree.asked(&ask, 1), "nothing of it shows yet");
    tree.folders_read(
        1,
        RemoteFolderPage {
            more: true,
            ..page(vec![folder("1", "Work"), folder("2", "Zoo")])
        },
    );
    assert!(!tree.is_known(), "half of them would jump");
    let ask = tree.next_ask(0).unwrap();
    assert_eq!(ask.after, Some(("Zoo".to_owned(), "2".to_owned())));
    tree.asked(&ask, 2);
    tree.folders_read(2, page(vec![folder("3", "alps"), folder("4", "wood")]));
    let ask = tree.next_ask(0).unwrap();
    assert!(ask.others && ask.after.is_none());
    tree.asked(&ask, 3);
    tree.others_read(
        3,
        RemoteOtherPage {
            others: vec![RemoteOther {
                id: "5".to_owned(),
                name: "Notes".to_owned(),
                kind: OtherKind::Notebook,
                name_problem: None,
            }],
            more: false,
        },
    );
    assert_eq!(
        shown(&tree),
        ["0 + alps", "0 ? Notes", "0 + wood", "0 + Work", "0 + Zoo"]
    );
    assert_eq!(tree.files(), Some((3, 1024)));
    assert!(tree.next_ask(0).is_none() && !tree.is_reading());
    assert_eq!(tree.turn("5"), Turned::Nothing, "it has no box");
}

#[test]
fn a_folder_opens_when_it_is_there_and_keeps_what_it_holds() {
    let mut tree = with(&[], vec![parent("a", "A"), folder("b", "B")]);
    assert!(!tree.toggle("b"), "there is nothing in it");
    assert!(tree.toggle("a"));
    assert_eq!(shown(&tree), ["0 + A", "0 + B"], "nothing is said at first");
    assert!(tree.is_slow("a"));
    assert_eq!(shown(&tree), ["0 + A", "1 (0)", "0 + B"]);
    gives(&mut tree, "a", vec![folder("c", "C")]);
    assert_eq!(shown(&tree), ["0 + A", "1 + C", "0 + B"]);
    assert_eq!(tree.path("c"), ["A", "C"]);
    assert_eq!(tree.parent_name("c"), Some("A"));
    assert!(tree.toggle("a"));
    assert_eq!(shown(&tree), ["0 + A", "0 + B"]);
    assert!(tree.toggle("a"));
    assert!(tree.next_ask(0).is_none(), "it is known");
    assert_eq!(shown(&tree).len(), 3);
}

#[test]
fn at_most_four_folders_are_read_at_once_the_last_opened_first() {
    let mut tree = with(
        &[],
        (0..60)
            .map(|n| parent(&format!("{n:02}"), &format!("{n:02}")))
            .collect(),
    );
    tree.toggle("03");
    tree.toggle("07");
    assert_eq!(tree.next_ask(0).unwrap().folder, "07");
    assert_eq!(tree.next_ask(3).unwrap().folder, "03");
    tree.toggle("09");
    assert_eq!(tree.next_ask(AT_ONCE), None);
    // A folder that was closed again is not read.
    tree.toggle("09");
    assert_eq!(tree.next_ask(0), None);

    // The asterisk opens the first fifty beside it, the first of them first.
    let mut tree = with(
        &[],
        (0..60)
            .map(|n| parent(&format!("{n:02}"), &format!("{n:02}")))
            .collect(),
    );
    tree.open_beside("30");
    let mut asked = Vec::new();
    while let Some(ask) = tree.next_ask(0) {
        asked.push(ask.folder);
    }
    assert_eq!((asked.len(), asked[0].as_str()), (SIBLINGS, "00"));
}

#[test]
fn a_very_large_folder_shows_in_part_and_is_read_on() {
    let mut tree = Tree::new(Vec::new());
    tree.read_again();
    let limit = usize::try_from(PAGE).unwrap();
    let mut given = 0;
    while let Some(ask) = tree.next_ask(0) {
        assert!(!ask.others);
        let request = u64::try_from(given).unwrap() + 1;
        tree.asked(&ask, request);
        let folders = (given..given + limit)
            .map(|n| folder(&format!("{n:06}"), &format!("{n:06}")))
            .collect();
        given += limit;
        tree.folders_read(
            request,
            RemoteFolderPage {
                more: true,
                ..page(folders)
            },
        );
        assert!(given <= SORTED + limit, "it stops once enough is there");
    }
    let rows = shown(&tree);
    assert_eq!(rows.len(), given + 1);
    assert_eq!(rows.last().unwrap(), &format!("0 ({given})"));
    assert!(!tree.is_reading(), "nobody waits for more");
    tree.read_on(TOP);
    assert!(tree.next_ask(0).unwrap().after.is_some());
}

#[test]
fn what_cannot_be_read_can_be_tried_again() {
    let mut tree = with(&[], vec![parent("a", "A")]);
    tree.toggle("a");
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 7);
    assert!(tree.failed(7));
    assert!(!tree.failed(7), "once");
    assert_eq!(shown(&tree), ["0 + A", "1 (failed)"]);
    // An answer that comes after all is of no question any more.
    tree.folders_read(7, page(vec![folder("c", "C")]));
    assert_eq!(shown(&tree), ["0 + A", "1 (failed)"]);
    tree.try_again("a");
    gives(&mut tree, "a", vec![folder("c", "C")]);
    assert_eq!(shown(&tree), ["0 + A", "1 + C"]);

    // Busy is no failure.
    tree.read_again();
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 8);
    assert_eq!(tree.was_busy(8, false), Some(TOP.to_owned()));
    assert_eq!((tree.busy(), tree.is_reading()), (1, true));
    tree.ask_again(TOP);
    let ask = tree.next_ask(0).unwrap();
    assert_eq!(ask.folder, TOP);

    // Gone from the drive: its row leaves.
    let mut tree = with(&[], vec![parent("a", "A"), folder("b", "B")]);
    tree.toggle("a");
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 9);
    tree.is_gone(9);
    assert_eq!(shown(&tree), ["0 + B"]);
}

#[test]
fn what_shows_is_read_again_and_stays_until_the_answer() {
    let mut tree = with(&[], vec![parent("a", "A"), parent("b", "B")]);
    tree.toggle("a");
    gives(&mut tree, "a", vec![folder("c", "C")]);
    tree.toggle("b");
    gives(&mut tree, "b", vec![folder("d", "D")]);
    tree.toggle("b");
    tree.turn("c");
    tree.read_again();
    assert_eq!(shown(&tree), ["0 ~ A", "1 - C", "0 + B"]);
    // One closed is read when it is opened.
    gives(
        &mut tree,
        TOP,
        vec![parent("a", "Another"), parent("b", "B")],
    );
    gives(&mut tree, "a", vec![folder("c", "C"), folder("e", "E")]);
    assert!(tree.next_ask(0).is_none());
    assert_eq!(shown(&tree), ["0 ~ Another", "1 - C", "1 + E", "0 + B"]);
    tree.toggle("b");
    assert_eq!(tree.next_ask(0).unwrap().folder, "b");
}

#[test]
fn sizes_that_are_not_known_are_missed() {
    let mut late = folder("a", "A");
    late.contents = None;
    let mut tree = with(&[], vec![late]);
    assert!(tree.lacks_sizes());
    tree.read_again();
    gives(&mut tree, TOP, vec![folder("a", "A")]);
    assert!(!tree.lacks_sizes());
}

#[test]
fn a_box_inside_an_unchecked_folder_waits_for_those_beside_it() {
    let mut tree = with(
        &["a"],
        vec![RemoteSubfolder {
            excluded: true,
            ..parent("a", "A")
        }],
    );
    tree.toggle("a");
    // A very large folder may show in part; here it is all there, but not yet its rest.
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    tree.folders_read(
        1,
        page(vec![folder("c", "C"), folder("d", "D"), folder("e", "E")]),
    );
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 2);
    tree.others_read(2, RemoteOtherPage::default());
    assert_eq!(shown(&tree), ["0 - A", "1 - C", "1 - D", "1 - E"]);
    assert_eq!(tree.turn("d"), Turned::Done);
    assert_eq!(shown(&tree), ["0 ~ A", "1 - C", "1 + D", "1 - E"]);
    assert_eq!(tree.selected().excluded, ["c", "e"]);
    assert!(tree.is_changed());

    // Read again meanwhile, and one of them fails: nothing changes, and that is said.
    tree.restore();
    assert!(!tree.is_changed());
    tree.levels.get_mut("a").unwrap().whole = false;
    assert_eq!(tree.turn("d"), Turned::Waits);
    assert!(tree.is_waiting());
    let ask = tree.next_ask(0).unwrap();
    assert_eq!(ask.folder, "a");
    tree.asked(&ask, 3);
    tree.failed(3);
    assert_eq!(tree.turn_waiting(), None);
    assert!(!tree.is_waiting() && !tree.is_changed());
}

#[test]
fn a_folder_with_something_left_out_that_was_never_shown_is_named_whole() {
    let partly = || RemoteSubfolder {
        partly: true,
        ..parent("a", "A")
    };
    let mut tree = with(&["deep"], vec![partly(), folder("b", "B")]);
    assert_eq!(shown(&tree), ["0 ~ A", "0 + B"]);
    assert_eq!(tree.turn("a"), Turned::Done);
    assert_eq!(shown(&tree), ["0 + A", "0 + B"]);
    let selected = tree.selected();
    assert_eq!(
        (&selected.excluded[..], &selected.include[..]),
        (&["deep".to_owned()][..], &["a".to_owned()][..])
    );
    // Once more: it is left out itself, and needs no word of its own.
    assert_eq!(tree.turn("a"), Turned::Done);
    let selected = tree.selected();
    assert_eq!(selected.excluded, ["a", "deep"]);
    assert_eq!(selected.include, [] as [String; 0]);
    tree.select_all();
    assert_eq!(tree.selected(), Selected::default());
}

/// Of six folders five show, and what is left out is the last one.
#[test]
fn a_folder_shown_in_part_keeps_its_dash_and_is_read_to_its_end_before_it_is_checked() {
    let six = || -> Vec<RemoteSubfolder> {
        (0..=SORTED)
            .map(|n| folder(&format!("s{n}"), &format!("{n}")))
            .collect()
    };
    let last = format!("s{SORTED}");
    let partly = RemoteSubfolder {
        partly: true,
        ..parent("a", "A")
    };
    let mut tree = with(&[last.as_str()], vec![partly]);
    tree.toggle("a");
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    let mut first = six();
    first.pop();
    // One more than is held back, so that it shows.
    first.push(folder("s", "49"));
    tree.folders_read(
        1,
        RemoteFolderPage {
            more: true,
            ..page(first)
        },
    );
    assert_eq!(shown(&tree).len(), SORTED + 3, "its row too");
    assert_eq!(tree.mark_of("a"), Mark::Partly, "the rest is not known");
    assert_eq!(tree.turn("a"), Turned::Waits);
    assert!(tree.is_waiting() && !tree.is_clearing());
    let ask = tree.next_ask(0).unwrap();
    assert!(ask.after.is_some(), "it goes on where it was");
    tree.asked(&ask, 2);
    tree.folders_read(2, page(vec![folder(&last, "5")]));
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 3);
    tree.others_read(3, RemoteOtherPage::default());
    assert_eq!(tree.turn_waiting(), Some(Turned::Done));
    assert_eq!(tree.mark_of("a"), Mark::Checked);
    assert_eq!(tree.selected(), Selected::default());

    // When the rest cannot be read nothing changes.
    tree.restore();
    tree.levels.get_mut("a").unwrap().whole = false;
    tree.levels.get_mut("a").unwrap().rows.pop();
    tree.nodes.remove(&last);
    assert_eq!(tree.turn("a"), Turned::Waits);
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 4);
    tree.failed(4);
    assert_eq!(tree.turn_waiting(), None);
    assert_eq!(tree.mark_of("a"), Mark::Partly);
    assert!(!tree.is_changed());
}

#[test]
fn clear_waits_for_the_rest_of_the_top_level() {
    let mut tree = Tree::new(Vec::new());
    assert_eq!(tree.select_none(), Turned::Nothing, "nothing is there");
    tree.read_again();
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    let first = (0..=SORTED)
        .map(|n| folder(&format!("s{n}"), &format!("{n}")))
        .collect();
    tree.folders_read(
        1,
        RemoteFolderPage {
            more: true,
            ..page(first)
        },
    );
    assert_eq!(tree.select_none(), Turned::Waits);
    assert!(tree.is_clearing() && !tree.is_changed());
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 2);
    tree.folders_read(2, page(vec![folder("z", "Z")]));
    assert_eq!(tree.turn_waiting(), Some(Turned::Waits), "not yet all");
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 3);
    tree.others_read(3, RemoteOtherPage::default());
    assert_eq!(tree.turn_waiting(), Some(Turned::Done));
    assert!(!tree.is_clearing());
    assert_eq!(tree.selected().excluded.len(), SORTED + 2);
}

fn absent(id: &str, above: &[&str]) -> AbsentFolder {
    AbsentFolder {
        id: id.to_owned(),
        above: above.iter().map(|id| (*id).to_owned()).collect(),
    }
}

/// The daemon says which folders are above one that is not here: the nearest that has a row stands for it.
#[test]
fn a_folder_that_is_not_here_shows_on_those_above_it_at_once() {
    let mut tree = with(&[], vec![parent("a", "A"), parent("b", "B")]);
    assert!(tree.not_here(&[absent("deep", &["a", "c"])], false));
    assert!(tree.next_ask(0).is_none(), "nothing is read for it");
    assert_eq!(shown(&tree), ["0 ~ A", "0 + B"]);
    tree.toggle("a");
    gives(&mut tree, "a", vec![parent("c", "C"), folder("d", "D")]);
    assert_eq!(shown(&tree), ["0 ~ A", "1 ~ C", "1 + D", "0 + B"]);
    tree.toggle("c");
    gives(&mut tree, "c", vec![folder("deep", "Deep")]);
    assert_eq!(
        shown(&tree),
        ["0 ~ A", "1 ~ C", "2 - Deep", "1 + D", "0 + B"]
    );
}

#[test]
fn a_click_above_a_folder_that_is_not_here_clears_the_right_ones() {
    let missing = [absent("deep", &["a", "c"]), absent("other", &["b"])];
    let mut tree = with(&[], vec![parent("a", "A"), parent("b", "B")]);
    tree.not_here(&missing, false);
    assert_eq!(tree.turn("a"), Turned::Done);
    assert_eq!(shown(&tree), ["0 + A", "0 ~ B"]);
    assert_eq!(tree.selected().excluded, ["other"]);
    assert_eq!(tree.selected().include, [] as [String; 0]);
    // One that is checked goes with all that is missing in it, and comes back with it.
    tree.turn("a");
    assert_eq!(tree.selected().excluded, ["a", "other"]);
    tree.turn("a");
    tree.turn("b");
    assert_eq!(tree.selected().excluded, [] as [String; 0]);
}

#[test]
fn another_folder_takes_out_what_only_the_first_did_not_have() {
    let mut tree = with(
        &[],
        vec![folder("a", "A"), folder("b", "B"), folder("c", "C")],
    );
    tree.not_here(&[absent("a", &[]), absent("b", &[])], false);
    // Turned on and off again: the user wants it off.
    tree.turn("b");
    tree.turn("b");
    tree.turn("c");
    assert!(tree.not_here(&[], true));
    assert_eq!(tree.selected().excluded, ["b", "c"]);
}

/// A folder that was read whole, closed and changed elsewhere stands for what the daemon says of it.
#[test]
fn a_folder_that_is_out_of_date_keeps_its_dash() {
    let mut tree = with(&[], vec![parent("a", "A")]);
    tree.toggle("a");
    gives(&mut tree, "a", vec![folder("b", "B")]);
    tree.toggle("a");
    // Another program leaves out a folder that is new in it.
    tree.store(vec!["new".to_owned()]);
    tree.read_again();
    let partly = RemoteSubfolder {
        partly: true,
        ..parent("a", "A")
    };
    gives(&mut tree, TOP, vec![partly]);
    assert_eq!(shown(&tree), ["0 ~ A"]);
    // It is read before it is checked.
    assert_eq!(tree.turn("a"), Turned::Waits);
    gives(&mut tree, "a", vec![folder("b", "B"), folder("new", "New")]);
    assert_eq!(tree.turn_waiting(), Some(Turned::Done));
    assert_eq!(tree.selected().excluded, [] as [String; 0]);
}

#[test]
fn what_the_daemon_leaves_out_comes_beside_what_the_user_did() {
    let mut tree = with(&[], vec![folder("a", "A"), folder("b", "B")]);
    let b = [absent("b", &[])];
    assert!(tree.not_here(&b, false));
    assert!(!tree.not_here(&b, false), "that is known");
    assert_eq!(shown(&tree), ["0 + A", "0 - B"]);
    assert!(tree.not_here(&[], false));
    assert_eq!(shown(&tree), ["0 + A", "0 + B"], "another folder has it");
    // Clicked and clicked back is chosen too, though it is what holds.
    tree.turn("b");
    tree.turn("b");
    assert!(tree.not_here(&b, true));
    assert_eq!(tree.mark_of("b"), Mark::Checked);
    tree.turn("a");
    assert!(!tree.leaves_out_stored());
    assert_eq!(tree.leave_out_stored(), Turned::Done);
    assert!(tree.leaves_out_stored());
    assert_eq!(tree.selected().excluded, ["a", "b"]);
}

#[test]
fn all_and_none_and_the_limit() {
    let mut tree = with(&["b"], vec![folder("a", "A"), folder("b", "B")]);
    assert_eq!(tree.select_none(), Turned::Done);
    assert_eq!(shown(&tree), ["0 - A", "0 - B"]);
    assert!(tree.leaves_out_more());
    tree.select_all();
    assert_eq!(shown(&tree), ["0 + A", "0 + B"]);
    assert!(tree.is_changed() && !tree.leaves_out_more());

    let many: Vec<String> = (0..EXCLUDED_MAX).map(|n| format!("known-{n}")).collect();
    let mut tree = Tree::new(many);
    tree.read_again();
    gives(&mut tree, TOP, vec![folder("a", "A")]);
    assert_eq!(tree.turn("a"), Turned::Full);
    assert!(!tree.is_changed(), "the last click is taken back");
}

#[test]
fn a_choice_made_elsewhere_is_news_only_to_one_who_chose() {
    let mut tree = with(&[], vec![folder("a", "A"), folder("b", "B")]);
    assert!(!tree.store(vec!["a".to_owned()]), "nothing was chosen here");
    assert_eq!(shown(&tree), ["0 - A", "0 + B"]);
    tree.turn("b");
    assert!(tree.store(Vec::new()));
    assert_eq!(shown(&tree), ["0 - A", "0 - B"], "the choice here stays");
    assert!(!tree.store(Vec::new()), "that is known");
    tree.restore();
    assert_eq!(shown(&tree), ["0 + A", "0 + B"]);
    // The same as was chosen here is no news either.
    tree.turn("b");
    assert!(!tree.store(vec!["b".to_owned()]));
    assert!(!tree.is_changed());
}

#[test]
fn a_folder_that_is_gone_leaves_the_choice() {
    let mut tree = with(&[], vec![folder("a", "A"), folder("b", "B")]);
    tree.turn("a");
    tree.turn("b");
    tree.look_for_lost();
    gives(&mut tree, TOP, vec![folder("b", "B")]);
    tree.forget_lost();
    assert_eq!(tree.selected().excluded, ["b"]);
}

/// A drive as the daemon has it: each folder's parent, a folder before what is in it.
#[derive(Debug, Clone)]
struct Drive {
    parents: Vec<Option<usize>>,
    /// What is left out.
    out: Vec<bool>,
}

impl Drive {
    fn new(parents: &[Option<usize>], stored: &[usize]) -> Self {
        let parents: Vec<Option<usize>> = parents
            .iter()
            .enumerate()
            .map(|(n, parent)| parent.filter(|parent| *parent < n))
            .collect();
        let mut drive = Self {
            out: vec![false; parents.len()],
            parents,
        };
        for folder in stored {
            if *folder < drive.parents.len() {
                drive.set(*folder, true);
            }
        }
        drive
    }

    fn is_in(&self, folder: usize, other: usize) -> bool {
        std::iter::successors(Some(folder), |folder| self.parents[*folder])
            .any(|above| above == other)
    }

    fn set(&mut self, folder: usize, out: bool) {
        for other in 0..self.parents.len() {
            if self.is_in(other, folder) {
                self.out[other] = out;
            }
        }
    }

    fn mark(&self, folder: usize) -> Mark {
        if self.out[folder] {
            Mark::Unchecked
        } else if (0..self.out.len()).any(|other| self.out[other] && self.is_in(other, folder)) {
            Mark::Partly
        } else {
            Mark::Checked
        }
    }

    /// What a click does on a box that shows `shown`, in the plainest words there are.
    fn turn(&mut self, folder: usize, shown: Mark) {
        if shown == Mark::Checked {
            self.set(folder, true);
            return;
        }
        self.set(folder, false);
        // The files of the folders above come too; what else is in them stays as it is.
        let mut next = self.parents[folder];
        while let Some(above) = next {
            self.out[above] = false;
            next = self.parents[above];
        }
    }

    /// The topmost folders left out.
    fn excluded(&self) -> Vec<String> {
        (0..self.out.len())
            .filter(|folder| {
                self.out[*folder] && !self.parents[*folder].is_some_and(|above| self.out[above])
            })
            .map(|folder| format!("f{folder}"))
            .collect()
    }

    /// What the daemon makes of a choice it is sent.
    fn left_out(&self, chosen: &Selected) -> Vec<bool> {
        let number = |id: &String| id[1..].parse::<usize>().unwrap();
        let include: Vec<usize> = chosen.include.iter().map(number).collect();
        let excluded: Vec<usize> = chosen
            .excluded
            .iter()
            .map(number)
            .filter(|folder| !include.iter().any(|whole| self.is_in(*folder, *whole)))
            .collect();
        (0..self.out.len())
            .map(|folder| excluded.iter().any(|out| self.is_in(folder, *out)))
            .collect()
    }

    /// Answers all that is asked, two folders at a time, as a daemon with a small page would.
    fn answer(&self, tree: &mut Tree) {
        while let Some(ask) = tree.next_ask(0) {
            tree.asked(&ask, 1);
            if ask.others {
                tree.others_read(1, RemoteOtherPage::default());
                continue;
            }
            let of = (ask.folder != TOP).then(|| ask.folder[1..].parse::<usize>().unwrap());
            let from = ask
                .after
                .map_or(0, |(_, id)| id[1..].parse::<usize>().unwrap() + 1);
            let rest: Vec<usize> = (from..self.parents.len())
                .filter(|folder| self.parents[*folder] == of)
                .collect();
            let more = rest.len() > 2;
            let subfolders = rest
                .into_iter()
                .take(2)
                .map(|folder| RemoteSubfolder {
                    id: format!("f{folder}"),
                    name: format!("Folder {folder}"),
                    has_subfolders: self.parents.contains(&Some(folder)),
                    excluded: self.out[folder],
                    partly: self.mark(folder) == Mark::Partly,
                    leaving: false,
                    contents: None,
                })
                .collect();
            tree.folders_read(
                1,
                RemoteFolderPage {
                    more,
                    ..page(subfolders)
                },
            );
        }
    }
}

/// What the user does.
#[derive(Debug, Clone, Copy)]
enum Does {
    Turn(usize),
    Toggle(usize),
    /// Scrolls to the end of what is there of a folder; of the top level for one there is not.
    ReadOn(usize),
    Clear,
    SelectAll,
}

fn does() -> impl Strategy<Value = Does> {
    prop_oneof![
        8 => (0usize..24).prop_map(Does::Turn),
        8 => (0usize..24).prop_map(Does::Toggle),
        4 => (0usize..32).prop_map(Does::ReadOn),
        1 => Just(Does::Clear),
        1 => Just(Does::SelectAll),
    ]
}

/// A part of `folder`, or of one below it, is not read yet.
fn shows_in_part(tree: &Tree, folder: &str) -> bool {
    tree.levels
        .iter()
        .any(|(id, level)| !level.whole && tree.is_at_or_below(id, folder))
}

proptest! {
    /// Whatever is opened, closed, read on and clicked in whatever order, the boxes show what the clicks
    /// meant, and the choice that is sent means the same to a daemon that knows the whole drive. Most
    /// folders are in the first few, so those have more than is shown at once.
    #[test]
    fn the_boxes_and_the_choice_mean_what_was_clicked(
        parents in prop::collection::vec(
            prop::option::weighted(0.75, prop_oneof![3 => 0usize..3, 1 => 0usize..24]),
            1..24,
        ),
        stored in prop::collection::vec(0usize..24, 0..4),
        steps in prop::collection::vec(does(), 0..30),
    ) {
        let drive = Drive::new(&parents, &stored);
        let mut wanted = drive.clone();
        let mut tree = Tree::new(drive.excluded());
        tree.read_again();
        drive.answer(&mut tree);
        for step in steps {
            let named = |folder| format!("f{folder}");
            match step {
                Does::Turn(folder) | Does::Toggle(folder)
                    if tree.node(&named(folder)).is_none() => continue,
                Does::Turn(folder) => {
                    let id = named(folder);
                    let mark = tree.mark_of(&id);
                    if tree.turn(&id) == Turned::Waits {
                        drive.answer(&mut tree);
                        prop_assert_eq!(tree.turn_waiting(), Some(Turned::Done));
                    }
                    wanted.turn(folder, mark);
                }
                Does::Toggle(folder) => {
                    tree.toggle(&named(folder));
                    drive.answer(&mut tree);
                }
                Does::ReadOn(folder) => {
                    let id = named(folder);
                    tree.read_on(if tree.node(&id).is_some() { &id } else { TOP });
                    drive.answer(&mut tree);
                }
                Does::Clear => {
                    if tree.select_none() == Turned::Waits {
                        prop_assert!(tree.is_clearing());
                        drive.answer(&mut tree);
                        prop_assert_eq!(tree.turn_waiting(), Some(Turned::Done));
                    }
                    wanted.out.fill(true);
                }
                Does::SelectAll => {
                    tree.select_all();
                    wanted.out.fill(false);
                }
            }
            prop_assert!(!tree.is_waiting());
            for walked in tree.walk() {
                if let TreeRow::Node { id, mark, .. } = walked.row {
                    let wanted = wanted.mark(id[1..].parse::<usize>().unwrap());
                    // A folder shown in part keeps its dash while its rest could have something left
                    // out. It never shows a check mark over something that is.
                    let unsure = mark == Some(Mark::Partly)
                        && wanted == Mark::Checked
                        && shows_in_part(&tree, id);
                    prop_assert!(unsure || mark == Some(wanted), "{} {:?} {:?}", id, mark, wanted);
                }
            }
            prop_assert_eq!(drive.left_out(&tree.selected()), wanted.out.clone());
        }
        tree.restore();
        prop_assert!(!tree.is_changed());
        prop_assert_eq!(drive.left_out(&tree.selected()), drive.out.clone());
    }
}

fn names(path: &[&str]) -> Vec<String> {
    path.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_folder_is_sought_level_by_level() {
    let mut tree = with(
        &[],
        vec![parent("plans", "Plans"), folder("other", "Other")],
    );
    let path = names(&["Plans", "Next year"]);
    assert_eq!(tree.seek(&path), Sought::Reading);
    gives(&mut tree, "plans", vec![folder("next", "Next year")]);
    assert_eq!(tree.seek(&path), Sought::Found("next".to_owned()));
    // The folders above it are open now.
    assert!(shown(&tree).iter().any(|row| row.contains("Next year")));
    assert_eq!(tree.seek(&names(&["Plans", "Gone"])), Sought::Gone);
    assert_eq!(tree.seek(&names(&["Nowhere", "Next year"])), Sought::Gone);
    assert_eq!(tree.seek(&[]), Sought::Gone, "the top is no folder");
}

#[test]
fn a_level_that_fails_is_neither_gone_nor_read_by_itself() {
    let mut tree = with(&[], vec![parent("plans", "Plans")]);
    let path = names(&["Plans", "Next year"]);
    assert_eq!(tree.seek(&path), Sought::Reading);
    let ask = tree.next_ask(0).expect("the folder is to be read");
    tree.asked(&ask, 7);
    tree.failed(7);
    assert_eq!(tree.seek(&path), Sought::Reading);
    assert_eq!(tree.next_ask(0), None, "it waits for its row");
    tree.try_again("plans");
    gives(&mut tree, "plans", vec![folder("next", "Next year")]);
    assert_eq!(tree.seek(&path), Sought::Found("next".to_owned()));
}

#[test]
fn the_way_is_read_only_when_all_of_each_level_is() {
    let mut tree = with(
        &[],
        vec![parent("plans", "Plans"), folder("other", "Other")],
    );
    let path = names(&["Plans", "Next year"]);
    assert_eq!(tree.way(&[]), Way::Read(TOP.to_owned()));
    assert_eq!(tree.way(&path), Way::Reading);
    let ask = tree.next_ask(0).expect("the folder is to be read");
    tree.asked(&ask, 7);
    tree.failed(7);
    assert_eq!(tree.way(&path), Way::Failed);
    assert_eq!(tree.next_ask(0), None, "it isn't asked for by itself");
    tree.try_all_again();
    gives(&mut tree, "plans", vec![folder("next", "Next year")]);
    assert_eq!(tree.way(&path), Way::Read("next".to_owned()));
    assert_eq!(tree.way(&names(&["Plans", "Gone"])), Way::Gone);
    // What was read before the connection was lost may be old.
    tree.disconnected();
    assert_eq!(tree.way(&[]), Way::Reading);
}

/// Its folder on this computer is another one now: what was left out around a folder stays out.
#[test]
fn what_was_left_out_for_good_does_not_come_back() {
    let mut tree = with(
        &[],
        vec![parent("plans", "Plans"), folder("other", "Other")],
    );
    tree.seek(&names(&["Plans", "Next year"]));
    gives(
        &mut tree,
        "plans",
        vec![folder("next", "Next year"), folder("old", "Old")],
    );
    let old = AbsentFolder {
        id: "old".to_owned(),
        above: vec!["plans".to_owned()],
    };
    tree.not_here(&[old], false);
    assert_eq!(tree.select_none(), Turned::Done);
    assert_eq!(tree.turn("next"), Turned::Done);
    tree.keep_left_out();
    tree.not_here(&[], true);
    assert_eq!(tree.selected().excluded, ["old", "other"]);
}

#[test]
fn only_what_is_checked_is_counted() {
    let holding = |id: &str, name: &str, files, folders| RemoteSubfolder {
        contents: Some(FolderContents {
            folders,
            files,
            bytes: 0,
        }),
        has_subfolders: folders > 0,
        ..folder(id, name)
    };
    let mut tree = with(
        &[],
        vec![
            holding("plans", "Plans", 10, 2),
            holding("other", "Other", 5, 0),
        ],
    );
    // The three files outside folders, and each folder itself.
    assert_eq!(tree.checked_items(), Some(3 + 13 + 6));
    assert_eq!(tree.turn("other"), Turned::Done);
    assert_eq!(tree.checked_items(), Some(3 + 13));
    tree.seek(&names(&["Plans", "x"]));
    gives(
        &mut tree,
        "plans",
        vec![holding("a", "A", 4, 0), holding("b", "B", 6, 0)],
    );
    assert_eq!(tree.turn("a"), Turned::Done);
    assert_eq!(tree.checked_items(), Some(3 + 7));

    // Nobody advises on what isn't known.
    let unknown = RemoteSubfolder {
        contents: None,
        ..folder("new", "New")
    };
    assert_eq!(with(&[], vec![unknown]).checked_items(), None);
}
