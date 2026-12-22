//! Relit splats: the sun's shadows between splats and meshes, sky
//! occlusion, and their light baked into their colors.

use super::*;

/// The sun straight above (casting shadows), and splats relit by it with
/// shadows over the test scenes.
fn relit_under_sun(shadows: bool) -> (Lighting, TestLayers) {
    relit_with(Vec3::Y, shadows, false)
}

/// The sun towards `sun` (casting shadows if `shadows`), and splats relit
/// by it over the test scenes, with sky occlusion if `sky_occlusion`.
fn relit_with(sun: Vec3, shadows: bool, sky_occlusion: bool) -> (Lighting, TestLayers) {
    let lighting = Lighting {
        sun: Some(Sun {
            direction: sun.normalize(),
            color: Vec3::ONE,
            intensity: 3.0,
            shadows,
        }),
        ..Default::default()
    };
    let mut relight = crate::Relight::new(&lighting, crate::relight::overcast_sh());
    relight.region = Some((Vec3::new(0.0, -1.0, -8.0), 10.0));
    relight.sun_shadows = shadows;
    relight.sky_occlusion = sky_occlusion;
    let layers = TestLayers {
        relight: Some(relight),
        ..Default::default()
    };
    (lighting, layers)
}

#[test]
fn relit_splats_shadow_splats_from_the_sun() {
    let mut cloud = SplatCloud::with_capacity(0, 0);
    splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
    splat_roof(&mut cloud);
    let render = |shadows| {
        let (lighting, layers) = relit_under_sun(shadows);
        render_layers(&[], Some(&cloud), &layers, lighting, 1.2, 0)
    };
    let Some(on) = render(true) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let off = render(false).unwrap();
    let (under, aside) = (luma(pixel(&on, 32, 45)), luma(pixel(&on, 12, 45)));
    // The sun is three times the sky's light: in shadow, about half as
    // bright in sRGB-encoded values.
    assert!(under < aside * 0.7, "under the roof {under}, aside {aside}");
    let (under_off, aside_off) = (luma(pixel(&off, 32, 45)), luma(pixel(&off, 12, 45)));
    assert!(
        (under_off - aside_off).abs() < 3.0,
        "without shadows: {under_off} vs {aside_off}"
    );
    assert!((aside - aside_off).abs() < 3.0, "{aside} vs {aside_off}");
}

/// The ground under a roof (splats with `rest` higher SH floats each),
/// relit by a high sun with shadows and sky occlusion, baked, and shown
/// unrelit: how far off it is from how it looked relit (the worst pixel
/// and the mean, 0–255). `None` without a GPU.
fn baked_scene_error(rest: usize) -> Option<(u8, f32)> {
    let mut cloud = SplatCloud::with_capacity(0, rest);
    splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
    splat_sheet(&mut cloud, 1, -1.2, [-1.5, 1.5], [-8.5, -5.5], 0.05);
    cloud.sh_rest = vec![0.0; cloud.len() * rest];
    for (i, dc) in cloud.sh_dc.iter_mut().enumerate() {
        *dc = [0.3, (i as f32 * 0.37).sin() * 0.3, -0.2];
    }
    let (lighting, layers) = relit_with(Vec3::new(0.2, 1.0, 0.1), true, true);
    let mut baked = Vec::new();
    let relit = render_layers_then(&[], Some(&cloud), &layers, lighting.clone(), 1.2, 3, |d| {
        let job = d
            .renderer
            .start_light_bake(d.device, d.splats, d.frame, &[0]);
        baked = job.finish(d.device, d.queue);
    })?;
    let floats = crate::splat::LIGHT_BAKED_FLOATS;
    let per_channel = rest / 3;
    for (i, b) in baked.chunks(floats).enumerate() {
        assert_eq!(b[floats - 1], 1.0);
        cloud.sh_dc[i] = [b[0], b[1], b[2]];
        for c in 0..3 {
            for k in 1..=per_channel {
                cloud.sh_rest[i * rest + c * per_channel + k - 1] = b[3 * k + c];
            }
        }
    }
    let unrelit = TestLayers::default();
    let shown = render_layers(&[], Some(&cloud), &unrelit, lighting, 1.2, 3).unwrap();
    let (under, aside) = (pixel(&relit, 32, 45), pixel(&relit, 12, 45));
    assert!(luma(under) < luma(aside) * 0.8, "{under:?} vs {aside:?}");
    let mut worst = 0;
    let mut total = 0u64;
    for (a, b) in relit.iter().zip(&shown) {
        let d = a[..3]
            .iter()
            .zip(&b[..3])
            .map(|(p, q)| p.abs_diff(*q))
            .max()
            .unwrap();
        total += u64::from(d);
        worst = worst.max(d);
    }
    let mean = total as f32 / relit.len() as f32;
    eprintln!("{rest} higher SH floats: worst {worst}, mean {mean}");
    Some((worst, mean))
}

#[test]
fn baked_light_looks_as_relit_in_the_scene() {
    let Some((worst, mean)) = baked_scene_error(45) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert!(mean < 0.6 && worst <= 4, "worst {worst}, mean {mean}");
}

