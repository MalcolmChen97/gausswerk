//! Sandboxed panels: the host's side of the `panels`, `panels2`,
//! `overlays` and `settings` interfaces of `wit/gausswerk.wit`. A plugin
//! describes its widgets as data (`view`); [`WasmPanel`] checks them, draws
//! them with egui (see `widget.rs`) and sends what the user did back as
//! events (`update`), then asks for the widgets again. Its shapes in the
//! scene (`overlay`) are data too.

use std::rc::Rc;

use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::Document;
use gw_plugin_api::{EditorContext, OverlayContext, Panel, PanelCategory};

use crate::bindings::optional::exports::gausswerk::plugin::overlays::Shape;
use crate::bindings::optional::exports::gausswerk::plugin::panels2::{Category, PanelInfo, Widget};
use crate::widget::{Images, check, draw};
use crate::{Instance, Panels, edit, host};

/// The most shapes a panel's overlay may have; with more it draws none.
pub const MAX_SHAPES: usize = 10_000;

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
    category: PanelCategory,
    /// The interface it came from.
    panels: Panels,
    instance: Rc<Instance>,
    /// Whether the plugin exports `overlays`, so the other plugins' panels
    /// skip the call each frame.
    has_overlays: bool,
    /// What the last `view` gave, checked: the widgets, or why they can't
    /// be shown.
    view: Result<Vec<Widget>, String>,
    /// What `view` is for; `None` until the first.
    view_key: Option<Key>,
    /// The view's images on the GPU.
    images: Images,
    /// What the last `overlay` gave (checked: empty if it couldn't be
    /// drawn), and what for.
    overlay: Option<(Key, Vec<Shape>)>,
}

impl WasmPanel {
    /// `title` is the tab's (made unique by the caller), not necessarily
    /// the plugin's.
    pub fn new(info: &PanelInfo, panels: Panels, title: String, instance: Rc<Instance>) -> Self {
        Self {
            id: info.id.clone(),
            title,
            category: match info.category {
                Category::Scene => PanelCategory::Scene,
                Category::Edit => PanelCategory::Edit,
                Category::Setup => PanelCategory::Setup,
                Category::Generate => PanelCategory::Generate,
                Category::Process => PanelCategory::Process,
                Category::Other => PanelCategory::Other,
            },
            panels,
            has_overlays: instance.has_overlays(),
            instance,
            view: Ok(Vec::new()),
            view_key: None,
            images: Images::default(),
            overlay: None,
        }
    }

    fn key(&self, doc: &Document) -> Key {
        (host::revision(doc), self.instance.changes.get())
    }

    fn refresh(&mut self, ui: &egui::Ui, doc: &Document) {
        self.view = match self.instance.view(&self.id, self.panels, doc) {
            Ok(widgets) => check(&widgets).map(|()| widgets),
            Err(e) => Err(e.to_string()),
        };
        match &mut self.view {
            Ok(widgets) => self.images.update(ui.ctx(), &self.title, widgets),
            Err(_) => self.images = Images::default(),
        }
        self.view_key = Some(self.key(doc));
        // `view` may have changed what the overlay shows (the example
        // counts in it), and the viewport may already have been drawn this
        // frame: ask again, next frame.
        if self.has_overlays {
            self.overlay = None;
            ui.ctx().request_repaint();
        }
    }
}

impl Panel for WasmPanel {
    fn title(&self) -> &str {
        &self.title
    }

    fn category(&self) -> PanelCategory {
        self.category
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        if let Some(why) = self.instance.broken.get() {
            ui.label(egui::RichText::new(format!("The plugin stopped: {why}")).weak());
            return;
        }
        // Cached until the document or the plugin changes (an event below,
        // a menu item), so an idle panel costs no calls into the plugin.
        if self.view_key != Some(self.key(ctx.document)) {
            self.refresh(ui, ctx.document);
        }
        // Collected while drawing and sent afterwards: drawing borrows the
        // widgets, which an answer from the plugin replaces.
        let mut events = Vec::new();
        match &mut self.view {
            Ok(widgets) => {
                // Events may ask for edits, which can't be made while one is
                // under way.
                let images = &self.images;
                ui.add_enabled_ui(ctx.can_edit, |ui| draw(ui, widgets, images, &mut events));
            }
            Err(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message.as_str());
            }
        }
        if events.is_empty() {
            return;
        }
        // A copy of the reference, so `commands` doesn't borrow `ctx`.
        let doc = ctx.document;
        let mut commands = edit::Commands::new(doc);
        for event in &events {
            match self.instance.update(&self.id, self.panels, event, doc) {
                Ok(actions) => self.instance.finish(actions, ctx, &mut commands),
                Err(e) => ctx.set_status(format!("{}: {e}", self.title)),
            }
        }
        // Now rather than next frame, which may not come until the user
        // moves the mouse again.
        self.refresh(ui, doc);
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        if !self.has_overlays || self.instance.broken.get().is_some() {
            return;
        }
        let key = self.key(ctx.document);
        if self.overlay.as_ref().is_none_or(|(k, _)| *k != key) {
            let shapes = match self.instance.overlay(&self.id, ctx.document) {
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
            self.overlay = Some((key, shapes));
        }
        let Some((_, shapes)) = &self.overlay else {
            return;
        };
        let point = |(x, y, z): (f32, f32, f32)| Vec3::new(x, y, z);
        for shape in shapes {
            match *shape {
                Shape::Line(line) => {
                    let stroke = (line.width, color32(line.color));
                    ctx.scene.line(point(line.a), point(line.b), stroke);
                }
                Shape::Marker(marker) => {
                    let center = point(marker.center);
                    ctx.scene
                        .marker(center, marker.radius, color32(marker.color));
                }
            }
        }
    }

    fn save_settings(&self) -> Option<String> {
        // A trap has been logged, and has switched the plugin off.
        let saved = self.instance.save_settings(&self.id).ok()??;
        kept_settings(saved, &self.title)
    }

    fn load_settings(&mut self, saved: &str) {
        // A trap has been logged, and has switched the plugin off.
        let _ = self.instance.load_settings(&self.id, saved);
    }
}

/// An sRGB-encoded color from a plugin, 0 to 1.
pub(crate) fn color32((r, g, b, a): (f32, f32, f32, f32)) -> Color32 {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(byte(r), byte(g), byte(b), byte(a))
}

/// Whether `shapes` can be drawn: not too many, numbers finite, sizes from
/// 0 to 100 points.
pub fn check_shapes(shapes: &[Shape]) -> Result<(), String> {
    if shapes.len() > MAX_SHAPES {
        return Err(format!("more than {MAX_SHAPES} shapes"));
    }
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let size = |s: f32| (0.0..=100.0).contains(&s);
    let ok = shapes.iter().all(|shape| match *shape {
        Shape::Line(l) => {
            let ((ax, ay, az), (bx, by, bz)) = (l.a, l.b);
            finite(&[ax, ay, az, bx, by, bz]) && size(l.width)
        }
        Shape::Marker(m) => {
            let (x, y, z) = m.center;
            finite(&[x, y, z]) && size(m.radius)
        }
    });
    if ok {
        Ok(())
    } else {
        Err("a shape with a position that isn't a number, or a size out of range".into())
    }
}
