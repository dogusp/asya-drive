//! The daemon's life on the desktop (DESIGN §9, §11): the settings, starting at login, the tray, the
//! notifications, and what the network and the computer's sleep mean for syncing.
//!
//! - `settings`: what is kept over restarts.
//! - `login`: starting at login.
//! - `network`: the network there is, and large files on a metered one.
//! - `sleep`: the computer going to sleep and waking up.
//! - `tray`: the tray icon.
//! - `notices`: when a notification is shown; `words`: what it says.
//!
//! Each is a task of its own that runs only where the desktop has what it needs ([`Desktop`]), so a slow
//! notification never holds up a computer that goes to sleep. A machine without a desktop, without
//! systemd or without a system bus simply has none of them, and syncs all the same. The tasks look at the
//! accounts whenever an event is sent ([`Life::changed`]); none of them decides about files.

mod login;
pub(crate) mod network;
mod notices;
mod settings;
mod sleep;
mod tray;
mod words;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use asya_drive_desktop::{
    ActivationToken, Surroundings, autostart::Autostart, network::NetworkMonitor,
    notifications::Notifications, sleep::SleepMonitor, tray::TrayBus, window::Window,
};
use asya_drive_ipc::{
    DaemonError, Event,
    types::{Appearance, DiagnosticsFile, RequestedPage, Settings, StartAtLogin},
};
use asya_drive_log::chain;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use zbus::{Connection, names::OwnedUniqueName};

use crate::{
    Running,
    diagnostics::{Preview, Previews},
    file::{AccountFile, FileError},
    shared::{Live, Shared},
    unknown_account,
};
use settings::Kept;

/// What the core may use of the desktop. Everything is absent by default.
#[derive(Debug, Clone, Default)]
pub struct Desktop {
    /// What is reached over the session bus: starting at login, the notifications, the tray and the
    /// window.
    pub session: Option<SessionBus>,
    /// The system bus, for the network and for sleep.
    pub system: Option<Connection>,
}

/// The user's session.
#[derive(Debug, Clone)]
pub struct SessionBus {
    /// Its bus.
    pub connection: Connection,
    /// Where the tray icon connects to, with a connection of its own.
    pub tray: TrayBus,
    /// Whether the daemon runs in the Flatpak.
    pub surroundings: Surroundings,
    /// The window's program.
    pub window: PathBuf,
}

/// The settings and what is known of the desktop.
pub(crate) struct Life {
    file: AccountFile,
    /// Whose turn it is to write the settings; as for the account file.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Changes by the user, one at a time, so a write that fails takes back only its own.
    choices: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
    /// Counts the reasons to look again.
    changes: watch::Sender<u64>,
}

/// What is behind the lock, which is never held across an `await`.
#[derive(Default)]
struct Inner {
    kept: Kept,
    /// The format of the settings file, when it is a newer one: it is not overwritten.
    newer: Option<u32>,
    login: login::Login,
    /// The desktop has a tray; `None` while it is not known, or the icon is not wanted.
    tray: Option<bool>,
    /// The network is metered; `None` where nobody can say.
    metered: Option<bool>,
    /// There is a network; `None` where nobody can say.
    online: Option<bool>,
    /// The page the window is to open.
    requested: RequestedPage,
    /// Counts the requests for a page: a window that does not come up takes back only its own.
    page_number: u64,
    /// The problem reports that can be saved.
    previews: Previews,
}

