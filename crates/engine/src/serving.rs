//! Programs get the contents of online-only files while nothing is synced (ARCHITECTURE §7): the account is paused, and
//! its user opens a file.
//!
//! It is the [`Supply`] with a drive and a base behind it, and nothing else. There is no thread, no plan, no look at the
//! folder and no journal, so nothing can move but the content that a program asked for. What a fetch writes down, it
//! writes as it does beside an engine, and the next engine finds a base that is true.

use std::sync::{Arc, mpsc};

use asya_drive_state::{DriveKey, RootKey};
use tokio::{runtime::Handle, sync::watch};

use crate::{
    database::Database,
    drive::Drive,
    supply::{Source, Supply},
};

/// Brings contents for programs until it is stopped or dropped.
pub struct Serving {
    supply: Arc<Supply>,
    source: Arc<dyn Source>,
    stopping: watch::Sender<bool>,
}

impl std::fmt::Debug for Serving {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Serving")
            .field("supply", &self.supply)
            .finish_non_exhaustive()
    }
}

impl Serving {
    /// Has `supply` bring contents from `drive` for `root`, a root of `drive_key` in `database`. Requests run on
    /// `runtime`, as an engine's do. No engine of this root may run: it is stopped before, and started only after
    /// [`stop`](Self::stop). **This blocks**, on the disk.
    ///
    /// # Errors
    ///
    /// The database cannot be read. The supply then knows nothing, as before.
    pub fn start<D: Drive>(
        database: &Arc<Database>,
        drive: D,
        (drive_key, root): (DriveKey, RootKey),
        supply: Arc<Supply>,
        runtime: &Handle,
    ) -> Result<Self, asya_drive_state::Error> {
        // Nobody listens: whoever syncs next looks at both sides by itself.
        let (nobody, _) = mpsc::channel();
        let (stopping, stop) = watch::channel(false);
        supply.learn_all(&database.store(), root)?;
        let source = supply.connect(
            (database, &Arc::new(drive)),
            (drive_key, root),
            runtime,
            &nobody,
            &stop,
        );
        Ok(Self {
            supply,
            source,
            stopping,
        })
    }

    /// Ends what is under way, which programs get an error for, and brings nothing any more. From when this returns
    /// nothing writes to the base. **This blocks**, until a write to the base that has begun is done.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stopping.send_replace(true);
        self.supply.disconnect_from(&self.source);
    }
}
