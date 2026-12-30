//! A stand-in for the daemon with made-up accounts, for the desktop tests
//! (`tools/desktop-tests`): it owns the daemon's name on the session bus and serves the real
//! interface, for a window started from the program given as its first argument. Windows and macOS have no
//! bus: there it answers at the place that `ASYA_DRIVE_DEV_PLACE` names, which the window is started with too.
//!
//! It reads commands from its standard input, one a line (`FakeAccounts::command` in
//! `tests/support/fake_accounts.rs`), and answers each with a line `ok` or `error: …`; `calls`
//! prints the calls the window made, `view` what it last said it shows. It ends with its input.
//!
//! An example, so no package holds it: it is built with
//! `cargo build -p asya-drive --example fake_daemon`.

#![allow(
    clippy::print_stdout,
    reason = "a test program: its output is its answer"
)]

#[path = "../tests/support/fake_accounts.rs"]
#[allow(
    dead_code,
    unreachable_pub,
    reason = "shared with the window's integration tests, which use more of it"
)]
mod fake_accounts;

use std::{error::Error, io::BufRead as _, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let window = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: fake_daemon WINDOW_PROGRAM")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let served = runtime.block_on(async {
        #[cfg(target_os = "linux")]
        let at = zbus::Connection::session().await?;
        #[cfg(not(target_os = "linux"))]
        let at = &asya_drive_ipc::Place::for_tests(
            std::env::var_os("ASYA_DRIVE_DEV_PLACE")
                .ok_or("ASYA_DRIVE_DEV_PLACE is not set")?
                .as_ref(),
        );
        Ok::<_, Box<dyn Error>>(
            fake_accounts::serve(at, env!("CARGO_PKG_VERSION"), [window]).await?,
        )
    })?;
    println!("ready");
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        match line.trim() {
            "calls" => println!("{}", served.backend.calls().join(" ")),
            "view" => println!("{}", served.backend.view().unwrap_or_default()),
            line => match served.backend.command(line) {
                Ok(()) => println!("ok"),
                Err(error) => println!("error: {error}"),
            },
        }
    }
    Ok(())
}
