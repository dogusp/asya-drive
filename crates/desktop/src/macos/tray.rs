//! An item in the menu bar, and its menu. A click opens the menu, as on a Mac it does for every such item; opening
//! the window is its first command.
//!
//! macOS lets only the program's first thread draw, so everything here is handed to it: the item is there only while
//! that thread is in [`on_a_thread_beside`](crate::main_thread::on_a_thread_beside).
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt, ptr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use dispatch2::DispatchQueue;
use objc2::{
    AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, runtime::NSObject, sel,
};
use objc2_app_kit::{
    NSAccessibility as _, NSApplication, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage, NSMenu,
    NSMenuItem, NSSquareStatusItemLength, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSSize, NSString};
use tokio::sync::{mpsc, watch};

use crate::{
    Availability, Unavailable,
    tray::{
        TrayCommand, TrayEvent, TrayIcon, TrayState, icon,
        menu::{Item, Kind, Menu},
    },
};

/// How many commands wait for the daemon.
const QUEUE: usize = 16;
/// The icon's width and height, in points; it is drawn for screens of one and of two pixels a point.
const SIDE: u8 = 16;

/// The item in the menu bar, shown until this is dropped.
pub struct Tray {
    number: u64,
    shared: Arc<Shared>,
    availability: watch::Receiver<Availability>,
}

impl fmt::Debug for Tray {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tray")
    }
}

/// What both threads have.
struct Shared {
    shown: Mutex<Shown>,
    events: mpsc::Sender<TrayEvent>,
}

struct Shown {
    state: TrayState,
    menu: Menu,
}

impl Shared {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Tray {
    /// Shows the item. A command that finds the receiver full is dropped.
    #[must_use]
    pub fn start(state: TrayState) -> (Self, mpsc::Receiver<TrayEvent>) {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let (events, receiver) = mpsc::channel(QUEUE);
        let (availability, seen) = watch::channel(Availability::Starting);
        let mut menu = Menu::default();
        menu.set(&state);
        let shared = Arc::new(Shared {
            shown: Mutex::new(Shown { state, menu }),
            events,
        });
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        let theirs = Arc::clone(&shared);
        on_main(move |main| {
            let bar = Bar::new(theirs, main);
            let there = bar.show(main);
            BARS.with_borrow_mut(|bars| bars.insert(number, bar));
            availability.send_replace(if there {
                Availability::Available
            } else {
                Availability::Unavailable(Unavailable::Missing {
                    service: "the menu bar",
                })
            });
        });
        let tray = Self {
            number,
            shared,
            availability: seen,
        };
        (tray, receiver)
    }

    /// Shows `state` from now on.
    pub fn update(&self, state: TrayState) {
        {
            let mut shown = self.shared.shown();
            if shown.state == state {
                return;
            }
            shown.menu.set(&state);
            shown.state = state;
        }
        let number = self.number;
        on_main(move |main| {
            BARS.with_borrow(|bars| bars.get(&number).map(|bar| bar.show(main)));
        });
    }

    /// Whether the menu bar took the item.
    #[must_use]
    pub fn availability(&self) -> watch::Receiver<Availability> {
        self.availability.clone()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let number = self.number;
        on_main(move |_| {
            let bar = BARS.with_borrow_mut(|bars| bars.remove(&number));
            // Not within the borrow: macOS may call back.
            drop(bar);
        });
    }
}

/// Has the first thread do `work`, after all that it was given before.
fn on_main(work: impl FnOnce(MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        if let Some(main) = MainThreadMarker::new() {
            work(main);
        }
    });
}

thread_local! {
    /// What is in the menu bar; only the first thread has any.
    static BARS: RefCell<HashMap<u64, Bar>> = RefCell::default();
}

/// One item, on the first thread.
struct Bar {
    shared: Arc<Shared>,
    item: Retained<NSStatusItem>,
    /// The menu's items do not keep it.
    target: Retained<Target>,
}

impl Drop for Bar {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

impl Bar {
    fn new(shared: Arc<Shared>, main: MainThreadMarker) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        Self {
            target: Target::new(Arc::clone(&shared), main),
            shared,
            item,
        }
    }

    /// Shows what is to be seen now; whether there is anything to show it on.
    fn show(&self, main: MainThreadMarker) -> bool {
        let (icon, words, items) = {
            let shown = self.shared.shown();
            let words = format!("Asya Drive, {}", shown.state.summary.to_text(100));
            (shown.state.icon, words, shown.menu.items.clone())
        };
        self.item.setMenu(Some(&menu(&items, &self.target, main)));
        let Some(button) = self.item.button(main) else {
            return false;
        };
        let words = NSString::from_str(&words);
        button.setImage(image(icon).as_deref());
        button.setToolTip(Some(&words));
        button.setAccessibilityLabel(Some(&words));
        true
    }
}

