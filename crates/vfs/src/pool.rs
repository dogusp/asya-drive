//! The threads for what waits for the disk. The kernel's questions are answered on a few threads of `fuser`; what may
//! take long there (cutting a file, `fsync`, the start of a fetch) is done here, on a limited number of others.
//!
//! A job never waits for another job in the queue, only for one that runs: so the queue always goes on.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread,
    time::Instant,
};

use crate::sys::held;

pub(crate) type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    ready: VecDeque<Job>,
    /// Those that wait for their time, in no order.
    later: Vec<(Instant, Job)>,
    threads: usize,
    idle: usize,
    ended: bool,
}

pub(crate) struct Pool {
    queue: Mutex<Queue>,
    news: Condvar,
    /// How many threads there may be.
    most: usize,
}

impl Pool {
    pub(crate) fn new(most: usize) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::default(),
            news: Condvar::new(),
            most,
        })
    }

    /// Does `job` as soon as a thread is free. After the end it is dropped; whoever waits for it is told by that.
    pub(crate) fn run(self: &Arc<Self>, job: impl FnOnce() + Send + 'static) {
        self.add(None, Box::new(job));
    }

    /// Does `job` at `time`, or when a thread is free after it.
    pub(crate) fn later(self: &Arc<Self>, time: Instant, job: impl FnOnce() + Send + 'static) {
        self.add(Some(time), Box::new(job));
    }

    fn add(self: &Arc<Self>, time: Option<Instant>, job: Job) {
        let mut queue = held(&self.queue);
        if queue.ended {
            drop(queue);
            drop(job);
            return;
        }
        match time {
            None => queue.ready.push_back(job),
            Some(time) => queue.later.push((time, job)),
        }
        let wanted = queue.ready.len().max(1);
        if wanted > queue.idle && queue.threads < self.most {
            let this = Arc::clone(self);
            let started = thread::Builder::new()
                .name("vfs-work".into())
                .spawn(move || this.work());
            match started {
                Ok(_) => queue.threads += 1,
                Err(problem) => {
                    tracing::warn!(error = %problem, "no thread for the work of a mount");
                }
            }
        }
        drop(queue);
        self.news.notify_one();
    }

    /// Ends the threads. What has not begun is dropped.
    pub(crate) fn end(&self) {
        let mut queue = held(&self.queue);
        queue.ended = true;
        let left = (
            std::mem::take(&mut queue.ready),
            std::mem::take(&mut queue.later),
        );
        drop(queue);
        self.news.notify_all();
        drop(left);
    }

    fn work(&self) {
        while let Some(job) = self.next() {
            // A panic of one job is not the end of the thread. What it held was dropped, so whoever waited is told.
            if catch_unwind(AssertUnwindSafe(job)).is_err() {
                tracing::error!("the work for a mount panicked");
            }
        }
    }

    fn next(&self) -> Option<Job> {
        let mut queue = held(&self.queue);
        loop {
            if queue.ended {
                return None;
            }
            let now = Instant::now();
            while let Some(due) = queue.later.iter().position(|(time, _)| *time <= now) {
                let (_, job) = queue.later.swap_remove(due);
                queue.ready.push_back(job);
            }
            if let Some(job) = queue.ready.pop_front() {
                return Some(job);
            }
            let next = queue.later.iter().map(|(time, _)| *time).min();
            queue.idle += 1;
            queue = match next {
                None => (self.news.wait(queue)).unwrap_or_else(PoisonError::into_inner),
                Some(next) => {
                    (self
                        .news
                        .wait_timeout(queue, next.saturating_duration_since(now)))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
                }
            };
            queue.idle -= 1;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::{sync::mpsc::channel, time::Duration};

    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn many_jobs_are_done_by_few_threads() {
        let pool = Pool::new(3);
        let (send, done) = channel();
        for number in 0..200 {
            let send = send.clone();
            pool.run(move || send.send(number).unwrap());
        }
        let mut all: Vec<i32> = (0..200).map(|_| done.recv_timeout(LONG).unwrap()).collect();
        all.sort_unstable();
        assert!(all.into_iter().eq(0..200));
        assert!(held(&pool.queue).threads <= 3);
        pool.end();
    }

    #[test]
    fn a_job_that_hangs_or_panics_does_not_stop_the_others() {
        let pool = Pool::new(2);
        let (hold, held_up) = channel::<()>();
        pool.run(move || {
            let _ = held_up.recv();
        });
        pool.run(|| panic!("this panic is part of the test"));
        let (send, done) = channel();
        pool.run(move || send.send(()).unwrap());
        done.recv_timeout(LONG).unwrap();
        drop(hold);
        pool.end();
    }

    #[test]
    fn a_later_job_waits_for_its_time() {
        let pool = Pool::new(1);
        let (send, done) = channel();
        let begun = Instant::now();
        let time = begun + Duration::from_millis(60);
        let first = send.clone();
        pool.later(time, move || first.send("later").unwrap());
        pool.run(move || send.send("now").unwrap());
        assert_eq!(done.recv_timeout(LONG).unwrap(), "now");
        assert_eq!(done.recv_timeout(LONG).unwrap(), "later");
        assert!(begun.elapsed() >= Duration::from_millis(60));
        pool.end();
        let (send, done) = channel::<()>();
        pool.run(move || send.send(()).unwrap());
        assert!(done.recv_timeout(LONG).is_err());
    }
}
