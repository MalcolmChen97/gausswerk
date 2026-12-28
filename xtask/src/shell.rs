//! Runs programs as a terminal in the repository's root would.

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What a command comes to: `Box<dyn Error>` takes any error through `?`, and a text through
/// `.into()`.
pub(crate) type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// The repository's root, and the environment programs run in.
#[derive(Clone)]
pub(crate) struct Shell {
    root: PathBuf,
    /// Variables that differ from this process's: a value, or none to leave it out.
    env: Vec<(OsString, Option<OsString>)>,
}

impl Shell {
    /// The environment `cargo xtask` was called in, without what `cargo run` and rustup add
    /// for this program: with their `RUSTUP_TOOLCHAIN` and `PATH`, a cargo started here is
    /// the toolchain's own rather than rustup's, which knows no `+nightly` and reads no
    /// `rust-toolchain.toml` (`lints/` has another).
    pub(crate) fn new() -> Result<Self> {
        // As it is at run time, as the folder may have moved since this was built.
        let manifest = env::var_os("CARGO_MANIFEST_DIR")
            .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
        let root = manifest
            .parent()
            .ok_or("xtask isn't in a repository")?
            .to_path_buf();

        let mut changes = Vec::new();
        for (name, _) in env::vars_os() {
            let text = name.to_string_lossy();
            if matches!(
                &*text,
                "CARGO" | "RUSTUP_TOOLCHAIN" | "RUSTUP_TOOLCHAIN_SOURCE"
            ) || text.starts_with("CARGO_MANIFEST_")
                || text.starts_with("CARGO_PKG_")
            {
                changes.push((name, None));
            }
        }
        let rustup = env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(env::home_dir()?.join(".rustup")));
        let mut added = vec![root.join("target/xtask")];
        added.extend(rustup.map(|home| home.join("toolchains")));
        for name in ["PATH", "LD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"] {
            let Some(value) = env::var_os(name) else {
                continue;
            };
            let kept: Vec<PathBuf> = env::split_paths(&value)
                .filter(|dir| !added.iter().any(|added| dir.starts_with(added)))
                .collect();
            let value = if kept.is_empty() {
                None
            } else {
                Some(env::join_paths(kept)?)
            };
            changes.push((name.into(), value));
        }
        Ok(Self { root, env: changes })
    }

    /// This one with a variable set, for every program it runs.
    pub(crate) fn with(&self, name: &str, value: &str) -> Self {
        let mut shell = self.clone();
        shell.env.push((name.into(), Some(value.into())));
        shell
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// `program` with `args`, to run in the root.
    pub(crate) fn command(&self, program: &str, args: &[&str]) -> Command {
        // By its path: on Windows, a `Command` finds only .exe files by name, and npm is a .cmd.
        let found = self.find(program);
        let mut command = Command::new(found.unwrap_or_else(|| program.into()));
        command.args(args).current_dir(&self.root);
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
    }

    /// Where `program` is installed, if it is.
    pub(crate) fn find(&self, program: &str) -> Option<PathBuf> {
        let extensions: &[&str] = if cfg!(windows) {
            &["exe", "cmd", "bat"]
        } else {
            &[""]
        };
        let (_, path) = self.env.iter().rfind(|(name, _)| name == "PATH")?;
        env::split_paths(path.as_ref()?)
            .flat_map(|dir| {
                let file = dir.join(program);
                extensions.iter().map(move |ext| file.with_extension(ext))
            })
            .find(|file| file.is_file())
    }

    pub(crate) fn has(&self, program: &str) -> bool {
        self.find(program).is_some()
    }

    /// What `git` with `args` prints.
    pub(crate) fn git(&self, args: &[&str]) -> Result<String> {
        read(&mut self.command("git", args))
    }

    /// The tag of the last release.
    pub(crate) fn last_release(&self) -> Result<String> {
        let tag = self.git(&["describe", "--tags", "--abbrev=0", "--match", "v*"])?;
        Ok(tag.trim_end().to_owned())
    }

    /// The manifests of the plugins in `plugins/`, each a workspace of its own, from the root.
    pub(crate) fn plugin_manifests(&self) -> Result<Vec<String>> {
        let mut manifests = Vec::new();
        for entry in std::fs::read_dir(self.root.join("plugins"))? {
            let manifest = format!(
                "plugins/{}/Cargo.toml",
                entry?.file_name().to_string_lossy()
            );
            if self.root.join(&manifest).is_file() {
                manifests.push(manifest);
            }
        }
        manifests.sort_unstable();
        Ok(manifests)
    }
}

/// Runs `command`, its output going to the terminal; an error if it fails.
pub(crate) fn run(command: &mut Command) -> Result {
    let status = command.status().map_err(|error| not_run(command, &error))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{}` failed ({status})", line(command)).into())
    }
}

/// Runs `command` for what it prints to stdout; its errors go to the terminal.
pub(crate) fn read(command: &mut Command) -> Result<String> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| not_run(command, &error))?;
    if output.status.success() {
        Ok(String::from_utf8(output.stdout)?)
    } else {
        Err(format!("`{}` failed ({})", line(command), output.status).into())
    }
}

/// Whether `command` succeeds; nothing it prints is shown.
pub(crate) fn succeeds(command: &mut Command) -> bool {
    command.output().is_ok_and(|output| output.status.success())
}

/// Runs `command`, handing each line it prints, to stdout or stderr, to `line` as it comes.
/// Whether it succeeded.
pub(crate) fn each_line(mut command: Command, mut line: impl FnMut(&str)) -> Result<bool> {
    // One pipe for both, which keeps their lines in order.
    let (reader, writer) = io::pipe()?;
    command.stdout(writer.try_clone()?).stderr(writer);
    let mut child = command.spawn().map_err(|error| not_run(&command, &error))?;
    // It holds the pipe's writing end, and reading goes on until every one is closed.
    drop(command);
    for text in BufReader::new(reader).split(b'\n') {
        line(String::from_utf8_lossy(&text?).trim_end_matches('\r'));
    }
    Ok(child.wait()?.success())
}

fn not_run(command: &Command, error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        format!(
            "`{}` isn't installed (CONTRIBUTING.md, \"Setting up\", says what is needed)",
            name(command)
        )
    } else {
        format!("`{}`: {error}", line(command))
    }
}

/// `command` as one would type it.
fn line(command: &Command) -> String {
    let mut line = name(command);
    for arg in command.get_args() {
        line.push(' ');
        line.push_str(&arg.to_string_lossy());
    }
    line
}

fn name(command: &Command) -> String {
    let program = Path::new(command.get_program());
    let name = program.file_stem().unwrap_or(program.as_os_str());
    name.to_string_lossy().into_owned()
}
