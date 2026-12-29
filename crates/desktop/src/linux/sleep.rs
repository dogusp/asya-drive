//! Sleep and waking up as logind tells them on the system bus, natively and in the Flatpak alike.
//!
//! Only while there is a [`SleepHold`](crate::sleep::SleepHold) a logind inhibitor is held, and only of the kind that
//! delays.

use std::time::Duration;

use tokio::{
    sync::{
        mpsc::{self, error::TrySendError},
        oneshot, watch,
    },
    time::Instant,
};
use zbus::{Connection, MatchRule, OwnedFd, message::Type, names::OwnedUniqueName};

use crate::{
    Availability, Unavailable,
    bus::{Backoff, Owners, Service, after, subscribe},
    sleep::{Departure, SleepEvent, SleepMonitor},
    task::Background,
};

/// The longest one call may take, by default.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the sleep is delayed at most, by default. logind itself waits five seconds unless it
/// is configured otherwise (`InhibitDelayMaxSec`).
pub const LONGEST_DELAY: Duration = Duration::from_secs(4);

/// What follows logind.
pub(crate) type Following = Background;

/// How many events wait for the daemon, and how many signals for us.
const QUEUE: usize = 16;

impl SleepMonitor {
    /// Starts following over `system`, the system bus. The events must be read: while many wait,
    /// later ones are merged, so two of a kind may follow each other. The last waking up is always
    /// told, and never after a newer sleep.
    #[must_use]
    pub fn start(system: Connection) -> (Self, mpsc::Receiver<SleepEvent>) {
        Self::start_with(system, CALL_TIMEOUT, LONGEST_DELAY)
    }

    /// [`SleepMonitor::start`] with other limits for one call and for the delay.
    #[must_use]
    pub fn start_with(
        system: Connection,
        call_timeout: Duration,
        longest_delay: Duration,
    ) -> (Self, mpsc::Receiver<SleepEvent>) {
        let holds = watch::Sender::new(0);
        let (availability, seen) = watch::channel(Availability::Starting);
        let (events, receiver) = mpsc::channel(QUEUE);
        let follower = Follower {
            logind: Service {
                connection: system,
                name: "org.freedesktop.login1",
                path: "/org/freedesktop/login1",
                interface: "org.freedesktop.login1.Manager",
                timeout: call_timeout,
            },
            holds: holds.subscribe(),
            events,
            availability,
            longest_delay,
        };
        let following = Background::spawn(follower.follow());
        (Self::new(holds, seen, following), receiver)
    }
}

struct Follower {
    logind: Service,
    holds: watch::Receiver<usize>,
    events: mpsc::Sender<SleepEvent>,
    availability: watch::Sender<Availability>,
    longest_delay: Duration,
}

/// A sleep the daemon was told of and did not answer yet.
struct Leaving {
    ready: oneshot::Receiver<()>,
    deadline: Instant,
}

