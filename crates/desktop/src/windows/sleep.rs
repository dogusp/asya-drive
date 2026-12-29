//! Sleep and waking up as Windows tells them, by a call that needs no window.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::c_void,
    io, ptr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::sync::mpsc;
use windows_sys::Win32::{
    System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
        PowerUnregisterSuspendResumeNotification,
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
};

use crate::{
    Availability, Unavailable,
    relay::{Relay, Teller, fixed, relay},
    sleep::{SleepEvent, SleepMonitor},
    task::Background,
};

/// How long the sleep is delayed at most: Windows gives a program about two seconds, and then sleeps anyway.
pub const LONGEST_DELAY: Duration = Duration::from_secs(2);

/// What follows Windows' calls.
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
        let (registration, availability) = match Registration::new(teller) {
            Ok(registration) => (Some(registration), Availability::Available),
            Err(error) => {
                let reason = Unavailable::Refused {
                    service: "the computer's sleep",
                    error: error.to_string(),
                };
                (None, Availability::Unavailable(reason))
            }
        };
        let following = Following {
            _registration: registration,
            _forward: forward,
        };
        (Self::new(holds, fixed(availability), following), events)
    }
}

/// Whom Windows' calls are for; nobody any more once the monitor is gone.
type To = Mutex<Option<Arc<Teller>>>;

/// That Windows calls [`told`].
#[derive(Debug)]
struct Registration {
    handle: HPOWERNOTIFY,
    /// Never freed: Windows does not say that no call is under way when the registration was taken back. The
    /// daemon makes one.
    to: &'static To,
}

impl Registration {
    fn new(teller: Teller) -> io::Result<Self> {
        let to: &'static To = Box::leak(Box::new(Mutex::new(Some(Arc::new(teller)))));
        let parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(told),
            Context: ptr::from_ref(to).cast_mut().cast(),
        };
        let mut handle = ptr::null_mut();
        // SAFETY: with this flag the recipient is such a structure, which is read during the call alone; `told` has
        // the shape that is asked for, and `to` lives for ever.
        let failed = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                ptr::from_ref(&parameters).cast_mut().cast(),
                &raw mut handle,
            )
        };
        if failed == 0 {
            return Ok(Self {
                handle: handle as HPOWERNOTIFY,
                to,
            });
        }
        Err(io::Error::from_raw_os_error(failed.cast_signed()))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.to
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        // SAFETY: the handle is a registration that was not taken back.
        unsafe { PowerUnregisterSuspendResumeNotification(self.handle) };
    }
}

/// Windows calls this, and sleeps once it has returned.
unsafe extern "system" fn told(to: *const c_void, what: u32, _: *const c_void) -> u32 {
    // SAFETY: it is what was registered, which is never freed.
    let to = unsafe { &*to.cast::<To>() };
    // Not held while the daemon gets ready.
    let teller = to.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(teller) = teller {
        match what {
            PBT_APMSUSPEND => teller.going_to_sleep(LONGEST_DELAY),
            // This one comes with every waking up, the others only when somebody sits there.
            PBT_APMRESUMEAUTOMATIC => teller.woke(),
            _ => {}
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn windows_takes_the_registration_and_its_calls_are_told() {
        let (monitor, mut events) = SleepMonitor::start();
        assert_eq!(*monitor.availability().borrow(), Availability::Available);

        let Relay {
            teller,
            events: mut heard,
            forward: _forward,
            holds: _holds,
        } = relay();
        let registration = Registration::new(teller).unwrap();
        let to = ptr::from_ref(registration.to).cast();
        // SAFETY: as Windows calls it.
        let call = |what| unsafe { told(to, what, ptr::null()) };
        call(PBT_APMSUSPEND);
        call(PBT_APMRESUMEAUTOMATIC);
        let first = heard.recv().await;
        assert!(
            matches!(first, Some(SleepEvent::GoingToSleep(_))),
            "{first:?}"
        );
        assert!(matches!(heard.recv().await, Some(SleepEvent::Woke)));
        // A call that comes late finds nobody.
        drop(registration);
        // SAFETY: as Windows calls it; what `to` points to is never freed.
        unsafe { told(to, PBT_APMRESUMEAUTOMATIC, ptr::null()) };
        assert!(heard.recv().await.is_none());

        drop(monitor);
        assert!(events.recv().await.is_none());
    }
}
