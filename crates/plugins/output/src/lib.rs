//! Output: pictures of the scene to show elsewhere, and the views they're
//! taken from (`views.rs`, `paths.rs`); Render Video (`video.rs`) flies a
//! camera path into a video file. Render Image draws the
//! view as the viewport shows it (lit, with its meshes and background, but
//! without the grid, the selection's tint or handles) at the size asked for,
//! and saves it as an image file.

mod draw;
pub mod framing;
mod handles;
pub mod path;
mod paths;
pub mod video;
pub mod views;

use gw_io::picture::{PictureFormat, write_picture};
use gw_plugin_api::egui::{self, Color32};
use gw_plugin_api::{
    Answer, CommandAction, EditorContext, FileTarget, JobOutput, OverlayContext, Panel, PanelAbout,
    PanelKind, Request, RequestId, Role, ViewCamera, ViewInfo, ViewOutput, ViewRequest, icons,
    serde, serde_json,
};
use gw_plugin_kit::widgets::{PanelJob, checkbox_line, labeled_line, value_line};

/// The Output plugin.
pub struct OutputPlugin;

/// The plugin, as the app registers it: its build script calls
/// `plugin()` of each plugin crate whose feature is on.
pub fn plugin() -> impl gw_plugin_api::Plugin {
    OutputPlugin
}

impl gw_plugin_api::Plugin for OutputPlugin {
    fn id(&self) -> &str {
        "gausswerk.output"
    }

    fn name(&self) -> &str {
        "Output"
    }

    fn register(&self, registry: &mut gw_plugin_api::Registry) {
        registry.register_panel(RenderImagePanel::default());
        registry.register_panel(video::RenderVideoPanel::default());
        // Playing a path hides the views' cameras as well as its own.
        let playing = draw::Playing::default();
        registry.register_panel(views::ViewSection::new(playing.clone()));
        registry.register_menu_item(views::SaveView);
        registry.register_panel(paths::PathSection::new(playing));
        registry.register_menu_item(paths::NewPath);
    }
}

/// How big a picture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(crate = "gw_plugin_api::serde")]
pub enum Size {
    /// The viewport's size in pixels.
    Viewport,
    Hd,
    FullHd,
    Uhd,
    Square,
    /// [`ImageSettings::custom`].
    Custom,
}

impl Size {
    const ALL: [Size; 6] = [
        Self::Viewport,
        Self::Hd,
        Self::FullHd,
        Self::Uhd,
        Self::Square,
        Self::Custom,
    ];

    /// Its pixels, if it has a size of its own.
    fn fixed(self) -> Option<[u32; 2]> {
        match self {
            Self::Hd => Some([1280, 720]),
            Self::FullHd => Some([1920, 1080]),
            Self::Uhd => Some([3840, 2160]),
            Self::Square => Some([2048, 2048]),
            Self::Viewport | Self::Custom => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Viewport => "Viewport",
            Self::Hd => "HD",
            Self::FullHd => "Full HD",
            Self::Uhd => "4K",
            Self::Square => "Square",
            Self::Custom => "Custom",
        }
    }
}

/// The largest side a picture may have here; the GPU may allow less
/// (8192 pixels is what every one allows), which the render then says.
const MOST_PIXELS: u32 = 16384;

/// Render Image's settings, kept between sessions.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
pub struct ImageSettings {
    pub size: Size,
    /// The size for [`Size::Custom`], in pixels.
    pub custom: [u32; 2],
    pub jpeg: bool,
    /// JPEG's quality, 1–100.
    pub quality: u8,
    /// Leave the background out (PNG only).
    pub transparent: bool,
}

impl Default for ImageSettings {
    fn default() -> Self {
        Self {
            size: Size::FullHd,
            custom: [1920, 1080],
            jpeg: false,
            quality: 90,
            transparent: false,
        }
    }
}

impl ImageSettings {
    /// The picture's size for a viewport `viewport` pixels big.
    pub fn pixels(&self, viewport: [f32; 2]) -> [u32; 2] {
        let size = match self.size {
            Size::Viewport => viewport.map(|v| v.round() as u32),
            Size::Custom => self.custom,
            fixed => fixed.fixed().unwrap_or(self.custom),
        };
        size.map(|v| v.clamp(1, MOST_PIXELS))
    }

    pub fn format(&self) -> PictureFormat {
        if self.jpeg {
            PictureFormat::Jpeg {
                quality: self.quality,
            }
        } else {
            PictureFormat::Png
        }
    }

