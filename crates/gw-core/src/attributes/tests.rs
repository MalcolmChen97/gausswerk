use std::f32::consts::PI;

use glam::{Mat3, Mat4};

use super::values::top_eigenvalues;
use super::*;
use crate::encoding::{rgb_to_sh_dc, sigmoid};
use crate::{Document, SplatCloud, Touch, Trs};

/// Splats at `x = i` with the given colors and log-scales.
fn doc(colors: &[Vec3], scales: &[[f32; 3]]) -> Document {
    let n = colors.len();
    let mut cloud = SplatCloud::with_capacity(n, 0);
    for i in 0..n {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push(scales[i]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(2.0);
        cloud.sh_dc.push(rgb_to_sh_dc(colors[i]));
    }
    Document::new(cloud, "test")
}

#[test]
fn hsv_round_trips() {
    for rgb in [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.2, 0.6, 0.3),
        Vec3::new(0.1, 0.2, 0.9),
        Vec3::new(0.9, 0.1, 0.6),
    ] {
        let back = from_hsv(hsv(rgb));
        assert!(back.abs_diff_eq(rgb, 1e-5), "{rgb} → {back}");
    }
    assert_eq!(hsv(Vec3::new(0.0, 0.0, 1.0))[0], 240.0);
}

#[test]
fn oklab_of_white_and_black() {
    assert!(oklab(Vec3::ONE).abs_diff_eq(Vec3::X, 1e-3));
    assert!(oklab(Vec3::ZERO).abs_diff_eq(Vec3::ZERO, 1e-6));
    let red = oklab(Vec3::X);
    // Lightness alone: grays differ, colors of one lightness don't.
    assert!(lab_distance(oklab(Vec3::ONE), oklab(Vec3::ZERO), 0.0) < 1e-3);
    assert!(lab_distance(red, oklab(Vec3::splat(0.5)), 0.0) > 0.2);
}

#[test]
fn eigenvalues_of_flat_and_long_covariances() {
    // Axis-aligned: variances 9, 4, 1e-8 (very flat).
    let (l1, l2) = top_eigenvalues([4.0, 0.0, 0.0, 9.0, 0.0, 1e-8]);
    assert!(
        (l1 - 9.0).abs() < 1e-4 && (l2 - 4.0).abs() < 1e-4,
        "{l1} {l2}"
    );
    // Rotated about z by 30°.
    let r = Mat3::from_rotation_z(0.5);
    let c = r * Mat3::from_diagonal(Vec3::new(1.0, 25.0, 0.01)) * r.transpose();
    let (l1, l2) = top_eigenvalues([
        c.x_axis.x, c.y_axis.x, c.z_axis.x, c.y_axis.y, c.z_axis.y, c.z_axis.z,
    ]);
    assert!(
        (l1 - 25.0).abs() < 1e-3 && (l2 - 1.0).abs() < 1e-3,
        "{l1} {l2}"
    );
    // A ball.
    assert_eq!(top_eigenvalues([2.0, 0.0, 0.0, 2.0, 0.0, 2.0]), (2.0, 2.0));
}

#[test]
fn values_are_seen_in_world_space_through_the_layer() {
    let mut d = doc(
        &[Vec3::new(0.8, 0.2, 0.2)],
        &[[2f32.ln(), 0.5f32.ln(), 0.1f32.ln()]],
    );
    d.layer_mut(0).transform = Trs {
        translation: Vec3::new(0.0, 5.0, 0.0),
        scale: Vec3::splat(3.0),
        ..Trs::default()
    };
    d.layer_mut(0).adjust.opacity = 0.5;
    let refs = References {
        center: Vec3::new(0.0, 1.0, 0.0),
        ..Default::default()
    };
    let v = Evaluator::new(&d, refs).values(0);
    assert!((v.get(Attribute::Size) - 6.0).abs() < 1e-3);
    assert!((v.get(Attribute::Area) - 6.0 * 1.5).abs() < 1e-2);
    assert!((v.get(Attribute::Elongation) - 4.0).abs() < 1e-3);
    assert!((v.get(Attribute::Height) - 5.0).abs() < 1e-5);
    assert!((v.get(Attribute::Distance) - 4.0).abs() < 1e-5);
    assert!((v.get(Attribute::Opacity) - sigmoid(2.0) * 0.5).abs() < 1e-5);
    assert!(v.get(Attribute::Hue).abs() < 1e-3);
    assert!((v.get(Attribute::Saturation) - 0.75).abs() < 1e-3);
    assert_eq!(v.get(Attribute::ViewDependence), 0.0);
}

