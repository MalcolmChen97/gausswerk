//! Baking meshes into splats. This
//! module places the splats: where they go on the mesh surface, how they're
//! oriented and sized, and the surface attributes a shader needs to shade
//! them (normals, tangents, texture coordinates and their footprint). The
//! shading and the fit to spherical harmonics happen on the GPU.
//!
//! Each triangle is sampled on a square lattice in its plane. The lattice
//! depends only on the plane (not on the triangle), so triangles in the same
//! plane, such as the two halves of a quad, share it and their seam doesn't
//! show. A point on a shared edge belongs to exactly one of the triangles (the
//! "top-left" rule of rasterizers).
//!
//! That only works for planes large next to the spacing. A triangle smaller
//! than a lattice cell contains a point with the probability its area
//! implies, so on curved or finely tessellated meshes the count comes out
//! right but the samples are scattered at random: they clump, and the gaps
//! between the clumps show through. So planes smaller than [`LATTICE_AREA`]
//! are sampled [`OVERSAMPLE`] times as densely, and the samples are thinned
//! to the spacing by sample elimination ([`eliminate`]), which spreads them
//! about as evenly as a lattice.

mod eliminate;
mod sides;

use std::ops::Range;
use std::sync::Arc;

use glam::{DVec2, Mat2, Mat3, Mat4, Quat, Vec2, Vec3, Vec4};

use crate::SplatCloud;
use crate::encoding::logit;
use crate::mesh::{Material, MeshScene, Primitive};
use crate::primitive::SplatStyle;
use crate::sampling::mix;

/// One splat on a mesh surface, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub position: Vec3,
    /// The disc: local X and Y in the triangle's plane, Z its normal (on the
    /// side the vertex normals face).
    pub rotation: Quat,
    /// Unit shading normal, interpolated from the vertex normals.
    pub normal: Vec3,
    /// Tangent along increasing u of the normal texture's coordinates, with
    /// the bitangent sign in w (bitangent = w · normal × tangent).
    pub tangent: Vec4,
    /// Texture coordinates, sets 0 and 1 (zero if the mesh has none).
    pub uv: [Vec2; 2],
    /// Per UV set, how the texture coordinates change over one spacing along
    /// the disc's X and Y: the footprint for filtered texture lookups.
    pub uv_footprint: [[Vec2; 2]; 2],
    /// Linear RGBA vertex color (white if the mesh has none).
    pub color: Vec4,
    /// Whether the back of the disc is lit apart, as the back of a
    /// double-sided surface (on an open piece of surface: `sides`), rather
    /// than mirroring the front.
    pub two_sided: bool,
}

/// A primitive of a node, with samples placed on it. A primitive can have
/// two parts: the samples on its large planes' lattices, and the ones
/// spread over its small ones.
#[derive(Clone, Debug)]
pub struct Part {
    /// Index into [`MeshScene::nodes`].
    pub node: usize,
    /// Index into the node's mesh's primitives.
    pub primitive: usize,
    pub material: Arc<Material>,
    /// Mesh to world: the layer's transform times the node's.
    pub model: Mat4,
    /// The node's color matrix and opacity (with its ancestors').
    pub tint: Mat3,
    pub opacity: f32,
    /// Its samples in [`Placement::samples`].
    pub samples: Range<usize>,
}

/// Splats placed on a mesh scene: [`place`]'s result.
#[derive(Clone, Debug, Default)]
pub struct Placement {
    /// Distance between neighbouring samples.
    pub spacing: f32,
    pub samples: Vec<Sample>,
    /// The parts with samples, in order: their ranges cover `samples`.
    pub parts: Vec<Part>,
}

/// Visible primitives of `scene` with their mesh-to-world transforms.
fn visible_primitives(
    scene: &MeshScene,
    model: Mat4,
) -> impl Iterator<Item = (usize, usize, &Primitive, Mat4, Mat3, f32)> {
    let resolved = scene.resolve();
    scene
        .nodes
        .iter()
        .enumerate()
        .filter_map(move |(i, node)| {
            let r = resolved[i];
            let mesh = node.mesh.as_ref().filter(|_| r.visible)?;
            Some((i, mesh, model * r.matrix, r.tint, r.opacity))
        })
        .flat_map(|(i, mesh, m, tint, opacity)| {
            mesh.primitives
                .iter()
                .enumerate()
                .map(move |(k, p)| (i, k, p, m, tint, opacity))
        })
}

