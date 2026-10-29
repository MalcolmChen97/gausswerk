//! Workspaces: named dock layouts for kinds of work, switched with the tabs
//! in the menu bar (or Ctrl+PageUp/PageDown). Each keeps the changes made to
//! its layout; Window → Reset layout puts back the one it started with. The
//! built-in ones can't be deleted; the user's own start as a copy of the
//! layout they were made from.

use eframe::egui;
use egui_dock::DockState;
use gw_plugin_api::icons;

use super::dock::{self, PanelInfo, Tab};
use super::{GausswerkApp, panel_infos};

/// The workspaces that come with the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Builtin {
    Edit,
    Setup,
    View,
}

impl Builtin {
    pub const ALL: [Builtin; 3] = [Self::Edit, Self::Setup, Self::View];

    fn name(self) -> &'static str {
        match self {
            Self::Edit => "Editing",
            Self::Setup => "Scene Setup",
            Self::View => "Viewing",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Edit => "Layers, properties and history beside the viewport",
            Self::Setup => "Lighting and the capture up front, for setting the scene up",
            Self::View => "Just the viewport, for looking around",
        }
    }

    fn layout(self, panels: &[PanelInfo]) -> DockState<Tab> {
        match self {
            Self::Edit => dock::default_layout(panels),
            Self::Setup => dock::setup_layout(panels),
            Self::View => DockState::new(vec![Tab::Viewport]),
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Workspace {
    pub name: String,
    /// `None` for one the user made.
    pub builtin: Option<Builtin>,
    /// For one the user made: the layout it was made with, for Reset layout.
    pub original: Option<DockState<Tab>>,
    /// Its layout while another one is active (the active one's is
    /// `GausswerkApp::dock`, and this a stale copy).
    pub dock: DockState<Tab>,
    /// [`dock::known_tabs`] when it was saved.
    pub known: Vec<String>,
}

impl Workspace {
    fn builtin(builtin: Builtin, panels: &[PanelInfo]) -> Self {
        Self {
            name: builtin.name().to_owned(),
            builtin: Some(builtin),
            original: None,
            dock: builtin.layout(panels),
            known: dock::known_tabs(panels),
        }
    }

    /// The layout it starts with.
    fn original(&self, panels: &[PanelInfo]) -> DockState<Tab> {
        match (self.builtin, &self.original) {
            (Some(builtin), _) => builtin.layout(panels),
            (None, Some(original)) => original.clone(),
            (None, None) => dock::default_layout(panels),
        }
    }

    pub fn hint(&self) -> &str {
        self.builtin.map_or("A workspace you made", Builtin::hint)
    }
}

pub struct Workspaces {
    pub list: Vec<Workspace>,
    pub active: usize,
}

impl Workspaces {
    /// The built-in ones, the first active.
    pub fn new(panels: &[PanelInfo]) -> Self {
        Self {
            list: Builtin::ALL
                .iter()
                .map(|b| Workspace::builtin(*b, panels))
                .collect(),
            active: 0,
        }
    }

    /// The saved workspaces, with the app's layout as of now (`dock`), and
    /// the active one's layout to use. `legacy` is the single layout saved
    /// before there were workspaces (the first one's then).
    pub fn restore(
        saved: Vec<Workspace>,
        active: usize,
        legacy: DockState<Tab>,
        panels: &[PanelInfo],
    ) -> (Self, DockState<Tab>) {
        let mut workspaces = Self::new(panels);
        if saved.is_empty() {
            workspaces.list[0].dock = dock::with_panels(legacy, panels, None);
        } else {
            workspaces.list = saved
                .into_iter()
                .map(|mut w| {
                    w.dock = dock::with_panels(w.dock, panels, Some(&w.known));
                    w.original = w
                        .original
                        .map(|o| dock::with_panels(o, panels, Some(&w.known)));
                    w
                })
                .collect();
            workspaces.active = active.min(workspaces.list.len() - 1);
            // Ones added to the app since.
            for builtin in Builtin::ALL {
                if !workspaces.list.iter().any(|w| w.builtin == Some(builtin)) {
                    workspaces.list.push(Workspace::builtin(builtin, panels));
                }
            }
        }
        let dock = workspaces.list[workspaces.active].dock.clone();
        (workspaces, dock)
    }

    /// All of them as they are now, `dock` being the active one's layout.
    pub fn to_save(&self, dock: &DockState<Tab>, panels: &[PanelInfo]) -> Vec<Workspace> {
        let known = dock::known_tabs(panels);
        let mut list = self.list.clone();
        list[self.active].dock = dock.clone();
        for w in &mut list {
            w.known.clone_from(&known);
        }
        list
    }
}

/// A change to the workspaces asked for in the menu bar, made once it's drawn.
enum Change {
    Switch(usize),
    Reset(usize),
    Delete(usize),
    New,
}

impl GausswerkApp {
    /// Makes workspace `i` the active one, keeping the layout of the one
    /// that was.
    pub(super) fn switch_workspace(&mut self, i: usize) {
        let ws = &mut self.workspaces;
        if i == ws.active || i >= ws.list.len() {
            return;
        }
        // `mem::replace` moves the layout out, leaving an empty one in its
        // place (moving out of a field behind `&mut` needs a replacement).
        let layout = std::mem::replace(&mut ws.list[i].dock, DockState::new(Vec::new()));
        ws.list[ws.active].dock = std::mem::replace(&mut self.dock, layout);
        ws.active = i;
    }

    /// The next (`step` 1) or previous (-1) workspace, wrapping around.
    pub(super) fn cycle_workspace(&mut self, step: isize) {
        let n = self.workspaces.list.len() as isize;
        let i = (self.workspaces.active as isize + step).rem_euclid(n);
        self.switch_workspace(i as usize);
    }

    /// A new workspace with the current layout, made active.
    pub(super) fn new_workspace(&mut self) {
        let list = &mut self.workspaces.list;
        let name = (2..)
            .map(|n| format!("Workspace {n}"))
            .find(|name| !list.iter().any(|w| w.name == *name))
            .expect("some number is free");
        let panels = panel_infos(&mut self.registry);
        self.workspaces.list.push(Workspace {
            name,
            builtin: None,
            original: Some(self.dock.clone()),
            dock: self.dock.clone(),
            known: dock::known_tabs(&panels),
        });
        self.switch_workspace(self.workspaces.list.len() - 1);
    }

    /// Puts the active workspace's layout back to the one it started with.
    pub(super) fn reset_layout(&mut self) {
        let panels = panel_infos(&mut self.registry);
        self.dock = self.workspaces.list[self.workspaces.active].original(&panels);
    }

    /// Deletes workspace `i` if the user made it; a neighbor becomes active
    /// if it was.
    fn delete_workspace(&mut self, i: usize) {
        if self.workspaces.list[i].builtin.is_some() {
            return;
        }
        if i == self.workspaces.active {
            // There's always another: the built-in ones can't be deleted.
            self.switch_workspace(if i == 0 { 1 } else { i - 1 });
        }
        self.workspaces.list.remove(i);
        if self.workspaces.active > i {
            self.workspaces.active -= 1;
        }
    }

    /// The workspaces' tabs in the menu bar; right-click one to rename,
    /// reset or delete it.
    pub(super) fn workspace_tabs(&mut self, ui: &mut egui::Ui) {
        let mut change = None;
        let active = self.workspaces.active;
        for (i, ws) in self.workspaces.list.iter_mut().enumerate() {
            let shown = if ws.name.trim().is_empty() {
                "Workspace"
            } else {
                &ws.name
            };
            let response = ui
                .selectable_label(i == active, shown)
                .on_hover_text(ws.hint());
            if response.clicked() {
                change = Some(Change::Switch(i));
            }
            response.context_menu(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    let edit = ui.text_edit_singleline(&mut ws.name);
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        ui.close();
                    }
                });
                if ui.button("Reset Layout").clicked() {
                    change = Some(Change::Reset(i));
                    ui.close();
                }
                if ws.builtin.is_none() && ui.button("Delete").clicked() {
                    change = Some(Change::Delete(i));
                    ui.close();
                }
            });
        }
        if ui
            .small_button(icons::PLUS)
            .on_hover_text("New workspace with this layout")
            .clicked()
        {
            change = Some(Change::New);
        }
        match change {
            Some(Change::Switch(i)) => self.switch_workspace(i),
            Some(Change::Reset(i)) => {
                self.switch_workspace(i);
                self.reset_layout();
            }
            Some(Change::Delete(i)) => self.delete_workspace(i),
            Some(Change::New) => self.new_workspace(),
            None => {}
        }
    }
}
