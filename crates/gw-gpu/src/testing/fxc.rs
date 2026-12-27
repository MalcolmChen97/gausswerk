//! Every shader through DX12's FXC compiler, on the CPU.
//!
//! Without `dxcompiler.dll` next to the exe, wgpu's DX12 backend compiles
//! shaders with FXC (`d3dcompiler_47.dll`, part of Windows). FXC refuses some
//! HLSL that DXC, Vulkan and WebGPU accept: a dynamically indexed array inside
//! a struct can't be written (error X3500), and a shader that does doesn't
//! build on DX12. GPU tests usually run on Vulkan, so this translates each
//! entry point to HLSL with naga, as wgpu does, and compiles it with FXC.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use naga::back::hlsl;
use rayon::prelude::*;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_SKIP_OPTIMIZATION, D3DCompile};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::core::PCSTR;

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

/// The file that marks `source`'s `entry` as compiled for `target`, by
/// their hash: the same HLSL compiles the same, so a later run skips it.
/// FXC takes seconds over the larger shaders, and most runs change none.
fn passed_marker(source: &str, entry: &str, target: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    (source, entry, target).hash(&mut hasher);
    let name = format!("{:016x}", hasher.finish());
    std::env::temp_dir().join("gausswerk-fxc-passed").join(name)
}

/// Checks every shader of `modules` (`(name, source)`), and panics with what's
/// wrong: a crate's test of all the modules it builds. See [`failing`] and
/// [`mixing_primitive_index`].
pub fn assert_builds(modules: &[(&str, String)]) {
    let mut failures = failing(modules);
    failures.extend(mixing_primitive_index(modules));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The entry points FXC refuses, at shader model 5.1, the highest it compiles
/// and what wgpu asks of it.
fn failing(modules: &[(&str, String)]) -> Vec<String> {
    // Each entry point as HLSL, with its label, entry name and FXC target.
    let mut entries = Vec::new();
    for (name, source) in modules {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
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
            entries.push((
                format!("{name} {}", entry.name),
                hlsl_source,
                hlsl_entry.clone(),
                format!("{stage}_5_1"),
            ));
        }
    }
    // `D3DCompile` is thread-safe: the entry points compile side by side.
    entries
        .par_iter()
        .filter_map(|(label, source, entry, target)| {
            let marker = passed_marker(source, entry, target);
            if marker.exists() {
                return None;
            }
            match fxc(source, entry, target) {
                Ok(()) => {
                    // Not marking it only costs the next run the time.
                    let _ = std::fs::create_dir_all(marker.parent().unwrap());
                    let _ = std::fs::write(&marker, "");
                    None
                }
                Err(e) => Some(format!("{label}: {e}")),
            }
        })
        .collect()
}

/// The fragment shaders D3D12 won't make a pipeline of. It refuses one whose fragment shader takes both
/// `@builtin(primitive_index)` and `@builtin(position)` (E_INVALIDARG when the
/// pipeline is made, though both stages compile): naga's HLSL puts
/// `SV_PrimitiveID` before `SV_Position` in the pixel shader's input, off the
/// vertex shader's layout. `highlight_mask.wgsl` leaves the position out.
fn mixing_primitive_index(modules: &[(&str, String)]) -> Vec<String> {
    use naga::{Binding, BuiltIn, TypeInner};
    let mut failures = Vec::new();
    for (name, source) in modules {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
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
                failures.push(format!(
                    "{name} {}: takes the primitive index and the position",
                    entry.name
                ));
            }
        }
    }
    failures
}
