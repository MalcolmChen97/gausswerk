//! Every shader the bakes build, through DX12's FXC compiler
//! (`gw_gpu::testing::fxc` says why).

#[test]
fn every_shader_builds_with_fxc() {
    gw_gpu::testing::fxc::assert_builds(&[
        ("mesh bake", crate::mesh::shader_source()),
        ("mesh bake view", crate::mesh::view_shader_source()),
        ("light bake", crate::light::shader_source()),
    ]);
}
