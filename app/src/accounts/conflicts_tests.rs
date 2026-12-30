use super::*;
use crate::accounts::format::tests::clock;
use crate::accounts::system::as_here;

/// 15 December 2026, 10:24.
const CHANGED_AT: i64 = 1_797_330_240;
const ONEDRIVE: Service = Service::ONEDRIVE;
const GOOGLE: Service = Service::GOOGLE_DRIVE;

fn conflict() -> Conflict {
    Conflict {
        id: 7,
        generation: "g1".to_owned(),
        remote: ConflictVersion {
            folder: "Notes".to_owned(),
            name: "Recipes.md".to_owned(),
            size: 12 << 10,
            modified_at: CHANGED_AT,
        },
        local: ConflictVersion {
            folder: "Notes".to_owned(),
            name: "Recipes (conflict, laptop, 2026-12-15).md".to_owned(),
            size: 14 << 10,
            modified_at: CHANGED_AT - 180,
        },
        uploaded: true,
        happened_at: CHANGED_AT,
        offers: vec![KeptVersion::Remote, KeptVersion::Local],
        under_way: None,
        trouble: None,
    }
}

fn card(conflict: &Conflict, stands: Stands, service: Service) -> ConflictView {
    let row = row(conflict, stands, false, None, service, &clock());
    *row.conflict.unwrap()
}

#[test]
fn a_card_shows_both_versions_and_what_can_be_done() {
    let row = row(&conflict(), Stands::Open, false, None, ONEDRIVE, &clock());
    assert_eq!((row.key.as_str(), row.kind), ("7", RowKind::Conflict));
    assert_eq!(row.title, "Recipes.md");
    assert_eq!(row.text, "in \u{2068}Notes\u{2069}");
    assert_eq!(
        row.spoken,
        "Conflict: \u{2068}Recipes.md\u{2069} in \u{2068}Notes\u{2069}"
    );
    let view = row.conflict.unwrap();
    assert_eq!(view.stamp, "g1");
    assert_eq!(view.line, Line::default());
    assert_eq!(view.both, Button::new("Keep both", Action::KeepBoth));

    let drive = view.drive;
    assert_eq!(drive.label, "OneDrive version");
    assert_eq!(drive.name, "Recipes.md");
    assert_eq!(drive.changed, "Changed 15 Dec 2026, 10:24 on OneDrive");
    assert_eq!(drive.show.action, Some(Action::ShowDriveVersion));
    assert_eq!(
        drive.keep,
        Button::new("Keep only this", Action::KeepDriveVersion)
    );
    assert_eq!(drive.show_name, "Show the OneDrive version in its folder");
    assert_eq!(drive.keep_name, "Keep only the OneDrive version");

    let here = view.here;
    assert_eq!(here.label, "This computer's version");
    assert_eq!(here.changed, "Changed 15 Dec 2026, 10:21 on this computer");
    assert_eq!(here.show.action, Some(Action::ShowHereVersion));
    assert_eq!(here.keep.action, Some(Action::KeepHereVersion));
    assert_eq!(here.keep_name, "Keep only this computer's version");
    assert_ne!(here.size, drive.size);

    let mut top = conflict();
    top.remote.folder = String::new();
    let row = super::row(&top, Stands::Open, false, None, GOOGLE, &clock());
    assert_eq!(row.text, "at the top level");
    let view = row.conflict.unwrap();
    assert_eq!(view.drive.label, "Google Drive version");
}

/// Names come from outside: nothing in them turns the sentence around.
#[test]
fn names_from_outside_are_made_safe() {
    let mut bad = conflict();
    bad.remote.name = "a\u{202e}b\n.md".to_owned();
    bad.local.name = "c\u{202e}d".to_owned();
    let row = row(&bad, Stands::Open, false, None, ONEDRIVE, &clock());
    let view = row.conflict.unwrap();
    for text in [&row.title, &row.spoken, &view.drive.name, &view.here.name] {
        assert!(!text.contains(['\u{202e}', '\n']), "{text:?}");
    }
    assert!(!kept_both(&bad.remote.name).contains('\u{202e}'));
}

