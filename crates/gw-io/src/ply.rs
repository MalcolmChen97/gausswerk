//! Reader for 3D Gaussian Splatting PLY files, as written by the original 3DGS
//! training code and most tools derived from it.
//!
//! The reader works on an in-memory byte slice so the same code runs natively
//! and in the browser (where files arrive as bytes, not paths).

use std::fmt;

use gw_core::SplatCloud;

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
}

#[derive(Debug)]
enum Property {
    Scalar {
        name: String,
        ty: ScalarType,
    },
    List {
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
                    Property::List { count_ty, item_ty }
                } else {
                    let ty = ScalarType::parse(ty).ok_or_else(bad)?;
                    let name = words.next().ok_or_else(bad)?.to_owned();
                    Property::Scalar { name, ty }
                };
                element.properties.push(property);
            }
            // `comment`, `obj_info` and blank lines carry no structure.
            _ => {}
        }
    }

    Ok(Header {
        format: format.ok_or_else(|| PlyError::BadHeader("missing `format` line".into()))?,
        elements,
        body_offset,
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
    let header = parse_header(data)?;

    let vertex_index = header
        .elements
        .iter()
        .position(|e| e.name == "vertex")
        .ok_or_else(|| {
            if header.elements.iter().any(|e| e.name == "chunk") {
                PlyError::UnsupportedFormat(
                    "compressed (PlayCanvas) PLY is not supported yet".into(),
                )
            } else {
                PlyError::BadHeader("no `vertex` element".into())
            }
        })?;
    let vertex = &header.elements[vertex_index];

    let mut names = Vec::new();
    let mut types = Vec::new();
    for p in &vertex.properties {
        match p {
            Property::Scalar { name, ty } => {
                names.push(name.as_str());
                types.push(*ty);
            }
            Property::List { .. } => {
                return Err(PlyError::UnsupportedFormat(
                    "list properties on vertices".into(),
                ));
            }
        }
    }
    let columns = Columns::find(&names)?;

    let mut body = &data[header.body_offset..];
    // Skip elements stored before `vertex` (rare in practice).
    for element in &header.elements[..vertex_index] {
        body = skip_element(body, element, header.format)?;
    }

    let count = vertex.count;
    let mut row = vec![0f32; names.len()];
    let mut cloud = SplatCloud::with_capacity(count, columns.sh_rest.len());
    if columns.filter_3d.is_some() {
        cloud.filter_3d = Some(Vec::with_capacity(count));
    }

    match header.format {
        Format::Ascii => {
            let text = std::str::from_utf8(body)
                .map_err(|_| PlyError::BadHeader("ASCII body is not valid UTF-8".into()))?;
            let mut tokens = text.split_ascii_whitespace();
            for _ in 0..count {
                for value in row.iter_mut() {
                    let tok = tokens.next().ok_or(PlyError::UnexpectedEof)?;
                    *value = tok
                        .parse()
                        .map_err(|_| PlyError::BadAsciiValue(tok.to_owned()))?;
                }
                push_row(&mut cloud, &columns, &row);
            }
        }
        Format::BinaryLittleEndian | Format::BinaryBigEndian => {
            let big_endian = header.format == Format::BinaryBigEndian;
            let stride: usize = types.iter().map(|t| t.size()).sum();
            let needed = stride.checked_mul(count).ok_or(PlyError::UnexpectedEof)?;
            if body.len() < needed {
                return Err(PlyError::UnexpectedEof);
            }
            let all_le_f32 = !big_endian && types.iter().all(|t| *t == ScalarType::F32);
            for record in body[..needed].chunks_exact(stride) {
                if all_le_f32 {
                    // Fast path: the common case of all-float little-endian files.
                    let (floats, _) = record.as_chunks::<4>();
                    for (value, bytes) in row.iter_mut().zip(floats) {
                        *value = f32::from_le_bytes(*bytes);
                    }
                } else {
                    let mut offset = 0;
                    for (value, ty) in row.iter_mut().zip(&types) {
                        let size = ty.size();
                        *value = ty.read(&record[offset..offset + size], big_endian);
                        offset += size;
                    }
                }
                push_row(&mut cloud, &columns, &row);
            }
        }
    }

    Ok(cloud)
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
    cloud.sh_rest.extend(c.sh_rest.iter().map(|&i| row[i]));
    // `zip` pairs the two `Option`s: both are `Some` exactly when the column exists.
    if let Some((filter, col)) = cloud.filter_3d.as_mut().zip(c.filter_3d) {
        filter.push(row[col]);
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
                Property::List { count_ty, item_ty } => {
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

/// Writes a standard binary 3DGS PLY file (the layout the reference trainer
/// writes, readable by every splat tool). Keeps `filter_3D` if present.
pub fn write_splat_ply(cloud: &SplatCloud, out: &mut impl std::io::Write) -> std::io::Result<()> {
    let mut header = format!(
        "ply\nformat binary_little_endian 1.0\ncomment Written by Gausswerk\nelement vertex {}\n",
        cloud.len()
    );
    let mut names: Vec<String> = [
        "x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2",
    ]
    .map(String::from)
    .to_vec();
    names.extend((0..cloud.sh_rest_count).map(|k| format!("f_rest_{k}")));
    names.extend(
        [
            "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ]
        .map(String::from),
    );
    if cloud.filter_3d.is_some() {
        names.push("filter_3D".into());
    }
    for name in &names {
        header += &format!("property float {name}\n");
    }
    header += "end_header\n";
    out.write_all(header.as_bytes())?;

    let n = cloud.sh_rest_count;
    let mut row: Vec<f32> = Vec::with_capacity(names.len());
    // Buffer a block of rows at a time: one write per splat would be slow.
    let mut block: Vec<u8> = Vec::with_capacity(names.len() * 4 * 4096);
    for i in 0..cloud.len() {
        row.clear();
        row.extend(cloud.positions[i]);
        row.extend([0.0; 3]);
        row.extend(cloud.sh_dc[i]);
        row.extend_from_slice(&cloud.sh_rest[i * n..(i + 1) * n]);
        row.push(cloud.opacities[i]);
        row.extend(cloud.scales[i]);
        row.extend(cloud.rotations[i]);
        if let Some(filter) = &cloud.filter_3d {
            row.push(filter[i]);
        }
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
    fn plain_point_cloud_is_rejected() {
        let data = b"ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n1 2 3\n";
        assert!(matches!(
            read_splat_ply(data),
            Err(PlyError::MissingProperty(_))
        ));
    }
}
