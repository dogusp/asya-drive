//! Opening the sign-in page on Linux.
//!
//! 1. **The OpenURI portal** (`org.freedesktop.portal.OpenURI.OpenURI` on
//!    `org.freedesktop.portal.Desktop`): the freedesktop way for any app, sandboxed or not. The
//!    portal starts the user's default browser outside our process, so the browser neither
//!    inherits the daemon unit's sandbox nor dies with the daemon.
//!    It is not asked by a program outside the Flatpak that keeps its memory private, as the daemon does: it would
//!    refuse (`portal_refuses_us`), so there `xdg-open` is the way.
//! 2. **`xdg-open`, when the portal cannot do it**: no portal on the bus (some window-manager
//!    sessions), a portal without OpenURI, or a portal that answered with an error. Never after
//!    the user closed the portal's own chooser (that is their answer), never when the portal
//!    accepted the request but did not answer in time (a chooser may still be open: a second
//!    browser would be one too many), and never in the Flatpak, where `xdg-open` is a front for
//!    the same portal. A portal call that does not return within the call timeout counts as no
//!    portal (the request never reached a chooser), so the fallback runs; a call the bus ends
//!    with `NoReply` (the portal quit while it held the request) counts as not answered in time.
//!    `xdg-open` runs in a transient systemd user service of its own
//!    (`app-io.github.dogusp.AsyaDrive-xdg\x2dopen@<random>.service`, `Type=exec`,
//!    `ExitType=cgroup`, `CollectMode=inactive-or-failed`), so a browser it starts lives in its
//!    own unit, outside the daemon's sandbox and lifetime, and nothing of it is left once it
//!    ends. Its command line goes to systemd as `ExecStartEx` with the `no-env-expand` flag, so
//!    systemd passes every argument as it is; the daemon's `DISPLAY` and `WAYLAND_DISPLAY` go
//!    with it as `Environment=`, for desktops that do not import them into the user manager.
//!    Only where no systemd user manager is on the bus (a distribution without systemd, where
//!    the daemon has no unit sandbox either) is it a child process, in a process group of its
//!    own.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    pin::pin,
    process::Stdio,
    time::Duration,
};

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use super::{portal_refuses_us, said};
use crate::{
    NotOpened, SignInAddress,
    bus::error_name,
    portal::{Options, Portal, PortalFailure, PortalOutcome, random_hex},
};

const OPEN_URI_INTERFACE: &str = "org.freedesktop.portal.OpenURI";
const SYSTEMD_NAME: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER_INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const UNIT_INTERFACE: &str = "org.freedesktop.systemd1.Unit";
const SERVICE_INTERFACE: &str = "org.freedesktop.systemd1.Service";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const BUS_NAME: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// How long the portal may take to answer a request it accepted, by default.
pub const PORTAL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long one call to the portal or to systemd may take, by default: a little under the
/// reference bus's own 25 seconds, so ours ends first and is told from the bus's `NoReply`.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// The variables of the daemon's environment the `xdg-open` unit gets: what a browser needs to
/// find the display, which some sessions do not import into the systemd user manager. The
/// manager itself sets `XDG_RUNTIME_DIR` for every unit.
pub const DISPLAY_VARIABLES: &[&str] = &["DISPLAY", "WAYLAND_DISPLAY"];

/// How long `xdg-open` is watched for an early failure, by default. One that still runs after
/// this is starting a browser (some wait for it to quit), so it counts as opened.
pub const LAUNCH_GRACE: Duration = Duration::from_secs(5);

/// How often the transient unit's state is read while it is watched.
const UNIT_POLL: Duration = Duration::from_millis(100);

/// `waitid`'s code for a process that exited (`CLD_EXITED`), as systemd reports it.
const CLD_EXITED: i32 = 1;

/// systemd's exit status for a program it could not execute (`EXIT_EXEC`).
const EXIT_EXEC: i32 = 203;

