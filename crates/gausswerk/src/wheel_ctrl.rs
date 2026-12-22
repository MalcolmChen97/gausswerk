//! Pinches on a Windows trackpad. Windows sends one as a turn of the wheel
//! with Ctrl held, which the wheel's message says itself (`MK_CONTROL`).
//! winit drops that and asks the keyboard instead, on which nothing may be
//! held, so this reads it from the messages and puts it back: egui then zooms
//! rather than scrolls.

use std::cell::Cell;

use eframe::egui;
use windows_sys::Win32::System::SystemServices::MK_CONTROL;
use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, WM_MOUSEWHEEL};
use winit::platform::windows::EventLoopBuilderExtWindows as _;

thread_local! {
    // The messages arrive on the UI's thread.
    /// Whether the last wheel message came with Ctrl.
    static CTRL: Cell<bool> = const { Cell::new(false) };
}

/// Reads the wheel's messages of the event loop being built.
pub(crate) fn install(builder: &mut eframe::EventLoopBuilder<eframe::UserEvent>) {
    builder.with_msg_hook(|message| {
        // SAFETY: winit passes a pointer to the `MSG` it took off the queue,
        // which lives until this returns.
        let message = unsafe { &*message.cast::<MSG>() };
        if message.message == WM_MOUSEWHEEL {
            CTRL.set(message.wParam & MK_CONTROL as usize != 0);
        }
        // Not handled here: winit goes on with it.
        false
    });
}

/// Gives the frame's wheel events the Ctrl their messages came with.
pub(crate) fn restore(raw_input: &mut egui::RawInput) {
    if CTRL.get() {
        hold_ctrl(&mut raw_input.events);
    }
}

fn hold_ctrl(events: &mut [egui::Event]) {
    for event in events {
        if let egui::Event::MouseWheel { modifiers, .. } = event {
            *modifiers |= egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wheel_event_with_ctrl_put_back_zooms() {
        let mut events = [egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 0.1),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }];
        hold_ctrl(&mut events);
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
