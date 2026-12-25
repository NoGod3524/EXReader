// SPDX-License-Identifier: MIT
//! A synchronous byte source with a resumable JavaScript transport. A miss is
//! reported out of band as well as through the SDK error path. The JS driver
//! awaits that one range, then retries the same immutable operation.
use exreader_core::{
    error::{Error, Limits, Result},
    source::ByteSource,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

pub(crate) struct Ranges {
    length: usize,
    chunk: usize,
    state: Mutex<Cache>,
}
#[derive(Default)]
struct Cache {
    entries: HashMap<usize, Box<[u8]>>,
    incoming: VecDeque<usize>,
    missing: Option<usize>,
    bytes: usize,
}
impl Ranges {
    pub(crate) fn new(length: usize, chunk: usize) -> Result<Self> {
        if length == 0 || length > i32::MAX as usize || chunk == 0 || chunk > 4 * 1024 * 1024 {
            return Err(Error::argument("Invalid PDF length or HTTP chunk size"));
        }
        Ok(Self {
            length,
            chunk,
            state: Mutex::default(),
        })
    }
    pub(crate) fn chunk(&self) -> usize {
        self.chunk
    }
    pub(crate) fn missing(&self) -> Option<usize> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .missing
            .take()
    }
    pub(crate) fn supply(&self, start: usize, bytes: Vec<u8>) -> Result<()> {
        if !start.is_multiple_of(self.chunk)
            || start >= self.length
            || bytes.len() != self.chunk.min(self.length - start)
        {
            return Err(Error::io("Misaligned or truncated PDF range"));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::io("Range cache unavailable"))?;
        if let Some(old) = state.entries.get(&start) {
            return if old.as_ref() == bytes {
                Ok(())
            } else {
                Err(Error::io("PDF changed during range loading"))
            };
        }
        // Keep enough encoded bytes for a full SDK materialization. Sparse
        // sources can have much larger logical sizes and cycle through slots.
        while state.bytes + bytes.len() > Limits::MAX_INPUT as usize
            || state.entries.len() >= 262_144
        {
            let key = state
                .incoming
                .pop_front()
                .ok_or_else(|| Error::limit("Range cache overflow"))?;
            if let Some(stale) = state.entries.remove(&key) {
                state.bytes -= stale.len();
            }
        }
        state.bytes += bytes.len();
        state.incoming.push_back(start);
        state.entries.insert(start, bytes.into_boxed_slice());
        Ok(())
    }
}
impl ByteSource for Ranges {
    fn size(&self) -> u64 {
        self.length as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let at = usize::try_from(offset).map_err(|_| Error::io("Invalid PDF offset"))?;
        if at >= self.length || buf.is_empty() {
            return Ok(0);
        }
        let base = at / self.chunk * self.chunk;
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::io("Range cache unavailable"))?;
        let Some(block) = state.entries.get(&base) else {
            state.missing.get_or_insert(base);
            return Err(Error::io("PDF range pending"));
        };
        let source = &block[at - base..];
        let n = buf.len().min(source.len());
        buf[..n].copy_from_slice(&source[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_end_does_not_allocate_the_gap() {
        let ranges = Ranges::new(0x7fff_ffff, 65_536).unwrap();
        let mut read = [0; 4];
        assert!(ranges.read_at(0x7fff_fffb, &mut read).is_err());
        assert_eq!(ranges.missing(), Some(0x7fff_0000));
        assert!(ranges.supply(0x7fff_0000, vec![0; 65536]).is_err());
        ranges.supply(0x7fff_0000, vec![42; 65535]).unwrap();
        assert_eq!(ranges.read_at(0x7fff_fffb, &mut read).unwrap(), 4);
        assert_eq!(read, [42; 4]);
        assert!(ranges.supply(0x7fff_0000, vec![17; 65535]).is_err());
    }
}
