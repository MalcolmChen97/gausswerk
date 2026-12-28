//! Stands in for egui, by its crate's name and that of its `Ui`.

pub struct Ui;
pub struct Context;
pub struct Painter;

impl Ui {
    pub fn new(_: &Context) -> Self {
        Self
    }
    pub fn ctx(&self) -> &Context {
        &Context
    }
    pub fn input(&self) {}
    pub fn separator(&mut self) {}
    pub fn color_edit_button_rgb(&mut self) {}
    pub fn color_edit_button_srgb(&mut self) {}
}

impl Painter {
    pub fn line(&self) {}
}
