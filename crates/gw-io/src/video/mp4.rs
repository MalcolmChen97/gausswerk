//! A minimal MP4 (ISO-BMFF) writer for one AV1 video track: the samples
//! held in memory (a video of the scene is a few megabytes), then written
//! as `ftyp`, `moov` and `mdat` in that order, so a player can start
//! before it has the whole file ("fast start"). The layout is ISO/IEC
//! 14496-12's, with AV1's sample entry from the AV1 Codec ISO Media File
//! Format Binding (`av01`, `av1C`).

use std::io::Write;

/// How the samples' colors are to be read: H.273's codes, as in AV1's
/// sequence header, for the track's `colr` box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

/// An AV1 track being written.
pub struct Mp4Track {
    width: u32,
    height: u32,
    /// Samples a second; each sample lasts one tick.
    fps: u32,
    /// The `av1C` box's content: the codec configuration record.
    config: Vec<u8>,
    colors: Colors,
    data: Vec<u8>,
    sizes: Vec<u32>,
    /// 1-based numbers of the samples that are key frames.
    sync: Vec<u32>,
}

impl Mp4Track {
    pub fn new(width: u32, height: u32, fps: u32, config: Vec<u8>, colors: Colors) -> Self {
        Self {
            width,
            height,
            fps: fps.max(1),
            config,
            colors,
            data: Vec::new(),
            sizes: Vec::new(),
            sync: Vec::new(),
        }
    }

    /// Adds the next sample: a temporal unit's OBUs, without the temporal
    /// delimiter (the format leaves it out: a sample is a temporal unit).
    pub fn add(&mut self, temporal_unit: &[u8], key: bool) {
        let start = self.data.len();
        strip_temporal_delimiters(temporal_unit, &mut self.data);
        self.sizes.push((self.data.len() - start) as u32);
        if key {
            self.sync.push(self.sizes.len() as u32);
        }
    }

