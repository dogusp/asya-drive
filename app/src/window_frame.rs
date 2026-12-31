//! The frame of the window where the system has a part in it (DESIGN §4.6, "Windows and macOS"): how our
//! maximise button looks and is pressed while Windows 11 has the pointer over it, and how much room the title
//! bar leaves for a Mac's own three buttons. The C++ of each system (`app/cpp/window_frame_*`) reports what
//! it hears and carries out what is decided here.

/// What Windows tells about the pointer and our maximise button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    /// It moves over the button.
    Over,
    /// It is somewhere else, or left the window.
    Away,
    /// The left button of the mouse went down over it.
    Press,
    /// The left button came up over it.
    Release,
}

/// How the button looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ButtonLook {
    /// The pointer is over it.
    pub over: bool,
    /// It is held down.
    pub down: bool,
}

impl ButtonLook {
    /// How it looks after `event`, and whether the button was clicked: pressed and let go over it, without
    /// leaving it in between.
    #[must_use]
    pub fn after(self, event: ButtonEvent) -> (Self, bool) {
        match event {
            ButtonEvent::Over => (Self { over: true, ..self }, false),
            ButtonEvent::Away => (Self::default(), false),
            ButtonEvent::Press => (
                Self {
                    over: true,
                    down: true,
                },
                false,
            ),
            ButtonEvent::Release => (
                Self {
                    over: true,
                    down: false,
                },
                self.down,
            ),
        }
    }
}

/// What the title bar leaves to a Mac's own buttons, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// From the window's left edge to the end of the last button.
    pub before: i32,
    /// The height at which the bar has the buttons in its middle; 0 for the bar's usual one.
    pub height: i32,
}

/// The room when the buttons cannot be measured: they end before this on every macOS so far.
const USUAL_END: f64 = 80.0;

/// The lowest bar our own buttons of 32 fit into, and the highest that still looks like one.
const HEIGHTS: std::ops::RangeInclusive<f64> = 36.0..=60.0;

/// The room for buttons whose last one ends `right` from the window's left edge and whose middle is
/// `middle` below its top. A place no title bar has them in is not believed.
#[must_use]
pub fn room(right: f64, middle: f64) -> Room {
    let end = if (1.0..=200.0).contains(&right) {
        right
    } else {
        USUAL_END
    };
    let height = (2.0 * middle).round();
    Room {
        before: whole(end.ceil()),
        height: if HEIGHTS.contains(&height) {
            whole(height)
        } else {
            0
        },
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a whole number between 0 and 200, see `room`"
)]
fn whole(value: f64) -> i32 {
    value as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The looks and the number of clicks after `events`.
    fn after(events: &[ButtonEvent]) -> (ButtonLook, usize) {
        events
            .iter()
            .fold((ButtonLook::default(), 0), |(look, clicks), event| {
                let (look, clicked) = look.after(*event);
                (look, clicks + usize::from(clicked))
            })
    }

    const REST: ButtonLook = ButtonLook {
        over: false,
        down: false,
    };
    const OVER: ButtonLook = ButtonLook {
        over: true,
        down: false,
    };
    const DOWN: ButtonLook = ButtonLook {
        over: true,
        down: true,
    };

    #[test]
    fn the_button_lights_up_under_the_pointer_and_goes_back_to_rest() {
        use ButtonEvent::{Away, Over};
        assert_eq!(after(&[Over]), (OVER, 0));
        assert_eq!(after(&[Over, Over]), (OVER, 0));
        assert_eq!(after(&[Over, Away]), (REST, 0));
        // Windows says it twice at times.
        assert_eq!(after(&[Over, Away, Away]), (REST, 0));
    }

    #[test]
    fn a_click_is_a_press_and_a_release_over_the_button() {
        use ButtonEvent::{Over, Press, Release};
        assert_eq!(after(&[Over, Press]), (DOWN, 0));
        // The hand trembles while it holds the button.
        assert_eq!(after(&[Over, Press, Over]), (DOWN, 0));
        assert_eq!(after(&[Over, Press, Over, Release]), (OVER, 1));
        // A finger comes without having moved there.
        assert_eq!(after(&[Press, Release]), (OVER, 1));
        assert_eq!(after(&[Press, Release, Press, Release]), (OVER, 2));
    }

    #[test]
    fn who_leaves_the_button_while_holding_it_takes_the_click_back() {
        use ButtonEvent::{Away, Over, Press, Release};
        assert_eq!(after(&[Over, Press, Away]), (REST, 0));
        assert_eq!(after(&[Over, Press, Away, Over, Release]), (OVER, 0));
        // Pressed somewhere else and let go here.
        assert_eq!(after(&[Over, Release]), (OVER, 0));
    }

    #[test]
    fn the_bar_makes_room_for_the_buttons_it_measured() {
        assert_eq!(
            room(68.5, 19.0),
            Room {
                before: 69,
                height: 38
            }
        );
        assert_eq!(
            room(72.0, 26.0),
            Room {
                before: 72,
                height: 52
            }
        );
    }

    #[test]
    fn a_place_no_title_bar_has_its_buttons_in_is_not_believed() {
        // Too low for our own buttons: the usual height.
        assert_eq!(room(68.0, 14.0).height, 0);
        assert_eq!(room(68.0, 300.0).height, 0);
        for nowhere in [0.0, -5.0, 900.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                room(nowhere, nowhere),
                Room {
                    before: 80,
                    height: 0
                },
                "{nowhere}"
            );
        }
    }
}
