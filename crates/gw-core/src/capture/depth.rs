//! Depth maps of the splats as a capture's views see them (stage 2 of
//! `docs/design/capture-priors.md`): the pinhole camera each view is drawn
//! with, resampling a distorted lens's pixels from that pinhole render, and
//! comparing a map with the view's depth prior.
//!
//! The renderer composites each splat's center depth like a color, so a pixel
//! holds `Σ αᵢ Tᵢ zᵢ` and the coverage `1 − ∏(1 − αᵢ)`; their ratio is the
//! expected depth. At edges that mixes foreground and background, so only
//! [`ViewDepth::solid`] pixels count as surface.

use glam::{DVec2, DVec3, Mat4, Vec3};

use super::{Capture, Lens, Pose, View};

/// Pixels at least this covered can be surface ([`ViewDepth::solid`]).
pub const SOLID_ALPHA: f32 = 0.9;

/// A solid pixel's depth may differ from its neighbours' by at most this
/// (relative): bigger steps are edges, where the expected depth is a blend
/// of the two sides. At the map sizes used (a few hundred pixels across, a
/// pixel ~0.25°), a surface tilted 80° away steps ~2.5 % per pixel.
pub const EDGE_STEP: f32 = 0.05;

/// The pinhole camera a view is drawn with: pixels as COLMAP has them
/// (the image spans `0..width`, pixel centers at +0.5), OpenCV axes.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderCamera {
    pub width: u32,
    pub height: u32,
    pub focal: DVec2,
    pub center: DVec2,
    /// Capture (layer) space to camera space.
    pub pose: Pose,
}

impl RenderCamera {
    /// Nearest and furthest depth drawn, in layer units (the splat shader
    /// culls closer splats anyway).
    const NEAR: f32 = 0.01;
    const FAR: f32 = 1.0e5;

    /// The camera the renderer draws this one with, for a layer placed by
    /// `world_from_layer`: view depth comes out as the camera's z in layer
    /// units.
    pub fn view_camera(&self, world_from_layer: Mat4) -> crate::views::ViewCamera {
        use glam::Vec4;
        let pose = &self.pose;
        let camera_from_layer =
            Mat4::from_rotation_translation(pose.rotation.as_quat(), pose.translation.as_vec3());
        // OpenCV axes (y down, looking along +z) to the renderer's (y up,
        // looking along −z).
        let flip = Mat4::from_diagonal(Vec4::new(1.0, -1.0, -1.0, 1.0));
        let view = flip * camera_from_layer * world_from_layer.inverse();
        let (w, h) = (self.width as f32, self.height as f32);
        let (f, c) = (self.focal.as_vec2(), self.center.as_vec2());
        let (near, far) = (Self::NEAR, Self::FAR);
        // Pixel u = fx·x/z + cx spans 0..w over NDC −1..1 (v: 1..−1); the
        // depth range is Direct3D's 0..1, as `proj::directx::perspective`.
        let proj = Mat4::from_cols(
            Vec4::new(2.0 * f.x / w, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 * f.y / h, 0.0, 0.0),
            Vec4::new(
                1.0 - 2.0 * c.x / w,
                2.0 * c.y / h - 1.0,
                far / (near - far),
                -1.0,
            ),
            Vec4::new(0.0, 0.0, near * far / (near - far), 0.0),
        );
        crate::views::ViewCamera {
            view,
            proj,
            width: self.width,
            height: self.height,
        }
    }
}

/// How to make a view's depth map: draw `camera`, then (for a distorted lens)
/// resample it into `lens`'s pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewRender {
    pub camera: RenderCamera,
    /// The map's lens: the view's, scaled to the map size.
    pub lens: Lens,
}

impl ViewRender {
    /// Whether the render is the map itself (a pinhole lens).
    pub fn is_direct(&self) -> bool {
        self.lens.is_pinhole()
    }

    /// The depth map in [`ViewRender::lens`]'s pixels from the render of
    /// [`ViewRender::camera`].
    pub fn finish(&self, rendered: ViewDepth) -> ViewDepth {
        if self.is_direct() {
            rendered
        } else {
            rendered.resample(&self.camera, &self.lens)
        }
    }
}

