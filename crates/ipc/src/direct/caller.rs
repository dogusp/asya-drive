//! Who may call the daemon, without a bus: the system says which program is at the other end of a connection.
//!
//! It is asked once, when the connection is made. What a program that is not ours may do is the same as on Linux.

use std::{io, path::PathBuf, sync::Arc};

use zbus::{
    Connection,
    message::Header,
    names::{OwnedUniqueName, UniqueName},
};

use super::{beside_this, is_same_place, sys::process::Process};
use crate::{Admitted, DaemonError, OWN_PROGRAMS, OwnedFile, files::Sent};

/// How the daemon decides who may call it; see the module documentation.
#[derive(Debug, Clone)]
pub struct CallerPolicy {
    own: Arc<[PathBuf]>,
    /// Whose connection this is for; nobody's yet for the daemon's own policy.
    caller: Option<Arc<Caller>>,
}

/// Who is at the other end of a connection.
#[derive(Debug)]
struct Caller {
    /// Its number, in the shape that names have on a bus.
    name: OwnedUniqueName,
    process: Process,
    admitted: Admitted,
}

/// Why a caller is not admitted.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The system did not say who is at the other end.
    #[error("the system does not say which program calls")]
    Unknown,
    /// The caller's process could not be asked for the file it hands over.
    #[error("the caller's process does not give the file it hands over")]
    NoFile(#[source] io::Error),
}

impl CallerPolicy {
    /// The rule for an installed daemon: our own programs are [`OWN_PROGRAMS`] in the folder of the daemon's own.
    ///
    /// # Errors
    ///
    /// When the daemon's own program cannot be found.
    pub fn installed() -> io::Result<Self> {
        let own = OWN_PROGRAMS
            .iter()
            .map(|name| beside_this(&format!("{name}{}", std::env::consts::EXE_SUFFIX)))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self::from_programs(own))
    }

    /// The rule with `programs` as our own: for tests, which run as their own test program.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn trusting(programs: impl IntoIterator<Item = PathBuf>) -> Self {
        Self::from_programs(programs)
    }

    fn from_programs(programs: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            own: programs.into_iter().collect(),
            caller: None,
        }
    }

    /// The programs counted as our own.
    #[must_use]
    pub fn own_programs(&self) -> &[PathBuf] {
        &self.own
    }

    /// The same rule for the connection of `process`.
    pub(super) fn for_caller(&self, name: OwnedUniqueName, process: Process) -> Self {
        let ours = (self.own.iter()).any(|own| is_same_place(own, process.program()));
        let admitted = if ours { Admitted::Own } else { Admitted::Other };
        Self {
            own: Arc::clone(&self.own),
            caller: Some(Arc::new(Caller {
                name,
                process,
                admitted,
            })),
        }
    }

    /// Who makes a call on this connection, whatever the message says.
    pub(crate) fn caller(&self, _: &Header<'_>) -> Option<OwnedUniqueName> {
        self.caller.as_ref().map(|caller| caller.name.clone())
    }

    /// The file a call handed over.
    pub(crate) fn receive(&self, file: Sent) -> Result<OwnedFile, DaemonError> {
        let taken = match &self.caller {
            Some(caller) => caller.process.file(file).map_err(Refusal::NoFile),
            None => Err(Refusal::Unknown),
        };
        taken.map_err(|refusal| {
            tracing::debug!(error = ?refusal, "a file that was handed over cannot be taken");
            DaemonError::InvalidArgument(refusal.to_string())
        })
    }

    /// Checks the caller of this connection. A program of another user never gets one.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Linux asks the bus and the kernel here"
    )]
    pub(crate) async fn check(
        &self,
        _: &Connection,
        _: &UniqueName<'_>,
    ) -> Result<Admitted, Refusal> {
        let caller = self.caller.as_ref().ok_or(Refusal::Unknown)?;
        Ok(caller.admitted)
    }
}

/// What a refused caller is told.
pub(crate) fn refusal_text(refusal: &Refusal) -> String {
    format!("Asya Drive's background service does not accept this caller: {refusal}")
}
