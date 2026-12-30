use asya_drive_ipc::types::{FilesResult, RefusedPath};

use super::*;
use crate::accounts::format::tests::{NOW, clock};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// `text` without the marks around names.
fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

fn here() -> FilesHere {
    FilesHere {
        here_bytes: Some(12 * GIB),
        online_bytes: Some(36 * GIB),
        online_files: Some(1200),
        freeable_bytes: Some(3 * GIB),
        free_bytes: Some(40 * GIB),
        ..FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        )
    }
}

fn answer(result: FilesResult) -> FilesAnswer {
    FilesAnswer::new(result)
}

#[test]
fn every_reason_says_what_would_help() {
    let with = |result| WhenOpened {
        file_system: Some("exfat".to_owned()),
        ..WhenOpened::new(result)
    };
    assert_eq!(reason(&with(WhenOpenedResult::Possible)), "");
    for (result, says) in [
        (WhenOpenedResult::Flatpak, ".rpm and .deb packages can"),
        (WhenOpenedResult::NoFuse, "package fuse3"),
        (WhenOpenedResult::NotAllowed, "administrator can allow it"),
        (WhenOpenedResult::FileSystem, "This disk (exfat) can't hold"),
        (WhenOpenedResult::NotNtfs, "this one has exfat"),
        (WhenOpenedResult::WindowsTooOld, "version 1709"),
        (WhenOpenedResult::MacBuild, "for the Mac"),
        (WhenOpenedResult::FolderInUse, "Close it, then try again"),
        (WhenOpenedResult::Unknown, "can't be used here"),
    ] {
        let said = plain(&reason(&with(result)));
        assert!(said.contains(says), "{result:?}: {said}");
        assert!(!possible(&with(result)));
    }
    // Without the file system no empty brackets.
    for result in [WhenOpenedResult::FileSystem, WhenOpenedResult::NotNtfs] {
        let said = reason(&WhenOpened::new(result));
        assert!(!said.contains('(') && !said.contains("has ."), "{said}");
    }
    // The command stands under the words only where there is one.
    let mut fuse = with(WhenOpenedResult::NoFuse);
    assert!(reason(&fuse).ends_with("on this computer."));
    fuse.command = Some("sudo dnf install fuse3".to_owned());
    assert!(reason(&fuse).ends_with("then try again:"));
}

#[test]
fn programs_are_named_as_text_and_not_all_of_them() {
    let in_use = |names: &[&str]| {
        plain(&reason(&WhenOpened {
            programs: Some(names.iter().map(|name| (*name).to_owned()).collect()),
            ..WhenOpened::new(WhenOpenedResult::FolderInUse)
        }))
    };
    assert_eq!(
        in_use(&["Writer"]),
        "Writer has files of this folder open. Close it, then try again."
    );
    assert_eq!(
        in_use(&["Writer", "Draw"]),
        "Writer and Draw have files of this folder open. Close them, then try again."
    );
    assert!(in_use(&["a", "b", "c", "d", "e"]).starts_with("a, b, c and 2 more have"));
    assert!(in_use(&[]).starts_with("A program has"));
    // A name can't break out of its line.
    assert!(!in_use(&["Wri\nter\u{202e}"]).contains(['\n', '\u{202e}']));
}

#[test]
fn the_choice_says_what_each_way_costs() {
    let open = choice(None, FilesMode::WhenOpened, None, false);
    assert!(open.shows && open.when_opened.selected && open.when_opened.enabled);
    assert!(!open.everything.selected && open.everything.enabled);
    assert!(!open.everything.text.contains("Needs"), "nobody knows yet");

    let possible = WhenOpened::new(WhenOpenedResult::Possible);
    let known = choice(
        Some(&possible),
        FilesMode::Everything,
        Some(12 * GIB),
        false,
    );
    assert!(known.everything.selected && !known.when_opened.selected);
    assert!(known.everything.text.ends_with("Needs 12 GB."));

    let fuse = WhenOpened {
        command: Some("sudo dnf install fuse3".to_owned()),
        details: Some("no /dev/fuse".to_owned()),
        ..WhenOpened::new(WhenOpenedResult::NoFuse)
    };
    let not = choice(Some(&fuse), FilesMode::Everything, None, false);
    assert!(!not.when_opened.enabled && !not.when_opened.selected);
    assert_eq!(not.command, "sudo dnf install fuse3");
    assert_eq!(not.retry.action, Some(Action::CheckFolder));
    assert_eq!(not.details, "no /dev/fuse");

    // Nothing the user does here helps against these.
    let package = WhenOpened::new(WhenOpenedResult::Flatpak);
    let not = choice(Some(&package), FilesMode::Everything, None, false);
    assert_eq!(not.retry, Button::default());
    assert_eq!(not.command, "");
}

