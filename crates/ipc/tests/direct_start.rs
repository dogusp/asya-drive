//! Windows and macOS: a client starts the daemon, which goes on by itself.
//!
//! The daemon has to be a program of its own, so this test copies itself under the daemon's name and is the daemon
//! when it runs under that. It has no test harness for that reason. For the same reason it is also the client that a
//! script calls: it is that when `CLIENT` says so.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    reason = "a test and its helpers: a panic is how it fails"
)]

#[cfg(target_os = "linux")]
fn main() {}

#[cfg(not(target_os = "linux"))]
fn main() {
    let this = std::env::current_exe().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    if this.file_name().unwrap() == asya_drive_ipc::DAEMON_PROGRAM {
        runtime.block_on(direct::daemon(this.parent().unwrap()));
    } else if let Some(folder) = std::env::var_os(direct::CLIENT) {
        runtime.block_on(direct::client(folder.as_ref()));
    } else {
        runtime.block_on(direct::a_client_starts_the_daemon(&this));
        runtime.block_on(direct::a_program_that_ends_at_once_is_no_daemon());
        runtime.block_on(direct::who_reads_the_clients_output_does_not_wait_for_the_daemon(&this));
        println!("3 passed");
    }
}

#[cfg(not(target_os = "linux"))]
mod direct {
    use std::{path::Path, process::Command, sync::Arc, time::Duration};

    use asya_drive_ipc::{
        Activation, DAEMON_PROGRAM, DaemonClient, DaemonInterface, Error, OwnerCheck, Place, Route,
        Started, connect_on, serve, start_daemon, testing::FakeBackend,
    };

    const TIMEOUT: Duration = Duration::from_secs(20);

    /// Names the folder of the daemon that this program is to start, as a client that ends right after.
    pub(crate) const CLIENT: &str = "ASYA_DRIVE_TEST_STARTS_THE_DAEMON_IN";

    /// Serves until it is asked to quit; not forever, should the test have died.
    pub(crate) async fn daemon(folder: &Path) {
        // Its own folder, or its client's, could not be renamed while it runs.
        #[cfg(windows)]
        assert_eq!(
            std::env::current_dir().unwrap(),
            asya_drive_portable::windows::system_folder().unwrap()
        );
        let core = Arc::new(FakeBackend::default());
        // Its client is the test, not this program.
        let interface = DaemonInterface::with_fake("started", Arc::clone(&core));
        let registration = serve(&Place::for_tests(folder), interface).await.unwrap();
        let asked = async {
            while !core
                .state()
                .calls
                .iter()
                .any(|call| call == "ListAccounts()")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let _ = tokio::time::timeout(TIMEOUT, asked).await;
        registration.release().await.unwrap();
    }

    pub(crate) async fn a_client_starts_the_daemon(this: &Path) {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join(DAEMON_PROGRAM);
        std::fs::copy(this, &program).unwrap();
        let route = Route::to(Place::for_tests(folder.path()), program.clone());
        let check = OwnerCheck::trusting(program);

        let started = tokio::time::timeout(TIMEOUT, start_daemon(&route)).await;
        assert_eq!(started.unwrap().unwrap(), Started::Started);
        let client = connect_on(&route, &check, Activation::Allow).await.unwrap();
        assert_eq!(client.version().await.unwrap(), "started");
        assert_eq!(start_daemon(&route).await.unwrap(), Started::AlreadyRunning);

        ask_to_end(client, folder.path()).await;
    }

    /// The daemon ends once it is asked for the accounts.
    async fn ask_to_end(client: DaemonClient, folder: &Path) {
        client.list_accounts().await.unwrap();
        tokio::time::timeout(TIMEOUT, client.connection().closed())
            .await
            .unwrap();
        // Windows keeps the program of a process that is not quite gone.
        drop(client);
        for _ in 0..100 {
            if std::fs::remove_file(folder.join(DAEMON_PROGRAM)).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the daemon did not end");
    }

    /// The part of a command line that somebody else reads.
    pub(crate) async fn client(folder: &Path) {
        let route = Route::to(Place::for_tests(folder), folder.join(DAEMON_PROGRAM));
        let started = tokio::time::timeout(TIMEOUT, start_daemon(&route)).await;
        assert_eq!(started.unwrap().unwrap(), Started::Started);
        println!("started");
    }

    /// The end of a program's output is only there when nobody has it open any more. A daemon that got it from its
    /// client keeps whoever reads it waiting for as long as it runs.
    pub(crate) async fn who_reads_the_clients_output_does_not_wait_for_the_daemon(this: &Path) {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join(DAEMON_PROGRAM);
        std::fs::copy(this, &program).unwrap();
        let mut script = if cfg!(windows) {
            Command::new(this)
        } else {
            // Here the client has the pipe a second time, as some test programs hand it on, under a number that is none
            // of the standard ones.
            let mut shell = Command::new("/bin/sh");
            shell.args(["-c", "exec 3>&1; \"$0\""]).arg(this);
            shell
        };
        script.env(CLIENT, folder.path());
        // Should the daemon hold it open, this comes back only when the daemon has given up waiting to be asked.
        let output = tokio::task::spawn_blocking(move || script.output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            "started"
        );

        let route = Route::to(Place::for_tests(folder.path()), program.clone());
        let check = OwnerCheck::trusting(program);
        let client = connect_on(&route, &check, Activation::Never)
            .await
            .expect("the daemon still runs when its client's output has ended");
        ask_to_end(client, folder.path()).await;
    }

    pub(crate) async fn a_program_that_ends_at_once_is_no_daemon() {
        let folder = tempfile::tempdir().unwrap();
        // It knows nothing of the arguments it does not get, and ends.
        let program = if cfg!(windows) {
            Path::new(r"C:\windows\system32\whoami.exe")
        } else {
            Path::new("/usr/bin/true")
        };
        let route = Route::to(Place::for_tests(folder.path()), program.to_owned());
        let failed = tokio::time::timeout(TIMEOUT, start_daemon(&route))
            .await
            .unwrap();
        assert!(
            matches!(failed, Err(Error::ActivationFailed(_))),
            "{failed:?}"
        );
    }
}
