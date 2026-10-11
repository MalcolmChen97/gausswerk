use eframe::{egui, egui_wgpu};
use gw_core::SplatCloud;
use gw_render::{OrbitCamera, SplatRenderer};

use crate::loader::Loader;
use crate::viewport::{self, ViewportResources};

pub struct GausswerkApp {
    registry: gw_plugin_api::Registry,
    /// `None` if wgpu is unavailable or can't run the splat pipeline (e.g. WebGL).
    render_state: Option<egui_wgpu::RenderState>,
    loader: Loader,
    cloud: Option<SplatCloud>,
    camera: OrbitCamera,
    /// Highest spherical-harmonic degree to render (0 = no view-dependent color).
    max_sh_degree: u32,
    status: String,
}

impl GausswerkApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut status = String::from("Open a 3DGS .ply file (File → Open… or drag and drop).");

        let render_state = cc.wgpu_render_state.clone().filter(|rs| {
            let info = rs.adapter.get_info();
            log::info!("wgpu backend: {:?} on {}", info.backend, info.name);
            let supported = SplatRenderer::is_supported(&rs.device);
            if !supported {
                status = "This GPU backend lacks storage buffers; splats can't be shown. \
                          In a browser, use one with WebGPU support."
                    .into();
            }
            supported
        });
        if let Some(rs) = &render_state {
            let renderer = SplatRenderer::new(&rs.device, rs.target_format);
            rs.renderer
                .write()
                .callback_resources
                .insert(ViewportResources {
                    renderer,
                    splats: None,
                });
        }

        let mut registry = gw_plugin_api::Registry::default();
        gw_tools::register_all(&mut registry);

        // Only mutated on native, where a file can be passed on the command line.
        #[cfg_attr(target_arch = "wasm32", expect(unused_mut))]
        let mut loader = Loader::default();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = std::env::args_os().nth(1) {
            loader.load_path(&cc.egui_ctx, path.into());
        }

        Self {
            registry,
            render_state,
            loader,
            cloud: None,
            camera: OrbitCamera::default(),
            max_sh_degree: 3,
            status,
        }
    }

    fn receive_loaded_files(&mut self) {
        while let Some(result) = self.loader.poll() {
            match result {
                Ok(loaded) => self.set_cloud(loaded.name, loaded.cloud),
                Err(msg) if msg.is_empty() => {} // dialog cancelled
                Err(msg) => {
                    log::error!("{msg}");
                    self.status = msg;
                }
            }
        }
    }

    fn set_cloud(&mut self, name: String, cloud: SplatCloud) {
        let Some(rs) = &self.render_state else {
            return;
        };
        let mut renderer = rs.renderer.write();
        let Some(res) = renderer.callback_resources.get_mut::<ViewportResources>() else {
            return;
        };
        match res.renderer.upload(&rs.device, &cloud) {
            Ok(splats) => {
                self.status = format!(
                    "{name}: {} splats, SH degree {}",
                    cloud.len(),
                    splats.sh_degree()
                );
                res.splats = Some(splats);
                self.camera.frame_points(&cloud.positions);
                self.cloud = Some(cloud);
            }
            Err(e) => self.status = format!("{name}: {e}"),
        }
    }
}

impl eframe::App for GausswerkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.loader.handle_dropped_files(&ctx);
        self.receive_loaded_files();

        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open…").clicked() {
                        ui.close();
                        self.loader.open_dialog(&ctx);
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button("Frame scene").clicked() {
                        if let Some(cloud) = &self.cloud {
                            self.camera.frame_points(&cloud.positions);
                        }
                        ui.close();
                    }
                    ui.checkbox(&mut self.camera.up_is_neg_y, "Up is −Y (COLMAP)");
                    ui.add(
                        egui::Slider::new(&mut self.max_sh_degree, 0..=3)
                            .text("SH degree (view-dependent color)"),
                    );
                });
            });
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.loader.is_busy() {
                    ui.spinner();
                    ui.label("Loading…");
                } else {
                    ui.label(&self.status);
                }
            });
        });

        egui::Panel::left("tools").show(ui, |ui| {
            ui.heading("Tools");
            for plugin in self.registry.plugins() {
                ui.label(plugin.name());
            }
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::from_gray(20)))
            .show(ui, |ui| {
                if self.render_state.is_some() {
                    if ui.input(|i| i.key_pressed(egui::Key::F))
                        && let Some(cloud) = &self.cloud
                    {
                        self.camera.frame_points(&cloud.positions);
                    }
                    viewport::show(ui, &mut self.camera, self.max_sh_degree);
                } else {
                    ui.centered_and_justified(|ui| ui.label(&self.status));
                }
            });
    }
}
