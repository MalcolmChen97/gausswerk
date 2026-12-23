//! Layers of meshes: a pyramid built a piece at a time and added where the
//! camera looks (Add Pyramid).

use gausswerk_plugin::app_control::focus;
use gausswerk_plugin::editing::{NewLayer, add_mesh_layer};
use gausswerk_plugin::glam::{Quat, Vec3};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::mesh_io::{MeshBuilder, Vertices};
use gausswerk_plugin::names::layer_setting;
use gausswerk_plugin::prelude::*;

/// Adds a pyramid of a tenth of the view's size at the point the camera
/// looks at, standing on the scene's up, as a new layer whose faces are
/// selected.
pub(crate) fn add_pyramid(doc: &Document) -> Result<(), String> {
    let focus = focus().ok_or("no camera")?;
    let layer = NewLayer::new("Pyramid");
    let upright = Quat::from_rotation_arc(Vec3::Y, doc.up().into());
    let size = focus.distance() * 0.1;
    layer.set_transform(
        focus.target(),
        (upright.w, upright.x, upright.y, upright.z),
        (size, size, size),
    )?;
    // In its own colors, whatever light the scene's splats were taken in.
    layer.set_setting(layer_setting::LIGHTING_RELIT, &SettingValue::Flag(false))?;
    add_mesh_layer(&layer, pyramid()?, true, "Add Pyramid")
}

/// A pyramid 1 high on a square base, from yellow at the top to blue.
fn pyramid() -> Result<MeshBuilder, String> {
    let scene = MeshBuilder::new();
    let mesh = scene.add_mesh("Pyramid")?;
    // Without a material it's white, times the vertices' colors.
    let part = scene.add_primitive(mesh, None)?;
    let top = [0.0, 1.0, 0.0];
    let base = [
        [-0.5, 0.0, 0.5],
        [0.5, 0.0, 0.5],
        [0.5, 0.0, -0.5],
        [-0.5, 0.0, -0.5],
    ];
    let mut triangles = vec![[base[0], base[2], base[1]], [base[0], base[3], base[2]]];
    triangles.extend((0..4).map(|k| [base[k], base[(k + 1) % 4], top]));
    // Each triangle has corners of its own, so its edges are sharp: the
    // normals left out are worked out from the faces around a corner.
    let corners = triangles.as_flattened();
    let colors = corners.iter().map(|p| match p[1] > 0.0 {
        true => [1.0, 0.8, 0.1, 1.0],
        false => [0.1, 0.2, 0.8, 1.0],
    });
    let vertices = Vertices {
        positions: corners.as_flattened().to_vec(),
        normals: Vec::new(),
        uvs: Vec::new(),
        uvs2: Vec::new(),
        colors: colors.flatten().collect(),
    };
    scene.add_vertices(mesh, part, &vertices)?;
    let indices: Vec<u32> = (0..corners.len() as u32).collect();
    scene.add_triangles(mesh, part, &indices)?;
    Ok(scene)
}

/// Asks for layers that can't be: their errors are the status.
pub(crate) fn bad_layers() -> Result<(), String> {
    let layer = NewLayer::new("Bad");
    let mut errors = vec![
        add_mesh_layer(&layer, MeshBuilder::new(), false, "Empty"),
        MeshBuilder::new().leave_out("its textures"),
        layer.set_transform((0.0, 0.0, 0.0), (1.0, 0.0, 0.0, 0.0), (1.0, 0.0, 1.0)),
    ];
    layer.set_setting(
        layer_setting::LIGHTING_CAPTURED_LIGHT,
        &SettingValue::Number(2.0),
    )?;
    errors.push(add_mesh_layer(&layer, pyramid()?, false, "Captured"));
    let said: Vec<String> = errors.into_iter().filter_map(Result::err).collect();
    app_control::status(&said.join("; "))
}
