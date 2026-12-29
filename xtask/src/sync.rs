//! Remakes what the repo keeps that's made from other files, so nobody keeps it by hand. The
//! tests that make some of them also do when `cargo test` finds one stale, and fail that once;
//! here (`GW_SYNC=1`) they don't. In this order, as each may be made from the ones before:
//!
//! - `crates/gw-plugin-wasm/wit/names.txt`, the names the sandboxed plugins' contract takes and
//!   gives by strings, made from the host's tables by a test of gw-plugin-wasm's
//!   (`src/names.rs`).
//! - The unreleased contract's copies and guests ([`contract`]).
//! - The sandboxed plugins built into the app ([`built_in`]).
//! - `crates/gausswerk/Cargo.toml`'s lines for the built-in plugins, a feature each, made from
//!   their folders (`crates/plugins/`, and `plugins/` for the sandboxed ones, which the app
//!   embeds when their feature is on) by a test of the app's (`src/app/feature_list.rs`), as
//!   the next two are.
//! - `crates/gausswerk/built_in_ids.txt`, the ids of the built-in tools, panels and menu items,
//!   which stay: the test adds new ones, and fails for one that's gone (a line is taken out by
//!   hand when its item is removed). The plugins' SDK makes constants of the tools' ids, but it
//!   isn't among a built-in plugin's sources, as a tool more changes none of their components.
//! - `docs/features.md`, the list of features, made from what the built-in plugins say of
//!   themselves.
//! - `crates/gausswerk/THIRD_PARTY_LICENSES.txt`, the dependencies' notices the app shows
//!   (cargo about, configured in `about.toml`), when cargo-about is installed.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::{env, fs};

use crate::shell::{Result, Shell, run as run_command, succeeds};

/// The sandboxed plugins' host, whose contract is `wit/gausswerk.wit` in it.
const HOST: &str = "crates/gw-plugin-wasm";
const WIT: &str = "crates/gw-plugin-wasm/wit/gausswerk.wit";
const LICENSES: &str = "crates/gausswerk/THIRD_PARTY_LICENSES.txt";

pub(crate) fn run(shell: &Shell, args: &[&str]) -> Result {
    match args {
        [] => {
            names(shell)?;
            contract(shell)?;
            built_in(shell, false)?;
            made_by_app(
                shell,
                "every_built_in_plugin_is_a_feature",
                "crates/gausswerk/Cargo.toml's list of plugins",
            )?;
            made_by_app(
                shell,
                "built_in_ids_stay",
                "crates/gausswerk/built_in_ids.txt",
            )?;
            made_by_app(
                shell,
                "features_md_is_made_from_the_plugins",
                "docs/features.md",
            )?;
            licenses(shell, false)
        }
        ["contract"] => {
            names(shell)?;
            contract(shell)
        }
        ["built-in"] => built_in(shell, false),
        ["built-in", "--staged"] => built_in(shell, true),
        ["--check"] => {
            check_guests(shell)?;
            licenses(shell, true)
        }
        _ => Err("usage: cargo xtask sync [contract | built-in [--staged] | --check]".into()),
    }
}

fn names(shell: &Shell) -> Result {
    let test = "names::names_txt_is_made_from_the_hosts_tables";
    made_by_test(
        shell,
        "gw-plugin-wasm",
        test,
        &format!("{HOST}/wit/names.txt"),
    )
}

fn made_by_app(shell: &Shell, test: &str, what: &str) -> Result {
    made_by_test(shell, "gausswerk", &format!("feature_list::{test}"), what)
}

fn made_by_test(shell: &Shell, package: &str, test: &str, what: &str) -> Result {
    let mut command = shell.command("cargo", &["test", "--quiet", "-p", package, "--lib", test]);
    run_command(command.env("GW_SYNC", "1").stdout(Stdio::null()))?;
    println!("sync: made {what}");
    Ok(())
}