/// Where and how big to draw `view`: its lens scaled so the longer side has
/// `max_size` pixels. A distorted lens gets a pinhole as sharp at the center
/// that holds every pixel's ray, at most twice the map's size per side (wider
/// lenses get a shorter focal length instead).
pub fn view_render(capture: &Capture, view: &View, max_size: u32) -> ViewRender {
    let full = capture.lens(view);
    let scale = max_size as f64 / full.width.max(full.height) as f64;
    let width = ((full.width as f64 * scale).round() as u32).max(1);
    let height = ((full.height as f64 * scale).round() as u32).max(1);
    let lens = full.scaled(width, height);
    let camera = if lens.is_pinhole() {
        RenderCamera {
            width,
            height,
            focal: lens.focal,
            center: lens.center,
            pose: view.pose,
        }
    } else {
        pinhole_around(&lens, view.pose)
    };
    ViewRender { camera, lens }
}

/// A pinhole camera holding every ray of `lens` (see [`view_render`]).
fn pinhole_around(lens: &Lens, pose: Pose) -> RenderCamera {
    // Rays through the image's border, in normalized (z = 1) coordinates.
    // Distortion is monotonic out to the fold radius, so the border bounds
    // the inside.
    let (w, h) = (lens.width as f64, lens.height as f64);
    let border = (0..=lens.width)
        .flat_map(|x| [DVec2::new(x as f64, 0.0), DVec2::new(x as f64, h)])
        .chain(
            (0..=lens.height).flat_map(|y| [DVec2::new(0.0, y as f64), DVec2::new(w, y as f64)]),
        );
    let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
    for pixel in border {
        if let Some(ray) = lens.ray(pixel) {
            let n = ray.truncate() / ray.z;
            lo = lo.min(n);
            hi = hi.max(n);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        // No ray through the border at all: draw the lens as if undistorted.
        lo = -lens.center / lens.focal;
        hi = (DVec2::new(w, h) - lens.center) / lens.focal;
    }
    let extent = (hi - lo) * lens.focal;
    let shrink = (2.0 * w / extent.x).min(2.0 * h / extent.y).min(1.0);
    let focal = lens.focal * shrink;
    let size = ((hi - lo) * focal).ceil();
    RenderCamera {
        width: (size.x as u32).max(1),
        height: (size.y as u32).max(1),
        focal,
        center: -lo * focal,
        pose,
    }
}

/// A depth map: per pixel the splats' coverage and their α-weighted camera z,
/// premultiplied as rendered (so it resamples like a color does). Row by row,
/// top first.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewDepth {
    pub width: u32,
    pub height: u32,
    /// `Σ αᵢ Tᵢ zᵢ` per pixel.
    pub weighted: Vec<f32>,
    /// Coverage, `1 − ∏(1 − αᵢ)`.
    pub alpha: Vec<f32>,
}

impl ViewDepth {
    /// The expected depth of a pixel with any coverage.
    pub fn depth(&self, i: usize) -> Option<f32> {
        let a = self.alpha[i];
        (a > 1e-3).then(|| self.weighted[i] / a)
    }

    /// The depth of pixel `(x, y)` if it's surface: covered at least
    /// [`SOLID_ALPHA`], as are its four neighbours, none of which is more
    /// than [`EDGE_STEP`] nearer or further.
    pub fn solid(&self, x: u32, y: u32) -> Option<f32> {
        let (w, h) = (self.width, self.height);
        let at = |x: u32, y: u32| {
            let i = (y * w + x) as usize;
            (self.alpha[i] >= SOLID_ALPHA).then(|| self.weighted[i] / self.alpha[i])
        };
        let d = at(x, y)?;
        let neighbours = [
            (x > 0).then(|| (x - 1, y)),
            (x + 1 < w).then(|| (x + 1, y)),
            (y > 0).then(|| (x, y - 1)),
            (y + 1 < h).then(|| (x, y + 1)),
        ];
        for (nx, ny) in neighbours.into_iter().flatten() {
            let n = at(nx, ny)?;
            if (n - d).abs() > EDGE_STEP * d {
                return None;
            }
        }
        Some(d)
    }

