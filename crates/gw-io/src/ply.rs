//! Reader for 3D Gaussian Splatting PLY files, as written by the original 3DGS
//! training code and most tools derived from it.
//!
//! The reader works on an in-memory byte slice so the same code runs natively
//! and in the browser (where files arrive as bytes, not paths).

use std::fmt;

use gw_core::{SplatCloud, convert_sh_rest};

mod compressed;

pub use compressed::write_compressed_ply;

#[derive(Debug)]
pub enum PlyError {
    NotPly,
    BadHeader(String),
    UnsupportedFormat(String),
    MissingProperty(&'static str),
    UnexpectedEof,
    BadAsciiValue(String),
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
        }
    }
}

impl std::error::Error for PlyError {}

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
    /// Byte offset where the body starts.
    body_offset: usize,
}

fn parse_header(data: &[u8]) -> Result<Header, PlyError> {
    if !data.starts_with(b"ply") {
        return Err(PlyError::NotPly);
    }
    const END: &[u8] = b"end_header";
    let end = data
        .windows(END.len())
        .position(|w| w == END)
        .ok_or_else(|| PlyError::BadHeader("no `end_header`".into()))?;
    // The body starts after the newline that ends the `end_header` line.
    let newline = data[end..]
        .iter()
        .position(|&b| b == b'\n')
        .ok_or(PlyError::UnexpectedEof)?;
    let body_offset = end + newline + 1;

    let text = std::str::from_utf8(&data[..end])
        .map_err(|_| PlyError::BadHeader("header is not valid UTF-8".into()))?;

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
    let mut least = 0usize;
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
        least = least.saturating_add(e.count.saturating_mul(row));
        // The last line may lack its newline. Too few bytes: cut short.
        if least.saturating_sub(1) > data.len() - body_offset {
            return Err(PlyError::UnexpectedEof);
        }
    }

    Ok(Header {
        format,
        elements,
        comments,
        body_offset,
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
/// ([`SplatPly::read_into`]).
pub struct SplatPly<'a> {
    layout: Layout<'a>,
    /// The header says the splats were trained with anti-aliasing.
    mip_comment: bool,
}

/// How a file stores its splats.
enum Layout<'a> {
    Plain(Plain<'a>),
    Compressed(compressed::Compressed<'a>),
}

/// A 3DGS PLY's vertex element: a value per property.
struct Plain<'a> {
    /// The vertex records and whatever follows them.
    body: &'a [u8],
    format: Format,
    count: usize,
    names: Vec<String>,
    types: Vec<ScalarType>,
    columns: Columns,
}

impl<'a> SplatPly<'a> {
    /// Reads the header of `data`.
    pub fn parse(data: &'a [u8]) -> Result<Self, PlyError> {
        let header = parse_header(data)?;
        let mip_comment = header.comments.iter().any(|c| is_mip_comment(c));
        if header.elements.iter().any(compressed::is_packed_vertex) {
            return Ok(Self {
                layout: Layout::Compressed(compressed::Compressed::parse(data, &header)?),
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

        let mut body = &data[header.body_offset..];
        // Skip elements stored before `vertex` (rare in practice).
        for element in &header.elements[..vertex_index] {
            body = skip_element(body, element, header.format)?;
        }

        Ok(Self {
            layout: Layout::Plain(Plain {
                body,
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
    pub fn read(&self, extras: &[&str]) -> Result<(SplatCloud, ExtraValues), PlyError> {
        let mut cloud = SplatCloud::with_capacity(self.len(), self.sh_rest_count());
        if self.has_filter_3d() {
            cloud.filter_3d = Some(Vec::with_capacity(self.len()));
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
        &self,
        cloud: &mut SplatCloud,
        extras: &[&str],
    ) -> Result<ExtraValues, PlyError> {
        match &self.layout {
            Layout::Plain(plain) => plain.read_into(cloud, extras),
            Layout::Compressed(compressed) => {
                compressed.read_into(cloud);
                Ok(vec![None; extras.len()])
            }
        }
    }
}

impl Plain<'_> {
    /// [`SplatPly::read_into`].
    fn read_into(&self, cloud: &mut SplatCloud, extras: &[&str]) -> Result<ExtraValues, PlyError> {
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
            cloud.filter_3d = Some(vec![0.0; cloud.len()]);
        }
        let columns = &self.columns;
        let mut push = |cloud: &mut SplatCloud, row: &[f32]| {
            push_row(cloud, columns, row);
            for (values, col) in extra_values.iter_mut().zip(&extra_columns) {
                if let (Some(values), Some(col)) = (values, col) {
                    values.push(row[*col]);
                }
            }
        };

        let mut row = vec![0f32; self.names.len()];
        match self.format {
            Format::Ascii => {
                let text = std::str::from_utf8(self.body)
                    .map_err(|_| PlyError::BadHeader("ASCII body is not valid UTF-8".into()))?;
                let mut tokens = text.split_ascii_whitespace();
                for _ in 0..count {
                    for value in row.iter_mut() {
                        let tok = tokens.next().ok_or(PlyError::UnexpectedEof)?;
                        *value = tok
                            .parse()
                            .map_err(|_| PlyError::BadAsciiValue(tok.to_owned()))?;
                    }
                    push(cloud, &row);
                }
            }
            Format::BinaryLittleEndian | Format::BinaryBigEndian => {
                let big_endian = self.format == Format::BinaryBigEndian;
                let types = &self.types;
                let stride: usize = types.iter().map(|t| t.size()).sum();
                let needed = stride.checked_mul(count).ok_or(PlyError::UnexpectedEof)?;
                if self.body.len() < needed {
                    return Err(PlyError::UnexpectedEof);
                }
                let all_le_f32 = !big_endian && types.iter().all(|t| *t == ScalarType::F32);
                for record in self.body[..needed].chunks_exact(stride) {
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
                    push(cloud, &row);
                }
            }
        }

        Ok(extra_values)
    }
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
    let (from, to) = (c.sh_rest.len() / 3, cloud.sh_rest_count / 3);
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

/// Returns `body` advanced past every record of `element`.
fn skip_element<'a>(
    body: &'a [u8],
    element: &Element,
    format: Format,
) -> Result<&'a [u8], PlyError> {
    if format == Format::Ascii {
        // ASCII PLY has one record per line.
        let mut rest = body;
        for _ in 0..element.count {
            let nl = rest
                .iter()
                .position(|&b| b == b'\n')
                .ok_or(PlyError::UnexpectedEof)?;
            rest = &rest[nl + 1..];
        }
        return Ok(rest);
    }
    let big_endian = format == Format::BinaryBigEndian;
    let mut offset = 0;
    for _ in 0..element.count {
        for p in &element.properties {
            match p {
                Property::Scalar { ty, .. } => offset += ty.size(),
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    let bytes = body
                        .get(offset..offset + count_ty.size())
                        .ok_or(PlyError::UnexpectedEof)?;
                    let n = count_ty.read(bytes, big_endian) as usize;
                    offset += count_ty.size() + n * item_ty.size();
                }
            }
        }
    }
    body.get(offset..).ok_or(PlyError::UnexpectedEof)
}

/// Whether `data` is a 3DGS splat PLY or a compressed one (rather than a
/// mesh or point cloud).
pub fn is_splat_ply(data: &[u8]) -> bool {
    let Ok(header) = parse_header(data) else {
        return false;
    };
    header.elements.iter().any(|e| {
        compressed::is_packed_vertex(e)
            || e.name == "vertex"
                && ["scale_0", "opacity", "rot_0"].iter().all(|wanted| {
                    e.properties
                        .iter()
                        .any(|p| matches!(p, Property::Scalar { name, .. } if name == wanted))
                })
    })
}

/// Whether `data` is PlayCanvas's compressed PLY.
pub fn is_compressed_ply(data: &[u8]) -> bool {
    parse_header(data).is_ok_and(|h| h.elements.iter().any(compressed::is_packed_vertex))
}

/// Whether `data` is a PLY with faces.
pub fn is_mesh_ply(data: &[u8]) -> bool {
    parse_header(data).is_ok_and(|h| h.elements.iter().any(|e| e.name == "face" && e.count > 0))
}

/// The body of a PLY file, read one value at a time.
enum Body<'a> {
    Ascii(std::str::SplitAsciiWhitespace<'a>),
    Binary {
        data: &'a [u8],
        pos: usize,
        big_endian: bool,
    },
}

impl<'a> Body<'a> {
    fn new(data: &'a [u8], header: &Header) -> Result<Self, PlyError> {
        let body = &data[header.body_offset..];
        Ok(match header.format {
            Format::Ascii => Self::Ascii(
                std::str::from_utf8(body)
                    .map_err(|_| PlyError::BadHeader("ASCII body is not valid UTF-8".into()))?
                    .split_ascii_whitespace(),
            ),
            format => Self::Binary {
                data: body,
                pos: 0,
                big_endian: format == Format::BinaryBigEndian,
            },
        })
    }

    fn next(&mut self, ty: ScalarType) -> Result<f64, PlyError> {
        match self {
            Self::Ascii(tokens) => {
                let tok = tokens.next().ok_or(PlyError::UnexpectedEof)?;
                tok.parse()
                    .map_err(|_| PlyError::BadAsciiValue(tok.to_owned()))
            }
            Self::Binary {
                data,
                pos,
                big_endian,
            } => {
                let bytes = data
                    .get(*pos..*pos + ty.size())
                    .ok_or(PlyError::UnexpectedEof)?;
                *pos += ty.size();
                Ok(ty.read_f64(bytes, *big_endian))
            }
        }
    }
}

/// Reads a PLY mesh: vertices with optional normals, colors and texture
/// coordinates (per vertex, or per face corner as MeshLab writes them), and
/// polygon faces. A texture named in a `comment TextureFile` line is loaded
/// through `resolve`.
pub fn read_mesh_ply(
    data: &[u8],
    resolve: crate::mesh::Resolver,
) -> Result<gw_core::mesh::MeshScene, crate::IoError> {
    use gw_core::mesh::{Material, Mesh, MeshScene, Primitive, TextureRef};
    use std::sync::Arc;

    let header = parse_header(data)?;
    let mut body = Body::new(data, &header)?;

    let mut columns: [Vec<f32>; 12] = Default::default();
    // Scale that maps each color column to 0–1, by its type.
    let mut color_scale = [1.0f32; 12];
    let mut indices: Vec<u32> = Vec::new();
    // Per face corner, in the order of `indices`.
    let mut corner_uvs: Vec<[f32; 2]> = Vec::new();
    for element in &header.elements {
        match element.name.as_str() {
            "vertex" => read_vertices(&mut body, element, &mut columns, &mut color_scale)?,
            "face" => read_faces(&mut body, element, &mut indices, &mut corner_uvs)?,
            _ => skip_element_values(&mut body, element)?,
        }
    }

    let [x, y, z, nx, ny, nz, r, g, b, a, u, v] = &columns;
    let n = x.len();
    if n == 0 || y.len() != n || z.len() != n {
        return Err(PlyError::MissingProperty("x").into());
    }
    if indices.is_empty() {
        return Err(crate::IoError::Unsupported(
            "PLY point clouds without faces (that aren't Gaussian splats)".into(),
        ));
    }
    let full = |c: &Vec<f32>| c.len() == n;
    let mut positions: Vec<[f32; 3]> = (0..n).map(|i| [x[i], y[i], z[i]]).collect();
    let mut normals: Option<Vec<[f32; 3]>> =
        (full(nx) && full(ny) && full(nz)).then(|| (0..n).map(|i| [nx[i], ny[i], nz[i]]).collect());
    let mut colors: Option<Vec<[f32; 4]>> = (full(r) && full(g) && full(b)).then(|| {
        let (sr, sg, sb, sa) = (
            color_scale[6],
            color_scale[7],
            color_scale[8],
            color_scale[9],
        );
        (0..n)
            .map(|i| {
                let alpha = if full(a) { a[i] * sa } else { 1.0 };
                let [r, g, b] = [r[i] * sr, g[i] * sg, b[i] * sb]
                    .map(|c| gw_core::color::srgb_to_linear(c.clamp(0.0, 1.0)));
                [r, g, b, alpha.clamp(0.0, 1.0)]
            })
            .collect()
    });
    let mut uvs: Option<Vec<[f32; 2]>> =
        (full(u) && full(v)).then(|| (0..n).map(|i| [u[i], 1.0 - v[i]]).collect());

    // Texture coordinates per face corner: every corner gets its own vertex.
    if corner_uvs.len() == indices.len() {
        let pick = |i: &u32| *i as usize;
        let valid = indices.iter().all(|&i| (i as usize) < n);
        if valid {
            positions = indices.iter().map(|i| positions[pick(i)]).collect();
            normals = normals.map(|nr| indices.iter().map(|i| nr[pick(i)]).collect());
            colors = colors.map(|c| indices.iter().map(|i| c[pick(i)]).collect());
            uvs = Some(std::mem::take(&mut corner_uvs));
            indices = (0..positions.len() as u32).collect();
        }
    }

    let texture = header
        .comments
        .iter()
        .find_map(|c| c.strip_prefix("TextureFile"))
        .map(str::trim)
        .and_then(|file| match resolve(file) {
            Some(bytes) => crate::mesh::decode_texture(file, &bytes)
                .inspect_err(|e| log::warn!("{e}"))
                .ok(),
            None => {
                log::warn!("PLY texture not found: {file}");
                None
            }
        });
    let material = Material {
        name: "PLY".into(),
        roughness: 0.8,
        // PLY has no notion of one-sided faces, and scans are often open.
        double_sided: true,
        base_color_texture: texture.filter(|_| uvs.is_some()).map(TextureRef::new),
        ..Default::default()
    };
    let mut primitive = Primitive::new(positions, normals, indices, Arc::new(material));
    primitive.uvs[0] = uvs;
    primitive.colors = colors;
    Ok(MeshScene::single(Mesh::new("PLY mesh", vec![primitive])))
}

/// The vertex properties [`read_mesh_ply`] reads, by the names different
/// tools give them: position, normal, color with alpha, texture coordinates.
const MESH_VERTEX_COLUMNS: [&[&str]; 12] = [
    &["x"],
    &["y"],
    &["z"],
    &["nx", "normal_x"],
    &["ny", "normal_y"],
    &["nz", "normal_z"],
    &["red", "r", "diffuse_red"],
    &["green", "g", "diffuse_green"],
    &["blue", "b", "diffuse_blue"],
    &["alpha", "a", "diffuse_alpha"],
    &["s", "u", "texture_u", "texture_s"],
    &["t", "v", "texture_v", "texture_t"],
];

/// Reads the vertex `element` into `columns`, one per
/// [`MESH_VERTEX_COLUMNS`] entry (left empty if the file has none), and sets
/// the scale that maps each to 0–1 by its type, for colors.
fn read_vertices(
    body: &mut Body,
    element: &Element,
    columns: &mut [Vec<f32>; 12],
    color_scale: &mut [f32; 12],
) -> Result<(), PlyError> {
    // For each property: which column it fills, if any.
    let slots: Vec<Option<usize>> = element
        .properties
        .iter()
        .map(|p| match p {
            Property::Scalar { name, ty } => {
                let slot = MESH_VERTEX_COLUMNS
                    .iter()
                    .position(|names| names.contains(&name.as_str()))?;
                color_scale[slot] = match ty {
                    ScalarType::U8 => 1.0 / 255.0,
                    ScalarType::U16 => 1.0 / 65535.0,
                    _ => 1.0,
                };
                Some(slot)
            }
            Property::List { .. } => None,
        })
        .collect();
    for (slot, column) in columns.iter_mut().enumerate() {
        if slots.contains(&Some(slot)) {
            column.reserve(element.count);
        }
    }
    for _ in 0..element.count {
        for (p, slot) in element.properties.iter().zip(&slots) {
            match p {
                Property::Scalar { ty, .. } => {
                    let v = body.next(*ty)?;
                    if let Some(slot) = slot {
                        columns[*slot].push(v as f32);
                    }
                }
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    for _ in 0..body.next(*count_ty)? as usize {
                        body.next(*item_ty)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Reads the face `element`, fan-triangulated (exact for the convex
/// polygons PLY files hold in practice), into `indices`, and texture
/// coordinates per corner (as MeshLab writes them), if each face has them,
/// into `corner_uvs`.
fn read_faces(
    body: &mut Body,
    element: &Element,
    indices: &mut Vec<u32>,
    corner_uvs: &mut Vec<[f32; 2]>,
) -> Result<(), PlyError> {
    let mut polygon: Vec<u32> = Vec::new();
    let mut polygon_uvs: Vec<f32> = Vec::new();
    for _ in 0..element.count {
        read_polygon(body, element, &mut polygon, &mut polygon_uvs)?;
        let has_uvs = polygon_uvs.len() == polygon.len() * 2;
        for k in 1..polygon.len().saturating_sub(1) {
            for corner in [0, k, k + 1] {
                indices.push(polygon[corner]);
                if has_uvs {
                    let uv = &polygon_uvs[2 * corner..][..2];
                    corner_uvs.push([uv[0], 1.0 - uv[1]]);
                }
            }
        }
    }
    Ok(())
}

/// Reads one face record: its vertex indices into `polygon` and its texture
/// coordinates (u, v per corner) into `uvs`, both cleared first.
fn read_polygon(
    body: &mut Body,
    element: &Element,
    polygon: &mut Vec<u32>,
    uvs: &mut Vec<f32>,
) -> Result<(), PlyError> {
    polygon.clear();
    uvs.clear();
    for p in &element.properties {
        match p {
            Property::Scalar { ty, .. } => {
                body.next(*ty)?;
            }
            Property::List {
                name,
                count_ty,
                item_ty,
            } => {
                let n = body.next(*count_ty)? as usize;
                // Some(true) for the vertex indices, Some(false) for the
                // texture coordinates.
                let target = match name.as_str() {
                    "vertex_indices" | "vertex_index" => Some(true),
                    "texcoord" => Some(false),
                    _ => None,
                };
                for _ in 0..n {
                    let v = body.next(*item_ty)?;
                    match target {
                        Some(true) => polygon.push(v as u32),
                        Some(false) => uvs.push(v as f32),
                        None => {}
                    }
                }
            }
        }
    }
    Ok(())
}

/// Reads past every record of `element`.
fn skip_element_values(body: &mut Body, element: &Element) -> Result<(), PlyError> {
    for _ in 0..element.count {
        for p in &element.properties {
            match p {
                Property::Scalar { ty, .. } => {
                    body.next(*ty)?;
                }
                Property::List {
                    count_ty, item_ty, ..
                } => {
                    for _ in 0..body.next(*count_ty)? as usize {
                        body.next(*item_ty)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Writes a standard binary 3DGS PLY file (the layout the reference trainer
/// writes, readable by every splat tool). Keeps `filter_3D` if present.
pub fn write_splat_ply(cloud: &SplatCloud, out: &mut impl std::io::Write) -> std::io::Result<()> {
    write_splat_ply_rows(cloud, 0..cloud.len(), cloud.sh_rest_count, &[], out)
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
    let mut header = format!(
        "ply\nformat binary_little_endian 1.0\ncomment Written by Gausswerk\nelement vertex {}\n",
        rows.len()
    );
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

    let n = cloud.sh_rest_count;
    let mut row: Vec<f32> = Vec::with_capacity(names.len());
    // Buffer a block of rows at a time: one write per splat would be slow.
    let mut block: Vec<u8> = Vec::with_capacity(names.len() * 4 * 4096);
    for i in rows {
        row.clear();
        row.extend(cloud.positions[i]);
        row.extend([0.0; 3]);
        row.extend(cloud.sh_dc[i]);
        let rest = &cloud.sh_rest[i * n..(i + 1) * n];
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
        assert_eq!(cloud.sh_rest_count, 3);
        assert_eq!(cloud.positions[1], [100.0, 101.0, 102.0]);
        assert_eq!(cloud.sh_dc[0], [6.0, 7.0, 8.0]);
        assert_eq!(&cloud.sh_rest[3..6], &[109.0, 110.0, 111.0]);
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
        assert_eq!(cloud.filter_3d, Some(vec![0.25]));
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
        cloud.filter_3d = Some(vec![0.0, 0.5]);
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
        let rest = &wide.sh_rest[45..];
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
        assert_eq!(wide.filter_3d, Some(vec![0.0, 0.5]));
    }

    #[test]
    fn plain_point_cloud_is_rejected() {
        let data = b"ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n1 2 3\n";
        assert!(matches!(
            read_splat_ply(data),
            Err(PlyError::MissingProperty(_))
        ));
        assert!(!is_splat_ply(data) && !is_mesh_ply(data));
    }

    #[test]
    fn ascii_mesh_with_colors_and_a_quad() {
        let data = "ply
format ascii 1.0
comment made by hand
element vertex 4
property float x
property float y
property float z
property uchar red
property uchar green
property uchar blue
element face 1
property list uchar int vertex_indices
end_header
0 0 0 255 0 0
1 0 0 255 0 0
1 1 0 255 0 0
0 1 0 255 0 0
4 0 1 2 3
";
        assert!(is_mesh_ply(data.as_bytes()) && !is_splat_ply(data.as_bytes()));
        let scene = read_mesh_ply(data.as_bytes(), &crate::mesh::no_files).unwrap();
        let p = &scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.indices, [0, 1, 2, 0, 2, 3]);
        assert_eq!(p.colors.as_ref().unwrap()[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(p.normals[0], [0.0, 0.0, 1.0]);
    }

    #[test]
    fn binary_mesh_with_corner_texcoords_and_texture() {
        let mut data = b"ply
format binary_little_endian 1.0
comment TextureFile tex.png
element vertex 3
property float x
property float y
property float z
element face 1
property list uchar uint vertex_indices
property list uchar float texcoord
end_header
"
        .to_vec();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            data.extend(v.to_le_bytes());
        }
        data.push(3);
        for i in [0u32, 1, 2] {
            data.extend(i.to_le_bytes());
        }
        data.push(6);
        for t in [0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0] {
            data.extend(t.to_le_bytes());
        }
        let resolve =
            |name: &str| (name == "tex.png").then(|| crate::mesh::tests::png(1, 1, [9; 4]));
        let scene = read_mesh_ply(&data, &resolve).unwrap();
        let p = &scene.nodes[0].mesh.as_ref().unwrap().primitives[0];
        assert_eq!(p.positions.len(), 3);
        assert_eq!(p.uvs[0].as_ref().unwrap()[1], [1.0, 1.0]);
        assert!(p.material.base_color_texture.is_some());
    }
}
