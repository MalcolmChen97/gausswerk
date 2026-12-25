//! Making the primitive: where it goes, what it's made of, and the layer.

use gausswerk_plugin::app_control;
use gausswerk_plugin::editing::{NewLayer, add_layer, add_mesh_layer, open_step};
use gausswerk_plugin::glam::{Quat, Vec3};
use gausswerk_plugin::host::SelectionSample;
use gausswerk_plugin::maths::primitive::{ColorSource, Shape, SplatStyle, Surfel, colors};
use gausswerk_plugin::maths::{even_bounds, format_count, median, srgb_to_linear};
use gausswerk_plugin::mesh_io::{Material, MeshBuilder, Vertices};
use gausswerk_plugin::prelude::*;
use gausswerk_plugin::selecting::{select, select_faces};
use gausswerk_plugin::splat_io::{CloudBuilder, Splats};
use gausswerk_plugin::types::FaceSet;

use crate::settings::{ColorMode, MAX_SPLATS, Output, Settings, has_selection};

/// How many points of the selection (splats, points on faces) to sample
/// for colors and sizes.
const SAMPLE: u32 = 4096;

/// How many splats are handed to the app at a time.
const CHUNK: usize = 1 << 16;

/// Adds the primitive as a new layer, as one undo step.
pub fn create(p: &mut Settings, doc: &Document) -> Result<(), String> {
    let at_selection = p.at_selection && has_selection();
    let sample = (at_selection || p.color_mode != ColorMode::Solid)
        .then(|| doc.sample_selection(SAMPLE, p.seed))
        .flatten();
    let (center, rotation) = match (&sample, at_selection) {
        (Some(sample), true) => fit(p, sample)?,
        _ => {
            let focus = app_control::focus().ok_or("no camera")?;
            let upright = Quat::from_rotation_arc(Vec3::Y, doc.up().into());
            (focus.target().into(), upright)
        }
    };

    let name = p.kind.label();
    let label = format!("Create {name}");
    let step = open_step(&label)?;
    // Deselect, so transform tools act on the new layer as a whole.
    select(&SplatSet::All, SelectionMode::Subtract, &label)?;
    select_faces(&FaceSet::All, SelectionMode::Subtract, &label)?;
    // The shape's own axes become the layer's, so moving the layer (with
    // nothing selected) and Local orientation follow the primitive.
    let layer = NewLayer::new(name);
    let turned = (rotation.w, rotation.x, rotation.y, rotation.z);
    layer.set_transform(center.into(), turned, (1.0, 1.0, 1.0))?;
    let made = match p.output {
        Output::Splats => {
            let (cloud, n) = splats(p, sample.as_ref())?;
            add_layer(&layer, cloud, false, &label)?;
            format!("{} splats", format_count(n))
        }
        Output::Mesh => {
            let (mesh, n) = mesh(p, sample.as_ref())?;
            add_mesh_layer(&layer, mesh, false, &label)?;
            format!("{} triangles", format_count(n))
        }
    };
    drop(step);
    app_control::status(&format!("{name}: {made}"))
}

/// Fits `p` to the selection, as far as its settings say to: where the shape
/// goes, centered in the selection and in its axes (Y is the normal of a
/// flat patch).
fn fit(p: &mut Settings, sample: &SelectionSample) -> Result<(Vec3, Quat), String> {
    let target = app_control::target().ok_or("nothing selected")?;
    let (w, x, y, z) = target.local_axes();
    let rotation = Quat::from_xyzw(x, y, z, w);
    let positions = points(&sample.positions());
    let (min, max) = even_bounds(&positions, rotation);
    if p.fit_size {
        p.fit(max - min);
    }
    if p.match_spacing && p.output == Output::Splats {
        p.spacing = sample.splat_size() / p.style.size.max(0.1);
    }
    let mut local = (min + max) * 0.5;
    // A plane or disc goes where most of the surface is, not midway between
    // floaters above and below it.
    if p.kind.is_flat() {
        let inverse = rotation.inverse();
        let mut heights: Vec<f32> = positions.iter().map(|&p| (inverse * p).y).collect();
        local.y = median(&mut heights).unwrap_or(local.y);
    }
    Ok((rotation * local, rotation))
}