    /// Bilinear lookup of the premultiplied values at a pixel position
    /// (texel centers at +0.5); nothing outside the map.
    fn sample(&self, p: DVec2) -> (f32, f32) {
        let (w, h) = (self.width as f64, self.height as f64);
        if !(p.x >= 0.0 && p.y >= 0.0 && p.x <= w && p.y <= h) {
            return (0.0, 0.0);
        }
        let q = (p - 0.5).clamp(DVec2::ZERO, DVec2::new(w - 1.0, h - 1.0));
        let (x0, y0) = (q.x.floor() as u32, q.y.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (fx, fy) = ((q.x - x0 as f64) as f32, (q.y - y0 as f64) as f32);
        let mut out = (0.0, 0.0);
        for (x, y, k) in [
            (x0, y0, (1.0 - fx) * (1.0 - fy)),
            (x1, y0, fx * (1.0 - fy)),
            (x0, y1, (1.0 - fx) * fy),
            (x1, y1, fx * fy),
        ] {
            let i = (y * self.width + x) as usize;
            out.0 += self.weighted[i] * k;
            out.1 += self.alpha[i] * k;
        }
        out
    }

    /// This render of `camera` seen through `lens` (same pose): each of the
    /// lens's pixels looks the render up where its ray lands.
    pub fn resample(&self, camera: &RenderCamera, lens: &Lens) -> ViewDepth {
        let n = (lens.width * lens.height) as usize;
        let mut out = ViewDepth {
            width: lens.width,
            height: lens.height,
            weighted: vec![0.0; n],
            alpha: vec![0.0; n],
        };
        for y in 0..lens.height {
            for x in 0..lens.width {
                let pixel = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                let Some(ray) = lens.ray(pixel) else {
                    continue;
                };
                let at = ray.truncate() / ray.z * camera.focal + camera.center;
                let (weighted, alpha) = self.sample(at);
                let i = (y * lens.width + x) as usize;
                out.weighted[i] = weighted;
                out.alpha[i] = alpha;
            }
        }
        out
    }
}

/// How a view's depth map and its depth prior compare.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DepthComparison {
    pub pixels: u32,
    /// Pixels that are surface ([`ViewDepth::solid`]).
    pub solid: u32,
    /// Solid pixels with a prior depth too.
    pub compared: u32,
    /// Of those, how many agree within 5 %.
    pub within: u32,
    /// The median of `|prior − splats| / splats` over the compared pixels.
    pub median: f32,
}

/// Compares a depth map with prior depths (camera z, per map pixel, NaN for
/// none).
pub fn compare(map: &ViewDepth, prior: &[f32]) -> DepthComparison {
    let (w, h) = (map.width, map.height);
    let solid = (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
    compare_depths(solid.map(|(x, y)| map.solid(x, y)), prior, w * h)
}

/// [`compare`] for a [`ViewMap`]: its surface is where its depth is finite.
pub fn compare_map(map: &ViewMap, prior: &[f32]) -> DepthComparison {
    let solid = map.depth.iter().map(|d| d.is_finite().then_some(*d));
    compare_depths(solid, prior, map.depth.len() as u32)
}

/// Compares the depth of a map's solid pixels (`None` elsewhere, in pixel
/// order) with `prior`.
fn compare_depths(
    depths: impl Iterator<Item = Option<f32>>,
    prior: &[f32],
    pixels: u32,
) -> DepthComparison {
    let mut errors = Vec::new();
    let mut solid = 0;
    for (i, d) in depths.enumerate() {
        let Some(d) = d else {
            continue;
        };
        solid += 1;
        let p = prior[i];
        if p.is_finite() && d > 0.0 {
            errors.push((p - d).abs() / d);
        }
    }
    let within = errors.iter().filter(|&&e| e <= 0.05).count() as u32;
    let median = if errors.is_empty() {
        0.0
    } else {
        let mid = errors.len() / 2;
        *errors.select_nth_unstable_by(mid, f32::total_cmp).1
    };
    DepthComparison {
        pixels,
        solid,
        compared: errors.len() as u32,
        within,
        median,
    }
}

/// Several views' [`DepthComparison`]s together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DepthSummary {
    pub views: usize,
    /// Share of all pixels that are surface.
    pub coverage: f32,
    /// The least covered view (index into the comparisons) and its coverage.
    pub least_covered: Option<(usize, f32)>,
    /// Views with prior depth to compare.
    pub compared_views: usize,
    /// Share of the compared pixels within 5 %.
    pub within: f32,
    /// The median of the compared views' median errors.
    pub median: f32,
}

