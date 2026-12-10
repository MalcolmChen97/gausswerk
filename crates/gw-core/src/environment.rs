//! Environment maps: HDR panoramas (HDRIs) that light meshes and can be
//! shown as the background.

use crate::mesh::Id;

/// How HDR colors (meshes, relit splats) are mapped to the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToneMapping {
    /// Khronos PBR Neutral: base colors stay true, highlights roll off. The
    /// default: it's the identity below ~0.76, so meshes match the splats
    /// next to them, which aren't tone-mapped unless relit.
    #[default]
    Neutral,
    /// Filmic ACES curve: more contrast, saturated colors shift.
    Aces,
    /// Clamp only.
    None,
}

impl ToneMapping {
    pub const ALL: [Self; 3] = [Self::Neutral, Self::Aces, Self::None];

    pub fn label(self) -> &'static str {
        match self {
            Self::Neutral => "PBR Neutral",
            Self::Aces => "ACES",
            Self::None => "None",
        }
    }
}

/// A linear-light RGB image in equirectangular projection: x is the
/// longitude (left edge = −180°), y the latitude from straight up (top row)
/// to straight down.
pub struct HdrImage {
    pub id: Id,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// `width * height` pixels, rows top to bottom.
    pub pixels: Vec<[f32; 3]>,
}

impl HdrImage {
    pub fn new(name: impl Into<String>, width: u32, height: u32, pixels: Vec<[f32; 3]>) -> Self {
        assert_eq!(pixels.len(), width as usize * height as usize);
        Self {
            id: Id::new(),
            name: name.into(),
            width,
            height,
            pixels,
        }
    }

    /// Azimuth and elevation (degrees) of the brightest spot (usually the
    /// sun): azimuth 0 is the map's center, elevation 90 straight up.
    /// Averaged over small blocks so single hot pixels don't win.
    pub fn brightest_direction(&self) -> (f32, f32) {
        let block = (self.width / 128).max(1);
        let (w, h) = (self.width / block, self.height / block);
        let mut best = (0.0f32, 0, 0);
        for by in 0..h {
            for bx in 0..w {
                let mut sum = 0.0;
                for y in by * block..(by + 1) * block {
                    for x in bx * block..(bx + 1) * block {
                        let [r, g, b] = self.pixels[(y * self.width + x) as usize];
                        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    }
                }
                if sum > best.0 {
                    best = (sum, bx, by);
                }
            }
        }
        let u = (best.1 as f32 + 0.5) / w.max(1) as f32;
        let v = (best.2 as f32 + 0.5) / h.max(1) as f32;
        ((u - 0.5) * 360.0, 90.0 - v * 180.0)
    }

    /// The image towards unit direction `dir` (+Y up, the center looking
    /// down -Z, as the renderer maps it), interpolated bilinearly.
    pub fn sample(&self, dir: glam::Vec3) -> glam::Vec3 {
        use glam::Vec3;
        let d = dir.normalize_or(Vec3::Y);
        let u = 0.5 + d.x.atan2(-d.z) / std::f32::consts::TAU;
        let v = d.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
        let (w, h) = (self.width as f32, self.height as f32);
        let (px, py) = (u * w - 0.5, (v * h - 0.5).clamp(0.0, h - 1.0));
        let (x0, y0) = (px.floor(), py.floor());
        let (fx, fy) = (px - x0, py - y0);
        let at = |x: f32, y: f32| {
            // Longitude wraps around; latitude is clamped.
            let x = (x as i64).rem_euclid(i64::from(self.width)) as u32;
            let y = (y.max(0.0) as u32).min(self.height - 1);
            Vec3::from(self.pixels[(y * self.width + x) as usize])
        };
        at(x0, y0) * (1.0 - fx) * (1.0 - fy)
            + at(x0 + 1.0, y0) * fx * (1.0 - fy)
            + at(x0, y0 + 1.0) * (1.0 - fx) * fy
            + at(x0 + 1.0, y0 + 1.0) * fx * fy
    }

    /// Halves the size until the width is at most `max_width`, averaging
    /// 2×2 blocks (for GPUs whose texture size limit is smaller).
    pub fn downsampled_to(mut self, max_width: u32) -> Self {
        while self.width > max_width && self.height > 1 {
            let (w, h) = (self.width / 2, self.height / 2);
            let src = |x: u32, y: u32| self.pixels[(y * self.width + x) as usize];
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut sum = glam::Vec3::ZERO;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        sum += glam::Vec3::from(src(2 * x + dx, 2 * y + dy)) * 0.25;
                    }
                    pixels.push(sum.into());
                }
            }
            self.width = w;
            self.height = h;
            self.pixels = pixels;
        }
        self
    }
}

/// The same map when the id is: an image keeps its id through
/// [`HdrImage::downsampled_to`], and the renderer and the document tell maps
/// apart by it, so comparing pixels would only cost time.
impl PartialEq for HdrImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl std::fmt::Debug for HdrImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HdrImage({:?}, {}×{})",
            self.name, self.width, self.height
        )
    }
}

/// A neutral studio-like sky, used until an environment map is loaded: a
/// bright zenith, a soft horizon and a darker floor.
pub fn default_sky() -> HdrImage {
    let (w, h) = (256u32, 128u32);
    let zenith = glam::Vec3::new(0.62, 0.72, 0.9);
    let horizon = glam::Vec3::new(1.0, 0.98, 0.95);
    let ground = glam::Vec3::new(0.22, 0.2, 0.18);
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        // Height of the direction: 1 straight up, -1 straight down.
        let up = (std::f32::consts::PI * (y as f32 + 0.5) / h as f32).cos();
        let c = if up >= 0.0 {
            horizon.lerp(zenith, up.powf(0.6))
        } else {
            // A quick blend across the horizon, then the floor.
            horizon.lerp(ground, (-up * 6.0).min(1.0))
        };
        for _ in 0..w {
            pixels.push(c.to_array());
        }
    }
    HdrImage::new("Default sky", w, h, pixels)
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;

    #[test]
    fn downsampling_averages_two_by_two_blocks() {
        // 4 × 2 pixels: each 2 × 2 half becomes its mean.
        let pixels = [1.0, 2.0, 5.0, 6.0, 3.0, 4.0, 7.0, 8.0]
            .map(|v| [v, 2.0 * v, 0.0])
            .to_vec();
        let image = HdrImage::new("test", 4, 2, pixels).downsampled_to(2);
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixels, [[2.5, 5.0, 0.0], [6.5, 13.0, 0.0]]);
    }

    #[test]
    fn equirect_sampling_matches_the_shader_layout() {
        // An image whose top half is red and bottom half blue: up is red,
        // down is blue, whichever way you turn.
        let (w, h) = (16u32, 8u32);
        let pixels = (0..w * h)
            .map(|i| {
                if i / w < h / 2 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 0.0, 1.0]
                }
            })
            .collect();
        let image = HdrImage::new("halves", w, h, pixels);
        assert_eq!(image.sample(Vec3::Y), Vec3::X);
        assert_eq!(image.sample(Vec3::NEG_Y), Vec3::Z);
        // The center column looks down -Z.
        let mut pixels = vec![[0.0; 3]; (w * h) as usize];
        for y in 0..h {
            pixels[(y * w + w / 2) as usize] = [1.0; 3];
            pixels[(y * w + w / 2 - 1) as usize] = [1.0; 3];
        }
        let image = HdrImage::new("stripe", w, h, pixels);
        assert!(image.sample(Vec3::NEG_Z).x > 0.99);
        assert!(image.sample(Vec3::Z).x < 0.01);
    }
}
