//! Every reader against broken files: a small valid file of each format,
//! cut short, with bytes changed, with sizes and counts made huge, and (for
//! the zipped ones) with an entry inside broken. A reader may refuse any of
//! them, but must not panic, and must not ask for more memory than a file
//! that size could need: a count in a header is checked against the bytes
//! there are before anything is allocated for it.
//!
//! Deterministic (a fixed seed), a few seconds in all. Run one format with
//! `cargo test -p gw-io --test malformed_files -- spz`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{Cursor, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gw_core::mesh::FlatMesh;
use gw_core::{Document, SplatCloud};
use gw_io::Format;
use gw_io::colmap::{ModelFiles, read_model};
use gw_io::mesh::no_files;

/// Largest single allocation a reader may make here: far more than files of
/// a few kilobytes need, far less than a header's `u32::MAX` count asks.
const MAX_ALLOCATION: usize = 256 << 20;

/// Refuses allocations over [`MAX_ALLOCATION`]. Refusing aborts the test
/// binary (Rust can't unwind out of an allocator), so it says first which
/// case asked.
struct Capped;

static CASE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static REPORTED: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() > MAX_ALLOCATION {
            if !REPORTED.swap(true, Ordering::Relaxed) {
                // Printing allocates, but below the cap.
                let case = CASE.try_lock().map(|c| c.clone()).unwrap_or_default();
                eprintln!(
                    "a reader asked for {} MB at once, reading: {case}\n{}",
                    layout.size() >> 20,
                    std::backtrace::Backtrace::force_capture()
                );
            }
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > MAX_ALLOCATION {
            return unsafe {
                self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()))
            };
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Capped = Capped;

thread_local! {
    /// Set while a reader runs on this thread: its panics are expected
    /// findings, collected rather than printed.
    static QUIET: Cell<bool> = const { Cell::new(false) };
    /// Where the last quiet panic was (with gw-io's frames when
    /// `RUST_BACKTRACE` is set).
    static WHERE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn quiet_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.with(Cell::get) {
                default(info);
                return;
            }
            let mut at = info.location().map(|l| l.to_string()).unwrap_or_default();
            let trace = std::backtrace::Backtrace::capture().to_string();
            let frames: Vec<&str> = trace.lines().filter(|l| l.contains("gw_io::")).collect();
            if !frames.is_empty() {
                at = format!("{at}, in {}", frames.join(" < "));
            }
            WHERE.with(|w| *w.borrow_mut() = at);
        }));
    });
}

/// Small xorshift: the same cases every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Broken copies of `data`, each with what was done to it.
fn mutations(data: &[u8], seed: u64) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let n = data.len();
    // Cut short, at every length for the first bytes (headers) and the
    // last, evenly in between.
    let step = (n / 200).max(1);
    let mut lengths: Vec<usize> = (0..n.min(64)).chain((0..n).step_by(step)).collect();
    lengths.extend(n.saturating_sub(16)..n);
    lengths.sort_unstable();
    lengths.dedup();
    for len in lengths {
        out.push((format!("cut to {len} bytes"), data[..len].to_vec()));
    }
    // Huge numbers wherever a size or count may be, in the first bytes.
    for at in 0..n.min(256) {
        for (what, bytes) in [
            ("u32::MAX", u32::MAX.to_le_bytes().to_vec()),
            ("i32::MAX", i32::MAX.to_le_bytes().to_vec()),
            ("u64::MAX", u64::MAX.to_le_bytes().to_vec()),
        ] {
            if at + bytes.len() <= n {
                let mut d = data.to_vec();
                d[at..at + bytes.len()].copy_from_slice(&bytes);
                out.push((format!("{what} at byte {at}"), d));
            }
        }
    }
    // A few bytes changed anywhere.
    let mut rng = Rng(seed);
    for case in 0..1500 {
        if n == 0 {
            break;
        }
        let mut d = data.to_vec();
        let changes = 1 + rng.below(4);
        for _ in 0..changes {
            let at = rng.below(n);
            d[at] = rng.next() as u8;
        }
        out.push((format!("random change {case} (seed {seed})"), d));
    }
    out.extend(text_mutations(data));
    out
}

