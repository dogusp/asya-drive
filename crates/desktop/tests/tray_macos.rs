//! The menu bar on a Mac: it wants the program's first thread, which the usual test programs keep for themselves, so
//! this is a program of its own (`harness = false`).

#![allow(
    clippy::unwrap_used,
    reason = "integration tests: a panic is how a test fails"
)]

fn main() {
    #[cfg(target_os = "macos")]
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{panic, time::Duration};

    use asya_drive_desktop::{
        Availability,
        main_thread::on_a_thread_beside,
        tray::{Tray, TrayFolder, TrayIcon, TrayState, check_menu_and_icons},
        window::Window,
    };
    use dispatch2::DispatchQueue;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationDelegate as _};

    fn state(icon: TrayIcon) -> TrayState {
        TrayState {
            icon,
            summary: "Up to date".into(),
            paused: false,
            folders: vec![TrayFolder {
                account: "a".to_owned(),
                name: "R&D_1".to_owned(),
            }],
        }
    }

    pub(super) fn run() {
        check_menu_and_icons(&state(TrayIcon::Idle));

        // The item comes, changes and goes, and what the work returns comes back.
        let returned = on_a_thread_beside(
            || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    the_item().await;
                    the_app_is_opened().await;
                });
                7
            },
            || panic!("nobody asked for the end"),
        );
        assert_eq!(returned, 7);

        // A panic is the caller's, and the first thread is not left waiting.
        let panicked = panic::catch_unwind(|| {
            on_a_thread_beside(|| panic!("this is part of the test"), || {});
        });
        assert!(panicked.is_err());
    }

    /// The user opens the app while the daemon runs: macOS starts nothing, and tells the daemon.
    async fn the_app_is_opened() {
        let window = Window::new("/nowhere/asya-drive".into());
        let nothing = tokio::time::timeout(Duration::from_millis(50), window.asked_for());
        assert!(nothing.await.is_err());
        DispatchQueue::main().exec_async(|| {
            let application = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            let delegate = application.delegate().unwrap();
            assert!(!delegate.applicationShouldHandleReopen_hasVisibleWindows(&application, false));
        });
        let asked = tokio::time::timeout(Duration::from_secs(60), window.asked_for());
        asked.await.unwrap();
    }

    async fn the_item() {
        let limit = Duration::from_secs(60);
        let (tray, mut commands) = Tray::start(state(TrayIcon::Idle));
        let mut availability = tray.availability();
        let known = availability.wait_for(|now| *now != Availability::Starting);
        let known = tokio::time::timeout(limit, known)
            .await
            .unwrap()
            .unwrap()
            .clone();
        assert_eq!(known, Availability::Available);
        for icon in [TrayIcon::Syncing, TrayIcon::Paused, TrayIcon::Attention] {
            tray.update(state(icon));
        }
        drop(tray);
        // What the first thread had of it is gone, and the sender with it.
        let end = tokio::time::timeout(limit, commands.recv()).await;
        assert!(end.unwrap().is_none());
    }
}
