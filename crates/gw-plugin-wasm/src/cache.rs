//! Compiled plugins kept between runs. Compiling a component with Cranelift
//! takes a while, so its machine code is saved in a cache folder as
//! `<plugin file stem>-<key>.cwasm` and loaded from there next time. The key
//! is a SHA-256 of the engine's settings and the `.wasm` bytes, so a changed
//! plugin, another wasmtime version or another CPU gets a file of its own.
//! The file ends with a SHA-256 of the code before it, checked before the
//! code is run, so a file damaged on the disk is caught.
//!
//! The cache never fails a load: a file that's missing, unreadable, whose
//! checksum doesn't match or that wasmtime turns away means compiling, as
//! without a cache, and writing it again. Loading a plugin removes its
//! other entries (same stem, another key), so rebuilding a plugin doesn't
//! grow the folder.

// On wcmp (the web) the browser compiles plugins and nothing is kept: only
// [`sha256`] is used there.
#[cfg(not(wcmp))]
use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(not(wcmp))]
use std::io::Write;
#[cfg(not(wcmp))]
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
#[cfg(not(wcmp))]
use wasmtime::Engine;
#[cfg(not(wcmp))]
use wasmtime::component::Component;

#[cfg(not(wcmp))]
use crate::engine;

/// What the cached files end with.
#[cfg(not(wcmp))]
const EXTENSION: &str = "cwasm";

/// The length of the SHA-256 at the end of a cache file.
#[cfg(not(wcmp))]
const CHECKSUM: usize = 32;

/// Compiles the component at `path`, or loads its code from `cache` if it
/// was compiled before. Also returns whether it came from the cache.
#[cfg(not(wcmp))]
pub(crate) fn compile(
    engine: &Engine,
    cache: Option<&Path>,
    path: &Path,
    bytes: &[u8],
) -> engine::Result<(Component, bool)> {
    let Some(dir) = cache else {
        return Ok((Component::from_binary(engine, bytes)?, false));
    };
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let file = dir.join(format!("{stem}-{}.{EXTENSION}", key(engine, bytes)));
    match read(engine, &file) {
        Ok(Some(component)) => {
            remove_others(dir, &stem, &file);
            return Ok((component, true));
        }
        Ok(None) => {}
        Err(e) => log::warn!("{}: compiling again: {e:#}", file.display()),
    }
    let component = Component::from_binary(engine, bytes)?;
    // `serialize` gives the compiled code, as `deserialize` takes it back;
    // `write` adds its checksum.
    match component.serialize() {
        Ok(code) => {
            if let Err(e) = write(&file, &code) {
                log::warn!("can't cache {}: {e}", file.display());
            }
        }
        Err(e) => log::warn!("can't cache {}: {e:#}", file.display()),
    }
    remove_others(dir, &stem, &file);
    Ok((component, false))
}

/// The hex SHA-256 of the engine's settings and the component's bytes.
#[cfg(not(wcmp))]
fn key(engine: &Engine, bytes: &[u8]) -> String {
    // Wasmtime gives the settings that matter to compiled code (its version,
    // the CPU's features, the `Config`) as something to hash. std's hasher
    // is enough for them: nobody gets to choose them to make a collision.
    let mut settings = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut settings);
    // The bytes, which anyone can choose, go through SHA-256: finding two
    // components with the same key is then out of reach.
    let mut sha = Sha256::new();
    sha.update(settings.finish().to_le_bytes());
    sha.update(bytes);
    hex(&sha.finalize())
}

/// The SHA-256 of `bytes`, in lowercase hex.
pub(crate) fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The component cached in `file`; `None` if there's no such file.
#[cfg(not(wcmp))]
fn read(engine: &Engine, file: &Path) -> engine::Result<Option<Component>> {
    // Read rather than `deserialize_file`, which maps the file into memory:
    // on Windows a mapped file can't be replaced or removed while the plugin
    // is loaded, e.g. by another running copy of the app.
    let contents = match std::fs::read(file) {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let Some(split) = contents.len().checked_sub(CHECKSUM) else {
        engine::bail!("shorter than a checksum");
    };
    let (code, checksum) = contents.split_at(split);
    if Sha256::digest(code)[..] != *checksum {
        engine::bail!("the checksum doesn't match");
    }
    // `unsafe`: `deserialize` can't check that `code` is what wasmtime
    // wrote. It checks the header (wasmtime version, settings) and that the
    // file parses, but then runs the machine code in it as it is, so a
    // crafted file could do anything the app can. An `unsafe` block is the
    // caller's promise that the bytes came from `serialize`.
    //
    // SAFETY: the cache folder is the user's own (in the app's local cache
    // folder), written only by `write` below. Anyone who can write there can
    // already replace the plugins or the app itself, so trusting it gives
    // nobody new rights. A file is only read if its name is the key of the
    // bytes being loaded, so a plugin can't be given another's code; files
    // are written whole (see `write`), so a crash can't leave half of one;
    // and the checksum above matches, so the code is the bytes `serialize`
    // gave, not ones damaged on the disk since. (The checksum guards against
    // accidents, not attackers: they could write a matching one.)
    let component = unsafe { Component::deserialize(engine, code)? };
    Ok(Some(component))
}

/// Writes `code` and its checksum to `file` whole or not at all: into a
/// temporary file first, flushed to the disk, then renamed over `file`
/// (which replaces it in one step). One file for both, so they can't get
/// out of step.
#[cfg(not(wcmp))]
fn write(file: &Path, code: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // The process id keeps two running copies of the app apart.
    let mut temp = file.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(temp);
    // A closure, so `?` can be used inside it and the temporary file be
    // removed on any error below.
    let run = || {
        let mut out = std::fs::File::create(&temp)?;
        out.write_all(code)?;
        out.write_all(&Sha256::digest(code))?;
        out.sync_all()?;
        drop(out);
        std::fs::rename(&temp, file)
    };
    let result = run();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Removes the cache files of the plugin at `path`, which was removed.
#[cfg(not(wcmp))]
pub(crate) fn forget(dir: &Path, path: &Path) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    remove_others(dir, &stem, Path::new(""));
}

/// Removes the cache files of plugins called `stem` other than `keep`: code
/// for an older build of it, or another wasmtime.
#[cfg(not(wcmp))]
fn remove_others(dir: &Path, stem: &str, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|e| Some(e.ok()?.path())) {
        // `<stem>-<64 hex digits>.cwasm`; a stem may have dashes of its own.
        let other = path.extension().is_some_and(|e| e == EXTENSION)
            && path
                .file_stem()
                .and_then(|s| s.to_str()?.rsplit_once('-'))
                .is_some_and(|(s, key)| s == stem && key.len() == 64);
        if other && path != keep {
            match std::fs::remove_file(&path) {
                Ok(()) => log::debug!("removed {}", path.display()),
                Err(e) => log::debug!("can't remove {}: {e}", path.display()),
            }
        }
    }
}
