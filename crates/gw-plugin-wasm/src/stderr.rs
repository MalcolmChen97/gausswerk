//! A plugin's stderr (`eprintln!`, a panic's message) goes to the log, a
//! whole line at a time, tagged with the plugin's file name: on wcmp
//! through `wasi.rs`'s stand-ins, natively through [`LoggedStderr`], which
//! wasmtime-wasi writes to. Inheriting the process's stderr instead would
//! leave the lines untagged, so nothing would say which plugin wrote them.

/// How much a write may hand over at once.
pub(crate) const WRITE_BUDGET: usize = 1 << 16;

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

    pub(crate) fn write(&mut self, contents: &[u8]) {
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

#[cfg(not(wcmp))]
pub(crate) use native::LoggedStderr;

/// wasmtime-wasi's side: a stderr stream it can hand the plugin.
#[cfg(not(wcmp))]
mod native {
    use std::pin::Pin;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll};

    use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
    use wasmtime_wasi::p2::{OutputStream, Pollable, StreamResult};

    use super::{StderrLines, WRITE_BUDGET};

    /// A plugin's stderr. wasmtime-wasi asks for a stream each time the
    /// plugin gets its stderr, so they're clones, sharing the line being
    /// written; it's logged once the last one goes with the store. Only
    /// natively, where waiting for a lock is fine: the web's UI thread
    /// can't.
    #[derive(Clone)]
    pub(crate) struct LoggedStderr(Arc<Mutex<StderrLines>>);

    impl LoggedStderr {
        pub(crate) fn new(name: &str) -> Self {
            Self(Arc::new(Mutex::new(StderrLines::new(name))))
        }

        /// The lines, even after a panic while they were held: they're
        /// only ever added to.
        fn lines(&self) -> MutexGuard<'_, StderrLines> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl IsTerminal for LoggedStderr {
        fn is_terminal(&self) -> bool {
            false
        }
    }

    impl StdoutStream for LoggedStderr {
        fn p2_stream(&self) -> Box<dyn OutputStream> {
            Box::new(self.clone())
        }

        fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
            Box::new(self.clone())
        }
    }

    // `async_trait` turns the `async fn` into one returning a boxed future,
    // which a trait object (`dyn Pollable`) needs.
    #[wasmtime_wasi::async_trait]
    impl Pollable for LoggedStderr {
        /// Always ready: writes never wait.
        async fn ready(&mut self) {}
    }

    impl OutputStream for LoggedStderr {
        fn write(&mut self, bytes: bytes::Bytes) -> StreamResult<()> {
            self.lines().write(&bytes);
            Ok(())
        }

        fn flush(&mut self) -> StreamResult<()> {
            Ok(())
        }

        fn check_write(&mut self) -> StreamResult<usize> {
            Ok(WRITE_BUDGET)
        }
    }

    impl tokio::io::AsyncWrite for LoggedStderr {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.lines().write(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_streams_share_the_line_being_written() {
            let stderr = LoggedStderr::new("p.wasm");
            let mut first = stderr.p2_stream();
            let mut second = stderr.p2_stream();
            first.write("panicked at ".into()).unwrap();
            second.write("src/lib.rs:5:9".into()).unwrap();
            assert_eq!(stderr.lines().line, b"panicked at src/lib.rs:5:9");
            second.write(":\n".into()).unwrap();
            assert!(stderr.lines().line.is_empty());
        }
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
