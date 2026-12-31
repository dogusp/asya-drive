//! [`crate::window_frame`] for the C++ of Windows and macOS (`app/cpp/window_frame_*`).

use crate::window_frame::{self, ButtonEvent, ButtonLook};

#[cxx::bridge(namespace = "asya_drive")]
mod ffi {
    /// What Windows tells about the pointer and our maximise button.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FrameEvent {
        /// Over the button.
        Over,
        /// Anywhere else.
        Away,
        /// Pressed over it.
        Press,
        /// Let go over it.
        Release,
    }

    /// The button after an event.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct FrameButton {
        /// The pointer is over it.
        over: bool,
        /// It is held down.
        down: bool,
        /// It was clicked just now.
        clicked: bool,
    }

    /// The room for a Mac's own buttons.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct FrameRoom {
        /// From the window's left edge to the end of the last button.
        before: i32,
        /// The bar's height, or 0 for the usual one.
        height: i32,
    }

    extern "Rust" {
        /// How the maximise button is after `event` (`ButtonLook::after`).
        fn frame_button_after(button: FrameButton, event: FrameEvent) -> FrameButton;

        /// The room for the buttons that were measured (`window_frame::room`).
        fn frame_room(right: f64, middle: f64) -> FrameRoom;
    }
}

fn frame_button_after(button: ffi::FrameButton, event: ffi::FrameEvent) -> ffi::FrameButton {
    let event = match event {
        ffi::FrameEvent::Over => ButtonEvent::Over,
        ffi::FrameEvent::Press => ButtonEvent::Press,
        ffi::FrameEvent::Release => ButtonEvent::Release,
        // `Away`; cxx's enums are open.
        _ => ButtonEvent::Away,
    };
    let look = ButtonLook {
        over: button.over,
        down: button.down,
    };
    let (look, clicked) = look.after(event);
    ffi::FrameButton {
        over: look.over,
        down: look.down,
        clicked,
    }
}

fn frame_room(right: f64, middle: f64) -> ffi::FrameRoom {
    let room = window_frame::room(right, middle);
    ffi::FrameRoom {
        before: room.before,
        height: room.height,
    }
}
