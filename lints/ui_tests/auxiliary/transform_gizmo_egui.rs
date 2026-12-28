//! Stands in for transform-gizmo-egui, by its crate's name and that of its trait.

pub trait GizmoExt {
    fn interact(&self) {}
}

pub struct Gizmo;

impl GizmoExt for Gizmo {}