/// For text (and text headers): each number in turn replaced by values a
/// reader must not trust, and each word dropped.
fn text_mutations(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    // The text part: up to the first byte that isn't printable ASCII, or a
    // PLY header's end.
    let end = data
        .iter()
        .position(|&b| !(b.is_ascii_graphic() || b.is_ascii_whitespace()))
        .unwrap_or(data.len())
        .min(8 << 10);
    let text = &data[..end];
    let mut out = Vec::new();
    let mut i = 0;
    let mut numbers = 0;
    while i < text.len() && numbers < 200 {
        let starts_number = text[i].is_ascii_digit()
            && (i == 0 || !(text[i - 1].is_ascii_alphanumeric() || text[i - 1] == b'_'));
        if !starts_number {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < text.len() && (text[j].is_ascii_digit() || text[j] == b'.') {
            j += 1;
        }
        numbers += 1;
        for value in [
            "4294967295",
            "18446744073709551616",
            "-1",
            "1e300",
            "nan",
            "0",
        ] {
            let mut d = data[..i].to_vec();
            d.extend_from_slice(value.as_bytes());
            d.extend_from_slice(&data[j..]);
            out.push((format!("number at byte {i} set to {value}"), d));
        }
        i = j;
    }
    out
}

/// Runs `read` on every case, and fails with those that panicked.
fn check(format: &str, cases: Vec<(String, Vec<u8>)>, read: impl Fn(&[u8])) {
    quiet_panics();
    let mut panics = Vec::new();
    let total = cases.len();
    for (case, data) in cases {
        *CASE.lock().unwrap() = format!("{format}, {case}");
        QUIET.with(|q| q.set(true));
        let result = catch_unwind(AssertUnwindSafe(|| read(&data)));
        QUIET.with(|q| q.set(false));
        if let Err(payload) = result {
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            let at = WHERE.with(|w| w.take());
            panics.push(format!("{case}: {message} ({at})"));
        }
    }
    assert!(
        panics.is_empty(),
        "{format}: {} of {total} broken files panicked the reader:\n{}",
        panics.len(),
        panics
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// 64 splats with SH degree 1 and a 3D filter.
fn cloud() -> SplatCloud {
    let n = 64;
    let mut cloud = SplatCloud::with_capacity(n, 9);
    for i in 0..n {
        let t = i as f32 / n as f32;
        cloud.positions.push([t, (t * 7.0).sin(), (t * 3.0).cos()]);
        cloud.scales.push([-3.0, -3.5, -4.0 + t]);
        cloud.rotations.push([1.0, t, 0.0, 0.0]);
        cloud.opacities.push(t * 4.0 - 2.0);
        cloud.sh_dc.push([t, 0.5 - t, 0.2]);
        cloud
            .sh_rest
            .extend((0..9).map(|k| (k as f32 - 4.0) * 0.05 * t));
    }
    cloud.filter_3d = Some(vec![0.01; n].into());
    cloud
}

fn written(format: Format) -> Vec<u8> {
    let mut bytes = Vec::new();
    gw_io::write(format, &cloud(), true, &mut bytes).unwrap();
    bytes
}

fn splat_format(format: Format, name: &str, seed: u64) {
    let data = written(format);
    gw_io::read_format(format, &data).expect("the unbroken file reads");
    check(name, mutations(&data, seed), |d| {
        let _ = gw_io::read_format(format, d);
    });
}

#[test]
fn ply_splats() {
    splat_format(Format::Ply, "PLY", 1);
}

#[test]
fn spz() {
    splat_format(Format::Spz, "SPZ", 2);
}

#[test]
fn dot_splat() {
    splat_format(Format::Splat, ".splat", 3);
}

#[test]
fn sog() {
    splat_format(Format::Sog, "SOG", 4);
}

#[test]
fn compressed_ply() {
    splat_format(Format::CompressedPly, "compressed PLY", 5);
}

#[test]
fn gltf_splats() {
    splat_format(Format::GltfSplats, "glTF splats", 12);
}

/// A `.ksplat` of [`cloud`] at compression level 1 with SH degree 1, in
/// buckets of 24 splats (two full, one partly), as GaussianSplats3D lays
/// it out (gw-io doesn't write the format).
fn ksplat_file() -> Vec<u8> {
    let cloud = cloud();
    let n = cloud.len();
    let bucket = 24;
    let positions = cloud.positions.to_vec();
    let buckets: Vec<&[[f32; 3]]> = positions.chunks(bucket).collect();
    let mut out = vec![0u8; 4096 + 1024];
    let put =
        |out: &mut Vec<u8>, at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    out[1] = 1;
    put(&mut out, 4, 1);
    put(&mut out, 8, 1);
    put(&mut out, 12, n as u32);
    put(&mut out, 16, n as u32);
    out[20] = 1;
    let h = 4096;
    for (k, v) in [n, n, bucket, buckets.len()].into_iter().enumerate() {
        put(&mut out, h + 4 * k, v as u32);
    }
    out[h + 16..h + 20].copy_from_slice(&4.0f32.to_le_bytes());
    out[h + 20] = 12;
    put(&mut out, h + 24, 32767);
    put(&mut out, h + 32, 2);
    put(&mut out, h + 36, 1);
    out[h + 40] = 1;
    out.extend(((n % bucket) as u32).to_le_bytes());
    for b in &buckets {
        for v in b[0] {
            out.extend(v.to_le_bytes());
        }
    }
    // Half floats of small whole powers of two and zeros are enough here.
    let half = |v: f32| -> [u8; 2] {
        let exponent = (v.abs().log2().round() as i32 + 15).clamp(1, 30) as u16;
        let sign = if v < 0.0 { 0x8000 } else { 0 };
        (if v == 0.0 { 0 } else { sign | exponent << 10 }).to_le_bytes()
    };
    for i in 0..n {
        let center = buckets[i / bucket][0];
        for a in 0..3 {
            let q = ((cloud.positions[i][a] - center[a]) / (2.0 / 32767.0)).round() + 32767.0;
            out.extend((q as u16).to_le_bytes());
        }
        for s in cloud.scales[i] {
            out.extend(half(s.exp()));
        }
        for q in cloud.rotations[i] {
            out.extend(half(q));
        }
        out.extend([200, 100, 50, 128]);
        for k in 0..9 {
            out.extend(half(cloud.sh_rest.row(i)[k]));
        }
    }
    out
}

#[test]
fn ksplat() {
    let data = ksplat_file();
    assert!(gw_io::ksplat::is_ksplat(Cursor::new(&data)));
    gw_io::read_format(Format::Ksplat, &data).expect("the unbroken file reads");
    check(".ksplat", mutations(&data, 6), |d| {
        let _ = gw_io::read_format(Format::Ksplat, d);
    });
}

/// A zip's entries, each broken in turn (cut short, a few bytes changed,
/// its numbers made huge for text), zipped again so the reader gets past
/// the zip's own checks.
fn zip_entry_mutations(data: &[u8], seed: u64) -> Vec<(String, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).unwrap();
    let mut entries = Vec::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        entries.push((file.name().unwrap().into_owned(), bytes));
    }
    let rezip = |entries: &[(String, Vec<u8>)]| {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            out.start_file(name.as_str(), options).unwrap();
            out.write_all(bytes).unwrap();
        }
        out.finish().unwrap().into_inner()
    };
    let mut out = vec![("rezipped".to_owned(), rezip(&entries))];
    for i in 0..entries.len() {
        let name = entries[i].0.clone();
        // Fewer random changes per entry: there are several.
        let mut broken = mutations(&entries[i].1, seed + i as u64);
        broken.retain(|(case, _)| !case.starts_with("random change 1"));
        for (case, bytes) in broken {
            let mut e = entries.clone();
            e[i].1 = bytes;
            out.push((format!("{name}: {case}"), rezip(&e)));
        }
        let mut e = entries.clone();
        e.remove(i);
        out.push((format!("{name} missing"), rezip(&e)));
    }
    out
}

