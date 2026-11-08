//! Prints summary statistics of splat and mesh files, e.g. to compare two
//! exports of the same scene: `cargo run --release -p gw-io --example inspect -- a.ply b.spz`

use gw_core::bounds::robust_bounds;
use gw_core::mesh::MeshScene;

fn main() {
    for path in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        let data = std::fs::read(&path).expect("read file");
        let dir = std::path::Path::new(&path)
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let resolve = |rel: &str| std::fs::read(dir.join(rel)).ok();
        let imported = match gw_io::read_file(&path, &data, &resolve) {
            Ok(gw_io::Content::Splats(i)) => i,
            Ok(gw_io::Content::Mesh(scene)) => {
                println!("{path}  ({:.2?})", t.elapsed());
                print_mesh(&scene);
                continue;
            }
            Ok(gw_io::Content::Project(project)) => {
                println!("{path}  ({:.2?})", t.elapsed());
                let doc = &project.document;
                println!(
                    "  project      {} splats (SH rest {}), environment {:?}",
                    doc.splats().len(),
                    doc.splats().sh_rest_count,
                    project.environment.as_ref().map(|e| &e.name)
                );
                for (i, layer) in doc.layers().iter().enumerate() {
                    let splats = doc.layer_of().iter().filter(|&&l| l as usize == i).count();
                    println!(
                        "  layer {i}      {:?}{}: {}",
                        layer.name,
                        if layer.visible { "" } else { " (hidden)" },
                        match layer.mesh_scene() {
                            Some(scene) => format!("{} triangles", scene.stats().triangles),
                            None => format!("{splats} splats"),
                        }
                    );
                }
                continue;
            }
            Err(e) => {
                println!("{path}: {e}");
                continue;
            }
        };
        let c = &imported.cloud;
        let n = c.len() as f64;
        let mean = |f: &dyn Fn(usize) -> f64| (0..c.len()).map(f).sum::<f64>() / n;
        let (center, radius) = robust_bounds(&c.positions).unwrap_or_default();
        println!("{path}  ({:.2?})", t.elapsed());
        println!("  splats       {}", c.len());
        println!("  SH rest      {} per splat", c.sh_rest_count);
        println!("  antialiased  {}", imported.antialiased);
        println!("  center       {center:.3}   radius {radius:.3}");
        println!(
            "  mean dc      {:.3} {:.3} {:.3}",
            mean(&|i| c.sh_dc[i][0] as f64),
            mean(&|i| c.sh_dc[i][1] as f64),
            mean(&|i| c.sh_dc[i][2] as f64)
        );
        println!(
            "  mean alpha   {:.3}",
            mean(&|i| 1.0 / (1.0 + (-c.opacities[i] as f64).exp()))
        );
        println!(
            "  mean log s   {:.3}",
            mean(&|i| c.scales[i].iter().map(|&v| v as f64).sum::<f64>() / 3.0)
        );
        // SPZ can only store log scales in [-10, 6]: this compares like with like.
        println!(
            "  ... clamped  {:.3}",
            mean(&|i| c.scales[i]
                .iter()
                .map(|&v| (v as f64).clamp(-10.0, 5.94))
                .sum::<f64>()
                / 3.0)
        );
        let up = mean(&|i| {
            // Mean |rotation axis-angle| is a cheap sanity check of quaternions.
            let [w, ..] = c.rotations[i];
            2.0 * (w.abs().min(1.0) as f64).acos()
        });
        println!("  mean angle   {up:.3} rad");
    }
}

fn print_mesh(scene: &MeshScene) {
    let stats = scene.stats();
    println!("  nodes        {}", scene.nodes.len());
    println!("  meshes       {}", stats.meshes);
    println!("  triangles    {}", stats.triangles);
    println!("  vertices     {}", stats.vertices);
    if let Some((min, max)) = scene.bounds(glam::Mat4::IDENTITY) {
        println!("  bounds       {min:.3} .. {max:.3}");
    }
    let mut seen = std::collections::HashSet::new();
    for mesh in scene.nodes.iter().filter_map(|n| n.mesh.as_ref()) {
        for p in &mesh.primitives {
            let m = &p.material;
            if !seen.insert(m.id) {
                continue;
            }
            let textures: Vec<String> = m
                .textures()
                .map(|(t, _)| format!("{}×{}", t.texture.width, t.texture.height))
                .collect();
            println!(
                "  material     {:?}: base {:?}, metallic {}, roughness {}, {:?}, textures [{}]",
                m.name,
                m.base_color,
                m.metallic,
                m.roughness,
                m.alpha_mode,
                textures.join(", ")
            );
        }
    }
}
