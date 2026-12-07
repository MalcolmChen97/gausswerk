//! The application icon, drawn from scratch at any size: a ball of Gaussian
//! splats on a rounded navy square, lit warm from the upper left with a teal
//! rim light on the right.
//!
//! There are two drawings of the ball. [`Detail::Fine`], hundreds of small
//! splats, is for 48 px and up. [`Detail::Coarse`], a bigger ball of about 25
//! larger splats, is for 32 px and below, so the splats still show in a
//! browser tab, a title bar or the taskbar.
//!
//! The welcome screen shows [`ball_rgba`], the ball alone, without its square.
//!
//! The app uses [`window_rgba`] for its window icon; `examples/icon.rs` writes
//! [`rgba`] in every size to `assets/icon.ico` (the Windows executable and the
//! web favicon). Change the drawing here and rerun that example.

/// Pixels per side of the window icon. Windows scales it down for the title
/// bar and the taskbar; the executable's own icon comes from `assets/icon.ico`.
#[cfg(not(target_arch = "wasm32"))]
pub const WINDOW_ICON_SIZE: u32 = 64;

/// The size Windows shows the window icon at: the title bar (16–20 px) and
/// the taskbar (24 px at 100 % scaling). It picks the window icon's drawing.
#[cfg(not(target_arch = "wasm32"))]
const WINDOW_ICON_SHOWN_AT: u32 = 24;

/// The largest size drawn with [`Detail::Coarse`].
const COARSE_UP_TO: u32 = 32;

/// Samples per pixel along each axis (4 × 4 per pixel).
const SUPERSAMPLE: u32 = 4;

const BACKGROUND_TOP: [u8; 3] = [0x28, 0x37, 0x5E];
const BACKGROUND_BOTTOM: [u8; 3] = [0x17, 0x20, 0x39];

/// Splat colours, from the lit side to the shadow side, then the rim light.
const PALETTE: [[u8; 3]; 6] = [
    [0xFF, 0xE3, 0xA0],
    [0xFF, 0xB2, 0x5A],
    [0xFF, 0x7A, 0x3D],
    [0xE0, 0x50, 0x7A],
    [0x6A, 0x4F, 0xB0],
    [0x3F, 0xD6, 0xCF],
];
const RIM: usize = 5;

/// Towards the light (x right, y down, z towards the viewer); normalised on use.
const LIGHT: [f32; 3] = [-0.5, -0.6, 0.62];

/// Unit-square layout (y down).
const MARGIN: f32 = 4.0 / 256.0;
const CORNER: f32 = 62.0 / 256.0;

/// How much of the ball is drawn: see the module documentation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Detail {
    Fine,
    Coarse,
}

impl Detail {
    /// The drawing for an icon of `size` pixels.
    pub fn for_size(size: u32) -> Self {
        if size <= COARSE_UP_TO {
            Self::Coarse
        } else {
            Self::Fine
        }
    }
}

/// The icon as `size` × `size` RGBA8 pixels (sRGB, straight alpha), in the
/// drawing that suits that size.
#[allow(
    dead_code,
    reason = "examples/icon.rs writes it to assets/icon.ico; the app draws only its window icon"
)]
pub fn rgba(size: u32) -> Vec<u8> {
    draw(size, Detail::for_size(size))
}

/// The window icon: handed over at [`WINDOW_ICON_SIZE`], in the drawing for
/// the size Windows shows it at.
#[cfg(not(target_arch = "wasm32"))]
pub fn window_rgba() -> Vec<u8> {
    draw(WINDOW_ICON_SIZE, Detail::for_size(WINDOW_ICON_SHOWN_AT))
}

/// How much of the icon's side the fine ball spans, splats and all: about.
const BALL_SHARE: f32 = 0.7;

/// The fine ball alone, on nothing, about `size` pixels across: its width
/// and height, and its RGBA8 pixels (sRGB, straight alpha), cut to the
/// ball.
pub fn ball_rgba(size: u32) -> ([usize; 2], Vec<u8>) {
    let side = (size as f32 / BALL_SHARE).ceil() as u32;
    let pixels = draw_on(side, Detail::Fine, Backdrop::None);
    crop_to_drawn(side as usize, &pixels)
}

/// What the splats are drawn on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Backdrop {
    /// The navy rounded square, which the splats are clipped to.
    Square,
    /// Nothing: what the splats don't cover is clear.
    None,
}

