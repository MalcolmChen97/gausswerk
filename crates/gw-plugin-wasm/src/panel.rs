//! Sandboxed panels: the host's side of the `panels` interface of
//! `wit/gausswerk.wit`. A plugin
//! describes its widgets as data (`view`); [`WasmPanel`] checks them, draws
//! them with egui (see `widget.rs`) and sends what the user did back as
//! events (`update`), then asks for the widgets again. Its shapes in the
//! scene (`overlay`) are data too.

use std::rc::Rc;

use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::{Document, ShaderColors};
use gw_plugin_api::{EditorContext, OverlayContext, Panel, icons};

use crate::answer::Asking;
use crate::bindings::exports::gausswerk::plugin::panels::{Category, PanelInfo, Shape, Widget};
use crate::bindings::gausswerk::plugin::types::{Line, Marker};
use crate::widget::{Images, check, draw};
use crate::{CallError, Instance, Owner, host};

/// The most shapes a panel's overlay may have; with more it draws none.
pub(crate) const MAX_SHAPES: usize = 10_000;

/// The most a panel's or tool's saved settings may take, in bytes; larger
/// ones aren't kept.
const MAX_SETTINGS: usize = 64 << 10;

/// `saved`, if it's small enough to keep; `owner` (a panel's title, a
/// tool's name) tags the warning if it isn't.
pub(crate) fn kept_settings(saved: String, owner: &str) -> Option<String> {
    if saved.len() > MAX_SETTINGS {
        log::warn!("{owner}: settings over {MAX_SETTINGS} bytes not kept");
        return None;
    }
    Some(saved)
}

/// What a cached view or overlay is for: the document state
/// ([`host::revision`]) and the plugin's [`Instance::changes`].
type Key = (u64, u64);

/// One of a component's panels.
pub(crate) struct WasmPanel {
    id: String,
    title: String,
    /// From the WIT category.
    icon: &'static str,
    instance: Rc<Instance>,
    /// What the last `view` gave, checked: the widgets, or why they can't
    /// be shown.
    view: Result<Vec<Widget>, String>,
    /// `view`, asked for again when the document or the plugin changes.
    asking_view: Asking<Key, Result<Vec<Widget>, CallError>>,
    /// The view's images on the GPU.
    images: Images,
    /// What the last `overlay` gave, checked: empty if it couldn't be
    /// drawn.
    overlay: Vec<Shape>,
    asking_overlay: Asking<Key, Result<Vec<Shape>, CallError>>,
    /// The colors the plugin's calls for the panel set last: the app
    /// drops a panel's colors while it's closed, so they're set again when
    /// it opens.
    colors: Option<ShaderColors>,
}

impl WasmPanel {
    /// `title` is the panel's (made unique by the caller), not necessarily
    /// the plugin's.
    pub(crate) fn new(info: &PanelInfo, title: String, instance: Rc<Instance>) -> Self {
        // A sandboxed panel is a page (`PanelKind::Page`, the default), so
        // it has no role on the rails.
        let icon = match info.category {
            Category::Scene => icons::STACK,
            Category::Edit => icons::SLIDERS_HORIZONTAL,
            Category::Setup => icons::SUN,
            Category::Generate => icons::SPARKLE,
            Category::Process => icons::MAGIC_WAND,
            Category::Other => icons::PUZZLE_PIECE,
        };
        instance.panel_titles.borrow_mut().insert(title.clone());
        Self {
            id: info.id.clone(),
            title,
            icon,
            instance,
            view: Ok(Vec::new()),
            asking_view: Asking::default(),
            images: Images::default(),
            overlay: Vec::new(),
            asking_overlay: Asking::default(),
            colors: None,
        }
    }

    /// Sets the colors the plugin's calls for the panel set
    /// ([`Instance::keep_panel_colors`]) with the panel's context, so the
    /// app keeps them while it's open, and sets them again when it opens
    /// after the app dropped them. Another's colors replace them for good.
    fn show_colors(&mut self, ctx: &mut EditorContext<'_>) {
        if let Some(colors) = self.instance.panel_colors.borrow_mut().remove(&self.title) {
            ctx.set_splat_colors(colors.clone());
            self.colors = colors;
            return;
        }
        let Some(ours) = &self.colors else {
            return;
        };
        match ctx.splat_colors() {
            None => ctx.set_splat_colors(Some(ours.clone())),
            Some(shown) if shown != ours => self.colors = None,
            Some(_) => {}
        }
    }

    fn key(&self, doc: &Document) -> Key {
        (host::revision(doc), self.instance.changes.get())
    }

