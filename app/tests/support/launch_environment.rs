//! The test of `launch_environment.rs`, which only Linux has.

use std::{
    env,
    process::{Command, ExitStatus},
};

use asya_drive::launch::{self, ACTIVATION_TOKEN_VARIABLE, STARTUP_ID_VARIABLE};

/// Set for the child that takes the ids.
const CHILD: &str = "ASYA_DRIVE_LAUNCH_TEST_CHILD";

#[allow(
    unsafe_code,
    reason = "`take` needs a process with one thread, as this one"
)]
pub(super) fn run() {
    if env::var_os(CHILD).is_none() {
        let status = env::current_exe().and_then(|program| {
            Command::new(program)
                .env(CHILD, "1")
                .env(ACTIVATION_TOKEN_VARIABLE, "token")
                .env(STARTUP_ID_VARIABLE, "id_TIME7")
                .status()
        });
        assert!(status.as_ref().is_ok_and(ExitStatus::success), "{status:?}");
        return;
    }
    assert_eq!(launch::thread_count(), Some(1));
    // SAFETY: this process has one thread, checked on the line above, and starts none.
    let ids = unsafe { launch::take() };
    assert_eq!(ids.activation_token.as_deref(), Some("token"));
    assert_eq!(ids.startup_id.as_deref(), Some("id_TIME7"));
    assert_eq!(env::var_os(ACTIVATION_TOKEN_VARIABLE), None);
    assert_eq!(env::var_os(STARTUP_ID_VARIABLE), None);
}
