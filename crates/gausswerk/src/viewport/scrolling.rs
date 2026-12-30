//! Telling a trackpad's two-finger scroll, which moves the camera as a middle
//! drag does, from a mouse wheel's, which zooms.
//!
//! Both arrive as the same event, and only some platforms say which it was
//! ([`Tells`]). The others leave it to the user: Preferences, Scroll with.

use eframe::egui::{self, Event, MouseWheelUnit, TouchPhase};

use super::navigation::CameraDrag;

/// What the user says they scroll with (a preference).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ScrollWith {
    /// What the platform says, and a mouse where it says nothing.
    #[default]
    Automatic,
    Mouse,
    Trackpad,
}

impl ScrollWith {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Mouse => "Mouse wheel",
            Self::Trackpad => "Trackpad",
        }
    }

    pub(crate) fn help(self) -> &'static str {
        match self {
            Self::Automatic => {
                "Goes by what each scroll comes from. A mouse with a touch surface counts \
                 as a trackpad."
            }
            Self::Mouse => "Scrolling zooms.",
            Self::Trackpad => {
                "Two fingers orbit, with Shift they pan and with Ctrl they zoom. So does a \
                 mouse's wheel."
            }
        }
    }
}

/// What a platform's scroll events say about the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tells {
    /// macOS: a trackpad's come between a start and an end. A wheel's don't,
    /// be they in lines or, from a finer wheel, in points.
    Phase,
    /// Wayland, and Windows (`trackpad.rs`): a wheel's are in lines, a
    /// trackpad's in points. (Phases don't tell: winit starts none for the
    /// first swipe after a wheel's turn.)
    Unit,
    /// X11 (all in lines), and browsers (most in pixels). How large or how
    /// frequent they are doesn't tell either: fine wheels are like trackpads
    /// in both.
    Nothing,
}

impl Tells {
    fn here() -> Self {
        // As winit chooses between Wayland and X11.
        let wayland = || {
            ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
                .into_iter()
                .any(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
        };
        // Tests turn the wheel in points, on any platform.
        if cfg!(any(test, target_arch = "wasm32")) {
            Self::Nothing
        } else if cfg!(target_os = "macos") {
            Self::Phase
        } else if cfg!(windows) || wayland() {
            Self::Unit
        } else {
            Self::Nothing
        }
    }
}

/// What a notch of a mouse's wheel scrolls natively, in points: a line, as egui
/// has it there.
#[cfg(any(test, target_arch = "wasm32"))]
const NOTCH: f32 = 40.0;

/// Makes a notch of the wheel as much in a browser as it is natively. Chrome and
/// Edge on Windows have 100 pixels to a notch, and Firefox three lines, which egui
/// takes for 24 points: the wheel would zoom over twice as fast in one, and half
/// as fast in the other.
///
/// It's only that at Windows' own default for the lines to a notch, and elsewhere
/// browsers have other distances, but no event says what a notch is.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn even_out_notches(events: &mut [Event]) {
    for event in events {
        let Event::MouseWheel { unit, delta, .. } = event else {
            continue;
        };
        let notch = match unit {
            MouseWheelUnit::Point => 100.0,
            MouseWheelUnit::Line => 3.0,
            MouseWheelUnit::Page => continue,
        };
        *unit = MouseWheelUnit::Point;
        *delta *= NOTCH / notch;
    }
}

/// How long after its last event a swipe is over, in seconds, as egui has it
/// for the modifiers of a scroll.
const SWIPE_PAUSE: f64 = 0.15;

/// Scrolling between frames.
pub(crate) struct Scroll {
    tells: Tells,
    /// Between the start and the end of a trackpad's swipe.
    touching: bool,
    /// The last scroll was a trackpad's.
    trackpad: bool,
    /// What the last swipe did, and when.
    swipe: Option<(CameraDrag, f64)>,
}

impl Default for Scroll {
    fn default() -> Self {
        Self {
            tells: Tells::here(),
            touching: false,
            trackpad: false,
            swipe: None,
        }
    }
}

impl Scroll {
    /// Whether [`ScrollWith::Automatic`] can tell a trackpad here.
    pub(crate) fn detects(&self) -> bool {
        self.tells != Tells::Nothing
    }

    /// Whether scrolling is a trackpad's, going by the last scroll where
    /// that's detected.
    pub(crate) fn on_trackpad(&self, with: ScrollWith) -> bool {
        match with {
            ScrollWith::Automatic => self.trackpad,
            ScrollWith::Mouse => false,
            ScrollWith::Trackpad => true,
        }
    }