/// Builds each sandboxed plugin built into the app (a `plugins/<name>` whose Cargo.toml says
/// `built-in = true` under `[package.metadata.gausswerk]`) into
/// `crates/gausswerk/plugins/<name>.wasm`, and lists beside it, in `<name>.sources`, the git
/// blob hash of each file it's built from. The app's test
/// `built_in_plugins_are_built_from_their_sources` compares that list with the files as they
/// are; the component isn't compared, as its bytes differ from one rustc to the next.
///
/// With `staged`, only those whose files are staged, and what's made is staged too.
fn built_in(shell: &Shell, staged: bool) -> Result {
    let changed = if staged {
        shell.git(&["diff", "--cached", "--name-only"])?
    } else {
        String::new()
    };
    for manifest in shell.plugin_manifests()? {
        let text = fs::read_to_string(shell.root().join(&manifest))?;
        if !text.lines().any(|line| line == "built-in = true") {
            continue;
        }
        let folder = manifest.trim_end_matches("/Cargo.toml");
        let name = folder.trim_start_matches("plugins/");
        let sources = [
            folder,
            "plugins/sdk",
            "crates/gw-maths",
            "crates/gw-plugin-wasm/wit",
        ];
        if staged {
            // One not in git yet stays out of a commit of something else.
            let tracked = ["ls-files", "--error-unmatch", &manifest];
            let is_source = |file: &str| {
                sources.iter().any(|folder| {
                    file.strip_prefix(folder)
                        .is_some_and(|rest| rest.starts_with('/'))
                })
            };
            if !succeeds(&mut shell.command("git", &tracked)) || !changed.lines().any(is_source) {
                continue;
            }
        }
        let made = format!("crates/gausswerk/plugins/{name}.wasm");
        component(shell, folder, &made)?;
        let list = format!("crates/gausswerk/plugins/{name}.sources");
        fs::write(shell.root().join(&list), hashes(shell, &sources)?)?;
        println!("sync: built {name} into {made}");
        if staged {
            run_command(&mut shell.command("git", &["add", &made, &list]))?;
        }
    }
    Ok(())
}

/// The files in `folders`, a line each: its git blob hash and its path, in bytes' order, as the
/// test sorts them.
fn hashes(shell: &Shell, folders: &[&str]) -> Result<String> {
    let listing = ["ls-files", "-co", "--exclude-standard", "--"];
    let files = shell.git(&[&listing, folders].concat())?;
    let mut files: Vec<&str> = files.lines().collect();
    files.sort_unstable();
    let hashes = shell.git(&[&["hash-object", "--"], &files[..]].concat())?;
    let mut list = String::new();
    for (hash, file) in hashes.lines().zip(files) {
        writeln!(list, "{hash} {file}")?;
    }
    Ok(list)
}

/// Builds the guest in `folder` into the file `made`.
fn component(shell: &Shell, folder: &str, made: &str) -> Result {
    let manifest = format!("{folder}/Cargo.toml");
    let text = fs::read_to_string(shell.root().join(&manifest))?;
    let name = quoted(&text, "name")
        .ok_or_else(|| format!("no name in {manifest}"))?
        .replace('-', "_");
    let target = shell.root().join(folder).join("target");
    let mut command = shell.command("cargo", &["build", "--quiet", "--release"]);
    command
        .args(["--target", "wasm32-wasip2", "--manifest-path", &manifest])
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_ENCODED_RUSTFLAGS", remap(shell.root()));
    run_command(&mut command)?;
    let built = target.join(format!("wasm32-wasip2/release/{name}.wasm"));
    let made = shell.root().join(made);
    if let Some(folder) = made.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::copy(built, made)?;
    Ok(())
}

/// Flags that leave the builder's folders out of a component, whose panic messages name their
/// source files by full path: the home folder (toolchain, crates) reads `~`, the repo `.`.
/// rustc takes the last prefix that matches, so the repo's comes after. Split by cargo's
/// separator, as a folder's name may have a space.
fn remap(root: &Path) -> OsString {
    let mut flags = OsString::new();
    if let Some(home) = env::home_dir() {
        flags.push("--remap-path-prefix=");
        flags.push(home);
        flags.push("=~\x1f");
    }
    flags.push("--remap-path-prefix=");
    flags.push(root);
    flags.push("=.");
    flags
}

/// The value of the first `key = "value"` line of a manifest.
fn quoted<'a>(manifest: &'a str, key: &str) -> Option<&'a str> {
    manifest.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix(" = \"")?;
        value.strip_suffix('"')
    })
}

/// The version in the `package` line of the WIT file's text.
fn wit_version(wit: &str) -> Option<&str> {
    let version = wit
        .lines()
        .find_map(|line| line.strip_prefix("package gausswerk:plugin@"))?;
    Some(version.split_once(';')?.0)
}

/// The contract, when its version isn't released yet.
struct Unreleased {
    version: String,
    /// The last release's tag.
    tag: String,
}

impl Unreleased {
    /// The contract if the last release has another version of it, or none, saying why.
    fn find(shell: &Shell) -> Result<std::result::Result<Self, String>> {
        let wit = fs::read_to_string(shell.root().join(WIT))?;
        let version = wit_version(&wit).ok_or_else(|| format!("no version in {WIT}"))?;
        let Ok(tag) = shell.last_release() else {
            return Ok(Err(
                "no release's tag here, so the contract's copies aren't remade".into(),
            ));
        };
        // An error if that release had none.
        let released = shell.git(&["show", &format!("{tag}:{WIT}")]);
        if released.is_ok_and(|wit| wit_version(&wit) == Some(version)) {
            return Ok(Err(format!(
                "contract {version} is released: its copies stay"
            )));
        }
        Ok(Ok(Self {
            version: version.into(),
            tag,
        }))
    }