/// The icon in the given drawing as `size` × `size` RGBA8 pixels.
pub fn draw(size: u32, detail: Detail) -> Vec<u8> {
    draw_on(size, detail, Backdrop::Square)
}

fn draw_on(size: u32, detail: Detail, backdrop: Backdrop) -> Vec<u8> {
    let n = (size * SUPERSAMPLE) as usize;
    let to_unit = 1.0 / n as f32;

    // Per sample: an sRGB colour (0–1) premultiplied by its alpha, which is
    // the alpha's last. `None` outside the rounded square: nothing is drawn
    // there. The square is opaque, with its gradient.
    let mut canvas: Vec<Option<[f32; 4]>> = (0..n * n)
        .map(|i| {
            let p = [
                ((i % n) as f32 + 0.5) * to_unit,
                ((i / n) as f32 + 0.5) * to_unit,
            ];
            match backdrop {
                Backdrop::None => Some([0.0; 4]),
                Backdrop::Square => in_rounded_square(p).then(|| {
                    let t = ((p[1] - MARGIN) / (1.0 - 2.0 * MARGIN)).clamp(0.0, 1.0);
                    let [r, g, b] = [0, 1, 2].map(|c| {
                        (BACKGROUND_TOP[c] as f32 * (1.0 - t) + BACKGROUND_BOTTOM[c] as f32 * t)
                            / 255.0
                    });
                    [r, g, b, 1.0]
                }),
            }
        })
        .collect();

    // Splats painted back to front, blended like an SVG or a browser does
    // (in sRGB), and clipped to the rounded square if there is one.
    for splat in splats(detail) {
        let color = PALETTE[splat.color].map(|c| c as f32 / 255.0);
        let (sin, cos) = splat.angle.sin_cos();
        let reach = splat.reach * splat.sigma[0].max(splat.sigma[1]);
        let lo = |v: f32| (((v - reach) / to_unit).floor().max(0.0)) as usize;
        let hi = |v: f32| (((v + reach) / to_unit).ceil().max(0.0) as usize).min(n);
        for y in lo(splat.center[1])..hi(splat.center[1]) {
            for x in lo(splat.center[0])..hi(splat.center[0]) {
                let Some(pixel) = canvas[y * n + x].as_mut() else {
                    continue;
                };
                let dx = (x as f32 + 0.5) * to_unit - splat.center[0];
                let dy = (y as f32 + 0.5) * to_unit - splat.center[1];
                // In the splat's own axes, in standard deviations.
                let u = (dx * cos + dy * sin) / splat.sigma[0];
                let v = (dy * cos - dx * sin) / splat.sigma[1];
                let d = u.hypot(v);
                if d > splat.reach {
                    continue;
                }
                let alpha = splat.opacity * (-0.5 * d.powf(splat.falloff)).exp();
                // "Over": on an opaque sample, the colour moves towards
                // the splat's by its alpha.
                for c in 0..3 {
                    pixel[c] = alpha * color[c] + (1.0 - alpha) * pixel[c];
                }
                pixel[3] = alpha + (1.0 - alpha) * pixel[3];
            }
        }
    }

    // Down to `size`: average in linear light, each sample weighed by its
    // alpha; the alphas' average (no sample: 0) as alpha.
    let ss = SUPERSAMPLE as usize;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size as usize {
        for x in 0..size as usize {
            let mut sum = [0.0f32; 3];
            let mut covered = 0.0f32;
            for sy in 0..ss {
                for sx in 0..ss {
                    if let Some(c) = canvas[(y * ss + sy) * n + x * ss + sx]
                        && c[3] > 0.0
                    {
                        for i in 0..3 {
                            sum[i] += to_linear(c[i] / c[3]) * c[3];
                        }
                        covered += c[3];
                    }
                }
            }
            if covered == 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                out.extend(sum.map(|c| to_srgb(c / covered)));
                out.push((covered / (ss * ss) as f32 * 255.0).round() as u8);
            }
        }
    }
    out
}

