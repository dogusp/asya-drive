//! An icon in the notification area, and its menu. Both need a window, which is never shown, and a thread that waits
//! for what Windows tells it.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    cell::Cell,
    fmt,
    mem::size_of,
    ptr,
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

use tokio::sync::{mpsc, watch};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{CreateBitmap, DeleteObject},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW,
            GetSystemMetrics, GetWindowLongPtrW, HICON, HMENU, ICONINFO, MF_GRAYED, MF_SEPARATOR,
            MF_STRING, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
            SM_CXSMICON, SetForegroundWindow, SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD,
            TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CONTEXTMENU, WM_NCDESTROY, WM_NULL,
            WNDCLASSW,
        },
    },
};

use crate::{
    Availability, Unavailable,
    tray::{
        TrayCommand, TrayEvent, TrayIcon, TrayState, icon,
        menu::{Item, Kind, Menu},
    },
};

const SERVICE: &str = "the notification area";
const CLASS: &str = "AsyaDriveTray";
/// How many commands wait for the daemon.
const QUEUE: usize = 16;
/// The icon's number; the window has no other.
const ICON: u32 = 1;

/// What the notification area tells of the icon.
const FROM_ICON: u32 = WM_APP + 1;
/// There is a new state to show.
const NEW_STATE: u32 = WM_APP + 2;
/// The icon is to go.
const LEAVE: u32 = WM_APP + 3;
/// The icon was chosen with the keyboard: `NIN_KEYSELECT`, for which there is no declaration.
const CHOSEN_BY_KEY: u32 = NIN_SELECT | 1;

/// The tray icon, shown until this is dropped.
pub struct Tray {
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
    window: Place,
}

/// Where the window is: only once it is there may it be told anything.
#[derive(Clone, Copy)]
enum Place {
    NotYet,
    At(isize),
    /// The tray was dropped, or the window is gone.
    Over,
}

impl Shared {
    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, command: TrayCommand) {
        let event = TrayEvent {
            command,
            token: None,
        };
        if self.events.try_send(event).is_err() {
            tracing::warn!("nobody takes what was chosen in the tray");
        }
    }
}

impl Tray {
    /// Shows the icon as soon as there is a taskbar, and again when a new one appears. A command that finds the
    /// receiver full is dropped.
    #[must_use]
    pub fn start(state: TrayState) -> (Self, mpsc::Receiver<TrayEvent>) {
        let (events, receiver) = mpsc::channel(QUEUE);
        let (availability, seen) = watch::channel(Availability::Starting);
        let mut menu = Menu::default();
        menu.set(&state);
        let shared = Arc::new(Shared {
            shown: Mutex::new(Shown {
                state,
                menu,
                window: Place::NotYet,
            }),
            events,
        });
        let theirs = Arc::clone(&shared);
        let thread = thread::Builder::new().name("asya-drived-tray".to_owned());
        if let Err(error) = thread.spawn(move || keep(&theirs, availability)) {
            tracing::warn!(%error, "the tray has no thread");
        }
        let tray = Self {
            shared,
            availability: seen,
        };
        (tray, receiver)
    }

    /// Shows `state` from now on.
    pub fn update(&self, state: TrayState) {
        let mut shown = self.shared.shown();
        if shown.state == state {
            return;
        }
        shown.menu.set(&state);
        shown.state = state;
        tell(shown.window, NEW_STATE);
    }

    /// Whether there is a notification area that took the icon.
    #[must_use]
    pub fn availability(&self) -> watch::Receiver<Availability> {
        self.availability.clone()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let mut shown = self.shared.shown();
        tell(shown.window, LEAVE);
        shown.window = Place::Over;
    }
}

/// Called with the lock held, so that the window is there.
fn tell(window: Place, what: u32) {
    if let Place::At(window) = window {
        // SAFETY: the window is there; the message holds nothing.
        unsafe { PostMessageW(window as HWND, what, 0, 0) };
    }
}

/// What the window has. Its procedure may run again within itself, while the menu is open: nothing here is borrowed
/// over a call of Windows'.
struct Window {
    shared: Arc<Shared>,
    availability: watch::Sender<Availability>,
    /// What Windows sends to every window when there is a new taskbar.
    new_taskbar: u32,
    icon: Cell<Drawn>,
}

#[derive(Clone, Copy)]
struct Drawn {
    of: Option<TrayIcon>,
    handle: HICON,
}

