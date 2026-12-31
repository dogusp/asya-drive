use super::*;
use crate::accounts::system::as_here;

fn stop(side: StopSide, count: u64) -> SafetyStop {
    SafetyStop {
        id: "5".repeat(32),
        side,
        reason: StopReason::Limit,
        count,
        percent: 40,
        main_folder: Some("Photos".to_owned()),
        limit_percent: 20,
        limit_files: 500,
        retention_days: Some(30),
        choices: vec![StopChoice::BringBack, StopChoice::ApplyDeletions],
        answered: false,
        online_only: None,
    }
}

#[test]
fn an_answered_stop_asks_nothing() {
    assert_eq!(
        under_way(&stop(StopSide::Local, 1_204), Service::GOOGLE_DRIVE),
        [
            "Your answer is being carried out",
            "It is about the 1,204 files that disappeared on this computer. If Google Drive can't be \
             reached now, it goes on as soon as it can."
        ]
    );
    let [_, one] = under_way(&stop(StopSide::Remote, 1), Service::ONEDRIVE);
    assert!(one.starts_with("It is about the 1 file that disappeared from OneDrive."));
    let [_, unknown] = under_way(&stop(StopSide::Unknown, 2), Service::ONEDRIVE);
    assert!(unknown.starts_with("It is about the 2 files that disappeared. "));
}

fn texts(stop: &SafetyStop, service: Service) -> Vec<String> {
    let mut texts = vec![
        title(stop, service),
        body(stop, service),
        list_title(stop, service),
        list_body(stop, service),
        foot(stop, service),
    ];
    for card in cards(stop, None, service) {
        texts.extend([card.title, card.text, card.button.text]);
    }
    texts
}

/// What is deleted, and where: a stop that names the wrong side makes the user answer the wrong
/// question.
#[test]
fn deletions_here_are_about_the_drive() {
    let stop = stop(StopSide::Local, 1204);
    let body = body(&stop, Service::ONEDRIVE);
    assert!(body.starts_with(
        "1,204 files disappeared on this computer, most of them from \u{2068}Photos\u{2069}."
    ));
    assert!(body.contains("Asya Drive deleted nothing on OneDrive"));
    assert!(list_title(&stop, Service::ONEDRIVE).ends_with("deleted on OneDrive"));
    assert!(list_body(&stop, Service::ONEDRIVE).contains("deleted from OneDrive"));
    let cards = cards(&stop, None, Service::ONEDRIVE);
    assert_eq!(cards[0].choice, "bringBack");
    assert!(cards[0].recommended && cards[0].text.starts_with("Download the 1,204 files"));
    assert_eq!(cards[0].button.text, "Download 1,204 files");
    assert_eq!(cards[1].title, "Delete them on OneDrive too");
    assert!(
        cards[1].text.contains("the OneDrive recycle bin") && cards[1].text.contains("30 days")
    );
    assert_eq!(cards[1].button.text, "Move to recycle bin");
    assert!(!cards[1].recommended);
    assert!(answered(&stop, StopChoice::ApplyDeletions, Service::ONEDRIVE).contains("recycle bin"));
    assert!(answered(&stop, StopChoice::BringBack, Service::ONEDRIVE).starts_with("Downloading"));
}

#[test]
fn deletions_on_the_drive_are_about_this_computer() {
    let stop = stop(StopSide::Remote, 1204);
    let body = body(&stop, Service::ONEDRIVE);
    assert!(body.starts_with("1,204 files disappeared from OneDrive"));
    assert!(body.contains("Asya Drive deleted nothing on this computer"));
    assert!(list_title(&stop, Service::ONEDRIVE).ends_with("deleted on this computer"));
    assert!(list_body(&stop, Service::ONEDRIVE).contains("deleted from this computer"));
    let cards = cards(&stop, None, Service::ONEDRIVE);
    assert!(cards[0].text.starts_with("Upload the 1,204 files"));
    assert_eq!(cards[1].title, "Delete them on this computer too");
    assert!(
        cards[1]
            .text
            .contains(&as_here("the trash on this computer"))
    );
    assert!(!cards[1].text.contains("recycle bin"));
    assert_eq!(cards[1].button.text, as_here("Move to trash"));
    assert!(
        answered(&stop, StopChoice::ApplyDeletions, Service::ONEDRIVE)
            .ends_with(&as_here("to the trash"))
    );
    assert!(answered(&stop, StopChoice::BringBack, Service::ONEDRIVE).starts_with("Uploading"));
}

