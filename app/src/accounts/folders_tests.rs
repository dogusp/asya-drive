use asya_drive_ipc::types::{
    FolderContents, RemoteFolderPage, RemoteOther, RemoteOtherPage, RemoteSubfolder,
};

use super::*;
use crate::accounts::system::as_here;
use crate::accounts::{
    format::tests::{NOW, clock},
    tree::TOP,
};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

fn subfolder(id: &str, name: &str) -> RemoteSubfolder {
    RemoteSubfolder {
        id: id.to_owned(),
        name: name.to_owned(),
        contents: Some(FolderContents {
            folders: 0,
            files: 4,
            bytes: 200 * MIB,
        }),
        ..RemoteSubfolder::default()
    }
}

fn thing(id: &str, kind: OtherKind, name_problem: Option<NameTrouble>) -> RemoteOther {
    RemoteOther {
        id: id.to_owned(),
        name: format!("Thing {id}"),
        kind,
        name_problem,
    }
}

/// Gives `tree` what the folder it asks for holds.
fn give(tree: &mut Tree, subfolders: Vec<RemoteSubfolder>, others: Vec<RemoteOther>) {
    let ask = tree.next_ask(0).expect("a folder is to be read");
    tree.asked(&ask, 1);
    tree.folders_read(
        1,
        RemoteFolderPage {
            files: 3,
            file_bytes: 12 * MIB,
            subfolders,
            ..RemoteFolderPage::default()
        },
    );
    let ask = tree.next_ask(0).expect("the rest of it follows");
    tree.asked(&ask, 2);
    tree.others_read(
        2,
        RemoteOtherPage {
            others,
            more: false,
        },
    );
}

fn with(stored: &[&str], top: Vec<RemoteSubfolder>, others: Vec<RemoteOther>) -> Tree {
    let mut tree = Tree::new(stored.iter().map(|id| (*id).to_owned()).collect());
    tree.read_again();
    give(&mut tree, top, others);
    tree
}

fn of(folder: &str, count: u64) -> FolderFiles {
    FolderFiles {
        folder: folder.to_owned(),
        count,
    }
}

// ---- The rows -------------------------------------------------------------------------------------

#[test]
fn a_row_says_what_a_folder_is_to_the_eye_and_the_ear() {
    let mut tree = with(
        &["b"],
        vec![
            RemoteSubfolder {
                has_subfolders: true,
                contents: Some(FolderContents {
                    folders: 2,
                    files: 9,
                    bytes: 3 * GIB,
                }),
                ..subfolder("a", "Alps")
            },
            RemoteSubfolder {
                leaving: true,
                excluded: true,
                ..subfolder("b", "Bills")
            },
        ],
        Vec::new(),
    );
    let rows = super::rows(&tree, Service::ONEDRIVE);
    let files = &rows[0];
    assert_eq!((files.key.as_str(), files.kind), (FILES, RowKind::Always));
    assert_eq!(files.text, "always kept · 3 files");
    assert_eq!(files.reason, "Files that aren't in a folder always sync.");
    assert_eq!(files.tree.mark, Some(Mark::Checked));

    let alps = &rows[1];
    assert_eq!(id(&alps.key), Some("a"));
    assert!(alps.opens && !alps.opened);
    assert_eq!(
        (alps.title.as_str(), alps.figure.as_str()),
        ("Alps", "3 GB")
    );
    assert_eq!(alps.spoken, "3 GB, checked, 2 subfolders, 1 of 2");

    let bills = &rows[2];
    assert_eq!(bills.text, "Waiting to be removed");
    assert_eq!(bills.tree.mark, Some(Mark::Unchecked));
    assert_eq!(
        bills.spoken,
        "200 MB, not checked, Waiting to be removed, 2 of 2"
    );

    // Checked again, it waits no more.
    tree.turn("b");
    assert_eq!(super::rows(&tree, Service::ONEDRIVE)[2].text, "");

    tree.toggle("a");
    tree.is_slow("a");
    let rows = super::rows(&tree, Service::ONEDRIVE);
    assert_eq!(
        (rows[2].kind, rows[2].title.as_str()),
        (RowKind::Wait, "Loading…")
    );
    assert_eq!(read_by(&rows[2].key), Some("a"));
    give(&mut tree, vec![subfolder("c", "Chalet")], Vec::new());
    let rows = super::rows(&tree, Service::ONEDRIVE);
    assert_eq!(rows[2].tree.level, 1);
    assert_eq!(
        rows[2].spoken,
        "200 MB, checked, in \u{2068}Alps\u{2069}, 1 of 1"
    );
}

