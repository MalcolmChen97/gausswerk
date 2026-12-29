//! Reader for 3D Gaussian Splatting PLY files, as written by the original 3DGS
//! training code and most tools derived from it.
//!
//! The reader takes any `BufRead`: a file that stays on the disk (or with the
//! browser) while its splats are read, a zip's entry, or bytes in memory. PLY
//! meshes are read in `mesh.rs`.

use std::fmt;
use std::io::{BufRead, Read, Seek};

use gw_core::{SplatCloud, convert_sh_rest};

mod compressed;
mod mesh;
pub use self::compressed::write_compressed_ply;
pub use self::mesh::read_mesh_ply;

/// How many bytes of splats are read at once: on the web each read of a file
/// is a request to the browser.
const PIECE: usize = 4 << 20;

/// A longer header is taken for a file that isn't a PLY, rather than read on
/// for its end.
const MAX_HEADER: u64 = 1 << 20;

#[derive(Debug)]
pub enum PlyError {
    NotPly,
    BadHeader(String),
    UnsupportedFormat(String),
    MissingProperty(&'static str),
    UnexpectedEof,
    BadAsciiValue(String),
    Io(std::io::Error),
}

impl fmt::Display for PlyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlyError::NotPly => write!(f, "not a PLY file"),
            PlyError::BadHeader(msg) => write!(f, "malformed PLY header: {msg}"),
            PlyError::UnsupportedFormat(msg) => write!(f, "unsupported PLY: {msg}"),
            PlyError::MissingProperty(name) => {
                write!(
                    f,
                    "not a Gaussian splat PLY: missing vertex property `{name}`"
                )
            }
            PlyError::UnexpectedEof => write!(f, "PLY file is truncated"),
            PlyError::BadAsciiValue(v) => write!(f, "invalid number in ASCII PLY: {v:?}"),
            PlyError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PlyError {}

impl From<std::io::Error> for PlyError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::UnexpectedEof => Self::UnexpectedEof,
            _ => Self::Io(e),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Ascii,
    BinaryLittleEndian,
    BinaryBigEndian,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl ScalarType {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    /// Decodes one binary value and converts it to `f32`.
    fn read(self, bytes: &[u8], big_endian: bool) -> f32 {
        // `try_into().unwrap()` converts a slice into a fixed-size array; the
        // caller guarantees the slice has exactly `self.size()` bytes.
        macro_rules! decode {
            ($t:ty) => {{
                let arr = bytes.try_into().unwrap();
                if big_endian {
                    <$t>::from_be_bytes(arr) as f32
                } else {
                    <$t>::from_le_bytes(arr) as f32
                }
            }};
        }
        match self {
            Self::I8 => bytes[0] as i8 as f32,
            Self::U8 => bytes[0] as f32,
            Self::I16 => decode!(i16),
            Self::U16 => decode!(u16),
            Self::I32 => decode!(i32),
            Self::U32 => decode!(u32),
            Self::F32 => decode!(f32),
            Self::F64 => decode!(f64),
        }
    }

    /// Like [`ScalarType::read`], but exact for large integers (such as
    /// vertex indices beyond 2²⁴, where `f32` loses precision).
    fn read_f64(self, bytes: &[u8], big_endian: bool) -> f64 {
        macro_rules! decode {
            ($t:ty) => {{
                let arr = bytes.try_into().unwrap();
                if big_endian {
                    <$t>::from_be_bytes(arr) as f64
                } else {
                    <$t>::from_le_bytes(arr) as f64
                }
            }};
        }
        match self {
            Self::I32 => decode!(i32),
            Self::U32 => decode!(u32),
            Self::F64 => decode!(f64),
            _ => f64::from(self.read(bytes, big_endian)),
        }
    }
}

#[derive(Debug)]
enum Property {
    Scalar {
        name: String,
        ty: ScalarType,
    },
    List {
        name: String,
        count_ty: ScalarType,
        item_ty: ScalarType,
    },
}

#[derive(Debug)]
struct Element {
    name: String,
    count: usize,
    properties: Vec<Property>,
}

#[derive(Debug)]
struct Header {
    format: Format,
    elements: Vec<Element>,
    /// `comment` lines, without the keyword.
    comments: Vec<String>,
}

/// The header's lines, `end_header` too: `data` is then at the body.
fn header_text(data: &mut impl BufRead) -> Result<String, PlyError> {
    let mut magic = [0; 3];
    match data.read_exact(&mut magic) {
        Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(e.into()),
        Ok(()) if magic == *b"ply" => {}
        _ => return Err(PlyError::NotPly),
    }
    let mut text = magic.to_vec();
    // `by_ref`: `take` would consume `data`, which is read on after this.
    let mut lines = data.by_ref().take(MAX_HEADER);
    loop {
        let line = text.len();
        if lines.read_until(b'\n', &mut text)? == 0 {
            return Err(PlyError::BadHeader("no `end_header`".into()));
        }
        if text[line..].trim_ascii() == b"end_header" {
            break;
        }
    }
    if !text.ends_with(b"\n") {
        return Err(PlyError::UnexpectedEof);
    }
    String::from_utf8(text).map_err(|_| PlyError::BadHeader("header is not valid UTF-8".into()))
}

/// Reads the header of `data`, a file of `size` bytes, leaving `data` at the
/// body.
fn parse_header(data: &mut impl BufRead, size: u64) -> Result<Header, PlyError> {
    let text = header_text(data)?;
    let body_size = size.saturating_sub(text.len() as u64);

    let mut format = None;
    let mut elements: Vec<Element> = Vec::new();
    let mut comments = Vec::new();
    for line in text.lines().skip(1) {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("format") => {
                format = Some(match words.next() {
                    Some("ascii") => Format::Ascii,
                    Some("binary_little_endian") => Format::BinaryLittleEndian,
                    Some("binary_big_endian") => Format::BinaryBigEndian,
                    other => {
                        return Err(PlyError::BadHeader(format!("unknown format {other:?}")));
                    }
                });
            }
            Some("element") => {
                let name = words.next().unwrap_or_default().to_owned();
                let count = words
                    .next()
                    .and_then(|c| c.parse().ok())
                    .ok_or_else(|| PlyError::BadHeader(format!("bad element line: {line}")))?;
                elements.push(Element {
                    name,
                    count,
                    properties: Vec::new(),
                });
            }
            Some("property") => {
                let element = elements
                    .last_mut()
                    .ok_or_else(|| PlyError::BadHeader("property before element".into()))?;
                let bad = || PlyError::BadHeader(format!("bad property line: {line}"));
                let ty = words.next().ok_or_else(bad)?;
                let property = if ty == "list" {
                    let count_ty = words.next().and_then(ScalarType::parse).ok_or_else(bad)?;
                    let item_ty = words.next().and_then(ScalarType::parse).ok_or_else(bad)?;
                    Property::List {
                        name: words.next().ok_or_else(bad)?.to_owned(),
                        count_ty,
                        item_ty,
                    }
                } else {
                    let ty = ScalarType::parse(ty).ok_or_else(bad)?;
                    let name = words.next().ok_or_else(bad)?.to_owned();
                    Property::Scalar { name, ty }
                };
                element.properties.push(property);
            }
            Some("comment") => {
                let text = line.trim_start().trim_start_matches("comment");
                comments.push(text.trim().to_owned());
            }
            // `obj_info` and blank lines carry no structure.
            _ => {}
        }
    }

