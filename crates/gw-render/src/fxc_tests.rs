//! Every shader the renderer builds, through DX12's FXC compiler
//! (`gw_gpu::testing::fxc` says why).

/// The modules the renderer builds, as `(name, source)`.
fn modules() -> Vec<(&'static str, String)> {
    let filter = |kind| {
        let source = "fn keep(i: u32) -> bool { return splat_selected(i); }
            fn value(i: u32) -> f32 { return splat_opacity(i); }
            fn color(i: u32) -> vec4<f32> { return vec4<f32>(splat_color(i), 1.0); }";
        crate::filter::assemble(kind, source)
    };
    vec![
        ("splat", crate::splat::SOURCE.into()),
        ("bake_light", crate::splat::bake_light::SOURCE.into()),
        ("attributes", crate::attributes::SOURCE.into()),
        ("pick", crate::pick::SOURCE.into()),
        ("select", crate::selection::SOURCE.into()),
        ("blend", crate::blend::SOURCE.into()),
        ("stamp", crate::stamp::SOURCE.into()),
        (
            "contact_shadows",
            crate::splat::contact_shadows::SOURCE.into(),
        ),
        ("sky_light", crate::splat::sky_light::SOURCE.into()),
        ("filter keep", filter(crate::filter::Kind::Keep)),
        ("filter value", filter(crate::filter::Kind::Value)),
        ("filter color", filter(crate::filter::Kind::Color)),
        ("grid", include_str!("grid.wgsl").into()),
        ("mesh", crate::scene::mesh_shader_source()),
        ("highlight mask", crate::scene::highlight::mask_source()),
        ("bake", crate::scene::bake_shader_source()),
        ("bake view", crate::scene::view_shader_source()),
        ("train", include_str!("train/train.wgsl").into()),
        (
            "splat train views",
            include_str!("train/splat_views.wgsl").into(),
        ),
        ("background", crate::scene::BACKGROUND_SOURCE.into()),
        ("post", crate::scene::POST_SOURCE.into()),
        ("shadow", include_str!("scene/shadow.wgsl").into()),
        ("shadow masked", crate::scene::SHADOW_MASKED_SOURCE.into()),
        ("prefilter", include_str!("scene/prefilter.wgsl").into()),
        ("face_ids", include_str!("scene/face_ids.wgsl").into()),
        ("geometry", include_str!("scene/geometry.wgsl").into()),
        ("mipmap", include_str!("scene/mipmap.wgsl").into()),
        ("sky_merge", include_str!("scene/sky_merge.wgsl").into()),
        ("target", include_str!("target.wgsl").into()),
    ]
}

#[test]
fn every_shader_builds_with_fxc() {
    gw_gpu::testing::fxc::assert_builds(&modules());
}