    /// Asks for the view again if it's out of date (kept until the
    /// document or the plugin changes, so an idle panel costs no calls),
    /// and takes the answer once it has come.
    fn refresh(&mut self, ui: &egui::Ui, doc: &Document) {
        let key = self.key(doc);
        let mut asked = false;
        // The closure borrows only the fields it uses (`instance`, `id`,
        // `asked`), so `asking_view` can be borrowed mutably meanwhile.
        let ask = || {
            asked = true;
            self.instance.ask_view(&self.id)
        };
        self.asking_view.ask_for(key, ask);
        if asked {
            // The view may change what the overlay shows (the example
            // counts in it), and an overlay asked before it would be made
            // before it: ask again (when the viewport is next drawn), after
            // it. The plugin's thread makes calls in the order asked.
            self.asking_overlay.again();
        }
        let Some(answer) = self.asking_view.answer() else {
            return;
        };
        self.view = match answer {
            Ok(widgets) => check(&widgets).map(|()| widgets),
            Err(e) => Err(e.to_string()),
        };
        match &mut self.view {
            Ok(widgets) => self.images.update(ui.ctx(), &self.title, widgets),
            Err(_) => self.images = Images::default(),
        }
    }
}

impl Panel for WasmPanel {
    fn title(&self) -> &str {
        &self.title
    }

    fn icon(&self) -> &str {
        self.icon
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(why) = self.instance.broken() {
            ui.label(egui::RichText::new(format!("The plugin stopped: {why}")).weak());
            return;
        }
        self.show_colors(ctx);
        self.refresh(ui, ctx.document());
        // Collected while drawing and sent afterwards: drawing borrows the
        // widgets, which an answer from the plugin replaces.
        let mut events = Vec::new();
        match &mut self.view {
            Ok(widgets) => {
                // Events may ask for edits, which can't be made while one is
                // under way.
                let images = &self.images;
                ui.add_enabled_ui(ctx.can_edit(), |ui| draw(ui, widgets, images, &mut events));
            }
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        if events.is_empty() {
            return;
        }
        // Their edits are made by the plugin's frame hook, later in the
        // frame.
        for event in &events {
            self.instance
                .ask_update(&self.title, &self.id, event, ctx.document());
        }
        // Asked for now rather than next frame, after the events.
        self.refresh(ui, ctx.document());
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if self.instance.broken().is_some() {
            return;
        }
        let key = self.key(ctx.document());
        let ask = || self.instance.ask_overlay(&self.id);
        self.asking_overlay.ask_for(key, ask);
        if let Some(answer) = self.asking_overlay.answer() {
            self.overlay = match answer {
                Ok(shapes) => match check_shapes(&shapes) {
                    Ok(()) => shapes,
                    Err(e) => {
                        log::warn!("{}: overlay not drawn: {e}", self.title);
                        Vec::new()
                    }
                },
                // Trapped: the panel says so.
                Err(_) => Vec::new(),
            };
        }
        for shape in &self.overlay {
            match *shape {
                Shape::Line(line) => {
                    let stroke = (line.width, color32(line.color));
                    ctx.scene().line(point(line.a), point(line.b), stroke);
                }
                Shape::Marker(marker) => {
                    let center = point(marker.center);
                    ctx.scene()
                        .marker(center, marker.radius, color32(marker.color));
                }
            }
        }
    }

    fn save_settings(&self) -> Option<String> {
        let saved = self
            .instance
            .saved_settings(&Owner::Panel(self.id.clone()))?;
        kept_settings(saved, &self.title)
    }

    fn load_settings(&mut self, saved: &str) {
        // A trap is logged, and switches the plugin off.
        self.instance.load_settings(&self.id, saved);
    }
}

/// An sRGB-encoded color from a plugin, 0 to 1.
pub(crate) fn color32((r, g, b, a): (f32, f32, f32, f32)) -> Color32 {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(byte(r), byte(g), byte(b), byte(a))
}

/// A point in the scene from a plugin.
pub(crate) fn point((x, y, z): (f32, f32, f32)) -> Vec3 {
    Vec3::new(x, y, z)
}

/// A size in points a plugin gave: 0 to 100.
fn size(s: f32) -> bool {
    (0.0..=100.0).contains(&s)
}

/// Whether `line`'s ends are numbers and its width in range.
pub(crate) fn line_ok(line: &Line) -> bool {
    point(line.a).is_finite() && point(line.b).is_finite() && size(line.width)
}

/// Whether `marker`'s center is a number and its radius in range.
pub(crate) fn marker_ok(marker: &Marker) -> bool {
    point(marker.center).is_finite() && size(marker.radius)
}

/// Whether `shapes` can be drawn: not too many, numbers finite, sizes from
/// 0 to 100 points.
pub(crate) fn check_shapes(shapes: &[Shape]) -> Result<(), String> {
    if shapes.len() > MAX_SHAPES {
        return Err(format!("more than {MAX_SHAPES} shapes"));
    }
    let ok = shapes.iter().all(|shape| match shape {
        Shape::Line(line) => line_ok(line),
        Shape::Marker(marker) => marker_ok(marker),
    });
    if ok {
        Ok(())
    } else {
        Err("a shape with a position that isn't a number, or a size out of range".into())
    }
}