#[test]
fn a_figure_nobody_knows_is_left_out() {
    let mut files = here();
    assert_eq!(
        card_line(Some(&files)),
        "12 GB on this computer · 36 GB online only"
    );
    files.online_bytes = None;
    assert_eq!(card_line(Some(&files)), "12 GB on this computer");
    assert_eq!(share(&files), None);
    files.here_bytes = None;
    assert_eq!(
        card_line(Some(&files)),
        "Working out what is on this computer…"
    );
    assert_eq!(card_line(None), "");
    files.files = FilesMode::Everything;
    assert_eq!(card_line(Some(&files)), "");
    files.freeable_bytes = None;
    assert_eq!(
        freeable(&files),
        (String::new(), true),
        "not known is not nothing"
    );
    files.freeable_bytes = Some(0);
    assert_eq!(freeable(&files), ("Nothing to free up".to_owned(), false));
}

#[test]
fn the_bar_shows_the_share_that_is_here() {
    let (share_here, text) = share(&here()).unwrap();
    assert!((share_here - 0.25).abs() < 0.001);
    assert_eq!(text, "25 percent of 48 GB");
    let nothing = FilesHere {
        here_bytes: Some(0),
        online_bytes: Some(0),
        ..here()
    };
    assert_eq!(share(&nothing), None);
    let most = FilesHere {
        here_bytes: Some(u64::MAX),
        online_bytes: Some(u64::MAX),
        ..here()
    };
    let (all, _) = share(&most).unwrap();
    assert!((all - 1.0).abs() < 0.001);
}

#[test]
fn freeing_is_offered_only_where_it_brings_something() {
    let mut files = here();
    assert!(worth_freeing(Some(&files)));
    files.freeable_bytes = Some(100 * MIB - 1);
    assert!(!worth_freeing(Some(&files)));
    files.freeable_bytes = None;
    assert!(!worth_freeing(Some(&files)) && !worth_freeing(None));
    files.freeable_bytes = Some(GIB);
    files.files = FilesMode::Everything;
    assert!(!worth_freeing(Some(&files)));
}

#[test]
fn the_row_in_settings_says_how_it_is_and_what_can_be_done() {
    let row = |files: &FilesHere| {
        let (title, line, button) = settings_row(files, false);
        (title, line, button.action)
    };
    let mut files = here();
    assert_eq!(
        row(&files),
        (
            "Download when you open them",
            "12 GB on this computer · 36 GB online only".to_owned(),
            Some(Action::ChangeFiles)
        )
    );
    // Also on a Mac, where the dialog says where they go.
    files.when_opened.folder_by_system = Some(true);
    assert_eq!(row(&files).2, Some(Action::ChangeFiles));

    let mut files = FilesHere {
        files: FilesMode::Everything,
        ..here()
    };
    assert_eq!(
        row(&files),
        (
            "Everything on this computer",
            "Every file opens without the internet.".to_owned(),
            Some(Action::ChangeFiles)
        )
    );
    files.when_opened.result = WhenOpenedResult::FolderInUse;
    assert_eq!(row(&files).2, Some(Action::ChangeFiles), "for now only");
    files.when_opened.result = WhenOpenedResult::Flatpak;
    let (_, line, action) = row(&files);
    assert!(line.contains("Flatpak") && action.is_none());

    // While everything downloads.
    let mut files = FilesHere {
        changing_to: Some(FilesMode::Everything),
        left_bytes: Some(2 * GIB),
        ..here()
    };
    assert_eq!(
        row(&files),
        (
            "Download when you open them",
            "Downloading everything · 2 GB left".to_owned(),
            Some(Action::StopEverything)
        )
    );
    for (wait, end) in [
        (FilesWait::Offline, "until you're back online."),
        (FilesWait::Paused, "until you resume."),
        (FilesWait::SignedOut, "until you sign in."),
        (FilesWait::Space, "too little is free on this disk."),
    ] {
        files.waits_for = Some(wait);
        assert!(row(&files).1.ends_with(end), "{wait:?}");
    }
    files.remaining_files = Some(3);
    assert_eq!(row(&files).2, Some(Action::ShowStillOnline));
    assert!(row(&files).1.contains('3'));

    files.changing_to = Some(FilesMode::WhenOpened);
    files.files = FilesMode::Everything;
    assert_eq!(row(&files).2, Some(Action::ChangeFiles), "busy meanwhile");
    files.changing_to = None;
    files.files = FilesMode::Unknown;
    assert_eq!(row(&files).2, None);
}

