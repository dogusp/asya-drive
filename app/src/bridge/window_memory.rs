//! `WindowMemory`, the `QObject` that gives the window the size and state it opens with and
//! hears about every change of them (DESIGN §4.1). The decisions are [`crate::window_state`]'s:
//! what is read, how it is fitted to the screen, which sizes are kept; `main` writes the file
//! when the window closes ([`crate::window_state::save_current`]).

use std::pin::Pin;

use cxx_qt::CxxQtType as _;

use crate::window_state::{self, Size, Visibility, WindowState};

#[cxx_qt::bridge]
pub(crate) mod qobject {
    extern "RustQt" {
        /// The window's remembered size. One per window, created by `App.qml`.
        #[qobject]
        #[qml_element]
        #[qproperty(i32, width, READ, NOTIFY)]
        #[qproperty(i32, height, READ, NOTIFY)]
        #[qproperty(bool, maximized, READ, CONSTANT)]
        #[qproperty(bool, desktop_bar, cxx_name = "desktopBar", READ, NOTIFY)]
        #[qproperty(
            bool,
            desktop_bar_offered,
            cxx_name = "desktopBarOffered",
            READ,
            CONSTANT
        )]
        #[qproperty(bool, sidebar_hidden, cxx_name = "sidebarHidden", READ, NOTIFY)]
        #[qproperty(bool, composited, READ, NOTIFY)]
        #[qproperty(i32, system_frame, cxx_name = "systemFrame", READ, CONSTANT)]
        type WindowMemory = super::WindowMemoryRust;

        /// The window's size (logical pixels) or visibility (`Window.visibility`) changed.
        #[qinvokable]
        fn report(self: &WindowMemory, width: i32, height: i32, visibility: i32);

        /// The window moved to another screen (`Window.screen` changed): until the user resizes
        /// it, the remembered size is fitted to that screen again, and `width` and `height`
        /// change when that gives another size.
        #[qinvokable]
        #[cxx_name = "screenChanged"]
        fn screen_changed(self: Pin<&mut WindowMemory>);

        /// The window's first frame has been shown: a size reported from now on is the user's
        /// (before it, the window system's, as it maps the window).
        #[qinvokable]
        fn shown(self: &WindowMemory);

        /// Settings: the desktop is to draw the title bar, or the window.
        #[qinvokable]
        #[cxx_name = "useDesktopBar"]
        fn use_desktop_bar(self: Pin<&mut WindowMemory>, desktop: bool);

        /// The sidebar is to be hidden, or shown again.
        #[qinvokable]
        #[cxx_name = "hideSidebar"]
        fn hide_sidebar(self: Pin<&mut WindowMemory>, hidden: bool);

        /// Asks again whether what is see-through shows what lies behind the window: on X11 a
        /// compositor can start or end at any time.
        #[qinvokable]
        #[cxx_name = "lookForCompositor"]
        fn look_for_compositor(self: Pin<&mut WindowMemory>);

        /// The title bar's empty space was clicked twice: does what the system has for that, and
        /// says whether it has anything.
        #[qinvokable]
        #[cxx_name = "titleDoubleClicked"]
        fn title_double_clicked(self: &WindowMemory) -> bool;
    }

    impl cxx_qt::Initialize for WindowMemory {}
}

/// The Rust side of `WindowMemory`: what the window opens with.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a property of its own; they are no states of one thing"
)]
pub struct WindowMemoryRust {
    width: i32,
    height: i32,
    maximized: bool,
    /// The desktop draws the title bar: the user wants it, and the desktop can.
    desktop_bar: bool,
    /// The desktop can draw it.
    desktop_bar_offered: bool,
    sidebar_hidden: bool,
    /// See-through parts of the window show what is behind it.
    composited: bool,
    /// The window's flags where the system draws its frame, 0 where the window does.
    system_frame: i32,
}

impl Default for WindowMemoryRust {
    fn default() -> Self {
        Self::from(&WindowState::default())
    }
}

impl From<&WindowState> for WindowMemoryRust {
    fn from(state: &WindowState) -> Self {
        Self {
            width: side(state.size.width),
            height: side(state.size.height),
            maximized: state.maximized,
            desktop_bar: state.desktop_bar,
            desktop_bar_offered: false,
            sidebar_hidden: state.sidebar_hidden,
            composited: true,
            system_frame: 0,
        }
    }
}

