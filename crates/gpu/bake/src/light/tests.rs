//! Relit splats baked and shown unrelit, against how they looked relit.

use glam::Vec3;
use gw_core::SplatCloud;
use gw_render::relight::overcast_sh;
use gw_render::scene::testing::*;
use gw_render::scene::{Lighting, Sun, ToneMapping};
use gw_render::{LayerParams, Relight};

use super::*;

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
        let job = LightBakeJob::new(d.device, d.renderer, d.splats, d.frame, &[0]);
        baked = job.finish(d.device, d.queue);
    })?;
    let floats = LIGHT_BAKED_FLOATS;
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

/// Relit splats baked and shown unrelit look as they
/// did relit, from the front, at an angle and from behind.
#[test]
fn baked_light_looks_as_relit() {
    let lighting = Lighting {
        sun: Some(Sun {
            direction: Vec3::new(0.3, 0.5, 1.0).normalize(),
            color: Vec3::new(1.0, 0.9, 0.8),
            intensity: 2.0,
            shadows: false,
        }),
        tone_mapping: ToneMapping::Neutral,
        ..Default::default()
    };
    let layer = LayerParams {
        captured_light: 1.4,
        ..Default::default()
    };
    let relit_layers = TestLayers {
        splats: vec![layer.clone()],
        relight: Some(Relight::new(&lighting, overcast_sh())),
        ..Default::default()
    };
    let unrelit_layers = TestLayers {
        splats: vec![layer],
        ..Default::default()
    };
    let mut worst = 0u8;
    let mut report = Vec::new();
    for log_thickness in [-5.0f32, -1.0, 0.0] {
        for degrees in [0.0f32, 30.0, 60.0, 75.0, 105.0, 150.0, 180.0] {
            // A colored splat with some view-dependent color, thin along
            // its Z, turned about Y: at 0° it faces the camera.
            let half = degrees.to_radians() / 2.0;
            let mut cloud = SplatCloud::with_capacity(1, 45);
            cloud.positions.push([0.0, 0.0, -10.0]);
            cloud.scales.push([0.0, 0.0, log_thickness]);
            cloud.rotations.push([half.cos(), 0.0, half.sin(), 0.0]);
            cloud.opacities.push(10.0);
            cloud.sh_dc.push([0.4, -0.3, 0.1]);
            cloud
                .sh_rest
                .extend((0..45).map(|k| 0.04 * (k as f32 * 1.7).sin()));
            let mut baked = Vec::new();
            let scene = Lighting::default();
            let relit = render_layers_then(&[], Some(&cloud), &relit_layers, scene, 0.6, 3, |d| {
                let job = LightBakeJob::new(d.device, d.renderer, d.splats, d.frame, &[0]);
                baked = job.finish(d.device, d.queue);
            });
            let Some(relit) = relit else {
                eprintln!("no GPU adapter; skipping");
                return;
            };
            let relit = pixel(&relit, 32, 32);
            assert_eq!(baked[48], 1.0);
            cloud.sh_dc[0] = [baked[0], baked[1], baked[2]];
            for c in 0..3 {
                for k in 1..16 {
                    cloud.sh_rest[c * 15 + k - 1] = baked[3 * k + c];
                }
            }
            let scene = Lighting::default();
            let shown = render_layers(&[], Some(&cloud), &unrelit_layers, scene, 0.6, 3);
            let unrelit = pixel(&shown.unwrap(), 32, 32);
            let diff = relit[..3]
                .iter()
                .zip(&unrelit[..3])
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            worst = worst.max(diff);
            report.push(format!(
                "thickness e^{log_thickness} at {degrees}°: relit {relit:?} baked {unrelit:?} (off by {diff})"
            ));
        }
    }
    eprintln!("{}", report.join("\n"));
    // Without sky occlusion the fit weighs both sides alike, and the
    // sun's edge between them costs a few percent.
    assert!(worst <= 10, "{}", report.join("\n"));
}
