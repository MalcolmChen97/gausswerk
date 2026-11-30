//! A splat file format: point lists, one point per line as text, `x y z`
//! or `x y z r g b` (colors 0 to 255), as scanners and point-cloud tools
//! write them. Each point becomes a small round splat. A `# antialiased`
//! line says the scene was trained with anti-aliasing, as a PLY's comment
//! does: read, the viewport turns its filter on (`set-antialiased`), and
//! it's written when the filter is on (`antialiased`).
//!
//! The app reads and writes files on a worker thread, each in a fresh
//! instance of this plugin, so nothing here may rely on state kept from
//! other calls (the Opacity Filter's settings aren't there).

use std::fmt::Write;

use crate::exports::gausswerk::plugin::formats::FormatInfo;
use crate::gausswerk::plugin::splat_io::{Cloud, CloudBuilder, Output, Splats};
use crate::{CHUNK, SH_C0, chunks};

/// The splats' radius: points have no size.
const RADIUS: f32 = 0.01;

/// The line that says the scene was trained with anti-aliasing.
const ANTIALIASED: &str = "# antialiased";

/// The splats' opacity, before the sigmoid: about 95%.
const OPAQUE: f32 = 3.0;

pub(crate) fn formats() -> Vec<FormatInfo> {
    let mut formats = vec![FormatInfo {
        id: "xyz".into(),
        name: "Point list (.xyz)".into(),
        extensions: vec!["xyz".into()],
        // Text: nothing to recognize it by.
        magic: Vec::new(),
        can_read: true,
        can_write: true,
    }];
    if cfg!(feature = "misbehave") {
        formats.push(FormatInfo {
            id: "misbehave".into(),
            name: "Misbehaving".into(),
            extensions: vec!["misbehave".into()],
            magic: b"misbehave:".to_vec(),
            can_read: true,
            can_write: false,
        });
    }
    formats
}

pub(crate) fn read(format: String, data: Vec<u8>, out: &CloudBuilder) -> Result<(), String> {
    match format.as_str() {
        "xyz" => read_points(&data, out),
        "misbehave" if cfg!(feature = "misbehave") => misbehave(&data, out),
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

/// Parses the file a line at a time, handing the host a chunk of splats at
/// a time: the cloud is held by the host, not here.
fn read_points(data: &[u8], out: &CloudBuilder) -> Result<(), String> {
    let text = std::str::from_utf8(data).map_err(|_| "not a text file".to_string())?;
    let mut splats = no_splats();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line == ANTIALIASED {
            out.set_antialiased(true);
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut values = [0.0f32; 6];
        let mut count = 0;
        let fields = line.split(|c: char| c.is_whitespace() || c == ',');
        for field in fields.filter(|f| !f.is_empty()) {
            let value = field
                .parse()
                .map_err(|_| format!("line {}: {field} isn't a number", n + 1))?;
            if let Some(v) = values.get_mut(count) {
                *v = value;
            }
            count += 1;
        }
        let [x, y, z, r, g, b] = values;
        let rgb = match count {
            3 => [128.0; 3],
            6 => [r, g, b],
            _ => return Err(format!("line {}: {count} numbers, not 3 or 6", n + 1)),
        };
        push(&mut splats, [x, y, z], rgb);
        if splats.opacities.len() == CHUNK as usize {
            out.add(&splats)?;
            splats = no_splats();
        }
    }
    out.add(&splats)
}

/// Writes the splats' centers and base colors, a chunk at a time.
fn write_points(cloud: &Cloud, out: &Output) -> Result<(), String> {
    out.write(b"# x y z r g b\n")?;
    if cloud.antialiased() {
        out.write(format!("{ANTIALIASED}\n").as_bytes())?;
    }
    let mut text = String::new();
    for (start, count) in chunks(cloud.splat_count()) {
        let splats = cloud.splats(start, count);
        text.clear();
        let positions = splats.positions.as_chunks::<3>().0;
        let colors = splats.colors.as_chunks::<3>().0;
        for ([x, y, z], dc) in positions.iter().zip(colors) {
            let [r, g, b] = dc.map(|c| ((0.5 + SH_C0 * c).clamp(0.0, 1.0) * 255.0).round() as u8);
            // `{}` prints the shortest text that reads back as the same
            // number, so positions survive the round trip exactly.
            writeln!(text, "{x} {y} {z} {r} {g} {b}").unwrap();
        }
        out.write(text.as_bytes())?;
    }
    Ok(())
}

/// For the host's tests: a file that says how to misbehave.
fn misbehave(data: &[u8], out: &CloudBuilder) -> Result<(), String> {
    match data.strip_prefix(b"misbehave:") {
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
        _ => Err("misbehave: loop, lists or grow".into()),
    }
}