#[test]
fn a_side_this_version_does_not_know_is_not_guessed() {
    let stop = stop(StopSide::Unknown, 3);
    let body = body(&stop, Service::ONEDRIVE);
    assert!(!body.contains("this computer") && !body.contains("OneDrive"));
    assert_eq!(
        list_title(&stop, Service::ONEDRIVE),
        "Files that would be deleted"
    );
    assert!(
        cards(&stop, None, Service::ONEDRIVE).is_empty(),
        "neither is an answer"
    );
    assert_eq!(check(&stop, false).action, Some(Action::CheckNow));
}

#[test]
fn a_drive_that_looks_empty_is_looked_at_again_first() {
    let mut stop = stop(StopSide::Remote, 900);
    stop.reason = StopReason::LooksEmpty;
    stop.choices = Vec::new();
    assert_eq!(
        title(&stop, Service::ONEDRIVE),
        "Syncing stopped: OneDrive suddenly looks empty"
    );
    assert_eq!(
        cards(&stop, None, Service::ONEDRIVE),
        [] as [crate::accounts::view::StopCard; 0]
    );
    assert_eq!(check(&stop, false).text, "Check again");
    assert!(check(&stop, true).busy);
    stop.choices = vec![StopChoice::BringBack];
    let cards = cards(&stop, None, Service::ONEDRIVE);
    assert_eq!(cards[0].title, "Upload them again");
    assert!(!cards[0].recommended, "looking again is");
    assert_eq!(check(&stop, false).action, Some(Action::CheckNow));
}

#[test]
fn one_file_and_a_small_share_read_well() {
    for side in [StopSide::Local, StopSide::Remote] {
        let mut stop = stop(side, 1);
        stop.percent = 0;
        stop.choices.push(StopChoice::KeepHere);
        let texts = texts(&stop, Service::ONEDRIVE).join("\n");
        assert!(texts.contains("less than 1% of your synced files"));
        assert!(!texts.contains("most of them"));
        assert!(
            !texts.contains("1 files") && !texts.contains(" them "),
            "{texts}"
        );
    }
}

#[test]
fn an_answer_this_version_does_not_know_is_not_offered() {
    let mut stop = stop(StopSide::Remote, 2);
    stop.choices = vec![StopChoice::Unknown, StopChoice::ApplyDeletions];
    let cards = cards(&stop, Some(StopChoice::ApplyDeletions), Service::ONEDRIVE);
    assert_eq!(cards.len(), 1);
    assert!(cards[0].button.busy);
    assert!(!cards[0].recommended, "deleting never is");
    for (choice, name) in CHOICES {
        assert_eq!(choice_from(name), Some(choice));
    }
    assert_eq!(choice_from(""), None);
    assert_eq!(choice_from("unknown"), None);
}

#[test]
fn no_text_names_a_provider_by_itself() {
    for side in [StopSide::Local, StopSide::Remote, StopSide::Unknown] {
        for reason in [StopReason::Limit, StopReason::LooksEmpty] {
            let mut stop = stop(side, 7);
            stop.reason = reason;
            stop.choices.push(StopChoice::KeepHere);
            for service in [Service::GOOGLE_DRIVE, Service::UNKNOWN] {
                for text in texts(&stop, service) {
                    assert!(!text.contains("OneDrive"), "{text}");
                    assert!(!text.contains("recycle bin"), "{text}");
                }
            }
        }
    }
}

#[test]
fn the_rest_of_the_files_is_offered() {
    let stop = stop(StopSide::Local, 1204);
    assert_eq!(all(&stop, 5).text, "Review all 1,204");
    assert_eq!(all(&stop, 1204), Button::default());
    let row = file_row(&StopFile {
        name: "a\u{202E}b".to_owned(),
        folder: String::new(),
        size: Some(2048),
        online_only: Some(false),
    });
    assert_eq!(row.title, "a\\u{202E}b");
    assert_eq!(row.action, "Top level");
    assert_eq!(row.figure, "2 KB");
    let row = file_row(&StopFile {
        name: "a".to_owned(),
        folder: "b".to_owned(),
        size: None,
        online_only: None,
    });
    assert_eq!(row.figure, "");
    assert_eq!(row.key, "b/a");
}

