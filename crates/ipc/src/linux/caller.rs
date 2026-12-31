//! Who may call the daemon (ARCHITECTURE §4, "Who may call"; DESIGN §4.5): the daemon's own
//! check of every caller, the counterpart of the window's check of the daemon.
//!
//! The session bus is no boundary against the user's own unsandboxed programs, but sandboxed
//! ones are kept out. A caller is **admitted** only when, natively,
//!
//! - it runs as our user (`GetConnectionCredentials`' `UnixUserID`);
//! - the bus pins its process with a pidfd (`ProcessFD`), never a bare pid;
//! - the bus gives it the same security label as the daemon (`LinuxSecurityLabel`: SELinux
//!   context or AppArmor profile), so a caller confined more than the daemon (a `snap.*`
//!   AppArmor profile, a confined SELinux domain) is refused;
//! - it shares the daemon's pid, mount and user namespaces (so a CLI inside toolbox or
//!   distrobox, or any other container, is refused and told to run on the host);
//! - its root holds no `/.flatpak-info`.
//!
//! An admitted caller is **one of our own** (the window, the CLI) when its executable is one of
//! our installed programs: `asya-drive` or `asya-drive-cli` in the folder of the daemon's own
//! executable. Only those may make the "own" calls (DESIGN §4.5).
//!
//! Everything that cannot be read fails closed: a caller that made itself non-dumpable (its
//! namespaces and executable then belong to root), a process that ended while it was checked, a
//! bus that gives no pidfd. The check runs on every call: nothing is cached, so a process that
//! changed (an `exec`) is judged as it is now.
//!
//! In the Flatpak each sandbox has its own pid namespace, and the credentials are those of its
//! `xdg-dbus-proxy`, so none of this can be asked there. A daemon in the Flatpak admits exactly the
//! callers that proved with the [handshake](super::handshake) that they belong to it, and those are its
//! own window and CLI. A native daemon knows no handshake and refuses every sandboxed caller.

use std::{
    io,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd},
    path::{Path, PathBuf},
    sync::Arc,
};

use tokio::sync::OnceCell;
use zbus::{
    Connection,
    fdo::DBusProxy,
    message::Header,
    names::{BusName, OwnedUniqueName, UniqueName},
    proxy::CacheProperties,
};

use super::handshake::{Handshake, KeyPlace};
use crate::{Admitted, BUS_NAME, DaemonError, OWN_PROGRAMS, OwnedFile, files::Sent};

/// The namespaces a caller must share with the daemon.
const NAMESPACES: [&str; 3] = ["pid", "mnt", "user"];

/// How the daemon decides who may call it; see the module documentation.
#[derive(Debug, Clone)]
pub struct CallerPolicy {
    own: Arc<[PathBuf]>,
    /// The daemon's own security label as the bus reports it, read once.
    own_label: Arc<OnceCell<Option<Vec<u8>>>>,
    /// In the Flatpak and the AppImage: who proved to belong to it, which then decides alone.
    handshake: Option<Handshake>,
}