    /// Where the guest `name` built for this version is kept.
    fn fixture(&self, name: &str) -> String {
        format!("{HOST}/tests/fixtures/{name}-{}.wasm", self.version)
    }
}

/// Remakes what's kept of the contract while its version is unreleased (the last release's WIT
/// file has another): the copies of the WIT file and the names in `wit-released/`, and the
/// guests built for it in `tests/fixtures/`. A released version's stay as they are
/// (`tests/compat.rs` says what to do with a change then).
///
/// The Go and TypeScript guests are big, and no two builds of them are the same, so each remake
/// adds megabytes to the repo: only if they have a build of this version there, and either their
/// own files changed since, it doesn't pass its tests on the contract as it is, or a release is
/// being prepared (`Cargo.toml`'s version is past the last tag's) and the contract changed
/// since. That takes componentize-go and npm.
fn contract(shell: &Shell) -> Result {
    let unreleased = match Unreleased::find(shell)? {
        Ok(unreleased) => unreleased,
        Err(why) => {
            println!("sync: {why}");
            return Ok(());
        }
    };
    for name in ["example", "minimal"] {
        component(
            shell,
            &format!("plugins/wasm-{name}"),
            &unreleased.fixture(name),
        )?;
    }
    // Both guests run the same tests, so one that fails has both remade.
    let tests = [
        "test",
        "--quiet",
        "-p",
        "gw-plugin-wasm",
        "--test",
        "languages",
    ];
    let fit = succeeds(&mut shell.command("cargo", &tests));
    for guest in Guest::ALL {
        let fixture = unreleased.fixture(guest.name());
        if !shell.root().join(&fixture).exists() {
            continue;
        }
        let stale = !fit
            || changed_since(shell, &fixture, &[&guest.folder()])?
            || guest.is_stale_at_release(shell, &unreleased)?;
        if !stale {
            continue;
        }
        if !shell.has(guest.builder()) {
            eprintln!(
                "sync: {} not installed, so {fixture} isn't remade",
                guest.builder()
            );
            continue;
        }
        guest.build(shell).map_err(|error| {
            format!(
                "{} doesn't build, so {fixture} isn't remade: {error}",
                guest.folder()
            )
        })?;
        let built = format!("{}/gw_wasm_{}.wasm", guest.folder(), guest.name());
        fs::copy(shell.root().join(built), shell.root().join(&fixture))?;
        println!("sync: remade {fixture}");
    }
    // Last: they say the guests above are built.
    let version = &unreleased.version;
    let host = shell.root().join(HOST);
    let released = host.join("wit-released");
    fs::copy(
        host.join("wit/gausswerk.wit"),
        released.join(format!("{version}.wit")),
    )?;
    fs::copy(
        host.join("wit/names.txt"),
        released.join(format!("names-{version}.txt")),
    )?;
    println!("sync: made the copies and guests of contract {version}, not released yet");
    Ok(())
}

/// Fails when the release being prepared would keep an older build of the Go or TypeScript
/// guest.
fn check_guests(shell: &Shell) -> Result {
    let Ok(unreleased) = Unreleased::find(shell)? else {
        return Ok(());
    };
    for guest in Guest::ALL {
        let fixture = unreleased.fixture(guest.name());
        if shell.root().join(&fixture).exists() && guest.is_stale_at_release(shell, &unreleased)? {
            return Err(format!(
                "{fixture} is older than the contract to release: run `cargo xtask sync`"
            )
            .into());
        }
    }
    Ok(())
}

/// Whether files of `sources` changed since the kept build `fixture` was committed, in more than
/// lines of comments (`//`, and ` *` inside TypeScript's), which a build doesn't hold.
fn changed_since(shell: &Shell, fixture: &str, sources: &[&str]) -> Result<bool> {
    let built = shell.git(&["log", "-1", "--format=%H", "--", fixture])?;
    let built = match built.trim_end() {
        "" => "HEAD",
        commit => commit,
    };
    let comments = "-I^[[:space:]]*(//|\\*)";
    let diff = [&["diff", "--quiet", comments, built, "--"], sources].concat();
    let new = [&["ls-files", "-o", "--exclude-standard", "--"], sources].concat();
    Ok(!succeeds(&mut shell.command("git", &diff)) || !shell.git(&new)?.is_empty())
}

