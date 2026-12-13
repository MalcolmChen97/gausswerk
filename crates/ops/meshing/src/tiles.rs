//! Meshing tile by tile (the crate's **Tiles**): the coarse pass's carving,
//! how the lattice splits into tiles, meshing one, and stitching their
//! pieces into one mesh.

use std::collections::HashMap;
use std::ops::Range;

use glam::Vec3;
use gw_core::capture::depth::ViewMaps;
use gw_core::parallel::for_each_slab;
use gw_core::progress::{Cancelled, Progress, Span};

use crate::field::Grid;
use crate::views::MassGate;
use crate::{Blob, MeshSettings, tolerance};

/// The coarse pass's result: where empty space surely is.
pub(super) struct Carving {
    /// Per coarse sample: where empty space is (`None`: nothing is filled).
    pub(super) empty: Option<crate::field::EmptySamples>,
    /// Per coarse sample: a floater the views saw through.
    pub(super) floaters: Option<Vec<bool>>,
    /// Per coarse sample: space no view saw, which counts as inside
    /// (`MeshSettings::fill_unseen`; `views::unseen`).
    pub(super) unseen: Option<Vec<bool>>,
    /// Per coarse sample: near splat mass, where priors may add surface
    /// (`None` without priors).
    pub(super) mass: Option<Vec<bool>>,
    pub(super) coarse: Grid,
    /// Coarse cells are this many lattice cells.
    pub(super) factor: usize,
    /// How many coarse samples were floaters.
    pub(super) floaters_removed: usize,
    /// Whether the point empty space was flooded from was outside the
    /// splats (see [`crate::SplatMesh::point_outside`]).
    pub(super) point_outside: bool,
}

impl Carving {
    /// The coarse sample nearest lattice sample `g`.
    fn coarse_of(&self, g: [usize; 3]) -> usize {
        let c: [usize; 3] = std::array::from_fn(|a| {
            ((g[a] + self.factor / 2) / self.factor).min(self.coarse.n[a] - 1)
        });
        self.coarse.index(c[0], c[1], c[2])
    }

    /// Clears `field` on `grid` (a tile of the lattice) where the views saw
    /// through floaters, unless `tsdf`'s views saw a surface right there.
    fn drop_floaters(&self, field: &mut [f32], grid: &Grid, tsdf: Option<&crate::views::Tsdf>) {
        let Some(floaters) = &self.floaters else {
            return;
        };
        let [nx, ny, nz] = grid.n;
        for z in 0..nz {
            for y in 0..ny {
                for x in 0..nx {
                    let i = grid.index(x, y, z);
                    if floaters[self.coarse_of(grid.global_of([x, y, z]))]
                        && !tsdf.is_some_and(|t| t.is_seen(i))
                    {
                        field[i] = 0.0;
                    }
                }
            }
        }
    }

    /// The samples of `grid` (a tile) whose faces go: those `fill_inside`
    /// `filled` where no view saw (`unseen`), and any but the splats' own
    /// solid samples (`field` at `level` or above, not filled) within
    /// `reach` of those. The reach takes in what the gap closing filled
    /// beside them (a wedge of seen space where unseen space meets a
    /// surface at a slant) and what the blur makes solid next to them. The
    /// splats' samples keep their faces, so the mesh opens where unseen
    /// space meets space the views saw.
    fn unseen_fill(
        &self,
        unseen: &[bool],
        filled: &[bool],
        field: &[f32],
        level: f32,
        grid: &Grid,
        reach: usize,
    ) -> Vec<bool> {
        let [nx, ny, _] = grid.n;
        let plane = grid.plane();
        let mut fill = vec![false; grid.len()];
        let _ = for_each_slab(
            &mut fill,
            plane,
            Progress::default().span(0.0, 1.0),
            |z0, slab| {
                for (k, f) in slab.iter_mut().enumerate() {
                    let i = z0 * plane + k;
                    let g = grid.global_of([i % nx, i / nx % ny, i / plane]);
                    *f = filled[i] && unseen[self.coarse_of(g)];
                }
                Ok(())
            },
        );
        let near = crate::field::dilate(&fill, grid.n, reach);
        (0..grid.len())
            .map(|i| near[i] && (filled[i] || field[i] < level))
            .collect()
    }

