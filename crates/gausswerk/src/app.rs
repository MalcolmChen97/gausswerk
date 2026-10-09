use eframe::egui;

pub struct GausswerkApp {
    registry: gw_plugin_api::Registry,
}

impl GausswerkApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let backend = cc
            .wgpu_render_state
            .as_ref()
            .map(|rs| format!("{:?}", rs.adapter.get_info().backend))
            .unwrap_or_else(|| "none".into());
        log::info!("wgpu backend: {backend}");

        let mut registry = gw_plugin_api::Registry::default();
        gw_tools::register_all(&mut registry);

        Self { registry }
    }
}

impl eframe::App for GausswerkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open…").clicked() {
                        // TODO: gw_io import
                        ui.close();
                    }
                });
            });
        });

        egui::Panel::left("tools").show(ui, |ui| {
            ui.heading("Tools");
            for plugin in self.registry.plugins() {
                ui.label(plugin.name());
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.centered_and_justified(|ui| {
                ui.label("Viewport — splat renderer goes here");
            });
        });
    }
}