/// The part of the `side` × `side` RGBA8 `pixels` that isn't clear (all of
/// it if none is): its width and height, and its pixels.
fn crop_to_drawn(side: usize, pixels: &[u8]) -> ([usize; 2], Vec<u8>) {
    let drawn = |x: usize, y: usize| pixels[(y * side + x) * 4 + 3] > 0;
    let rows: Vec<usize> = (0..side)
        .filter(|&y| (0..side).any(|x| drawn(x, y)))
        .collect();
    let columns: Vec<usize> = (0..side)
        .filter(|&x| (0..side).any(|y| drawn(x, y)))
        .collect();
    let (Some(&top), Some(&bottom), Some(&left), Some(&right)) =
        (rows.first(), rows.last(), columns.first(), columns.last())
    else {
        return ([side, side], pixels.to_vec());
    };
    let out = (top..=bottom)
        .flat_map(|y| {
            pixels[(y * side + left) * 4..(y * side + right + 1) * 4]
                .iter()
                .copied()
        })
        .collect();
    ([right + 1 - left, bottom + 1 - top], out)
}

/// One splat in unit-square coordinates (y down).
struct Splat {
    center: [f32; 2],
    /// Standard deviations along the splat's own axes.
    sigma: [f32; 2],
    /// Rotation of its first axis from +x, in radians.
    angle: f32,
    /// How far out it is drawn, in standard deviations.
    reach: f32,
    /// The exponent of the falloff: 2 is a Gaussian, more is flatter-topped.
    falloff: f32,
    opacity: f32,
    color: usize,
}

/// The ball's splats, back to front.
fn splats(detail: Detail) -> Vec<Splat> {
    // Points on the unit sphere (x right, y down, z towards the viewer).
    let (mut points, radius, size, min_squash, reach, falloff, opacity) = match detail {
        // Random points on the near half, keeping the 420 nearest the viewer.
        Detail::Fine => {
            let mut rng = SplitMix64(5);
            let mut points: Vec<[f32; 3]> = (0..1400)
                .filter_map(|_| {
                    let y = rng.uniform(-1.0, 1.0);
                    let theta = rng.uniform(0.0, std::f32::consts::TAU);
                    let r = (1.0 - y * y).sqrt();
                    let p = [r * theta.cos(), y, r * theta.sin()];
                    (p[2] >= 0.0).then_some(p)
                })
                .collect();
            points.sort_by(|a, b| a[2].total_cmp(&b[2]));
            let keep = points.len().saturating_sub(420);
            points.drain(..keep);
            (points, 82.0, 5.6, 0.35, 2.4, 2.4, 0.9)
        }
        // An even spiral of 48 points; the ones facing the viewer.
        Detail::Coarse => {
            let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
            let count = 48;
            let mut points: Vec<[f32; 3]> = (0..count)
                .map(|i| {
                    let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
                    let r = (1.0 - y * y).sqrt();
                    let theta = golden * i as f32;
                    [r * theta.cos(), y, r * theta.sin()]
                })
                .filter(|p| p[2] > -0.15)
                .collect();
            points.sort_by(|a, b| a[2].total_cmp(&b[2]));
            (points, 96.0, 22.0, 0.4, 2.0, 3.5, 0.95)
        }
    };

    let light = {
        let l = LIGHT;
        let len = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        l.map(|c| c / len)
    };
    let px = 1.0 / 256.0;
    points
        .drain(..)
        .map(|[x, y, z]| {
            let lit = (x * light[0] + y * light[1] + z * light[2]).max(0.0);
            let color = match lit {
                l if l > 0.85 => 0,
                l if l > 0.6 => 1,
                l if l > 0.35 => 2,
                l if l > 0.12 => 3,
                l if l < 0.02 && x > 0.3 => RIM,
                _ => 4,
            };
            Splat {
                center: [0.5 + radius * px * x, 0.5 + radius * px * y],
                // Flattened towards the ball's outline, as a disc seen edge-on.
                sigma: [size * px, size * px * z.max(min_squash)],
                angle: y.atan2(x) + std::f32::consts::FRAC_PI_2,
                reach,
                falloff,
                opacity,
                color,
            }
        })
        .collect()
}

/// A small, fixed random sequence, so the icon is the same every time.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `lo..hi`.
    fn uniform(&mut self, lo: f32, hi: f32) -> f32 {
        let t = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * t
    }
}

fn in_rounded_square(p: [f32; 2]) -> bool {
    let inner = 0.5 - MARGIN - CORNER;
    let qx = (p[0] - 0.5).abs() - inner;
    let qy = (p[1] - 0.5).abs() - inner;
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) <= CORNER
}

fn to_linear(c: f32) -> f32 {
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