/// What opened the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// The OpenURI portal.
    Portal,
    /// `xdg-open`, in a transient systemd user service of its own.
    XdgOpenUnit,
    /// `xdg-open`, as a child process (no systemd user manager on the bus).
    XdgOpenProcess,
}

/// Why neither the portal nor the fallback could open a browser.
#[derive(Debug, thiserror::Error)]
#[error("the portal: {portal}; xdg-open: {}", said(.fallback.as_ref()))]
pub struct NoBrowser {
    /// Why the portal could not.
    pub portal: PortalFailure,
    /// Why `xdg-open` could not. `None` where there is no fallback (the Flatpak).
    pub fallback: Option<FallbackFailure>,
}

/// Why a program (`xdg-open`, or our own window: [`crate::window`]) did not start or failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FallbackFailure {
    /// It is not installed (`xdg-open`: the `xdg-utils` package).
    #[error("the program is not installed")]
    NotInstalled,
    /// It exited with this status (`xdg-open`'s 3: no tool to open it with, 4: the tool failed).
    #[error("the program exited with status {0}")]
    Exited(i32),
    /// It was killed by this signal.
    #[error("the program was killed by signal {0}")]
    Killed(i32),
    /// systemd refused to start it, or its unit could not be followed.
    #[error("systemd could not start the program")]
    Systemd(#[source] Box<zbus::Error>),
    /// systemd did not answer a call within the call timeout.
    #[error("systemd did not answer in time")]
    SystemdTimedOut,
    /// It could not be started as a child process.
    #[error("the program could not be started")]
    Spawn(#[source] std::io::Error),
    /// The random unit name could not be made.
    #[error("the system's random number generator failed")]
    Random,
}

/// The program the address is handed to when the portal cannot open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    /// The program: an absolute path, or a name looked up in `PATH`.
    pub program: PathBuf,
    /// Arguments given before the address.
    pub arguments: Vec<OsString>,
}

impl Launcher {
    /// `xdg-open <address>`.
    #[must_use]
    pub fn xdg_open() -> Self {
        Self {
            program: PathBuf::from("xdg-open"),
            arguments: Vec::new(),
        }
    }
}

/// Opens sign-in addresses in the user's browser; see the module documentation for the order.
#[derive(Debug, Clone)]
pub struct Browser {
    connection: Connection,
    fallback: Option<Launcher>,
    portal_timeout: Duration,
    call_timeout: Duration,
    launch_grace: Duration,
    pub(crate) environment: Vec<String>,
}

impl Browser {
    /// A browser opener on `connection`, the daemon's session bus. In the Flatpak (when
    /// `/.flatpak-info` exists) only the portal is used; elsewhere `xdg-open` is the fallback.
    /// The [`DISPLAY_VARIABLES`] of the daemon's environment are read now, for the `xdg-open`
    /// unit.
    #[must_use]
    pub fn new(connection: Connection) -> Self {
        let sandboxed = Path::new("/.flatpak-info").exists();
        let environment = DISPLAY_VARIABLES
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
            .collect::<Vec<_>>();
        Self {
            connection,
            fallback: (!sandboxed).then(Launcher::xdg_open),
            portal_timeout: PORTAL_TIMEOUT,
            call_timeout: CALL_TIMEOUT,
            launch_grace: LAUNCH_GRACE,
            environment: Vec::new(),
        }
        .with_unit_environment(environment)
    }

    /// Gives the `xdg-open` unit these variables instead of the daemon's
    /// [`DISPLAY_VARIABLES`]. Variables with an empty value, a name that is not a shell
    /// identifier, or a control character are left out.
    #[must_use]
    pub fn with_unit_environment(mut self, variables: Vec<(String, String)>) -> Self {
        self.environment = variables
            .into_iter()
            .filter(|(name, value)| {
                let mut chars = name.chars();
                let identifier = chars
                    .next()
                    .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                    && chars.all(|next| next.is_ascii_alphanumeric() || next == '_');
                identifier && !value.is_empty() && !value.chars().any(char::is_control)
            })
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        self
    }