/// Flat splats over the shape, and how many.
fn splats(
    p: &mut Settings,
    sample: Option<&SelectionSample>,
) -> Result<(CloudBuilder, usize), String> {
    let shape = p.shape();
    // Too fine a spacing for the size (say, fitted to a huge selection of
    // tiny splats): coarsen it rather than make millions of splats.
    let min_spacing = (shape.area() / MAX_SPLATS as f32).sqrt();
    p.spacing = p.spacing.max(min_spacing);

    let source = match (p.color_mode, sample) {
        (ColorMode::Average, Some(s)) => ColorSource::Solid(s.mean_color().into()),
        (ColorMode::Texture, Some(s)) => ColorSource::Palette(points(&s.colors())),
        _ => ColorSource::Solid(p.solid),
    };
    let surfels = shape.surfels(p.spacing, p.jitter, p.seed);
    let colors = colors(&source, surfels.len(), p.variation, p.seed);
    p.seed = p.seed.wrapping_add(1);
    let cloud = CloudBuilder::new();
    for (surfels, colors) in surfels.chunks(CHUNK).zip(colors.chunks(CHUNK)) {
        cloud.add(&stored(surfels, colors, &p.style))?;
    }
    Ok((cloud, surfels.len()))
}

/// `surfels` as splats in the lists the app takes, the `i`th colored
/// `colors[i]`.
fn stored(surfels: &[Surfel], colors: &[Vec3], style: &SplatStyle) -> Splats {
    let n = surfels.len();
    let mut out = Splats {
        positions: Vec::with_capacity(3 * n),
        scales: Vec::with_capacity(3 * n),
        rotations: Vec::with_capacity(4 * n),
        opacities: Vec::with_capacity(n),
        colors: Vec::with_capacity(3 * n),
        ..Splats::default()
    };
    for (surfel, &color) in surfels.iter().zip(colors) {
        let splat = surfel.splat(color, style);
        out.positions.extend(splat.position);
        out.scales.extend(splat.scale);
        out.rotations.extend(splat.rotation);
        out.opacities.push(splat.opacity);
        out.colors.extend(splat.sh_dc);
    }
    out
}

/// The shape as triangles in one plain material, and how many.
fn mesh(p: &Settings, sample: Option<&SelectionSample>) -> Result<(MeshBuilder, usize), String> {
    let name = p.kind.label();
    let shape: Shape = p.shape();
    let color = match (p.color_mode, sample) {
        (ColorMode::Solid, _) | (_, None) => p.solid,
        (_, Some(sample)) => sample.mean_color().into(),
    };
    let [r, g, b] = color.to_array().map(srgb_to_linear);
    let scene = MeshBuilder::new();
    let material = Material::new(name);
    material.set_base_color((r, g, b, 1.0))?;
    material.set_roughness(0.8)?;
    material.set_double_sided(p.kind.is_flat());
    let material = scene.add_material(&material)?;
    let mesh = scene.add_mesh(name)?;
    let part = scene.add_primitive(mesh, Some(material))?;
    let triangles = shape.triangles(p.detail);
    let vertices = Vertices {
        positions: triangles.positions.into_flattened(),
        normals: triangles.normals.into_flattened(),
        uvs: triangles.uvs.into_flattened(),
        ..Vertices::default()
    };
    scene.add_vertices(mesh, part, &vertices)?;
    scene.add_triangles(mesh, part, &triangles.indices)?;
    Ok((scene, triangles.indices.len() / 3))
}

/// A flat list of x, y, z (or r, g, b) as vectors.
fn points(list: &[f32]) -> Vec<Vec3> {
    list.as_chunks()
        .0
        .iter()
        .copied()
        .map(Vec3::from_array)
        .collect()
}
