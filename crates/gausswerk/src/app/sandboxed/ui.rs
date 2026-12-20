//! What the user sees of the sandboxed plugins: the Plugins window's
//! Installed tab (a card per plugin) and install button, and the dialog at start-up asking about plugins
//! waiting for a decision.

use eframe::egui;
use gw_plugin_api::{PluginInfo, PluginKey, Registry};

use super::{Decision, Sandboxed, SandboxedPlugins, State};
use crate::app::plugins::{adds_ui, card, found, names};

impl SandboxedPlugins {
    /// The Plugins window's button installing a plugin, with where they're
    /// kept: whether it was clicked.
    pub(in crate::app) fn install_ui(&self, ui: &mut egui::Ui) -> bool {
        let Some((place, hint)) = self.place() else {
            return false;
        };
        let clicked = ui.button("Install plugin…").on_hover_text(hint).clicked();
        ui.weak(place);
        ui.separator();
        clicked
    }

    /// The dialog at start-up asking about the plugins waiting for a
    /// decision, while there are any; for the app to act on.
    pub(in crate::app) fn prompt_ui(&mut self, ctx: &egui::Context) -> Option<Decision> {
        if !self.asking {
            return None;
        }
        let mut decision = None;
        let mut later = false;
        let modal = egui::Modal::new(egui::Id::new("plugin_rights")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading("Plugins asking for rights");
            ui.label(
                "These plugins load once you allow what they ask to do. They run \
                 sandboxed: they can do nothing else.",
            );
            for (i, plugin) in self.waiting() {
                ui.separator();
                plugin.title_ui(ui);
                plugin.rights_ui(ui);
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        decision = Some(Decision::Allow(i));
                    }
                    if ui.button("Don't allow").clicked() {
                        decision = Some(Decision::Refuse(i));
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Decide later").clicked() {
                    later = true;
                }
                ui.weak("Help → Plugins lists them.");
            });
        });
        // "Decide later", Escape or a click beside the dialog: it's asked
        // again at the next start.
        if later || (modal.should_close() && decision.is_none()) {
            self.asking = false;
        }
        decision
    }

    /// The Plugins window's Installed tab: a card per plugin installed
    /// whose name, file, id, description or what it adds holds `search`,
    /// with what the user can change.
    pub(in crate::app) fn list_ui(
        &self,
        ui: &mut egui::Ui,
        search: &str,
        registry: &Registry,
    ) -> Option<Decision> {
        let listed: Vec<_> = (self.plugins.iter().enumerate())
            .filter(|(_, p)| !matches!(p.state, State::Removed))
            .collect();
        if listed.is_empty() {
            ui.weak(
                "No plugins installed: install one above, or drop its .wasm file on the window.",
            );
            return None;
        }
        let mut decision = None;
        let mut any = false;
        for (i, plugin) in listed {
            let adds = (plugin.running()).and_then(|key| registry.plugins().find(|p| p.key == key));
            let manifest = plugin.manifest.as_ref();
            let own = [
                Some(plugin.name.as_str()),
                Some(plugin.file.as_str()),
                Some(plugin.id.as_str()),
            ];
            let description = manifest.and_then(|m| m.description.as_deref());
            let texts = own.into_iter().chain([description]).flatten();
            if !found(search, texts.chain(adds.iter().flat_map(names))) {
                continue;
            }
            any = true;
            if let Some(d) = card(ui, |ui| plugin.card_ui(ui, i, adds.as_ref())) {
                decision = Some(d);
            }
        }
        if !any {
            ui.weak("No plugin matches.");
        }
        decision
    }

    /// The keys the plugins installed run as, so the Built-in tab leaves
    /// them out.
    pub(in crate::app) fn installed_keys(&self) -> Vec<PluginKey> {
        self.plugins.iter().filter_map(Sandboxed::running).collect()
    }
}

