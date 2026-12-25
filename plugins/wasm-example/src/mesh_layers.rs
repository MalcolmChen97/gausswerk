//! Layers of meshes: a pyramid built a piece at a time and added where the
//! camera looks (Add Pyramid), and the active layer's parts measured by
//! reading its meshes, to hide the small ones (Hide Small Parts) or move all
//! of them apart, in a job that asks for the meshes (Spread Parts).

use gausswerk_plugin::app_control::focus;
use gausswerk_plugin::editing::{
    NewLayer, add_mesh_layer, open_step, set_layer_node_transform, set_layer_node_visible,
};
use gausswerk_plugin::glam::{Mat4, Quat, Vec3};
use gausswerk_plugin::host::SettingValue;
use gausswerk_plugin::mesh_io::{
    AlphaMode, Material, MeshBuilder, MeshScene, Node, TextureRef, Vertices,
};
use gausswerk_plugin::names::{layer_setting, material_texture};
use gausswerk_plugin::prelude::*;

use crate::chunks;

/// A part under this much of its layer's size is small.
const SMALL: f32 = 0.05;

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

/// A box around points.
#[derive(Clone, Copy)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    const EMPTY: Self = Self {
        min: Vec3::INFINITY,
        max: Vec3::NEG_INFINITY,
    };

    fn with(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    fn size(&self) -> f32 {
        (self.max - self.min).length()
    }

    fn center(&self) -> Vec3 {
        self.min.midpoint(self.max)
    }
}

/// A node that shows a mesh, and the box around it in the layer's space.
struct Part {
    node: usize,
    bounds: Bounds,
}

/// The active layer's number and its scene.
pub(crate) fn active_meshes(doc: &Document) -> Result<(u32, MeshScene), String> {
    let layer = doc.active_layer();
    let scene = doc.layer(layer).and_then(|l| l.meshes());
    Ok((
        layer,
        scene.ok_or("the active layer has no meshes to read")?,
    ))
}

/// Node `node`'s transform relative to the layer.
fn placed(world: &[f32], node: usize) -> Mat4 {
    Mat4::from_cols_slice(&world[node * 16..][..16])
}

/// The parts of `scene` that are shown.
fn shown_parts(scene: &MeshScene, nodes: &[Node]) -> Vec<Part> {
    let world = scene.world_transforms();
    let meshes = scene.meshes();
    // A hidden node hides those under it, which come after it.
    let mut shown = scene.visible();
    for (i, node) in nodes.iter().enumerate() {
        shown[i] &= node.parent.is_none_or(|parent| shown[parent as usize]);
    }
    let bounds = |node: usize, mesh: u32| {
        let model = placed(&world, node);
        let mut bounds = Bounds::EMPTY;
        for (p, info) in (0..).zip(&meshes[mesh as usize].primitives) {
            for (start, count) in chunks(info.vertex_count) {
                let vertices = scene.vertices(mesh, p, start, count);
                for &corner in vertices.positions.as_chunks::<3>().0 {
                    let at = model.transform_point3(corner.into());
                    bounds = bounds.with(Bounds { min: at, max: at });
                }
            }
        }
        bounds
    };
    let parts = nodes.iter().enumerate().filter(|&(i, _)| shown[i]);
    parts
        .filter_map(|(node, n)| {
            let bounds = bounds(node, n.mesh?);
            Some(Part { node, bounds })
        })
        .collect()
}

/// The box around `parts`.
fn around(parts: &[Part]) -> Bounds {
    parts
        .iter()
        .fold(Bounds::EMPTY, |all, part| all.with(part.bounds))
}

/// Hides the parts of the active layer that are small next to all of it, as
/// one undo step.
pub(crate) fn hide_small(doc: &Document) -> Result<(), String> {
    let (layer, scene) = active_meshes(doc)?;
    let nodes = scene.nodes();
    let parts = shown_parts(&scene, &nodes);
    let small = around(&parts).size() * SMALL;
    // Not one with others under it, which would be hidden with it.
    let holds_others = |node: usize| nodes.iter().any(|n| n.parent == Some(node as u32));
    let step = open_step("Hide Small Parts")?;
    let mut hidden = 0;
    for part in &parts {
        if part.bounds.size() < small && !holds_others(part.node) {
            set_layer_node_visible(layer, part.node as u32, false, "Hide Part")?;
            hidden += 1;
        }
    }
    drop(step);
    app_control::status(&format!("{hidden} small parts hidden"))
}

