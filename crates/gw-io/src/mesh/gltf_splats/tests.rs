use glam::{Mat4, Vec3};

use crate::IoError;
use crate::mesh::gltf::{read_gltf, read_gltf_file};
use crate::mesh::no_files;

/// An accessor's data: its JSON (`componentType`, `type` and the
/// like, without `bufferView` or `count`) and bytes, `stride`
/// apart if given.
struct Data {
    json: String,
    bytes: Vec<u8>,
    stride: Option<usize>,
}

fn floats(ty: &str, values: &[f32]) -> Data {
    Data {
        json: format!(r#""componentType": 5126, "type": "{ty}""#),
        bytes: values.iter().flat_map(|v| v.to_le_bytes()).collect(),
        stride: None,
    }
}

/// A GLB with `count` splats in mesh 0 (attributes by name, a splat
/// primitive of `extension`'s JSON), more meshes from `meshes` (JSON,
/// each starting with a comma) using accessors after the splats', and
/// `nodes` (JSON) using them.
fn glb(count: usize, attributes: Vec<(String, Data)>, extension: &str, nodes: &str) -> Vec<u8> {
    glb_with(count, attributes, extension, nodes, "", Vec::new())
}

fn glb_with(
    count: usize,
    attributes: Vec<(String, Data)>,
    extension: &str,
    nodes: &str,
    meshes: &str,
    more: Vec<(Data, usize)>,
) -> Vec<u8> {
    let mut bin = Vec::new();
    let (mut views, mut accessors, mut names) = (Vec::new(), Vec::new(), Vec::new());
    let mut add = |data: &Data, count: usize, extra: &str| {
        let stride = data
            .stride
            .map_or(String::new(), |s| format!(r#", "byteStride": {s}"#));
        views.push(format!(
            r#"{{"buffer": 0, "byteOffset": {}, "byteLength": {}{stride}}}"#,
            bin.len(),
            data.bytes.len()
        ));
        bin.extend(&data.bytes);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let view = views.len() - 1;
        accessors.push(format!(
            r#"{{"bufferView": {view}, "count": {count}, {}{extra}}}"#,
            data.json
        ));
        accessors.len() - 1
    };
    for (name, data) in &attributes {
        let bounds = if name == "POSITION" {
            r#", "min": [-100, -100, -100], "max": [100, 100, 100]"#
        } else {
            ""
        };
        let index = add(data, count, bounds);
        names.push(format!(r#""{name}": {index}"#));
    }
    for (data, count) in &more {
        add(data, *count, "");
    }
    let json = format!(
        r#"{{
            "asset": {{"version": "2.0"}},
            "extensionsUsed": ["KHR_gaussian_splatting"],
            "scene": 0,
            "scenes": [{{"nodes": [0]}}],
            "nodes": {nodes},
            "meshes": [{{"name": "splat mesh", "primitives": [{{"attributes": {{{}}}, "mode": 0,
                "extensions": {{"KHR_gaussian_splatting": {extension}}}}}]}}{meshes}],
            "accessors": [{}],
            "bufferViews": [{}],
            "buffers": [{{"byteLength": {}}}]
        }}"#,
        names.join(", "),
        accessors.join(", "),
        views.join(", "),
        bin.len()
    );
    let mut json = json.into_bytes();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut glb = Vec::new();
    glb.extend(b"glTF");
    glb.extend(2u32.to_le_bytes());
    glb.extend((total as u32).to_le_bytes());
    glb.extend((json.len() as u32).to_le_bytes());
    glb.extend(b"JSON");
    glb.extend(&json);
    glb.extend((bin.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(&bin);
    glb
}

const ELLIPSE: &str = r#"{"kernel": "ellipse", "colorSpace": "srgb_rec709_display"}"#;

/// Two splats with SH degree 1, every attribute a float.
fn two_splats() -> Vec<(String, Data)> {
    let k = |name: &str| format!("KHR_gaussian_splatting:{name}");
    vec![
        (
            "POSITION".into(),
            floats("VEC3", &[1.0, 2.0, 3.0, -1.0, 0.0, 0.5]),
        ),
        // x, y, z, w: a quarter turn about Z, and none (unnormalized).
        (
            k("ROTATION"),
            floats(
                "VEC4",
                &[0.0, 0.0, 0.5f32.sqrt(), 0.5f32.sqrt(), 0.0, 0.0, 0.0, 2.0],
            ),
        ),
        (k("SCALE"), floats("VEC3", &[1.0, 0.5, 2.0, 0.1, 0.1, 0.1])),
        (k("OPACITY"), floats("SCALAR", &[0.5, 1.0])),
        (
            k("SH_DEGREE_0_COEF_0"),
            floats("VEC3", &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]),
        ),
        // Coefficient c of splat i, channel ch: i + c / 10 + ch / 100.
        (
            k("SH_DEGREE_1_COEF_0"),
            floats("VEC3", &[0.0, 0.01, 0.02, 1.0, 1.01, 1.02]),
        ),
        (
            k("SH_DEGREE_1_COEF_1"),
            floats("VEC3", &[0.1, 0.11, 0.12, 1.1, 1.11, 1.12]),
        ),
        (
            k("SH_DEGREE_1_COEF_2"),
            floats("VEC3", &[0.2, 0.21, 0.22, 1.2, 1.21, 1.22]),
        ),
    ]
}

/// A cloud of `n` splats with `rest` SH floats each, every value
/// different.
fn varied(n: usize, rest: usize) -> gw_core::SplatCloud {
    let mut cloud = gw_core::SplatCloud::with_capacity(n, rest);
    for i in 0..n {
        let f = i as f32;
        cloud.positions.push([f, -f * 0.5, 2.0]);
        cloud.scales.push([-1.0 - f * 0.1, -2.0, -0.5]);
        let q = glam::Quat::from_rotation_y(f * 0.3) * glam::Quat::from_rotation_x(0.2);
        cloud.rotations.push([q.w, q.x, q.y, q.z]);
        cloud.opacities.push(f - 1.0);
        cloud.sh_dc.push([0.1 * f, -0.2, 0.3]);
        cloud
            .sh_rest
            .extend((0..rest).map(|k| (k as f32 - f) * 0.01));
    }
    cloud
}

#[test]
fn written_splats_read_back_for_every_sh_degree() {
    for rest in [0, 9, 24, 45] {
        let cloud = varied(5, rest);
        let mut glb = Vec::new();
        super::write_splats_glb(&cloud, &mut glb).unwrap();
        let file = read_gltf_file(&glb, &no_files).unwrap();
        let back = &file.splats[0].cloud;
        assert_eq!(file.splats[0].transform, Mat4::IDENTITY);
        assert_eq!(back.positions, cloud.positions);
        assert_eq!(back.sh_dc, cloud.sh_dc);
        assert_eq!(back.sh_rest_count(), rest);
        assert_eq!(back.sh_rest, cloud.sh_rest, "SH, {rest} a splat");
        for i in 0..5 {
            for k in 0..3 {
                assert!((back.scales[i][k] - cloud.scales[i][k]).abs() < 1e-5);
            }
            for k in 0..4 {
                assert!((back.rotations[i][k] - cloud.rotations[i][k]).abs() < 1e-6);
            }
            assert!((back.opacities[i] - cloud.opacities[i]).abs() < 1e-4);
        }
    }
}

#[test]
fn a_scene_of_meshes_and_splats_reads_back_as_written() {
    use std::sync::Arc;

    use gw_core::mesh::{Material, Mesh, MeshFile, MeshScene, PlacedSplats, Primitive};

    let corners = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let triangle = Primitive::new(corners, None, vec![0, 1, 2], Arc::new(Material::default()));
    let moved = Mat4::from_scale_rotation_translation(
        Vec3::new(1.0, 2.0, 3.0),
        glam::Quat::from_rotation_y(0.5),
        Vec3::X,
    );
    let placed = |name: &str, transform, cloud| PlacedSplats {
        name: name.into(),
        transform,
        cloud,
    };
    let file = MeshFile {
        scene: MeshScene::single(Mesh::new("tri", vec![triangle])),
        splats: vec![
            placed("statue", moved, varied(5, 9)),
            placed("nothing", Mat4::IDENTITY, varied(0, 0)),
            placed("", Mat4::IDENTITY, varied(3, 0)),
        ],
        ..MeshFile::default()
    };
    let mut glb = Vec::new();
    crate::mesh::write_file_glb(&file, &mut glb).unwrap();
    let back = read_gltf_file(&glb, &no_files).unwrap();

    assert_eq!(back.scene.stats().triangles, 1);
    // The empty cloud is left out.
    assert_eq!(back.splats.len(), 2);
    let statue = &back.splats[0];
    assert_eq!(statue.name, "statue");
    assert!(statue.transform.abs_diff_eq(moved, 1e-6));
    assert_eq!(statue.cloud.positions, file.splats[0].cloud.positions);
    assert_eq!(statue.cloud.sh_rest, file.splats[0].cloud.sh_rest);
    assert_eq!(back.splats[1].name, "");
    assert_eq!(
        back.splats[1].cloud.positions,
        file.splats[2].cloud.positions
    );
}

#[test]
fn the_filter_is_baked_in_and_lost_splats_left_out() {
    let mut cloud = varied(3, 0);
    cloud.filter_3d = Some(vec![0.0, 0.5, 0.0].into());
    cloud.positions[2] = [f32::NAN, 0.0, 0.0];
    let mut glb = Vec::new();
    super::write_splats_glb(&cloud, &mut glb).unwrap();
    let back = &read_gltf_file(&glb, &no_files).unwrap().splats[0].cloud;
    assert_eq!(back.len(), 2);
    assert!(back.filter_3d.is_none());
    let (scale, dim) = gw_core::apply_filter_3d(cloud.scales[1], 0.5);
    assert!((back.scales[1][0] - scale.x.ln()).abs() < 1e-5);
    let alpha = |x: f32| 1.0 / (1.0 + (-x).exp());
    assert!((alpha(back.opacities[1]) - alpha(cloud.opacities[1]) * dim).abs() < 1e-5);

    // No splats: a glTF of nothing.
    let mut empty = Vec::new();
    super::write_splats_glb(&varied(0, 0), &mut empty).unwrap();
    let error = read_gltf_file(&empty, &no_files).unwrap_err();
    assert!(
        error.to_string().contains("no triangle meshes or splats"),
        "{error}"
    );
}

#[test]
fn splats_are_read_as_ply_stores_them_where_their_node_is() {
    let nodes = r#"[{"name": "parent", "translation": [0, 5, 0], "children": [1]},
                        {"name": "porch", "mesh": 0, "scale": [2, 2, 2]}]"#;
    let file = read_gltf_file(&glb(2, two_splats(), ELLIPSE, nodes), &no_files).unwrap();
    assert_eq!(file.scene.stats().meshes, 0);
    let [placed] = &file.splats[..] else {
        panic!("{} splat parts", file.splats.len());
    };
    assert_eq!(placed.name, "porch");
    let expected = Mat4::from_translation(Vec3::Y * 5.0) * Mat4::from_scale(Vec3::splat(2.0));
    assert!(placed.transform.abs_diff_eq(expected, 1e-6));
    let c = &placed.cloud;
    assert_eq!(c.positions, [[1.0, 2.0, 3.0], [-1.0, 0.0, 0.5]]);
    let h = 0.5f32.sqrt();
    let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
    assert!(
        close(c.rotations[0], [h, 0.0, 0.0, h]),
        "{:?}",
        c.rotations[0]
    );
    assert_eq!(c.rotations[1], [1.0, 0.0, 0.0, 0.0]);
    assert_eq!(c.scales[0], [0.0, 0.5f32.ln(), 2.0f32.ln()]);
    assert_eq!(c.opacities[0], 0.0);
    assert!(c.opacities[1] > 13.0 && c.opacities[1].is_finite());
    assert_eq!(c.sh_dc[1], [0.4, 0.5, 0.6]);
    assert_eq!(c.sh_rest_count(), 9);
    // PLY order: the red coefficients, then green, then blue.
    assert_eq!(
        c.sh_rest.row(0),
        [0.0, 0.1, 0.2, 0.01, 0.11, 0.21, 0.02, 0.12, 0.22]
    );
    assert_eq!(c.sh_rest.row(1)[3], 1.01);
    assert!(read_gltf(&glb(2, two_splats(), ELLIPSE, nodes), &no_files).is_err());
}

#[test]
fn quantized_attributes_are_scaled_and_strided() {
    let mut attributes = two_splats();
    attributes.truncate(5);
    // Rotations as snorm16, 4 bytes of padding after each.
    let mut bytes = Vec::new();
    for q in [[0i16, 0, 0, 32767], [0, -32767, 0, 0]] {
        bytes.extend(q.iter().flat_map(|v| v.to_le_bytes()));
        bytes.extend([0; 4]);
    }
    attributes[1].1 = Data {
        json: r#""componentType": 5122, "type": "VEC4", "normalized": true"#.into(),
        bytes,
        stride: Some(12),
    };
    attributes[3].1 = Data {
        json: r#""componentType": 5121, "type": "SCALAR", "normalized": true"#.into(),
        bytes: vec![255, 51],
        stride: None,
    };
    let nodes = r#"[{"mesh": 0}]"#;
    let file = read_gltf_file(&glb(2, attributes, ELLIPSE, nodes), &no_files).unwrap();
    let c = &file.splats[0].cloud;
    assert_eq!(file.splats[0].name, "splat mesh", "named after the mesh");
    assert_eq!(c.rotations, [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0]]);
    let opacity = 1.0 / (1.0 + (-c.opacities[1]).exp());
    assert!((opacity - 0.2).abs() < 1e-6, "{opacity}");
    assert_eq!(c.sh_rest_count(), 0);
}

#[test]
fn meshes_and_splats_come_together_and_shared_splats_twice() {
    let nodes = r#"[{"children": [1, 2, 3]}, {"name": "a", "mesh": 0},
                        {"name": "b", "mesh": 0, "translation": [1, 0, 0]}, {"name": "tri", "mesh": 1}]"#;
    let triangle = r#", {"primitives": [{"attributes": {"POSITION": 8}}]}"#;
    let corners = floats("VEC3", &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let corners = Data {
        json: format!(r#"{}, "min": [0, 0, 0], "max": [1, 1, 0]"#, corners.json),
        ..corners
    };
    let data = glb_with(
        2,
        two_splats(),
        ELLIPSE,
        nodes,
        triangle,
        vec![(corners, 3)],
    );
    let file = read_gltf_file(&data, &no_files).unwrap();
    assert_eq!(file.scene.stats().triangles, 1);
    let names: Vec<&str> = file.splats.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(file.splats[0].cloud, file.splats[1].cloud);
    assert_eq!(file.splats[1].transform.w_axis.x, 1.0);
    // Meshes alone, for what reads only those.
    assert_eq!(read_gltf(&data, &no_files).unwrap().stats().triangles, 1);
}

#[test]
fn incomplete_sh_degrees_are_left_out() {
    let mut attributes = two_splats();
    let coef = floats("VEC3", &[9.0; 6]);
    attributes.push(("KHR_gaussian_splatting:SH_DEGREE_2_COEF_0".into(), coef));
    let file = read_gltf_file(&glb(2, attributes, ELLIPSE, r#"[{"mesh": 0}]"#), &no_files);
    assert_eq!(file.unwrap().splats[0].cloud.sh_rest_count(), 9);
}

#[test]
fn other_kernels_are_left_out_and_bad_splats_refused() {
    let nodes = r#"[{"mesh": 0}]"#;
    let other = r#"{"kernel": "future", "colorSpace": "srgb_rec709_display"}"#;
    let error = read_gltf_file(&glb(2, two_splats(), other, nodes), &no_files).unwrap_err();
    assert!(
        error.to_string().contains("no triangle meshes or splats"),
        "{error}"
    );

    let mut missing = two_splats();
    missing.remove(3);
    let error = read_gltf_file(&glb(2, missing, ELLIPSE, nodes), &no_files).unwrap_err();
    assert!(error.to_string().contains("OPACITY"), "{error}");

    let mut short = two_splats();
    short[2].1.bytes.truncate(12);
    let error = read_gltf_file(&glb(2, short, ELLIPSE, nodes), &no_files).unwrap_err();
    assert!(matches!(error, IoError::Invalid(_)), "{error}");

    let required = glb(2, two_splats(), ELLIPSE, nodes);
    let json = String::from_utf8_lossy(&required).replace(
        r#""extensionsUsed""#,
        r#""extensionsRequired": ["KHR_gaussian_splatting_compression_spz_2"], "extensionsUsed""#,
    );
    // Its JSON alone, read as `.gltf` text: refused for the extension.
    let start = json.find('{').unwrap();
    let end = json.rfind('}').unwrap();
    let error = read_gltf_file(&json.as_bytes()[start..=end], &no_files).unwrap_err();
    assert!(error.to_string().contains("compression_spz_2"), "{error}");
}