    /// How long one call to the portal or to systemd may take ([`CALL_TIMEOUT`] by default).
    #[must_use]
    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Uses `fallback` when the portal cannot open the address, or nothing when `None`.
    #[must_use]
    pub fn with_fallback(mut self, fallback: Option<Launcher>) -> Self {
        self.fallback = fallback;
        self
    }

    /// How long the portal may take to answer a request it accepted ([`PORTAL_TIMEOUT`] by
    /// default).
    #[must_use]
    pub fn with_portal_timeout(mut self, timeout: Duration) -> Self {
        self.portal_timeout = timeout;
        self
    }

    /// How long the fallback is watched for an early failure ([`LAUNCH_GRACE`] by default).
    #[must_use]
    pub fn with_launch_grace(mut self, grace: Duration) -> Self {
        self.launch_grace = grace;
        self
    }

    /// Opens `address` in the user's browser.
    ///
    /// # Errors
    ///
    /// [`NotOpened`] when no browser was opened, with the reasons.
    pub async fn open(&self, address: &SignInAddress) -> Result<Opened, NotOpened> {
        let portal = match self.open_with_portal(address).await {
            Ok(()) => return Ok(Opened::Portal),
            Err(PortalOutcome::Cancelled) => return Err(NotOpened::Cancelled),
            Err(PortalOutcome::TimedOut) => return Err(NotOpened::TimedOut),
            Err(PortalOutcome::Failed(failure)) => failure,
        };
        if !matches!(portal, PortalFailure::NotForUs) {
            tracing::info!(reason = %portal, "the OpenURI portal could not open the sign-in page");
        }
        let Some(launcher) = &self.fallback else {
            return Err(NotOpened::Failed(NoBrowser {
                portal,
                fallback: None,
            }));
        };
        match self.open_with_launcher(launcher, address).await {
            Ok(opened) => Ok(opened),
            Err(failure) => {
                tracing::info!(reason = %failure, "xdg-open could not open the sign-in page");
                Err(NotOpened::Failed(NoBrowser {
                    portal,
                    fallback: Some(failure),
                }))
            }
        }
    }

    async fn open_with_portal(&self, address: &SignInAddress) -> Result<(), PortalOutcome> {
        // There is a fallback only outside the Flatpak.
        if self.fallback.is_some() && portal_refuses_us() {
            return Err(PortalOutcome::Failed(PortalFailure::NotForUs));
        }
        let portal = Portal {
            connection: self.connection.clone(),
            call_timeout: self.call_timeout,
            response_timeout: self.portal_timeout,
        };
        let options = Options::from([("ask", Variant::from(false))]);
        portal
            .request(OPEN_URI_INTERFACE, "OpenURI", options, |options| {
                ("", address.as_str(), options)
            })
            .await
            .map(drop)
    }

    async fn open_with_launcher(
        &self,
        launcher: &Launcher,
        address: &SignInAddress,
    ) -> Result<Opened, FallbackFailure> {
        let program = resolve(&launcher.program).ok_or(FallbackFailure::NotInstalled)?;
        if self.systemd_present().await {
            self.open_in_unit(&program, launcher, address).await?;
            Ok(Opened::XdgOpenUnit)
        } else {
            self.open_as_child(&program, launcher, address).await?;
            Ok(Opened::XdgOpenProcess)
        }
    }