impl Sandboxed {
    /// Its card's inside: its name and version with its on/off switch, what
    /// it does, what's wrong if anything, its buttons, and folded, the
    /// rest (rights, what it adds). `adds`: what it registered, if it runs.
    fn card_ui(
        &self,
        ui: &mut egui::Ui,
        i: usize,
        adds: Option<&PluginInfo<'_>>,
    ) -> Option<Decision> {
        let mut decision = None;
        let manifest = self.manifest.as_ref();
        ui.horizontal(|ui| {
            ui.strong(&self.name);
            if let Some(manifest) = manifest {
                ui.weak(&manifest.version);
            }
            // On is allowed: a switch for the states the user can turn
            // either way (one waiting asks below, and one starting, failed
            // or left out has nothing to switch).
            let on = match self.state {
                State::Loaded(_) => Some(true),
                State::Refused(_) | State::Revoked => Some(false),
                _ => None,
            };
            let Some(mut on) = on else { return };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hint = if on {
                    "Allowed: it runs. Off stops it now and at every start."
                } else {
                    "Not allowed: it doesn't run. On allows the rights under Details and starts it."
                };
                if ui.checkbox(&mut on, "On").on_hover_text(hint).changed() {
                    decision = Some(if on {
                        Decision::Allow(i)
                    } else {
                        Decision::Revoke(i)
                    });
                }
            });
        });
        if let Some(description) = manifest.and_then(|m| m.description.as_ref()) {
            ui.label(description);
        }
        if let Some(change) = &self.change {
            ui.strong(change);
        }
        let error = ui.visuals().error_fg_color;
        match &self.state {
            State::Waiting(_) => {
                let before = if self.replaces.is_some() {
                    " The version before runs until then."
                } else {
                    ""
                };
                ui.label(format!("Waiting for your decision.{before} It asks to:"));
                self.rights_ui(ui);
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        decision = Some(Decision::Allow(i));
                    }
                    if ui.button("Don't allow").clicked() {
                        decision = Some(Decision::Refuse(i));
                    }
                });
            }
            State::Starting => {
                ui.weak("Starting…");
            }
            State::Failed(why) => {
                let before = if self.replaces.is_some() {
                    " The version before still runs."
                } else {
                    ""
                };
                ui.colored_label(error, format!("Couldn't start: {why}{before}"));
            }
            State::Clash(first) => {
                ui.colored_label(error, format!("Not loaded: {first} has the same id."));
            }
            State::Loaded(_) | State::Refused(_) | State::Revoked | State::Removed => {}
        }
        // Asking is the card's state alone, kept by egui for the frames
        // between the clicks.
        let asking_id = ui.id().with(("remove plugin", &self.file));
        let asking = ui.data(|d| d.get_temp::<bool>(asking_id)).unwrap_or(false);
        ui.horizontal(|ui| {
            if !matches!(self.state, State::Starting | State::Clash(_))
                && ui
                    .button("Reload")
                    .on_hover_text(
                        "Starts it again from its file: a changed file is asked about first.",
                    )
                    .clicked()
            {
                decision = Some(Decision::Reload(i));
            }
            let hint = "Deletes the plugin's file and forgets what you allowed it.";
            if !asking && ui.button("Remove…").on_hover_text(hint).clicked() {
                ui.data_mut(|d| d.insert_temp(asking_id, true));
            }
        });
        if asking {
            ui.label(format!(
                "Remove {}? Its file is deleted: installing it again asks about its rights anew.",
                self.name
            ));
            ui.horizontal(|ui| {
                let yes = ui.button("Remove").clicked();
                if yes {
                    decision = Some(Decision::Remove(i));
                }
                if yes || ui.button("Cancel").clicked() {
                    ui.data_mut(|d| d.remove::<bool>(asking_id));
                }
            });
        }
        egui::CollapsingHeader::new("Details")
            .id_salt(("plugin details", &self.file))
            .show(ui, |ui| {
                ui.weak(format!("{} · {}", self.id, self.file));
                if let Some(homepage) = manifest.and_then(|m| m.homepage.as_ref()) {
                    // The address itself, not a label over it: it's the
                    // plugin's word, so the user sees where it goes.
                    ui.hyperlink(homepage);
                }
                if !matches!(self.state, State::Waiting(_)) {
                    ui.label("Rights:");
                    self.rights_ui(ui);
                }
                if let Some(adds) = adds {
                    adds_ui(ui, adds);
                }
            });
        decision
    }

    /// Its name and file, what changed since it was allowed, and what its
    /// manifest says about it: its id and version, what it does and where
    /// to read more.
    fn title_ui(&self, ui: &mut egui::Ui) {
        if self.name == self.file {
            ui.strong(&self.name);
        } else {
            ui.strong(format!("{} ({})", self.name, self.file));
        }
        if let Some(change) = &self.change {
            ui.strong(change);
        }
        let Some(manifest) = &self.manifest else {
            return;
        };
        ui.weak(format!("{} {}", manifest.id, manifest.version));
        if let Some(description) = &manifest.description {
            ui.label(description);
        }
        if let Some(homepage) = &manifest.homepage {
            // The address itself, not a label over it: it's the plugin's
            // word, so the user sees where it goes.
            ui.hyperlink(homepage);
        }
    }

    /// Its rights, one per line, those not allowed before marked as new,
    /// each with why it wants it if its manifest says.
    fn rights_ui(&self, ui: &mut egui::Ui) {
        for right in &self.rights {
            let new = !self.allowed_before.is_empty() && !self.allowed_before.contains(right.key());
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("• {}", right.description()));
                if new {
                    ui.strong("(new)");
                }
            });
            let reason = self.manifest.as_ref().and_then(|m| m.reasons.get(right));
            if let Some(reason) = reason {
                ui.indent(right.key(), |ui| {
                    ui.weak(format!("Why: {reason}"));
                });
            }
        }
    }
}
