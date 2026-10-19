//! The application icon, drawn from scratch at any size: a bell curve (a 1D
//! Gaussian) over a soft orange splat (a 2D one), on a rounded square in the
//! default theme's colours.
//!
//! The app uses [`rgba`] for its window icon; `examples/icon.rs` writes the
//! same drawing to `assets/icon.ico` (the Windows executable and the web
//! favicon). Change the drawing here and rerun that example.

/// Pixels per side of the window icon. Windows scales it for the title bar and
/// the taskbar; the executable's own icon comes from `assets/icon.ico`.
pub const WINDOW_ICON_SIZE: u32 = 64;

/// Samples per pixel along each axis (4 × 4 per pixel).
const SUPERSAMPLE: u32 = 4;

const CURVE: [u8; 3] = [64, 196, 220];
const SPLAT: [u8; 3] = [240, 140, 50];
const BACKGROUND_TOP: [u8; 3] = [30, 36, 50];
const BACKGROUND_BOTTOM: [u8; 3] = [12, 14, 20];

/// Unit-square layout (y down).
const MARGIN: f32 = 0.02;
const CORNER: f32 = 0.2;
const CURVE_X: (f32, f32) = (0.13, 0.87);
const BASELINE: f32 = 0.78;
const PEAK_HEIGHT: f32 = 0.54;
const CURVE_SIGMA: f32 = 0.12;
const PEN: f32 = 0.048;
const SPLAT_CENTER: [f32; 2] = [0.5, 0.58];
const SPLAT_SIGMA: [f32; 2] = [0.12, 0.13];

/// The icon as `size` × `size` RGBA8 pixels (sRGB, straight alpha).
pub fn rgba(size: u32) -> Vec<u8> {
    let drawing = Drawing::new(size);
    let n = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            // Average linear colour over the covered samples, and coverage.
            let mut sum = [0.0f32; 3];
            let mut covered = 0.0;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let p = [
                        (x as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) / size as f32,
                        (y as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) / size as f32,
                    ];
                    if let Some(c) = drawing.shade(p) {
                        for i in 0..3 {
                            sum[i] += c[i];
                        }
                        covered += 1.0;
                    }
                }
            }
            if covered == 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                out.extend(sum.map(|c| to_srgb(c / covered)));
                out.push((covered / n * 255.0).round() as u8);
            }
        }
    }
    out
}

struct Drawing {
    /// The curve as a polyline.
    points: Vec<[f32; 2]>,
    /// Half the pen width, at least ~0.75 px so small icons keep a solid line.
    half_pen: f32,
    /// Width of the pen's anti-aliased edge (the supersampling does the rest).
    edge: f32,
}

impl Drawing {
    fn new(size: u32) -> Self {
        let px = 1.0 / size as f32;
        let segments = 96;
        let points = (0..=segments)
            .map(|i| {
                let x = CURVE_X.0 + (CURVE_X.1 - CURVE_X.0) * i as f32 / segments as f32;
                [x, curve(x)]
            })
            .collect();
        Self {
            points,
            half_pen: (PEN / 2.0).max(0.75 * px),
            edge: 0.25 * px,
        }
    }

    /// Linear colour at `p`, or `None` outside the rounded square.
    fn shade(&self, p: [f32; 2]) -> Option<[f32; 3]> {
        if !in_rounded_square(p) {
            return None;
        }
        // Composited front to back like splats: colour += T·α·c, T *= 1 − α.
        let mut color = [0.0f32; 3];
        let mut transmittance = 1.0;
        let mut layer = |alpha: f32, srgb: [u8; 3]| {
            let c = srgb.map(to_linear);
            for i in 0..3 {
                color[i] += transmittance * alpha * c[i];
            }
            transmittance *= 1.0 - alpha;
        };

        let reach = self.half_pen + self.edge;
        let near_curve = p[0] > CURVE_X.0 - reach
            && p[0] < CURVE_X.1 + reach
            && p[1] > BASELINE - PEAK_HEIGHT - reach
            && p[1] < BASELINE + reach;
        if near_curve {
            let d = self
                .points
                .windows(2)
                .map(|w| segment_distance(p, w[0], w[1]))
                .fold(f32::MAX, f32::min);
            layer(
                (1.0 - (d - self.half_pen) / self.edge).clamp(0.0, 1.0),
                CURVE,
            );
        }

        let dx = (p[0] - SPLAT_CENTER[0]) / SPLAT_SIGMA[0];
        let dy = (p[1] - SPLAT_CENTER[1]) / SPLAT_SIGMA[1];
        layer((-0.5 * (dx * dx + dy * dy)).exp(), SPLAT);

        let t = p[1];
        let background = [0, 1, 2].map(|i| {
            to_linear(BACKGROUND_TOP[i]) * (1.0 - t) + to_linear(BACKGROUND_BOTTOM[i]) * t
        });
        layer(1.0, background.map(to_srgb));
        Some(color)
    }
}

/// The bell curve's height (y down) at `x`.
fn curve(x: f32) -> f32 {
    let u = (x - 0.5) / CURVE_SIGMA;
    BASELINE - PEAK_HEIGHT * (-0.5 * u * u).exp()
}

fn in_rounded_square(p: [f32; 2]) -> bool {
    let inner = 0.5 - MARGIN - CORNER;
    let qx = (p[0] - 0.5).abs() - inner;
    let qy = (p[1] - 0.5).abs() - inner;
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) <= CORNER
}

fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let ap = [p[0] - a[0], p[1] - a[1]];
    let t = ((ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1])).clamp(0.0, 1.0);
    (ap[0] - t * ab[0]).hypot(ap[1] - t * ab[1])
}

fn to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let v = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}
