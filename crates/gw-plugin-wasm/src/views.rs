//! Views of the splats from a plugin's own cameras (the `views` interface of
//! `wit/gausswerk.wit`), which it asks for with `requests.ask-views`.
//!
//! The app draws them as a job of its own
//! ([`gw_plugin_api::EditorContext::run_view_job`]), which the plugin's
//! frame hook starts and hears the end of; the job does nothing but hand the
//! views over. What the plugin makes of them it does in `answered`, or in a
//! job of its own given them (`job.give-views`): a plugin's job runs in an
//! instance the app can't reach to hand it views as they're drawn.

use std::f32::consts::PI;
use std::sync::Arc;

use gw_plugin_api::glam::{Mat4, Vec3, Vec4};
use gw_plugin_api::gw_core::views::{ViewCamera, ViewImage, ViewOutput};
use gw_plugin_api::{EditorContext, JobHandle, JobOutput, ViewRequest};

use crate::answer::{Pending, pending};
use crate::bindings::gausswerk::plugin::types::{Point, Vector};
use crate::bindings::gausswerk::plugin::views::{Host, HostDrawnViews, HostViewRequest};
use crate::edit::checks::{floats, vector};
use crate::engine::{self, HostResult, Resource};
use crate::host::{State, span};
use crate::registry::named;
use crate::room::Share;

/// The most cameras in a request.
const MAX_VIEWS: usize = 10_000;

/// The most pixels along a side of a view: what every device draws.
const MAX_SIDE: u32 = 8192;

/// What views are drawn as, by name (`requests.ask-views`).
pub(crate) const OUTPUTS: [(&str, ViewOutput); 2] =
    [("color", ViewOutput::Color), ("depth", ViewOutput::Depth)];

/// The bytes a pixel of `output` takes.
fn pixel_bytes(output: ViewOutput) -> usize {
    match output {
        ViewOutput::Color => size_of::<[f32; 4]>(),
        // Its depth and its coverage.
        ViewOutput::Depth => 2 * size_of::<f32>(),
        ViewOutput::Shown { .. } => size_of::<[u8; 4]>(),
    }
}

/// A `view-request`: what the plugin set up so far.
#[derive(Clone, Debug)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct ViewDraft(ViewRequest);

impl ViewDraft {
    fn new() -> Self {
        // What it's drawn as is said when it's asked for.
        let request = ViewRequest::new(Vec::new(), ViewOutput::Color);
        Self(ViewRequest {
            progress_share: 1.0,
            ..request
        })
    }

    fn add(&mut self, camera: Result<ViewCamera, String>) -> Result<(), String> {
        if self.0.cameras.len() >= MAX_VIEWS {
            return Err(format!("more than {MAX_VIEWS} cameras"));
        }
        self.0.cameras.push(camera?);
        Ok(())
    }

    /// The layers drawn, if the plugin chose them.
    pub(crate) fn layers(&self) -> &[usize] {
        self.0.layers.as_deref().unwrap_or_default()
    }

    /// The request to draw it as `output`, called `name`, with the memory its
    /// views take counted in `room`.
    pub(crate) fn ask(
        mut self,
        name: String,
        output: &str,
        mut room: Share,
    ) -> Result<ViewAsk, String> {
        self.0.output =
            named(&OUTPUTS, output).ok_or_else(|| format!("no view output {output:?}"))?;
        if self.0.cameras.is_empty() {
            return Err("a request for views without cameras".into());
        }
        if self.0.layers.as_ref().is_some_and(Vec::is_empty) {
            return Err("a request for views of no layers".into());
        }
        let pixels = |c: &ViewCamera| u64::from(c.width) * u64::from(c.height);
        let pixels: u64 = self.0.cameras.iter().map(pixels).sum();
        let bytes = pixels.saturating_mul(pixel_bytes(self.0.output) as u64);
        room.take(usize::try_from(bytes).unwrap_or(usize::MAX))?;
        Ok(ViewAsk {
            name,
            request: self.0,
            room,
        })
    }
}

/// Views a call asked for, to be drawn once it has returned.
pub(crate) struct ViewAsk {
    name: String,
    request: ViewRequest,
    room: Share,
}