#[test]
fn both_sides_of_a_google_account_have_a_trash_with_its_place() {
    let here = stop(StopSide::Local, 7);
    let there = cards(&here, None, Service::GOOGLE_DRIVE).remove(1);
    assert!(
        there
            .text
            .contains("to the trash on Google Drive, which keeps things for 30 days")
    );
    assert_eq!(there.button.text, "Move to trash on Google Drive");
    let gone = stop(StopSide::Remote, 7);
    let here = cards(&gone, None, Service::GOOGLE_DRIVE).remove(1);
    assert_eq!(here.button.text, as_here("Move to trash on this computer"));
    assert!(
        answered(&gone, StopChoice::ApplyDeletions, Service::GOOGLE_DRIVE)
            .ends_with(&as_here("to the trash on this computer"))
    );
}

/// Of files that are online only there is nothing on this computer to bring back from.
#[test]
fn files_that_are_online_only_are_counted() {
    for (count, says) in [
        (None, None),
        (Some(0), None),
        (Some(1), Some(" 1 of them is online only:")),
        (Some(1204), Some(" 1,204 of them are online only:")),
    ] {
        let stop = SafetyStop {
            online_only: count,
            ..stop(StopSide::Remote, 2000)
        };
        let body = body(&stop, Service::ONEDRIVE);
        match says {
            Some(says) => assert!(body.contains(says), "{body}"),
            None => assert!(!body.contains("online only"), "{body}"),
        }
    }
    let row = |online_only| {
        file_row(&StopFile {
            name: "a.txt".to_owned(),
            folder: String::new(),
            size: Some(1 << 20),
            online_only,
        })
        .figure
    };
    assert_eq!(row(Some(true)), "1 MB · online only");
    assert_eq!(row(Some(false)), "1 MB");
    assert_eq!(row(None), "1 MB");
}

/// DESIGN §22.10: what goes from a library goes for other people too, and it is said wherever it can be agreed to.
#[test]
fn a_librarys_stop_says_whom_it_concerns() {
    let mut local = stop(StopSide::Local, 2_100);
    local.retention_days = Some(93);
    let said = texts(&local, Service::LIBRARY);
    assert!(said[1].contains("40% of the files in this library's folder"));
    assert!(said[1].contains("for everyone who uses this site, so Asya Drive deleted nothing"));
    assert_eq!(
        said[2],
        "Files that would be deleted for everyone who uses this site"
    );
    let answers = cards(&local, None, Service::LIBRARY);
    assert!(answers[0].recommended && answers[0].title == "Bring them back");
    assert_eq!(
        answers[1].title,
        "Delete them for everyone who uses this site"
    );
    assert_eq!(
        answers[1].text,
        "They go to the site's recycle bin, where they can be restored for up to 93 days. Choose this only if \
         you removed them on purpose and nobody needs them."
    );
    assert_eq!(answers[1].button.text, "Delete for everyone…");
    assert!(deletes_for_others(
        &local,
        StopChoice::ApplyDeletions,
        Service::LIBRARY
    ));
    assert!(!deletes_for_others(
        &local,
        StopChoice::BringBack,
        Service::LIBRARY
    ));
    assert!(!deletes_for_others(
        &local,
        StopChoice::ApplyDeletions,
        Service::ONEDRIVE
    ));

    let remote = stop(StopSide::Remote, 1);
    let said = texts(&remote, Service::LIBRARY);
    assert!(said[1].starts_with("1 file disappeared from the library. Somebody may have deleted"));
    assert!(
        said[1].ends_with("Asya Drive deleted nothing on this computer and is waiting for you.")
    );
    let answers = cards(&remote, None, Service::LIBRARY);
    assert!(answers.iter().all(|card| !card.recommended));
    assert_eq!(answers[0].title, "Keep it and upload it again");
    assert_eq!(answers[1].title, "Delete it on this computer too");
    assert!(!deletes_for_others(
        &remote,
        StopChoice::ApplyDeletions,
        Service::LIBRARY
    ));

    let mut empty = stop(StopSide::Remote, 9);
    empty.reason = StopReason::LooksEmpty;
    assert_eq!(
        title(&empty, Service::LIBRARY),
        "Syncing stopped: the library suddenly looks empty"
    );
    for stop in [&local, &remote, &empty] {
        for said in texts(stop, Service::LIBRARY) {
            assert!(!said.contains("OneDrive"), "{said}");
        }
    }
}
