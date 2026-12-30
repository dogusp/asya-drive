//! The `asya-drived` binary with a command line that runs no daemon, on every system.

#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use asya_drived::exit::Status;

const DAEMON: &str = env!("CARGO_BIN_EXE_asya-drived");

fn code(status: Status) -> i32 {
    i32::from(status.code())
}

#[test]
fn version_prints_the_version() {
    let output = std::process::Command::new(DAEMON)
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code(Status::Success)));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("asya-drived {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_prints_the_usage() {
    let output = std::process::Command::new(DAEMON)
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code(Status::Success)));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Usage: asya-drived [--help | --version]"),
        "{text}"
    );
}

#[test]
fn an_unknown_argument_is_a_usage_error() {
    let output = std::process::Command::new(DAEMON)
        .arg("--frobnicate")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code(Status::Usage)));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("unknown argument `--frobnicate`"), "{text}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
}
