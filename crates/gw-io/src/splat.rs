//! The `.splat` format (from antimatter15's web viewer): 32 bytes per splat,
//! no header, no view-dependent color. Same axes as 3DGS PLY files.
//!
//! Layout per splat: position (3 × f32), scale (3 × f32, linear), color
//! (RGBA u8, alpha = opacity), rotation (4 × u8 quaternion w, x, y, z mapped
//! from [-1, 1] to [0, 255]).

use std::io::Write;

use gw_core::SplatCloud;

use crate::IoError;

const SH_C0: f32 = 0.282_094_8;
const STRIDE: usize = 32;

pub fn read_splat(data: &[u8]) -> Result<SplatCloud, IoError> {
    if !data.len().is_multiple_of(STRIDE) {
        return Err(IoError::Invalid(format!(
            "size {} is not a multiple of {STRIDE} bytes",
            data.len()
        )));
    }
    let n = data.len() / STRIDE;
    let mut cloud = SplatCloud::with_capacity(n, 0);
    for record in data.as_chunks::<STRIDE>().0 {
        let f = |k: usize| f32::from_le_bytes(record[k * 4..k * 4 + 4].try_into().unwrap());
        cloud.positions.push([f(0), f(1), f(2)]);
        cloud
            .scales
            .push([f(3), f(4), f(5)].map(|s| s.max(1e-12).ln()));
        let rgba = &record[24..28];
        cloud
            .sh_dc
            .push([0, 1, 2].map(|k| (rgba[k] as f32 / 255.0 - 0.5) / SH_C0));
        let alpha = (rgba[3] as f32 / 255.0).clamp(1e-6, 1.0 - 1e-6);
        cloud.opacities.push((alpha / (1.0 - alpha)).ln());
        let q = &record[28..32];
        let [w, x, y, z] = [0, 1, 2, 3].map(|k| (q[k] as f32 - 128.0) / 128.0);
        let len = (w * w + x * x + y * y + z * z).sqrt().max(1e-12);
        cloud.rotations.push([w / len, x / len, y / len, z / len]);
    }
    Ok(cloud)
}

pub fn write_splat(cloud: &SplatCloud, out: &mut impl Write) -> Result<(), IoError> {
    let byte = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let mut buf = Vec::with_capacity(cloud.len() * STRIDE);
    for i in 0..cloud.len() {
        for v in cloud.positions[i] {
            buf.extend(v.to_le_bytes());
        }
        for v in cloud.scales[i] {
            buf.extend(v.exp().to_le_bytes());
        }
        for v in cloud.sh_dc[i] {
            buf.push(byte(0.5 + SH_C0 * v));
        }
        buf.push(byte(1.0 / (1.0 + (-cloud.opacities[i]).exp())));
        let [w, x, y, z] = cloud.rotations[i];
        let len = (w * w + x * x + y * y + z * z).sqrt().max(1e-12);
        for v in [w, x, y, z] {
            buf.push((v / len * 128.0 + 128.0).round().clamp(0.0, 255.0) as u8);
        }
    }
    out.write_all(&buf)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_then_read() {
        let mut cloud = SplatCloud::with_capacity(1, 0);
        cloud.positions.push([1.0, -2.0, 3.5]);
        cloud.scales.push([-2.0, -3.0, -1.0]);
        cloud.rotations.push([0.8, 0.6, 0.0, 0.0]);
        cloud.opacities.push(0.5);
        cloud.sh_dc.push([0.2, -0.4, 0.9]);
        let mut bytes = Vec::new();
        write_splat(&cloud, &mut bytes).unwrap();
        assert_eq!(bytes.len(), 32);
        let back = read_splat(&bytes).unwrap();
        assert_eq!(back.positions, cloud.positions);
        for k in 0..3 {
            assert!((back.scales[0][k] - cloud.scales[0][k]).abs() < 1e-5);
            assert!((back.sh_dc[0][k] - cloud.sh_dc[0][k]).abs() < 0.02);
        }
        assert!((back.opacities[0] - 0.5).abs() < 0.02);
        assert!((back.rotations[0][0] - 0.8).abs() < 0.01);
    }
}
