//! A splat file format: point lists, one point per line as text, `x y z`
//! or `x y z r g b` (colors 0 to 255), as scanners and point-cloud tools
//! write them. Each point becomes a small round splat. A `# antialiased`
//! line says the scene was trained with anti-aliasing, as a PLY's comment
//! does: read, the viewport turns its filter on (`set-antialiased`), and
//! it's written when the filter is on (`antialiased`). A `# include more.xyz`
//! line adds the points of another list in its folder (`resolver`). It's read
//! as a stream, a line at a time (a `Reader` over the file's `source`).
//!
//! The app reads and writes files on a worker thread, each in a fresh
//! instance of this plugin, so nothing here may rely on state kept from
//! other calls (the Opacity Filter's settings aren't there).

use std::fmt::Write;
use std::io::{BufRead, BufReader};

use gausswerk_plugin::prelude::*;

use crate::gausswerk::plugin::files::Resolver;
use crate::gausswerk::plugin::splat_io::{Cloud, CloudBuilder, Output, Source, Splats};
use crate::{CHUNK, SH_C0};

/// The splats' radius: points have no size.
const RADIUS: f32 = 0.01;

/// The line that says the scene was trained with anti-aliasing.
const ANTIALIASED: &str = "# antialiased";

/// What starts a line that names another list, whose points come in too. A
/// list included includes no more.
const INCLUDE: &str = "# include ";

/// The splats' opacity, before the sigmoid: about 95%.
const OPAQUE: f32 = 3.0;

pub(crate) fn register(app: &Registrar) -> Result<(), String> {
    let xyz = app.add_format("xyz", "Point list (.xyz)", &["xyz".into()], true, true)?;
    // Text, with no first bytes of its own: `sniff` looks for a point.
    xyz.set_sniffed()?;
    if cfg!(feature = "misbehave") {
        let extensions = ["misbehave".into()];
        let misbehaving = app.add_format("misbehave", "Misbehaving", &extensions, true, false)?;
        misbehaving.set_magic(b"misbehave:")?;
        misbehaving.set_sniffed()?;
    }
    Ok(())
}

/// How much of a file is read to tell its format.
const HEAD: u32 = 4096;

pub(crate) fn sniff(format: &str, file: &Source) -> bool {
    let Ok(head) = file.read(0, HEAD) else {
        return false;
    };
    match format {
        "xyz" => starts_with_point(&head),
        "misbehave" if cfg!(feature = "misbehave") => {
            assert!(!head.ends_with(b"sniff"), "misbehaving");
            true
        }
        _ => false,
    }
}

/// Whether the first line of `head` that isn't blank or a comment is a point.
fn starts_with_point(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.lines().map(str::trim);
    let first = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
    first.is_some_and(|line| parse_point(line).is_ok())
}

pub(crate) fn read(
    format: String,
    file: &Source,
    out: &CloudBuilder,
    files: &Resolver,
) -> Result<(), String> {
    match format.as_str() {
        "xyz" => read_points(BufReader::new(Reader::new(file)), out, Some(files)),
        "misbehave" if cfg!(feature = "misbehave") => misbehave(file, out),
        _ => Err(format!("no format {format}")),
    }
}

pub(crate) fn write(format: String, cloud: &Cloud, out: &Output) -> Result<(), String> {
    match format.as_str() {
        "xyz" => write_points(cloud, out),
        _ => Err(format!("no format {format} to write")),
    }
}

fn no_splats() -> Splats {
    Splats {
        positions: Vec::new(),
        scales: Vec::new(),
        rotations: Vec::new(),
        opacities: Vec::new(),
        colors: Vec::new(),
        sh_rest: Vec::new(),
    }
}

/// Adds a point to `splats`: a small round splat of color `rgb` (0 to 255).
fn push(splats: &mut Splats, position: [f32; 3], rgb: [f32; 3]) {
    splats.positions.extend(position);
    splats.scales.extend([RADIUS.ln(); 3]);
    splats.rotations.extend([1.0, 0.0, 0.0, 0.0]);
    splats.opacities.push(OPAQUE);
    // The base color is 0.5 + C0 · DC.
    splats.colors.extend(rgb.map(|c| (c / 255.0 - 0.5) / SH_C0));
}

