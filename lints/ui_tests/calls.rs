// aux-build:egui.rs
// aux-build:transform_gizmo_egui.rs
// aux-build:wgpu.rs

//! Calls the code must not make, and their kin it may.

extern crate egui;
extern crate transform_gizmo_egui;
extern crate wgpu;

use std::sync::mpsc::Receiver;
use std::time::Duration;

use transform_gizmo_egui::{Gizmo, GizmoExt};

fn threads() {
    std::thread::spawn(|| {});
    std::thread::scope(|_| {});
    std::thread::sleep(Duration::ZERO);
}

fn waits(from: &Receiver<u32>) {
    let _ = from.recv_timeout(Duration::ZERO);
    let _ = from.try_recv();
}

fn interacts(gizmo: &Gizmo) {
    gizmo.interact();
    GizmoExt::interact(gizmo);
}

#[expect(plugin_draws_own_controls, reason = "a test of another lint")]
fn picks_a_color(ui: &mut egui::Ui) {
    ui.color_edit_button_rgb();
    ui.color_edit_button_srgb();
}

fn makes_a_device(adapter: &wgpu::Adapter) {
    adapter.request_device();
}

// An exception for one call allows no other.
#[expect(std_thread, reason = "a test of exceptions")]
fn says_why(adapter: &wgpu::Adapter) {
    std::thread::spawn(|| {});
    adapter.request_device();
}

fn main() {}
