//! Turning splats into a mesh: a smooth, closed surface rather than every
//! last detail.
//!
//! Splats from 3DGS training rarely lie neatly on surfaces: they overlap,
//! stick out a little in front and behind, and floaters hang in the air. So
//! instead of fitting a surface to the splats one by one, this works on a
//! voxel grid (the *lattice*), where noise averages out:
//!
//! 1. **Opacity field.** Every splat adds its Gaussian to an opacity field
//!    sampled on the lattice: at each sample, `1 − ∏(1 − αᵢ Gᵢ(x))`, the
//!    share of light the splats there would block. Splats are widened by
//!    half a cell so thin ones aren't missed between samples.
//! 2. **Carving out empty space.** Samples more opaque than the level are
//!    solid. Empty space is flood-filled from outside the lattice (objects)
//!    or from a point such as the camera (rooms), through gaps wider than a
//!    few cells. Everything the flood doesn't reach is inside, so it's
//!    filled: a scan's thin shell of splats becomes one closed surface
//!    instead of a front and a back sheet, and small holes close. Openings
//!    into space they enclose (a house's windows) can count as closed up to
//!    a wider width ([`MeshSettings::close_openings`]) than gaps elsewhere,
//!    which, closed, would join nearby surfaces such as a railing's bars.
//!
//!    With the views of the capture the splats were trained from
//!    ([`MeshSource::views`], see [`views`]), floaters they saw through go,
//!    and where they saw a surface a TSDF from their depth replaces the
//!    opacity field, so the surface lies where they saw it. They don't seed
//!    the flood fill, but with [`MeshSettings::fill_unseen`] it stays in
//!    space they saw: what none of them saw is inside, and where that meets
//!    space they saw, the mesh is left open, as at blockers.
//! 3. **Smoothing.** The field is blurred, which rounds off noise and lumps.
//! 4. **Surface.** Surface Nets: one vertex per lattice cube the level
//!    crosses, at the mean of the crossings on its edges, and a quad per
//!    crossed edge. It makes evenly shaped faces, which suit smoothing.
//! 5. **Clean-up.** Taubin smoothing (which, unlike plain averaging,
//!    doesn't shrink the mesh) evens out the faces' stair steps.
//! 6. **Color.** Each vertex gets the color the splats show there, seen from
//!    outside ([`color`]).
//! 7. **Simplifying.** Edges are collapsed where that changes the shape and
//!    colors least ([`simplify`]), so flat areas get large triangles. The
//!    tolerance can be in scene units ([`MeshSettings::simplify`]), so fine
//!    cells, needed for thin parts, don't keep flat areas finely cut too.
//! 8. Pieces much smaller than the largest are floaters and go.
//!
//! **Tiles.** Fine lattices don't fit in memory whole, so steps 1–7 run tile
//! by tile. Carving needs the whole lattice, so it's first done on a coarse
//! copy; each tile then floods its own fine samples from the places the
//! coarse pass found deep in empty space, and from its border where that
//! pass found empty space at all, but not into space that pass found
//! enclosed, so every tile agrees on what's inside. Each tile also works on a margin
//! around it, so smoothing sees the same surroundings as on its neighbours,
//! and keeps only its core. Vertices are named by their lattice cube, which
//! stitches the tiles: the vertices along a seam are made by both tiles,
//! kept in place when simplifying, and merged. The seams are simplified
//! once the tiles are joined (`tiles.rs`).
//!
//! **Blockers** ([`MeshSource::gather_with_blockers`]): splats that count in
//! the field, the carving and the views like the others, but whose surface
//! isn't kept. Each vertex knows how much of what the splats show there comes
//! from the meshed ones (from the color pass); triangles mostly shown by
//! blockers are dropped before simplifying, which leaves an open rim. It's
//! smoothed and simplified along itself, or kept as it is
//! ([`MeshSettings::keep_rims`]). So plugs over a scan's windows keep the
//! flood fill out without becoming part of the mesh, and a part meshed with
//! the rest of the scene blocking is the whole scene's mesh, cut at the
//! part's edge.

// Deep nesting, which the workspace leaves off for egui's closures: on in
// the crates without UI (see the root Cargo.toml's `[workspace.lints]`).
#![warn(clippy::excessive_nesting)]

mod color;
mod field;
mod simplify;

mod surface;
mod tiles;
mod views;