    /// Whether the user's systemd manager is on the session bus (without starting anything).
    pub(crate) async fn systemd_present(&self) -> bool {
        let call = self.connection.call_method(
            Some(BUS_NAME),
            BUS_PATH,
            Some(BUS_NAME),
            "NameHasOwner",
            &(SYSTEMD_NAME,),
        );
        tokio::time::timeout(self.call_timeout, call)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|reply| reply.body().deserialize::<bool>().ok())
            .unwrap_or(false)
    }

    async fn open_in_unit(
        &self,
        program: &Path,
        launcher: &Launcher,
        address: &SignInAddress,
    ) -> Result<(), FallbackFailure> {
        let mut arguments: Vec<String> = launcher
            .arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        arguments.push(address.as_str().to_owned());
        let unit = Unit {
            name: "app-io.github.dogusp.AsyaDrive-xdg\\x2dopen",
            description: "Browser for Asya Drive's sign-in",
            environment: &self.environment,
        };
        self.run_in_unit(unit, program, arguments).await
    }

    /// Runs `program` with `arguments` as a transient unit of the user's systemd, outside the daemon's
    /// own, and watches it for the launch grace.
    pub(crate) async fn run_in_unit(
        &self,
        unit: Unit<'_>,
        program: &Path,
        arguments: Vec<String>,
    ) -> Result<(), FallbackFailure> {
        let random = random_hex().map_err(|()| FallbackFailure::Random)?;
        let name = format!("{}@{random}.service", unit.name);
        let program_text = program.to_string_lossy().into_owned();
        let mut argv = vec![program_text.clone()];
        argv.extend(arguments);
        let started = match self
            .start_unit(&name, unit, Exec::Literal(&program_text, &argv))
            .await
        {
            // A manager older than `ExecStartEx` or its `no-env-expand` flag (systemd 243, 2019)
            // refuses the property. `ExecStart` is safe there too: a sign-in address and our own
            // programs' paths hold no `$`, and systemd expands no `%` specifiers in properties set over D-Bus.
            Err(FallbackFailure::Systemd(error)) if is_unknown_property(&error) => {
                tracing::debug!("systemd has no ExecStartEx; using ExecStart");
                self.start_unit(&name, unit, Exec::Plain(&program_text, &argv))
                    .await
            }
            other => other,
        };
        started?;
        // `AddRef` keeps the unit loaded, with its exit status, until we let go of it; then
        // `CollectMode=inactive-or-failed` removes it whatever its result.
        let path = match self.manager_call("GetUnit", &(name.as_str(),)).await {
            Ok(reply) => reply
                .body()
                .deserialize::<OwnedObjectPath>()
                .map_err(|error| FallbackFailure::Systemd(Box::new(error)))?,
            // Already gone: a manager that ignored `AddRef` collected it after a clean exit.
            Err(FallbackFailure::Systemd(error)) if is_no_such_unit(&error) => return Ok(()),
            Err(error) => return Err(error),
        };
        let pin = UnitPin {
            connection: self.connection.clone(),
            path,
            timeout: self.call_timeout,
            held: true,
        };
        let result = self.watch_unit(&pin.path).await;
        pin.release().await;
        result
    }

    /// Watches the main process of the unit at `path` for the launch grace.
    async fn watch_unit(&self, path: &OwnedObjectPath) -> Result<(), FallbackFailure> {
        let deadline = tokio::time::Instant::now() + self.launch_grace;
        loop {
            let code: i32 = self.property(path, "ExecMainCode").await?;
            let status: i32 = self.property(path, "ExecMainStatus").await?;
            match (code, status) {
                (CLD_EXITED, 0) => return Ok(()),
                (CLD_EXITED, EXIT_EXEC) => return Err(FallbackFailure::NotInstalled),
                (CLD_EXITED, status) => return Err(FallbackFailure::Exited(status)),
                // Killed or dumped: the status is the signal.
                (code, signal) if code != 0 => return Err(FallbackFailure::Killed(signal)),
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(());
            }
            tokio::time::sleep(UNIT_POLL).await;
        }
    }

    async fn start_unit(
        &self,
        name: &str,
        unit: Unit<'_>,
        exec: Exec<'_>,
    ) -> Result<(), FallbackFailure> {
        let mut properties: Vec<(&str, Variant<'_>)> = vec![
            ("Description", Variant::from(unit.description)),
            ("Type", Variant::from("exec")),
            // The unit lives as long as anything in it: xdg-open returns at once and leaves the
            // browser it started.
            ("ExitType", Variant::from("cgroup")),
            ("Slice", Variant::from("app.slice")),
            // Removed once it ends and we let go, failed or not: no failed unit is left behind
            // in `systemctl --user --failed`.
            ("CollectMode", Variant::from("inactive-or-failed")),
            ("AddRef", Variant::from(true)),
        ];
        if !unit.environment.is_empty() {
            properties.push(("Environment", Variant::from(unit.environment.to_vec())));
        }
        match exec {
            Exec::Literal(program, argv) => properties.push((
                "ExecStartEx",
                Variant::from(vec![(
                    program.to_owned(),
                    argv.to_vec(),
                    vec!["no-env-expand".to_owned()],
                )]),
            )),
            Exec::Plain(program, argv) => properties.push((
                "ExecStart",
                Variant::from(vec![(program.to_owned(), argv.to_vec(), false)]),
            )),
        }
        let auxiliary: Vec<(&str, Vec<(&str, Variant<'_>)>)> = Vec::new();
        self.manager_call("StartTransientUnit", &(name, "fail", properties, auxiliary))
            .await
            .map(drop)
    }

    /// A call to the systemd manager, limited to the call timeout.
    async fn manager_call<B>(
        &self,
        method: &str,
        arguments: &B,
    ) -> Result<zbus::message::Message, FallbackFailure>
    where
        B: zbus::export::serde::Serialize + zbus::DynamicType,
    {
        let call = self.connection.call_method(
            Some(SYSTEMD_NAME),
            SYSTEMD_PATH,
            Some(MANAGER_INTERFACE),
            method,
            arguments,
        );
        match tokio::time::timeout(self.call_timeout, call).await {
            Ok(result) => result.map_err(|error| FallbackFailure::Systemd(Box::new(error))),
            Err(_) => Err(FallbackFailure::SystemdTimedOut),
        }
    }

    async fn property<T>(&self, path: &OwnedObjectPath, name: &str) -> Result<T, FallbackFailure>
    where
        T: TryFrom<OwnedVariant>,
        T::Error: Into<zbus::Error>,
    {
        let arguments = (SERVICE_INTERFACE, name);
        let call = self.connection.call_method(
            Some(SYSTEMD_NAME),
            path.as_str(),
            Some(PROPERTIES_INTERFACE),
            "Get",
            &arguments,
        );
        let reply = match tokio::time::timeout(self.call_timeout, call).await {
            Ok(result) => result.map_err(|error| FallbackFailure::Systemd(Box::new(error)))?,
            Err(_) => return Err(FallbackFailure::SystemdTimedOut),
        };
        let value: OwnedVariant = reply
            .body()
            .deserialize()
            .map_err(|error| FallbackFailure::Systemd(Box::new(error)))?;
        T::try_from(value).map_err(|error| FallbackFailure::Systemd(Box::new(error.into())))
    }

    async fn open_as_child(
        &self,
        program: &Path,
        launcher: &Launcher,
        address: &SignInAddress,
    ) -> Result<(), FallbackFailure> {
        let mut command = tokio::process::Command::new(program);
        command.args(&launcher.arguments).arg(address.as_str());
        self.run_as_child(command).await
    }

    /// Runs `command` as a child of the daemon in a process group of its own, and watches it for the
    /// launch grace.
    pub(crate) async fn run_as_child(
        &self,
        mut command: tokio::process::Command,
    ) -> Result<(), FallbackFailure> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Its own process group: a signal to the daemon's group (Ctrl+C in a terminal)
            // does not reach it.
            .process_group(0)
            .spawn()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => FallbackFailure::NotInstalled,
                _ => FallbackFailure::Spawn(error),
            })?;
        let waited = {
            let wait = pin!(child.wait());
            tokio::time::timeout(self.launch_grace, wait).await
        };
        match waited {
            Ok(Ok(status)) => match (
                status.code(),
                std::os::unix::process::ExitStatusExt::signal(&status),
            ) {
                (Some(0), _) => Ok(()),
                (Some(code), _) => Err(FallbackFailure::Exited(code)),
                (None, Some(signal)) => Err(FallbackFailure::Killed(signal)),
                (None, None) => Err(FallbackFailure::Killed(0)),
            },
            Ok(Err(error)) => Err(FallbackFailure::Spawn(error)),
            Err(_) => {
                // Still running, as it should. Reap it whenever it ends.
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                Ok(())
            }
        }
    }
}

