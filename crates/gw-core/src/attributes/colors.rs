//! Color spaces filters compare colors in: HSV, and Oklab for distances.

use glam::Vec3;

use crate::color::srgb_to_linear;

/// HSV of a display color: hue in degrees, saturation and value 0..1.
pub(crate) fn hsv(rgb: Vec3) -> [f32; 3] {
    let max = rgb.max_element();
    let min = rgb.min_element();
    let chroma = max - min;
    let hue = if chroma <= 1e-6 {
        0.0
    } else if max == rgb.x {
        60.0 * ((rgb.y - rgb.z) / chroma).rem_euclid(6.0)
    } else if max == rgb.y {
        60.0 * ((rgb.z - rgb.x) / chroma + 2.0)
    } else {
        60.0 * ((rgb.x - rgb.y) / chroma + 4.0)
    };
    let saturation = if max <= 1e-6 { 0.0 } else { chroma / max };
    [hue, saturation, max]
}

/// A display color from HSV (hue in degrees).
pub fn from_hsv([hue, saturation, value]: [f32; 3]) -> Vec3 {
    let h = hue.rem_euclid(360.0) / 60.0;
    let c = value * saturation;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let rgb = match h as u32 {
        0 => Vec3::new(c, x, 0.0),
        1 => Vec3::new(x, c, 0.0),
        2 => Vec3::new(0.0, c, x),
        3 => Vec3::new(0.0, x, c),
        4 => Vec3::new(x, 0.0, c),
        _ => Vec3::new(c, 0.0, x),
    };
    rgb + Vec3::splat(value - c)
}

/// Oklab (L, a, b) of a display (sRGB-encoded) color.
pub fn oklab(rgb: Vec3) -> Vec3 {
    let [r, g, b] = rgb.to_array().map(srgb_to_linear);
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let [l, m, s] = [l, m, s].map(|v| v.max(0.0).cbrt());
    Vec3::new(
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

/// Distance between two Oklab colors, lightness weighted by `lightness`.
pub fn lab_distance(a: Vec3, b: Vec3, lightness: f32) -> f32 {
    let d = a - b;
    Vec3::new(d.x * lightness, d.y, d.z).length()
}