/// Moves the active layer's parts away from its center, each by half its
/// distance. Run as a job, which has to ask for the meshes.
pub(crate) fn spread(doc: &Document) -> Result<(), String> {
    let (layer, scene) = active_meshes(doc)?;
    let nodes = scene.nodes();
    let parts = shown_parts(&scene, &nodes);
    let center = around(&parts).center();
    let world = scene.world_transforms();
    // Those under a part move with it.
    let mut carried = vec![false; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        carried[i] = node.parent.is_some_and(|parent| {
            let parent = parent as usize;
            carried[parent] || nodes[parent].mesh.is_some()
        });
    }
    let mut moved = 0;
    for part in parts.iter().filter(|part| !carried[part.node]) {
        let by = Mat4::from_translation((part.bounds.center() - center) * 0.5);
        let parent = nodes[part.node]
            .parent
            .map_or(Mat4::IDENTITY, |parent| placed(&world, parent as usize));
        let local = parent.inverse() * by * placed(&world, part.node);
        let node = part.node as u32;
        set_layer_node_transform(layer, node, &local.to_cols_array(), "Move Part")?;
        moved += 1;
    }
    app_control::status(&format!("{moved} parts moved"))
}

/// For the host's tests: adds a layer of a triangle per material of the
/// active layer, each as it is, then one per material changed in all it can be.
pub(crate) fn copy_materials(doc: &Document) -> Result<(), String> {
    let (_, scene) = active_meshes(doc)?;
    let copy = MeshBuilder::new();
    // In the scene's order, so the materials' numbers name the same ones.
    for texture in (0..scene.texture_count()).filter_map(|t| scene.texture(t)) {
        copy.add_texture(&texture)?;
    }
    let mesh = copy.add_mesh("Materials")?;
    let add = |material: &Material| {
        let part = copy.add_primitive(mesh, Some(copy.add_material(material)?))?;
        let vertices = Vertices {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            ..Vertices::default()
        };
        copy.add_vertices(mesh, part, &vertices)?;
        copy.add_triangles(mesh, part, &[0, 1, 2])
    };
    let materials = scene.materials();
    for material in &materials {
        add(material)?;
    }
    for material in &materials {
        change_material(material)?;
        add(material)?;
    }
    add_mesh_layer(&NewLayer::new("Materials"), copy, false, "Copy Materials")
}

/// Turns everything about `m` into something else, and has what its color's
/// texture was glow instead.
fn change_material(m: &Material) -> Result<(), String> {
    m.set_name(&format!("{} changed", m.name()));
    let (r, g, b, a) = m.base_color();
    m.set_base_color((b, g, r, a / 2.0))?;
    m.set_metallic(1.0 - m.metallic())?;
    m.set_roughness(1.0 - m.roughness())?;
    m.set_normal_scale(m.normal_scale() * 2.0)?;
    m.set_occlusion_strength(m.occlusion_strength() / 2.0)?;
    let (r, g, b) = m.emissive();
    m.set_emissive((r + 1.0, g + 2.0, b + 3.0))?;
    m.set_alpha_mode(match m.alpha_mode() {
        AlphaMode::Opaque => AlphaMode::Mask(0.25),
        AlphaMode::Mask(_) => AlphaMode::Blend,
        AlphaMode::Blend => AlphaMode::Opaque,
    })?;
    m.set_double_sided(!m.double_sided());
    m.set_unlit(!m.unlit());
    let Some(used) = m.texture(material_texture::BASE_COLOR) else {
        return Ok(());
    };
    m.clear_texture(material_texture::BASE_COLOR)?;
    let (u, v) = (used.wrap_u(), used.wrap_v());
    let changed = TextureRef::new(0);
    changed.set_texture(used.texture());
    changed.set_uv_set(1 - used.uv_set())?;
    changed.set_wrap(v, u);
    changed.set_nearest(!used.nearest());
    let transform: Vec<f32> = used.transform().iter().map(|v| v * 2.0).collect();
    changed.set_transform(&transform)?;
    m.set_texture(material_texture::EMISSIVE, &changed)
}

/// Asks for layers and nodes that can't be: their errors are the status.
pub(crate) fn bad_layers(doc: &Document) -> Result<(), String> {
    let layer = NewLayer::new("Bad");
    let mut errors = vec![
        add_mesh_layer(&layer, MeshBuilder::new(), false, "Empty"),
        MeshBuilder::new().leave_out("its textures"),
        layer.set_transform((0.0, 0.0, 0.0), (1.0, 0.0, 0.0, 0.0), (1.0, 0.0, 1.0)),
        set_layer_node_visible(doc.active_layer(), 99, false, "Hide"),
    ];
    layer.set_setting(
        layer_setting::LIGHTING_CAPTURED_LIGHT,
        &SettingValue::Number(2.0),
    )?;
    errors.push(add_mesh_layer(&layer, pyramid()?, false, "Captured"));
    let said: Vec<String> = errors.into_iter().filter_map(Result::err).collect();
    app_control::status(&said.join("; "))
}