pub fn summarize(comparisons: &[DepthComparison]) -> DepthSummary {
    let pixels: u64 = comparisons.iter().map(|c| u64::from(c.pixels)).sum();
    let solid: u64 = comparisons.iter().map(|c| u64::from(c.solid)).sum();
    let compared: u64 = comparisons.iter().map(|c| u64::from(c.compared)).sum();
    let within: u64 = comparisons.iter().map(|c| u64::from(c.within)).sum();
    let share = |c: &DepthComparison| c.solid as f32 / c.pixels.max(1) as f32;
    let least_covered = comparisons
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| share(a).total_cmp(&share(b)))
        .map(|(i, c)| (i, share(c)));
    let mut medians: Vec<f32> = comparisons
        .iter()
        .filter(|c| c.compared > 0)
        .map(|c| c.median)
        .collect();
    medians.sort_by(f32::total_cmp);
    DepthSummary {
        views: comparisons.len(),
        coverage: solid as f32 / pixels.max(1) as f32,
        least_covered,
        compared_views: medians.len(),
        within: within as f32 / compared.max(1) as f32,
        median: medians.get(medians.len() / 2).copied().unwrap_or(0.0),
    }
}

/// Camera z of a point at `distance` along `lens`'s ray through `pixel`
/// (for priors that hold ray distances).
pub fn ray_to_z(lens: &Lens, pixel: DVec2, distance: f32) -> Option<f32> {
    let ray: DVec3 = lens.ray(pixel)?;
    Some(distance * ray.z as f32)
}

/// Depth maps for meshing have at most this many pixels in all, ~0.5 GB.
const MAX_MAP_PIXELS: f64 = 128e6;
/// Map pixels across a lattice cell at a view's typical depth: a few rays
/// per sample, so the TSDF isn't sparse.
const PIXELS_PER_CELL: f64 = 2.0;
/// Longer sides of maps for meshing.
const MAP_SIDES: std::ops::RangeInclusive<u32> = 32..=1024;

/// Rays meeting a surface at a smaller |cos| than this place it badly, so
/// meshing leaves them out.
pub const MIN_FACING: f32 = 0.2;

/// A view's surface for meshing: the depth (camera z, layer units) of its
/// [`ViewDepth::solid`] pixels, row by row in `lens`'s pixels. Other pixels
/// hold +∞ where the splats cover them (at least [`SOLID_ALPHA`]) but at an
/// edge, else NaN: only those faint ones may take a depth prior, as at an
/// edge (gaps in a railing, a lattice against the sky) a prior blurs
/// foreground and background into a surface between them.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewMap {
    pub pose: Pose,
    /// The map's lens: the view's, scaled to the map.
    pub lens: Lens,
    pub depth: Vec<f32>,
    /// Where the splats show no surface, the view's depth prior, refit to
    /// the splats' depth (`super::prior`), by pixel index. Empty without one.
    pub prior: Vec<PriorPixel>,
    /// The refit prior's median relative error against the splats' depth.
    pub prior_error: f32,
    /// The view's normal prior (`super::prior`) at the pixels with a surface
    /// (the splats' or the depth prior's), packed by [`pack_normal`]: camera
    /// space, turned to the camera; [`NO_NORMAL`] elsewhere. Empty without
    /// one.
    pub normals: Vec<u32>,
}

/// A pixel's surface from a depth prior.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriorPixel {
    /// `y · width + x`.
    pub index: u32,
    /// Camera z, layer units.
    pub depth: f32,
    /// |cos| of the ray to the prior surface's normal, ≥ [`MIN_FACING`].
    pub facing: f32,
    /// The prior surface's unit normal in camera space, turned to the camera.
    pub normal: Vec3,
}

impl ViewMap {
    /// The map of a view drawn as `render` says, from the render.
    pub fn new(render: &ViewRender, pose: Pose, rendered: ViewDepth) -> Self {
        let map = render.finish(rendered);
        let depth = (0..map.height)
            .flat_map(|y| (0..map.width).map(move |x| (x, y)))
            .map(|(x, y)| {
                map.solid(x, y).unwrap_or_else(|| {
                    if map.alpha[(y * map.width + x) as usize] >= SOLID_ALPHA {
                        f32::INFINITY
                    } else {
                        f32::NAN
                    }
                })
            })
            .collect();
        Self::from_depth(pose, render.lens.clone(), depth)
    }

    /// A map of `depth` (camera z per pixel; NaN for no surface, +∞ for an
    /// edge), no prior.
    pub fn from_depth(pose: Pose, lens: Lens, depth: Vec<f32>) -> Self {
        Self {
            pose,
            lens,
            depth,
            prior: Vec::new(),
            prior_error: 0.0,
            normals: Vec::new(),
        }
    }