#[test]
fn sog_entries() {
    let data = written(Format::Sog);
    check("SOG (entries)", zip_entry_mutations(&data, 40), |d| {
        let _ = gw_io::read_format(Format::Sog, d);
    });
}

fn project() -> Vec<u8> {
    let mut doc = Document::new(cloud(), "splats");
    doc.layer_mut(0)
        .plugin_data
        .insert("example/note".into(), "a note".into());
    let save = gw_io::project::ProjectSave {
        document: Arc::new(doc),
        settings: serde_json::json!({ "camera": { "fov": 50 } }),
    };
    let mut bytes = Cursor::new(Vec::new());
    save.write(&mut bytes).unwrap();
    bytes.into_inner()
}

#[test]
fn projects() {
    let data = project();
    gw_io::project::read_project(Cursor::new(&data)).expect("the unbroken file reads");
    let mut cases = mutations(&data, 5);
    cases.extend(zip_entry_mutations(&data, 50));
    check("project", cases, |d| {
        let _ = gw_io::project::read_project(Cursor::new(d));
    });
}

fn triangle() -> FlatMesh {
    FlatMesh {
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.5],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        colors: vec![[1.0, 0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 2, 1, 3],
    }
}

#[test]
fn ply_meshes() {
    let mut data = Vec::new();
    gw_io::mesh::write_mesh_ply(&triangle(), &mut data).unwrap();
    gw_io::ply::read_mesh_ply(&data, &no_files).expect("the unbroken file reads");
    check("PLY mesh", mutations(&data, 6), |d| {
        let _ = gw_io::ply::read_mesh_ply(d, &no_files);
    });
}

#[test]
fn glb() {
    let mut data = Vec::new();
    gw_io::mesh::write_glb(&triangle(), &mut data).unwrap();
    gw_io::mesh::gltf::read_gltf(&data, &no_files).expect("the unbroken file reads");
    check("GLB", mutations(&data, 7), |d| {
        let _ = gw_io::mesh::gltf::read_gltf(d, &no_files);
    });
}

const OBJ: &str = "mtllib a.mtl\n\
    o quad\n\
    v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n\
    vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
    vn 0 0 1\n\
    usemtl red\n\
    f 1/1/1 2/2/1 3/3/1\nf 1/1/1 3/3/1 4/4/1\n";

