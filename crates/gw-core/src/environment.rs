//! Environment maps: HDR panoramas (HDRIs) that light meshes and can be
//! shown as the background.

use crate::mesh::Id;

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

    /// Halves the size until the width is at most `max_width`, averaging
    /// 2×2 blocks (for GPUs whose texture size limit is smaller).
    pub fn downsampled_to(mut self, max_width: u32) -> Self {
        while self.width > max_width && self.height > 1 {
            let (w, h) = (self.width / 2, self.height / 2);
            let src = |x: u32, y: u32| self.pixels[(y * self.width + x) as usize];
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut sum = [0.0; 3];
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let p = src(2 * x + dx, 2 * y + dy);
                        for c in 0..3 {
                            sum[c] += p[c] * 0.25;
                        }
                    }
                    pixels.push(sum);
                }
            }
            self.width = w;
            self.height = h;
            self.pixels = pixels;
        }
        self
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