/// An account that only downloads has one choice, and only for a copy that isn't on the drive.
#[test]
fn only_what_is_offered_has_a_button() {
    let mut one = conflict();
    one.offers = vec![KeptVersion::Remote];
    let view = card(&one, Stands::Open, ONEDRIVE);
    assert!(view.drive.keep.action.is_some());
    assert_eq!(view.here.keep, Button::default());
    one.offers.clear();
    let view = card(&one, Stands::Open, ONEDRIVE);
    assert_eq!(view.drive.keep, Button::default());
    assert!(view.both.action.is_some() && view.drive.show.action.is_some());
}

#[test]
fn a_card_says_what_becomes_of_the_choice() {
    let sending = card(
        &conflict(),
        Stands::Sending(Action::KeepHereVersion),
        ONEDRIVE,
    );
    assert!(sending.here.keep.busy && !sending.drive.keep.busy && !sending.both.busy);

    let waiting = card(&conflict(), Stands::Keeps(KeptVersion::Local), ONEDRIVE);
    assert_eq!(waiting.line.text, "Keeping only this computer's version.");
    for button in [&waiting.here.keep, &waiting.drive.keep, &waiting.both] {
        assert_eq!(button, &Button::default(), "Undo is the way back");
    }

    let held = card(&conflict(), Stands::Held, ONEDRIVE);
    assert!(held.held && !held.both.busy && !waiting.held);

    let mut under_way = conflict();
    under_way.under_way = Some(KeptVersion::Local);
    let line = card(&under_way, Stands::Open, ONEDRIVE).line.text;
    assert!(
        line.ends_with("as an earlier version of the file."),
        "{line}"
    );
    under_way.under_way = Some(KeptVersion::Remote);
    let view = card(&under_way, Stands::Open, GOOGLE);
    assert_eq!(view.line.look, Look::Checking);
    assert_eq!(
        view.line.text,
        as_here(
            "Keeping only the Google Drive version. The other copy is going to the trash on this computer \
         and the trash on Google Drive."
        )
    );
    assert_eq!(view.drive.keep, Button::default());
    assert_eq!(view.here.keep, Button::default());
    assert!(view.both.action.is_some(), "it can still be taken back");
    // One that waits doesn't look as if it were being done.
    let row = row(
        &under_way,
        Stands::Open,
        false,
        Some(LeavingWait::Paused),
        ONEDRIVE,
        &clock(),
    );
    let line = row.conflict.unwrap().line;
    assert_eq!(line.look, Look::Plain);
    assert!(line.text.ends_with(" once you resume."), "{}", line.text);
}

#[test]
fn a_card_says_why_nothing_was_done() {
    for (trouble, text) in [
        (ConflictTrouble::Changed, CHANGED),
        (
            ConflictTrouble::TrashRefused,
            "The other copy couldn't be moved to the trash, so both are still here.",
        ),
        (
            ConflictTrouble::Unknown,
            "That couldn't be done, so both copies are still here.",
        ),
    ] {
        let mut failed = conflict();
        failed.trouble = Some(trouble);
        let view = card(&failed, Stands::Open, ONEDRIVE);
        assert_eq!(view.line, Line::new(Look::Warning, as_here(text)));
        assert!(view.both.action.is_some() && view.here.keep.action.is_some());
    }
    let row = row(&conflict(), Stands::Open, true, None, ONEDRIVE, &clock());
    assert_eq!(row.conflict.unwrap().line.text, CHANGED);
}