#[test]
fn without_a_start_at_login_the_empty_folder_is_told_of() {
    assert_eq!(without_login(&[]), "");
    let one = without_login(&["Personal".to_owned()]);
    let two = without_login(&["Personal".to_owned(), "Work".to_owned()]);
    if HERE.file_manager.is_empty() {
        assert_eq!(
            one,
            "The folder of Personal stays empty until you open Asya Drive."
        );
        assert_eq!(
            two,
            "The folders of 2 accounts stay empty until you open Asya Drive."
        );
        assert!(stopped().contains("Nothing was deleted"));
    } else {
        assert!(one.contains("of Personal can't be opened"));
        assert!(two.contains("of 2 accounts can't be opened"));
    }
}

#[test]
fn signing_out_says_what_leaves_and_what_stays() {
    let place = "~/OneDrive";
    let said = |files: &FilesHere| signing_out(Some(files), false, place, Service::ONEDRIVE);
    assert_eq!(
        said(&here()),
        "1,200 files (36 GB) are online only. They leave this computer and stay on OneDrive. Files \
         that are on this computer stay in ~/OneDrive."
    );
    let one = FilesHere {
        online_files: Some(1),
        online_bytes: None,
        ..here()
    };
    assert!(said(&one).starts_with("1 file is online only. It leaves"));
    let unknown = FilesHere {
        online_files: None,
        ..here()
    };
    assert!(said(&unknown).starts_with("Files that are online only leave"));
    let none = FilesHere {
        online_files: Some(0),
        ..here()
    };
    assert_eq!(said(&none), "");
    let everything = FilesHere {
        files: FilesMode::Everything,
        ..here()
    };
    assert_eq!(said(&everything), "");
}

#[test]
fn the_question_before_a_change_names_the_figures() {
    let to_opened = change(
        FilesMode::WhenOpened,
        &here(),
        "~/OneDrive",
        Service::ONEDRIVE,
    );
    assert_eq!(to_opened.tick, "Free up 3 GB now");
    assert!(to_opened.can && to_opened.body.contains("stay here until you free up"));
    let unknown = FilesHere {
        freeable_bytes: None,
        here_bytes: None,
        ..here()
    };
    let words = change(
        FilesMode::WhenOpened,
        &unknown,
        "~/OneDrive",
        Service::ONEDRIVE,
    );
    assert_eq!(words.tick, "Free up space now");

    let mut files = here();
    files.when_opened.folder_by_system = Some(true);
    let mac = change(
        FilesMode::WhenOpened,
        &files,
        "~/OneDrive",
        Service::ONEDRIVE,
    );
    assert!(mac.body.contains("move there") && !mac.body.contains("delete"));
    assert_eq!(mac.tick, "Free up 3 GB now");

    let everything = |files: &FilesHere| {
        change(
            FilesMode::Everything,
            files,
            "~/OneDrive",
            Service::ONEDRIVE,
        )
    };
    let words = everything(&here());
    assert!(words.can && words.tick.is_empty() && words.trouble.is_empty());
    assert!(words.body.contains("1,200 files, 36 GB"));
    assert_eq!(words.line, "40 GB is free on this disk.");
    let words = everything(&FilesHere {
        free_bytes: Some(30 * GIB),
        ..here()
    });
    assert!(!words.can && words.folders);
    assert_eq!(
        words.trouble,
        "Not enough space: 36 GB to download, 30 GB free."
    );
    let words = everything(&FilesHere {
        online_bytes: None,
        ..here()
    });
    assert!(words.can, "the reserve of the disk holds");
    assert!(words.body.contains("the size isn't known yet"));
}

