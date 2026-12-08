//! Video files: frames of RGBA in, an AV1 video in an MP4 file out
//! (`mp4.rs` writes the file). On the desktop rav1e encodes the frames;
//! on the web there's none yet (the browser's encoder is to come), and
//! [`VideoEncoder::new`] says so.
//!
//! The frames are 8-bit sRGB, as views of the scene are drawn: they're
//! converted to BT.709's Y′CbCr with 4:2:0 chroma, in "limited" range, which
//! players expect, and labelled sRGB's transfer so they're shown as drawn.

pub mod mp4;

use std::io::Write;

use mp4::Mp4Track;

/// Why a video couldn't be made.
#[derive(Debug)]
pub struct VideoError(pub String);

impl std::fmt::Display for VideoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VideoError {}

impl From<std::io::Error> for VideoError {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

/// Whether videos can be made here: not in the browser yet.
pub const AVAILABLE: bool = cfg!(not(target_arch = "wasm32"));

/// What a video is to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoSettings {
    /// In pixels, even: 4:2:0 chroma halves both.
    pub width: u32,
    pub height: u32,
    /// Frames a second.
    pub fps: u32,
    /// From 0 (smallest file) to 1 (best looking).
    pub quality: f32,
}

impl VideoSettings {
    /// Whether it makes a video: an even size, at least 16 pixels and at
    /// most 8192 a side, and a frame rate from 1 to 240.
    pub fn is_valid(&self) -> bool {
        let side = |s: u32| (16..=8192).contains(&s) && s.is_multiple_of(2);
        side(self.width) && side(self.height) && (1..=240).contains(&self.fps)
    }
}

/// The colors of the video's frames, as H.273 codes them: BT.709
/// primaries and matrix, sRGB's transfer, limited range.
#[cfg(not(target_arch = "wasm32"))]
const COLORS: mp4::Colors = mp4::Colors {
    primaries: 1,
    transfer: 13,
    matrix: 1,
    full_range: false,
};

/// A frame's planes in Y′CbCr 4:2:0.
pub struct Yuv {
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

/// `rgba` (`width` × `height`, even, row by row, opaque) in BT.709
/// Y′CbCr, limited range, its chroma the mean of each 2 × 2 block's.
pub fn to_yuv420(rgba: &[u8], width: u32, height: u32) -> Yuv {
    let (w, h) = (width as usize, height as usize);
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]].map(|c| f32::from(c) / 255.0)
    };
    // BT.709's luma weights; Cb and Cr scale B − Y′ and R − Y′ to ±½.
    let luma = |[r, g, b]: [f32; 3]| 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    let mut y_plane = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            y_plane.push(byte(16.0 + 219.0 * luma(at(x, y))));
        }
    }
    let (cw, ch) = (w / 2, h / 2);
    let (mut u_plane, mut v_plane) = (Vec::with_capacity(cw * ch), Vec::with_capacity(cw * ch));
    for y in 0..ch {
        for x in 0..cw {
            let mut sum = [0.0f32; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = at(2 * x + dx, 2 * y + dy);
                (0..3).for_each(|k| sum[k] += p[k] / 4.0);
            }
            let l = luma(sum);
            u_plane.push(byte(128.0 + 224.0 * (sum[2] - l) / 1.8556));
            v_plane.push(byte(128.0 + 224.0 * (sum[0] - l) / 1.5748));
        }
    }
    Yuv {
        y: y_plane,
        u: u_plane,
        v: v_plane,
    }
}

/// Encodes frames into an MP4 file, one at a time.
pub struct VideoEncoder {
    settings: VideoSettings,
    #[cfg(not(target_arch = "wasm32"))]
    encoder: rav1e::Context<u8>,
    track: Mp4Track,
    frames: usize,
}

