// aux-build:egui.rs

//! A plugin that draws controls of its own.

extern crate egui;

use egui::{Context, Painter, Ui};

// Handing the `Ui` on, asking it for the frame, and painting over the viewport are fine.
fn hands_on(ui: &mut Ui, painter: &Painter) {
    ui.ctx();
    ui.input();
    painter.line();
    draws(ui);
}

fn draws(ui: &mut Ui) {
    ui.separator();
}

fn draws_by_path(uis: Vec<&mut Ui>) {
    uis.into_iter().for_each(Ui::separator);
}

fn makes_one(ctx: &Context) {
    Ui::new(ctx);
}

#[expect(plugin_draws_own_controls, reason = "a test of exceptions")]
fn says_why(ui: &mut Ui) {
    ui.separator();
}

fn main() {}
