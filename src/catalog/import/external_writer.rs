use std::io::Write;

use crate::catalog::strings::encode_chain_end;
use crate::error::Result;
use crate::storage::page::PAGE_SIZE;

/// Writes external strings (> 8 bytes) to chained 4096-byte pages during bulk import.
pub struct ExternalWriter {
    buffer: [u8; PAGE_SIZE],
    current_pos: usize,
    base_file_offset: u64,
    pages_written: u32,
    total_strings_added: usize,
}

impl Default for ExternalWriter {
    fn default() -> Self {
        Self::new(PAGE_SIZE as u64) // Page 0 is catalog, Page 1 starts at 4096
    }
}

impl ExternalWriter {
    pub const HEADER_SIZE: usize = 4; // Bytes 0..4 reserved for next_page: u32

    /// Creates an ExternalWriter starting at the given file offset (typically PAGE_SIZE).
    pub fn new(base_file_offset: u64) -> Self {
        Self {
            buffer: [0u8; PAGE_SIZE],
            current_pos: Self::HEADER_SIZE,
            base_file_offset,
            pages_written: 0,
            total_strings_added: 0,
        }
    }

    fn finish_page<W: Write>(&mut self, writer: &mut W) -> Result<()> {
        let next_page_num =
            ((self.base_file_offset / PAGE_SIZE as u64) as u32) + self.pages_written + 1;
        self.buffer[0..4].copy_from_slice(&next_page_num.to_le_bytes());
        writer.write_all(&self.buffer)?;
        self.pages_written += 1;
        self.buffer.fill(0);
        self.current_pos = Self::HEADER_SIZE;
        Ok(())
    }

    /// Adds a string to external pages, returning its 64-bit absolute file offset.
    pub fn add<W: Write>(&mut self, writer: &mut W, s: &str) -> Result<u64> {
        self.add_bytes(writer, s.as_bytes())
    }

    /// Adds an arbitrary byte slice to external pages, returning its 64-bit absolute file offset.
    pub fn add_bytes<W: Write>(&mut self, writer: &mut W, bytes: &[u8]) -> Result<u64> {
        self.total_strings_added += 1;

        let mut len_buf = [0u8; 10];
        let mut len_len = 0usize;
        let mut val = bytes.len();
        while val >= 0x80 {
            len_buf[len_len] = (val as u8 & 0x7F) | 0x80;
            len_len += 1;
            val >>= 7;
        }
        len_buf[len_len] = val as u8;
        len_len += 1;

        if PAGE_SIZE - self.current_pos < len_len {
            self.finish_page(writer)?;
        }

        let blob_offset = self.base_file_offset
            + (self.pages_written as u64 * PAGE_SIZE as u64)
            + (self.current_pos as u64);

        self.buffer[self.current_pos..self.current_pos + len_len]
            .copy_from_slice(&len_buf[..len_len]);
        self.current_pos += len_len;

        let mut remaining = bytes.len();
        let mut written = 0;

        while remaining > 0 {
            if self.current_pos == PAGE_SIZE {
                self.finish_page(writer)?;
            }
            let to_write = std::cmp::min(remaining, PAGE_SIZE - self.current_pos);
            self.buffer[self.current_pos..self.current_pos + to_write]
                .copy_from_slice(&bytes[written..written + to_write]);
            self.current_pos += to_write;
            written += to_write;
            remaining -= to_write;
        }

        Ok(blob_offset)
    }

    /// Flushes the last partial string page to `writer`.
    /// Returns `(first_page: u32, last_page: u32)`. If no strings were added, returns `(0, 0)`.
    pub fn finish<W: Write>(&mut self, writer: &mut W) -> Result<(u32, u32)> {
        if self.total_strings_added == 0 {
            return Ok((0, 0));
        }

        let first_page = (self.base_file_offset / PAGE_SIZE as u64) as u32;
        // The last page stores the append offset instead of a next-page link.
        self.buffer[0..4].copy_from_slice(&encode_chain_end(self.current_pos).to_le_bytes());
        writer.write_all(&self.buffer)?;
        self.pages_written += 1;

        let last_page = first_page + self.pages_written - 1;
        Ok((first_page, last_page))
    }
}