/// Why a caller is not admitted.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The bus did not give the caller's credentials.
    #[error("the bus did not give the caller's credentials")]
    Credentials(#[source] zbus::Error),
    /// The caller runs as another user.
    #[error("the caller runs as another user")]
    OtherUser,
    /// The bus gives no pidfd for the caller (dbus-daemon before 1.15.8, dbus-broker before 34,
    /// Linux before 6.5).
    #[error("the bus gives no pidfd for the caller")]
    NoProcessFd,
    /// The caller runs under another security label than the daemon (a confining AppArmor
    /// profile such as `snap.*`, or another SELinux domain).
    #[error("the caller runs under another security label")]
    OtherSecurityLabel,
    /// The caller lives in another pid, mount or user namespace (a container such as toolbox
    /// or distrobox, or a sandbox).
    #[error("the caller runs in another {0} namespace: run it on the host, not in a container")]
    OtherNamespace(&'static str),
    /// The caller's root holds `/.flatpak-info`: it is a Flatpak sandbox.
    #[error("the caller is a Flatpak sandbox")]
    Flatpak,
    /// The daemon runs in the Flatpak or the AppImage, and the caller did not prove that it belongs to it.
    #[error("the caller did not prove that it belongs to this Asya Drive")]
    NotProven,
    /// The caller's process ended while it was checked.
    #[error("the caller's process ended while it was checked")]
    ProcessGone,
    /// What the check needs about the caller could not be read (a process that made itself
    /// non-dumpable, `/proc` not mounted).
    #[error("the caller's process could not be read")]
    Unreadable(#[source] io::Error),
}

/// What the check learnt about a caller's process.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Facts {
    /// The first namespace the caller does not share with the daemon, if any.
    other_namespace: Option<&'static str>,
    /// Whether its root holds `/.flatpak-info`.
    flatpak: bool,
    /// Its executable, without the ` (deleted)` the kernel adds after an upgrade replaced it.
    executable: PathBuf,
}

impl CallerPolicy {
    /// The rule for an installed daemon: our own programs are [`OWN_PROGRAMS`] in the folder
    /// of the daemon's own executable (`/usr/bin` for the packages, `target/debug` for a build
    /// tree, where the window built beside it is its own). In the Flatpak and the AppImage they are the callers that
    /// prove it, wherever their executable is.
    ///
    /// # Errors
    ///
    /// When the daemon's own executable cannot be read from `/proc/self/exe`.
    pub fn installed() -> io::Result<Self> {
        let executable = std::fs::read_link("/proc/self/exe")?;
        let folder = executable
            .parent()
            .ok_or_else(|| io::Error::other("the daemon's executable has no folder"))?;
        let mut policy = Self::from_programs(OWN_PROGRAMS.iter().map(|name| folder.join(name)));
        policy.handshake = KeyPlace::of_this_program().map(|place| Handshake::new(place, BUS_NAME));
        Ok(policy)
    }

    /// The rule of the Flatpak, with the key in `place`. For tests.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn proving(place: KeyPlace) -> Self {
        let mut policy = Self::from_programs([]);
        policy.handshake = Some(Handshake::new(place, BUS_NAME));
        policy
    }

    /// The rule with `programs` as our own: for tests, which run as their own test binary.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn trusting(programs: impl IntoIterator<Item = PathBuf>) -> Self {
        Self::from_programs(programs)
    }

    fn from_programs(programs: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            own: programs.into_iter().collect(),
            own_label: Arc::new(OnceCell::new()),
            handshake: None,
        }
    }

    /// The handshake to serve beside the daemon's object, in the Flatpak and the AppImage.
    pub(crate) fn handshake(&self) -> Option<&Handshake> {
        self.handshake.as_ref()
    }

    /// The executables counted as our own.
    #[must_use]
    pub fn own_programs(&self) -> &[PathBuf] {
        &self.own
    }

    /// Who makes the call `header` belongs to, as the bus says; `None` on a connection without a bus, where
    /// nobody vouches for a caller.
    #[expect(
        clippy::unused_self,
        reason = "on the other systems the policy knows the caller"
    )]
    pub(crate) fn caller(&self, header: &Header<'_>) -> Option<OwnedUniqueName> {
        header.sender().map(|sender| sender.to_owned().into())
    }

    /// The file a call handed over.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "Windows asks the caller's process for it"
    )]
    pub(crate) fn receive(&self, file: Sent) -> Result<OwnedFile, DaemonError> {
        Ok(file.into())
    }

    /// Checks the caller `sender` on `connection` (the daemon's own connection).
    ///
    /// # Errors
    ///
    /// The [`Refusal`] that says why the caller is not admitted.
    pub async fn check(
        &self,
        connection: &Connection,
        sender: &UniqueName<'_>,
    ) -> Result<Admitted, Refusal> {
        if let Some(handshake) = &self.handshake {
            return if handshake.is_proven(sender) {
                Ok(Admitted::Own)
            } else {
                Err(Refusal::NotProven)
            };
        }
        let bus = DBusProxy::builder(connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(Refusal::Credentials)?;
        let credentials = bus
            .get_connection_credentials(BusName::from(sender.as_ref()))
            .await
            .map_err(|error| Refusal::Credentials(error.into()))?;
        if credentials.unix_user_id() != Some(rustix::process::geteuid().as_raw()) {
            return Err(Refusal::OtherUser);
        }
        let own_label = self
            .own_label
            .get_or_try_init(|| async {
                let own = connection
                    .unique_name()
                    .ok_or(Refusal::Credentials(zbus::Error::InvalidReply))?;
                bus.get_connection_credentials(BusName::from(own.as_ref()))
                    .await
                    .map(zbus::fdo::ConnectionCredentials::into_linux_security_label)
                    .map_err(|error| Refusal::Credentials(error.into()))
            })
            .await?;
        if credentials.linux_security_label() != own_label.as_ref() {
            return Err(Refusal::OtherSecurityLabel);
        }
        let pidfd = credentials.into_process_fd().ok_or(Refusal::NoProcessFd)?;
        let facts = tokio::task::spawn_blocking(move || process_facts(pidfd.as_fd()))
            .await
            .map_err(|_| Refusal::Unreadable(io::Error::other("the check was stopped")))??;
        decide(&facts, &self.own)
    }
}