/// "0 bytes" or "empty" of a folder nobody has measured yet would be untrue.
#[test]
fn a_size_that_is_not_known_is_never_a_number() {
    let tree = with(
        &[],
        vec![RemoteSubfolder {
            contents: None,
            ..subfolder("a", "Alps")
        }],
        Vec::new(),
    );
    let row = &super::rows(&tree, Service::ONEDRIVE)[1];
    assert_eq!(row.figure, "…");
    assert_eq!(row.spoken, "size not known yet, checked, 1 of 1");
}

#[test]
fn what_cannot_be_chosen_says_why() {
    use NameTrouble::{Other, Slash, TooLong};
    let others = [
        (
            OtherKind::SharedFolder,
            None,
            "users",
            "Shared folder · Asya Drive doesn't sync these yet",
        ),
        (
            OtherKind::Notebook,
            None,
            "notebook",
            "OneNote notebook · open it on the web",
        ),
        (
            OtherKind::Shortcut,
            None,
            "folder",
            "Shortcut · Asya Drive doesn't sync these",
        ),
        (
            OtherKind::Name,
            Some(Slash),
            "folder",
            "The name has a / · rename it on Google Drive",
        ),
        (
            OtherKind::Name,
            Some(TooLong),
            "folder",
            "The name is too long · rename it on Google Drive",
        ),
        (
            OtherKind::Name,
            Some(Other),
            "folder",
            "The name can't be used on Linux · rename it on Google Drive",
        ),
        (
            OtherKind::SameName,
            None,
            "folder",
            "Same name as another item · rename one on Google Drive",
        ),
        (
            OtherKind::HiddenContents,
            None,
            "folder",
            "You don't have access to what's in it",
        ),
        (
            OtherKind::TooDeep,
            None,
            "folder",
            "Too deep for this computer · move it higher up on Google Drive",
        ),
        (
            OtherKind::Unknown,
            None,
            "folder",
            "Asya Drive can't sync this",
        ),
    ];
    for (kind, trouble, icon, text) in others {
        let tree = with(
            &[],
            vec![subfolder("a", "Alps")],
            vec![thing("x", kind, trouble)],
        );
        let row = &super::rows(&tree, Service::GOOGLE_DRIVE)[2];
        let text = as_here(text);
        assert_eq!((row.icon, &row.text), (icon, &text), "{kind:?}");
        assert_eq!(row.tree.mark, None);
        assert_eq!(row.figure, "", "nothing is counted of it");
        assert!(row.spoken.starts_with(&text), "{}", row.spoken);
    }
}

#[test]
fn a_name_from_outside_cannot_pretend_to_be_something_else() {
    let tree = with(
        &[],
        vec![subfolder("a", "ab\u{202E}cd"), subfolder("b", "")],
        Vec::new(),
    );
    let rows = super::rows(&tree, Service::ONEDRIVE);
    assert!(rows.iter().all(|row| !row.title.contains('\u{202E}')));
    assert!(rows.iter().any(|row| row.title == "(no name)"));
}

#[test]
fn a_folder_far_down_says_where_it_is() {
    let mut tree = with(
        &[],
        vec![RemoteSubfolder {
            has_subfolders: true,
            ..subfolder("0", "L0")
        }],
        Vec::new(),
    );
    for level in 1..=DEEP {
        tree.toggle(&format!("{}", level - 1));
        let below = RemoteSubfolder {
            has_subfolders: true,
            ..subfolder(&format!("{level}"), &format!("L{level}"))
        };
        give(&mut tree, vec![below], Vec::new());
    }
    let rows = super::rows(&tree, Service::ONEDRIVE);
    assert_eq!(rows[DEEP].reason, "", "its indent says it");
    assert_eq!(rows[DEEP + 1].tree.level, DEEP);
    assert!(rows[DEEP + 1].reason.contains("L0/L1/L2"));
}

