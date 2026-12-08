//! Render Video: a camera path flown through at a chosen size and frame
//! rate, the scene drawn as the viewport shows it at each frame, and
//! encoded as it's drawn into an MP4 file (`gw_io::video`): in the
//! background on the desktop, by the browser's encoder on the web. Each frame
//! keeps its key's vertical field of view, so a video wider than the
//! viewport shows more at its sides than the viewport does.

use gw_io::video::{VideoEncoder, VideoSettings};
use gw_plugin_api::egui;
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::camera_path::CameraPath;
use gw_plugin_api::gw_core::views::{ViewCamera, ViewImage};
use gw_plugin_api::{
    ActiveObject, Answer, CommandAction, EditorContext, FileTarget, JobError, JobOutput, Notice,
    OverlayContext, Panel, PanelKind, Request, RequestId, Role, ViewOutput, ViewRequest, ViewsOnUi,
    icons, serde, serde_json,
};
use gw_plugin_kit::widgets::{PanelJob, labeled_line, value_line};

use crate::path::pose_at;

/// How big a video is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(crate = "gw_plugin_api::serde")]
pub enum VideoSize {
    Hd,
    FullHd,
    Uhd,
    Square,
    /// Tall, for phones.
    Portrait,
    /// [`RenderVideoSettings::custom`].
    Custom,
}

impl VideoSize {
    const ALL: [VideoSize; 6] = [
        Self::Hd,
        Self::FullHd,
        Self::Uhd,
        Self::Square,
        Self::Portrait,
        Self::Custom,
    ];

    fn fixed(self) -> Option<[u32; 2]> {
        match self {
            Self::Hd => Some([1280, 720]),
            Self::FullHd => Some([1920, 1080]),
            Self::Uhd => Some([3840, 2160]),
            Self::Square => Some([1080, 1080]),
            Self::Portrait => Some([1080, 1920]),
            Self::Custom => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Hd => "HD",
            Self::FullHd => "Full HD",
            Self::Uhd => "4K",
            Self::Square => "Square",
            Self::Portrait => "Portrait",
            Self::Custom => "Custom",
        }
    }
}

/// The frame rates offered.
const FRAME_RATES: [u32; 3] = [24, 30, 60];

/// The largest side a video may have: AV1's levels go no further for
/// players to play it.
const MOST_PIXELS: u32 = 4096;

/// Render Video's settings, kept between sessions.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)]
pub struct RenderVideoSettings {
    pub size: VideoSize,
    /// The size for [`VideoSize::Custom`], in pixels.
    pub custom: [u32; 2],
    pub fps: u32,
    /// 1–100: higher keeps more detail in a bigger file.
    pub quality: u8,
}

impl Default for RenderVideoSettings {
    fn default() -> Self {
        Self {
            size: VideoSize::FullHd,
            custom: [1920, 1080],
            fps: 30,
            quality: 70,
        }
    }
}

impl RenderVideoSettings {
    /// The video's size: even, as the encoder needs.
    pub fn pixels(&self) -> [u32; 2] {
        let size = self.size.fixed().unwrap_or(self.custom);
        size.map(|v| (v.clamp(16, MOST_PIXELS) / 2) * 2)
    }

    pub fn video(&self) -> VideoSettings {
        let [width, height] = self.pixels();
        VideoSettings {
            width,
            height,
            fps: self.fps,
            quality: f32::from(self.quality.clamp(1, 100)) / 100.0,
        }
    }
}

/// How many frames `path` makes at `fps`: one at its start, then one
/// each `1 / fps` seconds up to its end.
pub fn frame_count(path: &CameraPath, fps: u32) -> usize {
    (path.duration * fps as f32).round() as usize + 1
}

/// The cameras of `path`'s frames, `size` pixels big, with `up` the
/// scene's up.
pub fn frame_cameras(path: &CameraPath, fps: u32, size: [u32; 2], up: Vec3) -> Vec<ViewCamera> {
    let [width, height] = size;
    let aspect = width as f32 / height as f32;
    (0..frame_count(path, fps))
        .map(|i| {
            let time = (i as f32 / fps as f32).min(path.duration);
            let pose = pose_at(path, time);
            ViewCamera {
                view: pose.view_matrix(up),
                proj: pose.projection(aspect),
                width,
                height,
            }
        })
        .collect()
}

