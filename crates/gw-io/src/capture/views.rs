//! A capture's views as depth maps of the splats: which views, how big,
//! the cameras to render them with (`gw_core::views`, rendered for plugins
//! by `gw_plugin_api::EditorContext::run_view_job`), and putting the
//! rendered maps together with the views' priors into
//! `gw_core::capture::depth::ViewMaps`.
//!
//! ```ignore
//! let views = Arc::new(CaptureViews::new(capture, &layer.transform, size, ViewPick::All, kinds));
//! let request = ViewRequest::new(views.cameras(), ViewOutput::Depth);
//! let each = Arc::clone(&views);
//! ctx.run_view_job(name, request,
//!     move |k, image| each.map(k, image),
//!     move |maps, progress| {
//!         let (maps, unread) = views.finish(maps, progress.span(0.0, 0.15))?;
//!         // …
//!     });
//! ```

use glam::Mat4;
use gw_core::capture::depth::{self, ViewMap, ViewMaps, ViewRender};
use gw_core::capture::{CaptureRef, Pose};
use gw_core::progress::{Cancelled, Span};
use gw_core::transform::Trs;
use gw_core::views::{ViewCamera, ViewImage};

use super::{PriorKinds, PriorsDropped, Unread, add_priors};

/// How big a capture's depth maps are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapSize {
    /// Map pixels about this wide (world units) at each view's typical
    /// depth, e.g. a meshing lattice's cell.
    Cell(f32),
    /// This many pixels along each map's longer side.
    Pixels(u32),
}

/// Which of a capture's views are rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewPick {
    All,
    /// Up to this many, evenly picked, anchored ones first
    /// (`gw_core::capture::depth::spread_views`).
    Spread(usize),
}

/// The views of a capture to render as depth maps, for a layer: see the
/// module's docs.
#[derive(Clone, Debug)]
pub struct CaptureViews {
    capture: CaptureRef,
    renders: Vec<ViewRender>,
    /// The capture's views rendered (`renders[k]` is of view `picked[k]`).
    picked: Vec<usize>,
    poses: Vec<Pose>,
    world_from_layer: Mat4,
    priors: PriorKinds,
}

impl CaptureViews {
    /// The views of `capture` (attached to a layer placed by `transform`)
    /// that `pick` picks, as big as `size` says, with the `priors` asked
    /// for added when they're put together ([`CaptureViews::finish`]).
    pub fn new(
        capture: CaptureRef,
        transform: &Trs,
        size: MapSize,
        pick: ViewPick,
        priors: PriorKinds,
    ) -> Self {
        let picked: Vec<usize> = match pick {
            ViewPick::All => (0..capture.views.len()).collect(),
            ViewPick::Spread(n) => depth::spread_views(&capture, n),
        };
        let sizes: Vec<u32> = match size {
            MapSize::Cell(cell) => {
                // The capture is in the layer's units.
                let scale = transform.scale.abs().element_sum() / 3.0;
                let all = depth::map_sizes(&capture, cell / scale.max(1e-9));
                picked.iter().map(|&v| all[v]).collect()
            }
            MapSize::Pixels(n) => vec![n; picked.len()],
        };
        let renders = picked
            .iter()
            .zip(sizes)
            .map(|(&v, size)| depth::view_render(&capture, &capture.views[v], size))
            .collect();
        Self {
            poses: picked.iter().map(|&v| capture.views[v].pose).collect(),
            capture,
            renders,
            picked,
            world_from_layer: transform.matrix(),
            priors,
        }
    }

    /// The cameras to render, one per map, in order.
    pub fn cameras(&self) -> Vec<ViewCamera> {
        self.renders
            .iter()
            .map(|r| r.camera.view_camera(self.world_from_layer))
            .collect()
    }

    /// Map `k`, from its camera's depth render, cut down to the surface it
    /// sees. Panics if `image` isn't a depth view.
    pub fn map(&self, k: usize, image: ViewImage) -> ViewMap {
        let rendered = image.into_depth().expect("views rendered as depth");
        ViewMap::new(&self.renders[k], self.poses[k], rendered)
    }

    /// The maps (one per camera, in order) with the priors asked for, and
    /// those of them that didn't read.
    pub fn finish(
        &self,
        maps: Vec<ViewMap>,
        progress: Span,
    ) -> Result<(ViewMaps, Unread), Cancelled> {
        // By the capture's view index, so priors line up with them.
        let mut by_view: Vec<Option<ViewMap>> =
            (0..self.capture.views.len()).map(|_| None).collect();
        for (map, &v) in maps.into_iter().zip(&self.picked) {
            by_view[v] = Some(map);
        }
        let dropped = if self.priors.depth || self.priors.normals {
            add_priors(&self.capture, &mut by_view, self.priors, progress)?
        } else {
            PriorsDropped::default()
        };
        let view_indices = (0..by_view.len())
            .filter(|&v| by_view[v].is_some())
            .collect();
        let maps = ViewMaps {
            world_from_layer: self.world_from_layer,
            views: by_view.into_iter().flatten().collect(),
            priors_dropped: dropped.depth,
            normals_dropped: dropped.normals,
            view_indices,
        };
        Ok((maps, dropped.unread))
    }
}