fn side(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// A screen's available area as a [`Size`]; `None` when it is empty: Qt's placeholder screen,
/// which stands in while a Wayland compositor has no output (as when Qt reconnects to a
/// compositor that restarted), is no screen to fit the window to.
fn size((width, height): (i32, i32)) -> Option<Size> {
    Some(Size {
        width: u32::try_from(width).ok().filter(|width| *width > 0)?,
        height: u32::try_from(height).ok().filter(|height| *height > 0)?,
    })
}

impl cxx_qt::Initialize for qobject::WindowMemory {
    /// Reads what was remembered, fits it to the largest available area among the screens (the
    /// screen the window will open on is not known before it is shown; it is refitted once it
    /// is, see `screenChanged`) and starts following the window.
    fn initialize(mut self: Pin<&mut Self>) {
        let remembered = window_state::home()
            .map(|home| window_state::load(&home))
            .unwrap_or_default();
        let screen = super::window_system::largest_available_size().and_then(size);
        let opened = window_state::fit(remembered.size, screen);
        tracing::info!(
            width = opened.width,
            height = opened.height,
            remembered_width = remembered.size.width,
            remembered_height = remembered.size.height,
            maximized = remembered.maximized,
            "the window opens with its remembered size"
        );
        let offered = super::window_system::desktop_draws_title_bars();
        *self.as_mut().rust_mut() = WindowMemoryRust {
            width: side(opened.width),
            // Qt adds this again as it creates the window, which would grow at every start.
            height: side(opened.height) - super::window_system::system_frame_growth(),
            maximized: remembered.maximized,
            desktop_bar: remembered.desktop_bar && offered,
            desktop_bar_offered: offered,
            sidebar_hidden: remembered.sidebar_hidden,
            composited: super::window_system::composited(),
            system_frame: super::window_system::system_frame(),
        };
        window_state::begin(remembered, opened);
    }
}

impl qobject::WindowMemory {
    #[allow(
        clippy::unused_self,
        reason = "an invokable is called on its object; what it hears is the window's, not the object's"
    )]
    fn report(&self, width: i32, height: i32, visibility: i32) {
        tracing::debug!(
            width,
            height,
            visibility,
            "the window system reports the window"
        );
        window_state::report(width, height, Visibility::from_qt(visibility));
    }

    #[allow(
        clippy::unused_self,
        reason = "an invokable is called on its object; what it hears is the window's, not the object's"
    )]
    fn shown(&self) {
        tracing::debug!("the window's first frame is shown");
        window_state::shown();
    }

    fn use_desktop_bar(mut self: Pin<&mut Self>, desktop: bool) {
        if self.desktop_bar == desktop || !self.desktop_bar_offered {
            return;
        }
        window_state::use_desktop_bar(desktop);
        self.as_mut().rust_mut().desktop_bar = desktop;
        self.as_mut().desktop_bar_changed();
    }

    fn hide_sidebar(mut self: Pin<&mut Self>, hidden: bool) {
        if self.sidebar_hidden == hidden {
            return;
        }
        window_state::hide_sidebar(hidden);
        self.as_mut().rust_mut().sidebar_hidden = hidden;
        self.as_mut().sidebar_hidden_changed();
    }

    fn look_for_compositor(mut self: Pin<&mut Self>) {
        let composited = super::window_system::composited();
        if self.composited == composited {
            return;
        }
        tracing::debug!(composited, "a compositor started or ended");
        self.as_mut().rust_mut().composited = composited;
        self.as_mut().composited_changed();
    }

    #[allow(
        clippy::unused_self,
        reason = "an invokable is called on its object; the window is the one that is attached"
    )]
    fn title_double_clicked(&self) -> bool {
        super::window_system::title_double_clicked()
    }

    fn screen_changed(mut self: Pin<&mut Self>) {
        let available = super::window_system::window_screen_available_size().and_then(size);
        if let Some(fitted) = window_state::refit(available) {
            tracing::debug!(
                width = fitted.width,
                height = fitted.height,
                "the window's remembered size was fitted to its new screen"
            );
            {
                let mut rust = self.as_mut().rust_mut();
                rust.width = side(fitted.width);
                rust.height = side(fitted.height);
            }
            self.as_mut().width_changed();
            self.as_mut().height_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_screen_is_no_screen_to_fit_to() {
        assert_eq!(size((0, 0)), None);
        assert_eq!(size((1280, 0)), None);
        assert_eq!(size((-1, 800)), None);
        assert_eq!(
            size((1280, 800)),
            Some(Size {
                width: 1280,
                height: 800
            })
        );
    }
}