// ---- The top of the page and what stands in its place ----------------------------------------------

#[test]
fn how_sure_the_tree_is_has_its_line() {
    let status = FolderTreeStatus {
        complete: true,
        ..FolderTreeStatus::default()
    };
    let line = |status: &FolderTreeStatus| progress(Some(status), Service::ONEDRIVE, &clock());
    assert_eq!(progress(None, Service::ONEDRIVE, &clock()), Line::default());
    assert_eq!(
        line(&FolderTreeStatus::default()).text,
        "Still listing your OneDrive; more folders may appear."
    );
    let sure = FolderTreeStatus {
        up_to_date: true,
        ..status.clone()
    };
    assert_eq!(line(&sure), Line::default());
    let reading = FolderTreeStatus {
        reading: true,
        ..status.clone()
    };
    assert_eq!(line(&reading).text, "Checking for changes…");
    let offline = FolderTreeStatus {
        problem: Some(TreeProblem::Offline),
        checked_at: Some(NOW - 7200),
        ..status
    };
    let text = line(&offline).text;
    assert!(
        text.starts_with("As of ") && text.ends_with("You're offline."),
        "{text}"
    );
}

#[test]
fn what_stands_in_place_of_the_tree() {
    let place = |tree: &Tree, status: &FolderTreeStatus, lost| {
        in_place(tree, Some(status), lost, Service::ONEDRIVE, &clock())
    };
    let well = FolderTreeStatus::default();
    let mut tree = Tree::default();
    tree.read_again();
    assert!(place(&tree, &well, false).loading);

    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    for _ in 0..BUSY_AFTER {
        assert_eq!(place(&tree, &well, false).title, "Loading your folders…");
        tree.was_busy(1, false);
        tree.ask_again(TOP);
        let ask = tree.next_ask(0).unwrap();
        tree.asked(&ask, 1);
    }
    assert_eq!(place(&tree, &well, false).title, BUSY);

    let mut tree = Tree::default();
    tree.read_again();
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    tree.failed(1);
    let failed = place(&tree, &well, false);
    assert_eq!(failed.title, "Couldn't load your folders");
    assert_eq!(failed.button.action, Some(Action::CheckNow));
    let throttled = FolderTreeStatus {
        problem: Some(TreeProblem::Throttled),
        retry_at: Some(NOW + 40),
        ..FolderTreeStatus::default()
    };
    let waits = place(&tree, &throttled, false);
    assert!(waits.waits);
    assert_eq!(
        waits.text,
        "Microsoft asked Asya Drive to slow down. Trying again in 40 seconds."
    );

    let empty = with(&[], Vec::new(), Vec::new());
    assert_eq!(
        place(&empty, &well, false).title,
        "Your OneDrive has no folders yet"
    );
    let there = with(&[], vec![subfolder("a", "A")], Vec::new());
    assert_eq!(place(&there, &well, false), InPlace::default());
    assert_eq!(
        place(&there, &well, true).title,
        "Couldn't load your folders",
        "without the choice no box can be drawn"
    );
    let database = FolderTreeStatus {
        problem: Some(TreeProblem::Database),
        ..FolderTreeStatus::default()
    };
    assert!(
        place(&there, &database, false)
            .title
            .contains("record of your files")
    );
}

// ---- What a choice would do -----------------------------------------------------------------------

/// The first line and the others.
fn says(setup: bool, holds: bool, weighed: &Weighed) -> (Line, Vec<String>) {
    let (first, more) = summary(Facts {
        service: Service::ONEDRIVE,
        setup,
        holds,
        changed: true,
        opened: false,
        weighed,
        summary: None,
    });
    (first, more.into_iter().map(|line| line.text).collect())
}

