//! Live tests of the whole engine: the engine as the daemon runs it, a real folder, a real database, and
//! the real drive of a **test account**.
//!
//! **The engine syncs a whole drive, so these tests only run on one that may be lost.** What you do
//! by hand for each test account, once, is in `docs/DEVELOPMENT.md`, "The test accounts of the live tests": the
//! sign-in, the folder that marks the drive, what may be in it. Otherwise every test fails with a sentence
//! that says what is missing, before it changed anything (`crates/onedrive/tests/live/test_drive.rs`, the
//! rule for all live tests that write). Then, once for each account:
//!
//! ```text
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-engine --test live -- --ignored --nocapture --test-threads=1 --skip live_google
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=work     cargo test -p asya-drive-engine --test live -- --ignored --nocapture --test-threads=1 --skip live_google
//! ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=google   cargo test -p asya-drive-engine --test live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! The tests called `live_google_…` are about what only a Google drive has, and fail with another account. Two
//! of them print whether this run really showed what they are for: `live_google_a_file_in_several_folders` and
//! `live_google_saved_at_the_same_moment`.
//!
//! With `work`, three tests fail at their end and say what to look for in the account's recycle bin, for Microsoft
//! documents no request that would show it: `live_deletions_go_to_the_trash_and_the_recycle_bin`,
//! `live_the_drives_version_of_a_conflict_is_kept` and `live_this_computers_version_of_a_conflict_is_kept`. Once you
//! saw it there for one of them, run that test alone again with `ASYA_DRIVE_LIVE_BIN_SEEN=1`. Only a person
//! who looked sets it.
//!
//! Do not change anything in the account meanwhile. Each test works in a folder of its own below
//! `Asya Drive engine live tests` and moves it to the recycle bin at the end; what a run that was killed
//! left there goes with the next one. The folders on this computer are in Cargo's target folder.
//!
//! Another provider needs a `live::cloud::Cloud` of its own, as `live/microsoft.rs` and `live/google.rs` are,
//! and its line in [`Account`] and [`live_tests`]; the scenarios stay as they are.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    reason = "test helpers: a panic is how a test fails, and the notes are for the person running them"
)]

#[path = "live/bench.rs"]
mod bench;
mod by_system;
#[path = "live/cloud.rs"]
mod cloud;
#[path = "live/google.rs"]
mod google;
#[path = "live/googles.rs"]
mod googles;
#[path = "live/guard.rs"]
mod guard;
#[path = "live/leaving.rs"]
mod leaving;
#[path = "live/machine.rs"]
mod machine;
#[path = "live/microsoft.rs"]
mod microsoft;
#[path = "live/pairs.rs"]
mod pairs;
// The daemon's own: what it gives to the state database is what is tested here.
#[allow(dead_code, reason = "these tests ask for no single items")]
#[path = "../../core/src/remote.rs"]
mod remote;
#[path = "live/scenarios.rs"]
mod scenarios;
#[path = "../../onedrive/tests/live/sign_in.rs"]
mod sign_in;
#[path = "../../gdrive/tests/live/stored.rs"]
mod stored;
#[path = "../../onedrive/tests/live/test_drive.rs"]
mod test_drive;
#[path = "../../onedrive/tests/live/told.rs"]
mod told;
#[path = "live/watched.rs"]
mod watched;

use asya_drive_onedrive::AccountKind;
use bench::{Bench, Desk};
use cloud::Live;
use google::Google;
use microsoft::Microsoft;

/// The test account that the environment names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Account {
    Microsoft(AccountKind),
    Google,
}

/// The account to use, which this program has alone from here on; `None` when live tests are off.
fn account() -> Live<Option<Account>> {
    let is = |name: &str, value: &str| std::env::var(name).as_deref() == Ok(value);
    if is("ASYA_DRIVE_LIVE", "1") && is("ASYA_DRIVE_LIVE_ACCOUNT", "google") {
        test_drive::alone("google")?;
        return Ok(Some(Account::Google));
    }
    let kind = sign_in::live_account().map_err(|why| format!("{why}, or google"))?;
    Ok(kind.map(Account::Microsoft))
}

