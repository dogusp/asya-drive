//! A program that left the folder it was started in doesn't hold it. One test in this file: it changes the folder of the
//! whole process.

#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{env, fs, process::Command};

use asya_drive_portable::windows::{leave_this_folder, system_folder};

#[test]
fn the_folder_a_program_was_started_in_can_be_renamed_once_it_left() {
    let outer = tempfile::tempdir().unwrap();
    let (folder, renamed) = (outer.path().join("before"), outer.path().join("after"));
    fs::create_dir(&folder).unwrap();
    env::set_current_dir(&folder).unwrap();
    assert!(fs::rename(&folder, &renamed).is_err(), "nothing holds it");

    leave_this_folder().unwrap();
    let system = system_folder().unwrap();
    assert!(system.join("cmd.exe").is_file(), "{}", system.display());
    assert_eq!(env::current_dir().unwrap(), system);
    fs::rename(&folder, &renamed).unwrap();

    // And what it starts isn't there either.
    let told = Command::new("cmd.exe").args(["/c", "cd"]).output().unwrap();
    let told = String::from_utf8(told.stdout).unwrap();
    assert!(
        told.trim_end()
            .eq_ignore_ascii_case(&system.to_string_lossy()),
        "{told}"
    );
}