/// A transient unit to start.
#[derive(Clone, Copy)]
pub(crate) struct Unit<'a> {
    /// Its name before the `@`, as systemd escapes it.
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    /// `NAME=value`.
    pub(crate) environment: &'a [String],
}

/// The command line of a unit, and how systemd gets it.
enum Exec<'a> {
    /// `ExecStartEx` with `no-env-expand`: every argument as it is.
    Literal(&'a str, &'a [String]),
    /// `ExecStart`, for managers without `ExecStartEx`.
    Plain(&'a str, &'a [String]),
}

/// Our reference on a transient unit (`AddRef`), released with `Unit.Unref` by
/// [`UnitPin::release`] or, when dropped still held (the caller dropped `open`), from a task of
/// its own. systemd also drops it when our bus connection closes.
struct UnitPin {
    connection: Connection,
    path: OwnedObjectPath,
    timeout: Duration,
    held: bool,
}

impl UnitPin {
    async fn release(mut self) {
        self.held = false;
        unref(&self.connection, &self.path, self.timeout).await;
    }
}

impl Drop for UnitPin {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let connection = self.connection.clone();
            let path = self.path.clone();
            let timeout = self.timeout;
            runtime.spawn(async move { unref(&connection, &path, timeout).await });
        }
    }
}

async fn unref(connection: &Connection, path: &OwnedObjectPath, timeout: Duration) {
    let call = connection.call_method(
        Some(SYSTEMD_NAME),
        path.as_str(),
        Some(UNIT_INTERFACE),
        "Unref",
        &(),
    );
    if !matches!(tokio::time::timeout(timeout, call).await, Ok(Ok(_))) {
        tracing::debug!(
            "could not release the xdg-open unit; systemd releases it with our connection"
        );
    }
}