/// World-space corners of triangle `t` of `p`.
fn corners(p: &Primitive, t: &[u32; 3], model: Mat4) -> [Vec3; 3] {
    t.map(|i| model.transform_point3(Vec3::from(p.positions[i as usize])))
}

/// Total area of the visible meshes of `scene` placed with `model` (the
/// layer's transform), in world units.
pub fn surface_area(scene: &MeshScene, model: Mat4) -> f32 {
    let mut area = 0.0f64;
    for (_, _, p, m, _, _) in visible_primitives(scene, model) {
        for t in p.indices.as_chunks::<3>().0 {
            let [a, b, c] = corners(p, t, m);
            area += 0.5 * (b - a).cross(c - a).length() as f64;
        }
    }
    area as f32
}

/// The spacing that puts about `budget` splats on a surface of `area`.
pub fn spacing_for_budget(area: f32, budget: usize) -> f32 {
    (area / budget.max(1) as f32).sqrt()
}

/// The sampling lattice of a plane: points `(i, j) · spacing + offset` in
/// the plane's (u, v) coordinates, for integers i, j.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lattice {
    u: Vec3,
    v: Vec3,
    /// In units of the spacing, 0..1.
    offset: DVec2,
}

/// The plane with unit normal `n`: its normal, the same for `n` and `-n`,
/// and the direction its lattice's rows run in.
fn plane_axes(n: Vec3) -> (Vec3, Vec3) {
    // One normal per plane, whichever way the triangle faces.
    let n = if n.dot(Vec3::new(0.573, 0.707, 0.415)) < 0.0 {
        -n
    } else {
        n
    };
    // Lines across walls run level, on floors along X.
    let helper = if n.y.abs() < 0.99 { Vec3::Y } else { Vec3::X };
    (n, (helper - n * n.dot(helper)).normalize())
}

/// A hash of the plane with normal `n` (from [`plane_axes`]) through
/// `point`, rounded so that triangles in one plane get the same.
fn plane_key(n: Vec3, point: Vec3, spacing: f32) -> u64 {
    let key = (n * 4096.0)
        .round()
        .as_ivec3()
        .to_array()
        .map(|k| k as i64)
        .into_iter()
        .chain([(n.dot(point) as f64 / spacing as f64 * 64.0).round() as i64]);
    let mut h = 0x243f_6a88_85a3_08d3u64;
    for k in key {
        h = mix(h ^ k as u64);
    }
    h
}

impl Lattice {
    /// The lattice of the plane with unit normal `n` through `point`, the
    /// same for `n` and `-n` and any point of the plane.
    fn of_plane(n: Vec3, point: Vec3, spacing: f32) -> Self {
        let (n, u) = plane_axes(n);
        // Different planes get unrelated offsets. A fixed one would put the
        // lattice in the same spot on every face of a mesh centered on the
        // origin (a sphere's faces would all get the same count), skewing
        // the density. Hashing the rounded plane keeps the offset the same
        // for triangles in one plane.
        let h = plane_key(n, point, spacing);
        let unit = |h: u64| (h >> 11) as f64 / (1u64 << 53) as f64;
        Self {
            u,
            v: n.cross(u),
            offset: DVec2::new(unit(h), unit(mix(h))),
        }
    }

    /// `p`'s plane coordinates in units of the spacing, relative to the
    /// lattice, so lattice points are at integer coordinates.
    fn coordinates(&self, p: Vec3, inv_spacing: f64) -> DVec2 {
        DVec2::new(p.dot(self.u) as f64, p.dot(self.v) as f64) * inv_spacing - self.offset
    }
}

/// Whether a point exactly on the edge from `p` to `q` of a counterclockwise
/// triangle belongs to it: edges on its top or left side do, so of two
/// triangles sharing an edge exactly one gets the point.
fn owns_edge(p: DVec2, q: DVec2) -> bool {
    let e = q - p;
    e.y < 0.0 || (e.y == 0.0 && e.x > 0.0)
}