#[test]
fn why_nothing_was_changed_and_whether_trying_again_helps() {
    let said = |answer: &ChangeFilesAnswer| not_changed(answer);
    assert_eq!(said(&ChangeFilesAnswer::new(ChangeFilesResult::Ok)), None);
    let in_use = ChangeFilesAnswer {
        programs: Some(vec!["Writer".to_owned()]),
        ..ChangeFilesAnswer::new(ChangeFilesResult::InUse)
    };
    let (text, again) = said(&in_use).unwrap();
    assert!(plain(&text).contains("open: Writer. Nothing was changed.") && again);
    let fuse = ChangeFilesAnswer {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::NoFuse)),
        ..ChangeFilesAnswer::new(ChangeFilesResult::NotPossible)
    };
    let (text, again) = said(&fuse).unwrap();
    assert!(text.contains("fuse3") && again);
    let package = ChangeFilesAnswer {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::Flatpak)),
        ..ChangeFilesAnswer::new(ChangeFilesResult::NotPossible)
    };
    assert!(!said(&package).unwrap().1);
    let room = ChangeFilesAnswer {
        needed_bytes: Some(2 * GIB),
        free_bytes: Some(GIB),
        ..ChangeFilesAnswer::new(ChangeFilesResult::NoSpace)
    };
    assert_eq!(
        said(&room).unwrap(),
        (
            "Not enough space: 2 GB to download, 1 GB free.".to_owned(),
            true
        )
    );
    let waits = |count| {
        said(&ChangeFilesAnswer {
            uploads_waiting: count,
            ..ChangeFilesAnswer::new(ChangeFilesResult::UploadsWaiting)
        })
        .unwrap()
        .0
    };
    assert_eq!(
        waits(Some(1)),
        "1 change hasn't been uploaded yet. Try again once it is."
    );
    assert_eq!(
        waits(Some(1200)),
        "1,200 changes haven't been uploaded yet. Try again once they are."
    );
    assert!(waits(None).starts_with("Some changes"));
    assert_eq!(
        said(&ChangeFilesAnswer::new(ChangeFilesResult::Failed)).unwrap(),
        (
            "Asya Drive couldn't change this. Your files are as they were.".to_owned(),
            true
        )
    );
    assert_eq!(
        said(&ChangeFilesAnswer::new(ChangeFilesResult::Unknown)).unwrap(),
        (NOT_TOLD.to_owned(), true),
        "nobody knows how they are"
    );
}

#[test]
fn a_row_of_what_is_always_kept_says_how_far_it_is() {
    let kept = |left_bytes, waits_for, online_only_files| {
        kept_row(&AlwaysKept {
            path: "Work/Plans".to_owned(),
            folder: true,
            bytes: Some(2 * GIB),
            left_bytes,
            waits_for,
            online_only_files,
        })
    };
    let row = kept(Some(0), None, None);
    assert_eq!((row.name.as_str(), row.icon), ("Plans", "folder"));
    assert_eq!(plain(&row.place), "in Work");
    assert_eq!(row.figure, "2 GB · On this computer");
    assert_eq!(plain(&row.stop), "Stop always keeping Plans");
    assert_eq!(
        plain(&row.spoken),
        "Plans, in Work, 2 GB · On this computer"
    );
    assert_eq!(kept(Some(GIB), None, None).figure, "2 GB · 1 GB left");
    for (wait, says) in [
        (FilesWait::Space, "Waits for space"),
        (FilesWait::Offline, "Waits until you're online"),
        (FilesWait::Paused, "Waits until you resume"),
        (FilesWait::SignedOut, "Waits until you sign in"),
        (FilesWait::Unknown, "1 GB left"),
    ] {
        let figure = kept(Some(GIB), Some(wait), None).figure;
        assert!(figure.ends_with(says), "{figure}");
    }
    assert!(
        kept(Some(0), None, Some(3))
            .figure
            .ends_with("3 files in it are online only")
    );
    assert!(
        kept(Some(0), None, Some(1))
            .figure
            .ends_with("1 file in it is online only")
    );

    let top = kept_row(&AlwaysKept {
        path: "notes\n.txt".to_owned(),
        folder: false,
        bytes: None,
        left_bytes: None,
        waits_for: None,
        online_only_files: None,
    });
    assert_eq!((top.icon, top.place.as_str()), ("file", "at the top level"));
    assert_eq!(top.figure, "");
    assert!(!top.name.contains('\n') && !top.spoken.contains('\n'));
    assert_eq!(
        top.key, "notes\n.txt",
        "the key is what it is really called"
    );
}