/// The tray's thread.
fn keep(shared: &Arc<Shared>, availability: watch::Sender<Availability>) {
    let class = named(CLASS);
    // SAFETY: the name ends with a zero.
    let new_taskbar = unsafe { RegisterWindowMessageW(named("TaskbarCreated").as_ptr()) };
    let window = Rc::new(Window {
        shared: Arc::clone(shared),
        availability,
        new_taskbar,
        icon: Cell::new(Drawn {
            of: None,
            handle: ptr::null_mut(),
        }),
    });
    // SAFETY: the class and the window belong to this program and this thread; the names end with a zero; a class that
    // is there already is the same one. The window has a share of `window` until its last message.
    let handle = unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let kind = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const kind);
        // Not a window for messages alone: those do not hear of a new taskbar.
        let handle = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if handle.is_null() {
            window.publish(false);
            return;
        }
        SetWindowLongPtrW(
            handle,
            GWLP_USERDATA,
            Rc::into_raw(Rc::clone(&window)) as isize,
        );
        handle
    };
    {
        let mut shown = shared.shown();
        if matches!(shown.window, Place::Over) {
            // Dropped before there was a window.
            tell(Place::At(handle as isize), LEAVE);
        } else {
            shown.window = Place::At(handle as isize);
        }
    }
    window.add(handle);
    let mut message = windows_sys::Win32::UI::WindowsAndMessaging::MSG::default();
    // SAFETY: `message` is one, for this thread's windows. Zero is the end, below it is an error.
    unsafe {
        while GetMessageW(&raw mut message, ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&raw const message);
        }
    }
}

/// Windows calls this for our window, on its thread.
unsafe extern "system" fn procedure(
    handle: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    // SAFETY: it is what `keep` wrote there, or nothing yet; the window's share is given back with the last message
    // alone. This call has one of its own: the window may go while its menu is open, which is within a call.
    let window = unsafe {
        let kept = GetWindowLongPtrW(handle, GWLP_USERDATA) as *const Window;
        (!kept.is_null()).then(|| {
            Rc::increment_strong_count(kept);
            Rc::from_raw(kept)
        })
    };
    if let Some(window) = window {
        match message {
            FROM_ICON => {
                // The lower half is what happened, in the version that was asked for.
                match u32::try_from(long & 0xFFFF).unwrap_or(0) {
                    NIN_SELECT | CHOSEN_BY_KEY => window.shared.send(TrayCommand::OpenWindow),
                    WM_CONTEXTMENU => window.menu(handle, point(wide)),
                    _ => {}
                }
                return 0;
            }
            NEW_STATE => {
                window.notify(handle, NIM_MODIFY);
                return 0;
            }
            LEAVE => {
                // SAFETY: it is our own window, on its own thread.
                unsafe { DestroyWindow(handle) };
                return 0;
            }
            WM_NCDESTROY => {
                window.shared.shown().window = Place::Over;
                window.notify(handle, NIM_DELETE);
                // SAFETY: the last message a window gets: its share is given back once, and this thread has no other
                // window.
                unsafe {
                    let kept = SetWindowLongPtrW(handle, GWLP_USERDATA, 0) as *const Window;
                    Rc::decrement_strong_count(kept);
                    PostQuitMessage(0);
                }
                return 0;
            }
            other if other == window.new_taskbar && other != 0 => {
                window.add(handle);
                return 0;
            }
            _ => {}
        }
    }
    // SAFETY: what we do not handle is Windows' to handle.
    unsafe { DefWindowProcW(handle, message, wide, long) }
}

/// Where the user pressed, from two numbers of 16 bits; left of or above the first screen they are below zero.
fn point(wide: WPARAM) -> POINT {
    let half = |shift: u32| {
        let half = u16::try_from((wide >> shift) & 0xFFFF).unwrap_or(0);
        i32::from(half.cast_signed())
    };
    POINT {
        x: half(0),
        y: half(16),
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: it is ours, or none, and nobody shows it any more.
        unsafe { DestroyIcon(self.icon.get().handle) };
    }
}

impl Window {
    /// Puts the icon there.
    fn add(&self, handle: HWND) {
        let there = self.notify(handle, NIM_ADD) && self.notify(handle, NIM_SETVERSION);
        self.publish(there);
    }

    fn publish(&self, there: bool) {
        let new = if there {
            Availability::Available
        } else {
            tracing::info!("no taskbar takes the icon");
            Availability::Unavailable(Unavailable::Missing { service: SERVICE })
        };
        self.availability.send_if_modified(|old| {
            let changed = *old != new;
            *old = new;
            changed
        });
    }

    /// Tells the notification area `what`, with what is to be seen now.
    fn notify(&self, handle: HWND, what: u32) -> bool {
        let (icon, tip) = {
            let shown = self.shared.shown();
            (shown.state.icon, tip(&shown.state))
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
            hWnd: handle,
            uID: ICON,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: FROM_ICON,
            hIcon: self.icon(icon),
            szTip: tip,
            ..NOTIFYICONDATAW::default()
        };
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: the structure's size is in it, and the window and the icon are there.
        unsafe { Shell_NotifyIconW(what, &raw const data) != 0 }
    }