/// What a refused caller is told.
pub(crate) fn refusal_text(refusal: &Refusal) -> String {
    match refusal {
        Refusal::OtherNamespace(_) => "Asya Drive's background service accepts calls only from \
                                       programs running on this system itself, not inside a \
                                       container (toolbox, distrobox) or a sandbox; run it on \
                                       the host"
            .to_owned(),
        other => format!("Asya Drive's background service does not accept this caller: {other}"),
    }
}

/// The verdict on a caller whose user and label already passed.
fn decide(facts: &Facts, own: &[PathBuf]) -> Result<Admitted, Refusal> {
    if let Some(namespace) = facts.other_namespace {
        return Err(Refusal::OtherNamespace(namespace));
    }
    if facts.flatpak {
        return Err(Refusal::Flatpak);
    }
    if own.iter().any(|program| program == &facts.executable) {
        Ok(Admitted::Own)
    } else {
        Ok(Admitted::Other)
    }
}

/// Reads what the check needs about the process `pidfd` pins, then makes sure the process id
/// still names that process (a pid is reused only after its process was reaped, which turns
/// the pidfd's `Pid:` into `-1`). Blocking: run it in `spawn_blocking`.
fn process_facts(pidfd: BorrowedFd<'_>) -> Result<Facts, Refusal> {
    let fdinfo = PathBuf::from(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd()));
    let pid = read_pid(&fdinfo)?;
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let mut other_namespace = None;
    for namespace in NAMESPACES {
        let ours = std::fs::read_link(format!("/proc/self/ns/{namespace}"))
            .map_err(Refusal::Unreadable)?;
        let theirs =
            std::fs::read_link(proc.join("ns").join(namespace)).map_err(Refusal::Unreadable)?;
        if ours != theirs {
            other_namespace = Some(namespace);
            break;
        }
    }
    let flatpak = match std::fs::symlink_metadata(proc.join("root/.flatpak-info")) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(Refusal::Unreadable(error)),
    };
    let executable =
        without_deleted(std::fs::read_link(proc.join("exe")).map_err(Refusal::Unreadable)?);
    if read_pid(&fdinfo)? != pid {
        return Err(Refusal::ProcessGone);
    }
    Ok(Facts {
        other_namespace,
        flatpak,
        executable,
    })
}

/// The `Pid:` of a pidfd's fdinfo; [`Refusal::ProcessGone`] when the process ended (`-1`) or
/// lies outside our pid namespace (`0`).
fn read_pid(fdinfo: &Path) -> Result<u32, Refusal> {
    let text = std::fs::read_to_string(fdinfo).map_err(Refusal::Unreadable)?;
    parse_pid(&text).ok_or(Refusal::ProcessGone)
}

fn parse_pid(fdinfo: &str) -> Option<u32> {
    fdinfo
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|&pid| pid > 0)
        .and_then(|pid| u32::try_from(pid).ok())
}