fn known(preview: SelectionPreview) -> Weighed {
    Weighed::Known(Box::new(SelectionPreview {
        free_bytes: Some(100 * GIB),
        disk_bytes: Some(500 * GIB),
        ..preview
    }))
}

fn removes() -> SelectionPreview {
    SelectionPreview {
        download_bytes: Some(0),
        remove_folders: 2,
        remove_bytes: 3 * GIB,
        unuploaded: Some(Vec::new()),
        local_only: Some(Vec::new()),
        two_way: true,
        ..SelectionPreview::default()
    }
}

#[test]
fn the_summary_says_what_comes_and_what_goes() {
    let (line, _) = says(
        true,
        false,
        &known(SelectionPreview {
            download_bytes: Some(20 * GIB),
            ..SelectionPreview::default()
        }),
    );
    assert_eq!(line.text, "Downloads 20 GB · 100 GB free on this disk");
    let (line, _) = says(
        true,
        true,
        &known(SelectionPreview {
            download_bytes: Some(20 * GIB),
            present_unchecked: Some(1),
            ..SelectionPreview::default()
        }),
    );
    assert_eq!(
        line.text,
        "Downloads up to 20 GB · 100 GB free on this disk"
    );
    let (line, more) = says(false, false, &known(removes()));
    assert_eq!(line.text, "Removes 2 folders (3 GB) from this computer");
    assert_eq!(
        more,
        [as_here(
            "They stay on OneDrive. The copies on this computer go to the trash; empty it to get the \
          space back."
        )]
    );
    let (line, _) = says(
        false,
        false,
        &known(SelectionPreview {
            download_bytes: Some(GIB),
            ..removes()
        }),
    );
    assert_eq!(
        line.text,
        "Downloads 1 GB more and removes 2 folders (3 GB) from this computer"
    );
    let (line, _) = says(
        false,
        false,
        &known(SelectionPreview {
            download_bytes: Some(0),
            ..SelectionPreview::default()
        }),
    );
    assert_eq!(line.text, "Nothing on this computer has to change");

    // Not listed yet: no number is made up.
    let (line, more) = says(true, false, &known(SelectionPreview::default()));
    assert_eq!(line.text, "100 GB free on this disk");
    assert!(more[0].contains("sizes aren't known yet"));
    assert_eq!(says(false, false, &Weighed::Asking).0.look, Look::Checking);
    assert!(
        says(false, false, &Weighed::Failed)
            .0
            .text
            .contains("couldn't work out")
    );

    let facts = Facts {
        service: Service::ONEDRIVE,
        setup: false,
        holds: false,
        changed: false,
        opened: false,
        weighed: &Weighed::Asking,
        summary: Some(&FolderTreeSummary {
            folders: Some(1200),
            kept_folders: Some(3),
            ..FolderTreeSummary::default()
        }),
    };
    let (line, more) = summary(facts);
    assert_eq!(line.text, "No changes");
    assert_eq!(more[0].text, "3 of 1,200 folders are on this computer.");
}

