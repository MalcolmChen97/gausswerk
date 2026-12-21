//! The sections of the active object, in the column's context area
//! ([`gw_plugin_api::PanelKind::Section`]), such as Placement, Look and
//! Light. Each is a row that can be read closed (its title, a dot while it
//! isn't at its defaults, its on/off toggles and a fact), and opens below
//! it, one at a time. Only those that apply to the active object show, in
//! the order their [`gw_plugin_api::Section`]s give.

use eframe::egui;
use gw_core::Document;
use gw_plugin_api::{ActiveObject, Busy, EditorContext, Panel, PanelKind, icons};

use super::GausswerkApp;
use super::shared::Shared;

/// The section open for each kind of object: switching between a splat
/// layer, a mesh layer, a node, a crop volume, a measurement, a saved view,
/// a camera path and the scene keeps each one's. Also a section asked for,
/// to unfold next frame.
#[derive(Default)]
pub(super) struct OpenSections {
    splats: Open,
    meshes: Open,
    nodes: Open,
    volumes: Open,
    measurements: Open,
    views: Open,
    paths: Open,
    scene: Open,
    /// A section to unfold next frame, by title: it was asked for (from the
    /// palette or a plugin).
    pub(super) reveal: Option<String>,
}

/// Which section is open for a kind of object.
#[derive(Default)]
enum Open {
    /// None picked yet: the first one is open.
    #[default]
    First,
    /// The one with this title, or none (all folded).
    Picked(Option<String>),
}

impl OpenSections {
    fn for_object(&mut self, object: ActiveObject, doc: &Document) -> &mut Open {
        match object {
            ActiveObject::Scene => &mut self.scene,
            ActiveObject::Node { .. } => &mut self.nodes,
            ActiveObject::CropVolume { .. } => &mut self.volumes,
            ActiveObject::Measurement(_) => &mut self.measurements,
            ActiveObject::View(_) => &mut self.views,
            ActiveObject::Path(_) => &mut self.paths,
            ActiveObject::Layer(layer) if doc.layers()[layer].is_mesh() => &mut self.meshes,
            // Kinds of object to come share the splat layers' until they
            // get one of their own.
            _ => &mut self.splats,
        }
    }
}

impl GausswerkApp {
    pub(super) fn sections_ui(&mut self, ui: &mut egui::Ui) {
        let camera = self.camera_focus();
        let busy = self.busy();
        // Sections change the scene directly: disabled, saying why, while a
        // job, a save or a command's preview holds edits back. Not while a
        // selection is worked out: that takes a frame or two, and they'd
        // flicker.
        let held = Busy {
            selection: false,
            ..busy.clone()
        }
        .why_no_edit();
        let reveal = self.open_sections.reveal.take();
        let (Some(doc), Some(target)) = (self.session.document(), self.target.frame) else {
            ui.label(egui::RichText::new("Open a file to edit.").weak());
            return;
        };
        let object = Shared::active_object(self.shared.active_object, doc);
        let open = self.open_sections.for_object(object, doc);
        if reveal.is_some() {
            *open = Open::Picked(reveal);
        }
        let panels = self.registry.panels_mut();
        let mut sections: Vec<_> = panels
            .iter()
            .enumerate()
            .filter_map(|(i, p)| match p.about().kind {
                PanelKind::Section(section) => Some((i, section)),
                _ => None,
            })
            .filter(|(_, s)| s.applies_to.object(object, doc))
            .collect();
        sections.sort_by_cached_key(|&(i, s)| {
            let about = panels[i].about();
            (s.group, about.order, about.name.to_owned())
        });
        let mut ctx = self
            .shared
            .context(doc, busy, target, camera, &mut self.frame_actions);
        if let Open::First = open {
            let first = sections
                .first()
                .map(|&(i, _)| panels[i].about().name.to_owned());
            *open = Open::Picked(first);
        }
        // Picked just above.
        let Open::Picked(open) = open else {
            return;
        };
        for (row, (i, _)) in sections.into_iter().enumerate() {
            let panel = panels[i].as_mut();
            ctx.set_asker(Some(gw_plugin_api::Asker::Panel(i)));
            // `title()` borrows the panel, which `ui` needs mutably.
            let title = panel.about().name.to_owned();
            let is_open = open.as_ref() == Some(&title);
            let line = row > 0;
            if section_row(
                ui,
                (&title, is_open, line),
                held.as_deref(),
                panel,
                &mut ctx,
            ) {
                *open = (!is_open).then(|| title.clone());
            }
            // A section of another object's opens as it was, not animated.
            let id = ui.id().with(("section", &title, object));
            super::folding::fold_body(ui, id, open.as_ref() == Some(&title), |ui| {
                let body = ui.add_enabled_ui(held.is_none(), |ui| {
                    ui.indent(("section", &title), |ui| panel.ui(ui, &mut ctx));
                });
                if let Some(why) = &held {
                    body.response.on_disabled_hover_text(why);
                }
                ui.add_space(6.0);
            });
        }
    }
}

