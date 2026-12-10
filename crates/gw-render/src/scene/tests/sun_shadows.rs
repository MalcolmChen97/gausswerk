//! The sun's shadows of meshes.

use super::*;

#[test]
fn the_sun_casts_shadows() {
    // A small square floats in front of a wall; the sun shines from the
    // right, so its shadow falls to the left.
    let white = || Material {
        roughness: 1.0,
        ..Default::default()
    };
    let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, white());
    let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
    let sun = Sun {
        direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
        color: Vec3::ONE,
        intensity: 3.0,
        shadows: true,
    };
    let lighting = |shadows| Lighting {
        environment_intensity: 0.1,
        sun: Some(Sun { shadows, ..sun }),
        ..Default::default()
    };
    let Some(on) = render(&[&wall, &blocker], None, lighting(true), 1.5) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let off = render(&[&wall, &blocker], None, lighting(false), 1.5).unwrap();
    // The shadow's center, (-3, 0, -6), is at x ≈ 32 - 3 / (6 tan 0.75)
    // × 32 ≈ 15; its mirror image (3, 0, -6) at 49 is lit.
    let (shadow, lit) = (luma(pixel(&on, 15, 32)), luma(pixel(&on, 49, 32)));
    assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}");
    let unshadowed = luma(pixel(&off, 15, 32));
    assert!(
        (unshadowed - lit).abs() < lit * 0.15,
        "{unshadowed} vs {lit}"
    );
}

#[test]
fn masked_meshes_cast_shadows_where_they_are_kept() {
    // `the_sun_casts_shadows` with the square masked at 0.5: cut out
    // (alpha 0.2), it casts no shadow; kept (alpha 0.8), it does.
    let material = |alpha| Material {
        base_color: [1.0, 1.0, 1.0, alpha],
        alpha_mode: AlphaMode::Mask(0.5),
        roughness: 1.0,
        ..Default::default()
    };
    let wall = quad(-20.0, 20.0, -20.0, 20.0, -6.0, material(1.0));
    let lighting = Lighting {
        environment_intensity: 0.1,
        sun: Some(Sun {
            direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
            color: Vec3::ONE,
            intensity: 3.0,
            shadows: true,
        }),
        ..Default::default()
    };
    let shot = |alpha| {
        let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, material(alpha));
        render(&[&wall, &blocker], None, lighting.clone(), 1.5)
    };
    let Some(cut) = shot(0.2) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let kept = shot(0.8).unwrap();
    // Pixel 15 is in the shadow, 49 its lit mirror image.
    let lit = luma(pixel(&cut, 49, 32));
    let (cut, kept) = (luma(pixel(&cut, 15, 32)), luma(pixel(&kept, 15, 32)));
    assert!((cut - lit).abs() < lit * 0.15, "cut: {cut} vs {lit}");
    assert!(kept < lit * 0.5, "kept: {kept} vs {lit}");
}

#[test]
fn sun_shadow_edges_fade_over_a_few_texels() {
    // `the_sun_casts_shadows` with a wall so wide that the map's texels
    // are about 0.3 across, a pixel and a half here (two along the
    // wall, which the sun meets at 45°). The shadow's left edge, at
    // x = -4 (pixel 9), fades over several pixels (its right edge is
    // behind the square).
    let white = || Material {
        roughness: 1.0,
        ..Default::default()
    };
    let wall = quad(-200.0, 200.0, -200.0, 200.0, -6.0, white());
    let blocker = quad(-1.0, 1.0, -1.0, 1.0, -3.0, white());
    let lighting = Lighting {
        environment_intensity: 0.1,
        sun: Some(Sun {
            direction: Vec3::new(1.0, 0.0, 1.0).normalize(),
            color: Vec3::ONE,
            intensity: 3.0,
            shadows: true,
        }),
        ..Default::default()
    };
    let Some(shot) = render(&[&wall, &blocker], None, lighting, 1.5) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let row: Vec<f32> = (0..19).map(|x| luma(pixel(&shot, x, 32))).collect();
    let (lit, shadow) = (row[0], row[row.len() - 1]);
    assert!(shadow < lit * 0.5, "shadow {shadow}, lit {lit}: {row:?}");
    let (lo, hi) = (shadow + 0.1 * (lit - shadow), lit - 0.1 * (lit - shadow));
    let between = row.iter().filter(|&&l| l > lo && l < hi).count();
    assert!(between >= 4, "{between} pixels across the edge: {row:?}");
}