    let format = format.ok_or_else(|| PlyError::BadHeader("missing `format` line".into()))?;
    // A header can claim billions of rows: checked against the bytes there
    // are before anyone reserves room for them. A row takes at least its
    // scalars (a list at least its count), in ASCII a digit and a space or
    // newline per property.
    let mut least = 0u64;
    for e in &elements {
        let row: usize = e
            .properties
            .iter()
            .map(|p| match (format, p) {
                (Format::Ascii, _) => 2,
                (_, Property::Scalar { ty, .. }) => ty.size(),
                (_, Property::List { count_ty, .. }) => count_ty.size(),
            })
            .sum();
        least = least.saturating_add((e.count as u64).saturating_mul(row as u64));
        // The last line may lack its newline. Too few bytes: cut short.
        if least.saturating_sub(1) > body_size {
            return Err(PlyError::UnexpectedEof);
        }
    }

    Ok(Header {
        format,
        elements,
        comments,
    })
}

/// Whether a header comment (without its keyword) is `SplatRenderMode: mip`.
fn is_mip_comment(comment: &str) -> bool {
    comment.split_once(':').is_some_and(|(key, value)| {
        key.trim().eq_ignore_ascii_case("SplatRenderMode")
            && value.trim().eq_ignore_ascii_case("mip")
    })
}

