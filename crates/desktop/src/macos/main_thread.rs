//! The first thread of the program, which is macOS' own: what is drawn, and what the user does with it, goes there.
#![allow(
    unsafe_code,
    reason = "`define_class` for what macOS asks before it ends the program"
)]

use std::{cell::Cell, panic, thread};

use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSEvent, NSEventModifierFlags, NSEventType,
};
use objc2_foundation::NSPoint;
use tokio::sync::Notify;

/// The user opened the app while this program ran, and nobody took that up yet.
static OPENED: Notify = Notify::const_new();

/// Waits until the user opens the app, in the Finder or anywhere else, and macOS asks this program to do it.
///
/// This program is in the app and has an icon in the menu bar, so for macOS the app runs as soon as it does. Then macOS
/// starts nothing, and only says this.
pub(super) async fn app_opened() {
    OPENED.notified().await;
}

thread_local! {
    /// Whether macOS asked for the end, and waits for the answer; only the first thread is asked.
    static WAITS: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    // SAFETY: `NSObject` asks nothing of what is made from it, and this has no `Drop` of its own.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AsyaDriveApplicationDelegate"]
    #[ivars = Box<dyn Fn()>]
    struct Delegate;

    // SAFETY: `NSObjectProtocol` asks for nothing more.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: it has the shape that Apple's header gives it.
    unsafe impl NSApplicationDelegate for Delegate {
        // The user logs out, or something else asks the program to quit. macOS would end it here and now.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            WAITS.set(true);
            (self.ivars())();
            NSApplicationTerminateReply::TerminateLater
        }

        // The user opened the app. `false`: AppKit has nothing to do for it.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _: &NSApplication, _: bool) -> bool {
            OPENED.notify_one();
            false
        }
    }
);

/// Does `work` on another thread and gives what it returns, while this one, the program's first, is there for macOS.
/// `quit` is called when macOS wants the program to end, on this thread: `work` is then to return soon.
///
/// # Panics
///
/// When it is not called on the program's first thread; and when `work` did.
#[allow(clippy::expect_used, reason = "documented")]
pub fn on_a_thread_beside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    quit: impl Fn() + 'static,
) -> T {
    let main = MainThreadMarker::new().expect("this is not the program's first thread");
    let application = NSApplication::sharedApplication(main);
    // No place in the Dock and no menu of its own.
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::new(Box::new(quit), main);
    application.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let worker = thread::Builder::new()
        .name("asya-drived-main".to_owned())
        .spawn(move || {
            // Also when `work` panics: the first thread is not left waiting.
            let _over = Over;
            work()
        })
        .expect("the system gives no thread");
    application.run();
    let result = worker.join();
    application.setDelegate(None);
    result.unwrap_or_else(|panicked| panic::resume_unwind(panicked))
}

/// Ends the first thread's waiting when it is dropped.
struct Over;

impl Drop for Over {
    fn drop(&mut self) {
        DispatchQueue::main().exec_async(|| {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            let application = NSApplication::sharedApplication(main);
            if WAITS.take() {
                // macOS ends the program with this: everything of ours is over.
                application.replyToApplicationShouldTerminate(true);
            }
            application.stop(None);
            // It stops only once there was something to do.
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined,
                NSPoint::ZERO,
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                0,
                0,
                0,
            );
            if let Some(event) = event {
                application.postEvent_atStart(&event, true);
            }
        });
    }
}

impl Delegate {
    fn new(quit: Box<dyn Fn()>, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(quit);
        // SAFETY: it is `NSObject`'s own `init`.
        unsafe { msg_send![super(this), init] }
    }
}
