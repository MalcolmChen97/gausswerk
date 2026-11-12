//! Stand-ins for the WASI interfaces Rust's std imports, where plugins run
//! on wcmp (the web), which has no WASI of its own: natively
//! `wasmtime-wasi` links them, granting nothing but stderr. These grant the
//! same: stderr goes to the log, stdout nowhere, stdin is empty, there are
//! no environment variables or arguments, clocks tell the time, and a
//! plugin that exits or asks for secure random numbers traps (stops). A
//! wait (`block`, `sleep`) returns at once: the UI thread can't wait.
//!
//! The traits come from WASI's own WIT (`wit-wasi/`), so a guest's imports
//! match them as they match `wasmtime-wasi`'s. A WASI interface not listed
//! there (files, sockets) isn't linked: a plugin that imports one fails to
//! load, saying which.

use web_time::{Instant, SystemTime, UNIX_EPOCH};

use crate::engine::{self, Linker, Resource, bail, format_err};
use crate::host::State;

mod bindings {
    wcmp::bindgen!({
        path: "wit-wasi",
        world: "stand-ins",
        imports: { default: trappable },
        with: {
            "wasi:io/error.error": super::IoError,
            "wasi:io/poll.pollable": super::Pollable,
            "wasi:io/streams.input-stream": super::InputStream,
            "wasi:io/streams.output-stream": super::OutputStream,
            "wasi:cli/terminal-input.terminal-input": super::TerminalInput,
            "wasi:cli/terminal-output.terminal-output": super::TerminalOutput,
        },
    });
}

use bindings::wasi::cli::{
    environment, exit, stderr, stdin, stdout, terminal_input, terminal_output, terminal_stderr,
    terminal_stdin, terminal_stdout,
};
use bindings::wasi::clocks::{monotonic_clock, wall_clock};
use bindings::wasi::io::{error, poll, streams};
use bindings::wasi::random::{insecure, insecure_seed, random};

/// An I/O error: never made, as nothing here fails that way.
pub struct IoError;

/// Something to wait for: always ready.
pub struct Pollable;

/// Stdin: always empty.
pub struct InputStream;

/// Stdout or stderr.
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A terminal: never given, as there is none.
pub struct TerminalInput;

/// A terminal: never given, as there is none.
pub struct TerminalOutput;

/// Links the stand-ins, for every plugin.
pub(crate) fn add_to_linker(linker: &mut Linker<State>) -> engine::Result<()> {
    bindings::StandIns::add_to_linker::<State, engine::HasSelf<State>>(linker, |state| state)
}

/// How much a write may hand over at once.
const WRITE_BUDGET: u64 = 1 << 16;

/// When the clocks started: the monotonic clock counts from here.
fn start() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// What a plugin wrote to stderr since its last whole line. Rust's std
/// writes a line in pieces (a panic's location and its message, each of
/// `eprintln!`'s arguments), a write each, and the log should get whole
/// lines: they're logged as their ends come, and what's left when the
/// store goes (a plugin that stopped mid-line) then.
pub(crate) struct StderrLines {
    /// The plugin's file name, to tag its lines.
    name: String,
    line: Vec<u8>,
}

impl StderrLines {
    /// A line longer than this is logged in parts.
    const MAX: usize = 4096;

    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            line: Vec::new(),
        }
    }

    /// Adds `contents`, returning the lines it ended.
    fn push(&mut self, contents: &[u8]) -> Vec<String> {
        self.line.extend_from_slice(contents);
        let mut lines = Vec::new();
        while let Some(end) = self.line.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.line.drain(..=end).collect();
            lines.push(text(&line));
        }
        if self.line.len() > Self::MAX {
            lines.push(text(&std::mem::take(&mut self.line)));
        }
        lines.retain(|line| !line.is_empty());
        lines
    }

    fn write(&mut self, contents: &[u8]) {
        for line in self.push(contents) {
            log::warn!("[{}] {line}", self.name);
        }
    }
}

impl Drop for StderrLines {
    fn drop(&mut self) {
        let rest = text(&self.line);
        if !rest.is_empty() {
            log::warn!("[{}] {rest}", self.name);
        }
    }
}

/// A line's text, without its end.
fn text(line: &[u8]) -> String {
    String::from_utf8_lossy(line).trim_end().to_owned()
}

impl error::Host for State {}