#[test]
fn what_was_not_taken_is_named_with_its_reason() {
    let names = ["Old".to_owned(), "New".to_owned()];
    let said = |wish, reason, covered_by: Option<&str>, count| {
        let answer = FilesAnswer {
            refused: vec![RefusedPath {
                index: 1,
                reason,
                covered_by: covered_by.map(ToOwned::to_owned),
            }],
            refused_count: count,
            ..answer(FilesResult::Refused)
        };
        plain(&refusals(wish, &answer, &names, "~/OneDrive").unwrap())
    };
    assert_eq!(
        said(Wish::Keep, PathRefusal::Outside, None, 1),
        "Choose files inside ~/OneDrive."
    );
    assert_eq!(
        said(Wish::Keep, PathRefusal::NotSynced, None, 1),
        "New doesn't sync, so it is always on this computer."
    );
    assert_eq!(
        said(Wish::Keep, PathRefusal::CoveredBy, Some("Work/Plans"), 1),
        "New is in Plans, which is always kept already."
    );
    assert_eq!(
        said(Wish::Free, PathRefusal::CoveredBy, Some("Work/Plans"), 1),
        "New is in Plans, which is always kept. Stop always keeping it first."
    );
    assert_eq!(
        said(Wish::Free, PathRefusal::AlwaysKept, None, 1),
        "New is always kept. Stop always keeping it first."
    );
    assert_eq!(
        said(Wish::Keep, PathRefusal::NotFound, None, 2),
        "New isn't there any more. 1 more wasn't taken either."
    );
    assert!(
        said(Wish::Keep, PathRefusal::Unknown, None, 1201)
            .ends_with("1,200 more weren't taken either.")
    );
    let taken = answer(FilesResult::Ok);
    assert_eq!(refusals(Wish::Keep, &taken, &names, ""), None);
    // A place in the list that isn't there names nobody.
    let wrong = FilesAnswer {
        refused: vec![RefusedPath {
            index: 9,
            reason: PathRefusal::NotFound,
            covered_by: None,
        }],
        refused_count: 1,
        ..answer(FilesResult::Refused)
    };
    assert_eq!(
        refusals(Wish::Keep, &wrong, &names, "").unwrap(),
        "This isn't there any more."
    );
}

#[test]
fn how_freeing_ended_is_never_more_than_is_known() {
    let end = |result, freed_bytes, stayed| FreedUp {
        freed_bytes,
        stayed,
        files: (stayed > 0)
            .then(|| StayedFile {
                path: "a.txt".to_owned(),
                reason: StayedReason::Open,
            })
            .into_iter()
            .collect(),
        ..FreedUp::new(result)
    };
    let said = |end: &FreedUp| freed(end, Service::ONEDRIVE);
    for result in [
        FreedUpResult::Waiting,
        FreedUpResult::UnderWay,
        FreedUpResult::Cancelled,
    ] {
        assert_eq!(said(&end(result, 0, 0)), None);
    }
    for (end, text, why) in [
        (end(FreedUpResult::Done, GIB, 0), "Freed up 1 GB", false),
        (
            end(FreedUpResult::Done, GIB, 2),
            "Freed up 1 GB. 2 files stayed on this computer.",
            true,
        ),
        (
            end(FreedUpResult::Done, 0, 1),
            "Nothing was freed. 1 file stayed on this computer.",
            true,
        ),
        (
            end(FreedUpResult::Done, 0, 0),
            "There was nothing to free up.",
            false,
        ),
        (
            end(FreedUpResult::Unreachable, 0, 0),
            "Nothing was freed: Asya Drive first checks that OneDrive has each file, and can't reach it \
             now.",
            false,
        ),
        (
            end(FreedUpResult::Unknown, GIB, 0),
            "Asya Drive can't tell how much space was freed.",
            false,
        ),
    ] {
        assert_eq!(said(&end), Some((text.to_owned(), why)));
    }
    for result in [FreedUpResult::Unreachable, FreedUpResult::Failed] {
        let (text, _) = said(&end(result, GIB, 0)).unwrap();
        assert!(text.starts_with("Freed up 1 GB. "), "{text}");
    }
    let unnamed = FreedUp {
        stayed: 3,
        ..FreedUp::new(FreedUpResult::Done)
    };
    assert!(!said(&unnamed).unwrap().1, "there is no list to show");
}

