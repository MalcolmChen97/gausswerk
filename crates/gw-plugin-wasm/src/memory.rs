//! Memory limits on wcmp, which has none of its own: every memory a
//! plugin's core modules define gets a maximum no larger than the plugin's
//! limit, written into the component before it's compiled. Growing past it
//! then fails (Rust's allocator aborts, a trap), as wasmtime's store limits
//! make it natively. Each memory gets the limit: a component whose modules
//! define two may use twice as much. Memories a module imports are another
//! module's, limited there.
//!
//! A component is a header and sections, each an id, its size and its
//! bytes; a core module section (1) holds a whole module, a component
//! section (4) a whole component, and a module's memory section (5) lists
//! its memories' limits. Only those are rewritten (with the sizes of the
//! sections around them); every other byte is copied.

/// The size of a page of memory, unless a memory says otherwise.
const PAGE_LOG2: u32 = 16;

/// `binary` (a component or a core module) with every memory its modules
/// define given a maximum of at most `limit` bytes. Fails if a memory needs
/// more than that from the start (its minimum), or if the binary can't be
/// read.
pub(crate) fn limit_memories(binary: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(binary.len() + 16);
    rewrite(binary, limit, &mut out)?;
    Ok(out)
}

fn rewrite(binary: &[u8], limit: u64, out: &mut Vec<u8>) -> Result<(), String> {
    let header = binary.get(..8).ok_or("it's too short to be WebAssembly")?;
    if header[..4] != *b"\0asm" {
        return Err("it isn't WebAssembly".into());
    }
    // The layer, after the version: 1 for a component, 0 for a module.
    let component = header[6..8] == [1, 0];
    out.extend_from_slice(header);
    let mut reader = Reader {
        bytes: binary,
        at: 8,
    };
    while !reader.done() {
        let id = reader.byte()?;
        let size = reader.u32()? as usize;
        let content = reader.take(size)?;
        let mut rewritten = Vec::new();
        let content = match (component, id) {
            (true, 1 | 4) => {
                rewrite(content, limit, &mut rewritten)?;
                &rewritten[..]
            }
            (false, 5) => {
                rewritten = memories(content, limit)?;
                &rewritten[..]
            }
            _ => content,
        };
        out.push(id);
        write_leb(out, content.len() as u64);
        out.extend_from_slice(content);
    }
    Ok(())
}

/// A module's memory section with each memory's maximum at most `limit`
/// bytes.
fn memories(section: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut reader = Reader {
        bytes: section,
        at: 0,
    };
    let mut out = Vec::with_capacity(section.len() + 8);
    let count = reader.u32()?;
    write_leb(&mut out, count.into());
    for _ in 0..count {
        // Bit 0: it has a maximum; 1: it's shared; 2: its addresses are 64
        // bits; 3: it gives its page size.
        let flags = reader.byte()?;
        if flags & !0b1111 != 0 {
            return Err(format!(
                "a memory has flags this app doesn't know ({flags:#x})"
            ));
        }
        let min = reader.u64()?;
        let max = if flags & 1 != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        let page_log2 = if flags & 0b1000 != 0 {
            reader.u32()?
        } else {
            PAGE_LOG2
        };
        if page_log2 > PAGE_LOG2 {
            return Err(format!("a memory has pages of 2^{page_log2} bytes"));
        }
        let mut pages = limit >> page_log2;
        // 32-bit addresses reach 4 GB at most.
        if flags & 0b100 == 0 {
            pages = pages.min(1 << (32 - page_log2));
        }
        if min > pages {
            return Err(format!(
                "it needs {} MB of memory from the start, over its limit of {} MB",
                (min << page_log2) >> 20,
                limit >> 20
            ));
        }
        out.push(flags | 1);
        write_leb(&mut out, min);
        write_leb(&mut out, max.map_or(pages, |max| max.min(pages)));
        if flags & 0b1000 != 0 {
            write_leb(&mut out, page_log2.into());
        }
    }
    if !reader.done() {
        return Err("its memory section has bytes after its memories".into());
    }
    Ok(out)
}

/// Reads a binary from `at`.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len());
        let taken = &self.bytes[self.at..end.ok_or("a section runs past the end")?];
        self.at += len;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    /// An unsigned LEB128 number: 7 bits a byte, low bits first, the top
    /// bit set on all but the last.
    fn u64(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("a number is too long".into())
    }

    fn u32(&mut self) -> Result<u32, String> {
        u32::try_from(self.u64()?).map_err(|_| "a number is too big".into())
    }
}

/// Writes `value` as an unsigned LEB128 number.
fn write_leb(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// The limits of the memories `binary`'s modules define, in the order
    /// they're found, read with wasmparser.
    fn limits(binary: &[u8]) -> Vec<(u64, Option<u64>)> {
        let mut found = Vec::new();
        for payload in wasmparser::Parser::new(0).parse_all(binary) {
            if let wasmparser::Payload::MemorySection(memories) = payload.unwrap() {
                for memory in memories {
                    let memory = memory.unwrap();
                    found.push((memory.initial, memory.maximum));
                }
            }
        }
        found
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read(path).unwrap()
    }

    #[test]
    fn every_memory_a_component_defines_gets_the_limit_as_its_maximum() {
        for name in ["example-0.2.0.wasm", "minimal-0.2.0.wasm"] {
            let component = fixture(name);
            let before = limits(&component);
            assert!(!before.is_empty(), "{name} defines a memory");
            let limited = limit_memories(&component, 256 << 20).unwrap();
            let after = limits(&limited);
            assert_eq!(after.len(), before.len(), "{name}");
            for ((min, max), (min_after, max_after)) in before.iter().zip(&after) {
                assert_eq!(min, min_after, "{name}: the minimum stays");
                let pages = (256 << 20) >> 16;
                assert_eq!(
                    *max_after,
                    Some(max.map_or(pages, |m| m.min(pages))),
                    "{name}"
                );
            }
            // Nothing else changed: limited again, it's the same.
            assert_eq!(limit_memories(&limited, 256 << 20).unwrap(), limited);
        }
    }

    #[test]
    fn a_memory_that_starts_over_the_limit_or_a_broken_binary_is_refused() {
        let component = fixture("minimal-0.2.0.wasm");
        let why = limit_memories(&component, 64 << 10).unwrap_err();
        assert!(
            why.contains("from the start, over its limit of 0 MB"),
            "{why}"
        );
        assert_eq!(
            limit_memories(b"\0asm\x0d\0\x01\0\x01\x05", 1 << 30).unwrap_err(),
            "a section runs past the end"
        );
        assert_eq!(
            limit_memories(b"hello", 1 << 30).unwrap_err(),
            "it's too short to be WebAssembly"
        );
    }

    #[test]
    fn numbers_are_read_and_written_as_leb128() {
        for value in [0, 1, 127, 128, 16_384, u32::MAX.into(), u64::MAX] {
            let mut out = Vec::new();
            write_leb(&mut out, value);
            let mut reader = Reader { bytes: &out, at: 0 };
            assert_eq!(reader.u64().unwrap(), value);
            assert!(reader.done());
        }
    }
}