#[test]
fn what_goes_up_first_and_what_stays_are_told_apart() {
    let (_, more) = says(
        false,
        false,
        &known(SelectionPreview {
            unuploaded: Some(vec![of("Work/Old", 1), of("Photos", 3)]),
            local_only: Some(vec![of("Work/Old", 2)]),
            ..removes()
        }),
    );
    assert_eq!(
        more[..3],
        [
            "\u{2068}Work/Old\u{2069} has 1 new or changed file that isn't uploaded yet. Asya Drive \
             uploads it first, then removes the folder.",
            "\u{2068}Photos\u{2069} has 3 new or changed files that aren't uploaded yet. Asya Drive \
             uploads them first, then removes the folder.",
            "2 files in \u{2068}Work/Old\u{2069} stay on this computer: Asya Drive can't upload them \
             to OneDrive as they are.",
        ]
    );

    // An account that only downloads uploads nothing, first or later.
    for local_only in [Some(vec![of("Work", 1), of("Photos", 4)]), None] {
        let looked = local_only.is_some();
        let (_, more) = says(
            false,
            false,
            &known(SelectionPreview {
                two_way: false,
                local_only,
                ..removes()
            }),
        );
        assert!(more.iter().all(|line| !line.contains("upload")), "{more:?}");
        if looked {
            assert_eq!(
                more[..2],
                [
                    "1 file in \u{2068}Work\u{2069} stays on this computer and no longer syncs: this \
                     account only downloads.",
                    "4 files in \u{2068}Photos\u{2069} stay on this computer and no longer sync: \
                     this account only downloads.",
                ]
            );
        } else {
            assert!(more[0].ends_with("stay where they are."), "{more:?}");
        }
    }
    let (_, more) = says(
        false,
        false,
        &known(SelectionPreview {
            unuploaded: None,
            ..removes()
        }),
    );
    assert!(more[0].contains("couldn't look through") && more[0].contains("uploaded first"));

    // A few are named; the others are counted.
    let many = (0..7).map(|n| of(&format!("F{n}"), 2)).collect();
    let (_, more) = says(
        false,
        false,
        &known(SelectionPreview {
            local_only: Some(many),
            ..removes()
        }),
    );
    assert_eq!(more[NAMED], "And 8 files in 4 more folders.");
}

#[test]
fn what_does_not_fit_cannot_be_applied() {
    let small = known(SelectionPreview {
        download_bytes: Some(200 * GIB),
        space: Some(Space::TooSmall),
        ..SelectionPreview::default()
    });
    let facts = |setup, holds| Facts {
        service: Service::ONEDRIVE,
        setup,
        holds,
        changed: true,
        opened: false,
        weighed: &small,
        summary: None,
    };
    assert!(!fits(facts(false, false)) && !fits(facts(true, false)));
    let (line, _) = summary(facts(false, false));
    assert_eq!(line.look, Look::Error);
    assert_eq!(
        line.text,
        "Not enough space: 200 GB to download, 100 GB free. Uncheck some folders, or move the folder \
         to a bigger disk."
    );
    assert!(
        summary(facts(true, false))
            .0
            .text
            .ends_with("choose a folder on a bigger disk.")
    );
    // Most of it may be there already.
    assert!(fits(facts(true, true)));
    assert_eq!(summary(facts(true, true)).0.look, Look::Warning);

    let tight = known(SelectionPreview {
        download_bytes: Some(99 * GIB),
        space: Some(Space::Tight),
        ..SelectionPreview::default()
    });
    let (_, more) = says(false, false, &tight);
    assert_eq!(more, ["This leaves only 1 GB free on this disk."]);
}

// ---- What stands in the way, and afterwards --------------------------------------------------------

#[test]
fn every_note_says_what_is_the_matter_and_what_can_be_done() {
    let (line, button) = note(&Note::Elsewhere, false, Service::ONEDRIVE);
    assert_eq!(line.text, "The folders were changed somewhere else.");
    assert_eq!(button.action, Some(Action::ShowStoredFolders));
    let (_, button) = note(&Note::Busy, false, Service::ONEDRIVE);
    assert_eq!(button.action, Some(Action::ApplyFolders));
    let (_, button) = note(&Note::Busy, true, Service::ONEDRIVE);
    assert_eq!(button.action, Some(Action::StartSyncing));
    let (line, _) = note(&Note::Gone, false, Service::GOOGLE_DRIVE);
    assert!(line.text.contains("isn't on Google Drive any more"));
    for (state, result, action) in [
        (
            AccountState::FolderProblem,
            SelectionResult::FolderProblem,
            None,
        ),
        (
            AccountState::SafetyStop,
            SelectionResult::SafetyStop,
            Some(Action::ReviewStop),
        ),
        (AccountState::SetupAgain, SelectionResult::SettingUp, None),
        (
            AccountState::DriveReplaced,
            SelectionResult::DriveReplaced,
            None,
        ),
    ] {
        assert_eq!(against(state), Some(result));
        let (line, button) = note(&Note::Not(result), false, Service::ONEDRIVE);
        assert_eq!((line.look, button.action), (Look::Error, action));
    }
    // These wait for something, and the choice can be made all the same.
    for state in [
        AccountState::Paused,
        AccountState::Offline,
        AccountState::SignedOut,
        AccountState::DiskFull,
    ] {
        assert_eq!(against(state), None);
    }
}