/// The examples in other languages, whose builds are kept only when they have to be.
#[derive(Clone, Copy)]
enum Guest {
    Go,
    Js,
}

impl Guest {
    const ALL: [Self; 2] = [Self::Go, Self::Js];

    fn name(self) -> &'static str {
        match self {
            Self::Go => "go",
            Self::Js => "js",
        }
    }

    fn folder(self) -> String {
        format!("plugins/wasm-{}", self.name())
    }

    /// The program that builds it.
    fn builder(self) -> &'static str {
        match self {
            Self::Go => "componentize-go",
            Self::Js => "npm",
        }
    }

    /// Whether the kept build is to be remade for the release being prepared. One not committed
    /// yet was just made.
    fn is_stale_at_release(self, shell: &Shell, unreleased: &Unreleased) -> Result<bool> {
        let manifest = fs::read_to_string(shell.root().join("Cargo.toml"))?;
        let version = quoted(&manifest, "version").ok_or("no version in Cargo.toml")?;
        let fixture = unreleased.fixture(self.name());
        Ok(unreleased.tag != format!("v{version}")
            && shell
                .git(&["status", "--porcelain", "--", &fixture])?
                .is_empty()
            && changed_since(shell, &fixture, &[&self.folder(), WIT])?)
    }

    fn build(self, shell: &Shell) -> Result {
        let folder = shell.root().join(self.folder());
        match self {
            Self::Go => {
                let mut build = shell.command("go", &["run", "./cmd/build"]);
                run_command(build.current_dir(folder).stdout(Stdio::null()))
            }
            Self::Js => {
                install_packages(shell, &folder)?;
                let mut build = shell.command("npm", &["run", "--silent", "build"]);
                // The compiler prints its errors to stdout.
                run_command(build.current_dir(folder))
            }
        }
    }
}

/// Installs the npm packages in `folder`, only when the lock file isn't the one installed:
/// `npm ci` deletes the packages first, and Windows doesn't let it while an editor runs the
/// TypeScript among them as its language server, which leaves half of them. So the copy that
/// says they're whole is made last.
fn install_packages(shell: &Shell, folder: &Path) -> Result {
    let wanted = fs::read(folder.join("package-lock.json"))?;
    let installed = folder.join("node_modules/.installed-lock.json");
    if fs::read(&installed).is_ok_and(|installed| installed == wanted) {
        return Ok(());
    }
    if installed.exists() {
        fs::remove_file(&installed)?;
    }
    let mut install = shell.command("npm", &["ci", "--loglevel", "error"]);
    run_command(install.current_dir(folder).stdout(Stdio::null())).map_err(|error| {
        format!(
            "{error}: if a file is in use (EPERM), close the editor whose language server runs \
             from {}, and try again",
            folder.join("node_modules").display()
        )
    })?;
    fs::write(installed, wanted)?;
    Ok(())
}

/// Remakes the license notices, or with `check`, fails if they're stale.
fn licenses(shell: &Shell, check: bool) -> Result {
    if !shell.has("cargo-about") {
        eprintln!("sync: cargo-about not installed, so the license notices aren't remade");
        return Ok(());
    }
    let made = shell.root().join("target/xtask/licenses.txt");
    let mut command = shell.command("cargo", &["about", "generate", "about.hbs", "-o"]);
    // Shown only if it fails: it warns of each license text it can't place.
    let output = command.arg(&made).output()?;
    if !output.status.success() {
        std::io::stderr().write_all(&output.stderr)?;
        return Err("`cargo about` failed".into());
    }
    // Line endings aside: cargo about writes the platform's, git keeps LF.
    let plain = |file: &Path| fs::read_to_string(file).map(|text| text.replace('\r', ""));
    let made = plain(&made)?;
    let kept = shell.root().join(LICENSES);
    if made == plain(&kept)? {
        return Ok(());
    }
    if check {
        return Err(format!(
            "{LICENSES} is stale (the dependencies changed): run `cargo xtask sync`"
        )
        .into());
    }
    fs::write(kept, made)?;
    println!("sync: remade {LICENSES}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_names_are_read_from_their_lines() {
        let wit = "/// The contract.\npackage gausswerk:plugin@0.3.0;\r\n";
        assert_eq!(wit_version(wit), Some("0.3.0"));
        let manifest = "[package]\nname = \"gw-a\"\nversion = \"0.1.0\"\n[lib]\nname = \"b\"\n";
        assert_eq!(quoted(manifest, "name"), Some("gw-a"));
        assert_eq!(quoted(manifest, "edition"), None);
    }
}
