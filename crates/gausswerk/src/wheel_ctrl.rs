//! Pinches on a Windows trackpad outside the viewport (over it, they're
//! `trackpad.rs`'s). Windows sends one as a turn of the wheel with Ctrl held,
//! which the wheel's message says itself (`MK_CONTROL`). winit drops that and
//! asks the keyboard instead, on which nothing may be held, so this reads it
//! from the messages and puts it back: egui then zooms rather than scrolls.

use std::cell::RefCell;

use eframe::egui;
use windows::Win32::System::SystemServices::MK_CONTROL;
use windows::Win32::UI::WindowsAndMessaging::{MSG, WM_MOUSEHWHEEL, WM_MOUSEWHEEL};
use winit::platform::windows::EventLoopBuilderExtWindows as _;

thread_local! {
    // The messages arrive on the UI's thread.
    /// Whether each wheel message since the last frame came with Ctrl.
    static CTRL: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
}

/// Reads the wheel's messages of the event loop being built.
pub(crate) fn install(builder: &mut eframe::EventLoopBuilder<eframe::UserEvent>) {
    builder.with_msg_hook(|message| {
        // SAFETY: winit passes a pointer to the `MSG` it took off the queue,
        // which lives until this returns.
        let message = unsafe { &*message.cast::<MSG>() };
        if matches!(message.message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
            let ctrl = message.wParam.0 & MK_CONTROL.0 as usize != 0;
            CTRL.with_borrow_mut(|each| each.push(ctrl));
        }
        // Not handled here: winit goes on with it.
        false
    });
}

/// Gives the frame's wheel events the Ctrl their messages came with.
pub(crate) fn restore(raw_input: &mut egui::RawInput) {
    hold_ctrl(&mut raw_input.events, &CTRL.take());
}

/// `ctrl` has the wheel events' messages in order. The last ones belong
/// together, should there be more of one than of the other.
fn hold_ctrl(events: &mut [egui::Event], ctrl: &[bool]) {
    let wheel = events.iter_mut().rev().filter_map(|event| match event {
        egui::Event::MouseWheel { modifiers, .. } => Some(modifiers),
        _ => None,
    });
    for (modifiers, ctrl) in wheel.zip(ctrl.iter().rev()) {
        if *ctrl {
            *modifiers |= egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: egui::Event = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 0.1),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    };

    #[test]
    fn only_the_wheel_events_of_a_pinch_get_ctrl() {
        let mut events = [TURN, egui::Event::PointerGone, TURN, TURN];
        hold_ctrl(&mut events, &[true, false, true, false]);
        let ctrl = events.map(|event| match event {
            egui::Event::MouseWheel { modifiers, .. } => Some(modifiers.command),
            _ => None,
        });
        assert_eq!(ctrl, [Some(false), None, Some(true), Some(false)]);
    }

    #[test]
    fn a_wheel_event_with_ctrl_put_back_zooms() {
        let mut events = [TURN];
        hold_ctrl(&mut events, &[true]);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            events: events.into(),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
            assert!(zoom > 1.0);
            assert_eq!(scroll, egui::Vec2::ZERO);
        });
        // egui panics when textures it handed out are dropped unused.
        output.textures_delta.clear();
    }
}