    /// The normal prior at pixel index `i` (camera space, unit length,
    /// turned to the camera), if there is one.
    pub fn normal(&self, i: usize) -> Option<Vec3> {
        unpack_normal(*self.normals.get(i)?)
    }

    /// Pixels with a surface.
    pub fn solid_pixels(&self) -> usize {
        self.depth.iter().filter(|d| d.is_finite()).count()
    }

    /// The ray through the center of pixel `(x, y)` in camera space, scaled
    /// to z = 1 (so `ray · z` is the point at camera z `z`).
    pub fn ray(&self, x: u32, y: u32) -> Option<DVec3> {
        let lens = &self.lens;
        let pixel = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
        if lens.is_pinhole() {
            Some(((pixel - lens.center) / lens.focal).extend(1.0))
        } else {
            let r = lens.ray(pixel)?;
            (r.z > 1e-9).then(|| r / r.z)
        }
    }
}

/// A packed normal that holds none.
pub const NO_NORMAL: u32 = 0;

/// Packs a unit vector into 32 bits: octahedral coordinates (Cigolle et al.
/// 2014, "A survey of efficient representations for independent unit
/// vectors") at 16 bits each, offset so that no vector packs to
/// [`NO_NORMAL`]. Within ~0.005° of the vector.
pub fn pack_normal(n: Vec3) -> u32 {
    let n = n / (n.x.abs() + n.y.abs() + n.z.abs());
    let (mut u, mut v) = (n.x, n.y);
    if n.z < 0.0 {
        // The lower half folds over onto the corners.
        (u, v) = (
            (1.0 - n.y.abs()) * n.x.signum(),
            (1.0 - n.x.abs()) * n.y.signum(),
        );
    }
    let q = |c: f32| ((c.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65534.0).round() as u32 + 1;
    q(u) | q(v) << 16
}

/// The unit vector [`pack_normal`] packed, `None` for [`NO_NORMAL`].
pub fn unpack_normal(packed: u32) -> Option<Vec3> {
    if packed == NO_NORMAL {
        return None;
    }
    let c = |q: u32| (q & 0xffff).saturating_sub(1) as f32 / 65534.0 * 2.0 - 1.0;
    let (u, v) = (c(packed), c(packed >> 16));
    let z = 1.0 - u.abs() - v.abs();
    // Unfold the lower half.
    let t = (-z).max(0.0);
    let (x, y) = (u - t * u.signum(), v - t * v.signum());
    Some(Vec3::new(x, y, z).normalize())
}

/// A capture's views with the splats' surface depth, for meshing; the
/// capture (and so the maps) is in the layer's space, placed in the world
/// by `world_from_layer`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewMaps {
    pub world_from_layer: Mat4,
    pub views: Vec<ViewMap>,
    /// Views whose depth prior was dropped: it didn't agree with the
    /// splats' depth even refit.
    pub priors_dropped: usize,
    /// Views whose normal prior was dropped: it didn't agree with the
    /// normals of the splats' depth.
    pub normals_dropped: usize,
    /// Which of the capture's views each map in `views` is of, when only
    /// some were rendered; empty: all of them, in order. See [`Self::view`].
    pub view_indices: Vec<usize>,
}

impl ViewMaps {
    /// The index in the capture's views of map `k` in `views`.
    pub fn view(&self, k: usize) -> usize {
        self.view_indices.get(k).copied().unwrap_or(k)
    }
}

/// Up to `n` of the capture's views, evenly picked from those with anchored
/// depth priors (or from all, without any): indices into its views.
pub fn spread_views(capture: &Capture, n: usize) -> Vec<usize> {
    let anchored: Vec<usize> = (0..capture.views.len())
        .filter(|&i| capture.views[i].anchor.is_some())
        .collect();
    let pool = if anchored.is_empty() {
        (0..capture.views.len()).collect()
    } else {
        anchored
    };
    let n = pool.len().min(n);
    (0..n).map(|k| pool[k * pool.len() / n]).collect()
}