impl Life {
    pub(crate) fn new(file: AccountFile) -> Self {
        Self {
            file,
            turn: Arc::default(),
            choices: tokio::sync::Mutex::default(),
            inner: Mutex::default(),
            changes: watch::Sender::new(0),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Has the tray, the notifications and the network's side of syncing look again.
    pub(crate) fn changed(&self) {
        self.changes
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }

    /// Reads the settings, once, at the start.
    pub(crate) async fn load(&self) {
        let file = self.file.clone();
        let loaded = tokio::task::spawn_blocking(move || settings::load(&file)).await;
        let newer = match loaded {
            Ok(Ok(kept)) => {
                self.with(|inner| inner.kept = kept.unwrap_or_default());
                return;
            }
            Ok(Err(error)) => {
                warn!(error = %chain(&error), "cannot read the settings; the usual ones hold");
                match error {
                    FileError::Newer { found, .. } => Some(found),
                    _ => None,
                }
            }
            Err(error) => {
                warn!(%error, "cannot read the settings; the usual ones hold");
                None
            }
        };
        self.with(|inner| {
            inner.newer = newer;
            // There were settings, and what the user made of starting at login may have been in them:
            // it stays as it is, and is not known until the desktop says something. Only without a file
            // was it never offered.
            inner.kept.login.offered = true;
            inner.kept.login.lost = true;
        });
    }

    /// Writes the settings as they are once this write gets its turn.
    async fn save(&self) -> Result<(), FileError> {
        let turn = Arc::clone(&self.turn).lock_owned().await;
        let path = self.file.path().with_file_name(settings::FILE);
        let (kept, newer) = self.with(|inner| (inner.kept.clone(), inner.newer));
        if let Some(found) = newer {
            return Err(FileError::Newer { path, found });
        }
        let file = self.file.clone();
        // The turn goes with the write, as for the account file.
        let write = move || {
            let _turn = turn;
            settings::save(&file, &kept)
        };
        tokio::task::spawn_blocking(write)
            .await
            .map_err(|error| FileError::Io {
                what: "write",
                path,
                source: std::io::Error::other(error.to_string()),
            })?
    }

    /// [`Life::save`], for what is true in memory whatever the file says.
    async fn save_or_log(&self) {
        if let Err(error) = self.save().await {
            warn!(error = %chain(&error), "cannot write the settings");
        }
    }

    /// The user answered the safety stop of `account`. Should a restart lose the answer, the question is told
    /// again.
    pub(crate) async fn stop_is_answered(&self, account: &str) {
        let was_told = self.with(|inner| {
            let told = inner.kept.told.get_mut(account);
            told.is_some_and(|told| told.stop.take().is_some())
        });
        self.changed();
        if was_told {
            self.save_or_log().await;
        }
    }

    /// Whether there is a network; `None` where nobody can say.
    pub(crate) fn online(&self) -> Option<bool> {
        self.with(|inner| inner.online)
    }

    pub(crate) fn keep_preview(&self, preview: Preview) {
        self.with(|inner| inner.previews.add(preview));
    }

    /// The files of the report `id` that `caller` prepared.
    pub(crate) fn preview(
        &self,
        caller: &OwnedUniqueName,
        id: &str,
    ) -> Option<Arc<Vec<DiagnosticsFile>>> {
        self.with(|inner| inner.previews.get(caller, id))
    }

    /// Forgets the reports of a connection that is gone.
    pub(crate) fn forget_previews(&self, caller: &OwnedUniqueName) {
        self.with(|inner| inner.previews.forget(caller));
    }

    fn settings(&self) -> Settings {
        self.with(|inner| Settings {
            start_at_login: inner.login.shown(&inner.kept.login),
            show_tray: inner.kept.show_tray,
            tray_available: inner.tray,
            appearance: inner.kept.appearance,
            pause_on_metered: inner.kept.pause_on_metered,
            metered: inner.metered,
        })
    }
}

/// Starts what this desktop has.
pub(crate) fn start(shared: &Arc<Shared>) {
    let Desktop { session, system } = shared.env.machine.desktop.clone();
    let surroundings = session
        .as_ref()
        .map_or(Surroundings::Native, |session| session.surroundings);
    let network = match (&session, surroundings) {
        (Some(session), Surroundings::Flatpak) => Some(session.connection.clone()),
        _ => system.clone(),
    };
    if let Some(bus) = network {
        let monitor = NetworkMonitor::start(bus, surroundings);
        shared.spawn(network::run(Arc::clone(shared), monitor));
    }
    if let Some(system) = system {
        let (monitor, events) = SleepMonitor::start(system);
        shared.spawn(sleep::run(Arc::clone(shared), monitor, events));
    }
    if let Some(session) = session {
        let bus = session.connection;
        let window = Arc::new(Window::new(bus.clone(), session.window, surroundings));
        let autostart = Autostart::new(bus.clone(), surroundings);
        shared
            .life
            .with(|inner| inner.login.use_desktop(autostart.clone()));
        shared.spawn(login::run(Arc::clone(shared), autostart));
        let tray = tray::run(Arc::clone(shared), session.tray, Arc::clone(&window));
        shared.spawn(tray);
        let (notifications, answers) = Notifications::start(bus, surroundings);
        let notices = notices::run(Arc::clone(shared), notifications, answers, window);
        shared.spawn(notices);
    }
}

/// Brings the window to the front, or starts it, on the page `page`.
fn open_window(
    shared: &Arc<Shared>,
    window: &Arc<Window>,
    page: RequestedPage,
    token: Option<ActivationToken>,
) {
    let is_a_page = page != RequestedPage::default();
    let number = shared.life.with(|inner| {
        inner.requested = page;
        inner.page_number += 1;
        inner.page_number
    });
    // An open window takes the page at once; one that starts asks for it.
    if is_a_page {
        shared.emit(Event::PageRequested);
    }
    let (window, asking) = (Arc::clone(window), Arc::clone(shared));
    shared.spawn(async move {
        let raised = tokio::select! {
            raised = window.raise(token.as_ref()) => raised,
            () = asking.stop.cancelled() => return,
        };
        if let Err(error) = raised {
            warn!(error = %chain(&error), "cannot open the window");
            // A window the user opens much later does not go where this click led.
            asking.life.with(|inner| {
                if inner.page_number == number {
                    inner.requested = RequestedPage::default();
                }
            });
        }
    });
}

impl Live {
    /// Whether its folder can be synced at all: what the tray and the notifications speak of.
    fn has_folder(&self) -> bool {
        self.visible() && self.record.folder.is_some()
    }
}

impl Running {
    pub(crate) async fn settings(&self) -> Settings {
        login::refresh(&self.shared).await;
        self.shared.life.settings()
    }

    pub(crate) async fn set_start_at_login(&self, on: bool) -> StartAtLogin {
        info!(on, "starting at login was turned on or off");
        login::ask(&self.shared, on).await
    }

    pub(crate) async fn set_show_tray(&self, shown: bool) -> Result<(), DaemonError> {
        self.keep(|kept| &mut kept.show_tray, shown).await
    }

    pub(crate) async fn set_appearance(&self, appearance: Appearance) -> Result<(), DaemonError> {
        self.keep(|kept| &mut kept.appearance, appearance).await
    }

    pub(crate) async fn set_pause_on_metered(&self, on: bool) -> Result<(), DaemonError> {
        self.keep(|kept| &mut kept.pause_on_metered, on).await?;
        network::apply(&self.shared);
        Ok(())
    }

    /// Changes one setting; it stays as it was when it cannot be written.
    async fn keep<T: PartialEq + Send>(
        &self,
        setting: fn(&mut Kept) -> &mut T,
        value: T,
    ) -> Result<(), DaemonError> {
        let life = &self.shared.life;
        let _turn = life.choices.lock().await;
        let before = life.with(|inner| {
            let now = setting(&mut inner.kept);
            (*now != value).then(|| std::mem::replace(now, value))
        });
        let Some(before) = before else {
            return Ok(());
        };
        if let Err(error) = life.save().await {
            life.with(|inner| *setting(&mut inner.kept) = before);
            return Err(DaemonError::Failed(format!(
                "cannot write the settings: {}",
                chain(&error)
            )));
        }
        self.shared.emit(Event::SettingsChanged);
        Ok(())
    }

    /// The page that was asked for, once.
    pub(crate) fn take_requested_page(&self) -> RequestedPage {
        self.shared
            .life
            .with(|inner| std::mem::take(&mut inner.requested))
    }

    /// Lets the account's large files go on the metered network.
    pub(crate) fn sync_anyway(&self, account: &str) -> Result<(), DaemonError> {
        let known = self.shared.update(account, |live| {
            let known = live.visible();
            live.anyway |= known && live.record.folder.is_some();
            known
        });
        if known != Some(true) {
            return Err(unknown_account());
        }
        debug!(account = %account, "large files go on a metered network until they are done");
        network::apply(&self.shared);
        self.shared.life.changed();
        Ok(())
    }

    /// Asks the daemon to stop: it does once this event is sent.
    pub(crate) fn quit(&self) {
        info!("asked to quit");
        self.shared.emit(Event::Quitting);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_test_bus::TestBus;

    use super::*;
    use crate::databases::tests::shared_at;

    async fn running(bus: &TestBus, dir: &std::path::Path) -> Running {
        let shared = shared_at(
            bus,
            dir,
            crate::Machine::new(dir),
            &crate::Timing::default(),
        )
        .await;
        shared.life.load().await;
        Running { shared }
    }

    #[tokio::test]
    async fn settings_are_kept_over_a_restart() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let first = running(&bus, dir.path()).await;
        let settings = first.settings().await;
        assert!(settings.show_tray && settings.pause_on_metered);
        assert_eq!((settings.tray_available, settings.metered), (None, None));
        first.set_show_tray(false).await.unwrap();
        first.set_appearance(Appearance::Light).await.unwrap();
        first.set_pause_on_metered(false).await.unwrap();

        let settings = running(&bus, dir.path()).await.settings().await;
        assert!(!settings.show_tray && !settings.pause_on_metered);
        assert_eq!(settings.appearance, Appearance::Light);
    }

    #[tokio::test]
    async fn an_answered_safety_stop_is_to_be_told_again_after_a_restart() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let life = &running(&bus, dir.path()).await.shared.life;
        life.with(|inner| {
            for account in ["a", "b"] {
                let told = inner.kept.told.entry(account.to_owned()).or_default();
                (told.files, told.stop) = (3, Some(7));
            }
        });
        life.save_or_log().await;
        life.stop_is_answered("a").await;
        life.stop_is_answered("nobody").await;
        let next = running(&bus, dir.path()).await;
        let kept = |account: &str| {
            let told = next
                .shared
                .life
                .with(|inner| inner.kept.told[account].clone());
            (told.files, told.stop)
        };
        assert_eq!((kept("a"), kept("b")), ((3, None), (3, Some(7))));
    }

    /// The settings of a newer Asya Drive are neither read as something else nor overwritten.
    #[tokio::test]
    async fn a_newer_file_stays_as_it_is() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared_at(
            &bus,
            dir.path(),
            crate::Machine::new(dir.path()),
            &crate::Timing::default(),
        )
        .await;
        let path = shared.life.file.path().with_file_name(settings::FILE);
        let newer = r#"{"version": 9}"#;
        shared.life.file.save_beside(settings::FILE, newer).unwrap();
        shared.life.load().await;
        let running = Running { shared };
        let refused = running.set_show_tray(false).await;
        assert!(matches!(refused, Err(DaemonError::Failed(_))));
        assert!(running.settings().await.show_tray);
        assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
    }