#[test]
fn what_is_kept_and_where_the_other_goes_is_said() {
    assert_eq!(
        kept(KeptVersion::Remote, true, None, ONEDRIVE),
        as_here(
            "Kept the OneDrive version. The other copy is going to the trash and the OneDrive recycle bin."
        )
    );
    assert_eq!(
        kept(KeptVersion::Local, false, None, ONEDRIVE),
        as_here(
            "Kept this computer's version under the original name. The other copy is going to the trash."
        )
    );
    assert_eq!(
        kept(
            KeptVersion::Remote,
            false,
            Some(LeavingWait::Offline),
            GOOGLE
        ),
        as_here(
            "Kept the Google Drive version. The other copy goes to the trash on this computer once you're \
         back online."
        )
    );
    // The bin of the drive has the second copy of the version that stays, not the drive's own.
    assert_eq!(
        kept(KeptVersion::Local, true, None, ONEDRIVE),
        as_here(
            "Kept this computer's version under the original name. The OneDrive version is going to the \
         trash, and stays on OneDrive as an earlier version of the file."
        )
    );
    assert_eq!(
        kept(KeptVersion::Local, true, Some(LeavingWait::Paused), GOOGLE),
        as_here(
            "Kept this computer's version under the original name. The Google Drive version goes to the \
         trash on this computer once you resume, and stays on Google Drive as an earlier version of \
         the file."
        )
    );
    assert_eq!(
        kept(KeptVersion::Local, true, None, Service::UNKNOWN),
        as_here(
            "Kept this computer's version under the original name. The version on your cloud drive is \
         going to the trash on this computer, and stays on your cloud drive as an earlier version of \
         the file."
        )
    );
    assert_eq!(marked(1), "Marked 1 conflict as reviewed.");
    assert_eq!(marked(1_200), "Marked 1,200 conflicts as reviewed.");
    assert!(marked(0).starts_with("Nothing was left to mark"));
}

/// Every wait and every refusal has words of its own, and none names the wrong service.
#[test]
fn every_answer_has_words() {
    let waits = [
        LeavingWait::Offline,
        LeavingWait::Paused,
        LeavingWait::SignedOut,
        LeavingWait::Quota,
        LeavingWait::Trash,
        LeavingWait::StopAnswer,
    ];
    let mut said: Vec<String> = waits.iter().map(|wait| body(Some(*wait))).collect();
    said.push(body(None));
    said.sort();
    said.dedup();
    assert_eq!(said.len(), waits.len() + 1);
    assert_eq!(body(Some(LeavingWait::Unknown)), body(None));

    let results = [
        ConflictResult::Changed,
        ConflictResult::NotOffered,
        ConflictResult::UnderWay,
        ConflictResult::FolderProblem,
        ConflictResult::SafetyStop,
        ConflictResult::SettingUp,
        ConflictResult::DriveReplaced,
        ConflictResult::Unknown,
    ];
    let mut said: Vec<String> = results
        .iter()
        .map(|result| refused(*result, GOOGLE))
        .collect();
    assert!(said.iter().all(|text| !text.contains("OneDrive")));
    assert_eq!(
        refused(ConflictResult::UnderWay, ONEDRIVE),
        "The version you chose before is already being kept, so this can't be changed any more."
    );
    said.sort();
    said.dedup();
    assert_eq!(said.len(), results.len());
}

#[test]
fn those_that_cannot_be_listed_are_counted() {
    assert_eq!(
        missing(1, true, None),
        "1 more file changed in two places and can't be listed now: one of its versions isn't where it \
         was. It is listed when Asya Drive finds it again."
    );
    assert_eq!(
        missing(1_000, false, Some(LeavingWait::Paused)),
        "1,000 files changed in two places and can't be listed now: versions of them aren't where they \
         were. They are listed when Asya Drive finds them again, once you resume."
    );
    let row = note("not found", missing(2, true, None));
    assert_eq!(row.kind, RowKind::Note);
    assert_eq!(row.title, row.spoken);
}

#[test]
fn the_banner_counts_them() {
    let (one, link) = banner(1);
    assert_eq!(
        one.text,
        "1 file changed in two places. Both copies were kept."
    );
    assert_eq!(link, "1 file changed in two places");
    assert_eq!(one.button.action, Some(Action::ReviewConflicts));
    assert!(
        banner(2)
            .0
            .text
            .starts_with("2 files changed in two places")
    );
}
