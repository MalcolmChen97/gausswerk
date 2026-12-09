//! Every shader through DX12's FXC compiler, on the CPU.
//!
//! Without `dxcompiler.dll` next to the exe, wgpu's DX12 backend compiles
//! shaders with FXC (`d3dcompiler_47.dll`, part of Windows). FXC refuses some
//! HLSL that DXC, Vulkan and WebGPU accept: a dynamically indexed array inside
//! a struct can't be written (error X3500), and a shader that does doesn't
//! build on DX12. GPU tests usually run on Vulkan, so this translates each
//! entry point to HLSL with naga, as wgpu does, and compiles it with FXC.

use naga::back::hlsl;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_SKIP_OPTIMIZATION, D3DCompile};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::core::PCSTR;

/// The modules the renderer builds, as `(name, source)`.
fn modules() -> Vec<(&'static str, String)> {
    let project = include_str!("project.wgsl");
    let lighting = [
        include_str!("scene/frame.wgsl"),
        include_str!("scene/material.wgsl"),
        include_str!("scene/pbr.wgsl"),
    ]
    .concat();
    let tonemap = include_str!("scene/tonemap.wgsl");
    let filter = |kind| {
        let source = "fn keep(i: u32) -> bool { return splat_selected(i); }
            fn value(i: u32) -> f32 { return splat_opacity(i); }
            fn color(i: u32) -> vec4<f32> { return vec4<f32>(splat_color(i), 1.0); }";
        crate::filter::assemble(kind, source)
    };
    vec![
        (
            "splat",
            [project, tonemap, include_str!("splat.wgsl")].concat(),
        ),
        (
            "bake_light",
            [
                project,
                tonemap,
                include_str!("splat.wgsl"),
                include_str!("bake_light.wgsl"),
            ]
            .concat(),
        ),
        (
            "attributes",
            [project, include_str!("attributes.wgsl")].concat(),
        ),
        ("pick", [project, include_str!("pick.wgsl")].concat()),
        ("select", [project, include_str!("select.wgsl")].concat()),
        ("sky", [project, include_str!("sky.wgsl")].concat()),
        (
            "sky_light",
            [project, include_str!("sky_light.wgsl")].concat(),
        ),
        ("filter keep", filter(crate::filter::Kind::Keep)),
        ("filter value", filter(crate::filter::Kind::Value)),
        ("filter color", filter(crate::filter::Kind::Color)),
        ("radix_sort", include_str!("radix_sort.wgsl").into()),
        ("grid", include_str!("grid.wgsl").into()),
        ("mesh", lighting.clone() + include_str!("scene/mesh.wgsl")),
        (
            "highlight mask",
            format!(
                "enable primitive_index;\n{lighting}{}{}",
                include_str!("scene/mesh.wgsl"),
                include_str!("scene/highlight_mask.wgsl")
            ),
        ),
        ("bake", crate::scene::bake_shader_source()),
        ("bake view", crate::scene::view_shader_source()),
        ("train", include_str!("train/train.wgsl").into()),
        (
            "splat train views",
            include_str!("train/splat_views.wgsl").into(),
        ),
        (
            "background",
            [
                include_str!("scene/frame.wgsl"),
                include_str!("scene/background.wgsl"),
            ]
            .concat(),
        ),
        ("post", [tonemap, include_str!("scene/post.wgsl")].concat()),
        ("shadow", include_str!("scene/shadow.wgsl").into()),
        (
            "shadow masked",
            [
                include_str!("scene/material.wgsl"),
                include_str!("scene/shadow_masked.wgsl"),
            ]
            .concat(),
        ),
        ("prefilter", include_str!("scene/prefilter.wgsl").into()),
        ("face_ids", include_str!("scene/face_ids.wgsl").into()),
        ("geometry", include_str!("scene/geometry.wgsl").into()),
        ("mipmap", include_str!("scene/mipmap.wgsl").into()),
        ("sky_merge", include_str!("scene/sky_merge.wgsl").into()),
        ("target", include_str!("target.wgsl").into()),
    ]
}

