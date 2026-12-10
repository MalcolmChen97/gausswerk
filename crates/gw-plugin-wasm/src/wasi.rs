//! Stand-ins for the WASI interfaces Rust's std imports, and those other
//! languages' runtimes import as well (Go's, JavaScript's), linked for
//! every plugin on both engines, so a plugin gets the same on the desktop
//! as on the web: nothing but stderr, the time and random numbers. Stderr goes to the
//! log, stdout nowhere, stdin is empty, there are no environment variables,
//! arguments or folders (so no file can be opened), clocks tell the time,
//! random numbers are the system's (the browser's on the web), and a plugin
//! that exits traps (stops). A wait (`block`, `sleep`) returns at once:
//! the web's UI thread can't wait.
//!
//! wcmp has no WASI of its own. wasmtime's, `wasmtime-wasi`, isn't used
//! natively: it brings tokio, futures, rustix and a URL parser for what is
//! a few hundred lines here, and grants more than the web can (files,
//! waits that wait), so a plugin could work on the desktop and fail on the
//! web.
//!
//! The traits come from WASI's own WIT (`wit-wasi/`), so a guest's imports
//! match them as they match `wasmtime-wasi`'s. A WASI interface not listed
//! there (sockets, HTTP) isn't linked: a plugin that imports one fails to
//! load, saying which.

use web_time::{Instant, SystemTime, UNIX_EPOCH};

use crate::engine::{self, Linker, Resource, bail, format_err};
use crate::host::State;

mod bindings {
    crate::engine::bindgen!({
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
            "wasi:filesystem/types.descriptor": super::Descriptor,
            "wasi:filesystem/types.directory-entry-stream": super::DirectoryEntryStream,
        },
    });
}

use self::bindings::wasi::cli::{
    environment, exit, stderr, stdin, stdout, terminal_input, terminal_output, terminal_stderr,
    terminal_stdin, terminal_stdout,
};
use self::bindings::wasi::clocks::{monotonic_clock, wall_clock};
use self::bindings::wasi::filesystem::types::{
    Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry, ErrorCode, Filesize,
    MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
};
use self::bindings::wasi::filesystem::{preopens, types as filesystem};
use self::bindings::wasi::io::{error, poll, streams};
use self::bindings::wasi::random::{insecure, insecure_seed, random};

/// An I/O error: never made, as nothing here fails that way.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct IoError;

/// Something to wait for: always ready.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Pollable;

/// Stdin: always empty.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct InputStream;

/// Stdout or stderr.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A terminal: never given, as there is none.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct TerminalInput;

/// A terminal: never given, as there is none.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct TerminalOutput;

/// A file or folder: never made, as there are no folders to open one in.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct Descriptor;

/// A folder's entries: never made, as there are no folders.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct DirectoryEntryStream;

/// Links the stand-ins, for every plugin.
pub(crate) fn add_to_linker(linker: &mut Linker<State>) -> engine::Result<()> {
    bindings::StandIns::add_to_linker::<State, engine::HasSelf<State>>(linker, |state| state)
}

/// How much a write may hand over at once, as WASI counts.
const WRITE_BUDGET: u64 = crate::stderr::WRITE_BUDGET as u64;

