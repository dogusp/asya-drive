//! Sleep and waking up as macOS tells them: `IOKit` calls us, and waits for our leave.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]
#![allow(non_snake_case, reason = "the calls are named as Apple names them")]

use std::{ffi::c_void, ptr, sync::OnceLock, time::Duration};

use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2_io_kit::{
    IOAllowPowerChange, IODeregisterForSystemPower, IONotificationPort, IONotificationPortRef,
    IORegisterForSystemPower, IOServiceClose, io_connect_t, io_object_t, io_service_t,
};
use tokio::sync::mpsc;

use crate::{
    Availability, Unavailable,
    relay::{Relay, Teller, fixed, relay},
    sleep::{SleepEvent, SleepMonitor},
    task::Background,
};

/// How long the sleep is delayed at most. macOS itself waits 30 seconds.
pub const LONGEST_DELAY: Duration = Duration::from_secs(4);

/// `IOKit/IOMessage.h`: the computer would like to sleep, it does, and it is awake again.
const CAN_SLEEP: u32 = 0xE000_0270;
const WILL_SLEEP: u32 = 0xE000_0280;
const HAS_POWERED_ON: u32 = 0xE000_0300;

/// What follows macOS' calls.
#[derive(Debug)]
pub(crate) struct Following {
    _registration: Option<Registration>,
    _forward: Background,
}

impl SleepMonitor {
    /// Starts following. The events must be read.
    #[must_use]
    pub fn start() -> (Self, mpsc::Receiver<SleepEvent>) {
        let Relay {
            teller,
            holds,
            events,
            forward,
        } = relay();
        let registration = Registration::new(teller);
        let availability = match registration {
            Some(_) => Availability::Available,
            None => Availability::Unavailable(Unavailable::Missing {
                service: "the computer's sleep",
            }),
        };
        let following = Following {
            _registration: registration,
            _forward: forward,
        };
        (Self::new(holds, fixed(availability), following), events)
    }
}

/// What a call of macOS' needs.
struct To {
    teller: Teller,
    /// Whom the leave is given to; known once the registration was made.
    root: OnceLock<io_connect_t>,
}

/// That macOS calls [`told`], on `queue`.
#[derive(Debug)]
struct Registration {
    root: io_connect_t,
    port: IONotificationPortRef,
    notifier: io_object_t,
    queue: DispatchRetained<DispatchQueue>,
    to: *mut To,
}

// SAFETY: the ports are numbers of the process, a notification port may be let go on any thread, and what `to`
// points to may be used on any.
unsafe impl Send for Registration {}
// SAFETY: nothing can be done with a `&Registration`.
unsafe impl Sync for Registration {}

impl Registration {
    fn new(teller: Teller) -> Option<Self> {
        let to = Box::into_raw(Box::new(To {
            teller,
            root: OnceLock::new(),
        }));
        let mut port: IONotificationPortRef = ptr::null_mut();
        let mut notifier: io_object_t = 0;
        // SAFETY: `told` has the shape that is asked for, both pointers take what is given, and what `to` points to
        // lives until the registration was taken back.
        let root = unsafe {
            IORegisterForSystemPower(to.cast(), &raw mut port, Some(told), &raw mut notifier)
        };
        if root == 0 {
            // SAFETY: it comes from the box above, and was not taken.
            drop(unsafe { Box::from_raw(to) });
            return None;
        }
        let queue = DispatchQueue::new(
            "io.github.dogusp.AsyaDrive.sleep",
            DispatchQueueAttr::SERIAL,
        );
        // SAFETY: nobody calls before the port has a queue, so `to` is only read here; and the port is the one that
        // was just given.
        unsafe {
            let _ = (*to).root.set(root);
            IONotificationPort::set_dispatch_queue(port, Some(&queue));
        }
        Some(Self {
            root,
            port,
            notifier,
            queue,
            to,
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: all of them are what the registration gave, and are given back once, in Apple's order. No call
        // comes to a port that is gone, and one that is under way is over once the queue did something else:
        // then nobody has `to` any more, which comes from a box.
        unsafe {
            IODeregisterForSystemPower(&raw mut self.notifier);
            IOServiceClose(self.root);
            IONotificationPort::destroy(self.port);
            self.queue.exec_sync(|| {});
            drop(Box::from_raw(self.to));
        }
    }
}

/// macOS calls this, on the registration's queue.
unsafe extern "C-unwind" fn told(
    to: *mut c_void,
    _: io_service_t,
    what: u32,
    argument: *mut c_void,
) {
    // SAFETY: it is what was registered, and lives for as long as this may be called.
    let to = unsafe { &*to.cast::<To>() };
    match what {
        WILL_SLEEP => to.teller.going_to_sleep(LONGEST_DELAY),
        HAS_POWERED_ON => return to.teller.woke(),
        // Nothing of ours keeps the computer awake.
        CAN_SLEEP => {}
        _ => return,
    }
    if let Some(&root) = to.root.get() {
        IOAllowPowerChange(root, argument.addr().cast_signed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn macos_takes_the_registration_and_its_calls_are_told() {
        let (monitor, mut events) = SleepMonitor::start();
        assert_eq!(*monitor.availability().borrow(), Availability::Available);
        drop(monitor);
        assert!(events.recv().await.is_none());

        let Relay {
            teller,
            events: mut heard,
            forward: _forward,
            holds: _holds,
        } = relay();
        // Without a registration no leave is given to anybody.
        let to = Box::into_raw(Box::new(To {
            teller,
            root: OnceLock::new(),
        }));
        for what in [CAN_SLEEP, WILL_SLEEP, 0xE000_0320, HAS_POWERED_ON] {
            // SAFETY: as macOS calls it.
            unsafe { told(to.cast(), 0, what, ptr::null_mut()) };
        }
        let first = heard.recv().await;
        assert!(
            matches!(first, Some(SleepEvent::GoingToSleep(_))),
            "{first:?}"
        );
        assert!(matches!(heard.recv().await, Some(SleepEvent::Woke)));
        // SAFETY: it comes from the box above.
        drop(unsafe { Box::from_raw(to) });
        assert!(heard.recv().await.is_none());
    }
}
