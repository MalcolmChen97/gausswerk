//! Every shader the paint previews build, through DX12's FXC compiler
//! (`gw_gpu::testing::fxc` says why).

#[test]
fn every_shader_builds_with_fxc() {
    gw_gpu::testing::fxc::assert_builds(&[
        ("blend", crate::blend::source()),
        ("stamp", crate::stamp::source()),
    ]);
}