/// The row of section `title`: a hairline above if `line`, its title, a
/// dot while it's edited ([`edited_dot`]), then at the right end the fold arrow, its row
/// controls (disabled while `held`, with the reason) and its summary. A click on the row, off its controls, opens or
/// folds it: returns whether it was clicked. The row is one button for
/// assistive technology and tests, named by the title, so the title is
/// painted, not a label of its own.
fn section_row(
    ui: &mut egui::Ui,
    (title, open, line): (&str, bool, bool),
    held: Option<&str>,
    panel: &mut dyn Panel,
    ctx: &mut EditorContext<'_>,
) -> bool {
    let height = ui.spacing().interact_size.y + 10.0;
    let width = ui.available_width();
    let (rect, row) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    row.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, open, title));
    let visuals = ui.visuals().clone();
    if line {
        ui.painter().hline(
            rect.x_range(),
            rect.top(),
            visuals.widgets.noninteractive.bg_stroke,
        );
    }
    let text = if row.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(title.to_owned(), font, text);
    let name = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
        galley.size(),
    );
    // Strong, as headings are: drawn twice, a hair apart.
    ui.painter().galley(name.min, galley.clone(), text);
    ui.painter()
        .galley(name.min + egui::vec2(0.4, 0.0), galley, text);
    let shows = panel.row(ctx);
    if shows.edited {
        edited_dot(
            ui,
            (title, name.right() + 9.0, rect.center().y),
            shows.resettable,
            held,
            panel,
            ctx,
        );
    }
    let right = egui::Rect::from_min_max(egui::pos2(name.right() + 20.0, rect.top()), rect.max);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(right)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            // Text the row's click goes through: selectable text takes it.
            ui.style_mut().interaction.selectable_labels = false;
            let arrow = if open {
                icons::CARET_DOWN
            } else {
                icons::CARET_RIGHT
            };
            ui.label(egui::RichText::new(arrow).color(visuals.weak_text_color()));
            let controls = ui.add_enabled_ui(held.is_none(), |ui| panel.row_ui(ui, ctx));
            if let Some(why) = held {
                controls.response.on_disabled_hover_text(why);
            }
            if let Some(summary) = shows.summary {
                ui.add(egui::Label::new(egui::RichText::new(summary).weak()).truncate());
            }
        },
    );
    row.clicked()
}

/// The dot at (`x`, `y`) on the row of section `title`, which isn't at its
/// defaults. If the section can reset, the dot is a button that does,
/// shown as ↺ under the pointer; not while edits are `held`, which its
/// tooltip then says.
fn edited_dot(
    ui: &mut egui::Ui,
    (title, x, y): (&str, f32, f32),
    resettable: bool,
    held: Option<&str>,
    panel: &mut dyn Panel,
    ctx: &mut EditorContext<'_>,
) {
    let dot = egui::pos2(x, y);
    let at = egui::Rect::from_center_size(dot, egui::vec2(16.0, 16.0));
    let resets = resettable && held.is_none();
    let sense = if resets {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(at, ui.id().with(("edited", title)), sense);
    let accent = ui.visuals().hyperlink_color;
    if resets && response.hovered() {
        ui.painter().text(
            dot,
            egui::Align2::CENTER_CENTER,
            icons::ARROW_COUNTER_CLOCKWISE,
            egui::TextStyle::Body.resolve(ui.style()),
            accent,
        );
    } else {
        ui.painter().circle_filled(dot, 3.0, accent);
    }
    if !resettable {
        response.on_hover_text("Changed from its defaults.");
        return;
    }
    // Not "Reset {title}": a value of the section may be named as it is.
    let name = format!("Reset {title} section");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, resets, &name));
    let response = match held {
        Some(why) => response.on_hover_text(format!("Changed from its defaults. {why}")),
        None => response.on_hover_text("Changed from its defaults. Click to reset them all."),
    };
    if response.clicked() {
        panel.reset(ctx);
    }
}