    /// The icon, drawn anew when it is another one.
    fn icon(&self, icon: TrayIcon) -> HICON {
        let before = self.icon.get();
        if before.of == Some(icon) {
            return before.handle;
        }
        let Some(handle) = draw(icon) else {
            return before.handle;
        };
        self.icon.set(Drawn {
            of: Some(icon),
            handle,
        });
        // SAFETY: it is ours or none, and the notification area has a copy of its own.
        unsafe { DestroyIcon(before.handle) };
        handle
    }

    /// Shows the menu at `at`, and does what is chosen there.
    fn menu(&self, handle: HWND, at: POINT) {
        let items = self.shared.shown().menu.items.clone();
        let Some(menu) = OpenMenu::new(&items) else {
            return;
        };
        // SAFETY: the window and the menu are there. Only the menu of a window in front closes when the user presses
        // elsewhere, and only with a message after it does it do so the second time (as Microsoft describes).
        let chosen = unsafe {
            SetForegroundWindow(handle);
            let chosen = TrackPopupMenuEx(
                menu.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                handle,
                ptr::null(),
            );
            PostMessageW(handle, WM_NULL, 0, 0);
            chosen
        };
        // As the menu is now: what was seen, or nothing.
        let command = self.shared.shown().menu.command(chosen);
        if let Some(command) = command {
            self.shared.send(command);
        }
    }
}

/// A menu of Windows', until it is dropped.
struct OpenMenu(HMENU);

impl OpenMenu {
    fn new(items: &[Item]) -> Option<Self> {
        // SAFETY: it asks for nothing.
        let menu = Self(unsafe { CreatePopupMenu() });
        if menu.0.is_null() {
            return None;
        }
        for item in items {
            let (flags, label) = match &item.kind {
                Kind::Separator => (MF_SEPARATOR, String::new()),
                Kind::Heading(label) => (MF_STRING | MF_GRAYED, escaped(label)),
                Kind::Command(label, _) => (MF_STRING, escaped(label)),
            };
            let label = named(&label);
            let id = usize::try_from(item.id).ok()?;
            // SAFETY: the menu is ours, and the label ends with a zero.
            if unsafe { AppendMenuW(menu.0, flags, id, label.as_ptr()) } == 0 {
                return None;
            }
        }
        Some(menu)
    }
}

impl Drop for OpenMenu {
    fn drop(&mut self) {
        // SAFETY: it is ours, and closed.
        unsafe { DestroyMenu(self.0) };
    }
}

/// One `&` marks a shortcut's letter there, so each is written twice; what follows a tab would stand at the right.
fn escaped(label: &str) -> String {
    label.replace('&', "&&").replace('\t', " ")
}