/// A render waiting for the file it's saved to.
struct Asked {
    id: RequestId,
    cameras: Vec<ViewCamera>,
    video: VideoSettings,
    duration: f32,
}

/// Render Video: a set-up-and-run command, as Render Image, of the path
/// chosen (the active one, if a path is active).
#[derive(Default)]
pub struct RenderVideoPanel {
    settings: RenderVideoSettings,
    /// The path chosen here, if it was.
    chosen: Option<usize>,
    asked: Option<Asked>,
    job: PanelJob,
}

impl RenderVideoPanel {
    /// The path rendered: the one chosen, else the active one, else the
    /// first.
    fn path(&self, ctx: &EditorContext<'_>) -> Option<usize> {
        let paths = ctx.document().paths().len();
        let active = match ctx.active_object() {
            ActiveObject::Path(k) => Some(k),
            _ => None,
        };
        [self.chosen, active, Some(0)]
            .into_iter()
            .flatten()
            .find(|&k| k < paths)
    }

    /// Draws the frames and encodes them into `file` as they come: in the
    /// background on the desktop, on the UI thread in the browser, whose
    /// encoder works away from it.
    fn render(&mut self, ctx: &mut EditorContext<'_>, asked: Asked, file: FileTarget) {
        let view = ctx.view_settings();
        let request = ViewRequest {
            mip_filter: view.mip_filter,
            max_sh_degree: view.max_sh_degree,
            // Encoding keeps pace with drawing: in the background, its
            // progress is the job's; on the UI thread, drawing's is.
            progress_share: if gw_io::video::ON_UI_THREAD { 1.0 } else { 0.0 },
            ..ViewRequest::new(asked.cameras, ViewOutput::Shown { transparent: false })
        };
        let saved = Saved {
            file,
            video: asked.video,
            duration: asked.duration,
        };
        let handle = if gw_io::video::ON_UI_THREAD {
            match VideoEncoder::new(asked.video) {
                Ok(encoder) => ctx.run_view_job_on_ui(
                    "Render Video",
                    request,
                    OnUi {
                        encoder: Some(encoder),
                        saved,
                        flushed: false,
                    },
                ),
                Err(e) => {
                    ctx.notify(Notice::Error, format!("The video can't be made: {e}."));
                    return;
                }
            }
        } else {
            ctx.run_view_stream("Render Video", request, move |frames, progress| {
                let mut encoder = VideoEncoder::new(saved.video).map_err(|e| e.to_string())?;
                let count = frames.len().max(1) as f32;
                // Most of the time goes to the frames, the rest to the
                // frames the encoder holds back to look ahead.
                for frame in frames {
                    let (i, image) = frame?;
                    let image = image.into_shown().ok_or("A frame didn't come back.")?;
                    encoder.push(image.bytes()).map_err(|e| e.to_string())?;
                    progress.set(0.9 * (i + 1) as f32 / count)?;
                }
                encoder.flush().map_err(|e| e.to_string())?;
                saved.write(encoder)
            })
        };
        self.job.start(handle);
    }
}

/// Where a video goes, and what the message says of it.
struct Saved {
    file: FileTarget,
    video: VideoSettings,
    duration: f32,
}

impl Saved {
    /// Writes `encoder`'s video, which is done, to the file.
    fn write(self, encoder: VideoEncoder) -> Result<JobOutput, JobError> {
        let Saved {
            file,
            video,
            duration,
        } = self;
        file.write(|out| encoder.write(out).map(drop).map_err(|e| e.to_string()))?;
        let VideoSettings {
            width, height, fps, ..
        } = video;
        Ok(JobOutput {
            message: format!(
                "Saved {} ({width} × {height}, {duration:.1} s at {fps} fps).",
                file.name()
            ),
            ..Default::default()
        })
    }
}

