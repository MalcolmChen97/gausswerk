//! The contexts with the viewport in them: a tool's ([`ToolContext`]), and
//! an overlay's ([`OverlayContext`]).

use glam::Mat4;
use gw_core::Document;

use super::EditorContext;
use crate::egui::Color32;
use crate::{CameraFocus, ScenePainter};

/// A context's selection color until the app lends its own: in plugins'
/// tests, which make contexts themselves.
pub(super) const NO_SELECTION_COLOR: Color32 = Color32::WHITE;

/// What [`crate::Panel::viewport_overlay`] and [`crate::Tool::viewport_overlay`] draw with.
///
/// Read through methods, as [`EditorContext`] is, so it can change inside
/// without breaking plugins.
pub struct OverlayContext<'a> {
    document: &'a Document,
    painter: &'a egui::Painter,
    scene: &'a ScenePainter,
    rect: egui::Rect,
    view: ViewInfo,
    camera: CameraFocus,
    open: bool,
    selection_color: Color32,
}

impl<'a> OverlayContext<'a> {
    /// Called by the app (and tests in its place), for an open panel or a
    /// tool: see [`Self::with_open`].
    pub fn new(
        document: &'a Document,
        painter: &'a egui::Painter,
        scene: &'a ScenePainter,
        rect: egui::Rect,
        (view, camera): (ViewInfo, CameraFocus),
    ) -> Self {
        Self {
            document,
            painter,
            scene,
            rect,
            view,
            camera,
            open: true,
            selection_color: NO_SELECTION_COLOR,
        }
    }

    /// For the app: whether the panel drawing is open ([`Self::is_open`]).
    #[must_use]
    pub fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// For the app: the selection's color ([`Self::selection_color`]).
    #[must_use]
    pub fn with_selection_color(mut self, color: Color32) -> Self {
        self.selection_color = color;
        self
    }

    /// The document, to read.
    pub fn document(&self) -> &'a Document {
        self.document
    }

    /// Draws over the viewport, clipped to it.
    pub fn painter(&self) -> &'a egui::Painter {
        self.painter
    }

    /// Draws in the 3D scene, depth tested (see [`ScenePainter`]).
    pub fn scene(&self) -> &'a ScenePainter {
        self.scene
    }

    /// The viewport, in points.
    pub fn rect(&self) -> egui::Rect {
        self.rect
    }

    /// The camera's matrices.
    pub fn view(&self) -> ViewInfo {
        self.view
    }

    /// Where the viewport's camera looks, and the scene's up direction
    /// (as [`EditorContext::camera`]).
    pub fn camera(&self) -> CameraFocus {
        self.camera
    }

    /// For [`crate::Panel::viewport_overlay`]: whether the panel is open (a
    /// command or a page while it's open, a section while the sections
    /// show). A command's settings usually draw only while it's open.
    /// Always `true` for tools.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The color of what's selected or active in the viewport
    /// (as [`EditorContext::selection_color`]).
    pub fn selection_color(&self) -> Color32 {
        self.selection_color
    }
}

/// Camera matrices for the viewport, e.g. for gizmos.
#[derive(Clone, Copy, Debug)]
pub struct ViewInfo {
    pub view: Mat4,
    pub proj: Mat4,
}

/// A tool's view of the app for one frame: the editor plus the viewport.
///
/// It dereferences to [`EditorContext`] (via the `Deref` trait), so
/// `ctx.document()` or `ctx.select(..)` work directly on a `ToolContext`.
/// Read through methods, as `EditorContext` is.
pub struct ToolContext<'a> {
    ui: &'a egui::Ui,
    response: &'a egui::Response,
    painter: &'a egui::Painter,
    scene: &'a ScenePainter,
    view: ViewInfo,
    editor: EditorContext<'a>,
}

impl<'a> std::ops::Deref for ToolContext<'a> {
    type Target = EditorContext<'a>;

    fn deref(&self) -> &Self::Target {
        &self.editor
    }
}

impl std::ops::DerefMut for ToolContext<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.editor
    }
}

impl<'a> ToolContext<'a> {
    /// Called by the app (and tests in its place).
    pub fn new(
        ui: &'a egui::Ui,
        response: &'a egui::Response,
        painter: &'a egui::Painter,
        scene: &'a ScenePainter,
        view: ViewInfo,
        editor: EditorContext<'a>,
    ) -> Self {
        Self {
            ui,
            response,
            painter,
            scene,
            view,
            editor,
        }
    }

    /// The viewport's `Ui`, for reading input and the egui context.
    pub fn ui(&self) -> &'a egui::Ui {
        self.ui
    }

    /// The viewport's response: hover, clicks and drags.
    pub fn response(&self) -> &'a egui::Response {
        self.response
    }

    /// Draws over the viewport, clipped to it, for overlays like a selection
    /// rectangle.
    pub fn painter(&self) -> &'a egui::Painter {
        self.painter
    }

    /// Draws in the 3D scene, depth tested (see [`ScenePainter`]).
    pub fn scene(&self) -> &'a ScenePainter {
        self.scene
    }

    /// The camera's matrices.
    pub fn view(&self) -> ViewInfo {
        self.view
    }

    /// Converts a screen position to viewport pixels (origin top-left, y down),
    /// the space [`SelectionShape`](gw_core::SelectionShape) uses.
    pub fn to_viewport_px(&self, pos: egui::Pos2) -> [f32; 2] {
        let ppp = self.ui.ctx().pixels_per_point();
        let p = (pos - self.response.rect.min) * ppp;
        [p.x, p.y]
    }

    /// Converts a length in points to viewport pixels.
    pub fn points_to_px(&self, points: f32) -> f32 {
        points * self.ui.ctx().pixels_per_point()
    }
}