impl error::HostError for State {
    fn to_debug_string(&mut self, _: Resource<IoError>) -> engine::Result<String> {
        Ok(String::new())
    }

    fn drop(&mut self, error: Resource<IoError>) -> engine::Result<()> {
        self.table.delete(error)?;
        Ok(())
    }
}

impl poll::Host for State {
    fn poll(&mut self, pollables: Vec<Resource<Pollable>>) -> engine::Result<Vec<u32>> {
        Ok((0..pollables.len() as u32).collect())
    }
}

impl poll::HostPollable for State {
    fn ready(&mut self, _: Resource<Pollable>) -> engine::Result<bool> {
        Ok(true)
    }

    fn block(&mut self, _: Resource<Pollable>) -> engine::Result<()> {
        Ok(())
    }

    fn drop(&mut self, pollable: Resource<Pollable>) -> engine::Result<()> {
        self.table.delete(pollable)?;
        Ok(())
    }
}

impl streams::Host for State {}

impl streams::HostInputStream for State {
    fn read(
        &mut self,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<Vec<u8>, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn blocking_read(
        &mut self,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<Vec<u8>, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn skip(
        &mut self,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<u64, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn blocking_skip(
        &mut self,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<u64, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn subscribe(&mut self, _: Resource<InputStream>) -> engine::Result<Resource<Pollable>> {
        Ok(self.table.push(Pollable)?)
    }

    fn drop(&mut self, stream: Resource<InputStream>) -> engine::Result<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}

impl streams::HostOutputStream for State {
    fn check_write(
        &mut self,
        _: Resource<OutputStream>,
    ) -> engine::Result<Result<u64, streams::StreamError>> {
        Ok(Ok(WRITE_BUDGET))
    }

    fn write(
        &mut self,
        stream: Resource<OutputStream>,
        contents: Vec<u8>,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        if let OutputStream::Stderr = self.table.get(&stream)? {
            self.stderr.write(&contents);
        }
        Ok(Ok(()))
    }

    fn blocking_write_and_flush(
        &mut self,
        stream: Resource<OutputStream>,
        contents: Vec<u8>,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        self.write(stream, contents)
    }

    fn flush(
        &mut self,
        _: Resource<OutputStream>,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        Ok(Ok(()))
    }

    fn blocking_flush(
        &mut self,
        _: Resource<OutputStream>,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        Ok(Ok(()))
    }

    fn subscribe(&mut self, _: Resource<OutputStream>) -> engine::Result<Resource<Pollable>> {
        Ok(self.table.push(Pollable)?)
    }

    fn write_zeroes(
        &mut self,
        _: Resource<OutputStream>,
        _: u64,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        Ok(Ok(()))
    }

    fn blocking_write_zeroes_and_flush(
        &mut self,
        _: Resource<OutputStream>,
        _: u64,
    ) -> engine::Result<Result<(), streams::StreamError>> {
        Ok(Ok(()))
    }

    fn splice(
        &mut self,
        _: Resource<OutputStream>,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<u64, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn blocking_splice(
        &mut self,
        _: Resource<OutputStream>,
        _: Resource<InputStream>,
        _: u64,
    ) -> engine::Result<Result<u64, streams::StreamError>> {
        Ok(Err(streams::StreamError::Closed))
    }

    fn drop(&mut self, stream: Resource<OutputStream>) -> engine::Result<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}

impl monotonic_clock::Host for State {
    fn now(&mut self) -> engine::Result<u64> {
        Ok(start().elapsed().as_nanos() as u64)
    }

    fn resolution(&mut self) -> engine::Result<u64> {
        Ok(1_000)
    }

    fn subscribe_instant(&mut self, _: u64) -> engine::Result<Resource<Pollable>> {
        Ok(self.table.push(Pollable)?)
    }

    fn subscribe_duration(&mut self, _: u64) -> engine::Result<Resource<Pollable>> {
        Ok(self.table.push(Pollable)?)
    }
}

impl wall_clock::Host for State {
    fn now(&mut self) -> engine::Result<wall_clock::Datetime> {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(wall_clock::Datetime {
            seconds: since.as_secs(),
            nanoseconds: since.subsec_nanos(),
        })
    }

    fn resolution(&mut self) -> engine::Result<wall_clock::Datetime> {
        Ok(wall_clock::Datetime {
            seconds: 0,
            nanoseconds: 1_000_000,
        })
    }
}

impl random::Host for State {
    fn get_random_bytes(&mut self, _: u64) -> engine::Result<Vec<u8>> {
        bail!("secure random numbers aren't available to plugins here")
    }

    fn get_random_u64(&mut self) -> engine::Result<u64> {
        bail!("secure random numbers aren't available to plugins here")
    }
}

/// Insecure random numbers (SplitMix64), seeded from the clocks: enough
/// for hash maps' keys, which is what Rust's std asks for them.
fn insecure_u64() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let mut z = STATE
        .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        .wrapping_add(seed);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl insecure::Host for State {
    fn get_insecure_random_bytes(&mut self, len: u64) -> engine::Result<Vec<u8>> {
        if len > WRITE_BUDGET {
            bail!("asked for {len} random bytes at once");
        }
        let mut bytes = Vec::with_capacity(len as usize + 8);
        while (bytes.len() as u64) < len {
            bytes.extend_from_slice(&insecure_u64().to_le_bytes());
        }
        bytes.truncate(len as usize);
        Ok(bytes)
    }

    fn get_insecure_random_u64(&mut self) -> engine::Result<u64> {
        Ok(insecure_u64())
    }
}

impl insecure_seed::Host for State {
    fn insecure_seed(&mut self) -> engine::Result<(u64, u64)> {
        Ok((insecure_u64(), insecure_u64()))
    }
}

impl environment::Host for State {
    fn get_environment(&mut self) -> engine::Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }

    fn get_arguments(&mut self) -> engine::Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn initial_cwd(&mut self) -> engine::Result<Option<String>> {
        Ok(None)
    }
}

impl exit::Host for State {
    fn exit(&mut self, status: Result<(), ()>) -> engine::Result<()> {
        Err(format_err!(
            "the plugin exited ({})",
            if status.is_ok() { "success" } else { "failure" }
        ))
    }

    fn exit_with_code(&mut self, code: u8) -> engine::Result<()> {
        Err(format_err!("the plugin exited (code {code})"))
    }
}

impl stdin::Host for State {
    fn get_stdin(&mut self) -> engine::Result<Resource<InputStream>> {
        Ok(self.table.push(InputStream)?)
    }
}

impl stdout::Host for State {
    fn get_stdout(&mut self) -> engine::Result<Resource<OutputStream>> {
        Ok(self.table.push(OutputStream::Stdout)?)
    }
}

impl stderr::Host for State {
    fn get_stderr(&mut self) -> engine::Result<Resource<OutputStream>> {
        Ok(self.table.push(OutputStream::Stderr)?)
    }
}

impl terminal_input::Host for State {}

impl terminal_input::HostTerminalInput for State {
    fn drop(&mut self, terminal: Resource<TerminalInput>) -> engine::Result<()> {
        self.table.delete(terminal)?;
        Ok(())
    }
}

impl terminal_output::Host for State {}

impl terminal_output::HostTerminalOutput for State {
    fn drop(&mut self, terminal: Resource<TerminalOutput>) -> engine::Result<()> {
        self.table.delete(terminal)?;
        Ok(())
    }
}

impl terminal_stdin::Host for State {
    fn get_terminal_stdin(&mut self) -> engine::Result<Option<Resource<TerminalInput>>> {
        Ok(None)
    }
}

impl terminal_stdout::Host for State {
    fn get_terminal_stdout(&mut self) -> engine::Result<Option<Resource<TerminalOutput>>> {
        Ok(None)
    }
}

impl terminal_stderr::Host for State {
    fn get_terminal_stderr(&mut self) -> engine::Result<Option<Resource<TerminalOutput>>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_is_logged_a_whole_line_at_a_time() {
        let mut lines = StderrLines::new("p.wasm");
        assert!(lines.push(b"panicked at src/lib.rs:5:9").is_empty());
        assert_eq!(
            lines.push(
                b":
boom"
            ),
            ["panicked at src/lib.rs:5:9:"]
        );
        assert_eq!(
            lines.push(
                b"

note: 
"
            ),
            ["boom", "note:"]
        );
        assert!(lines.line.is_empty());
        let long = vec![b'x'; StderrLines::MAX + 1];
        assert_eq!(lines.push(&long), [String::from_utf8(long).unwrap()]);
        assert!(lines.line.is_empty());
    }
}