/// The frames handed to the browser's encoder as they're drawn, on the UI
/// thread, and the file written once it has encoded the last.
struct OnUi {
    /// Taken to write the file.
    encoder: Option<VideoEncoder>,
    saved: Saved,
    flushed: bool,
}

impl ViewsOnUi for OnUi {
    fn view(&mut self, _index: usize, image: ViewImage) -> Result<(), JobError> {
        let image = image.into_shown().ok_or("A frame didn't come back.")?;
        let encoder = self
            .encoder
            .as_mut()
            .ok_or("The video is written already.")?;
        encoder
            .push(image.bytes())
            .map_err(|e| e.to_string().into())
    }

    fn ready(&mut self) -> bool {
        self.encoder.as_ref().is_none_or(|e| !e.is_busy())
    }

    fn finish(&mut self) -> Option<Result<JobOutput, JobError>> {
        let encoder = self.encoder.as_mut()?;
        if !std::mem::replace(&mut self.flushed, true)
            && let Err(e) = encoder.flush()
        {
            return Some(Err(e.to_string().into()));
        }
        match encoder.is_done() {
            Ok(false) => None,
            Ok(true) => {
                let encoder = self.encoder.take()?;
                let saved = Saved {
                    file: self.saved.file.clone(),
                    ..self.saved
                };
                Some(saved.write(encoder))
            }
            Err(e) => Some(Err(e.to_string().into())),
        }
    }
}

impl Panel for RenderVideoPanel {
    fn title(&self) -> &str {
        "Render Video"
    }

    fn icon(&self) -> &str {
        icons::FILM_STRIP
    }

    fn hint(&self) -> Option<&str> {
        Some("Save a camera path's flight through the scene as a video file.")
    }

    fn keywords(&self) -> &[&str] {
        &[
            "movie",
            "animation",
            "export",
            "mp4",
            "av1",
            "fly-through",
            "flythrough",
        ]
    }

    fn kind(&self) -> PanelKind {
        PanelKind::Command(Role::Output)
    }

    fn action(&self, ctx: &EditorContext<'_>) -> Option<CommandAction> {
        let path = self.path(ctx);
        let why_not = (!gw_io::video::available())
            .then(|| {
                "This browser has no video encoder (WebCodecs): use another, or the desktop app."
                    .into()
            })
            .or(ctx.why_no_job())
            .or(self
                .job
                .is_running()
                .then(|| "Rendering. Wait for it to finish.".into()))
            .or(path
                .is_none()
                .then(|| "Make a camera path first: View → New Camera Path.".into()));
        let outcome = path.map_or_else(String::new, |k| {
            let path = &ctx.document().paths()[k];
            let [w, h] = self.settings.pixels();
            let fps = self.settings.fps;
            format!(
                "{w} × {h}, {:.1} s, {} frames",
                path.duration,
                frame_count(path, fps)
            )
        });
        Some(CommandAction {
            hint: "Flies the camera path, draws each frame and asks where to save the video."
                .into(),
            why_not,
            outcome,
            ..CommandAction::new("Render")
        })
    }

    fn run_action(&mut self, ctx: &mut EditorContext<'_>) {
        let Some(k) = self.path(ctx) else {
            return;
        };
        let path = &ctx.document().paths()[k];
        let up = ctx.camera().up_frame * Vec3::Y;
        let video = self.settings.video();
        let cameras = frame_cameras(path, video.fps, [video.width, video.height], up);
        let name = format!("{}.mp4", path.name);
        let id = RequestId::new();
        self.asked = Some(Asked {
            id,
            cameras,
            video,
            duration: path.duration,
        });
        ctx.ask(
            id,
            Request::SaveFile {
                name,
                description: "MP4 video".into(),
                extension: "mp4".into(),
            },
        );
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
        if !ctx.is_open() {
            return;
        }
        // The frame keeps the viewport's height: the keys' field of view is
        // vertical.
        let rect = ctx.rect();
        let [w, h] = self.settings.pixels();
        let wide = (w as f32 / h as f32) / rect.aspect_ratio();
        crate::frame_overlay(ctx.painter(), rect, [wide, 1.0]);
    }