define_class!(
    // SAFETY: `NSObject` asks nothing of what is made from it, and this has no `Drop` of its own.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AsyaDriveTrayTarget"]
    #[ivars = Arc<Shared>]
    struct Target;

    impl Target {
        // SAFETY: a menu gives the item that was chosen.
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let shared = self.ivars();
            // As the menu is now: what was seen, or nothing.
            let id = i32::try_from(item.tag()).unwrap_or(-1);
            let command = shared.shown().menu.command(id);
            if let Some(command) = command {
                let event = TrayEvent {
                    command,
                    token: None,
                };
                if shared.events.try_send(event).is_err() {
                    tracing::warn!("nobody takes what was chosen in the tray");
                }
            }
        }
    }
);

impl Target {
    fn new(shared: Arc<Shared>, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(shared);
        // SAFETY: it is `NSObject`'s own `init`.
        unsafe { msg_send![super(this), init] }
    }
}

fn menu(items: &[Item], target: &Target, main: MainThreadMarker) -> Retained<NSMenu> {
    let menu = NSMenu::new(main);
    // What cannot be chosen is said here, not asked of the target.
    menu.setAutoenablesItems(false);
    for item in items {
        let (label, can_be_chosen) = match &item.kind {
            Kind::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(main));
                continue;
            }
            Kind::Heading(label) => (label, false),
            Kind::Command(label, _) => (label, true),
        };
        // SAFETY: `choose:` takes the item that was chosen, and the target is one that has it.
        let line = unsafe {
            let line = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(main),
                &NSString::from_str(label),
                Some(sel!(choose:)),
                &NSString::new(),
            );
            line.setTarget(Some(target));
            line
        };
        line.setTag(isize::try_from(item.id).unwrap_or(0));
        line.setEnabled(can_be_chosen);
        menu.addItem(&line);
    }
    menu
}

/// The icon. macOS takes its shape alone, and gives it the colour that the menu bar needs.
fn image(which: TrayIcon) -> Option<Retained<NSImage>> {
    let side = f64::from(SIDE);
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(side, side));
    for size in [SIDE, SIDE * 2] {
        let (_, _, pixels) = icon::draw(which, size);
        let wide = isize::from(size);
        // SAFETY: without planes of ours it makes its own, of four times eight bits a pixel; the name is Apple's own.
        let picture = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                ptr::null_mut(),
                wide,
                wide,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                wide * 4,
                32,
            )
        }?;
        // Black, and as opaque as the pixel: from ARGB to RGBA.
        let shape: Vec<u8> = pixels
            .chunks(4)
            .flat_map(|pixel| [0, 0, 0, pixel[0]])
            .collect();
        let data = picture.bitmapData();
        if data.is_null() {
            return None;
        }
        // SAFETY: it holds as many bytes as were asked for above, and `shape` has as many.
        unsafe { ptr::copy_nonoverlapping(shape.as_ptr(), data, shape.len()) };
        picture.setSize(NSSize::new(side, side));
        image.addRepresentation(&picture);
    }
    image.setTemplate(true);
    Some(image)
}

/// What only the first thread can check, which `cargo test` keeps for itself: `tests/tray_macos.rs` calls it there.
#[doc(hidden)]
#[allow(clippy::unwrap_used, reason = "a check for tests")]
pub fn check_menu_and_icons(state: &TrayState) {
    let main = MainThreadMarker::new().unwrap();
    // A menu hands what was chosen to the application, which a program has before it has a menu.
    let _application = NSApplication::sharedApplication(main);
    let (events, mut commands) = mpsc::channel(QUEUE);
    let mut designed = Menu::default();
    designed.set(state);
    let items = designed.items.clone();
    let shared = Arc::new(Shared {
        shown: Mutex::new(Shown {
            state: state.clone(),
            menu: designed,
        }),
        events,
    });
    let target = Target::new(Arc::clone(&shared), main);
    let menu = menu(&items, &target, main);
    assert_eq!(menu.numberOfItems(), isize::try_from(items.len()).unwrap());
    for (place, item) in items.iter().enumerate() {
        let line = menu.itemAtIndex(isize::try_from(place).unwrap()).unwrap();
        match &item.kind {
            Kind::Separator => assert!(line.isSeparatorItem()),
            Kind::Heading(label) => {
                assert_eq!(
                    (line.title().to_string(), line.isEnabled()),
                    (label.clone(), false)
                );
            }
            Kind::Command(label, command) => {
                assert_eq!(
                    (line.title().to_string(), line.isEnabled()),
                    (label.clone(), true)
                );
                menu.performActionForItemAtIndex(isize::try_from(place).unwrap());
                assert_eq!(&commands.try_recv().unwrap().command, command);
            }
        }
    }
    // What the menu showed and is no longer there does nothing.
    let pause = items
        .iter()
        .position(|item| matches!(&item.kind, Kind::Command(_, TrayCommand::Pause)));
    let mut paused = state.clone();
    paused.paused = true;
    shared.shown().menu.set(&paused);
    menu.performActionForItemAtIndex(isize::try_from(pause.unwrap()).unwrap());
    assert!(commands.try_recv().is_err());

    for which in [
        TrayIcon::Idle,
        TrayIcon::Syncing,
        TrayIcon::Paused,
        TrayIcon::Attention,
    ] {
        let image = image(which).unwrap();
        assert!(image.isTemplate() && image.isValid());
        assert_eq!(image.representations().len(), 2);
    }
}