/// The position and color (0 to 255) a line of a list gives.
fn parse_point(line: &str) -> Result<([f32; 3], [f32; 3]), String> {
    let mut values = [0.0f32; 6];
    let mut count = 0;
    let fields = line.split(|c: char| c.is_whitespace() || c == ',');
    for field in fields.filter(|f| !f.is_empty()) {
        let value = field
            .parse()
            .map_err(|_| format!("{field} isn't a number"))?;
        if let Some(v) = values.get_mut(count) {
            *v = value;
        }
        count += 1;
    }
    let [x, y, z, r, g, b] = values;
    match count {
        3 => Ok(([x, y, z], [128.0; 3])),
        6 => Ok(([x, y, z], [r, g, b])),
        _ => Err(format!("{count} numbers, not 3 or 6")),
    }
}

/// The points `text` lists, as splats; none if it's something else.
pub(crate) fn from_text(text: &str) -> Option<Splats> {
    let mut splats = no_splats();
    let lines = text.lines().map(str::trim);
    for line in lines.filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (position, rgb) = parse_point(line).ok()?;
        push(&mut splats, position, rgb);
    }
    (!splats.opacities.is_empty()).then_some(splats)
}

/// Adds the line of a point at `position` to `text`, its color given as the
/// splat's DC coefficients.
pub(crate) fn push_line(text: &mut String, position: [f32; 3], dc: [f32; 3]) {
    let [x, y, z] = position;
    let [r, g, b] = dc.map(|c| ((0.5 + SH_C0 * c).clamp(0.0, 1.0) * 255.0).round() as u8);
    // `{}` prints the shortest text that reads back as the same
    // number, so positions survive the round trip exactly.
    writeln!(text, "{x} {y} {z} {r} {g} {b}").unwrap();
}

/// Parses the file a line at a time as it's read, handing the host a chunk
/// of splats at a time: neither the file nor the cloud is held here. The lists
/// it includes are fetched from `files`, if there are any to follow.
pub(crate) fn read_points(
    file: impl BufRead,
    out: &CloudBuilder,
    files: Option<&Resolver>,
) -> Result<(), String> {
    let mut splats = no_splats();
    for (n, line) in file.lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", n + 1))?;
        let line = line.trim();
        if line == ANTIALIASED {
            out.set_antialiased(true);
            continue;
        }
        if let (Some(path), Some(files)) = (line.strip_prefix(INCLUDE), files) {
            let path = path.trim();
            let list = files
                .resolve(path)
                .map_err(|e| format!("line {}: {e}", n + 1))?;
            read_points(&list[..], out, None).map_err(|e| format!("{path}: {e}"))?;
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (position, rgb) = parse_point(line).map_err(|e| format!("line {}: {e}", n + 1))?;
        push(&mut splats, position, rgb);
        if splats.opacities.len() == CHUNK as usize {
            out.add(&splats)?;
            splats = no_splats();
        }
    }
    out.add(&splats)
}

/// Writes the splats' centers and base colors, a chunk at a time, with a
/// comment that says what's left out.
fn write_points(cloud: &Cloud, out: &Output) -> Result<(), String> {
    out.write(b"# x y z r g b\n")?;
    if cloud.antialiased() {
        out.write(format!("{ANTIALIASED}\n").as_bytes())?;
    }
    let rest = cloud.sh_rest_count();
    if rest > 0 {
        out.write(format!("# {rest} view-dependent coefficients a splat left out\n").as_bytes())?;
    }
    let mut text = String::new();
    for (start, count) in gausswerk_plugin::chunks(cloud.splat_count()) {
        let splats = cloud.splats(start, count);
        text.clear();
        let positions = splats.positions.as_chunks::<3>().0;
        let colors = splats.colors.as_chunks::<3>().0;
        for (&position, &dc) in positions.iter().zip(colors) {
            push_line(&mut text, position, dc);
        }
        out.write(text.as_bytes())?;
    }
    Ok(())
}

/// For the host's tests: a file that says how to misbehave.
fn misbehave(file: &Source, out: &CloudBuilder) -> Result<(), String> {
    match Reader::read_all(file)?.strip_prefix(b"misbehave:") {
        Some(b"name") => Err(format!("I'm {:?}", file.name())),
        Some(b"loop") => loop {
            std::hint::black_box(());
        },
        // Two opacities, one position.
        Some(b"lists") => out.add(&Splats {
            positions: vec![0.0; 3],
            opacities: vec![0.0; 2],
            ..no_splats()
        }),
        // More and more, until the host says no.
        Some(b"grow") => {
            let mut splats = no_splats();
            for _ in 0..CHUNK {
                push(&mut splats, [0.0; 3], [0.0; 3]);
            }
            loop {
                out.add(&splats)?;
            }
        }
        _ => Err("misbehave: name, loop, lists or grow".into()),
    }
}