    /// Whether the background is left out: only formats with alpha can.
    pub fn leaves_out_background(&self) -> bool {
        self.transparent && self.format().has_alpha()
    }
}

/// A render waiting for the file it's saved to.
struct Asked {
    id: RequestId,
    camera: ViewCamera,
    format: PictureFormat,
    transparent: bool,
}

/// Render Image: a set-up-and-run command whose result is a file, not an
/// edit, so it stays set up and the toast says what it saved.
#[derive(Default)]
pub struct RenderImagePanel {
    settings: ImageSettings,
    /// The viewport's camera and size in pixels, as last drawn.
    seen: Option<(ViewInfo, [f32; 2])>,
    asked: Option<Asked>,
    job: PanelJob,
}

impl RenderImagePanel {
    /// The file name offered: the active layer's, without its extension.
    fn file_name(ctx: &EditorContext<'_>, format: PictureFormat) -> String {
        let doc = ctx.document();
        let name = doc
            .layers()
            .get(doc.active_layer())
            .map_or("Render", |layer| layer.name.as_str());
        let stem = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && ext.len() <= 4 => stem,
            _ => name,
        };
        format!("{stem}.{}", format.extension())
    }

    /// Draws the picture's camera's view of the scene and saves it to
    /// `file`.
    fn render(&mut self, ctx: &mut EditorContext<'_>, asked: Asked, file: FileTarget) {
        let view = ctx.view_settings();
        let request = ViewRequest {
            mip_filter: view.mip_filter,
            max_sh_degree: view.max_sh_degree,
            progress_share: 0.8,
            ..ViewRequest::new(
                vec![asked.camera],
                ViewOutput::Shown {
                    transparent: asked.transparent,
                },
            )
        };
        let format = asked.format;
        let handle = ctx.run_view_job(
            "Render Image",
            request,
            |_, image| image.into_shown(),
            move |views, _progress| {
                let Some(Some(picture)) = views.into_iter().next() else {
                    return Err("The render didn't come back.".into());
                };
                let (w, h) = (picture.width, picture.height);
                file.write(|out| {
                    write_picture(w, h, picture.bytes(), format, out).map_err(|e| e.to_string())
                })?;
                Ok(JobOutput {
                    message: format!("Saved {} ({w} × {h}).", file.name()),
                    ..Default::default()
                })
            },
        );
        self.job.start(handle);
    }
}

