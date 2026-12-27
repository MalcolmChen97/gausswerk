//! Opening a big scene: its splats reach the GPU over some frames.

use super::*;

/// A grid of a million and a half splats, more than two frames send.
fn big_grid() -> SplatCloud {
    let n = 1225;
    let mut cloud = SplatCloud::with_capacity(n * n, 0);
    for k in 0..n * n {
        let at = |i: usize| i as f32 / (n - 1) as f32 * 2.0 - 1.0;
        cloud.positions.push([at(k % n), at(k / n), 0.0]);
        cloud.scales.push([0.001f32.ln(); 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(3.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    cloud
}

#[test]
fn an_edit_while_the_splats_are_sent_isnt_lost() {
    let mut harness = or_skip!(harness_with(big_grid()));
    let app = harness.state_mut();
    assert!(!app.splats_sent(), "all sent in the first frame");
    // All along the scene: splats on the GPU already and those to come.
    let n = app.session.document().expect("open").splats().len() as u32;
    let every = |k: usize| (0..n).step_by(k).collect::<Vec<_>>();
    let hide = Edit::SetStates {
        splats: Splats::Indices(every(3)),
        change: gw_core::StateChange::Delete,
    };
    app.edit("Delete", hide);
    let painted = every(7);
    let red = Edit::SetSplats {
        values: gw_core::SplatValues {
            sh_dc: Some(vec![[2.0, 0.0, 0.0]; painted.len()]),
            ..Default::default()
        },
        splats: painted,
    };
    app.edit("Paint", red);
    app.sync_gpu();
    assert!(!app.splats_sent(), "the edit sent the rest");
    for _ in 0..10 {
        harness.step();
    }
    assert!(harness.state().splats_sent());
    let sent_in_parts = harness.render().expect("render");

    let app = harness.state_mut();
    gpu_sync::drop_gpu_copy(app.render_state.as_ref());
    app.synced = gpu_sync::Synced::default();
    app.sync_gpu();
    app.send_splats(true);
    assert!(app.splats_sent());
    harness.step();
    let sent_at_once = harness.render().expect("render");
    assert!(sent_in_parts == sent_at_once, "the pictures differ");
}