fn named(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// What is said of the icon: the name and the state, cut between two characters, with a zero at the end.
fn tip(state: &TrayState) -> [u16; 128] {
    let mut tip = [0; 128];
    let text = format!("Asya Drive\n{}", state.summary.to_text(100));
    let mut length = 0;
    for character in text.chars() {
        let end = length + character.len_utf16();
        if end >= tip.len() {
            break;
        }
        character.encode_utf16(&mut tip[length..end]);
        length = end;
    }
    tip
}

/// The icon in the size this computer's taskbar has.
fn draw(which: TrayIcon) -> Option<HICON> {
    // SAFETY: it only reads a number.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let (width, _, mut picture) = icon::draw(which, u8::try_from(size.clamp(16, 64)).unwrap_or(16));
    // From ARGB to BGRA; all three colours are one.
    for pixel in picture.as_chunks_mut::<4>().0 {
        pixel.reverse();
    }
    // The mask is not looked at where the pixels say how opaque they are; its rows end at a whole 16 bits.
    let mask =
        vec![0_u8; (usize::try_from(width).ok()?.div_ceil(16) * 2) * usize::try_from(width).ok()?];
    // SAFETY: both hold as many bytes as such a picture has; what is made is let go once, and the icon has copies.
    unsafe {
        let colour = CreateBitmap(width, width, 1, 32, picture.as_ptr().cast());
        let outline = CreateBitmap(width, width, 1, 1, mask.as_ptr().cast());
        let parts = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: outline,
            hbmColor: colour,
        };
        let icon = CreateIconIndirect(&raw const parts);
        DeleteObject(colour);
        DeleteObject(outline);
        (!icon.is_null()).then_some(icon)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuItemID, GetMenuState, GetMenuStringW, MF_BYPOSITION, SendMessageW,
    };

    use super::*;
    use crate::{Sentence, tray::TrayFolder};

    fn state(icon: TrayIcon, summary: &str) -> TrayState {
        TrayState {
            icon,
            summary: Sentence::from(summary),
            paused: false,
            folders: vec![TrayFolder {
                account: "a".to_owned(),
                name: "R&D".to_owned(),
            }],
        }
    }

    #[tokio::test]
    async fn the_icon_lives_as_long_as_the_tray() {
        let (tray, mut commands) = Tray::start(state(TrayIcon::Idle, "Up to date"));
        let mut availability = tray.availability();
        let known = availability.wait_for(|now| *now != Availability::Starting);
        // Whether there is a taskbar is the computer's own; that it is known is ours.
        let known = tokio::time::timeout(Duration::from_secs(60), known).await;
        drop(known.unwrap().unwrap());
        for icon in [TrayIcon::Syncing, TrayIcon::Paused, TrayIcon::Attention] {
            tray.update(state(icon, "Another"));
        }
        let Place::At(window) = tray.shared.shown().window else {
            panic!("there is no window");
        };
        for what in [NIN_SELECT, CHOSEN_BY_KEY] {
            // As the notification area tells it.
            let what = isize::try_from(what).unwrap();
            tokio::task::spawn_blocking(move || {
                // SAFETY: the window is there.
                unsafe { SendMessageW(window as HWND, FROM_ICON, 0, what) }
            })
            .await
            .unwrap();
            assert_eq!(
                commands.recv().await.unwrap().command,
                TrayCommand::OpenWindow
            );
        }
        drop(tray);
        // The thread ends, and the sender with it.
        let end = tokio::time::timeout(Duration::from_secs(60), commands.recv());
        assert!(end.await.unwrap().is_none());
        assert!(availability.changed().await.is_err());
    }

    #[tokio::test]
    async fn a_window_that_goes_during_a_call_keeps_what_the_call_needs() {
        let (tray, mut commands) = Tray::start(state(TrayIcon::Idle, "Up to date"));
        let mut availability = tray.availability();
        let known = availability.wait_for(|now| *now != Availability::Starting);
        drop(known.await.unwrap());
        let Place::At(window) = tray.shared.shown().window else {
            panic!("there is no window");
        };
        // SAFETY: the window is there. It destroys itself within this call, as while its menu is open.
        let gone = tokio::task::spawn_blocking(move || unsafe {
            SendMessageW(window as HWND, LEAVE, 0, 0)
        });
        gone.await.unwrap();
        // Nothing is told to a window that is gone.
        tray.update(state(TrayIcon::Paused, "Paused"));
        assert!(matches!(tray.shared.shown().window, Place::Over));
        drop(tray);
        assert!(commands.recv().await.is_none());
    }

    #[tokio::test]
    async fn one_that_is_dropped_at_once_leaves_nothing_behind() {
        let (tray, mut commands) = Tray::start(state(TrayIcon::Idle, "Up to date"));
        drop(tray);
        let end = tokio::time::timeout(Duration::from_secs(60), commands.recv());
        assert!(end.await.unwrap().is_none());
    }

    #[test]
    fn windows_has_the_menu_as_designed() {
        let mut designed = Menu::default();
        designed.set(&state(TrayIcon::Idle, "Up to date"));
        let menu = OpenMenu::new(&designed.items).unwrap();
        // SAFETY: the menu is there, and the text has the room that is said.
        unsafe {
            assert_eq!(GetMenuItemCount(menu.0), 8);
            let label = |place: u32| {
                let mut text = [0_u16; 128];
                let length = GetMenuStringW(menu.0, place, text.as_mut_ptr(), 128, MF_BYPOSITION);
                String::from_utf16_lossy(&text[..usize::try_from(length).unwrap()])
            };
            assert_eq!(label(1), "Up to date");
            assert_eq!(label(5), "Open \u{2068}R&&D\u{2069} folder");
            assert_ne!(GetMenuState(menu.0, 1, MF_BYPOSITION) & MF_GRAYED, 0);
            assert_eq!(GetMenuState(menu.0, 3, MF_BYPOSITION) & MF_GRAYED, 0);
            let id = GetMenuItemID(menu.0, 5).cast_signed();
            let open = Some(TrayCommand::OpenFolder("a".to_owned()));
            assert_eq!(designed.command(id), open);
        }
    }

    #[test]
    fn a_tip_ends_between_two_characters() {
        let said = tip(&state(TrayIcon::Idle, &"\u{1f600}".repeat(200)));
        assert_eq!(said[127], 0);
        let end = said.iter().position(|unit| *unit == 0).unwrap();
        let text = String::from_utf16(&said[..end]).unwrap();
        assert!(text.starts_with("Asya Drive\n\u{1f600}"), "{text}");
    }

    #[test]
    fn a_place_left_of_the_first_screen_is_below_zero() {
        let at = point(0x0010_FFF0);
        assert_eq!((at.x, at.y), (-16, 16));
    }
}
