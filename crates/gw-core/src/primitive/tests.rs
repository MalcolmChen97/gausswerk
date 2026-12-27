use super::*;
use crate::Document;
use crate::encoding::rgb_to_sh_dc;

#[test]
fn cloud_has_the_requested_colors_and_shape() {
    let surfels = Shape::Plane {
        width: 1.0,
        depth: 1.0,
    }
    .surfels(0.5, 0.0, 0);
    let red = Vec3::new(1.0, 0.0, 0.0);
    let cols = colors(&ColorSource::Solid(red), surfels.len(), 0.0, 0);
    let style = SplatStyle::default();
    let cloud = surfels_to_cloud(&surfels, &cols, &style);
    assert_eq!(cloud.len(), 4);
    assert_eq!(cloud.sh_rest_count(), 0);
    assert!(sh_dc_to_rgb(cloud.sh_dc[0]).abs_diff_eq(red, 1e-6));
    assert!((sigmoid(cloud.opacities[0]) - style.opacity).abs() < 1e-5);
    // Thin along the plane's normal (world Y), wide in it.
    let [w, x, y, z] = cloud.rotations[0];
    let r = Quat::from_xyzw(x, y, z, w);
    let scale = Vec3::from(cloud.scales[0]).exp();
    let thin = r * Vec3::Z;
    assert!(thin.abs_diff_eq(Vec3::Y, 1e-5), "{thin}");
    assert!((scale.x - 0.35).abs() < 1e-5 && (scale.z - 0.035).abs() < 1e-5);
}

#[test]
fn bounds_ignore_outliers() {
    // A 4 × 2 patch in the XZ plane, evenly filled, plus 2 % floaters far off.
    let mut rng = Rng::new(5);
    let mut positions: Vec<Vec3> = (0..2000)
        .map(|_| Vec3::new(rng.unit() * 4.0, 0.0, rng.unit() * 2.0))
        .collect();
    positions.extend((0..40).map(|i| Vec3::new(20.0 + i as f32, 5.0, -15.0)));
    let sample = SelectionSample {
        colors: vec![Vec3::ZERO; positions.len()],
        positions,
        mean_color: Vec3::ZERO,
        median_size: 0.01,
    };
    let (min, max) = sample.bounds_in(Quat::IDENTITY);
    assert!(min.abs_diff_eq(Vec3::ZERO, 0.1), "{min}");
    assert!(max.abs_diff_eq(Vec3::new(4.0, 0.0, 2.0), 0.1), "{max}");
    // In a turned frame, the same box turned.
    let turn = Quat::from_rotation_y(0.5);
    let turned = SelectionSample {
        positions: sample.positions.iter().map(|&p| turn * p).collect(),
        ..sample.clone()
    };
    let (tmin, tmax) = turned.bounds_in(turn);
    assert!(tmin.abs_diff_eq(min, 1e-4) && tmax.abs_diff_eq(max, 1e-4));
}

#[test]
fn selection_sample_covers_selected_faces() {
    use std::sync::Arc;

    use crate::mesh::{Material, Mesh, MeshScene};
    use crate::{Layer, Trs};
    // A 4 × 2 plane in a dark orange, in a layer turned to stand upright.
    let material = Material {
        base_color: [0.5, 0.2, 0.0, 1.0],
        ..Material::default()
    };
    let plane = Shape::Plane {
        width: 4.0,
        depth: 2.0,
    }
    .triangles(MeshDetail::default());
    let plane = to_mesh(plane, Arc::new(material));
    let mut layer = Layer::mesh("m", MeshScene::single(Mesh::new("m", vec![plane])));
    let turn = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    layer.transform = Trs {
        translation: Vec3::new(0.0, 5.0, 0.0),
        rotation: turn,
        scale: Vec3::ONE,
    };
    let mut doc = Document::with_layer(layer);
    assert!(SelectionSample::new(&doc, 1000, 0).is_none());
    let all = crate::Edit::SelectFaces {
        faces: crate::Faces::All,
        mode: crate::SelectionMode::Set,
    };
    crate::History::default().edit(&mut doc, all).unwrap();
    let sample = SelectionSample::new(&doc, 1000, 0).unwrap();
    assert_eq!(sample.positions.len(), 1000);
    // In the layer's frame: the plane's extent, flat in Y.
    let (min, max) = sample.bounds_in(turn);
    let center = turn.inverse() * Vec3::new(0.0, 5.0, 0.0);
    assert!(
        (min - center).abs_diff_eq(Vec3::new(-2.0, 0.0, -1.0), 0.1),
        "{min}"
    );
    assert!(
        (max - center).abs_diff_eq(Vec3::new(2.0, 0.0, 1.0), 0.1),
        "{max}"
    );
    // The material's color as shown (display, sRGB).
    let orange = Vec3::new(0.735, 0.485, 0.0);
    assert!(
        sample.mean_color.abs_diff_eq(orange, 0.01),
        "{}",
        sample.mean_color
    );
    assert!(sample.median_size > 0.0);
}

#[test]
fn selection_sample_reads_world_colors_and_sizes() {
    use crate::{Edit, History, Layer, SelectionMode, Splats};
    let mut cloud = SplatCloud::with_capacity(4, 0);
    for i in 0..4 {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push([0.2f32.ln(), 0.2f32.ln(), 0.01f32.ln()]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(5.0);
        cloud.sh_dc.push(rgb_to_sh_dc(Vec3::new(0.8, 0.4, 0.2)));
    }
    let mut doc = Document::new(cloud, "a");
    assert!(SelectionSample::new(&doc, 100, 0).is_none());
    *doc.layer_mut(0) = Layer {
        transform: crate::Trs {
            scale: Vec3::splat(2.0),
            ..crate::Trs::IDENTITY
        },
        ..doc.layers()[0].clone()
    };
    let all = Edit::Select {
        splats: Splats::All,
        mode: SelectionMode::Set,
    };
    History::default().edit(&mut doc, all).unwrap();
    let sample = SelectionSample::new(&doc, 100, 0).unwrap();
    assert!(!sample.colors.is_empty());
    assert!(
        sample
            .mean_color
            .abs_diff_eq(Vec3::new(0.8, 0.4, 0.2), 1e-4)
    );
    // The layer's scale applies.
    assert!(
        (sample.median_size - 0.4).abs() < 1e-4,
        "{}",
        sample.median_size
    );
}