#[test]
fn what_starts_unseen_and_what_is_not_there_is_said() {
    let plain = unseen(false, Service::ONEDRIVE);
    assert_eq!(
        plain.text,
        "If you start syncing now, everything in your OneDrive is downloaded. You can choose folders \
         later."
    );
    assert!(
        unseen(true, Service::ONEDRIVE)
            .text
            .contains("except the folders that aren't on this computer")
    );

    let found = Absent {
        count: 3,
        more: false,
        taken: true,
    };
    let texts = |found| -> Vec<String> {
        let lines = absent(found, Service::ONEDRIVE).into_iter();
        lines.map(|line| line.text).collect()
    };
    let unchecked = "Folders that aren't on this computer are unchecked. One you renamed, moved or added \
                     on OneDrive lately can be among them. Check the ones you want.";
    assert_eq!(texts(found), [unchecked]);
    let some = texts(Absent {
        more: true,
        taken: false,
        ..found
    });
    assert_eq!(some.len(), 1);
    assert!(some[0].starts_with("Asya Drive couldn't find all the folders"));
    assert!(
        texts(Absent { count: 0, ..found }).is_empty(),
        "nothing is missing"
    );
}

#[test]
fn folders_that_are_only_late_can_still_come() {
    let mut tree = Tree::new(Vec::new());
    assert!(!cannot_load(&tree, None), "nothing was asked yet");
    let offline = FolderTreeStatus {
        problem: Some(TreeProblem::Offline),
        ..FolderTreeStatus::default()
    };
    assert!(cannot_load(&tree, Some(&offline)));
    tree.read_again();
    assert!(!cannot_load(&tree, None));
    let ask = tree.next_ask(0).unwrap();
    tree.asked(&ask, 1);
    tree.failed(1);
    assert!(cannot_load(&tree, None));
}

#[test]
fn the_toasts_have_the_numbers_of_the_summary() {
    assert_eq!(
        removing(Some(&removes()), false),
        "Removing 2 folders from this computer"
    );
    let both = SelectionPreview {
        download_bytes: Some(GIB),
        remove_folders: 1,
        ..removes()
    };
    assert_eq!(
        removing(Some(&both), false),
        "Removing 1 folder and downloading 1 GB"
    );
    let comes = SelectionPreview {
        download_bytes: Some(GIB),
        ..SelectionPreview::default()
    };
    // Nobody knows whether a folder goes.
    for preview in [None, Some(&comes)] {
        assert_eq!(
            removing(preview, false),
            "Your folder choice takes effect in a moment"
        );
    }
    assert_eq!(applied(Some(&comes), false), "Downloading 1 GB");
    assert_eq!(applied(None, false), "Your folder choice is saved");
}

#[test]
fn folders_that_wait_to_go_say_what_for() {
    let mut status = AccountStatus::new(AccountState::Syncing, String::new());
    assert_eq!(leaving(Some(&status), Service::ONEDRIVE), "");
    status.folders_leaving = Some(0);
    assert_eq!(leaving(Some(&status), Service::ONEDRIVE), "");
    status.folders_leaving = Some(2);
    for (why, end) in [
        (None, "."),
        (Some(LeavingWait::Offline), " until you're back online."),
        (Some(LeavingWait::Paused), " until you resume."),
        (
            Some(LeavingWait::Quota),
            " until there is space on OneDrive.",
        ),
        (Some(LeavingWait::SignedOut), " until you sign in."),
        (Some(LeavingWait::Trash), " until the trash can be used."),
        (
            Some(LeavingWait::StopAnswer),
            " until your answer to the safety stop is carried out.",
        ),
        (Some(LeavingWait::Unknown), "."),
    ] {
        status.leaving_waits_for = why;
        assert_eq!(
            leaving(Some(&status), Service::ONEDRIVE),
            format!("2 folders are waiting to be removed from this computer{end}")
        );
    }
}
