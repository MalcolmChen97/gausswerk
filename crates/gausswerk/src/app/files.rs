//! Files coming in and going out: splat and mesh files imported as layers
//! or opened as a new scene, and the visible layers saved as a splat or
//! mesh file.

use eframe::egui;
use glam::Mat4;
use gw_core::layer::export_meshes;
use gw_core::mesh::MeshFile;
use gw_core::{Edit, NewLayer, SplatCloud};
use gw_plugin_api::{mesh_file_document, mesh_file_edit, splats_to_write};
use gw_plugin_kit::widgets::format_count;

use super::GausswerkApp;
use super::toasts::Notice;

/// A file name without its extension.
pub(super) fn file_stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

impl GausswerkApp {
    /// Adds a loaded file as a new layer.
    pub(super) fn import_layer(&mut self, name: String, cloud: SplatCloud) {
        if !self.can_edit() {
            return;
        }
        let add = Edit::AddLayer {
            name: file_stem(&name).into(),
            content: NewLayer::Splats(cloud),
            settings: Vec::new(),
            select: false,
        };
        self.edit(format!("Import {name}"), add);
    }

    /// Opens a mesh file, or imports it into the scene (as one step): a
    /// mesh layer for its meshes and a splat layer for each of its splats.
    pub(super) fn load_mesh_file(&mut self, name: String, file: MeshFile, import: bool) {
        // `apply_loaded` warned of what's left out.
        let up = self.up_axis();
        if import {
            if self.can_edit() {
                let edit = mesh_file_edit(file_stem(&name), file, up);
                self.edit(format!("Import {name}"), edit);
            }
            return;
        }
        match mesh_file_document(file_stem(&name), file, up) {
            Ok(doc) => self.new_scene(name, doc),
            Err(e) => self.notify(Notice::Error, format!("{name}: {e}")),
        }
    }

    /// Saves the visible layers, flattened (layer transforms and colors baked
    /// in, deleted splats left out).
    pub(super) fn save_as(
        &mut self,
        ctx: &egui::Context,
        format: std::sync::Arc<dyn gw_plugin_api::SplatFormat>,
    ) {
        let Some(doc) = self.session.document() else {
            return;
        };
        let cloud = splats_to_write(&*format, doc);
        let stem = self
            .project
            .file_name
            .rsplit_once('.')
            .map_or(self.project.file_name.as_str(), |(stem, _)| stem);
        let stem = if stem.is_empty() { "scene" } else { stem };
        let extension = format.extensions().first().copied().unwrap_or("splats");
        let name = format!("{stem}.{extension}");
        let count = cloud.len();
        if self.loader.save_dialog(
            ctx,
            &name,
            cloud,
            self.session.shared.view_settings.mip_filter,
            format,
        ) {
            self.toasts.status = format!("Saving {} splats…", format_count(count));
        }
    }

    /// Saves the visible mesh layers as `format` (glTF keeps their node
    /// trees, materials and textures; PLY is one mesh with vertex colors).
    /// Layer transforms and colors are baked in.
    pub(super) fn save_mesh_as(
        &mut self,
        ctx: &egui::Context,
        format: std::sync::Arc<dyn gw_plugin_api::MeshFormat>,
    ) {
        let Some(doc) = self.session.document() else {
            return;
        };
        // Most formats are Y-up; some keep the scene's axes, to line up
        // with the splats in other tools.
        let root = if format.writes_y_up() {
            Mat4::from_quat(self.up_axis().to_y_up())
        } else {
            Mat4::IDENTITY
        };
        let scene = export_meshes(doc, root);
        let triangles = scene.stats().triangles;
        if triangles == 0 {
            self.notify(Notice::Info, "No visible mesh layer to save.");
            return;
        }
        let stem = self
            .project
            .file_name
            .rsplit_once('.')
            .map_or(self.project.file_name.as_str(), |(stem, _)| stem);
        let stem = if stem.is_empty() { "scene" } else { stem };
        let extension = format.extensions().first().copied().unwrap_or("mesh");
        let name = format!("{stem}_mesh.{extension}");
        if self.loader.save_mesh_dialog(ctx, &name, format, scene) {
            self.toasts.status = format!("Saving {} triangles…", format_count(triangles));
        }
    }
}