/// Whether systemd refused a transient property it does not know (`PropertyReadOnly`, "Cannot
/// set property …, or unknown property") or a flag of it (`InvalidArgs`).
fn is_unknown_property(error: &zbus::Error) -> bool {
    matches!(
        error_name(error).as_deref(),
        Some(
            "org.freedesktop.DBus.Error.PropertyReadOnly"
                | "org.freedesktop.DBus.Error.InvalidArgs"
        )
    )
}

fn is_no_such_unit(error: &zbus::Error) -> bool {
    matches!(
        error_name(error).as_deref(),
        Some("org.freedesktop.systemd1.NoSuchUnit" | "org.freedesktop.DBus.Error.UnknownObject")
    )
}

/// `program` itself when it holds a `/`, otherwise the first executable file of that name in
/// `PATH`.
pub(crate) fn resolve(program: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    if program.components().count() > 1 || program.is_absolute() {
        return executable(program).then(|| program.to_owned());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(program))
        .find(|candidate| executable(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_resolved_in_path_or_taken_as_given() {
        assert_eq!(
            resolve(Path::new("/bin/sh")),
            Some(PathBuf::from("/bin/sh"))
        );
        assert!(resolve(Path::new("sh")).is_some());
        assert_eq!(resolve(Path::new("asya-drive-no-such-program")), None);
        assert_eq!(resolve(Path::new("/nonexistent/xdg-open")), None);
        // A file that is not executable is not a program.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plain");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(resolve(&file), None);
    }
}