/// When the clocks started: the monotonic clock counts from here.
fn start() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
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
    fn get_random_bytes(&mut self, len: u64) -> engine::Result<Vec<u8>> {
        if len > WRITE_BUDGET {
            bail!("asked for {len} random bytes at once");
        }
        let mut bytes = vec![0; len as usize];
        getrandom::fill(&mut bytes).map_err(|e| format_err!("no random numbers: {e}"))?;
        Ok(bytes)
    }

    fn get_random_u64(&mut self) -> engine::Result<u64> {
        getrandom::u64().map_err(|e| format_err!("no random numbers: {e}"))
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

impl preopens::Host for State {
    fn get_directories(&mut self) -> engine::Result<Vec<(Resource<Descriptor>, String)>> {
        Ok(Vec::new())
    }
}

/// What every call on a descriptor answers. None is ever handed out, so a
/// guest can only call these with a handle it made up.
fn no_file<T>() -> engine::Result<Result<T, ErrorCode>> {
    Ok(Err(ErrorCode::BadDescriptor))
}

impl filesystem::Host for State {
    fn filesystem_error_code(&mut self, _: Resource<IoError>) -> engine::Result<Option<ErrorCode>> {
        Ok(None)
    }
}

impl filesystem::HostDescriptor for State {
    fn read_via_stream(
        &mut self,
        _: Resource<Descriptor>,
        _: Filesize,
    ) -> engine::Result<Result<Resource<InputStream>, ErrorCode>> {
        no_file()
    }

    fn write_via_stream(
        &mut self,
        _: Resource<Descriptor>,
        _: Filesize,
    ) -> engine::Result<Result<Resource<OutputStream>, ErrorCode>> {
        no_file()
    }

    fn append_via_stream(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<Resource<OutputStream>, ErrorCode>> {
        no_file()
    }

    fn advise(
        &mut self,
        _: Resource<Descriptor>,
        _: Filesize,
        _: Filesize,
        _: Advice,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn sync_data(&mut self, _: Resource<Descriptor>) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn get_flags(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<DescriptorFlags, ErrorCode>> {
        no_file()
    }

    fn get_type(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<DescriptorType, ErrorCode>> {
        no_file()
    }

    fn set_size(
        &mut self,
        _: Resource<Descriptor>,
        _: Filesize,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn set_times(
        &mut self,
        _: Resource<Descriptor>,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn read(
        &mut self,
        _: Resource<Descriptor>,
        _: Filesize,
        _: Filesize,
    ) -> engine::Result<Result<(Vec<u8>, bool), ErrorCode>> {
        no_file()
    }

    fn write(
        &mut self,
        _: Resource<Descriptor>,
        _: Vec<u8>,
        _: Filesize,
    ) -> engine::Result<Result<Filesize, ErrorCode>> {
        no_file()
    }

    fn read_directory(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<Resource<DirectoryEntryStream>, ErrorCode>> {
        no_file()
    }

    fn sync(&mut self, _: Resource<Descriptor>) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn create_directory_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn stat(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<DescriptorStat, ErrorCode>> {
        no_file()
    }

    fn stat_at(
        &mut self,
        _: Resource<Descriptor>,
        _: PathFlags,
        _: String,
    ) -> engine::Result<Result<DescriptorStat, ErrorCode>> {
        no_file()
    }

    fn set_times_at(
        &mut self,
        _: Resource<Descriptor>,
        _: PathFlags,
        _: String,
        _: NewTimestamp,
        _: NewTimestamp,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn link_at(
        &mut self,
        _: Resource<Descriptor>,
        _: PathFlags,
        _: String,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn open_at(
        &mut self,
        _: Resource<Descriptor>,
        _: PathFlags,
        _: String,
        _: OpenFlags,
        _: DescriptorFlags,
    ) -> engine::Result<Result<Resource<Descriptor>, ErrorCode>> {
        no_file()
    }

    fn readlink_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<String, ErrorCode>> {
        no_file()
    }

    fn remove_directory_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn rename_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn symlink_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn unlink_file_at(
        &mut self,
        _: Resource<Descriptor>,
        _: String,
    ) -> engine::Result<Result<(), ErrorCode>> {
        no_file()
    }

    fn is_same_object(
        &mut self,
        _: Resource<Descriptor>,
        _: Resource<Descriptor>,
    ) -> engine::Result<bool> {
        Ok(false)
    }

    fn metadata_hash(
        &mut self,
        _: Resource<Descriptor>,
    ) -> engine::Result<Result<MetadataHashValue, ErrorCode>> {
        no_file()
    }

    fn metadata_hash_at(
        &mut self,
        _: Resource<Descriptor>,
        _: PathFlags,
        _: String,
    ) -> engine::Result<Result<MetadataHashValue, ErrorCode>> {
        no_file()
    }

    fn drop(&mut self, descriptor: Resource<Descriptor>) -> engine::Result<()> {
        self.table.delete(descriptor)?;
        Ok(())
    }
}

impl filesystem::HostDirectoryEntryStream for State {
    fn read_directory_entry(
        &mut self,
        _: Resource<DirectoryEntryStream>,
    ) -> engine::Result<Result<Option<DirectoryEntry>, ErrorCode>> {
        no_file()
    }

    fn drop(&mut self, stream: Resource<DirectoryEntryStream>) -> engine::Result<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}
