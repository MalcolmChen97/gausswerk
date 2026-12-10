//! The part of the app that tools, panels and menu items see through their
//! [`EditorContext`].

use glam::Mat4;
use gw_core::attributes::Histograms;
use gw_core::faces::FaceCounts;
use gw_core::sh_bands::ShUsage;
use gw_core::{Document, ShaderColors, StateCounts};
use gw_plugin_api::{
    ActiveObject, Busy, CameraFocus, EditorContext, LightingSettings, SelectionSettings,
    ToolAction, TransformSettings, TransformTarget, ViewSettings,
};

/// The settings and figures the app lends to plugins each frame, kept
/// together so that [`Shared::context`] can lend them all in one call.
///
/// They are a field of [`super::GausswerkApp`] of their own for the borrow
/// checker's sake: a method on the app would borrow all of it for as long
/// as the context lives, while a method on this field borrows only it, and
/// the caller can still use the app's other fields (its plugins, say)
/// alongside the context.
#[derive(Default)]
pub(super) struct Shared {
    pub selection_settings: SelectionSettings,
    pub transform_settings: TransformSettings,
    /// The lighting a section previewed this frame, while one of its
    /// sliders is dragged (`None`: the document's).
    pub lighting_preview: Option<LightingSettings>,
    pub view_settings: ViewSettings,
    /// What the active tool previewed last frame (shown live in panels).
    pub tool_preview: Option<Mat4>,
    /// The last histograms counted for a panel.
    pub histograms: Option<Histograms>,
    /// A plugin's colors for the splats ([`ToolAction::SetSplatColors`]).
    pub splat_colors: Option<ShaderColors>,
    /// The panel that set `splat_colors`, by its index in the registry:
    /// they last while it's open. `None`: a tool's, a menu item's or a
    /// frame hook's, which stay.
    pub splat_colors_panel: Option<usize>,
    /// The SH bands each layer uses (Layers panel), counted a bit per frame.
    pub sh_usage: ShUsage,
    /// Cached so the UI doesn't count millions of splats every frame.
    pub counts: StateCounts,
    /// Selected, hidden and locked mesh faces, counted with `counts`.
    pub face_counts: FaceCounts,
    /// The active tool's name.
    pub active_tool: Option<String>,
    /// What the sections adjust; `None`: the active layer.
    pub active_object: Option<ActiveObject>,
}

impl Shared {
    /// The context tools, panels and menu items get, on `document`. What
    /// they ask for goes into `actions`.
    pub(super) fn context<'a>(
        &'a mut self,
        document: &'a Document,
        busy: Busy,
        target: TransformTarget,
        camera: CameraFocus,
        actions: &'a mut Vec<ToolAction>,
    ) -> EditorContext<'a> {
        EditorContext::new(
            document,
            &mut self.selection_settings,
            &mut self.transform_settings,
            &mut self.view_settings,
            busy,
            target,
            camera,
            actions,
        )
        .with_lighting_preview(self.lighting_preview.as_ref())
        .with_tool_preview(self.tool_preview)
        .with_histograms(self.histograms.as_ref())
        .with_sh_usage(Some(&self.sh_usage))
        .with_counts(self.counts, self.face_counts)
        .with_splat_colors(self.splat_colors.as_ref())
        .with_active_tool(self.active_tool.as_deref())
        .with_active_object(Self::active_object(self.active_object, document))
    }

    /// The active object in `document` ([`ActiveObject::in_document`]).
    pub(super) fn active_object(object: Option<ActiveObject>, document: &Document) -> ActiveObject {
        object
            .unwrap_or(ActiveObject::Layer(document.active_layer()))
            .in_document(document)
    }
}