#[test]
fn rules_wrap_invert_and_combine() {
    let hue = Rule::new(Attribute::Hue, 330.0, 30.0);
    assert!(hue.matches(350.0) && hue.matches(10.0) && !hue.matches(180.0));
    let big = Rule {
        invert: true,
        ..Rule::new(Attribute::Size, 0.0, 1.0)
    };
    assert!(big.matches(2.0) && !big.matches(0.5));
    assert!(Rule::open(Attribute::Height).passes_all());
    assert!(!Rule::new(Attribute::Opacity, 0.1, 1.0).passes_all());

    // Reds that are large: only the last splat.
    let d = doc(
        &[
            Vec3::new(0.9, 0.1, 0.1),
            Vec3::new(0.1, 0.1, 0.9),
            Vec3::new(0.9, 0.2, 0.1),
        ],
        &[[-3.0; 3], [1.0; 3], [1.0; 3]],
    );
    let filter = AttributeFilter {
        rules: vec![hue, Rule::new(Attribute::Size, 1.0, OPEN)],
        references: References::default(),
    };
    assert!(filter.is_active());
    assert_eq!(filter.hits(&d), [0b100]);
}

#[test]
fn similar_splats_by_color_size_and_distance() {
    let green = Vec3::new(0.2, 0.6, 0.25);
    let d = doc(
        &[green, green * 0.97, Vec3::new(0.6, 0.3, 0.2), green, green],
        &[[0.0; 3], [0.0; 3], [0.0; 3], [3.0; 3], [0.0; 3]],
    );
    let sample = Sample::new(&d, &[0]).unwrap();
    assert!(sample.color.abs_diff_eq(green, 1e-5));
    let mut similar = Similarity::default();
    // Colors alike: all but the brown one.
    assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b11011]);
    // And of about the same size: not the big one.
    similar.size = Some(2.0);
    assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b10011]);
    // And within 2 units of the first: not the last.
    similar.radius = Some(2.0);
    assert_eq!(similar.filter(&sample, Vec3::Y).hits(&d), [0b00011]);
}

#[test]
fn a_sample_is_what_the_camera_sees_first() {
    // Two opaque splats on the view axis: red in front, green behind.
    let (red, green) = (Vec3::new(0.9, 0.1, 0.1), Vec3::new(0.1, 0.9, 0.1));
    let mut d = doc(&[green, red], &[[0.0; 3], [0.0; 3]]);
    let mut splats = d.edit_splats(Touch::All).splats;
    splats.positions[0] = [0.0, 0.0, -10.0];
    splats.positions[1] = [0.0, 0.0, -2.0];
    splats.opacities.iter_mut().for_each(|o| *o = 6.0);
    let seen = Sample::seen(&d, &[0, 1], Mat4::IDENTITY).unwrap();
    assert!(seen.color.abs_diff_eq(red, 0.01), "{}", seen.color);
    assert!(seen.position.z > -2.1);
    // From the other side, green is in front.
    let behind = Mat4::from_rotation_y(PI) * Mat4::from_translation(Vec3::new(0.0, 0.0, 20.0));
    let seen = Sample::seen(&d, &[0, 1], behind).unwrap();
    assert!(seen.color.abs_diff_eq(green, 0.01), "{}", seen.color);
    // Unweighted by depth, both count.
    let both = Sample::new(&d, &[0, 1]).unwrap();
    assert!(both.color.abs_diff_eq((red + green) * 0.5, 0.01));
}

#[test]
fn histograms_count_splats_and_find_their_bulk() {
    // 1000 splats at heights 0..1, and one far away.
    let n = 1001;
    let mut d = doc(&vec![Vec3::splat(0.5); n], &vec![[0.0; 3]; n]);
    let mut positions = d.edit_splats(Touch::All).splats.positions;
    for (i, p) in positions.iter_mut().enumerate() {
        *p = [0.0, i as f32 / 1000.0, 0.0];
    }
    positions[n - 1] = [0.0, 1000.0, 0.0];
    d.set_flags(&[3], crate::SplatState::SELECTED, true);
    let request = HistogramRequest::new(References::default(), 7);
    let hist = histograms(&d, &request);
    assert_eq!(hist.tag, 7);
    let h = hist.get(Attribute::Height).unwrap();
    assert_eq!(h.range, Some([0.0, 1000.0]));
    assert_eq!(h.total(), n as u64);
    assert_eq!(h.all[0], 1000);
    assert_eq!(h.selected[0], 1);
    // The bulk is in the first bin: look closer.
    let bulk = h.bulk_domain().unwrap();
    assert!(
        bulk[0] <= 0.0 && bulk[1] >= 1.0 && bulk[1] < 30.0,
        "{bulk:?}"
    );
    let mut closer = request.clone();
    closer.domains[Attribute::Height.index()] = Some(bulk);
    let hist = histograms(&d, &closer);
    let h = hist.get(Attribute::Height).unwrap();
    assert_eq!(h.outside, [0, 1]);
    assert_eq!(h.all.iter().sum::<u32>(), 1000);
    // Fixed domains stay put.
    let o = hist.get(Attribute::Opacity).unwrap();
    assert_eq!(o.domain, [0.0, 1.0]);
}