#[test]
fn every_file_that_stayed_has_its_reason() {
    for (reason, says) in [
        (StayedReason::Open, "Open in a program"),
        (StayedReason::NotUploaded, "Changed, and not uploaded yet"),
        (StayedReason::AlwaysKept, "Always kept"),
        (
            StayedReason::Different,
            "Different from the one on OneDrive",
        ),
        (StayedReason::NotSynced, "Doesn't sync"),
        (
            StayedReason::NotProven,
            "OneDrive doesn't say whether it is the same",
        ),
        (StayedReason::Unknown, "Asya Drive can't say why"),
    ] {
        let row = stayed(
            &StayedFile {
                path: "Work/a\u{202e}.txt".to_owned(),
                reason,
            },
            Service::ONEDRIVE,
        );
        assert_eq!(row.why, says);
        assert!(!row.name.contains('\u{202e}') && row.spoken.ends_with(says));
    }
}

#[test]
fn a_file_that_could_not_be_opened_says_why_and_what_helps() {
    let told = |count, reason| FilesNotOpened {
        count,
        name: Some("Plan.odt".to_owned()),
        reason: Some(reason),
        size_bytes: Some(2 * GIB),
        free_bytes: Some(GIB),
        retry_at: None,
    };
    let banner = |told: &FilesNotOpened| {
        not_opened(told, "Personal", Service::ONEDRIVE, &clock()).map(|banner| BannerView {
            text: plain(&banner.text),
            ..banner
        })
    };
    assert_eq!(banner(&told(0, NotOpenedReason::Offline)), None);
    for (reason, says) in [
        (
            NotOpenedReason::Offline,
            "Plan.odt needs the internet. It isn't on this computer yet.",
        ),
        (
            NotOpenedReason::NoSpace,
            "Not enough space to open Plan.odt. It needs 2 GB, and 1 GB is free on this disk.",
        ),
        (NotOpenedReason::SignedOut, "Sign in to open Plan.odt."),
        (
            NotOpenedReason::PasswordStore,
            "Plan.odt couldn't be opened.",
        ),
        (
            NotOpenedReason::Throttled,
            "Plan.odt couldn't be downloaded yet. Microsoft asked Asya Drive to wait. Try again in a few \
             minutes.",
        ),
        (
            NotOpenedReason::Failed,
            "Plan.odt couldn't be downloaded. OneDrive didn't answer.",
        ),
        (NotOpenedReason::Gone, "Plan.odt is no longer on OneDrive."),
        (
            NotOpenedReason::Changed,
            "Plan.odt was just changed on OneDrive.",
        ),
        (
            NotOpenedReason::NoPermission,
            "You can't download Plan.odt.",
        ),
        (NotOpenedReason::Malware, "Plan.odt wasn't downloaded."),
        (
            NotOpenedReason::Incomplete,
            "Plan.odt couldn't be downloaded. What OneDrive sent isn't the whole file",
        ),
        (NotOpenedReason::Disk, "Plan.odt couldn't be opened."),
    ] {
        let banner = banner(&told(1, reason)).unwrap();
        assert!(banner.text.starts_with(says), "{reason:?}: {}", banner.text);
        assert_eq!(banner.button.action, Some(Action::DismissNotOpened));
        assert_eq!(
            banner.first.action,
            match reason {
                NotOpenedReason::NoSpace => Some(Action::ManageFiles),
                NotOpenedReason::SignedOut => Some(Action::SignIn),
                _ => None,
            }
        );
    }
    let several = banner(&told(3, NotOpenedReason::Offline)).unwrap();
    assert!(
        several
            .text
            .starts_with("3 files couldn't be opened. The last one was Plan.odt. It isn't")
    );
    let later = FilesNotOpened {
        retry_at: Some(NOW + 3600),
        ..told(1, NotOpenedReason::Throttled)
    };
    assert!(banner(&later).unwrap().text.contains("Try again at "));
    // Nothing is known but that there is one.
    let bare = FilesNotOpened {
        count: 1,
        ..FilesNotOpened::default()
    };
    assert!(
        banner(&bare)
            .unwrap()
            .text
            .starts_with("A file couldn't be downloaded.")
    );
    let store = banner(&told(1, NotOpenedReason::PasswordStore))
        .unwrap()
        .text;
    assert!(store.contains(HERE.store), "{store}");
}