use glam::{Mat3, Quat, Vec3};
use gw_core::capture::depth::ViewMaps;
use gw_core::color::srgb_to_linear;
use gw_core::encoding::{sh_dc_to_rgb, sigmoid};
use gw_core::progress::{Cancelled, Span};
use gw_core::{Document, apply_filter_3d};

use self::field::Grid;
use self::simplify::Tolerance;
use self::tiles::{Carving, Piece, Stitched, TileJob, TilePlan};
use self::views::MassGate;

/// The coarse lattice for carving has at most this many samples.
const COARSE_SAMPLES: usize = 16 << 20;

/// [`MeshSettings::close_openings`] closes at most this many coarse
/// samples (each way): the gap closing's dilation reads that many on each
/// side of every sample.
const MAX_OPENING_SAMPLES: usize = 32;

/// Tiles (with their margins) are at most this many samples per side,
/// about 32 M samples, some 300 MB while a tile is worked on.
const TILE_SIDE: usize = 320;

/// A color change from black to white counts as this many cells of
/// distance when simplifying, times [`MeshSettings::color_detail`].
pub const COLOR_CELLS: f32 = 4.0;

/// How large the lattice's cells are. The mesh can't hold details smaller
/// than a cell or two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cells {
    /// This many along the longest side of what's meshed.
    Count(usize),
    /// This wide, in scene units: the same detail whatever is meshed, so
    /// parts of a scene meshed one by one match.
    Size(f32),
}

/// A width: in cells of the lattice, or in scene units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    /// This many cells: finer cells make it narrower.
    Cells(f32),
    /// This wide, in scene units, whatever the cells.
    Size(f32),
}