    fn save_settings(&self) -> Option<String> {
        serde_json::to_string(&self.settings).ok()
    }

    fn load_settings(&mut self, saved: &str) {
        if let Ok(settings) = serde_json::from_str(saved) {
            self.settings = settings;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
        self.job.poll();
        let paths = ctx.document().paths();
        if paths.len() > 1 {
            let shown = self.path(ctx);
            labeled_line(ui, "Path", |ui| {
                let name = shown.map_or("", |k| paths[k].name.as_str());
                egui::ComboBox::from_id_salt("video path")
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        for (k, path) in paths.iter().enumerate() {
                            if ui.selectable_label(shown == Some(k), &path.name).clicked() {
                                self.chosen = Some(k);
                            }
                        }
                    });
            });
        }
        let d = RenderVideoSettings::default();
        let s = &mut self.settings;
        value_line(
            ui,
            "Size",
            (&mut s.size, &d.size),
            d.size.label(),
            |ui, size| {
                egui::ComboBox::from_id_salt("video size")
                    .selected_text(size.label())
                    .show_ui(ui, |ui| {
                        for choice in VideoSize::ALL {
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
        if s.size == VideoSize::Custom {
            labeled_line(ui, "Pixels", |ui| {
                for (k, tip) in [
                    (0, "Width in pixels, even."),
                    (1, "Height in pixels, even."),
                ] {
                    if k == 1 {
                        ui.label("×");
                    }
                    ui.add(
                        egui::DragValue::new(&mut s.custom[k])
                            .range(16..=MOST_PIXELS)
                            .speed(2.0),
                    )
                    .on_hover_text(tip);
                }
            });
        }
        value_line(
            ui,
            "Frame rate",
            (&mut s.fps, &d.fps),
            &format!("{} fps", d.fps),
            |ui, fps| {
                egui::ComboBox::from_id_salt("video fps")
                    .selected_text(format!("{fps} fps"))
                    .show_ui(ui, |ui| {
                        for choice in FRAME_RATES {
                            ui.selectable_value(fps, choice, format!("{choice} fps"));
                        }
                    })
                    .response
            },
        );
        value_line(
            ui,
            "Quality",
            (&mut s.quality, &d.quality),
            &d.quality.to_string(),
            |ui, q| {
                ui.add(egui::Slider::new(q, 1..=100))
                    .on_hover_text("Higher keeps more detail in a bigger file.")
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gw_plugin_api::gw_core::camera_path::PathKey;
    use gw_plugin_api::gw_core::saved_view::ViewPose;

    #[test]
    fn a_path_gives_a_frame_each_tick_from_its_start_to_its_end() {
        let pose = |x: f32| ViewPose {
            eye: Vec3::new(x, 0.0, 5.0),
            target: Vec3::new(x, 0.0, 0.0),
            fov_y: 1.0,
            orthographic: false,
        };
        let path = CameraPath {
            name: "Path".into(),
            visible: true,
            duration: 2.0,
            keys: vec![
                PathKey {
                    time: 0.0,
                    pose: pose(0.0),
                },
                PathKey {
                    time: 2.0,
                    pose: pose(2.0),
                },
            ],
        };
        assert_eq!(frame_count(&path, 30), 61);
        let cameras = frame_cameras(&path, 30, [64, 32], Vec3::Y);
        assert_eq!(cameras.len(), 61);
        let eye = |c: &ViewCamera| c.view.inverse().w_axis.truncate();
        assert!(eye(&cameras[0]).abs_diff_eq(Vec3::new(0.0, 0.0, 5.0), 1e-4));
        assert!(eye(&cameras[60]).abs_diff_eq(Vec3::new(2.0, 0.0, 5.0), 1e-4));
        assert_eq!((cameras[30].width, cameras[30].height), (64, 32));
    }

    #[test]
    fn sizes_are_even_and_within_bounds() {
        let settings = RenderVideoSettings {
            size: VideoSize::Custom,
            custom: [1001, 7],
            ..Default::default()
        };
        assert_eq!(settings.pixels(), [1000, 16]);
        assert!(settings.video().is_valid());
    }
}
