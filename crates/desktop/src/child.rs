//! A program that is started and then goes on by itself, watched for a moment.

use std::{future::Future, io, process::ExitStatus, time::Duration};

/// How long a program that was started is watched for an early end, by default.
pub(crate) const GRACE: Duration = Duration::from_secs(5);

/// Why a program does not run.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotStarted {
    /// It is not there, or the system does not let it run.
    #[error("the program could not be started")]
    Refused(#[source] io::Error),
    /// It ended at once with this status, `None` when a signal ended it.
    #[error("the program ended at once with the status {0:?}")]
    Ended(Option<i32>),
}

/// Watches a program for `grace`, whose end is what `ended` waits for. One that has ended by then without a fault had
/// nothing to do.
pub(crate) async fn watch(
    ended: impl Future<Output = io::Result<ExitStatus>>,
    grace: Duration,
) -> Result<(), NotStarted> {
    match tokio::time::timeout(grace, ended).await {
        // It runs, and is left alone.
        Err(_) => Ok(()),
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(NotStarted::Ended(status.code())),
        Ok(Err(error)) => Err(NotStarted::Refused(error)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use tokio::process::Command;

    use super::*;

    /// Says what the child that a test starts has to do.
    const PART: &str = "ASYA_DRIVE_CHILD_TEST_PART";

    /// This test program, which then does `part`: end with that status, or stay for a while.
    fn this_program(part: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "child::tests::an_early_end_is_told"])
            .env(PART, part)
            .kill_on_drop(true);
        command
    }

    #[tokio::test]
    async fn an_early_end_is_told() {
        if let Ok(part) = std::env::var(PART) {
            if let Ok(status) = part.parse() {
                std::process::exit(status);
            }
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let long = Duration::from_secs(20);
        let start = |part: &str| {
            let mut child = this_program(part).spawn().unwrap();
            async move { child.wait().await }
        };
        watch(start("0"), long).await.unwrap();
        let failed = watch(start("3"), long).await;
        assert!(
            matches!(failed, Err(NotStarted::Ended(Some(3)))),
            "{failed:?}"
        );
        watch(start("stay"), Duration::from_millis(100))
            .await
            .unwrap();
    }
}
