//! The faces' tests: the helpers more than one area uses, and a module per area.

use super::*;
use crate::mesh::{Material, MeshNode};
use crate::{AddLayer, DepthLimit, History, Layer, LayerContent, SelectionMode, SelectionShape};
use glam::camera::rh::{proj, view};
use glam::{Vec2, Vec3};

mod flags;
mod geometry;
mod strokes;

/// A `n` × `n` grid of quads (2 triangles each) on the plane z = `z`,
/// spanning -1..1 in x and y, facing +z.
pub(super) fn grid(n: usize, z: f32) -> Primitive {
    let mut positions = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let s = |k: usize| k as f32 / n as f32 * 2.0 - 1.0;
            positions.push([s(i), s(j), z]);
        }
    }
    let mut indices = Vec::new();
    let at = |i: usize, j: usize| (j * (n + 1) + i) as u32;
    for j in 0..n {
        for i in 0..n {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            indices.extend([a, b, c, a, c, d]);
        }
    }
    Primitive::new(positions, None, indices, Arc::new(Material::default()))
}

/// A mesh layer with a node per primitive.
pub(super) fn doc(primitives: Vec<Primitive>) -> Document {
    let mut scene = MeshScene::default();
    for (i, p) in primitives.into_iter().enumerate() {
        let mut node = MeshNode::new(format!("node {i}"), None, Mat4::IDENTITY);
        node.mesh = Some(Arc::new(Mesh::new("mesh", vec![p])));
        scene.nodes.push(node);
    }
    Document::with_layer(Layer::mesh("mesh", scene))
}

/// Looking down -z from z = 5 at a 100 × 100 pixel viewport.
fn camera() -> (Mat4, Mat4, [f32; 2]) {
    let view = view::look_at_mat4(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
    let proj = proj::directx::perspective(0.6, 1.0, 0.1, 100.0);
    (view, proj, [100.0, 100.0])
}

fn stroke(doc: &Document) -> FaceStroke {
    let (view, proj, size) = camera();
    FaceStroke::new(doc, view, proj, size, false)
}

fn count(hits: &FaceHits) -> usize {
    hits.values()
        .flatten()
        .map(|w| w.count_ones() as usize)
        .sum()
}

fn run(history: &mut History, doc: &mut Document, command: Option<impl Command + 'static>) {
    history.execute(doc, Box::new(command.expect("something changes")));
}

/// Runs the command `build` makes of the document.
pub(super) fn apply<C: Command + 'static>(
    history: &mut History,
    doc: &mut Document,
    build: impl FnOnce(&Document) -> Option<C>,
) {
    let command = build(doc);
    run(history, doc, command);
}