/// `path` without the ` (deleted)` Linux appends to `/proc/<pid>/exe` when the file was
/// replaced (a package upgrade while the window runs): the window stays our window.
fn without_deleted(path: PathBuf) -> PathBuf {
    match path
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
    {
        Some(text) => PathBuf::from(text),
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn facts(executable: &str) -> Facts {
        Facts {
            other_namespace: None,
            flatpak: false,
            executable: PathBuf::from(executable),
        }
    }

    fn own() -> Vec<PathBuf> {
        vec![
            PathBuf::from("/usr/bin/asya-drive"),
            PathBuf::from("/usr/bin/asya-drive-cli"),
        ]
    }

    #[test]
    fn our_programs_are_own_and_others_are_only_admitted() {
        assert!(matches!(
            decide(&facts("/usr/bin/asya-drive"), &own()),
            Ok(Admitted::Own)
        ));
        assert!(matches!(
            decide(&facts("/usr/bin/asya-drive-cli"), &own()),
            Ok(Admitted::Own)
        ));
        assert!(matches!(
            decide(&facts("/usr/bin/busctl"), &own()),
            Ok(Admitted::Other)
        ));
        assert!(matches!(
            decide(&facts("/home/user/asya-drive"), &own()),
            Ok(Admitted::Other)
        ));
    }

    #[test]
    fn containers_and_sandboxes_are_refused_even_for_our_programs() {
        let mut inside = facts("/usr/bin/asya-drive-cli");
        inside.other_namespace = Some("mnt");
        assert!(matches!(
            decide(&inside, &own()),
            Err(Refusal::OtherNamespace("mnt"))
        ));
        let mut flatpak = facts("/usr/bin/asya-drive");
        flatpak.flatpak = true;
        assert!(matches!(decide(&flatpak, &own()), Err(Refusal::Flatpak)));
    }

    #[test]
    fn an_upgraded_program_is_still_ours() {
        assert_eq!(
            without_deleted(PathBuf::from("/usr/bin/asya-drive (deleted)")),
            PathBuf::from("/usr/bin/asya-drive")
        );
        assert_eq!(
            without_deleted(PathBuf::from("/usr/bin/asya-drive")),
            PathBuf::from("/usr/bin/asya-drive")
        );
    }

    #[test]
    fn the_pid_comes_from_the_fdinfo_and_a_gone_process_has_none() {
        assert_eq!(parse_pid("pos:\t0\nPid:\t4242\nNSpid:\t4242\n"), Some(4242));
        assert_eq!(parse_pid("Pid:\t-1\n"), None);
        assert_eq!(parse_pid("Pid:\t0\n"), None);
        assert_eq!(parse_pid("pos:\t0\n"), None);
    }

    #[test]
    fn the_installed_rule_names_the_programs_beside_the_daemon() {
        let policy = CallerPolicy::installed().unwrap();
        let folder = std::fs::read_link("/proc/self/exe")
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        assert_eq!(
            policy.own_programs(),
            [folder.join("asya-drive"), folder.join("asya-drive-cli")]
        );
    }

    #[tokio::test]
    async fn our_own_process_is_read_as_unsandboxed() {
        let pid = rustix::process::getpid();
        let pidfd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        let facts =
            tokio::task::spawn_blocking(move || process_facts(std::os::fd::AsFd::as_fd(&pidfd)))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(facts.other_namespace, None);
        assert!(!facts.flatpak);
        assert_eq!(
            facts.executable,
            std::fs::read_link("/proc/self/exe").unwrap()
        );
    }

    #[test]
    fn a_reaped_process_is_gone() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let pidfd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        child.wait().unwrap();
        assert!(matches!(
            process_facts(std::os::fd::AsFd::as_fd(&pidfd)),
            Err(Refusal::ProcessGone)
        ));
    }

    proptest! {
        #[test]
        fn a_caller_in_another_namespace_or_a_flatpak_is_never_admitted(
            namespace in proptest::sample::select(NAMESPACES.to_vec()),
            flatpak in any::<bool>(),
            executable in "/[a-z/-]{0,30}",
            in_container in any::<bool>(),
        ) {
            let facts = Facts {
                other_namespace: in_container.then_some(namespace),
                flatpak,
                executable: PathBuf::from(executable),
            };
            let verdict = decide(&facts, &own());
            prop_assert_eq!(verdict.is_ok(), !in_container && !flatpak);
            if let Ok(Admitted::Own) = verdict {
                prop_assert!(own().contains(&facts.executable));
            }
        }
    }
}