/// Signing out never says that nothing leaves while that isn't known.
#[test]
fn signing_out_is_careful_with_what_is_not_known() {
    let said = |files: Option<&FilesHere>, old| {
        plain(&signing_out(files, old, "~/OneDrive", Service::ONEDRIVE))
    };
    let careful = "Files that are online only leave this computer and stay on OneDrive. Files that are on \
                   this computer stay in ~/OneDrive.";
    let everything = FilesHere {
        files: FilesMode::Everything,
        ..here()
    };
    assert_eq!(said(None, false), careful);
    assert_eq!(said(Some(&everything), false), "");
    assert_eq!(said(Some(&everything), true), careful);
    let changing = FilesHere {
        changing_to: Some(FilesMode::WhenOpened),
        ..everything.clone()
    };
    assert_eq!(said(Some(&changing), false), careful);
    let newer = FilesHere {
        files: FilesMode::Unknown,
        ..here()
    };
    assert_eq!(said(Some(&newer), false), careful);
    assert!(said(Some(&here()), true).starts_with("1,200 files (36 GB) are online only."));
    let none = FilesHere {
        online_files: Some(0),
        ..here()
    };
    assert_eq!(said(Some(&none), false), "");
    assert_eq!(said(Some(&none), true), careful);
}

/// The command stands beside the reason in the dialog alone.
#[test]
fn no_command_is_promised_where_none_shows() {
    let fuse = WhenOpened {
        command: Some("sudo dnf install fuse3".to_owned()),
        ..WhenOpened::new(WhenOpenedResult::NoFuse)
    };
    let alone = "Needs the package fuse3, which isn't on this computer.";
    let row = settings_row(
        &FilesHere {
            files: FilesMode::Everything,
            when_opened: fuse.clone(),
            ..here()
        },
        false,
    );
    assert_eq!(row.1, alone);
    let answer = ChangeFilesAnswer {
        when_opened: Some(fuse),
        ..ChangeFilesAnswer::new(ChangeFilesResult::NotPossible)
    };
    assert!(
        not_changed(&answer)
            .unwrap()
            .0
            .ends_with("this command, then try again:")
    );
    assert_eq!(not_changed_alone(answer).as_deref(), Some(alone));
}

#[test]
fn a_download_of_everything_that_lacks_files_can_be_ended() {
    let mut files = FilesHere {
        changing_to: Some(FilesMode::Everything),
        remaining_files: Some(3),
        waits_for: Some(FilesWait::Space),
        ..here()
    };
    let (_, line, button) = settings_row(&files, false);
    assert_eq!(
        line,
        "3 files are still online only. Downloading everything waits: too little is free on this disk."
    );
    assert_eq!(button.action, Some(Action::ShowStillOnline));
    let stop = stop_beside(&files, true);
    assert!(stop.action == Some(Action::StopEverything) && stop.busy);
    // Otherwise it is the row's own button.
    files.remaining_files = None;
    assert_eq!(
        settings_row(&files, false).2.action,
        Some(Action::StopEverything)
    );
    assert_eq!(stop_beside(&files, false), Button::default());
    files.changing_to = Some(FilesMode::WhenOpened);
    assert!(settings_row(&files, false).2.busy, "it keeps the keyboard");
}

#[test]
fn the_figures_of_the_question_are_never_more_than_is_known() {
    let words = |to, files: &FilesHere| change(to, files, "~/OneDrive", Service::ONEDRIVE);
    for freeable_bytes in [None, Some(0)] {
        let files = FilesHere {
            freeable_bytes,
            ..here()
        };
        assert_eq!(
            words(FilesMode::WhenOpened, &files).tick,
            "Free up space now"
        );
    }
    let tight = FilesHere {
        free_bytes: Some(37 * GIB),
        ..here()
    };
    let words = words(FilesMode::Everything, &tight);
    assert!(words.can);
    assert_eq!(
        words.line,
        "Downloads 36 GB, which leaves only 1 GB free on this disk."
    );
}