impl Follower {
    async fn follow(mut self) {
        let mut waits = Backoff::default();
        let (mut owners, mut signals, _subscription) = loop {
            match self.connect().await {
                Ok(connected) => break connected,
                Err(reason) => {
                    let over = reason == Unavailable::BusClosed;
                    self.publish(Availability::Unavailable(reason));
                    if over {
                        return;
                    }
                }
            }
            tokio::time::sleep(waits.next()).await;
        };
        let connection = self.logind.connection.clone();
        let mut owner = owners.seen();
        let mut lock = Lock::default();
        let mut asleep = false;
        let mut woke = false;
        let mut leaving: Option<Leaving> = None;
        loop {
            self.publish(match owner {
                Some(_) => Availability::Available,
                None => Availability::Unavailable(self.logind.missing()),
            });
            // Before anything newer is told, and before logind is asked for anything.
            if woke {
                match self.events.try_send(SleepEvent::Woke) {
                    Ok(()) => woke = false,
                    Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Closed(_)) => return,
                }
            }
            let held = *self.holds.borrow_and_update() > 0;
            match &owner {
                Some(owner) if held && !asleep => lock.keep(&self.logind, owner).await,
                // Asleep, the lock is let go by `leaving`, when the daemon is ready.
                _ if leaving.is_none() => lock.release(),
                _ => {}
            }
            let deadline = leaving.as_ref().map(|leaving| leaving.deadline);
            tokio::select! {
                signal = signals.recv() => match signal {
                    Some(true) if !asleep => {
                        asleep = true;
                        // Too late to be told: the next waking up says the same.
                        woke = false;
                        // No new inhibitor before waking up, so nothing to try again either.
                        lock.retry = None;
                        let (ready, told) = oneshot::channel();
                        let departure = Departure::new(ready);
                        // Nobody reads the events: `told` ends at once, and so does the delay.
                        let _ = self.events.try_send(SleepEvent::GoingToSleep(departure));
                        leaving = Some(Leaving {
                            ready: told,
                            deadline: Instant::now() + self.longest_delay,
                        });
                    }
                    Some(true) => {}
                    Some(false) => {
                        asleep = false;
                        leaving = None;
                        lock.release();
                        woke = true;
                    }
                    None => return,
                },
                () = readiness(&mut leaving) => {
                    leaving = None;
                    lock.release();
                }
                () = at(deadline) => {
                    tracing::info!("the computer sleeps before the transfers paused");
                    leaving = None;
                    lock.release();
                }
                () = owners.changed() => {
                    owner = owners.seen();
                    // A logind that started again knows nothing of what the last one announced.
                    lock = Lock::default();
                    leaving = None;
                    woke |= std::mem::take(&mut asleep);
                }
                changed = self.holds.changed() => if changed.is_err() {
                    return;
                },
                () = at(lock.retry) => {}
                permit = self.events.reserve(), if woke => {
                    let Ok(permit) = permit else { return };
                    permit.send(SleepEvent::Woke);
                    woke = false;
                }
                () = connection.closed() => {
                    self.publish(Availability::Unavailable(Unavailable::BusClosed));
                    return;
                }
            }
        }
    }

    fn publish(&self, new: Availability) {
        self.availability.send_if_modified(|old| {
            let changed = *old != new;
            if changed {
                *old = new;
            }
            changed
        });
    }

    async fn connect(&self) -> Result<(Owners, mpsc::Receiver<bool>, Background), Unavailable> {
        let owners = self.logind.owners().await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(self.logind.name)
            .path(self.logind.path)
            .interface(self.logind.interface)
            .member("PrepareForSleep")
            .build()
            .map_err(|_| self.logind.bad_answer())?;
        let from_owner = owners.sender_check();
        let (sender, signals) = mpsc::channel(QUEUE);
        let subscription = subscribe(
            &self.logind.connection,
            rule,
            self.logind.timeout,
            move |message| {
                if !from_owner(&message) {
                    return;
                }
                if let Ok(going) = message.body().deserialize::<bool>()
                    && sender.try_send(going).is_err()
                {
                    tracing::warn!("logind announces sleep faster than it can be followed");
                }
            },
        )
        .await
        .map_err(|_| {
            if self.logind.connection.is_closed() {
                Unavailable::BusClosed
            } else {
                Unavailable::NotAnswering {
                    service: self.logind.name,
                }
            }
        })?;
        Ok((owners, signals, subscription))
    }
}

/// The inhibitor. logind takes it back when its file is closed.
#[derive(Default)]
struct Lock {
    file: Option<OwnedFd>,
    /// When to ask again, after logind refused.
    retry: Option<Instant>,
    waits: Backoff,
}

impl Lock {
    fn release(&mut self) {
        self.file = None;
        self.retry = None;
    }

    /// Takes the inhibitor unless it is held, or was refused a moment ago.
    async fn keep(&mut self, logind: &Service, owner: &OwnedUniqueName) {
        if self.file.is_some() || self.retry.is_some_and(|at| at > Instant::now()) {
            return;
        }
        let arguments = ("sleep", "Asya Drive", "Pausing file transfers", "delay");
        let answer = logind.call_owner(owner, "Inhibit", &arguments).await;
        match answer.and_then(|reply| logind.read::<OwnedFd>(&reply)) {
            Ok(file) => {
                self.file = Some(file);
                self.retry = None;
                self.waits.reset();
            }
            Err(reason) => {
                tracing::info!(%reason, "sleep will not wait for transfers");
                self.retry = Some(Instant::now() + self.waits.next());
            }
        }
    }
}

/// Waits until the daemon is ready for the sleep it was told of.
async fn readiness(leaving: &mut Option<Leaving>) {
    match leaving {
        Some(leaving) => {
            let _ = (&mut leaving.ready).await;
        }
        None => std::future::pending().await,
    }
}

async fn at(moment: Option<Instant>) {
    after(moment.map(|moment| moment.saturating_duration_since(Instant::now()))).await;
}