impl Panel for RenderImagePanel {
    fn about(&self) -> PanelAbout<'_> {
        PanelAbout {
            kind: PanelKind::Command(Role::Output),
            icon: icons::IMAGE,
            description: "Saves the view as an image file, as the viewport shows it without its \
                          grid and handles.",
            keywords: &[
                "screenshot",
                "export",
                "picture",
                "snapshot",
                "still",
                "png",
                "jpeg",
            ],
            order: 0,
            ..PanelAbout::new("render-image", "Render Image")
        }
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let why_not = ctx
            .why_no_job()
            .or(self
                .job
                .is_running()
                .then(|| "Rendering. Wait for it to finish.".into()))
            .or(self
                .seen
                .is_none()
                .then(|| "Show the viewport first.".into()));
        let outcome = self.seen.map_or_else(String::new, |(_, viewport)| {
            let [w, h] = self.settings.pixels(viewport);
            let format = if self.settings.jpeg { "JPEG" } else { "PNG" };
            let see_through = if self.settings.leaves_out_background() {
                ", see-through"
            } else {
                ""
            };
            format!("{w} × {h} {format}{see_through}")
        });
        Some(CommandAction {
            hint: "Renders what the frame in the viewport holds and asks where to save it.".into(),
            why_not,
            outcome,
            ..CommandAction::new("Render")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        let Some((view, viewport)) = self.seen else {
            return;
        };
        let size = self.settings.pixels(viewport);
        let format = self.settings.format();
        let id = RequestId::new();
        self.asked = Some(Asked {
            id,
            camera: framing::picture_camera(view, viewport, size),
            format,
            transparent: self.settings.leaves_out_background(),
        });
        let request = Request::SaveFile {
            name: Self::file_name(ctx, format),
            description: format.description().into(),
            extension: format.extension().into(),
        };
        ctx.ask(id, request);
    }

    fn answered(&mut self, id: RequestId, answer: Answer, ctx: &mut EditorContext<'_>) {
        let Some(asked) = self.asked.take_if(|asked| asked.id == id) else {
            return;
        };
        // `None` inside: the user cancelled the dialog, and nothing happens.
        if let Some(Some(file)) = answer.into_file() {
            self.render(ctx, asked, file);
        }
    }

    fn viewport_overlay(&mut self, ctx: &OverlayContext<'_>) {
        let rect = ctx.rect();
        let ppp = ctx.painter().ctx().pixels_per_point();
        let viewport = [rect.width() * ppp, rect.height() * ppp];
        self.seen = Some((ctx.view(), viewport));
        if ctx.is_open() {
            let size = self.settings.pixels(viewport);
            frame_overlay(
                ctx.painter(),
                rect,
                framing::frame_in_viewport(viewport, size),
            );
        }
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(&self.settings).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(settings) = serde_json::from_str(saved) {
            self.settings = settings;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _ctx: &mut EditorContext<'_>) {
        // What it can't do is the button's, the saved file the toast's.
        self.job.poll();
        let viewport = self.seen.map_or([1.0; 2], |(_, v)| v);
        let d = ImageSettings::default();
        let s = &mut self.settings;
        value_line(
            ui,
            "Size",
            (&mut s.size, &d.size),
            d.size.label(),
            |ui, size| {
                egui::ComboBox::from_id_salt("render size")
                    .selected_text(size.label())
                    .show_ui(ui, |ui| {
                        for choice in Size::ALL {
                            let text = match choice.fixed() {
                                Some([w, h]) => format!("{}  {w} × {h}", choice.label()),
                                None => choice.label().to_owned(),
                            };
                            ui.selectable_value(size, choice, text);
                        }
                    })
                    .response
            },
        );
        if s.size == Size::Custom {
            labeled_line(ui, "Pixels", |ui| {
                for (k, tip) in [(0, "Width in pixels."), (1, "Height in pixels.")] {
                    if k == 1 {
                        ui.label("×");
                    }
                    ui.add(egui::DragValue::new(&mut s.custom[k]).range(1..=MOST_PIXELS))
                        .on_hover_text(tip);
                }
            });
        } else if s.size == Size::Viewport {
            let [w, h] = s.pixels(viewport);
            labeled_line(ui, "Pixels", |ui| ui.weak(format!("{w} × {h}")));
        }
        value_line(ui, "Format", (&mut s.jpeg, &d.jpeg), "PNG", |ui, jpeg| {
            egui::ComboBox::from_id_salt("render format")
                .selected_text(if *jpeg { "JPEG" } else { "PNG" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(jpeg, false, "PNG")
                        .on_hover_text("Lossless, and can be see-through.");
                    ui.selectable_value(jpeg, true, "JPEG")
                        .on_hover_text("Smaller files; never see-through.");
                })
                .response
        });
        if s.jpeg {
            value_line(
                ui,
                "Quality",
                (&mut s.quality, &d.quality),
                &d.quality.to_string(),
                |ui, q| {
                    ui.add(egui::Slider::new(q, 50..=100))
                        .on_hover_text("Higher keeps more detail in bigger files.")
                },
            );
        }
        ui.add_enabled_ui(!s.jpeg, |ui| {
            checkbox_line(
                ui,
                "Transparent background",
                (&mut s.transparent, d.transparent),
            )
            .on_hover_text("Leave out the background, so what nothing covers is see-through.")
            .on_disabled_hover_text("JPEG can't be see-through: choose PNG.");
        });
    }
}

/// Dims the viewport `rect` outside the picture's frame (its half extents
/// `[x, y]` in normalized device coordinates) and outlines the frame.
pub(crate) fn frame_overlay(painter: &egui::Painter, rect: egui::Rect, [x, y]: [f32; 2]) {
    let half = rect.size() * 0.5 * egui::vec2(x, y);
    let frame = egui::Rect::from_center_size(rect.center(), half * 2.0);
    let shade = Color32::from_black_alpha(110);
    for outside in [
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.max.x, frame.min.y)),
        egui::Rect::from_min_max(egui::pos2(rect.min.x, frame.max.y), rect.max),
        egui::Rect::from_min_max(
            egui::pos2(rect.min.x, frame.min.y),
            egui::pos2(frame.min.x, frame.max.y),
        ),
        egui::Rect::from_min_max(
            egui::pos2(frame.max.x, frame.min.y),
            egui::pos2(rect.max.x, frame.max.y),
        ),
    ] {
        if outside.is_positive() {
            painter.rect_filled(outside, 0.0, shade);
        }
    }
    let stroke = egui::Stroke::new(1.0, Color32::from_white_alpha(160));
    painter.rect_stroke(frame.shrink(0.5), 0.0, stroke, egui::StrokeKind::Inside);
}
