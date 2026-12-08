//! What the browser's encoder (WebCodecs) is asked for: codec strings at
//! the level a video needs, the bit rate its quality takes, and the colors
//! it reports, as the file writes them. Apart from the encoder, so it's
//! tested everywhere.

use super::VideoSettings;
use super::mp4::Colors;

/// AV1's levels as (`seq_level_idx`, most samples a picture, most samples
/// a second), from its specification's Annex A, lowest first.
const AV1_LEVELS: [(u8, u64, u64); 11] = [
    (0, 147_456, 4_423_680),
    (1, 278_784, 8_363_520),
    (4, 665_856, 19_975_680),
    (5, 1_065_024, 31_950_720),
    (8, 2_359_296, 70_778_880),
    (9, 2_359_296, 141_557_760),
    (12, 8_912_896, 267_386_880),
    (13, 8_912_896, 534_773_760),
    (14, 8_912_896, 1_069_547_520),
    (16, 35_651_584, 1_069_547_520),
    (17, 35_651_584, 2_139_095_040),
];

/// H.264's levels as (`level_idc`, most macroblocks a picture, most
/// macroblocks a second), from its Table A-1, lowest first (from 3.1).
const AVC_LEVELS: [(u8, u64, u64); 7] = [
    (31, 3_600, 108_000),
    (32, 5_120, 216_000),
    (40, 8_192, 245_760),
    (42, 8_704, 522_240),
    (51, 36_864, 983_040),
    (52, 36_864, 2_073_600),
    (60, 139_264, 4_177_920),
];

/// The lowest of `levels` that holds `picture` units at `rate` a second,
/// else the highest.
fn level(levels: &[(u8, u64, u64)], picture: u64, rate: u64) -> u8 {
    levels
        .iter()
        .find(|&&(_, most, most_rate)| picture <= most && rate <= most_rate)
        .or(levels.last())
        .map_or(0, |&(level, ..)| level)
}

/// AV1's level for `settings` (Main tier).
pub fn av1_level(settings: &VideoSettings) -> u8 {
    let picture = u64::from(settings.width) * u64::from(settings.height);
    level(&AV1_LEVELS, picture, picture * u64::from(settings.fps))
}

/// WebCodecs' name for 8-bit AV1, Main profile and tier, at `level`.
pub fn av1_codec(level: u8) -> String {
    format!("av01.0.{level:02}M.08")
}

/// H.264's level for `settings`.
pub fn avc_level(settings: &VideoSettings) -> u8 {
    let macroblocks =
        u64::from(settings.width.div_ceil(16)) * u64::from(settings.height.div_ceil(16));
    level(
        &AVC_LEVELS,
        macroblocks,
        macroblocks * u64::from(settings.fps),
    )
}

/// WebCodecs' name for H.264's High profile at `level`.
pub fn avc_codec(level: u8) -> String {
    format!("avc1.6400{level:02x}")
}

/// The bit rate for `settings`: from 0.02 bits a pixel a frame at the
/// lowest quality to 0.2 at the highest, more of it toward the top.
pub fn bitrate(settings: &VideoSettings) -> u32 {
    let quality = f64::from(settings.quality.clamp(0.0, 1.0));
    let per_pixel = 0.02 + 0.18 * quality * quality;
    let pixels = f64::from(settings.width) * f64::from(settings.height) * f64::from(settings.fps);
    (pixels * per_pixel).round().min(f64::from(u32::MAX)) as u32
}

/// The colors a `VideoColorSpace` names, as H.273 codes them; `None` if
/// it names one the file has no code for here.
pub fn colors(primaries: &str, transfer: &str, matrix: &str, full_range: bool) -> Option<Colors> {
    let primaries = match primaries {
        "bt709" => 1,
        "bt470bg" => 5,
        "smpte170m" => 6,
        "bt2020" => 9,
        "smpte432" => 12,
        _ => return None,
    };
    let transfer = match transfer {
        "bt709" => 1,
        "smpte170m" => 6,
        "linear" => 8,
        "iec61966-2-1" => 13,
        "pq" => 16,
        "hlg" => 18,
        _ => return None,
    };
    let matrix = match matrix {
        "rgb" => 0,
        "bt709" => 1,
        "bt470bg" => 5,
        "smpte170m" => 6,
        "bt2020-ncl" => 9,
        _ => return None,
    };
    Some(Colors {
        primaries,
        transfer,
        matrix,
        full_range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(width: u32, height: u32, fps: u32) -> VideoSettings {
        VideoSettings {
            width,
            height,
            fps,
            quality: 0.5,
        }
    }

    #[test]
    fn levels_fit_the_video() {
        assert_eq!(
            av1_codec(av1_level(&settings(1280, 720, 30))),
            "av01.0.05M.08"
        );
        assert_eq!(
            av1_codec(av1_level(&settings(1920, 1080, 30))),
            "av01.0.08M.08"
        );
        assert_eq!(
            av1_codec(av1_level(&settings(1920, 1080, 60))),
            "av01.0.09M.08"
        );
        assert_eq!(
            av1_codec(av1_level(&settings(3840, 2160, 60))),
            "av01.0.13M.08"
        );
        assert_eq!(
            avc_codec(avc_level(&settings(1920, 1080, 30))),
            "avc1.640028"
        );
        assert_eq!(
            avc_codec(avc_level(&settings(3840, 2160, 30))),
            "avc1.640033"
        );
        // Past the highest: the highest.
        assert_eq!(avc_level(&settings(8192, 8192, 240)), 60);
    }

    #[test]
    fn colors_are_named_as_the_file_codes_them() {
        assert_eq!(
            colors("bt709", "iec61966-2-1", "bt709", false),
            Some(Colors {
                primaries: 1,
                transfer: 13,
                matrix: 1,
                full_range: false
            })
        );
        assert_eq!(colors("film", "bt709", "bt709", false), None);
        assert!(bitrate(&settings(1920, 1080, 30)) > 1_000_000);
    }
}