/// The integer points inside the triangle `t` (counterclockwise, in lattice
/// coordinates), as barycentric weights of its corners.
fn lattice_points(t: [DVec2; 3], mut emit: impl FnMut([f64; 3])) {
    let area2 = (t[1] - t[0]).perp_dot(t[2] - t[0]);
    if area2 <= 0.0 {
        return;
    }
    let min = t[0].min(t[1]).min(t[2]);
    let max = t[0].max(t[1]).max(t[2]);
    let edges = [(1, 2), (2, 0), (0, 1)];
    let owns = edges.map(|(i, j)| owns_edge(t[i], t[j]));
    for j in min.y.ceil() as i64..=max.y.floor() as i64 {
        for i in min.x.ceil() as i64..=max.x.floor() as i64 {
            let q = DVec2::new(i as f64, j as f64);
            // Edge functions: twice the area of the sub-triangle opposite
            // each corner, all positive inside.
            let w = edges.map(|(a, b)| (t[b] - t[a]).perp_dot(q - t[a]));
            let inside = (0..3).all(|k| w[k] > 0.0 || (w[k] == 0.0 && owns[k]));
            if inside {
                emit(w.map(|w| w / area2));
            }
        }
    }
}

/// Planes with at least this area, in spacings², are sampled on their
/// lattice; smaller ones get their samples spread by [`eliminate`].
const LATTICE_AREA: f64 = 16.0;
/// Samples placed per sample kept on planes smaller than [`LATTICE_AREA`].
/// Yuksel suggests 3 to 5: fewer leave the result closer to random.
const OVERSAMPLE: f64 = 4.0;
/// Below this many per sample kept, eliminating isn't worth it: the planes
/// smaller than [`LATTICE_AREA`] get their lattices too.
const MIN_OVERSAMPLE: f64 = 2.0;
/// At most this many samples to eliminate from (32 bytes each, plus about
/// as much while eliminating), so huge bakes don't run out of memory.
const MAX_CANDIDATES: f64 = 16_000_000.0;

/// A visible primitive with its mesh-to-world transform and what its
/// triangles' samples share.
struct Source<'a> {
    node: usize,
    primitive: usize,
    p: &'a Primitive,
    model: Mat4,
    model3: Mat3,
    normal_matrix: Mat3,
    tint: Mat3,
    opacity: f32,
    /// The normal map's UV set and transform, which decide the tangents.
    tangent_set: usize,
    tangent_xform: Mat2,
}

/// A triangle in world space.
struct Triangle {
    corners: [Vec3; 3],
    /// Unit normal of its plane, either side.
    face: Vec3,
    /// `face` on the side the vertex normals face.
    z: Vec3,
    /// Unit vertex normals in world space.
    normals: [Vec3; 3],
}

impl Triangle {
    fn area(&self) -> f64 {
        let [a, b, c] = self.corners;
        0.5 * (b - a).cross(c - a).length() as f64
    }

    /// The point with barycentric weights `w`.
    fn at(&self, w: [f32; 3]) -> Vec3 {
        let [a, b, c] = self.corners;
        a * w[0] + b * w[1] + c * w[2]
    }

    /// The points of its plane's lattice for `spacing` inside it, as
    /// barycentric weights of its corners.
    fn lattice_points(&self, spacing: f32, mut emit: impl FnMut([f32; 3])) {
        let lattice = Lattice::of_plane(self.face, self.corners[0], spacing);
        let mut t2 = self
            .corners
            .map(|p| lattice.coordinates(p, 1.0 / spacing as f64));
        let mut order = [0usize, 1, 2];
        if (t2[1] - t2[0]).perp_dot(t2[2] - t2[0]) < 0.0 {
            t2.swap(1, 2);
            order.swap(1, 2);
        }
        lattice_points(t2, |w| {
            // Weights of the corners in their original order.
            let mut weight = [0.0f32; 3];
            for k in 0..3 {
                weight[order[k]] = w[k] as f32;
            }
            emit(weight)
        });
    }
}

/// A triangle with what its samples get besides their position.
struct Facet {
    triangle: Triangle,
    rotation: Quat,
    uvs: [[Vec2; 3]; 2],
    uv_footprint: [[Vec2; 2]; 2],
    /// The tangent for samples without vertex tangents.
    face_tangent: Vec3,
    colors: [Vec4; 3],
    tangents: Option<[Vec4; 3]>,
    two_sided: bool,
}