const MTL: &str = "newmtl red\nKd 0.8 0.1 0.1\nd 1\nmap_Kd missing.png\n";

#[test]
fn obj() {
    let resolve = |name: &str| (name == "a.mtl").then(|| MTL.as_bytes().to_vec());
    gw_io::mesh::obj::read_obj(OBJ.as_bytes(), &resolve).expect("the unbroken file reads");
    check("OBJ", mutations(OBJ.as_bytes(), 8), |d| {
        let _ = gw_io::mesh::obj::read_obj(d, &resolve);
    });
    // And the material file broken instead.
    check("MTL", mutations(MTL.as_bytes(), 9), |d| {
        let resolve = |name: &str| (name == "a.mtl").then(|| d.to_vec());
        let _ = gw_io::mesh::obj::read_obj(OBJ.as_bytes(), &resolve);
    });
}

/// A text COLMAP model: two cameras, two images, three points.
fn colmap_text() -> ModelFiles {
    ModelFiles {
        cameras: b"# CAMERA_ID MODEL WIDTH HEIGHT PARAMS[]\n\
            1 PINHOLE 640 480 500 501 320 240\n\
            2 OPENCV 800 600 610 611 401 299 -0.1 0.02 0.001 -0.002\n"
            .to_vec(),
        images: b"# IMAGE_ID QW QX QY QZ TX TY TZ CAMERA_ID NAME\n\
            1 1 0 0 0 0 1 2 1 a.jpg\n\
            10 20 1 30 40 2 50 60 -1\n\
            2 0.99 0.1 0 0 1 0 -1 2 b.jpg\n\
            \n"
        .to_vec(),
        points: b"# POINT3D_ID X Y Z R G B ERROR TRACK[]\n\
            1 0 0 0 1 2 3 0.5 1 0\n\
            2 1 0 0 4 5 6 1.0 1 0 2 0\n\
            3 0.5 -2 3 7 8 9 1.5 1 1\n"
            .to_vec(),
        binary: false,
    }
}

/// A binary COLMAP model: one camera, one image seeing a point, the point.
fn colmap_binary() -> ModelFiles {
    let mut cameras = Vec::new();
    cameras.extend(1u64.to_le_bytes());
    cameras.extend(7u32.to_le_bytes());
    cameras.extend(1u32.to_le_bytes()); // PINHOLE
    cameras.extend(640u64.to_le_bytes());
    cameras.extend(480u64.to_le_bytes());
    for p in [500.0f64, 500.0, 320.0, 240.0] {
        cameras.extend(p.to_le_bytes());
    }
    let mut images = Vec::new();
    images.extend(1u64.to_le_bytes());
    images.extend(3u32.to_le_bytes());
    for v in [1.0f64, 0.0, 0.0, 0.0, 0.5, 0.0, 2.0] {
        images.extend(v.to_le_bytes());
    }
    images.extend(7u32.to_le_bytes());
    images.extend(b"img.png\0");
    images.extend(2u64.to_le_bytes());
    for (id, x) in [(42u64, 1.0f64), (u64::MAX, 2.0)] {
        images.extend(x.to_le_bytes());
        images.extend(x.to_le_bytes());
        images.extend(id.to_le_bytes());
    }
    let mut points = Vec::new();
    points.extend(1u64.to_le_bytes());
    points.extend(42u64.to_le_bytes());
    for v in [1.0f64, 2.0, 3.0] {
        points.extend(v.to_le_bytes());
    }
    points.extend([10u8, 20, 30]);
    points.extend(0.7f64.to_le_bytes());
    points.extend(1u64.to_le_bytes());
    points.extend([0u8; 8]);
    ModelFiles {
        cameras,
        images,
        points,
        binary: true,
    }
}

/// One of a model's three files.
type Part = fn(&mut ModelFiles) -> &mut Vec<u8>;

fn colmap(kind: &str, files: fn() -> ModelFiles, seed: u64) {
    read_model(&files()).expect("the unbroken model reads");
    let parts: [(&str, Part); 3] = [
        ("cameras", |f| &mut f.cameras),
        ("images", |f| &mut f.images),
        ("points", |f| &mut f.points),
    ];
    for (k, (part, field)) in parts.into_iter().enumerate() {
        let mut model = files();
        let cases = mutations(field(&mut model), seed + k as u64);
        check(&format!("COLMAP {kind} {part}"), cases, |d| {
            let mut model = files();
            *field(&mut model) = d.to_vec();
            let _ = read_model(&model);
        });
    }
}

#[test]
fn colmap_text_models() {
    colmap("text", colmap_text, 10);
}

#[test]
fn colmap_binary_models() {
    colmap("binary", colmap_binary, 20);
}