#[test]
fn baked_light_fits_the_splats_sh_degree() {
    // Without higher SH, the base color alone holds the light of the side
    // that faces the open sky.
    let Some((worst, mean)) = baked_scene_error(0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    assert!(mean < 0.5 && worst <= 2, "worst {worst}, mean {mean}");
    // Degree 1 (9 floats): a linear function can't level off over the
    // outer side as well as SH 3 can.
    let (worst, mean) = baked_scene_error(9).unwrap();
    assert!(mean < 1.2 && worst <= 6, "worst {worst}, mean {mean}");
}

#[test]
fn sky_occlusion_lets_the_sun_reach_what_saw_little_sky() {
    // Ground under the roof saw little of the overcast sky, so it was
    // captured dark; a low sun from the side still reaches it fully.
    // Knowing how little sky it saw, relighting gives it the sun's whole
    // light relative to that, instead of a share of it.
    let mut cloud = SplatCloud::with_capacity(0, 0);
    splat_sheet(&mut cloud, 1, -2.0, [-6.0, 6.0], [-14.0, -2.0], 0.1);
    // A low roof (0.8 above the ground, still above the camera's view of
    // it): the ground under it sees about a third of the sky.
    splat_sheet(&mut cloud, 1, -1.2, [-1.5, 1.5], [-8.5, -5.5], 0.05);
    let sun = Vec3::new(1.0, 0.3, 0.0);
    let render = |sky_occlusion| {
        let (lighting, layers) = relit_with(sun, true, sky_occlusion);
        render_layers(&[], Some(&cloud), &layers, lighting, 1.2, 0)
    };
    let Some(on) = render(true) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let off = render(false).unwrap();
    let (under, under_off) = (luma(pixel(&on, 32, 45)), luma(pixel(&off, 32, 45)));
    assert!(
        under > under_off + 20.0,
        "under the roof {under}, without {under_off}"
    );
    let (aside, aside_off) = (luma(pixel(&on, 12, 45)), luma(pixel(&off, 12, 45)));
    assert!(
        (aside - aside_off).abs() < 6.0,
        "aside {aside}, without {aside_off}"
    );
}

#[test]
fn relit_splats_match_meshes_into_the_highlights() {
    // A gray mesh quad (left) and a splat wall (right), both facing the
    // camera. Matched once in linear light with "Captured light", they
    // stay matched as the light gets brighter, highlights included:
    // relit splats are tone mapped as meshes are.
    let gray = Material {
        roughness: 1.0,
        base_color: [0.3, 0.3, 0.3, 1.0],
        ..Default::default()
    };
    let quad = quad(-2.0, -0.2, -1.0, 1.0, -6.0, gray);
    let mut cloud = SplatCloud::with_capacity(0, 0);
    splat_sheet(&mut cloud, 2, -6.0, [0.2, 2.0], [-1.0, 1.0], 0.05);
    let sky = environment::irradiance_sh(&default_sky());
    let render = |intensity, tone_mapping, captured_light| {
        let lighting = Lighting {
            environment_intensity: intensity,
            tone_mapping,
            ..Default::default()
        };
        let relight = crate::Relight::new(&lighting, &sky);
        let layers = TestLayers {
            relight: Some(relight),
            splats: vec![LayerParams {
                captured_light,
                ..Default::default()
            }],
            ..Default::default()
        };
        let px = render_layers(&[&quad], Some(&cloud), &layers, lighting, 1.2, 0)?;
        Some((pixel(&px, 20, 32), pixel(&px, 44, 32)))
    };
    let decode = |c: u8| ((f32::from(c) / 255.0 + 0.055) / 1.055).powf(2.4);
    let Some((mesh, splat)) = render(1.0, ToneMapping::None, 1.0) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // The splat is 99 % opaque over black.
    let captured_light = decode(splat[0]) / 0.99 / decode(mesh[0]);
    for intensity in [1.0, 4.0, 8.0] {
        let (mesh, splat) = render(intensity, ToneMapping::Neutral, captured_light).unwrap();
        assert!(
            (f32::from(mesh[0]) - f32::from(splat[0]) / 0.99).abs() < 4.0,
            "intensity {intensity}: mesh {mesh:?}, splat {splat:?}"
        );
    }
}

#[test]
fn relit_splats_shadow_meshes_from_the_sun() {
    let floor = floor(-6.0, 6.0, -14.0, -2.0, -2.0);
    let mut roof = SplatCloud::with_capacity(0, 0);
    splat_roof(&mut roof);
    let render = |shadows| {
        let (lighting, layers) = relit_under_sun(shadows);
        render_layers(&[&floor], Some(&roof), &layers, lighting, 1.2, 0)
    };
    let Some(on) = render(true) else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (under, aside) = (luma(pixel(&on, 32, 45)), luma(pixel(&on, 12, 45)));
    // The white floor is bright enough in the sun for tone mapping to
    // compress it, and the shadow with it.
    assert!(
        under < aside - 15.0,
        "under the roof {under}, aside {aside}"
    );
    // Without relighting or a splat shadow region, meshes keep their own
    // map, of meshes alone.
    let lighting = relit_under_sun(true).0;
    let plain = |lighting| {
        render_layers(
            &[&floor],
            Some(&roof),
            &TestLayers::default(),
            lighting,
            1.2,
            0,
        )
        .unwrap()
    };
    let meshes_only = plain(lighting.clone());
    let (under, aside) = (
        luma(pixel(&meshes_only, 32, 45)),
        luma(pixel(&meshes_only, 12, 45)),
    );
    assert!((under - aside).abs() < 3.0, "{under} vs {aside}");
    // With one, unrelit splats shade meshes too.
    let shaded = plain(Lighting {
        splat_shadow_region: Some((Vec3::new(0.0, -1.0, -8.0), 10.0)),
        ..lighting
    });
    let (under, aside) = (luma(pixel(&shaded, 32, 45)), luma(pixel(&shaded, 12, 45)));
    assert!(
        under < aside - 15.0,
        "unrelit: under the roof {under}, aside {aside}"
    );
}
