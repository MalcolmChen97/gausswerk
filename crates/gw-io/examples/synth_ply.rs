//! Writes a synthetic 3DGS PLY for testing the viewer without a trained scene:
//! a sphere of flat splats colored by their normal, plus red/green/blue bars
//! along +X/+Y/+Z. The sphere has degree-3 SH data (only the linear terms set)
//! that makes it redder when the camera looks along +X.
//!
//! `cargo run -p gw-io --example synth_ply -- out.ply`

use std::io::Write as _;

const SH_C0: f32 = 0.282_094_8;

struct Splat {
    pos: [f32; 3],
    scale: [f32; 3],
    /// `[w, x, y, z]`
    rot: [f32; 4],
    rgb: [f32; 3],
    alpha: f32,
    /// Degree-1..3 SH coefficients in PLY order (channel-major: 15 red, 15 green, 15 blue).
    sh_rest: [f32; 45],
}

/// Quaternion rotating +Z onto unit vector `n`.
fn rotate_z_to(n: [f32; 3]) -> [f32; 4] {
    // Half-way vector trick: q = (1 + z·n, z × n), normalized.
    let w = 1.0 + n[2];
    if w < 1e-6 {
        return [0.0, 1.0, 0.0, 0.0];
    }
    let q = [w, -n[1], n[0], 0.0];
    let len = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    q.map(|v| v / len)
}

fn main() -> std::io::Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "synth.ply".into());
    let mut splats = Vec::new();

    // Fibonacci sphere: evenly spread points.
    let n = 100_000;
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    for i in 0..n {
        let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
        let r = (1.0 - y * y).sqrt();
        let theta = golden * i as f32;
        let normal = [r * theta.cos(), y, r * theta.sin()];
        splats.push(Splat {
            pos: normal,
            scale: [0.012, 0.012, 0.001],
            rot: rotate_z_to(normal),
            rgb: normal.map(|v| v * 0.5 + 0.5),
            alpha: 0.9,
            // Red channel, coefficient 3 (the -x term): red rises when looking along +X.
            sh_rest: std::array::from_fn(|i| if i == 2 { -1.0 } else { 0.0 }),
        });
    }

    // Axis bars made of elongated splats.
    for axis in 0..3 {
        for i in 0..60 {
            let mut pos = [0.0; 3];
            pos[axis] = 1.1 + i as f32 * 0.02;
            let mut scale = [0.01; 3];
            scale[axis] = 0.02;
            let mut rgb = [0.0; 3];
            rgb[axis] = 1.0;
            splats.push(Splat {
                pos,
                scale,
                rot: [1.0, 0.0, 0.0, 0.0],
                rgb,
                alpha: 1.0,
                sh_rest: [0.0; 45],
            });
        }
    }

    let mut out = std::io::BufWriter::new(std::fs::File::create(&path)?);
    write!(
        out,
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
        splats.len()
    )?;
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        writeln!(out, "property float {name}")?;
    }
    for i in 0..45 {
        writeln!(out, "property float f_rest_{i}")?;
    }
    writeln!(out, "end_header")?;
    for s in &splats {
        let dc = s.rgb.map(|c| (c - 0.5) / SH_C0);
        let opacity = (s.alpha / (1.0 - s.alpha).max(1e-6)).ln();
        let log_scale = s.scale.map(f32::ln);
        let values = s
            .pos
            .iter()
            .chain(&dc)
            .chain([&opacity])
            .chain(&log_scale)
            .chain(&s.rot)
            .chain(&s.sh_rest);
        for v in values {
            out.write_all(&v.to_le_bytes())?;
        }
    }
    out.flush()?;
    println!("wrote {} splats to {path}", splats.len());
    Ok(())
}