/// Sizes (longer side, pixels) of the capture's views' depth maps for
/// meshing with cells `cell` wide (layer units): `PIXELS_PER_CELL` pixels a cell
/// at the view's typical depth (the median of the sparse points it sees),
/// within `MAP_SIDES` and no larger than the photo, and fewer than
/// `MAX_MAP_PIXELS` in all.
pub fn map_sizes(capture: &Capture, cell: f32) -> Vec<u32> {
    let depths: Vec<Option<f64>> = capture
        .views
        .iter()
        .map(|v| typical_depth(capture, v))
        .collect();
    let mut known: Vec<f64> = depths.iter().flatten().copied().collect();
    known.sort_by(f64::total_cmp);
    let fallback = known.get(known.len() / 2).copied();
    let mut sizes: Vec<(f64, f64)> = capture
        .views
        .iter()
        .zip(&depths)
        .map(|(view, depth)| {
            let lens = capture.lens(view);
            let side = lens.width.max(lens.height) as f64;
            let aspect = lens.width.min(lens.height) as f64 / side;
            // A pixel at depth z with focal f' is z / f' wide: f' = z · k / cell.
            let want = match depth.or(fallback) {
                Some(z) => side * z * PIXELS_PER_CELL / (lens.focal.max_element() * cell as f64),
                None => 256.0,
            };
            let max = (*MAP_SIDES.end()).min(side as u32) as f64;
            (want.clamp(*MAP_SIDES.start() as f64, max), aspect)
        })
        .collect();
    let pixels: f64 = sizes.iter().map(|(s, a)| s * s * a).sum();
    if pixels > MAX_MAP_PIXELS {
        let shrink = (MAX_MAP_PIXELS / pixels).sqrt();
        for (s, _) in &mut sizes {
            *s = (*s * shrink).max(*MAP_SIDES.start() as f64);
        }
    }
    sizes.into_iter().map(|(s, _)| s.round() as u32).collect()
}