    /// Whether lattice sample `g` lies on the enclosed side of the coarse
    /// pass's walls: `enclosed` (`field::EmptySamples::enclosed`)
    /// interpolated trilinearly from the corners of its coarse cell.
    fn is_enclosed(&self, enclosed: &[i8], g: [usize; 3]) -> bool {
        let f = self.factor;
        let n = self.coarse.n;
        let lo: [usize; 3] = std::array::from_fn(|a| (g[a] / f).min(n[a] - 1));
        let hi: [usize; 3] = std::array::from_fn(|a| (lo[a] + 1).min(n[a] - 1));
        let t: [f32; 3] = std::array::from_fn(|a| (g[a] % f) as f32 / f as f32);
        let mut s = 0.0;
        for (z, wz) in [(lo[2], 1.0 - t[2]), (hi[2], t[2])] {
            for (y, wy) in [(lo[1], 1.0 - t[1]), (hi[1], t[1])] {
                for (x, wx) in [(lo[0], 1.0 - t[0]), (hi[0], t[0])] {
                    s += wx * wy * wz * enclosed[self.coarse.index(x, y, z)] as f32;
                }
            }
        }
        s > 0.0
    }
}

/// How the lattice splits into tiles. A tile's *core* is the edges (named by
/// their first sample) it makes faces for; edges start from sample 1 to
/// `global − 2`, so each axis has `global − 2` of them, cut into runs of
/// `tile`. Around the core, `extra` samples on each side hold the margin and
/// what the field there needs.
pub(super) struct TilePlan {
    tile: usize,
    extra: usize,
    counts: [usize; 3],
    global: [usize; 3],
}

impl TilePlan {
    pub(super) fn new(lattice: &Grid, tile: usize, extra: usize) -> Self {
        let counts = lattice.global.map(|g| (g - 2).div_ceil(tile));
        Self {
            tile,
            extra,
            counts,
            global: lattice.global,
        }
    }

    fn len(&self) -> usize {
        self.counts.iter().product()
    }

    fn coords(&self, t: usize) -> [usize; 3] {
        let [nx, ny, _] = self.counts;
        [t % nx, t / nx % ny, t / (nx * ny)]
    }

    /// The core of tile `t`: edge starts per axis.
    pub(super) fn core(&self, t: usize) -> [Range<usize>; 3] {
        let c = self.coords(t);
        std::array::from_fn(|a| {
            let start = 1 + c[a] * self.tile;
            start..(start + self.tile).min(self.global[a] - 1)
        })
    }

    /// The blobs `ids` reaching into each tile (with its extra samples).
    pub(super) fn assign(&self, blobs: &[Blob], ids: &[u32], lattice: &Grid) -> Vec<Vec<u32>> {
        let mut lists = vec![Vec::new(); self.len()];
        let extra = self.extra as f32;
        for &i in ids {
            let b = &blobs[i as usize];
            let half = b.reach(lattice.cell);
            // The range of tiles along each axis whose samples the blob's
            // box overlaps.
            let range: [Range<usize>; 3] = std::array::from_fn(|a| {
                let to_sample = |v: f32| (v - lattice.origin[a]) / lattice.cell;
                let (lo, hi) = (
                    to_sample(b.center[a] - half[a]),
                    to_sample(b.center[a] + half[a]),
                );
                let first = ((lo - 1.0 - extra) / self.tile as f32).floor().max(0.0) as usize;
                let last = ((hi - 1.0 + extra) / self.tile as f32).floor().max(0.0) as usize;
                first.min(self.counts[a])..(last + 1).min(self.counts[a])
            });
            for z in range[2].clone() {
                for y in range[1].clone() {
                    for x in range[0].clone() {
                        lists[(z * self.counts[1] + y) * self.counts[0] + x].push(i);
                    }
                }
            }
        }
        lists
    }
}

/// Meshing one tile.
pub(super) struct TileJob<'a> {
    pub(super) blobs: &'a [Blob],
    /// The blobs reaching into the tile.
    pub(super) ids: &'a [u32],
    pub(super) lattice: &'a Grid,
    pub(super) core: [Range<usize>; 3],
    pub(super) margin: usize,
    pub(super) border: usize,
    pub(super) carving: Option<&'a Carving>,
    pub(super) views: Option<&'a ViewMaps>,
    /// The TSDF's truncation distance.
    pub(super) truncation: f32,
    pub(super) settings: &'a MeshSettings,
    pub(super) level: f32,
    /// The only tile with a surface: it has no seams.
    pub(super) alone: bool,
}

