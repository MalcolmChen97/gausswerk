//! What tools, panels and menu items are lent beside the document, through
//! their [`EditorContext`].

use glam::Mat4;
use gw_core::attributes::Histograms;
use gw_core::faces::FaceCounts;
use gw_core::sh_bands::ShUsage;
use gw_core::{DepthLimit, Document, ShaderColors, StateCounts};
use gw_plugin_api::egui::Color32;
use gw_plugin_api::{
    ActiveObject, Busy, CameraFocus, EditorContext, LightingSettings, SelectionSettings,
    SharedOptions, ToolAction, TransformSettings, TransformTarget, ViewSettings,
};

/// The depth limit of the kind of tools that isn't active: those that select
/// and those that change what they touch keep one each. Selecting starts
/// through the whole depth, for a box around an object to take all of it.
/// Changing starts at the surface: what a brush reaches behind it is out of
/// sight, and so is the harm.
struct OtherDepth {
    limit: DepthLimit,
    /// It's the selecting tools' limit.
    selects: bool,
}

impl Default for OtherDepth {
    fn default() -> Self {
        Self {
            limit: DepthLimit::SURFACE,
            selects: false,
        }
    }
}

/// The settings and figures lent to plugins each frame, kept together so that
/// [`crate::Session::context`] can lend them all in one call. The session
/// keeps the active object in step with the edits; the rest is whoever holds
/// the session's to fill in.
#[derive(Default)]
pub struct Shared {
    pub selection_settings: SelectionSettings,
    other_depth: OtherDepth,
    pub transform_settings: TransformSettings,
    /// The active tool takes soft selection
    /// ([`gw_plugin_api::SharedOptions::soft_selection`]).
    pub takes_soft: bool,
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
    /// What's selected shows in this color; `None`: the contexts' stand-in
    /// for one ([`EditorContext::selection_color`]).
    pub selection_color: Option<Color32>,
}

impl Shared {
    /// Puts the depth limit of the kind of tool with `options` in the
    /// selection settings, as a tool is picked. One that doesn't show the
    /// limit leaves it.
    pub fn use_depth_of(&mut self, options: SharedOptions) {
        let other = &mut self.other_depth;
        if options.depth_limit && options.selection_mode == other.selects {
            std::mem::swap(&mut self.selection_settings.depth, &mut other.limit);
            other.selects = !other.selects;
        }
    }

    /// The context tools, panels and menu items get, on `document`. What
    /// they ask for goes into `actions`.
    pub(crate) fn context<'a>(
        &'a mut self,
        document: &'a Document,
        busy: Busy,
        target: TransformTarget,
        camera: CameraFocus,
        actions: &'a mut Vec<ToolAction>,
    ) -> EditorContext<'a> {
        let active_object = self.active_object(document);
        let context = EditorContext::new(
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
        .with_active_object(active_object);
        match self.selection_color {
            Some(color) => context.with_selection_color(color),
            None => context,
        }
    }

    /// The active object in `document` ([`ActiveObject::in_document`]).
    pub(crate) fn active_object(&self, document: &Document) -> ActiveObject {
        self.active_object
            .unwrap_or(ActiveObject::Layer(document.active_layer()))
            .in_document(document)
    }
}