/// Column indices of the 3DGS properties within the vertex element.
struct Columns {
    position: [usize; 3],
    scale: [usize; 3],
    rotation: [usize; 4],
    opacity: usize,
    sh_dc: [usize; 3],
    /// `f_rest_0`, `f_rest_1`, ... in numeric order.
    sh_rest: Vec<usize>,
    /// Mip-Splatting's `filter_3D`, if present.
    filter_3d: Option<usize>,
}

impl Columns {
    fn find(names: &[&str]) -> Result<Self, PlyError> {
        let col = |name: &'static str| {
            names
                .iter()
                .position(|n| *n == name)
                .ok_or(PlyError::MissingProperty(name))
        };

        let mut rest: Vec<(usize, usize)> = names
            .iter()
            .enumerate()
            .filter_map(|(col, n)| Some((n.strip_prefix("f_rest_")?.parse().ok()?, col)))
            .collect();
        rest.sort_unstable();

        Ok(Self {
            position: [col("x")?, col("y")?, col("z")?],
            scale: [col("scale_0")?, col("scale_1")?, col("scale_2")?],
            rotation: [col("rot_0")?, col("rot_1")?, col("rot_2")?, col("rot_3")?],
            opacity: col("opacity")?,
            sh_dc: [col("f_dc_0")?, col("f_dc_1")?, col("f_dc_2")?],
            sh_rest: rest.into_iter().map(|(_, col)| col).collect(),
            filter_3d: col("filter_3D").ok(),
        })
    }
}

/// Parses a 3DGS PLY file into a [`SplatCloud`].
pub fn read_splat_ply(data: &[u8]) -> Result<SplatCloud, PlyError> {
    Ok(read_splat_ply_extras(data, &[])?.0)
}

/// Per-splat values of extra properties, `None` for those a file lacks.
pub type ExtraValues = Vec<Option<Vec<f32>>>;

/// Parses a 3DGS PLY file, plus the per-splat values of the vertex
/// properties named in `extras` (`None` for those the file lacks).
pub fn read_splat_ply_extras(
    data: &[u8],
    extras: &[&str],
) -> Result<(SplatCloud, ExtraValues), PlyError> {
    SplatPly::parse(data)?.read(extras)
}

/// A 3DGS PLY file, or PlayCanvas's compressed PLY ([`compressed`]), whose
/// header has been read, so its size and layout are known before its splats
/// are: several files can be read into one cloud allocated for all of them
/// ([`SplatPly::read_into`]). A 3DGS PLY's splats are read from `R` a piece
/// at a time; a compressed one, a quarter of the size, is held whole.
pub struct SplatPly<R> {
    layout: Layout<R>,
    /// The header says the splats were trained with anti-aliasing.
    mip_comment: bool,
}

/// How a file stores its splats.
enum Layout<R> {
    Plain(Plain<R>),
    Compressed(compressed::Compressed),
}

/// A 3DGS PLY's vertex element: a value per property.
struct Plain<R> {
    /// At the vertex records.
    body: R,
    format: Format,
    count: usize,
    names: Vec<String>,
    types: Vec<ScalarType>,
    columns: Columns,
}

impl<'a> SplatPly<&'a [u8]> {
    /// Reads the header of a file in memory.
    pub fn parse(data: &'a [u8]) -> Result<Self, PlyError> {
        Self::from_reader(data, data.len() as u64)
    }
}

impl<R: BufRead> SplatPly<R> {
    /// Reads the header of `data`, a file of `size` bytes.
    pub fn from_reader(mut data: R, size: u64) -> Result<Self, PlyError> {
        let header = parse_header(&mut data, size)?;
        let mip_comment = header.comments.iter().any(|c| is_mip_comment(c));
        if header.elements.iter().any(compressed::is_packed_vertex) {
            return Ok(Self {
                layout: Layout::Compressed(compressed::Compressed::read(&mut data, &header)?),
                mip_comment,
            });
        }

        let vertex_index = header
            .elements
            .iter()
            .position(|e| e.name == "vertex")
            .ok_or_else(|| PlyError::BadHeader("no `vertex` element".into()))?;
        let vertex = &header.elements[vertex_index];

        let mut names = Vec::new();
        let mut types = Vec::new();
        for p in &vertex.properties {
            match p {
                Property::Scalar { name, ty } => {
                    names.push(name.clone());
                    types.push(*ty);
                }
                Property::List { .. } => {
                    return Err(PlyError::UnsupportedFormat(
                        "list properties on vertices".into(),
                    ));
                }
            }
        }
        let columns = Columns::find(&names.iter().map(String::as_str).collect::<Vec<_>>())?;

        // Skip elements stored before `vertex` (rare in practice).
        for element in &header.elements[..vertex_index] {
            skip_element(&mut data, element, header.format)?;
        }

        Ok(Self {
            layout: Layout::Plain(Plain {
                body: data,
                format: header.format,
                count: vertex.count,
                names,
                types,
                columns,
            }),
            mip_comment,
        })
    }