/// Compiles `source`'s entry point `entry` for `target` (e.g. `cs_5_1`) with
/// FXC; the error is FXC's message.
fn fxc(source: &str, entry: &str, target: &str) -> Result<(), String> {
    let entry = std::ffi::CString::new(entry).unwrap();
    let target = std::ffi::CString::new(target).unwrap();
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source pointer and length describe a live `&str`, the
    // C strings outlive the call, and the out-pointers point at `Option`s,
    // which FXC fills with blobs it hands over (dropping them releases them).
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(target.as_ptr().cast()),
            // Optimizing takes ~4x as long; X3500 and its like come first.
            D3DCOMPILE_SKIP_OPTIMIZATION,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    result.map_err(|e| match errors {
        // SAFETY: the blob holds `GetBufferSize` bytes of text at `GetBufferPointer`.
        Some(blob) => unsafe {
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .to_owned()
        },
        None => e.to_string(),
    })
}

/// Shader model 5.1, the highest FXC compiles and what wgpu asks of it.
#[test]
fn every_shader_builds_with_fxc() {
    let mut failures = Vec::new();
    for (name, source) in modules() {
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        for entry in &module.entry_points {
            // Overrides (`geometry.wgsl`'s) take their defaults.
            let (module, info) = naga::back::pipeline_constants::process_overrides(
                &module,
                &info,
                Some((entry.stage, &entry.name)),
                &Default::default(),
            )
            .unwrap();
            let options = hlsl::Options {
                shader_model: hlsl::ShaderModel::V5_1,
                ..Default::default()
            };
            let pipeline = hlsl::PipelineOptions {
                entry_point: Some((entry.stage, entry.name.clone())),
            };
            let mut hlsl_source = String::new();
            let reflection = hlsl::Writer::new(&mut hlsl_source, &options, &pipeline)
                .write(&module, &info, None)
                .unwrap_or_else(|e| panic!("{name} {}: {e}", entry.name));
            let hlsl_entry = reflection.entry_point_names[0]
                .as_ref()
                .unwrap_or_else(|e| panic!("{name} {}: {e}", entry.name));
            let stage = match entry.stage {
                naga::ShaderStage::Vertex => "vs",
                naga::ShaderStage::Fragment => "ps",
                naga::ShaderStage::Compute => "cs",
                other => panic!("{name} {}: no FXC target for {other:?}", entry.name),
            };
            if let Err(e) = fxc(&hlsl_source, hlsl_entry, &format!("{stage}_5_1")) {
                failures.push(format!("{name} {}: {e}", entry.name));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// D3D12 refuses a pipeline whose fragment shader takes both
/// `@builtin(primitive_index)` and `@builtin(position)` (E_INVALIDARG when the
/// pipeline is made, though both stages compile): naga's HLSL puts
/// `SV_PrimitiveID` before `SV_Position` in the pixel shader's input, off the
/// vertex shader's layout. `highlight_mask.wgsl` leaves the position out.
#[test]
fn no_fragment_shader_takes_primitive_index_with_position() {
    use naga::{Binding, BuiltIn, TypeInner};
    let mut failures = Vec::new();
    for (name, source) in modules() {
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&source)));
        for entry in &module.entry_points {
            if entry.stage != naga::ShaderStage::Fragment {
                continue;
            }
            // Its inputs' bindings, struct members included.
            let bindings: Vec<&Binding> = entry
                .function
                .arguments
                .iter()
                .flat_map(|arg| match &module.types[arg.ty].inner {
                    TypeInner::Struct { members, .. } => {
                        members.iter().filter_map(|m| m.binding.as_ref()).collect()
                    }
                    _ => arg.binding.iter().collect::<Vec<_>>(),
                })
                .collect();
            let takes = |wanted: fn(&BuiltIn) -> bool| {
                bindings
                    .iter()
                    .any(|b| matches!(b, Binding::BuiltIn(builtin) if wanted(builtin)))
            };
            if takes(|b| matches!(b, BuiltIn::PrimitiveIndex))
                && takes(|b| matches!(b, BuiltIn::Position { .. }))
            {
                failures.push(format!("{name} {}", entry.name));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