impl VideoEncoder {
    /// An encoder of videos as `settings` say; on the web, an error.
    pub fn new(settings: VideoSettings) -> Result<Self, VideoError> {
        if !settings.is_valid() {
            return Err(VideoError(format!(
                "a video of {} × {} at {} frames a second can't be made: \
                 its sides must be even, from 16 to 8192",
                settings.width, settings.height, settings.fps
            )));
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(VideoError("videos can't be made in the browser yet".into()))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let encoder = native::context(&settings)?;
            let track = Mp4Track::new(
                settings.width,
                settings.height,
                settings.fps,
                encoder.container_sequence_header(),
                COLORS,
            );
            Ok(Self {
                settings,
                encoder,
                track,
                frames: 0,
            })
        }
    }

    pub fn settings(&self) -> VideoSettings {
        self.settings
    }

    /// Encodes the next frame: `rgba`, as big as the video, opaque.
    pub fn push(&mut self, rgba: &[u8]) -> Result<(), VideoError> {
        let (w, h) = (self.settings.width, self.settings.height);
        if rgba.len() != (w * h * 4) as usize {
            return Err(VideoError(format!(
                "a frame of {} bytes for a {w} × {h} video",
                rgba.len()
            )));
        }
        let yuv = to_yuv420(rgba, w, h);
        self.frames += 1;
        #[cfg(not(target_arch = "wasm32"))]
        native::send(&mut self.encoder, &mut self.track, &yuv, w)?;
        #[cfg(target_arch = "wasm32")]
        let _ = yuv;
        Ok(())
    }

    /// The frames pushed so far.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Encodes what's left and writes the file to `out`; returns its
    /// size in bytes.
    #[cfg_attr(
        target_arch = "wasm32",
        expect(unused_mut, reason = "the web has no encoder to flush")
    )]
    pub fn finish(mut self, out: impl Write) -> Result<u64, VideoError> {
        #[cfg(not(target_arch = "wasm32"))]
        native::flush(&mut self.encoder, &mut self.track)?;
        let mut counted = Counted { out, bytes: 0 };
        self.track.write(&mut counted)?;
        Ok(counted.bytes)
    }
}

/// A writer that counts what goes through it.
struct Counted<W> {
    out: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// rav1e, on the desktop.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use rav1e::prelude::*;

    use super::{Mp4Track, VideoError, VideoSettings, Yuv};

    fn failed(what: impl std::fmt::Display) -> VideoError {
        VideoError(format!("the video encoder failed: {what}"))
    }

    /// The encoder for `settings`. Quality picks the quantizer (rav1e's
    /// 0–255, lower better): from 230 down to 40. Its fastest speed: the
    /// pure-Rust build is much slower than one with its assembly.
    pub fn context(settings: &VideoSettings) -> Result<Context<u8>, VideoError> {
        let quality = settings.quality.clamp(0.0, 1.0);
        let quantizer = (230.0 - 190.0 * quality).round() as usize;
        // A tile per 640 × 360 or so, up to 16: tiles are encoded in parallel.
        let area = (settings.width * settings.height) as usize;
        let tiles = (area / (640 * 360)).clamp(1, 16);
        let fps = u64::from(settings.fps);
        let encoder = EncoderConfig {
            width: settings.width as usize,
            height: settings.height as usize,
            time_base: Rational::new(1, fps),
            bit_depth: 8,
            chroma_sampling: ChromaSampling::Cs420,
            pixel_range: PixelRange::Limited,
            color_description: Some(ColorDescription {
                color_primaries: ColorPrimaries::BT709,
                transfer_characteristics: TransferCharacteristics::SRGB,
                matrix_coefficients: MatrixCoefficients::BT709,
            }),
            quantizer,
            min_quantizer: quantizer.saturating_sub(40) as u8,
            // A key frame every two seconds at most, to seek to.
            max_key_frame_interval: fps * 2,
            min_key_frame_interval: fps.min(12),
            tiles,
            speed_settings: SpeedSettings::from_preset(10),
            ..EncoderConfig::default()
        };
        // No threads of its own: its parallel work runs on the pool of the
        // job that calls it.
        Config::new()
            .with_encoder_config(encoder)
            .with_threads(0)
            .new_context()
            .map_err(failed)
    }