impl ViewAsk {
    /// Has the app draw them: the job that does, and the views, which come by
    /// the time it has ended, if it's done.
    pub(crate) fn start(self, ctx: &mut EditorContext<'_>) -> (JobHandle, Pending<DrawnViews>) {
        let (deliver, drawn) = pending();
        let room = self.room;
        let hand_over =
            move |images: Vec<ViewImage>, _: gw_plugin_api::gw_core::progress::Span<'_>| {
                let views = DrawnViews(Arc::new(Drawn {
                    images,
                    _room: room,
                }));
                // No message: the plugin has yet to do what they're for.
                Ok(JobOutput::default().hand_back(move || deliver(views)))
            };
        let handle = ctx.run_view_job(self.name, self.request, |_, image| image, hand_over);
        (handle, drawn)
    }
}

/// Views the app drew, shared between the handles to them and the jobs given
/// them.
#[derive(Clone)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct DrawnViews(Arc<Drawn>);

struct Drawn {
    images: Vec<ViewImage>,
    /// Their bytes of the plugin's room, given back once the last of its
    /// handles and jobs is done with them.
    _room: Share,
}

impl std::fmt::Debug for DrawnViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DrawnViews({})", self.0.images.len())
    }
}

impl DrawnViews {
    fn view(&self, view: u32) -> Result<&ViewImage, String> {
        let images = &self.0.images;
        (images.get(view as usize))
            .ok_or_else(|| format!("no view {view}: there are {}", images.len()))
    }

    fn colors(&self, view: u32, start: u32, count: u32) -> Result<Vec<f32>, String> {
        match self.view(view)? {
            ViewImage::Color(image) => {
                let pixels = &image.pixels[span(start, count, image.pixels.len())];
                Ok(pixels.as_flattened().to_vec())
            }
            _ => Err("the views weren't drawn as \"color\"".into()),
        }
    }

    fn depths(&self, view: u32, start: u32, count: u32) -> Result<Vec<f32>, String> {
        match self.view(view)? {
            ViewImage::Depth(image) => Ok(span(start, count, image.alpha.len())
                .map(|i| image.depth(i).unwrap_or(f32::NAN))
                .collect()),
            _ => Err("the views weren't drawn as \"depth\"".into()),
        }
    }

    fn coverage(&self, view: u32, start: u32, count: u32) -> Result<Vec<f32>, String> {
        match self.view(view)? {
            ViewImage::Color(image) => {
                let pixels = &image.pixels[span(start, count, image.pixels.len())];
                Ok(pixels.iter().map(|p| p[3]).collect())
            }
            ViewImage::Depth(image) => {
                Ok(image.alpha[span(start, count, image.alpha.len())].to_vec())
            }
            _ => Err("the views have no coverage".into()),
        }
    }
}

/// `width` and `height`, if a view can be that size.
fn sides(width: u32, height: u32) -> Result<(u32, u32), String> {
    let fits = |side| (1..=MAX_SIDE).contains(&side);
    match fits(width) && fits(height) {
        true => Ok((width, height)),
        false => Err(format!(
            "a view of {width} × {height} pixels: each side can be 1 to {MAX_SIDE}"
        )),
    }
}

/// The camera `add-camera` adds.
fn perspective(
    eye: Point,
    direction: Vector,
    up: Vector,
    field_of_view: f32,
    width: u32,
    height: u32,
) -> Result<ViewCamera, String> {
    let (width, height) = sides(width, height)?;
    let eye = vector("eye", eye)?;
    let unit = |name: &str, v: Vec3| {
        v.try_normalize()
            .ok_or_else(|| format!("a `{name}` of no length"))
    };
    let direction = unit("direction", vector("direction", direction)?)?;
    let up = unit("up", vector("up", up)?)?;
    if direction.cross(up).length() < 1e-4 {
        return Err("a `direction` along `up`".into());
    }
    if !(field_of_view > 0.0 && field_of_view < PI) {
        return Err(format!(
            "a field of view of {field_of_view}: it has to be between 0 and pi"
        ));
    }
    let camera = ViewCamera::look_to(eye, direction, up, field_of_view, width, height);
    // An angle next to nothing or pi leaves the projection without a scale.
    invertible("projection", camera.proj)?;
    Ok(camera)
}