    /// Writes the file to `out`.
    pub fn write(&self, mut out: impl Write) -> std::io::Result<()> {
        let ftyp = boxed(b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            put32(b, 0x200);
            for brand in [b"isom", b"iso6", b"av01", b"mp41"] {
                b.extend_from_slice(brand);
            }
        });
        // The samples' offset is the moov's size plus what comes before;
        // its own size doesn't depend on the offset's value, so it's laid
        // out twice.
        let header = |moov: usize| ftyp.len() + moov + mdat_header(self.data.len()).len();
        let moov = self.moov(0);
        let moov = self.moov(header(moov.len()) as u64);
        out.write_all(&ftyp)?;
        out.write_all(&moov)?;
        out.write_all(&mdat_header(self.data.len()))?;
        out.write_all(&self.data)
    }

    fn moov(&self, offset: u64) -> Vec<u8> {
        boxed(b"moov", |b| {
            full_box(b, b"mvhd", 0, 0, |b| {
                put32(b, 0);
                put32(b, 0);
                put32(b, 1000);
                put32(b, self.millis());
                put32(b, 0x0001_0000);
                put16(b, 0x0100);
                b.extend_from_slice(&[0; 10]);
                matrix(b);
                b.extend_from_slice(&[0; 24]);
                put32(b, 2);
            });
            b.extend(self.trak(offset));
        })
    }

    /// The length in milliseconds, for the movie (the track's is in
    /// samples).
    fn millis(&self) -> u32 {
        (self.sizes.len() as u64 * 1000 / u64::from(self.fps)) as u32
    }

    fn trak(&self, offset: u64) -> Vec<u8> {
        boxed(b"trak", |b| {
            // Enabled, in the movie.
            full_box(b, b"tkhd", 0, 3, |b| {
                put32(b, 0);
                put32(b, 0);
                put32(b, 1);
                put32(b, 0);
                put32(b, self.millis());
                b.extend_from_slice(&[0; 16]);
                matrix(b);
                put32(b, self.width << 16);
                put32(b, self.height << 16);
            });
            b.extend(self.mdia(offset));
        })
    }

    fn mdia(&self, offset: u64) -> Vec<u8> {
        boxed(b"mdia", |b| {
            full_box(b, b"mdhd", 0, 0, |b| {
                put32(b, 0);
                put32(b, 0);
                put32(b, self.fps);
                put32(b, self.sizes.len() as u32);
                // "und", packed as three 5-bit letters.
                put16(b, 0x55C4);
                put16(b, 0);
            });
            full_box(b, b"hdlr", 0, 0, |b| {
                put32(b, 0);
                b.extend_from_slice(b"vide");
                b.extend_from_slice(&[0; 12]);
                b.extend_from_slice(b"VideoHandler\0");
            });
            b.extend(boxed(b"minf", |b| {
                full_box(b, b"vmhd", 0, 1, |b| b.extend_from_slice(&[0; 8]));
                b.extend(dinf());
                b.extend(self.stbl(offset));
            }));
        })
    }

    fn stbl(&self, offset: u64) -> Vec<u8> {
        let frames = self.sizes.len() as u32;
        boxed(b"stbl", |b| {
            full_box(b, b"stsd", 0, 0, |b| {
                put32(b, 1);
                b.extend(self.sample_entry());
            });
            // Every sample lasts a tick.
            full_box(b, b"stts", 0, 0, |b| {
                put32(b, 1);
                put32(b, frames);
                put32(b, 1);
            });
            full_box(b, b"stss", 0, 0, |b| {
                put32(b, self.sync.len() as u32);
                self.sync.iter().for_each(|&s| put32(b, s));
            });
            // One chunk of every sample.
            full_box(b, b"stsc", 0, 0, |b| {
                put32(b, 1);
                put32(b, 1);
                put32(b, frames);
                put32(b, 1);
            });
            full_box(b, b"stsz", 0, 0, |b| {
                put32(b, 0);
                put32(b, frames);
                self.sizes.iter().for_each(|&s| put32(b, s));
            });
            match u32::try_from(offset) {
                Ok(offset) => full_box(b, b"stco", 0, 0, |b| {
                    put32(b, 1);
                    put32(b, offset);
                }),
                Err(_) => full_box(b, b"co64", 0, 0, |b| {
                    put32(b, 1);
                    b.extend_from_slice(&offset.to_be_bytes());
                }),
            }
        })
    }

    /// The `av01` visual sample entry, with its codec configuration and
    /// colors.
    fn sample_entry(&self) -> Vec<u8> {
        boxed(b"av01", |b| {
            b.extend_from_slice(&[0; 6]);
            put16(b, 1);
            b.extend_from_slice(&[0; 16]);
            put16(b, self.width as u16);
            put16(b, self.height as u16);
            // 72 dpi.
            put32(b, 0x0048_0000);
            put32(b, 0x0048_0000);
            put32(b, 0);
            put16(b, 1);
            let mut name = [0u8; 32];
            let label = b"AOM Coding";
            name[0] = label.len() as u8;
            name[1..=label.len()].copy_from_slice(label);
            b.extend_from_slice(&name);
            put16(b, 0x0018);
            put16(b, 0xFFFF);
            b.extend(boxed(b"av1C", |b| b.extend_from_slice(&self.config)));
            b.extend(boxed(b"colr", |b| {
                b.extend_from_slice(b"nclx");
                put16(b, self.colors.primaries);
                put16(b, self.colors.transfer);
                put16(b, self.colors.matrix);
                b.push(u8::from(self.colors.full_range) << 7);
            }));
        })
    }
}

/// Where the samples are: in this file.
fn dinf() -> Vec<u8> {
    boxed(b"dinf", |b| {
        full_box(b, b"dref", 0, 0, |b| {
            put32(b, 1);
            full_box(b, b"url ", 0, 1, |_| {});
        });
    })
}

/// The `mdat` box's header for `len` bytes of samples: a 64-bit size past
/// 4 GiB.
fn mdat_header(len: usize) -> Vec<u8> {
    let small = len as u64 + 8;
    match u32::try_from(small) {
        Ok(size) => [&size.to_be_bytes()[..], b"mdat"].concat(),
        Err(_) => [
            &1u32.to_be_bytes()[..],
            b"mdat",
            &(len as u64 + 16).to_be_bytes(),
        ]
        .concat(),
    }
}

/// A box of `kind` around what `content` writes.
fn boxed(kind: &[u8; 4], content: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut b = vec![0; 4];
    b.extend_from_slice(kind);
    content(&mut b);
    let size = b.len() as u32;
    b[..4].copy_from_slice(&size.to_be_bytes());
    b
}

