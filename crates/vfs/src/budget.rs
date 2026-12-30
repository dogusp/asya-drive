//! How many descriptors the mounts of this process may use, all of them together: the limit is the process's, however
//! many folders it shows.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

use rustix::process::{Resource, getrlimit};

/// What a mount may always keep, however many there are: without a few it would open every folder anew for each question.
const FEWEST: usize = 16;

/// What there is for all mounts, and how much of it is taken.
#[derive(Debug)]
pub(crate) struct Budget {
    /// Of files the kernel knows.
    known: AtomicUsize,
    /// Of files and folders that programs have open.
    open: AtomicUsize,
    mounts: AtomicUsize,
    seats: AtomicUsize,
}

impl Budget {
    pub(crate) fn new(known: usize, open: usize) -> Arc<Self> {
        Arc::new(Self {
            known: known.into(),
            open: open.into(),
            mounts: AtomicUsize::new(0),
            seats: AtomicUsize::new(0),
        })
    }

    /// The one that all mounts of this process share, after its limit of open files as it is now. The rest is for the
    /// daemon: its database, its connections, and the up to three more that a file needs while it is fetched.
    pub(crate) fn of_this_process() -> Arc<Self> {
        static SHARED: OnceLock<Arc<Budget>> = OnceLock::new();
        let limit = getrlimit(Resource::Nofile).current.unwrap_or(u64::MAX);
        let part =
            |part: u64, most: u64| usize::try_from((limit / part).clamp(64, most)).unwrap_or(64);
        let shared = SHARED.get_or_init(|| Self::new(0, 0));
        shared.known.store(part(4, 16_384), Ordering::Relaxed);
        shared.open.store(part(8, 65_536), Ordering::Relaxed);
        Arc::clone(shared)
    }

    /// Counts a mount until this is dropped.
    pub(crate) fn join(self: &Arc<Self>) -> Share {
        self.mounts.fetch_add(1, Ordering::Relaxed);
        Share(Arc::clone(self))
    }
}

/// The part of one mount.
#[derive(Debug)]
pub(crate) struct Share(Arc<Budget>);

impl Share {
    /// How many files the kernel knows this mount may keep open at this moment. It gets less when another mount comes,
    /// and closes what is too much with the next file.
    pub(crate) fn known(&self) -> usize {
        let mounts = self.0.mounts.load(Ordering::Relaxed).max(1);
        let known = self.0.known.load(Ordering::Relaxed);
        (known / mounts).max(FEWEST.min(known))
    }

    /// One more open file or folder, if there is one left.
    pub(crate) fn seat(&self) -> Option<Seat> {
        let seat = Seat(Arc::clone(&self.0));
        let taken = self.0.seats.fetch_add(1, Ordering::Relaxed);
        // One too many is given back by being dropped.
        (taken < self.0.open.load(Ordering::Relaxed)).then_some(seat)
    }

    #[cfg(test)]
    pub(crate) fn taken(&self) -> usize {
        self.0.seats.load(Ordering::Relaxed)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.0.mounts.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One of the limited number of files and folders that may be open at the same time.
#[derive(Debug)]
pub(crate) struct Seat(Arc<Budget>);

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.seats.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn all_mounts_share_what_one_process_may_open() {
        let budget = Budget::new(100, 3);
        let one = budget.join();
        assert_eq!(one.known(), 100);
        let two = budget.join();
        assert_eq!((one.known(), two.known()), (50, 50));
        let seats = [
            one.seat().unwrap(),
            two.seat().unwrap(),
            two.seat().unwrap(),
        ];
        assert!(one.seat().is_none() && two.seat().is_none());
        assert_eq!(one.taken(), 3);
        drop(seats);
        assert_eq!(two.taken(), 0);
        drop(two);
        assert_eq!(one.known(), 100);
        assert!(one.seat().is_some());
        // Never too few to work with.
        let many: Vec<_> = (0..50).map(|_| budget.join()).collect();
        assert_eq!(many[0].known(), FEWEST);
    }

    #[test]
    fn two_mounts_of_this_process_have_the_same_one() {
        let (one, two) = (Budget::of_this_process(), Budget::of_this_process());
        assert!(Arc::ptr_eq(&one, &two));
    }
}