    /// Reads the splats into a cloud of their own, with the per-splat values
    /// of the vertex properties named in `extras` (see
    /// [`SplatPly::read_into`]).
    pub fn read(self, extras: &[&str]) -> Result<(SplatCloud, ExtraValues), PlyError> {
        let mut cloud = SplatCloud::with_capacity(self.len(), self.sh_rest_count());
        if self.has_filter_3d() {
            cloud.filter_3d = Some(Vec::with_capacity(self.len()).into());
        }
        let extras = self.read_into(&mut cloud, extras)?;
        Ok((cloud, extras))
    }

    /// The number of splats.
    pub fn len(&self) -> usize {
        match &self.layout {
            Layout::Plain(plain) => plain.count,
            Layout::Compressed(compressed) => compressed.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// SH rest coefficients per splat (all three channels).
    pub fn sh_rest_count(&self) -> usize {
        match &self.layout {
            Layout::Plain(plain) => plain.columns.sh_rest.len(),
            Layout::Compressed(compressed) => compressed.sh_rest_count(),
        }
    }

    /// Whether the file has Mip-Splatting's `filter_3D`.
    pub fn has_filter_3d(&self) -> bool {
        match &self.layout {
            Layout::Plain(plain) => plain.columns.filter_3d.is_some(),
            Layout::Compressed(_) => false,
        }
    }

    /// Whether the splats were trained with anti-aliasing, so they should be
    /// drawn with its filter: they have Mip-Splatting's `filter_3D`, or the
    /// header says so in a `comment SplatRenderMode: mip` line (as files
    /// from trainers with an anti-aliased mode do, without the column).
    pub fn antialiased(&self) -> bool {
        self.has_filter_3d() || self.mip_comment
    }

    /// Appends the splats to `cloud`, converting their SH coefficients to
    /// its count (extra ones dropped, missing ones zero) as
    /// [`SplatCloud::append`] does, and returns the per-splat values of the
    /// vertex properties named in `extras` (`None` for those the file lacks).
    pub fn read_into(
        self,
        cloud: &mut SplatCloud,
        extras: &[&str],
    ) -> Result<ExtraValues, PlyError> {
        match self.layout {
            Layout::Plain(plain) => plain.read_into(cloud, extras),
            Layout::Compressed(compressed) => {
                compressed.read_into(cloud);
                Ok(vec![None; extras.len()])
            }
        }
    }
}

impl<R: BufRead> Plain<R> {
    /// [`SplatPly::read_into`].
    fn read_into(self, cloud: &mut SplatCloud, extras: &[&str]) -> Result<ExtraValues, PlyError> {
        let count = self.count;
        let extra_columns: Vec<Option<usize>> = extras
            .iter()
            .map(|e| self.names.iter().position(|n| n == e))
            .collect();
        let mut extra_values: ExtraValues = extra_columns
            .iter()
            .map(|c| c.map(|_| Vec::with_capacity(count)))
            .collect();
        // A missing Mip-Splatting filter is the same as a zero-sized one.
        if self.columns.filter_3d.is_some() && cloud.filter_3d.is_none() {
            cloud.filter_3d = Some(vec![0.0; cloud.len()].into());
        }
        let columns = &self.columns;
        let push = |row: &[f32]| {
            push_row(cloud, columns, row);
            for (values, col) in extra_values.iter_mut().zip(&extra_columns) {
                if let (Some(values), Some(col)) = (values, col) {
                    values.push(row[*col]);
                }
            }
        };

        match self.format {
            Format::Ascii => each_ascii_row(self.body, self.types.len(), count, push)?,
            format => {
                let big_endian = format == Format::BinaryBigEndian;
                each_binary_row(self.body, &self.types, big_endian, count, push)?;
            }
        }
        Ok(extra_values)
    }
}

/// Reads `count` rows of `values` numbers each from `body`, handing each to
/// `push`.
fn each_ascii_row(
    mut body: impl BufRead,
    values: usize,
    count: usize,
    mut push: impl FnMut(&[f32]),
) -> Result<(), PlyError> {
    // Rows are told apart by their number of values alone: a line may hold
    // several, or part of one.
    let mut row = Vec::with_capacity(values);
    let mut line = Vec::new();
    let mut read = 0;
    while read < count {
        line.clear();
        if body.read_until(b'\n', &mut line)? == 0 {
            return Err(PlyError::UnexpectedEof);
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| PlyError::BadHeader("ASCII body is not valid UTF-8".into()))?;
        for tok in text.split_ascii_whitespace() {
            let value = tok.parse();
            row.push(value.map_err(|_| PlyError::BadAsciiValue(tok.to_owned()))?);
            if row.len() == values {
                push(&row);
                row.clear();
                read += 1;
                if read == count {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// Reads `count` binary rows from `body`, a value of each of `types` in each,
/// handing each to `push`.
fn each_binary_row(
    mut body: impl Read,
    types: &[ScalarType],
    big_endian: bool,
    count: usize,
    mut push: impl FnMut(&[f32]),
) -> Result<(), PlyError> {
    let stride: usize = types.iter().map(|t| t.size()).sum();
    let all_le_f32 = !big_endian && types.iter().all(|t| *t == ScalarType::F32);
    let mut row = vec![0f32; types.len()];
    let at_once = (PIECE / stride).max(1).min(count);
    let mut piece = vec![0; at_once * stride];
    let mut left = count;
    while left > 0 {
        let records = &mut piece[..at_once.min(left) * stride];
        body.read_exact(records)?;
        for record in records.chunks_exact(stride) {
            if all_le_f32 {
                // Fast path: the common case of all-float little-endian files.
                let (floats, _) = record.as_chunks::<4>();
                for (value, bytes) in row.iter_mut().zip(floats) {
                    *value = f32::from_le_bytes(*bytes);
                }
            } else {
                let mut offset = 0;
                for (value, ty) in row.iter_mut().zip(types) {
                    let size = ty.size();
                    *value = ty.read(&record[offset..offset + size], big_endian);
                    offset += size;
                }
            }
            push(&row);
        }
        left -= records.len() / stride;
    }
    Ok(())
}

fn push_row(cloud: &mut SplatCloud, c: &Columns, row: &[f32]) {
    let get3 = |i: [usize; 3]| [row[i[0]], row[i[1]], row[i[2]]];
    cloud.positions.push(get3(c.position));
    cloud.scales.push(get3(c.scale));
    cloud.rotations.push([
        row[c.rotation[0]],
        row[c.rotation[1]],
        row[c.rotation[2]],
        row[c.rotation[3]],
    ]);
    cloud.opacities.push(row[c.opacity]);
    cloud.sh_dc.push(get3(c.sh_dc));
    let (from, to) = (c.sh_rest.len() / 3, cloud.sh_rest_count() / 3);
    if from == to {
        cloud.sh_rest.extend(c.sh_rest.iter().map(|&i| row[i]));
    } else {
        // Channel-major: each channel keeps its lowest coefficients.
        cloud.sh_rest.extend((0..3).flat_map(|ch| {
            (0..to).map(move |k| {
                if k < from {
                    row[c.sh_rest[ch * from + k]]
                } else {
                    0.0
                }
            })
        }));
    }
    if let Some(filter) = cloud.filter_3d.as_mut() {
        filter.push(c.filter_3d.map_or(0.0, |col| row[col]));
    }
}

/// Reads `body` past every record of `element`.
fn skip_element(
    body: &mut impl BufRead,
    element: &Element,
    format: Format,
) -> Result<(), PlyError> {
    if format == Format::Ascii {
        // ASCII PLY has one record per line.
        let mut line = Vec::new();
        for _ in 0..element.count {
            line.clear();
            body.read_until(b'\n', &mut line)?;
            if !line.ends_with(b"\n") {
                return Err(PlyError::UnexpectedEof);
            }
        }
        return Ok(());
    }
    let big_endian = format == Format::BinaryBigEndian;
    for _ in 0..element.count {
        for p in &element.properties {
            let bytes = match p {
                Property::Scalar { ty, .. } => ty.size() as u64,
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    let mut n = [0; 8];
                    let n = &mut n[..count_ty.size()];
                    body.read_exact(n)?;
                    let n = count_ty.read(n, big_endian) as u64;
                    n.saturating_mul(item_ty.size() as u64)
                }
            };
            skip(body, bytes)?;
        }
    }
    Ok(())
}

/// Reads `body` past `bytes` bytes.
fn skip(body: &mut impl BufRead, mut bytes: u64) -> Result<(), PlyError> {
    while bytes > 0 {
        let held = body.fill_buf()?.len();
        if held == 0 {
            return Err(PlyError::UnexpectedEof);
        }
        let skipped = held.min(usize::try_from(bytes).unwrap_or(usize::MAX));
        body.consume(skipped);
        bytes -= skipped as u64;
    }
    Ok(())
}

/// What a PLY file holds, as its header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlyKind {
    /// 3DGS splats.
    Splats,
    /// PlayCanvas's compressed splats.
    CompressedSplats,
    /// A mesh: it has faces.
    Mesh,
    /// Neither: a point cloud, say.
    Other,
}

impl PlyKind {
    /// What `file` holds; `None` if it isn't a PLY, or its header is broken.
    pub fn of(mut file: impl BufRead + Seek) -> Option<Self> {
        let size = crate::size_of(&mut file).ok()?;
        let elements = parse_header(&mut file, size).ok()?.elements;
        let splats = |e: &Element| {
            let has = |wanted: &&str| {
                (e.properties.iter())
                    .any(|p| matches!(p, Property::Scalar { name, .. } if name == wanted))
            };
            e.name == "vertex" && ["scale_0", "opacity", "rot_0"].iter().all(has)
        };
        Some(if elements.iter().any(compressed::is_packed_vertex) {
            Self::CompressedSplats
        } else if elements.iter().any(splats) {
            Self::Splats
        } else if elements.iter().any(|e| e.name == "face" && e.count > 0) {
            Self::Mesh
        } else {
            Self::Other
        })
    }
}

/// Writes a standard binary 3DGS PLY file (the layout the reference trainer
/// writes, readable by every splat tool). Keeps `filter_3D` if present, and
/// says `antialiased` in a `SplatRenderMode: mip` comment.
pub fn write_splat_ply(
    cloud: &SplatCloud,
    antialiased: bool,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let sh_rest_count = cloud.sh_rest_count();
    write_rows(cloud, 0..cloud.len(), sh_rest_count, &[], antialiased, out)
}

/// The first lines of a splat PLY's header. `antialiased` is written as
/// splat-transform and Brush say it, which [`is_mip_comment`] reads.
fn header_start(antialiased: bool) -> String {
    let mut header =
        String::from("ply\nformat binary_little_endian 1.0\ncomment Written by Gausswerk\n");
    if antialiased {
        header += "comment SplatRenderMode: mip\n";
    }
    header
}

/// An extra per-splat vertex property, written as a float after the
/// standard ones: its name and its value for a splat index.
pub type PlyExtra<'a> = (&'a str, &'a dyn Fn(usize) -> f32);

/// Writes the splats at `rows` (indices into `cloud`, in that order) with
/// `sh_rest_count` SH rest coefficients each (fewer than the cloud's drops
/// the higher bands), and `extras` as further properties. Other tools
/// ignore properties they don't know, so the file stays a standard 3DGS PLY.
pub fn write_splat_ply_rows(
    cloud: &SplatCloud,
    rows: impl ExactSizeIterator<Item = usize>,
    sh_rest_count: usize,
    extras: &[PlyExtra],
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    write_rows(cloud, rows, sh_rest_count, extras, false, out)
}

/// [`write_splat_ply_rows`], with whether to say the splats are `antialiased`.
fn write_rows(
    cloud: &SplatCloud,
    rows: impl ExactSizeIterator<Item = usize>,
    sh_rest_count: usize,
    extras: &[PlyExtra],
    antialiased: bool,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let mut header = header_start(antialiased);
    header += &format!("element vertex {}\n", rows.len());
    let mut names: Vec<String> = [
        "x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2",
    ]
    .map(String::from)
    .to_vec();
    names.extend((0..sh_rest_count).map(|k| format!("f_rest_{k}")));
    names.extend(
        [
            "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ]
        .map(String::from),
    );
    if cloud.filter_3d.is_some() {
        names.push("filter_3D".into());
    }
    names.extend(extras.iter().map(|(name, _)| name.to_string()));
    for name in &names {
        header += &format!("property float {name}\n");
    }
    header += "end_header\n";
    out.write_all(header.as_bytes())?;

    let n = cloud.sh_rest_count();
    let mut row: Vec<f32> = Vec::with_capacity(names.len());
    // Buffer a block of rows at a time: one write per splat would be slow.
    let mut block: Vec<u8> = Vec::with_capacity(names.len() * 4 * 4096);
    for i in rows {
        row.clear();
        row.extend(cloud.positions[i]);
        row.extend([0.0; 3]);
        row.extend(cloud.sh_dc[i]);
        let rest = cloud.sh_rest.row(i);
        if sh_rest_count == n {
            row.extend_from_slice(rest);
        } else {
            row.extend(convert_sh_rest(rest, sh_rest_count));
        }
        row.push(cloud.opacities[i]);
        row.extend(cloud.scales[i]);
        row.extend(cloud.rotations[i]);
        if let Some(filter) = &cloud.filter_3d {
            row.push(filter[i]);
        }
        row.extend(extras.iter().map(|(_, value)| value(i)));
        for v in &row {
            block.extend(v.to_le_bytes());
        }
        if block.len() >= names.len() * 4 * 4096 {
            out.write_all(&block)?;
            block.clear();
        }
    }
    out.write_all(&block)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROPS: &[&str] = &[
        "x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2", "f_rest_0", "f_rest_1",
        "f_rest_2", "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
    ];

    fn header(format: &str, count: usize) -> String {
        let mut h = format!("ply\nformat {format} 1.0\nelement vertex {count}\n");
        for p in PROPS {
            h += &format!("property float {p}\n");
        }
        h + "end_header\n"
    }

    fn row(i: usize) -> Vec<f32> {
        (0..PROPS.len()).map(|j| (i * 100 + j) as f32).collect()
    }

    fn check(cloud: &SplatCloud) {
        assert_eq!(cloud.len(), 2);
        assert_eq!(cloud.sh_rest_count(), 3);
        assert_eq!(cloud.positions[1], [100.0, 101.0, 102.0]);
        assert_eq!(cloud.sh_dc[0], [6.0, 7.0, 8.0]);
        assert_eq!(cloud.sh_rest.row(1), [109.0, 110.0, 111.0]);
        assert_eq!(cloud.opacities[1], 112.0);
        assert_eq!(cloud.scales[0], [13.0, 14.0, 15.0]);
        assert_eq!(cloud.rotations[1], [116.0, 117.0, 118.0, 119.0]);
    }

    #[test]
    fn binary_little_endian() {
        let mut data = header("binary_little_endian", 2).into_bytes();
        for i in 0..2 {
            for v in row(i) {
                data.extend(v.to_le_bytes());
            }
        }
        check(&read_splat_ply(&data).unwrap());
    }

    #[test]
    fn binary_big_endian() {
        let mut data = header("binary_big_endian", 2).into_bytes();
        for i in 0..2 {
            for v in row(i) {
                data.extend(v.to_be_bytes());
            }
        }
        check(&read_splat_ply(&data).unwrap());
    }

    #[test]
    fn ascii() {
        let mut text = header("ascii", 2);
        for i in 0..2 {
            let line: Vec<String> = row(i).iter().map(|v| v.to_string()).collect();
            text += &(line.join(" ") + "\n");
        }
        check(&read_splat_ply(text.as_bytes()).unwrap());
    }

    /// Splats of more than one [`PIECE`], and none after it, at its ends too.
    #[test]
    fn splats_are_read_a_piece_at_a_time() {
        let per_piece = PIECE / (4 * PROPS.len());
        for count in [per_piece - 1, per_piece, per_piece + 1, 2 * per_piece] {
            let mut data = header("binary_little_endian", count).into_bytes();
            for i in 0..count {
                for k in 0..PROPS.len() {
                    data.extend(((i * PROPS.len() + k) as f32).to_le_bytes());
                }
            }
            let cloud = read_splat_ply(&data).unwrap();
            assert_eq!(cloud.len(), count);
            let x = |i: usize| (i * PROPS.len()) as f32;
            assert!((0..count).all(|i| cloud.positions[i][0] == x(i)));
        }
    }

    #[test]
    fn truncated() {
        let mut data = header("binary_little_endian", 2).into_bytes();
        data.extend([0u8; 10]);
        assert!(matches!(
            read_splat_ply(&data),
            Err(PlyError::UnexpectedEof)
        ));
    }

    #[test]
    fn reads_mip_splatting_filter_3d() {
        let mut text = String::from(
            "ply
format ascii 1.0
element vertex 1
",
        );
        for p in PROPS.iter().chain(&["filter_3D"]) {
            text += &format!(
                "property float {p}
"
            );
        }
        text += "end_header
";
        let line: Vec<String> = row(0)
            .iter()
            .chain(&[0.25])
            .map(|v| v.to_string())
            .collect();
        text += &(line.join(" ")
            + "
");
        let cloud = read_splat_ply(text.as_bytes()).unwrap();
        assert_eq!(cloud.filter_3d, Some(vec![0.25].into()));
        // Files without the column report `None`.
        let plain = header("ascii", 0);
        assert_eq!(read_splat_ply(plain.as_bytes()).unwrap().filter_3d, None);
    }

    #[test]
    fn a_mip_render_mode_comment_marks_the_splats_antialiased() {
        let plain = header("ascii", 0);
        assert!(!SplatPly::parse(plain.as_bytes()).unwrap().antialiased());
        for comment in ["SplatRenderMode: mip", "splatrendermode:MIP"] {
            let text = plain.replacen(
                "element",
                &format!(
                    "comment {comment}
element"
                ),
                1,
            );
            assert!(
                SplatPly::parse(text.as_bytes()).unwrap().antialiased(),
                "{comment}"
            );
        }
        let classic = plain.replacen(
            "element",
            "comment SplatRenderMode: classic
element",
            1,
        );
        assert!(!SplatPly::parse(classic.as_bytes()).unwrap().antialiased());
    }

    #[test]
    fn fewer_sh_bands_are_written_and_padded_when_read_into_a_wider_cloud() {
        // Two SH-2 splats (8 coefficients per channel), the second with a
        // Mip-Splatting filter.
        let mut cloud = SplatCloud::with_capacity(2, 24);
        for i in 0..2 {
            cloud.positions.push([i as f32; 3]);
            cloud.scales.push([0.0; 3]);
            cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
            cloud.opacities.push(0.0);
            cloud.sh_dc.push([0.0; 3]);
            cloud.sh_rest.extend((0..24).map(|k| (i * 100 + k) as f32));
        }
        cloud.filter_3d = Some(vec![0.0, 0.5].into());
        // Keep band 1: the first 3 coefficients of each channel.
        let mut bytes = Vec::new();
        write_splat_ply_rows(&cloud, [1].into_iter(), 9, &[], &mut bytes).unwrap();
        let ply = SplatPly::parse(&bytes).unwrap();
        assert_eq!((ply.len(), ply.sh_rest_count()), (1, 9));
        assert!(ply.has_filter_3d());

        // Read after a splat without a filter into an SH-3 cloud.
        let mut wide = SplatCloud::with_capacity(0, 45);
        wide.positions.push([9.0; 3]);
        wide.scales.push([0.0; 3]);
        wide.rotations.push([1.0, 0.0, 0.0, 0.0]);
        wide.opacities.push(0.0);
        wide.sh_dc.push([0.0; 3]);
        wide.sh_rest.extend([0.0; 45]);
        ply.read_into(&mut wide, &[]).unwrap();
        assert_eq!(wide.len(), 2);
        assert_eq!(wide.positions[1], [1.0; 3]);
        let rest = wide.sh_rest.row(1);
        for ch in 0..3 {
            let expect: Vec<f32> = (0..15)
                .map(|k| {
                    if k < 3 {
                        (100 + ch * 8 + k) as f32
                    } else {
                        0.0
                    }
                })
                .collect();
            assert_eq!(rest[ch * 15..(ch + 1) * 15], expect[..], "channel {ch}");
        }
        assert_eq!(wide.filter_3d, Some(vec![0.0, 0.5].into()));
    }

    #[test]
    fn plain_point_cloud_is_rejected() {
        let data = b"ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n1 2 3\n";
        assert!(matches!(
            read_splat_ply(data),
            Err(PlyError::MissingProperty(_))
        ));
        assert_eq!(
            PlyKind::of(std::io::Cursor::new(data)),
            Some(PlyKind::Other)
        );
    }
}
