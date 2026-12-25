//! A layer of points where the camera sees the splats (Add Points Seen from
//! Here), from views of them the app draws:
//!
//! 1. The menu item asks for the depth seen from where the user looks
//!    (`view-request`, `ask-views`), which gives it an id. The app draws it
//!    in the background.
//! 2. `answered` gets it by its id (`requests.views`), and asks for the colors
//!    from the same camera; with both, it starts a job and gives it them
//!    (`job.give-views`).
//! 3. The job reads them (`given-views`) and puts a splat where each pixel
//!    sees something.

use std::sync::Mutex;

use gausswerk_plugin::glam::Vec3;
use gausswerk_plugin::glam::camera::rh::proj::directx::orthographic;
use gausswerk_plugin::glam::camera::rh::view::look_to_mat4;
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::names::{view_output, view_setting};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::splat_io::{CloudBuilder, Splats};
use gausswerk_plugin::views::{DrawnViews, ViewRequest};
use gausswerk_plugin::{read_view_colors, read_view_coverage, read_view_depths};

use crate::gausswerk::plugin::editing::{NewLayer, add_layer};
use crate::gausswerk::plugin::job_control::{Progress, given_views, start_job};
use crate::gausswerk::plugin::requests::{ask_views, views};
use crate::{SH_C0, thousands};

/// The views' size in pixels: a point for each, at most.
const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;

/// Pixels covered less than this are left out: at the edge of something, a
/// pixel's depth is between it and what's behind it.
const COVERED: f32 = 0.9;

/// The names the job is given the views as.
const DEPTH: &str = "depth";
const COLOR: &str = "color";

/// The view asked for last.
struct Asked {
    id: u64,
    camera: Camera,
    /// What's drawn, and from where: the same for both views.
    request: ViewRequest,
    /// The depth, once the colors are asked for.
    depth: Option<DrawnViews>,
}

static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

/// Where the points are seen from.
#[derive(Clone, Copy)]
struct Camera {
    eye: Vec3,
    /// Unit vectors.
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    /// Half the height it sees, at a distance of 1 with perspective, or
    /// anywhere without.
    half_height: f32,
    perspective: bool,
}

impl Camera {
    /// The viewport's, but for its shape.
    fn of_viewport(doc: &Document) -> Option<Self> {
        let focus = app_control::focus()?;
        let eye = Vec3::from(focus.eye());
        let forward = (Vec3::from(focus.target()) - eye).try_normalize()?;
        let right = forward.cross(Vec3::from(doc.up())).try_normalize();
        // Looking straight up or down.
        let right = right.unwrap_or(forward.any_orthonormal_vector());
        let perspective = !is_on(view_setting::VIEW_ORTHOGRAPHIC);
        let half_height = (focus.field_of_view() / 2.0).tan();
        Some(Self {
            eye,
            forward,
            right,
            up: right.cross(forward),
            half_height: match perspective {
                true => half_height,
                false => half_height * focus.distance(),
            },
            perspective,
        })
    }

    /// Adds it to `request`.
    fn add_to(&self, request: &ViewRequest) -> Result<(), String> {
        if self.perspective {
            let field_of_view = 2.0 * self.half_height.atan();
            return request.add_camera(
                self.eye.into(),
                self.forward.into(),
                self.up.into(),
                field_of_view,
                WIDTH,
                HEIGHT,
            );
        }
        let (x, y) = (self.half_height * ASPECT, self.half_height);
        request.add_camera_matrices(
            &look_to_mat4(self.eye, self.forward, self.up).to_cols_array(),
            &orthographic(-x, x, -y, y, 0.01, 1.0e5).to_cols_array(),
            WIDTH,
            HEIGHT,
        )
    }

    /// The point pixel `x`, `y` sees at `depth`, and half its size there.
    fn point(&self, x: u32, y: u32, depth: f32) -> (Vec3, f32) {
        let half_height = match self.perspective {
            true => self.half_height * depth,
            false => self.half_height,
        };
        let pixel = half_height / HEIGHT as f32;
        // From the middle, in halves of a pixel.
        let across = (2 * x + 1) as f32 - WIDTH as f32;
        let above = HEIGHT as f32 - (2 * y + 1) as f32;
        let beside = self.right * across + self.up * above;
        (self.eye + self.forward * depth + beside * pixel, pixel)
    }

    /// As a job's input.
    fn to_bytes(self) -> Vec<u8> {
        let vectors = [self.eye, self.forward, self.right, self.up];
        let perspective = f32::from(self.perspective);
        let vectors = vectors.into_iter().flat_map(|v| v.to_array());
        let values = vectors.chain([self.half_height, perspective]);
        values.flat_map(f32::to_le_bytes).collect()
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (values, _) = bytes.as_chunks::<4>();
        let values: Vec<f32> = values.iter().map(|&b| f32::from_le_bytes(b)).collect();
        let (vectors, rest) = values.as_chunks::<3>();
        let &[eye, forward, right, up] = vectors else {
            return None;
        };
        let &[half_height, perspective] = rest else {
            return None;
        };
        Some(Self {
            eye: eye.into(),
            forward: forward.into(),
            right: right.into(),
            up: up.into(),
            half_height,
            perspective: perspective != 0.0,
        })
    }
}