impl<'a> Source<'a> {
    fn new(
        (node, primitive, p, model, tint, opacity): (usize, usize, &'a Primitive, Mat4, Mat3, f32),
    ) -> Self {
        let normal_tex = p.material.normal_texture.as_ref();
        Self {
            node,
            primitive,
            p,
            model,
            model3: Mat3::from_mat4(model),
            normal_matrix: Mat3::from_mat4(model).inverse().transpose(),
            tint,
            opacity,
            tangent_set: normal_tex.map_or(0, |t| t.uv_set.min(1) as usize),
            tangent_xform: normal_tex.map_or(Mat2::IDENTITY, |t| {
                Mat2::from_cols(t.transform[0].into(), t.transform[1].into())
            }),
        }
    }

    fn triangles(&self) -> &'a [[u32; 3]] {
        self.p.indices.as_chunks::<3>().0
    }

    /// Triangle `t` in world space, `None` if it has no area.
    fn triangle(&self, t: &[u32; 3]) -> Option<Triangle> {
        let corners = corners(self.p, t, self.model);
        let [a, b, c] = corners;
        let face = (b - a).cross(c - a).try_normalize()?;
        let normals = t.map(|i| {
            (self.normal_matrix * Vec3::from(self.p.normals[i as usize])).normalize_or_zero()
        });
        // The disc faces the way the vertex normals do, whatever the winding.
        let mean_normal = normals[0] + normals[1] + normals[2];
        let z = if face.dot(mean_normal) < 0.0 {
            -face
        } else {
            face
        };
        Some(Triangle {
            corners,
            face,
            z,
            normals,
        })
    }

    /// `triangle` (triangle `t`) with what its samples `spacing` apart get,
    /// shaded on `two_sided`.
    fn facet(&self, triangle: Triangle, t: &[u32; 3], spacing: f32, two_sided: bool) -> Facet {
        let p = self.p;
        let vertex = |i: usize| t[i] as usize;
        let [a, b, c] = triangle.corners;
        let z = triangle.z;
        let (_, x) = plane_axes(triangle.face);
        let y = z.cross(x);
        let rotation = Quat::from_mat3(&Mat3::from_cols(x, y, z));
        // UV change along the disc's axes over one spacing: solve
        // d = α e1 + β e2 in the plane, then duv = α Δuv1 + β Δuv2.
        let (e1, e2) = (b - a, c - a);
        let gram = Mat2::from_cols(
            Vec2::new(e1.dot(e1), e1.dot(e2)),
            Vec2::new(e1.dot(e2), e2.dot(e2)),
        );
        let gram_inv = gram.inverse();
        let coefficients = |d: Vec3| gram_inv * Vec2::new(d.dot(e1), d.dot(e2));
        let (cx, cy) = (coefficients(x * spacing), coefficients(y * spacing));
        let uvs = p.uvs.each_ref().map(|set| {
            set.as_ref().map_or([Vec2::ZERO; 3], |uv| {
                [0, 1, 2].map(|i| Vec2::from(uv[vertex(i)]))
            })
        });
        let uv_footprint = uvs.map(|uv| {
            let (d1, d2) = (uv[1] - uv[0], uv[2] - uv[0]);
            [cx.x * d1 + cx.y * d2, cy.x * d1 + cy.y * d2]
        });
        // Without vertex tangents: along increasing u of the normal map
        // (as the mesh shader derives them), bitangent n × t.
        let face_tangent = {
            let uv = uvs[self.tangent_set].map(|uv| self.tangent_xform * uv);
            let (d1, d2) = (uv[1] - uv[0], uv[2] - uv[0]);
            let det = d1.perp_dot(d2);
            ((e1 * d2.y - e2 * d1.y) * det.signum())
                .try_normalize()
                .unwrap_or(x)
        };
        let colors = p.colors.as_ref().map_or([Vec4::ONE; 3], |c| {
            [0, 1, 2].map(|i| Vec4::from(c[vertex(i)]))
        });
        let tangents = p.tangents.as_ref().map(|tan| {
            [0, 1, 2].map(|i| {
                let t = Vec4::from(tan[vertex(i)]);
                (self.model3 * t.truncate()).extend(t.w)
            })
        });
        Facet {
            triangle,
            rotation,
            uvs,
            uv_footprint,
            face_tangent,
            colors,
            tangents,
            two_sided,
        }
    }