    /// Only without a file was starting at login never offered. In one that cannot be read the user may
    /// have turned it off.
    #[tokio::test]
    async fn a_file_that_cannot_be_read_offers_nothing_again() {
        let bus = TestBus::builder().start_or_fail();
        for (text, offered) in [
            (None, false),
            (Some(r#"{"version": 1}"#), false),
            (Some(r#"{"version": 1, "login": {"on": fal"#), true),
            (Some(""), true),
            (Some(r#"{"version": 9}"#), true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            if let Some(text) = text {
                std::fs::write(dir.path().join(settings::FILE), text).unwrap();
            }
            let running = running(&bus, dir.path()).await;
            let life = &running.shared.life;
            assert_eq!(
                life.with(|inner| (inner.kept.login.offered, inner.kept.login.lost)),
                (offered, offered),
                "{text:?}"
            );
        }
    }

    /// A page is for the window the click was to open, not for one the user opens hours later.
    #[tokio::test]
    async fn a_page_is_dropped_when_no_window_comes_up() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let shared = running(&bus, dir.path()).await.shared;
        let nowhere = dir.path().join("no-window");
        let window = Arc::new(Window::new(
            bus.connect().await.unwrap(),
            nowhere,
            Surroundings::Native,
        ));
        let page = RequestedPage {
            sign_in: Some(true),
            ..RequestedPage::default()
        };
        open_window(&shared, &window, page.clone(), None);
        let requested = || shared.life.with(|inner| inner.requested.clone());
        assert_eq!(requested(), page);
        let dropped = async {
            while requested() != RequestedPage::default() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), dropped)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn without_a_desktop_nothing_starts_at_login() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let running = running(&bus, dir.path()).await;
        let answer = running.set_start_at_login(true).await;
        assert_eq!(answer.on, Some(false));
        assert_eq!(
            answer.answer,
            Some(asya_drive_ipc::types::LoginAnswer::NoSystemd)
        );
    }

    #[tokio::test]
    async fn a_page_is_given_once() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let running = running(&bus, dir.path()).await;
        assert_eq!(running.take_requested_page(), RequestedPage::default());
        let page = RequestedPage {
            sign_in: Some(true),
            ..RequestedPage::default()
        };
        running
            .shared
            .life
            .with(|inner| inner.requested = page.clone());
        assert_eq!(running.take_requested_page(), page);
        assert_eq!(running.take_requested_page(), RequestedPage::default());
    }
}