/// The camera `add-camera-matrices` adds.
fn by_matrices(
    view: &[f32],
    projection: &[f32],
    width: u32,
    height: u32,
) -> Result<ViewCamera, String> {
    let (width, height) = sides(width, height)?;
    let matrix = |name, list| {
        let matrix = Mat4::from_cols_array(&floats::<16>(name, list)?);
        invertible(name, matrix)
    };
    let view = matrix("view", view)?;
    if !view.row(3).abs_diff_eq(Vec4::W, 1e-4) {
        return Err("a `view` that isn't from world to view space".into());
    }
    Ok(ViewCamera {
        view,
        proj: matrix("projection", projection)?,
        width,
        height,
    })
}

fn invertible(name: &str, matrix: Mat4) -> Result<Mat4, String> {
    match matrix.determinant() != 0.0 && matrix.inverse().is_finite() {
        true => Ok(matrix),
        false => Err(format!("a `{name}` that can't be inverted")),
    }
}

impl Host for State {}

impl HostViewRequest for State {
    fn new(&mut self) -> engine::Result<Resource<ViewDraft>> {
        Ok(self.table.push(ViewDraft::new())?)
    }

    fn add_camera(
        &mut self,
        request: Resource<ViewDraft>,
        eye: Point,
        direction: Vector,
        up: Vector,
        field_of_view: f32,
        width: u32,
        height: u32,
    ) -> HostResult {
        let camera = perspective(eye, direction, up, field_of_view, width, height);
        Ok(self.table.get_mut(&request)?.add(camera))
    }

    fn add_camera_matrices(
        &mut self,
        request: Resource<ViewDraft>,
        view: Vec<f32>,
        projection: Vec<f32>,
        width: u32,
        height: u32,
    ) -> HostResult {
        let camera = by_matrices(&view, &projection, width, height);
        Ok(self.table.get_mut(&request)?.add(camera))
    }

    fn set_layers(&mut self, request: Resource<ViewDraft>, layers: Vec<u32>) -> engine::Result<()> {
        let layers = layers.into_iter().map(|layer| layer as usize).collect();
        self.table.get_mut(&request)?.0.layers = Some(layers);
        Ok(())
    }

    fn set_only_selected(&mut self, request: Resource<ViewDraft>, on: bool) -> engine::Result<()> {
        self.table.get_mut(&request)?.0.only_selected = on;
        Ok(())
    }

    fn set_mip_filter(&mut self, request: Resource<ViewDraft>, on: bool) -> engine::Result<()> {
        self.table.get_mut(&request)?.0.mip_filter = on;
        Ok(())
    }

    fn set_sh_degree(&mut self, request: Resource<ViewDraft>, degree: u32) -> HostResult {
        let request = self.table.get_mut(&request)?;
        if degree > 3 {
            return Ok(Err(format!("SH degree {degree}: it can be 0 to 3")));
        }
        request.0.max_sh_degree = degree;
        Ok(Ok(()))
    }

    fn drop(&mut self, request: Resource<ViewDraft>) -> engine::Result<()> {
        self.table.delete(request)?;
        Ok(())
    }
}

impl HostDrawnViews for State {
    fn count(&mut self, views: Resource<DrawnViews>) -> engine::Result<u32> {
        Ok(self.table.get(&views)?.0.images.len() as u32)
    }

    fn size(&mut self, views: Resource<DrawnViews>, view: u32) -> HostResult<(u32, u32)> {
        let image = self.table.get(&views)?.view(view);
        Ok(image.map(|image| image.size().into()))
    }

    fn colors(
        &mut self,
        views: Resource<DrawnViews>,
        view: u32,
        start: u32,
        count: u32,
    ) -> HostResult<Vec<f32>> {
        Ok(self.table.get(&views)?.colors(view, start, count))
    }

    fn depths(
        &mut self,
        views: Resource<DrawnViews>,
        view: u32,
        start: u32,
        count: u32,
    ) -> HostResult<Vec<f32>> {
        Ok(self.table.get(&views)?.depths(view, start, count))
    }

    fn coverage(
        &mut self,
        views: Resource<DrawnViews>,
        view: u32,
        start: u32,
        count: u32,
    ) -> HostResult<Vec<f32>> {
        Ok(self.table.get(&views)?.coverage(view, start, count))
    }