    /// What the frame's swipes over a trackpad do to the camera, and how far
    /// they went, in points. Every frame's events have to pass here, wherever
    /// the pointer is, to follow where a swipe starts and ends.
    ///
    /// From the events rather than egui's `smooth_scroll_delta`, in which
    /// Shift makes every scroll a sideways one.
    pub(super) fn swiped(
        &mut self,
        with: ScrollWith,
        events: &[Event],
        time: f64,
        points_per_line: f32,
    ) -> Option<(CameraDrag, egui::Vec2)> {
        let mut moved = egui::Vec2::ZERO;
        for event in events {
            let Event::MouseWheel {
                unit,
                delta,
                phase,
                modifiers,
            } = event
            else {
                continue;
            };
            let ends = matches!(phase, TouchPhase::End | TouchPhase::Cancel);
            self.touching |= *phase == TouchPhase::Start;
            self.trackpad = match self.tells {
                Tells::Phase => self.touching || ends,
                Tells::Unit => *unit == MouseWheelUnit::Point,
                Tells::Nothing => false,
            };
            self.touching &= !ends;
            if ends || !self.on_trackpad(with) {
                continue;
            }
            // A swipe glides on after the fingers and the keys are let go:
            // it goes on as what it was, unless a key says otherwise.
            let before = self
                .swipe
                .filter(|(_, at)| time - at < SWIPE_PAUSE)
                .map_or(CameraDrag::Orbit, |(does, _)| does);
            let does = CameraDrag::with(*modifiers).unwrap_or(before);
            self.swipe = Some((does, time));
            moved += match unit {
                MouseWheelUnit::Point => *delta,
                // No trackpad scrolls by pages.
                MouseWheelUnit::Line | MouseWheelUnit::Page => *delta * points_per_line,
            };
        }
        let (does, _) = self.swipe?;
        (moved != egui::Vec2::ZERO).then_some((does, moved))
    }
}

#[cfg(test)]
mod tests {
    use egui::{Modifiers, vec2};

    use super::*;

    fn scroll(unit: MouseWheelUnit, phase: TouchPhase, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta: vec2(1.0, 2.0),
            phase,
            modifiers,
        }
    }

    fn telling(tells: Tells) -> Scroll {
        Scroll {
            tells,
            ..Scroll::default()
        }
    }

    #[test]
    fn a_browsers_notch_is_as_much_as_a_native_one() {
        for (unit, notch) in [(MouseWheelUnit::Point, 100.0), (MouseWheelUnit::Line, 3.0)] {
            let mut events = [Event::MouseWheel {
                unit,
                delta: vec2(0.0, -notch),
                phase: TouchPhase::Move,
                modifiers: Modifiers::CTRL,
            }];
            even_out_notches(&mut events);
            let native = Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, -40.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::CTRL,
            };
            assert_eq!(events, [native], "{unit:?}");
        }
    }

    #[test]
    fn a_trackpad_is_detected_where_the_platform_tells() {
        use MouseWheelUnit::{Line, Point};
        use TouchPhase::{End, Move, Start};
        let detected = |tells, events: &[(MouseWheelUnit, TouchPhase)]| {
            let mut scroller = telling(tells);
            for (unit, phase) in events {
                let event = scroll(*unit, *phase, Modifiers::NONE);
                scroller.swiped(ScrollWith::Automatic, &[event], 0.0, 40.0);
            }
            scroller.on_trackpad(ScrollWith::Automatic)
        };
        assert!(detected(Tells::Phase, &[(Point, Start), (Point, Move)]));
        assert!(!detected(Tells::Phase, &[(Point, Move)]));
        assert!(!detected(
            Tells::Phase,
            &[(Point, Start), (Point, End), (Line, Move)]
        ));
        assert!(detected(Tells::Unit, &[(Line, Move), (Point, Move)]));
        assert!(!detected(Tells::Unit, &[(Line, Move)]));
        assert!(!detected(Tells::Nothing, &[(Point, Move)]));
        assert!(!detected(Tells::Nothing, &[(Line, Move)]));
    }

    #[test]
    fn the_preference_goes_before_what_is_detected() {
        for tells in [Tells::Phase, Tells::Unit, Tells::Nothing] {
            for unit in [MouseWheelUnit::Line, MouseWheelUnit::Point] {
                let event = [scroll(unit, TouchPhase::Move, Modifiers::NONE)];
                let mut scroller = telling(tells);
                let mut swiped = |with| scroller.swiped(with, &event, 0.0, 40.0).is_some();
                assert!(swiped(ScrollWith::Trackpad));
                assert!(!swiped(ScrollWith::Mouse));
            }
        }
    }

    #[test]
    fn a_swipe_goes_on_as_it_was_when_shift_is_let_go() {
        let mut scroller = telling(Tells::Nothing);
        let mut swipe = |modifiers, time| {
            let event = scroll(MouseWheelUnit::Line, TouchPhase::Move, modifiers);
            scroller
                .swiped(ScrollWith::Trackpad, &[event], time, 40.0)
                .unwrap()
        };
        let moved = vec2(40.0, 80.0);
        assert_eq!(swipe(Modifiers::NONE, 0.0), (CameraDrag::Orbit, moved));
        assert_eq!(swipe(Modifiers::SHIFT, 0.1), (CameraDrag::Pan, moved));
        assert_eq!(swipe(Modifiers::NONE, 0.2), (CameraDrag::Pan, moved));
        assert_eq!(swipe(Modifiers::NONE, 1.0), (CameraDrag::Orbit, moved));
    }
}