/// Appends a full box (a box with a version and flags) to `b`.
fn full_box(
    b: &mut Vec<u8>,
    kind: &[u8; 4],
    version: u8,
    flags: u32,
    content: impl FnOnce(&mut Vec<u8>),
) {
    b.extend(boxed(kind, |b| {
        put32(b, (u32::from(version) << 24) | (flags & 0x00FF_FFFF));
        content(b);
    }));
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_be_bytes());
}

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}

/// The identity transform, as boxes write it (16.16 and 2.30 fixed point).
fn matrix(b: &mut Vec<u8>) {
    for v in [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        put32(b, v);
    }
}

/// Appends `unit`'s OBUs to `out`, but its temporal delimiters. OBUs
/// without a size field run to the end, and are kept as they are.
fn strip_temporal_delimiters(unit: &[u8], out: &mut Vec<u8>) {
    const TEMPORAL_DELIMITER: u8 = 2;
    let mut at = 0;
    while at < unit.len() {
        let header = unit[at];
        let kind = (header >> 3) & 0x0F;
        let extension = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        let mut payload = at + 1 + usize::from(extension);
        let end = if has_size {
            let Some((size, read)) = leb128(&unit[payload.min(unit.len())..]) else {
                out.extend_from_slice(&unit[at..]);
                return;
            };
            payload += read;
            (payload + size).min(unit.len())
        } else {
            unit.len()
        };
        if kind != TEMPORAL_DELIMITER {
            out.extend_from_slice(&unit[at..end]);
        }
        at = end;
    }
}

/// A LEB128 number at the start of `bytes`, and how many bytes it took.
fn leb128(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for (i, &b) in bytes.iter().take(8).enumerate() {
        value |= usize::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boxes at the top of `file`, by kind and size.
    fn top_boxes(file: &[u8]) -> Vec<(String, usize)> {
        let mut boxes = Vec::new();
        let mut at = 0;
        while at + 8 <= file.len() {
            let size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            boxes.push((
                String::from_utf8_lossy(&file[at + 4..at + 8]).into_owned(),
                size,
            ));
            at += size;
        }
        assert_eq!(at, file.len(), "the boxes fill the file");
        boxes
    }

    #[test]
    fn temporal_delimiters_are_left_out() {
        // A temporal delimiter (type 2, size 0), then a frame OBU (type 6)
        // of three bytes.
        let unit = [0x12, 0x00, 0x32, 0x03, 1, 2, 3];
        let mut out = Vec::new();
        strip_temporal_delimiters(&unit, &mut out);
        assert_eq!(out, [0x32, 0x03, 1, 2, 3]);
        assert_eq!(leb128(&[0x80, 0x01]), Some((128, 2)));
    }

    #[test]
    fn a_track_is_written_fast_start_with_its_samples_where_it_says() {
        let colors = Colors {
            primaries: 1,
            transfer: 13,
            matrix: 1,
            full_range: false,
        };
        let mut track = Mp4Track::new(64, 48, 30, vec![0x81, 0, 0, 0], colors);
        track.add(&[0x12, 0x00, 0x32, 0x02, 0xAA, 0xBB], true);
        track.add(&[0x32, 0x01, 0xCC], false);
        let mut file = Vec::new();
        track.write(&mut file).unwrap();
        let boxes = top_boxes(&file);
        let kinds: Vec<&str> = boxes.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(kinds, ["ftyp", "moov", "mdat"]);
        // The chunk offset points at the first sample.
        let stco = file.windows(4).position(|w| w == b"stco").unwrap();
        let offset = u32::from_be_bytes(file[stco + 12..stco + 16].try_into().unwrap()) as usize;
        assert_eq!(&file[offset..], [0x32, 0x02, 0xAA, 0xBB, 0x32, 0x01, 0xCC]);
        // One key frame, the first; two samples of their sizes.
        let stss = file.windows(4).position(|w| w == b"stss").unwrap();
        assert_eq!(&file[stss + 8..stss + 16], [0, 0, 0, 1, 0, 0, 0, 1]);
        let stsz = file.windows(4).position(|w| w == b"stsz").unwrap();
        assert_eq!(
            &file[stsz + 12..stsz + 24],
            [0, 0, 0, 2, 0, 0, 0, 4, 0, 0, 0, 3]
        );
    }
}