/// A tile's finished part of the mesh.
pub(super) struct Piece {
    positions: Vec<Vec3>,
    colors: Vec<Vec3>,
    indices: Vec<u32>,
    /// Per vertex: its lattice cube if it's on a seam (or an open edge),
    /// to merge it with the same vertex of neighbouring tiles.
    seams: Vec<Option<u64>>,
    triangles_before: usize,
}

/// A tile's surface, smoothed and cut to its core, before colors and
/// simplifying.
pub(super) struct TileSurface {
    grid: Grid,
    positions: Vec<Vec3>,
    indices: Vec<u32>,
    /// Each vertex's lattice cube.
    cubes: Vec<u64>,
}

impl TileJob<'_> {
    /// The field, the surface and its smoothing: the first 65 % of `progress`.
    pub(super) fn surface(&self, progress: Span) -> Result<Option<TileSurface>, Cancelled> {
        let global = self.lattice.global;
        let settings = self.settings;
        // Edges that get faces: the core and the margin around it.
        let own: [Range<usize>; 3] = std::array::from_fn(|a| {
            let c = &self.core[a];
            c.start.saturating_sub(self.margin).max(1)..(c.end + self.margin).min(global[a] - 1)
        });
        // Samples: those around the edges, and what the blur and the gap
        // closing read around those.
        let lo = own.clone().map(|r| r.start.saturating_sub(1 + self.border));
        let hi: [usize; 3] = std::array::from_fn(|a| own[a].end + 1 + self.border);
        let grid = self.lattice.tile(lo, hi);

        let mut field =
            crate::field::density(&grid, self.blobs, self.ids, progress.span(0.0, 0.35))?;
        let gate = self.carving.and_then(|c| {
            let near = c.mass.as_deref()?;
            Some(MassGate {
                grid: &c.coarse,
                near,
            })
        });
        let tsdf = match self.views {
            Some(maps) => Some(crate::views::tsdf(
                &grid,
                maps,
                self.truncation,
                gate,
                progress.span(0.35, 0.45),
            )?),
            None => None,
        };
        if let Some(carving) = self.carving {
            carving.drop_floaters(&mut field, &grid, tsdf.as_ref());
        }
        if let Some(tsdf) = tsdf {
            tsdf.blend_into(&mut field, self.level, grid.cell);
        }
        let mut skip = None;
        if let Some(carving) = self.carving
            && let Some(empty) = &carving.empty
        {
            // Seeds deep in empty space, and on the tile's border wherever
            // the coarse flood reached. Deep space starts a few coarse cells
            // from a surface, which can be further than a tile reaches past
            // its core, so a tile can have none of those. What the
            // coarse flood found enclosed stays closed, though the tile's
            // finer gap closing would let its flood in (`field::enclosure`).
            let filled = crate::field::fill_inside(
                &mut field,
                &grid,
                self.level,
                settings.close_gaps,
                |p, border| {
                    let c = carving.coarse_of(grid.global_of(p));
                    empty.deep[c] || border && empty.reached[c]
                },
                |p| {
                    empty
                        .enclosed
                        .as_deref()
                        .is_some_and(|e| carving.is_enclosed(e, grid.global_of(p)))
                },
            );
            skip = carving.unseen.as_deref().map(|unseen| {
                let reach = settings.close_gaps + 2;
                carving.unseen_fill(unseen, &filled, &field, self.level, &grid, reach)
            });
        }
        progress.set(0.5)?;
        crate::field::blur(
            &mut field,
            &grid,
            settings.smoothing,
            progress.span(0.5, 0.6),
        )?;
        let net = crate::surface::surface_nets(
            &field,
            &grid,
            self.level,
            &own,
            &self.core,
            skip.as_deref(),
        );
        drop((field, skip));
        if net.indices.is_empty() {
            return Ok(None);
        }

        // Smooth with the margin, then keep the core.
        let crate::surface::Net {
            positions,
            cubes,
            mut indices,
            core,
        } = net;
        let new_index = crate::surface::compact(&mut indices, positions.len(), |_| true);
        let mut positions = crate::surface::remap(&positions, &new_index);
        let cubes = crate::surface::remap(&cubes, &new_index);
        let pinned = crate::surface::boundary_vertices(positions.len(), &indices);
        crate::surface::relax(&mut positions, &indices, settings.relax, &pinned);
        if settings.fit {
            let normals = crate::surface::vertex_normals(&positions, &indices);
            positions = crate::surface::fit_to_splats(
                &positions,
                &normals,
                self.blobs,
                self.ids,
                &grid,
                progress.span(0.6, 0.65),
            )?;
            crate::surface::relax(&mut positions, &indices, settings.relax, &pinned);
        }
        if settings.sharpen
            && let Some(maps) = self.views
        {
            crate::views::sharpen(
                &grid,
                maps,
                gate,
                &mut positions,
                &indices,
                &cubes,
                &pinned,
                progress.span(0.6, 0.65),
            )?;
        }
        let new_index = crate::surface::compact(&mut indices, positions.len(), |k| core[k]);
        let positions = crate::surface::remap(&positions, &new_index);
        let cubes = crate::surface::remap(&cubes, &new_index);
        if indices.is_empty() {
            return Ok(None);
        }
        progress.set(0.65)?;
        Ok(Some(TileSurface {
            grid,
            positions,
            indices,
            cubes,
        }))
    }

    /// Colors and simplifying: the last 35 % of `progress`.
    pub(super) fn finish(&self, surface: TileSurface, progress: Span) -> Result<Piece, Cancelled> {
        let TileSurface {
            grid,
            mut positions,
            mut indices,
            mut cubes,
        } = surface;
        let normals = crate::surface::vertex_normals(&positions, &indices);
        let (mut colors, meshed) = crate::color::vertex_colors(
            &positions,
            &normals,
            &indices,
            self.blobs,
            self.ids,
            &grid,
            progress.span(0.65, 0.8),
        )?;
        if self.ids.iter().any(|&i| !self.blobs[i as usize].meshed) {
            // Blockers' surface goes: triangles whose corners show mostly
            // blockers. Meshing the blockers instead keeps exactly the
            // others (but for ties), so both meet along the same rim.
            let keep: Vec<bool> = indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| t.iter().map(|&i| meshed[i as usize]).sum::<f32>() > 1.5)
                .collect();
            let new_index = crate::surface::compact(&mut indices, positions.len(), |k| keep[k]);
            positions = crate::surface::remap(&positions, &new_index);
            colors = crate::surface::remap(&colors, &new_index);
            cubes = crate::surface::remap(&cubes, &new_index);
        }
        let triangles_before = indices.len() / 3;

        // Seams (and rims, which can't be told from them here) stay put
        // when simplifying, so they still match the neighbouring tiles' and
        // can be merged. A tile alone has rims only.
        let seam = crate::surface::boundary_vertices(positions.len(), &indices);
        let simplify = self.settings.simplify.size(grid.cell) > 0.0;
        let locked = if self.alone && !self.settings.keep_rims && simplify {
            crate::surface::relax_rims(&mut positions, &indices, self.settings.relax.max(1));
            vec![false; positions.len()]
        } else {
            seam.clone()
        };
        let new_index = crate::simplify::simplify(
            &mut positions,
            &mut colors,
            &mut indices,
            &locked,
            tolerance(self.settings, grid.cell),
            progress.span(0.8, 1.0),
        )?;
        let mut seams = vec![None; positions.len()];
        for (old, &new) in new_index.iter().enumerate() {
            if new != u32::MAX && seam[old] {
                seams[new as usize] = Some(cubes[old]);
            }
        }
        Ok(Piece {
            positions,
            colors,
            indices,
            seams,
            triangles_before,
        })
    }
}

/// The tiles' pieces joined into one mesh.
#[derive(Default)]
pub(super) struct Stitched {
    pub(super) positions: Vec<Vec3>,
    pub(super) colors: Vec<Vec3>,
    pub(super) indices: Vec<u32>,
    /// The vertex made for each seam cube so far.
    seams: HashMap<u64, u32>,
    pub(super) triangles_before: usize,
}

impl Stitched {
    pub(super) fn add(&mut self, piece: Piece) {
        let mut index = Vec::with_capacity(piece.positions.len());
        for i in 0..piece.positions.len() {
            if let Some(cube) = piece.seams[i]
                && let Some(&existing) = self.seams.get(&cube)
            {
                index.push(existing);
                continue;
            }
            let new = self.positions.len() as u32;
            self.positions.push(piece.positions[i]);
            self.colors.push(piece.colors[i]);
            if let Some(cube) = piece.seams[i] {
                self.seams.insert(cube, new);
            }
            index.push(new);
        }
        self.indices
            .extend(piece.indices.iter().map(|&i| index[i as usize]));
        self.triangles_before += piece.triangles_before;
    }
}