const ASPECT: f32 = WIDTH as f32 / HEIGHT as f32;

/// Whether the view setting `name` is on.
fn is_on(name: &str) -> bool {
    matches!(
        app_control::view_setting(name),
        Some(SettingValue::Flag(true))
    )
}

/// Add Points Seen from Here: asks for the depth, of the selected splats, or
/// with none selected the active layer's.
pub(crate) fn add(doc: &Document) -> Result<(), String> {
    let camera = Camera::of_viewport(doc).ok_or("no camera")?;
    let request = ViewRequest::new();
    camera.add_to(&request)?;
    if doc.selected_count() > 0 {
        request.set_only_selected(true);
    } else {
        request.set_layers(&[doc.active_layer()]);
    }
    // In the colors the viewport shows.
    request.set_mip_filter(is_on(view_setting::VIEW_MIP_FILTER));
    if let Some(SettingValue::Number(degree)) =
        app_control::view_setting(view_setting::VIEW_SH_DEGREE)
    {
        request.set_sh_degree(degree as u32)?;
    }
    *ASKED.lock().unwrap() = Some(Asked {
        id: ask_views("Measure Depths", view_output::DEPTH, &request)?,
        camera,
        request,
        depth: None,
    });
    Ok(())
}

/// Takes the view, if `id` is the one asked for here, and goes on to the
/// next, or to the job.
pub(crate) fn answered(id: u64) -> Option<Result<(), String>> {
    let asked = ASKED.lock().unwrap().take_if(|asked| asked.id == id)?;
    Some(go_on(asked))
}

fn go_on(asked: Asked) -> Result<(), String> {
    // Cancelled: nothing to say, the user knows.
    let Some(drawn) = views(asked.id)? else {
        return Ok(());
    };
    if let Some(depth) = asked.depth {
        return start(asked.camera, &depth, &drawn);
    }
    *ASKED.lock().unwrap() = Some(Asked {
        id: ask_views("Take Colors", view_output::COLOR, &asked.request)?,
        depth: Some(drawn),
        ..asked
    });
    Ok(())
}

fn start(camera: Camera, depth: &DrawnViews, color: &DrawnViews) -> Result<(), String> {
    let job = start_job("Add Points Seen", "seen-points", &camera.to_bytes())?;
    job.give_views(DEPTH, depth)?;
    job.give_views(COLOR, color)
}

/// The job that adds a splat, a pixel wide, where each pixel sees something.
pub(crate) fn run_job(input: &[u8], progress: &Progress) -> Result<(), String> {
    let camera = Camera::from_bytes(input).ok_or("no camera")?;
    let depth = given_views(DEPTH)?;
    let depths = read_view_depths(&depth, 0)?;
    let coverage = read_view_coverage(&depth, 0)?;
    let colors = read_view_colors(&given_views(COLOR)?, 0)?;

    let cloud = CloudBuilder::new();
    let mut added = 0;
    for y in 0..HEIGHT {
        progress.report(y as f32 / HEIGHT as f32);
        let mut row = Splats::default();
        for x in 0..WIDTH {
            let i = (y * WIDTH + x) as usize;
            let [r, g, b, alpha] = colors[i];
            if depths[i].is_nan() || coverage[i].min(alpha) < COVERED {
                continue;
            }
            let (point, radius) = camera.point(x, y, depths[i]);
            row.positions.extend(point.to_array());
            row.scales.extend([radius.ln(); 3]);
            row.rotations.extend([1.0, 0.0, 0.0, 0.0]);
            row.opacities.push(4.0);
            // Without the coverage they're multiplied by, as DC coefficients.
            let dc = |c: f32| (linear_to_srgb(c / alpha) - 0.5) / SH_C0;
            row.colors.extend([r, g, b].map(dc));
            added += 1;
        }
        cloud.add(&row)?;
    }
    if added == 0 {
        return Err("there are no splats in view, of the selection or the active layer".into());
    }
    let layer = NewLayer::new("Seen Points");
    add_layer(&layer, cloud, false, "Add Points Seen from Here")?;
    app_control::status(&format!("{} points added", thousands(added)))
}

/// `c`, linear, as sRGB encodes it.
fn linear_to_srgb(c: f32) -> f32 {
    match c {
        ..=0.003_130_8 => 12.92 * c,
        _ => 1.055 * c.powf(1.0 / 2.4) - 0.055,
    }
}
