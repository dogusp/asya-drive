//! The program's exit statuses. Scripts decide by them, so a value never changes meaning.

use std::process::ExitCode;

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Status {
    /// What was asked for was printed.
    Success = 0,
    /// It failed; the reason is printed.
    Failure = 1,
    /// The command line was wrong.
    Usage = 2,
    /// The daemon could not be reached or started, or the program answering in its place is not
    /// ours.
    NoDaemon = 3,
    /// There is no such account or folder.
    NotFound = 4,
    /// Nothing of the drive was read yet: asking again later may work.
    NotReady = 5,
    /// With `--from-file-manager`: it failed, and no notification could tell the user. The file manager's add-on
    /// writes that to its log (`AD_NOT_TOLD` in `file-managers/core`).
    NotTold = 6,
    /// Of `before-removal`: files are online only, and nobody confirmed that they leave their folders. The packages act
    /// on it (ARCHITECTURE §9).
    OnlineOnly = 7,
    /// Of `before-removal`: every folder is an ordinary one, but the service still runs.
    StillRuns = 8,
}

impl From<Status> for ExitCode {
    fn from(status: Status) -> Self {
        ExitCode::from(status as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::Status;

    #[test]
    fn the_codes_never_change() {
        let all = [
            Status::Success,
            Status::Failure,
            Status::Usage,
            Status::NoDaemon,
            Status::NotFound,
            Status::NotReady,
            Status::NotTold,
            Status::OnlineOnly,
            Status::StillRuns,
        ];
        assert_eq!(all.map(|status| status as u8), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    /// The add-ons are built apart, and tell by the status whether anybody was told.
    #[test]
    fn the_file_managers_know_the_statuses() {
        let header = include_str!("../../file-managers/core/asya_drive_files.h");
        for (name, status) in [
            ("AD_NOT_UNDERSTOOD", Status::Usage),
            ("AD_NOT_TOLD", Status::NotTold),
        ] {
            let line = format!("\n#define {name} {}\n", status as u8);
            assert!(header.contains(&line), "{name}");
        }
    }
}