    fn drop(&mut self, views: Resource<DrawnViews>) -> engine::Result<()> {
        self.table.delete(views)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::gw_core::capture::depth::ViewDepth;
    use gw_plugin_api::gw_core::views::ColorView;

    use super::*;
    use crate::room::Room;

    const X: Vector = (1.0, 0.0, 0.0);
    const Y: Vector = (0.0, 1.0, 0.0);

    fn drawn(image: ViewImage) -> DrawnViews {
        DrawnViews(Arc::new(Drawn {
            images: vec![image],
            _room: Room::new(0).share(),
        }))
    }

    #[test]
    fn a_camera_has_to_make_sense() {
        let camera =
            |direction, up, fov, side| perspective((0.0, 0.0, 0.0), direction, up, fov, side, 1);
        assert!(camera(X, Y, 1.0, 8192).is_ok());
        assert!(camera((5.0, 0.0, 0.0), Y, 1.0, 8).is_ok(), "any length");
        assert!(camera((0.0, 0.0, 0.0), Y, 1.0, 8).is_err());
        assert!(camera((f32::NAN, 0.0, 0.0), Y, 1.0, 8).is_err());
        assert!(camera(X, X, 1.0, 8).is_err());
        for fov in [0.0, -1.0, PI, f32::NAN] {
            assert!(camera(X, Y, fov, 8).is_err(), "{fov}");
        }
        for side in [0, 8193] {
            assert!(camera(X, Y, 1.0, side).is_err(), "{side}");
        }
    }

    #[test]
    fn a_camera_by_matrices_is_the_one_they_are_of() {
        let made = perspective((1.0, 2.0, 3.0), X, Y, 1.0, 20, 10).unwrap();
        let (view, proj) = (made.view.to_cols_array(), made.proj.to_cols_array());
        assert_eq!(by_matrices(&view, &proj, 20, 10), Ok(made));
        assert!(by_matrices(&view[1..], &proj, 20, 10).is_err());
        assert!(by_matrices(&[0.0; 16], &proj, 20, 10).is_err());
        assert!(by_matrices(&proj, &proj, 20, 10).is_err());
    }

    #[test]
    fn views_take_room_until_the_last_of_them_is_dropped() {
        let room = Room::new(16 * 100);
        let mut draft = ViewDraft::new();
        assert!(
            draft
                .clone()
                .ask("Views".into(), "color", room.share())
                .is_err()
        );
        draft
            .add(perspective((0.0, 0.0, 0.0), X, Y, 1.0, 10, 10))
            .unwrap();
        assert!(
            draft
                .clone()
                .ask("Views".into(), "normals", room.share())
                .is_err()
        );
        let depth = draft
            .clone()
            .ask("Views".into(), "depth", room.share())
            .unwrap();
        assert_eq!(room.used(), 800);
        let too_many = draft.clone().ask("Views".into(), "color", room.share());
        assert!(too_many.is_err());
        drop(depth);
        let color = draft.ask("Views".into(), "color", room.share()).unwrap();
        let views = DrawnViews(Arc::new(Drawn {
            images: Vec::new(),
            _room: color.room,
        }));
        let kept = views.clone();
        drop(views);
        assert_eq!(room.used(), 1600);
        drop(kept);
        assert_eq!(room.used(), 0);
    }

    #[test]
    fn views_are_read_as_they_were_drawn() {
        let color = drawn(ViewImage::Color(ColorView {
            width: 2,
            height: 1,
            pixels: vec![[0.1, 0.2, 0.3, 0.5], [0.0; 4]],
        }));
        assert_eq!(color.colors(0, 0, 1).unwrap(), [0.1, 0.2, 0.3, 0.5]);
        assert_eq!(color.colors(0, 1, 9).unwrap(), [0.0; 4]);
        assert_eq!(color.coverage(0, 0, 9).unwrap(), [0.5, 0.0]);
        assert!(color.depths(0, 0, 9).is_err());
        assert!(color.colors(1, 0, 9).is_err());

        let depth = drawn(ViewImage::Depth(ViewDepth {
            width: 2,
            height: 1,
            weighted: vec![1.0, 0.0],
            alpha: vec![0.5, 0.0],
        }));
        let depths = depth.depths(0, 0, 9).unwrap();
        assert!(depths[0] == 2.0 && depths[1].is_nan(), "{depths:?}");
        assert_eq!(depth.coverage(0, 0, 9).unwrap(), [0.5, 0.0]);
        assert!(depth.colors(0, 0, 9).is_err());
    }
}
