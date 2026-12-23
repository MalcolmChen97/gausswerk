//! Meshes drawn with splats as the viewport draws them: which hides which,
//! see-through and alpha-masked meshes, plugin geometry, depth ranges, face
//! ids, highlights, textures and exposure.

use super::*;

#[test]
fn meshes_hide_the_splats_behind_them() {
    // A red wall over the left half of the view, between the camera and
    // two gray splats: the left one is hidden, the right one isn't.
    let red = Material {
        base_color: [1.0, 0.0, 0.0, 1.0],
        unlit: true,
        ..Default::default()
    };
    let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
    let mut splats = SplatCloud::with_capacity(2, 0);
    for x in [-1.0, 1.0] {
        splats.positions.push([x, 0.0, -10.0]);
        splats.scales.push([-1.5; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(10.0);
        splats.sh_dc.push([0.0; 3]);
    }
    let Some(pixels) = render(&[&wall], Some(&splats), Lighting::default(), 1.0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // x = ±1 at depth 10 lands at 32 ± 1 / (10 tan 0.5) × 32 ≈ 26 / 38.
    let hidden = pixel(&pixels, 26, 32);
    let shown = pixel(&pixels, 38, 32);
    assert!(hidden[0] > 200 && hidden[1] < 40, "{hidden:?}");
    assert!(
        shown[0] > 90 && shown[0].abs_diff(shown[1]) < 8,
        "{shown:?}"
    );
    // The background keeps its solid color where nothing is.
    assert_eq!(pixel(&pixels, 50, 2)[..3], [20, 20, 20]);
}

#[test]
fn see_through_meshes_go_between_the_splats_behind_and_in_front() {
    // Half-transparent red glass over the left half of the view, two
    // gray splats behind it (depth 10) and one in front of it (depth 3).
    let red = Material {
        base_color: [1.0, 0.0, 0.0, 0.5],
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        ..Default::default()
    };
    let glass = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
    let mut splats = SplatCloud::with_capacity(3, 0);
    for p in [[-1.0, 0.0, -10.0], [1.0, 0.0, -10.0], [-0.82, 0.0, -3.0]] {
        splats.positions.push(p);
        splats.scales.push([-1.5; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(10.0);
        splats.sh_dc.push([0.0; 3]);
    }
    let Some(pixels) = render(&[&glass], Some(&splats), Lighting::default(), 1.0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Behind the glass: tinted by it, but still showing.
    let behind = pixel(&pixels, 26, 32);
    assert!(behind[0] > behind[1] + 60 && behind[1] > 25, "{behind:?}");
    // Beside it and in front of it (x = -0.82 at depth 3 lands at 16):
    // untinted.
    for (x, y) in [(38, 32), (16, 32)] {
        let shown = pixel(&pixels, x, y);
        assert!(
            shown[0] > 90 && shown[0].abs_diff(shown[1]) < 8,
            "{x}: {shown:?}"
        );
    }
    // Over the background, the glass blends as before.
    let over = pixel(&pixels, 10, 4);
    assert!(over[0] > 100 && over[1] < 30, "{over:?}");
}

#[test]
fn plugin_geometry_is_hidden_by_meshes_and_hides_splats() {
    use gw_core::scene_geometry::{GeometryDraw, GeometryLine, GeometryMarker, GeometryMesh};
    // The red wall over the left half and the two splats behind it, as
    // above. A green square in front of the right splat, a blue line
    // behind the wall but in front of the square's row, and a
    // see-through white dot in front of the wall.
    let red = Material {
        base_color: [1.0, 0.0, 0.0, 1.0],
        unlit: true,
        ..Default::default()
    };
    let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
    let mut splats = SplatCloud::with_capacity(2, 0);
    for x in [-1.0, 1.0] {
        splats.positions.push([x, 0.0, -10.0]);
        splats.scales.push([-1.5; 3]);
        splats.rotations.push([1.0, 0.0, 0.0, 0.0]);
        splats.opacities.push(10.0);
        splats.sh_dc.push([0.0; 3]);
    }
    let square = GeometryMesh::new(
        vec![
            Vec3::new(0.2, -0.5, 0.0),
            Vec3::new(3.0, -0.5, 0.0),
            Vec3::new(3.0, 0.5, 0.0),
            Vec3::new(0.2, 0.5, 0.0),
        ],
        vec![0, 1, 2, 0, 2, 3],
    );
    let geometry = SceneGeometry {
        // y = -1 at depth 7 lands on row 32 + 1 / (7 tan 0.5) × 32 ≈ 40.
        lines: vec![GeometryLine {
            a: Vec3::new(-20.0, -1.0, -7.0),
            b: Vec3::new(20.0, -1.0, -7.0),
            width_px: 3.0,
            color: [40, 90, 255, 255],
        }],
        // (-1, 1) at depth 4: (17, 17).
        markers: vec![GeometryMarker {
            center: Vec3::new(-1.0, 1.0, -4.0),
            radius_px: 4.0,
            color: [255, 255, 255, 128],
        }],
        meshes: vec![GeometryDraw {
            mesh: square,
            model: Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0)),
            color: [0, 255, 0, 255],
        }],
    };
    let layers = TestLayers {
        geometry,
        ..Default::default()
    };
    let lighting = Lighting::default();
    let Some(pixels) = render_layers(&[&wall], Some(&splats), &layers, lighting, 1.0, 0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let wall = pixel(&pixels, 26, 32);
    assert!(wall[0] > 200 && wall[1] < 40, "{wall:?}");
    // The square hides the right splat, and isn't tone-mapped.
    let square = pixel(&pixels, 38, 32);
    assert!(square[1] > 240 && square[0] < 40, "{square:?}");
    // The wall hides the line; the line shows on the right.
    let hidden = pixel(&pixels, 10, 40);
    assert!(hidden[0] > 200 && hidden[2] < 40, "{hidden:?}");
    let line = pixel(&pixels, 55, 40);
    assert!(line[2] > 200 && line[0] < 100, "{line:?}");
    // Half of the dot's white over the wall.
    let dot = pixel(&pixels, 17, 17);
    assert!(dot[0] > 200 && (100..230).contains(&dot[1]), "{dot:?}");
}

#[test]
fn meshes_outside_a_depth_range_are_grayed() {
    let red = Material {
        base_color: [1.0, 0.0, 0.0, 1.0],
        unlit: true,
        ..Default::default()
    };
    // Left half at depth 3, right half at depth 6.
    let near = quad(-10.0, 0.0, -10.0, 10.0, -3.0, red.clone());
    let far = quad(0.0, 20.0, -20.0, 20.0, -6.0, red);
    let shot = |depth_range| {
        let layers = TestLayers {
            depth_range,
            ..Default::default()
        };
        render_layers(&[&near, &far], None, &layers, Lighting::default(), 1.0, 0)
    };
    let Some(plain) = shot(None) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let red = |p: [u8; 4]| p[0] > 200 && p[1] < 60 && p[2] < 60;
    assert!(red(pixel(&plain, 16, 32)) && red(pixel(&plain, 48, 32)));
    // Range 2–4: the far half warm gray.
    let ranged = shot(Some([2.0, 4.0])).unwrap();
    let (inside, beyond) = (pixel(&ranged, 16, 32), pixel(&ranged, 48, 32));
    assert!(red(inside), "in range: {inside:?}");
    assert!(
        beyond[1] > 60 && beyond[0] > beyond[2],
        "warm gray: {beyond:?}"
    );
    // Range 5–7: the near half cool gray.
    let ranged = shot(Some([5.0, 7.0])).unwrap();
    let (before, inside) = (pixel(&ranged, 16, 32), pixel(&ranged, 48, 32));
    assert!(red(inside), "in range: {inside:?}");
    assert!(
        before[1] > 60 && before[2] > before[0],
        "cool gray: {before:?}"
    );
}

#[test]
fn masked_meshes_are_cut_where_their_alpha_is_below_the_cutoff() {
    let unlit = |base_color, alpha_mode| Material {
        base_color,
        alpha_mode,
        unlit: true,
        ..Default::default()
    };
    // Red in front of blue: the left half mostly see-through, the right
    // half mostly not, both masked at 0.5.
    let back = quad(
        -20.0,
        20.0,
        -20.0,
        20.0,
        -6.0,
        unlit([0.0, 0.0, 1.0, 1.0], AlphaMode::Opaque),
    );
    let cut = quad(
        -10.0,
        0.0,
        -10.0,
        10.0,
        -3.0,
        unlit([1.0, 0.0, 0.0, 0.2], AlphaMode::Mask(0.5)),
    );
    let kept = quad(
        0.0,
        10.0,
        -10.0,
        10.0,
        -3.0,
        unlit([1.0, 0.0, 0.0, 0.8], AlphaMode::Mask(0.5)),
    );
    let Some(shot) = render_layers(
        &[&back, &cut, &kept],
        None,
        &TestLayers::default(),
        Lighting::default(),
        1.0,
        0,
    ) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (left, right) = (pixel(&shot, 16, 32), pixel(&shot, 48, 32));
    assert!(left[2] > 200 && left[0] < 60, "cut: {left:?}");
    assert!(right[0] > 200 && right[2] < 60, "kept: {right:?}");
}

#[test]
fn face_ids_show_the_nearest_face_and_tiny_ones_as_points() {
    let Some((device, queue)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // Filling the view; a smaller one nearer, in the middle; and one far
    // smaller than a pixel, at pixel (14.3, 14.3).
    let far = quad(-10.0, 10.0, -10.0, 10.0, -10.0, Material::default());
    let near = quad(-0.5, 0.5, -0.5, 0.5, -2.0, Material::default());
    let tiny = quad(-0.304, -0.3005, 0.3005, 0.304, -1.0, Material::default());
    let scenes = [&far, &near, &tiny];
    let mut scene = SceneRenderer::new(&device, &queue, FORMAT);
    scene.sync_meshes(&device, &queue, scenes.iter().copied(), &[]);
    let primitive = |s: &MeshScene| s.nodes[0].mesh.as_ref().unwrap().primitives[0].clone();
    let primitives = scenes.map(primitive);
    let proj = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
    let mut render = |hidden: Option<&[u32]>| {
        let draws: Vec<FaceIdDraw> = primitives
            .iter()
            .enumerate()
            .map(|(i, p)| FaceIdDraw {
                primitive: p,
                matrix: Mat4::IDENTITY,
                first: 2 * i as u32,
                hidden: hidden.filter(|_| i == 1),
            })
            .collect();
        scene
            .render_face_ids(&device, &queue, proj, [SIZE; 2], &draws)
            .unwrap()
    };
    let ids = render(None);
    let at = |ids: &[u32], x: u32, y: u32| ids[(y * SIZE + x) as usize];
    assert!(
        [2, 3].contains(&at(&ids, 32, 32)),
        "near: {}",
        at(&ids, 32, 32)
    );
    assert!([0, 1].contains(&at(&ids, 2, 2)));
    assert!(
        [4, 5].contains(&at(&ids, 14, 14)),
        "tiny: {}",
        at(&ids, 14, 14)
    );
    // Hidden faces are left out.
    let ids = render(Some(&[0b11]));
    assert!([0, 1].contains(&at(&ids, 32, 32)));
    assert!(!ids.contains(&2) && !ids.contains(&3));
}

#[test]
fn highlights_by_index_list_and_by_bitset_match() {
    let red = Material {
        base_color: [1.0, 0.0, 0.0, 1.0],
        unlit: true,
        ..Default::default()
    };
    let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, red);
    let wall = MeshScene {
        nodes: vec![{
            let mut node = wall.nodes[0].clone();
            node.local = Mat4::from_translation(Vec3::X * 5.0);
            node
        }],
    };
    let primitive = wall.nodes[0].mesh.as_ref().unwrap().primitives[0].id;
    // Its first triangle: below the diagonal from bottom left to top right.
    let shot = |faces: HighlightFaces, needs_masks: bool, look: HighlightLook| {
        let layers = TestLayers {
            highlights: vec![FaceHighlight {
                draw: 0,
                primitive,
                look,
                faces,
                key: Id::new(),
            }],
            needs_masks,
            ..Default::default()
        };
        render_layers(&[&wall], None, &layers, Lighting::default(), 1.0, 0)
    };
    let indices = |look| shot(HighlightFaces::Indices(Arc::from([0, 1, 2])), false, look);
    let bits = |look| shot(HighlightFaces::Bits(Arc::from([0b01])), true, look);
    let blue = HighlightLook::Tint(Vec3::Z);
    let tinted = indices(blue);
    if let Some(tinted) = &tinted {
        let (marked, unmarked) = (pixel(tinted, 50, 50), pixel(tinted, 14, 14));
        assert!(
            marked[2] > 200 && marked[2] > marked[0],
            "blue over red: {marked:?}"
        );
        assert!(unmarked[0] > 200 && unmarked[2] < 50, "red: {unmarked:?}");
    }
    let Some(by_index) = indices(HighlightLook::Selected) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (marked, unmarked) = (pixel(&by_index, 50, 50), pixel(&by_index, 14, 14));
    assert!(
        marked[1] > 60 && marked[0] > 200,
        "amber over red: {marked:?}"
    );
    assert!(unmarked[0] > 200 && unmarked[1] < 50, "red: {unmarked:?}");
    let Some(by_bits) = bits(HighlightLook::Selected) else {
        eprintln!("no primitive indices; skipping the bitset");
        return;
    };
    let differing = |a: &[[u8; 4]], b: &[[u8; 4]]| a.iter().zip(b).filter(|(a, b)| a != b).count();
    assert_eq!(differing(&by_index, &by_bits), 0);
    assert_eq!(differing(&tinted.unwrap(), &bits(blue).unwrap()), 0);
    // Locked faces (`fs_locked_mask`, shaded from the varyings alone).
    let (by_index, by_bits) = (
        indices(HighlightLook::Locked).unwrap(),
        bits(HighlightLook::Locked).unwrap(),
    );
    assert_ne!(
        pixel(&by_index, 50, 50),
        marked,
        "locked faces aren't amber"
    );
    assert_eq!(differing(&by_index, &by_bits), 0);
}

#[test]
fn selected_faces_are_covered_in_the_selection_color() {
    let gray = Material {
        base_color: [0.2, 0.2, 0.2, 1.0],
        unlit: true,
        ..Default::default()
    };
    let wall = quad(-10.0, 0.0, -10.0, 10.0, -5.0, gray);
    let primitive = wall.nodes[0].mesh.as_ref().unwrap().primitives[0].id;
    let shot = |color: Vec3| {
        let layers = TestLayers {
            highlights: vec![FaceHighlight {
                draw: 0,
                primitive,
                look: HighlightLook::Selected,
                faces: HighlightFaces::Indices(Arc::from([0, 1, 2, 0, 2, 3])),
                key: Id::new(),
            }],
            selection_color: Some(color),
            ..Default::default()
        };
        let image = render_layers(&[&wall], None, &layers, Lighting::default(), 1.0, 0)?;
        Some(pixel(&image, 14, 32))
    };
    let (Some(green), Some(blue)) = (shot(Vec3::Y), shot(Vec3::Z)) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert!(green[1] > green[0].max(green[2]) + 50, "{green:?}");
    assert!(blue[2] > blue[0].max(blue[1]) + 50, "{blue:?}");
}

#[test]
fn exposure_brightens_splats_in_linear_light() {
    // A big opaque gray splat (0.5 as stored) filling the view.
    let mut gray = SplatCloud::with_capacity(1, 0);
    gray.positions.push([0.0, 0.0, -5.0]);
    gray.scales.push([2.0f32.ln(), 2.0f32.ln(), 0.01f32.ln()]);
    gray.rotations.push([1.0, 0.0, 0.0, 0.0]);
    gray.opacities.push(10.0);
    gray.sh_dc.push([0.0; 3]);
    let shown_baked = |exposure, light_baked| {
        let layers = TestLayers {
            splat_exposure: Some(exposure),
            splats: vec![LayerParams {
                light_baked,
                ..Default::default()
            }],
            ..Default::default()
        };
        let pixels = render_layers(&[], Some(&gray), &layers, Lighting::default(), 1.0, 0)?;
        Some(f32::from(pixel(&pixels, 32, 32)[0]) / 255.0)
    };
    let shown = |exposure| shown_baked(exposure, false);
    let Some(as_captured) = shown(1.0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert!((as_captured - 0.5).abs() < 0.01, "{as_captured}");
    // +1 EV: twice the light, 0.5 × 2^(1/2.2) as stored.
    let brighter = shown(2.0).unwrap();
    assert!((brighter - 0.684).abs() < 0.01, "{brighter}");
    // Clipped at white (splats are at most 99 % opaque, over black here).
    assert!(shown(16.0).unwrap() > 0.98);
    // A layer with the light baked in has its exposure in its colors.
    let baked = shown_baked(2.0, true).unwrap();
    assert!((baked - 0.5).abs() < 0.01, "{baked}");
}

#[test]
fn textures_color_the_mesh() {
    use gw_core::mesh::{Filter, Sampler, Texture, TextureRef};
    // A 2×2 checker of red and blue, sampled without filtering, on a
    // quad that fills the view; every other texture slot is used too.
    let texel = |c: [u8; 4]| c;
    let (red, blue) = (texel([255, 0, 0, 255]), texel([0, 0, 255, 255]));
    let checker = [red, blue, blue, red].concat();
    let texture = |pixels: Vec<u8>| {
        let mut t = TextureRef::new(Arc::new(Texture::new("t", 2, 2, pixels)));
        t.sampler = Sampler {
            mag: Filter::Nearest,
            min: Filter::Nearest,
            mip: Filter::Nearest,
            ..Default::default()
        };
        t
    };
    let flat = |c: [u8; 4]| texture(c.repeat(4));
    let material = Material {
        base_color_texture: Some(texture(checker)),
        metallic_roughness_texture: Some(flat([0, 255, 0, 255])),
        normal_texture: Some(flat([128, 128, 255, 255])),
        occlusion_texture: Some(flat([255; 4])),
        emissive_texture: Some(flat([0; 4])),
        unlit: true,
        ..Default::default()
    };
    let p = {
        let mut p = Primitive::new(
            vec![
                [-1.0, -1.0, -1.0],
                [1.0, -1.0, -1.0],
                [1.0, 1.0, -1.0],
                [-1.0, 1.0, -1.0],
            ],
            None,
            vec![0, 1, 2, 0, 2, 3],
            Arc::new(material),
        );
        // Texture v runs down the image.
        p.uvs[0] = Some(vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        p
    };
    let quad = MeshScene::single(Mesh::new("checker", vec![p]));
    let Some(pixels) = render(&[&quad], None, Lighting::default(), 1.6) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (top_left, top_right) = (pixel(&pixels, 16, 16), pixel(&pixels, 48, 16));
    assert!(top_left[0] > 200 && top_left[2] < 40, "{top_left:?}");
    assert!(top_right[2] > 200 && top_right[0] < 40, "{top_right:?}");
    assert_eq!(pixel(&pixels, 16, 48)[..3], top_right[..3]);
}