    /// Sends `yuv` (`width` wide) to the encoder and adds what it has
    /// finished to `track`.
    pub fn send(
        encoder: &mut Context<u8>,
        track: &mut Mp4Track,
        yuv: &Yuv,
        width: u32,
    ) -> Result<(), VideoError> {
        let mut frame = encoder.new_frame();
        let w = width as usize;
        frame.planes[0].copy_from_raw_u8(&yuv.y, w, 1);
        frame.planes[1].copy_from_raw_u8(&yuv.u, w / 2, 1);
        frame.planes[2].copy_from_raw_u8(&yuv.v, w / 2, 1);
        encoder.send_frame(frame).map_err(failed)?;
        drain(encoder, track)
    }

    /// Encodes the frames the encoder still holds.
    pub fn flush(encoder: &mut Context<u8>, track: &mut Mp4Track) -> Result<(), VideoError> {
        encoder.flush();
        drain(encoder, track)
    }

    /// Adds the packets the encoder has ready to `track`.
    fn drain(encoder: &mut Context<u8>, track: &mut Mp4Track) -> Result<(), VideoError> {
        loop {
            match encoder.receive_packet() {
                Ok(packet) => track.add(&packet.data, packet.frame_type == FrameType::KEY),
                // A frame done that isn't shown on its own: ask again.
                Err(EncoderStatus::Encoded) => {}
                Err(EncoderStatus::NeedMoreData | EncoderStatus::LimitReached) => return Ok(()),
                Err(e) => return Err(failed(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_go_to_bt709_in_limited_range() {
        // White, black, then pure red, as 2 × 2 blocks.
        let block = |c: [u8; 4]| [c; 4].concat();
        for (color, y, u, v) in [
            ([255, 255, 255, 255], 235, 128, 128),
            ([0, 0, 0, 255], 16, 128, 128),
            ([255, 0, 0, 255], 63, 102, 240),
        ] {
            let yuv = to_yuv420(&block(color), 2, 2);
            assert_eq!(yuv.y, [y; 4], "{color:?}");
            assert_eq!((yuv.u[0], yuv.v[0]), (u, v), "{color:?}");
        }
    }

    #[test]
    fn odd_sizes_and_wrong_frames_are_refused() {
        let settings = VideoSettings {
            width: 64,
            height: 48,
            fps: 30,
            quality: 0.5,
        };
        assert!(settings.is_valid());
        assert!(
            !VideoSettings {
                width: 63,
                ..settings
            }
            .is_valid()
        );
        assert!(VideoEncoder::new(VideoSettings { fps: 0, ..settings }).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn frames_make_an_mp4_with_a_sample_each() {
        let settings = VideoSettings {
            width: 64,
            height: 48,
            fps: 10,
            quality: 0.5,
        };
        let mut encoder = VideoEncoder::new(settings).unwrap();
        assert!(encoder.push(&[0; 16]).is_err(), "a frame of the wrong size");
        for k in 0..12u8 {
            let frame: Vec<u8> = (0..64 * 48)
                .flat_map(|i| [(i % 64) as u8 * 4, k * 20, 128, 255])
                .collect();
            encoder.push(&frame).unwrap();
        }
        let mut file = Vec::new();
        let bytes = encoder.finish(&mut file).unwrap();
        assert_eq!(bytes as usize, file.len());
        assert_eq!(&file[4..8], b"ftyp");
        // Twelve samples, the first a key frame.
        let stsz = file.windows(4).position(|w| w == b"stsz").unwrap();
        assert_eq!(&file[stsz + 12..stsz + 16], [0, 0, 0, 12]);
        let stss = file.windows(4).position(|w| w == b"stss").unwrap();
        assert_eq!(&file[stss + 12..stss + 16], [0, 0, 0, 1]);
        // The codec configuration rav1e wrote: version 1, with its marker.
        let av1c = file.windows(4).position(|w| w == b"av1C").unwrap();
        assert_eq!(file[av1c + 4], 0x81);
    }
}
