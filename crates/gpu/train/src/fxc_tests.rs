//! Every shader the trainer builds, through DX12's FXC compiler
//! (`gw_gpu::testing::fxc` says why).

#[test]
fn every_shader_builds_with_fxc() {
    gw_gpu::testing::fxc::assert_builds(&[
        ("train", include_str!("train.wgsl").into()),
        ("splat train views", include_str!("splat_views.wgsl").into()),
    ]);
}