    /// A part of this primitive with `samples`.
    fn part(&self, samples: Range<usize>) -> Part {
        Part {
            node: self.node,
            primitive: self.primitive,
            material: self.p.material.clone(),
            model: self.model,
            tint: self.tint,
            opacity: self.opacity,
            samples,
        }
    }
}

impl Facet {
    /// The sample at barycentric weights `w`.
    fn sample(&self, w: [f32; 3]) -> Sample {
        let mix3 = |q: [Vec3; 3]| q[0] * w[0] + q[1] * w[1] + q[2] * w[2];
        let mix2 = |q: [Vec2; 3]| q[0] * w[0] + q[1] * w[1] + q[2] * w[2];
        let mix4 = |q: [Vec4; 3]| q[0] * w[0] + q[1] * w[1] + q[2] * w[2];
        let normal = mix3(self.triangle.normals)
            .try_normalize()
            .unwrap_or(self.triangle.z);
        let tangent = match self.tangents {
            Some(tan) => {
                let t = mix4(tan);
                let sign = if t.w < 0.0 { -1.0 } else { 1.0 };
                t.truncate().normalize_or(self.face_tangent).extend(sign)
            }
            None => self.face_tangent.extend(1.0),
        };
        Sample {
            position: self.triangle.at(w),
            rotation: self.rotation,
            normal,
            tangent,
            uv: self.uvs.map(mix2),
            uv_footprint: self.uv_footprint,
            color: mix4(self.colors),
            two_sided: self.two_sided,
        }
    }
}

/// A sample on a small plane, before [`eliminate`] decides whether it stays.
/// Only what that needs, and where to find the rest.
struct Candidate {
    position: Vec3,
    /// The disc's normal times 127, for telling the sides of a wall apart.
    normal: [i8; 3],
    /// Index into the sources, and of the triangle in its primitive.
    source: u32,
    triangle: u32,
    /// Barycentric weights of the triangle's first two corners.
    weight: [f32; 2],
}