/// Runs `test` with Microsoft's account `kind`.
async fn on_microsoft(
    kind: AccountKind,
    name: &str,
    test: impl AsyncFnOnce(&Bench<Microsoft>) -> Live,
) -> Live {
    // Before the sign-in is read: the test that had it before may have renewed it.
    let desk = Desk::of(sign_in::account_attribute(kind))?;
    bench::run(desk, Microsoft::signed_in(kind), name, test).await
}

/// The same with Google's.
async fn on_google(name: &str, test: impl AsyncFnOnce(&Bench<Google>) -> Live) -> Live {
    let desk = Desk::of("google")?;
    bench::run(desk, Google::signed_in(), name, test).await
}

macro_rules! live_tests {
    ($($name:ident: $of:ident::$scenario:ident,)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "live: needs ASYA_DRIVE_LIVE=1, a stored sign-in and a drive marked by hand"]
        async fn $name() -> Live {
            let name = stringify!($scenario);
            match account()? {
                None => Ok(()),
                Some(Account::Microsoft(kind)) => {
                    on_microsoft(kind, name, $of::$scenario::<Microsoft>).await
                }
                Some(Account::Google) => on_google(name, $of::$scenario::<Google>).await,
            }
        }
    )*};
}

macro_rules! live_tests_of_google {
    ($($name:ident: $scenario:ident,)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "live: needs ASYA_DRIVE_LIVE=1, Google's stored sign-in and a drive marked by hand"]
        async fn $name() -> Live {
            match account()? {
                None => Ok(()),
                Some(Account::Google) => on_google(stringify!($scenario), googles::$scenario).await,
                // Not passed over: it would look as if it had shown something.
                Some(Account::Microsoft(_)) => Err(
                    "this test needs ASYA_DRIVE_LIVE_ACCOUNT=google; leave it out with --skip live_google"
                        .to_owned(),
                ),
            }
        }
    )*};
}

live_tests! {
    live_a_new_computer_gets_everything: scenarios::first_download,
    live_new_and_changed_files_go_up: scenarios::changes_go_up,
    live_a_large_file_goes_on_after_a_restart_both_ways: scenarios::large_file_goes_on,
    live_renames_and_moves_keep_the_items: scenarios::renames_and_moves,
    live_renames_of_only_the_case_go_both_ways: scenarios::case_only_renames,
    live_deletions_go_to_the_trash_and_the_recycle_bin: scenarios::deletions,
    live_a_file_edited_on_both_sides_is_kept_twice: scenarios::edited_on_both_sides,
    live_an_edit_wins_over_a_deletion: scenarios::an_edit_wins_over_a_deletion,
    live_two_computers_lose_nothing: scenarios::two_computers,
    live_joining_a_folder_with_files_deletes_nothing: scenarios::merge,
    live_many_deletions_ask_first: scenarios::many_deletions_ask,
    live_names_the_drive_refuses_stay_here: scenarios::refused_names,
    live_a_folder_left_out_stays_on_the_drive: scenarios::left_out,
    live_new_files_go_up_before_their_folder_leaves: leaving::new_files_go_up_first,
    live_what_is_missing_in_a_folder_chosen_again_comes_down: leaving::missing_files_come_again,
    live_the_drives_version_of_a_conflict_is_kept: pairs::the_drives_is_kept,
    live_this_computers_version_of_a_conflict_is_kept: pairs::this_computers_is_kept,
    live_a_version_changed_before_the_choice_is_not_chosen: pairs::changed_before_the_choice,
    live_a_version_changed_after_the_choice_is_not_chosen: pairs::changed_after_the_choice,
}

live_tests_of_google! {
    live_google_two_files_of_one_name_are_both_left_alone: equal_names,
    live_google_a_file_in_several_folders: several_folders,
    live_google_a_document_is_renamed_and_moved_with_its_page: document_is_its_page,
    live_google_a_deleted_page_deletes_no_document_without_an_answer: deleted_page_asks,
    live_google_a_file_added_to_a_folder_being_deleted_survives: added_while_deleted,
    live_google_saved_at_the_same_moment: saved_at_the_same_moment,
    live_google_a_kept_version_has_the_other_in_its_history: kept_with_its_history,
    live_google_a_renamed_version_is_not_the_one_that_was_shown: renamed_before_the_choice,
}