/// The median camera z of (up to 101 of) the reliable sparse points a view
/// sees.
fn typical_depth(capture: &Capture, view: &View) -> Option<f64> {
    let points = &capture.points;
    let reliable: Vec<u32> = view
        .observed
        .iter()
        .copied()
        .filter(|&i| points.is_reliable(i as usize))
        .collect();
    let stride = (reliable.len() / 101).max(1);
    let mut z: Vec<f64> = reliable
        .iter()
        .step_by(stride)
        .map(|&i| {
            view.pose
                .to_camera(points.positions[i as usize].as_dvec3())
                .z
        })
        .filter(|z| *z > 0.0)
        .collect();
    if z.is_empty() {
        return None;
    }
    let mid = z.len() / 2;
    Some(*z.select_nth_unstable_by(mid, f64::total_cmp).1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{Distortion, LensModel};
    use glam::DQuat;

    #[test]
    fn normals_pack_closely() {
        // Small angles by the cross product: acos is too coarse near 1 in f32.
        let mut worst = 0.0f32;
        for i in 0..2000 {
            let f = |k: f32| (i as f32 * k).fract() * 2.0 - 1.0;
            let n = Vec3::new(f(0.618), f(0.414), f(0.271)).normalize_or(Vec3::Z);
            let packed = pack_normal(n);
            assert_ne!(packed, NO_NORMAL);
            worst = worst.max(unpack_normal(packed).unwrap().cross(n).length().asin());
        }
        for n in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z] {
            worst = worst.max(
                unpack_normal(pack_normal(n))
                    .unwrap()
                    .cross(n)
                    .length()
                    .asin(),
            );
        }
        assert!(worst.to_degrees() < 0.005, "{}°", worst.to_degrees());
        assert_eq!(unpack_normal(NO_NORMAL), None);
    }

    fn capture_with(lens: Lens) -> (Capture, View) {
        let view = View {
            name: "a.jpg".into(),
            lens: 0,
            pose: Pose {
                rotation: DQuat::IDENTITY,
                translation: DVec3::ZERO,
            },
            observed: Vec::new(),
            depth: None,
            normal: None,
            anchor: None,
        };
        let capture = Capture {
            lenses: vec![lens],
            views: vec![view.clone()],
            ..Default::default()
        };
        (capture, view)
    }

    #[test]
    fn pinhole_views_render_as_their_scaled_lens() {
        let lens = Lens::pinhole(
            4000,
            3000,
            DVec2::new(3000.0, 3000.0),
            DVec2::new(2100.0, 1450.0),
        );
        let (capture, view) = capture_with(lens);
        let r = view_render(&capture, &view, 400);
        assert!(r.is_direct());
        assert_eq!((r.camera.width, r.camera.height), (400, 300));
        assert!((r.camera.focal - DVec2::splat(300.0)).length() < 1e-9);
        assert!((r.camera.center - DVec2::new(210.0, 145.0)).length() < 1e-9);
    }

    #[test]
    fn distorted_views_render_a_pinhole_holding_every_ray() {
        let lens = Lens::new(
            LensModel::OpenCv,
            1600,
            1200,
            DVec2::new(1100.0, 1100.0),
            DVec2::new(810.0, 590.0),
            Distortion {
                radial: [-0.2, 0.05, 0.0],
                tangential: [0.001, -0.0005],
                ..Default::default()
            },
        );
        let (capture, view) = capture_with(lens);
        let r = view_render(&capture, &view, 320);
        assert!(!r.is_direct());
        // Barrel distortion: the pinhole is wider than the photo.
        assert!(
            r.camera.width > 320 && r.camera.width <= 640,
            "{}",
            r.camera.width
        );
        // Every map pixel's ray lands inside it.
        for y in (0..r.lens.height).step_by(7) {
            for x in (0..r.lens.width).step_by(7) {
                let ray = r
                    .lens
                    .ray(DVec2::new(x as f64 + 0.5, y as f64 + 0.5))
                    .unwrap();
                let at = ray.truncate() / ray.z * r.camera.focal + r.camera.center;
                assert!(at.x >= 0.0 && at.y >= 0.0, "{at}");
                assert!(
                    at.x <= r.camera.width as f64 && at.y <= r.camera.height as f64,
                    "{at}"
                );
            }
        }
    }

    #[test]
    fn resampling_keeps_a_plane_at_its_depth() {
        let lens = Lens::new(
            LensModel::OpenCv,
            160,
            120,
            DVec2::new(110.0, 110.0),
            DVec2::new(81.0, 59.0),
            Distortion {
                radial: [-0.2, 0.05, 0.0],
                ..Default::default()
            },
        );
        let (capture, view) = capture_with(lens);
        let r = view_render(&capture, &view, 160);
        // A render of the plane z = 3 + 0.5 x (camera space) with full cover.
        let cam = &r.camera;
        let n = (cam.width * cam.height) as usize;
        let mut rendered = ViewDepth {
            width: cam.width,
            height: cam.height,
            weighted: vec![0.0; n],
            alpha: vec![1.0; n],
        };
        let z_at = |nx: f64| 3.0 / (1.0 - 0.5 * nx);
        for y in 0..cam.height {
            for x in 0..cam.width {
                let nx = (x as f64 + 0.5 - cam.center.x) / cam.focal.x;
                rendered.weighted[(y * cam.width + x) as usize] = z_at(nx) as f32;
            }
        }
        let map = r.finish(rendered);
        assert_eq!((map.width, map.height), (160, 120));
        for (x, y) in [(5, 5), (80, 60), (150, 110), (3, 100)] {
            let ray = r
                .lens
                .ray(DVec2::new(x as f64 + 0.5, y as f64 + 0.5))
                .unwrap();
            let want = z_at(ray.x / ray.z) as f32;
            let got = map.solid(x, y).unwrap();
            assert!(
                (got - want).abs() < 0.01 * want,
                "({x}, {y}): {got} vs {want}"
            );
        }
    }

    #[test]
    fn solid_pixels_skip_edges_and_thin_cover() {
        let (w, h) = (8, 4);
        let mut map = ViewDepth {
            width: w,
            height: h,
            weighted: vec![2.0; 32],
            alpha: vec![1.0; 32],
        };
        // A step to 4 between columns 3 and 4; a faint pixel at (6, 1).
        for y in 0..h {
            for x in 4..w {
                map.weighted[(y * w + x) as usize] = 4.0;
            }
        }
        map.alpha[(w + 6) as usize] = 0.5;
        map.weighted[(w + 6) as usize] = 2.0;
        assert_eq!(map.solid(1, 1), Some(2.0));
        assert_eq!(map.solid(3, 1), None);
        assert_eq!(map.solid(4, 1), None);
        assert_eq!(map.solid(5, 2), Some(4.0));
        assert_eq!(map.solid(6, 1), None);
        assert_eq!(map.solid(5, 1), None);

        let mut prior = vec![2.05; 32];
        prior[0] = f32::NAN;
        let c = compare(&map, &prior);
        assert_eq!(c.pixels, 32);
        assert!(c.solid > 0 && c.compared == c.solid - 1);
        // Left of the step the prior is 2.5 % off, right of it ~49 %.
        assert!(c.within > 0 && c.within < c.compared);
    }
}