/// Places splats `spacing` apart on the visible meshes of `scene`, which a
/// layer shows with transform `model`.
pub fn place(scene: &MeshScene, model: Mat4, spacing: f32) -> Placement {
    let mut placement = Placement {
        spacing,
        ..Default::default()
    };
    if !spacing.is_finite() || spacing <= 0.0 {
        return placement;
    }
    let sources: Vec<Source> = visible_primitives(scene, model).map(Source::new).collect();
    let two_sided = sides::two_sided(&sources);

    // The area of each plane, to tell which ones are large enough for
    // their lattice: sorted by key, so a binary search finds a plane.
    let mut planes: Vec<(u64, f64)> = Vec::new();
    for s in &sources {
        for t in s.triangles() {
            if let Some(tri) = s.triangle(t) {
                let key = plane_key(plane_axes(tri.face).0, tri.corners[0], spacing);
                planes.push((key, tri.area()));
            }
        }
    }
    planes.sort_unstable_by_key(|p| p.0);
    // `dedup_by` hands the closure the later element first.
    planes.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            kept.1 += later.1;
        }
        same
    });
    let cell = (spacing * spacing) as f64;
    let small_area: f64 = planes
        .iter()
        .filter(|p| p.1 < LATTICE_AREA * cell)
        .map(|p| p.1)
        .sum();
    let wanted = small_area / cell;
    let oversample = OVERSAMPLE.min(MAX_CANDIDATES / wanted.max(1.0));
    let eliminating = oversample >= MIN_OVERSAMPLE;
    let fine = spacing / oversample.sqrt() as f32;
    let on_lattice = |tri: &Triangle| {
        let key = plane_key(plane_axes(tri.face).0, tri.corners[0], spacing);
        !eliminating
            || planes
                .binary_search_by_key(&key, |p| p.0)
                .is_ok_and(|k| planes[k].1 >= LATTICE_AREA * cell)
    };

    let mut candidates = Vec::new();
    for (k, s) in sources.iter().enumerate() {
        let start = placement.samples.len();
        for (i, t) in s.triangles().iter().enumerate() {
            let Some(tri) = s.triangle(t) else {
                continue;
            };
            if on_lattice(&tri) {
                let facet = s.facet(tri, t, spacing, two_sided[k][i]);
                facet
                    .triangle
                    .lattice_points(spacing, |w| placement.samples.push(facet.sample(w)));
            } else {
                let normal = (tri.z * 127.0)
                    .round()
                    .as_ivec3()
                    .to_array()
                    .map(|c| c as i8);
                tri.lattice_points(fine, |w| {
                    candidates.push(Candidate {
                        position: tri.at(w),
                        normal,
                        source: k as u32,
                        triangle: i as u32,
                        weight: [w[0], w[1]],
                    })
                });
            }
        }
        if placement.samples.len() > start {
            placement.parts.push(s.part(start..placement.samples.len()));
        }
    }

    // The samples kept on small planes, as more parts of their primitives.
    let kept = eliminate::eliminate(&candidates, spacing, wanted.round() as usize);
    for run in
        kept.chunk_by(|&a, &b| candidates[a as usize].source == candidates[b as usize].source)
    {
        let source = candidates[run[0] as usize].source as usize;
        let s = &sources[source];
        let start = placement.samples.len();
        let mut facet: Option<(u32, Facet)> = None;
        for &c in run {
            let c = &candidates[c as usize];
            // Samples of one triangle are next to each other.
            if facet.as_ref().is_none_or(|f| f.0 != c.triangle) {
                let t = &s.triangles()[c.triangle as usize];
                let tri = s.triangle(t).expect("it has samples, so it has an area");
                let sides = two_sided[source][c.triangle as usize];
                facet = Some((c.triangle, s.facet(tri, t, spacing, sides)));
            }
            let [w0, w1] = c.weight;
            let f = &facet.as_ref().expect("set above").1;
            placement.samples.push(f.sample([w0, w1, 1.0 - w0 - w1]));
        }
        placement.parts.push(s.part(start..placement.samples.len()));
    }
    placement
}

/// SH coefficients per color channel in a bake (degree 3).
pub const SH_COEFFICIENTS: usize = 16;

/// Floats per sample in a bake's result: [`SH_COEFFICIENTS`] RGB triples
/// (coefficient-major, coefficient 0 = DC), then an opacity factor (0..1).
pub const BAKED_FLOATS: usize = SH_COEFFICIENTS * 3 + 1;

/// Turns `placement` and its baked colors (`BAKED_FLOATS` per sample) into
/// splats with degree-3 SH. Samples whose opacity comes out below 1/255
/// (alpha-masked cutouts) are left out.
pub fn to_cloud(placement: &Placement, baked: &[f32], style: &SplatStyle) -> SplatCloud {
    assert_eq!(baked.len(), placement.samples.len() * BAKED_FLOATS);
    let rest = (SH_COEFFICIENTS - 1) * 3;
    let mut cloud = SplatCloud::with_capacity(placement.samples.len(), rest);
    let sigma = placement.spacing * style.size;
    let thin = (sigma * style.thickness).max(1e-7);
    let scales = [sigma.ln(), sigma.ln(), thin.ln()];
    for (s, b) in placement
        .samples
        .iter()
        .zip(baked.as_chunks::<BAKED_FLOATS>().0)
    {
        let opacity = style.opacity * b[BAKED_FLOATS - 1];
        if opacity.is_nan() || opacity < 1.0 / 255.0 {
            continue;
        }
        cloud.positions.push(s.position.into());
        cloud.scales.push(scales);
        let q = s.rotation.normalize();
        cloud.rotations.push([q.w, q.x, q.y, q.z]);
        cloud.opacities.push(logit(opacity));
        cloud.sh_dc.push([b[0], b[1], b[2]]);
        // PLY order: channel-major.
        for c in 0..3 {
            cloud
                .sh_rest
                .extend((1..SH_COEFFICIENTS).map(|k| b[3 * k + c]));
        }
    }
    cloud
}

#[cfg(test)]
mod tests;