impl Width {
    /// In scene units, with cells `cell` wide.
    pub fn size(self, cell: f32) -> f32 {
        match self {
            Self::Cells(n) => n * cell,
            Self::Size(size) => size,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshSettings {
    pub cells: Cells,
    /// Opacity (0..1) at which the surface lies. Lower makes the mesh fuller,
    /// following fainter splats.
    pub level: f32,
    /// Gaps up to about twice this many cells wide count as closed when
    /// carving out empty space. Wider, they join surfaces near each other
    /// too (a railing's bars): for a room's openings, see
    /// [`MeshSettings::close_openings`].
    pub close_gaps: usize,
    /// Openings into space they enclose (the gaps around a house's windows)
    /// up to about twice this wide count as closed, so the inside is filled
    /// without closing gaps elsewhere. It's measured on the coarse lattice
    /// (see [`MeshSettings::coarse`]), so it's never less than a coarse
    /// cell or `close_gaps`, nor more than 32 coarse cells. Space no wider
    /// than the openings it closes isn't found enclosed.
    pub close_openings: Width,
    /// Standard deviation of the blur, in cells: higher is smoother.
    pub smoothing: f32,
    /// Taubin smoothing steps on the mesh.
    pub relax: usize,
    /// Pieces with less than this fraction of the area of the largest one
    /// are dropped.
    pub min_piece: f32,
    /// Splats less opaque than this are left out.
    pub min_opacity: f32,
    /// Move the surface into the middle of the splats' layer (see
    /// `surface::fit_to_splats`) rather than leaving it around their
    /// outermost ones.
    pub fit: bool,
    /// How far (RMS) simplifying may move the surface; 0 keeps every
    /// triangle. In cells, finer cells keep more triangles everywhere; in
    /// scene units, only where the finer cells show more shape.
    pub simplify: Width,
    /// How much colors hold back simplifying: 0 ignores them, higher keeps
    /// more vertices where colors change. A change from black to white
    /// counts as this times [`COLOR_CELLS`] cells of distance.
    pub color_detail: f32,
    /// Keep rims (where blockers cut the mesh open) as they are when
    /// simplifying, so a part meshed with the rest blocking meets the
    /// rest's mesh exactly. Else they're simplified along themselves,
    /// moving about half as far as Simplify lets the rest.
    pub keep_rims: bool,
    /// Cells per tile side; 0 picks the largest that fits in memory.
    pub tile: usize,
    /// Cells per side of the coarse lattice's cells for carving; 0 picks
    /// the smallest that fits in memory.
    pub coarse: usize,
    /// Move vertices onto the planes the views' normal priors show, which
    /// brings back edges and corners the smoothing rounded (if the views
    /// have normal priors; `views::sharpen`).
    pub sharpen: bool,
    /// With views: space none of them saw counts as inside, so the backs of
    /// surfaces facing only it (under a deck, past a crop's cut) aren't
    /// meshed, and where it meets space they saw, the mesh is left open, as
    /// at blockers. Only when carving: [`EmptySpace::Off`] fills nothing.
    pub fill_unseen: bool,
}

impl MeshSettings {
    /// [`Self::level`], kept off 0 and 1.
    fn level(&self) -> f32 {
        self.level.clamp(0.01, 0.99)
    }
}

impl Default for MeshSettings {
    fn default() -> Self {
        Self {
            cells: Cells::Count(256),
            level: 0.5,
            close_gaps: 1,
            close_openings: Width::Cells(1.0),
            smoothing: 1.0,
            relax: 8,
            min_piece: 0.05,
            min_opacity: 0.05,
            fit: false,
            simplify: Width::Cells(0.3),
            // Much lower, the simplifier merges fine texture (tiles, brick) away.
            color_detail: 3.0,
            keep_rims: false,
            tile: 0,
            coarse: 0,
            sharpen: true,
            fill_unseen: false,
        }
    }
}

/// Where empty space is, for carving it out of the field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EmptySpace {
    /// Around the splats: what lies outside the lattice is empty. For objects.
    Outside,
    /// Around this world-space point, e.g. the camera inside a room.
    Around(Vec3),
    /// Don't carve: thin sheets of splats get a surface on both sides.
    Off,
}

/// The mesh made from splats, in world space.
pub struct SplatMesh {
    pub positions: Vec<[f32; 3]>,
    /// Linear RGBA vertex colors.
    pub colors: Vec<[f32; 4]>,
    /// Three per triangle, counter-clockwise seen from outside.
    pub indices: Vec<u32>,
    /// Lattice size in samples, and the cell size.
    pub grid: [usize; 3],
    pub cell: f32,
    /// Number of tiles with something in them.
    pub tiles: usize,
    /// Triangles before simplifying.
    pub triangles_before: usize,
    /// Number of small pieces dropped.
    pub pieces_removed: usize,
    /// [`EmptySpace::Around`]'s point was outside the lattice, so empty
    /// space was carved from outside instead.
    pub point_outside: bool,
    /// Views of a capture used ([`MeshSource::views`]).
    pub views: usize,
    /// Coarse samples carved as floaters the views saw through.
    pub floaters: usize,
    /// Views whose depth prior added surface where the splats were thin,
    /// and views whose prior was dropped as it disagreed with the splats.
    pub prior_views: usize,
    pub priors_dropped: usize,
    /// The same for normal priors: views whose normal prior weighed their
    /// rays and sharpened the mesh, and views whose prior was dropped.
    pub normal_views: usize,
    pub normals_dropped: usize,
}

/// A splat as the mesher sees it, in world space.
#[derive(Clone, Copy)]
struct Blob {
    center: Vec3,
    /// Covariance: xx, xy, xz, yy, yz, zz.
    cov: [f32; 6],
    alpha: f32,
    /// Display color (as `sh_dc_to_rgb` gives).
    color: Vec3,
    /// Its surface is meshed; else it's a blocker (see the module docs).
    meshed: bool,
}

/// The splats to mesh, gathered from the document by [`MeshSource::gather`].
/// Meshing doesn't need the document, so it can run on another thread.
pub struct MeshSource {
    blobs: Vec<Blob>,
    /// Whether the splats are the selection (else a layer's or every
    /// visible one).
    pub from_selection: bool,
    /// Number of blockers: splats that shape the surface but whose own
    /// surface isn't kept ([`MeshSource::gather_with_blockers`]).
    pub blockers: usize,
    /// The splats' surface seen from a capture's views (rendered from these
    /// splats, blockers included): free space and a TSDF where they saw it
    /// (`views.rs`).
    pub views: Option<ViewMaps>,
}

impl MeshSource {
    /// The selected splats, or with no selection all visible ones, with
    /// their layers' transforms and color adjustments applied. `None` if
    /// there are none.
    pub fn gather(doc: &Document) -> Option<Self> {
        Self::gather_as(doc, None, false)
    }

    /// The splats [`MeshSource::gather_in`] takes (with `layer` `None`,
    /// [`MeshSource::gather`]), with the other visible splats as blockers:
    /// they count in the field, the carving and the views, but faces of
    /// their surface aren't kept (see the module docs).
    pub fn gather_with_blockers(doc: &Document, layer: Option<usize>) -> Option<Self> {
        Self::gather_as(doc, layer, true)
    }

    /// The selected splats, or with no selection the visible ones of
    /// `layer`, as [`MeshSource::gather`] takes them.
    pub fn gather_in(doc: &Document, layer: usize) -> Option<Self> {
        Self::gather_as(doc, Some(layer), false)
    }

    fn gather_as(doc: &Document, layer: Option<usize>, with_blockers: bool) -> Option<Self> {
        let selected = doc.selected_indices();
        let from_selection = !selected.is_empty();
        let in_layer = |i: usize| layer.is_none_or(|l| usize::from(doc.layer_of()[i]) == l);
        let meshed = |i: usize| {
            if from_selection {
                doc.is_selected(i)
            } else {
                doc.is_drawn(i) && in_layer(i)
            }
        };
        let indices = if with_blockers {
            doc.indices_where(|i| meshed(i) || doc.is_drawn(i))
        } else if from_selection {
            selected
        } else {
            doc.indices_where(meshed)
        };
        if indices.is_empty() {
            return None;
        }
        let layers: Vec<(glam::Mat4, Mat3, Mat3, f32)> = doc
            .layers()
            .iter()
            .map(|l| {
                let m = l.transform.matrix();
                (m, Mat3::from_mat4(m), l.adjust.matrix(), l.adjust.opacity)
            })
            .collect();
        let splats = doc.splats();
        let blobs = indices
            .into_iter()
            .map(|i| {
                let i = i as usize;
                let (model, linear, color, opacity) = &layers[doc.layer_of()[i] as usize];
                let [w, x, y, z] = splats.rotations[i];
                let r = Mat3::from_quat(Quat::from_xyzw(x, y, z, w).normalize());
                // The Mip-Splatting 3D filter widens and dims splats, as
                // the renderer does.
                let filter = splats.filter_3d.as_ref().map_or(0.0, |f| f[i]);
                let (scale, dim) = apply_filter_3d(splats.scales[i], filter);
                let a = *linear * r * Mat3::from_diagonal(scale);
                let s = a * a.transpose();
                Blob {
                    center: model.transform_point3(splats.positions[i].into()),
                    cov: [
                        s.x_axis.x, s.y_axis.x, s.z_axis.x, s.y_axis.y, s.z_axis.y, s.z_axis.z,
                    ],
                    alpha: sigmoid(splats.opacities[i]) * dim * opacity,
                    color: *color * sh_dc_to_rgb(splats.sh_dc[i]),
                    meshed: !with_blockers || meshed(i),
                }
            })
            .collect::<Vec<Blob>>();
        let blockers = blobs.iter().filter(|b| !b.meshed).count();
        Some(Self {
            blobs,
            from_selection,
            blockers,
            views: None,
        })
    }

    /// The width of the lattice's cells for `cells`, as [`MeshSource::mesh`]
    /// will make them (to render views' depth at a matching size first).
    pub fn cell(&self, settings: &MeshSettings) -> Option<f32> {
        let ids = self.ids(settings);
        Grid::lattice(&self.blobs, &ids, settings.cells).map(|g| g.cell)
    }

    /// The blobs opaque enough to mesh.
    fn ids(&self, settings: &MeshSettings) -> Vec<u32> {
        let min_opacity = settings.min_opacity.max(2.0 / 255.0);
        (0..self.blobs.len() as u32)
            .filter(|&i| {
                let b = &self.blobs[i as usize];
                b.alpha >= min_opacity && b.center.is_finite()
            })
            .collect()
    }

    /// Number of splats gathered.
    pub fn len(&self) -> usize {
        self.blobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blobs.is_empty()
    }

    /// Makes the mesh (see the module docs), reporting to `progress` and
    /// stopping early if it's cancelled. `Ok(None)` if no surface was found.
    pub fn mesh(
        &self,
        settings: &MeshSettings,
        empty: EmptySpace,
        progress: Span<'_>,
    ) -> Result<Option<SplatMesh>, Cancelled> {
        let ids = self.ids(settings);
        let Some(lattice) = Grid::lattice(&self.blobs, &ids, settings.cells) else {
            return Ok(None);
        };
        let level = settings.level();
        let views = self.views.as_ref().filter(|v| !v.views.is_empty());
        let truncation = views::TRUNCATION * lattice.cell;
        progress.set(0.02)?;

        // Empty space (and floaters the views saw through) on a coarse
        // lattice.
        let carving = if empty == EmptySpace::Off && views.is_none() {
            None
        } else {
            Some(self.carve(&lattice, &ids, settings, empty, progress.span(0.02, 0.08))?)
        };
        progress.set(0.1)?;

        // Tiles: cores of `tile` edge starts per axis, with margins.
        let margin = 2 * settings.relax
            + 2
            + if settings.fit {
                surface::FIT_REACH as usize + 2
            } else {
                0
            };
        let border = field::blur_radius(settings.smoothing) + settings.close_gaps + 2;
        let extra = margin + border + 1;
        let tile = if settings.tile > 0 {
            settings.tile
        } else {
            TILE_SIDE.saturating_sub(2 * extra).max(32)
        };
        let plan = TilePlan::new(&lattice, tile, extra);
        let lists = plan.assign(&self.blobs, &ids, &lattice);
        // Tiles where only blockers are have no surface to keep.
        let busy: Vec<usize> = (0..lists.len())
            .filter(|&t| lists[t].iter().any(|&i| self.blobs[i as usize].meshed))
            .collect();

        let tiles_span = progress.span(0.1, 0.9);
        let jobs: Vec<(TileJob, Span)> = busy
            .iter()
            .enumerate()
            .map(|(k, &t)| {
                let n = busy.len() as f32;
                let job = TileJob {
                    blobs: &self.blobs,
                    ids: &lists[t],
                    lattice: &lattice,
                    core: plan.core(t),
                    margin,
                    border,
                    carving: carving.as_ref(),
                    views,
                    truncation,
                    settings,
                    level,
                    alone: busy.len() == 1,
                };
                (job, tiles_span.span(k as f32 / n, (k + 1) as f32 / n))
            })
            .collect();
        let stitched = mesh_tiles(&jobs)?;
        let Stitched {
            mut positions,
            mut colors,
            mut indices,
            triangles_before,
            ..
        } = stitched;

        // Floaters.
        let (new_index, pieces_removed) =
            surface::small_pieces(&positions, &mut indices, settings.min_piece);
        positions = surface::remap(&positions, &new_index);
        colors = surface::remap(&colors, &new_index);
        if indices.is_empty() {
            return Ok(None);
        }
        // Simplify along the seams (and rims), which the tiles left alone.
        if busy.len() > 1 && settings.simplify.size(lattice.cell) > 0.0 {
            let locked = if settings.keep_rims {
                surface::boundary_vertices(positions.len(), &indices)
            } else {
                surface::relax_rims(&mut positions, &indices, settings.relax.max(1));
                vec![false; positions.len()]
            };
            simplify::simplify(
                &mut positions,
                &mut colors,
                &mut indices,
                &locked,
                tolerance(settings, lattice.cell),
                progress.span(0.9, 1.0),
            )?;
        }

        let (point_outside, floaters) = carving
            .as_ref()
            .map_or((false, 0), |c| (c.point_outside, c.floaters_removed));
        Ok(Some(SplatMesh {
            positions: positions.into_iter().map(Into::into).collect(),
            colors: colors
                .into_iter()
                .map(|c| {
                    let c = c.map(|c| srgb_to_linear(c.clamp(0.0, 1.0)));
                    [c.x, c.y, c.z, 1.0]
                })
                .collect(),
            indices,
            grid: lattice.global,
            cell: lattice.cell,
            tiles: busy.len(),
            triangles_before,
            pieces_removed,
            point_outside,
            views: views.map_or(0, |v| v.views.len()),
            floaters,
            prior_views: views.map_or(0, |v| {
                v.views.iter().filter(|m| !m.prior.is_empty()).count()
            }),
            priors_dropped: self.views.as_ref().map_or(0, |v| v.priors_dropped),
            normal_views: views.map_or(0, |v| {
                v.views.iter().filter(|m| !m.normals.is_empty()).count()
            }),
            normals_dropped: self.views.as_ref().map_or(0, |v| v.normals_dropped),
        }))
    }

    /// The coarse pass: empty space around the blobs `ids`, and floaters the
    /// views saw through, on a coarser lattice than `lattice`.
    fn carve(
        &self,
        lattice: &Grid,
        ids: &[u32],
        settings: &MeshSettings,
        empty: EmptySpace,
        progress: Span<'_>,
    ) -> Result<Carving, Cancelled> {
        let mut factor = settings.coarse.max(2);
        while settings.coarse == 0 && lattice.coarse(factor).len() > COARSE_SAMPLES {
            factor += 1;
        }
        let coarse = lattice.coarse(factor);
        let mut field = field::density(&coarse, &self.blobs, ids, progress.span(0.0, 0.5))?;
        let views = self.views.as_ref().filter(|v| !v.views.is_empty());
        // Where depth priors may add surface.
        let mass = views
            .filter(|v| v.views.iter().any(|m| !m.prior.is_empty()))
            .map(|_| views::near_mass(&coarse, &field));
        let free = match views {
            Some(maps) => Some(views::free_space(
                &coarse,
                &field,
                settings.level(),
                maps,
                lattice.cell,
                mass.as_deref().map(|near| MassGate {
                    grid: &coarse,
                    near,
                }),
                progress.span(0.5, 1.0),
            )?),
            None => None,
        };
        let mut floaters = 0;
        if let Some(free) = &free {
            for (i, v) in field.iter_mut().enumerate() {
                if free.floaters[i] {
                    *v = 0.0;
                    floaters += 1;
                } else if free.prior_solid[i] {
                    // So empty space doesn't leak through where the
                    // splats are thin.
                    *v = 1.0;
                }
            }
        }
        let unseen = free
            .as_ref()
            .filter(|_| settings.fill_unseen && empty != EmptySpace::Off)
            .map(|free| views::unseen(&coarse, &field, settings.level(), &free.seen, lattice.cell));
        let mut point_outside = false;
        let empty = match empty {
            EmptySpace::Off => None,
            EmptySpace::Outside | EmptySpace::Around(_) => {
                let seed = match empty {
                    EmptySpace::Around(p) => Some(p),
                    _ => None,
                };
                let gaps = settings.close_gaps.div_ceil(factor);
                let opening = settings.close_openings.size(lattice.cell) / coarse.cell;
                // `as` saturates: NaN and negative widths become 0.
                let openings = (opening.ceil() as usize).min(MAX_OPENING_SAMPLES).max(gaps);
                // The views don't seed it (see `views`).
                let (empty, outside) = field::empty_space(
                    &field,
                    &coarse,
                    settings.level(),
                    gaps,
                    openings,
                    seed,
                    unseen.as_deref(),
                );
                point_outside = outside;
                Some(empty)
            }
        };
        Ok(Carving {
            empty,
            floaters: free.map(|f| f.floaters),
            unseen,
            mass,
            coarse,
            factor,
            floaters_removed: floaters,
            point_outside,
        })
    }
}

/// Meshes the tiles `jobs` (each with its share of the progress) and
/// stitches their pieces. Each tile's colors and simplifying (much of it on
/// one thread) go to the thread pool as soon as its surface is made, so many
/// run at once, beside the next tiles' fields. Surfaces are made one at a
/// time, which bounds the memory their fields hold; the surfaces waiting to
/// be finished are small next to a field. Results come back through a
/// channel and are stitched in tile order, so the mesh is the same however
/// the threads ran.
fn mesh_tiles(jobs: &[(TileJob<'_>, Span<'_>)]) -> Result<Stitched, Cancelled> {
    let (send, finished) = std::sync::mpsc::channel();
    let mut cancelled = None;
    rayon::scope(|scope| {
        for (k, (job, span)) in jobs.iter().enumerate() {
            match job.surface(*span) {
                Ok(Some(surface)) => {
                    let send = send.clone();
                    scope.spawn(move |_| {
                        // The receiver outlives the scope: this can't fail.
                        let _ = send.send((k, job.finish(surface, *span)));
                    });
                }
                Ok(None) => {}
                Err(e) => {
                    cancelled = Some(e);
                    break;
                }
            }
        }
    });
    drop(send);
    if let Some(e) = cancelled {
        return Err(e);
    }
    let mut pieces: Vec<(usize, Result<Piece, Cancelled>)> = finished.into_iter().collect();
    pieces.sort_unstable_by_key(|(k, _)| *k);
    let mut stitched = Stitched::default();
    for (_, piece) in pieces {
        stitched.add(piece?);
    }
    Ok(stitched)
}

fn tolerance(settings: &MeshSettings, cell: f32) -> Tolerance {
    Tolerance {
        distance: settings.simplify.size(cell),
        color: settings.color_detail * COLOR_CELLS * cell,
    }
}

#[cfg(test)]
mod tests;
