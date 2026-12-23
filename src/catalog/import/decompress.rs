//! Transparent streaming decompression for `.qm` bulk-import inputs.
//!
//! Peeks up to 6 leading bytes from any [`BufRead`] source to detect bzip2 (`BZh[1-9]`), gzip
//! (`1f 8b`), zstd (`28 b5 2f fd`), or xz (`fd 37 7a 58 5a 00`) streams (including multi-stream
//! `pbzip2`/`pigz`/`pzstd`/`pxz` archives) and wraps the reader in a pure-Rust streaming
//! decompressor so arbitrarily large files are decoded in a pipeline without buffering the whole
//! payload in memory. Plain `.qm` streams pass through with zero extra buffering once the 6-byte
//! prefix has been consumed.

use std::io::{self, BufRead, Read};

#[cfg(feature = "compressed-import")]
use std::io::BufReader;

const MAX_MAGIC_LEN: usize = 6;

/// Detected compression format of a `.qm` input stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionFormat {
    Plain,
    Bzip2,
    Gzip,
    Zstd,
    Xz,
}

/// Replays a small already-read prefix before delegating to the underlying reader.
struct PrefixReader<'a, R: ?Sized> {
    prefix: [u8; MAX_MAGIC_LEN],
    pos: usize,
    len: usize,
    inner: &'a mut R,
}

impl<'a, R: Read + ?Sized> Read for PrefixReader<'a, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.len {
            let avail = self.len - self.pos;
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

impl<'a, R: BufRead + ?Sized> BufRead for PrefixReader<'a, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos < self.len {
            return Ok(&self.prefix[self.pos..self.len]);
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        if self.pos < self.len {
            let take = amt.min(self.len - self.pos);
            self.pos += take;
            let rem = amt - take;
            if rem > 0 {
                self.inner.consume(rem);
            }
        } else {
            self.inner.consume(amt);
        }
    }
}

/// Pure-Rust streaming multi-frame Zstandard decoder built on [`ruzstd::decoding::StreamingDecoder`].
///
/// Handles both single-frame `.zst` files and concatenated multi-frame archives (e.g. `pzstd`)
/// with bounded memory by checking [`BufRead::fill_buf`] at frame boundaries.
#[cfg(feature = "compressed-import")]
struct MultiZstdReader<R: BufRead> {
    state: ZstdState<R>,
}

#[cfg(feature = "compressed-import")]
enum ZstdState<R: BufRead> {
    Active(Box<ruzstd::decoding::StreamingDecoder<R, ruzstd::decoding::FrameDecoder>>),
    Done,
}

#[cfg(feature = "compressed-import")]
impl<R: BufRead> MultiZstdReader<R> {
    fn new(reader: R) -> io::Result<Self> {
        let dec = ruzstd::decoding::StreamingDecoder::new(reader)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(Self {
            state: ZstdState::Active(Box::new(dec)),
        })
    }
}

#[cfg(feature = "compressed-import")]
impl<R: BufRead> Read for MultiZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match &mut self.state {
                ZstdState::Done => return Ok(0),
                ZstdState::Active(dec) => {
                    let n = dec.read(buf)?;
                    if n > 0 {
                        return Ok(n);
                    }
                    // Current frame finished; inspect underlying BufRead for another concatenated frame.
                    let ZstdState::Active(dec) =
                        std::mem::replace(&mut self.state, ZstdState::Done)
                    else {
                        return Ok(0);
                    };
                    let mut source = dec.into_inner();
                    if source.fill_buf()?.is_empty() {
                        return Ok(0);
                    }
                    let next = ruzstd::decoding::StreamingDecoder::new(source)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                    self.state = ZstdState::Active(Box::new(next));
                }
            }
        }
    }
}

/// Loops `Read::read` until `buf` is filled or the underlying stream reaches EOF.
///
/// Prevents short reads from pipes/HTTP streams (e.g. a 1-byte read) from tripping decoders
/// that call `read()` instead of `read_exact()` for small multi-byte headers/padding.
#[cfg(feature = "compressed-import")]
struct FullRead<R> {
    inner: R,
}

#[cfg(feature = "compressed-import")]
impl<R: Read> Read for FullRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut total = 0;
        while total < buf.len() {
            match self.inner.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if total > 0 {
                        return Ok(total);
                    }
                    return Err(e);
                }
            }
        }
        Ok(total)
    }
}

enum DecompressInner<'a, R: BufRead + ?Sized> {
    Plain(PrefixReader<'a, R>),
    #[cfg(feature = "compressed-import")]
    Bzip2(Box<BufReader<bzip2::read::MultiBzDecoder<PrefixReader<'a, R>>>>),
    #[cfg(feature = "compressed-import")]
    Gzip(Box<BufReader<flate2::read::MultiGzDecoder<PrefixReader<'a, R>>>>),
    #[cfg(feature = "compressed-import")]
    Zstd(Box<BufReader<MultiZstdReader<PrefixReader<'a, R>>>>),
    #[cfg(feature = "compressed-import")]
    Xz(Box<BufReader<lzma_rust2::XzReader<FullRead<PrefixReader<'a, R>>>>>),
}

/// A [`BufRead`] adapter that transparently decompresses `.qm.bz2`, `.qm.gz`, `.qm.zst`, and
/// `.qm.xz` streams in a bounded-memory streaming pipeline.
pub struct AutoDecompressReader<'a, R: BufRead + ?Sized> {
    inner: DecompressInner<'a, R>,
}

impl<'a, R: BufRead + ?Sized> AutoDecompressReader<'a, R> {
    /// Inspects the first up-to-6 bytes of `reader` and returns a streaming [`BufRead`] adapter
    /// together with the detected [`CompressionFormat`].
    pub fn wrap(reader: &'a mut R) -> io::Result<(Self, CompressionFormat)> {
        let mut prefix = [0u8; MAX_MAGIC_LEN];
        let mut len = 0usize;
        while len < MAX_MAGIC_LEN {
            match reader.read(&mut prefix[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }

        let format = detect_magic(&prefix[..len]);
        let prefixed = PrefixReader {
            prefix,
            pos: 0,
            len,
            inner: reader,
        };

        let inner = match format {
            CompressionFormat::Plain => DecompressInner::Plain(prefixed),
            CompressionFormat::Bzip2 => {
                #[cfg(feature = "compressed-import")]
                {
                    let dec = bzip2::read::MultiBzDecoder::new(prefixed);
                    DecompressInner::Bzip2(Box::new(BufReader::with_capacity(256 * 1024, dec)))
                }
                #[cfg(not(feature = "compressed-import"))]
                {
                    let _ = prefixed;
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "bzip2-compressed .qm input requires the 'compressed-import' feature",
                    ));
                }
            }
            CompressionFormat::Gzip => {
                #[cfg(feature = "compressed-import")]
                {
                    let dec = flate2::read::MultiGzDecoder::new(prefixed);
                    DecompressInner::Gzip(Box::new(BufReader::with_capacity(256 * 1024, dec)))
                }
                #[cfg(not(feature = "compressed-import"))]
                {
                    let _ = prefixed;
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "gzip-compressed .qm input requires the 'compressed-import' feature",
                    ));
                }
            }
            CompressionFormat::Zstd => {
                #[cfg(feature = "compressed-import")]
                {
                    let dec = MultiZstdReader::new(prefixed)?;
                    DecompressInner::Zstd(Box::new(BufReader::with_capacity(256 * 1024, dec)))
                }
                #[cfg(not(feature = "compressed-import"))]
                {
                    let _ = prefixed;
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "zstd-compressed .qm input requires the 'compressed-import' feature",
                    ));
                }
            }
            CompressionFormat::Xz => {
                #[cfg(feature = "compressed-import")]
                {
                    let dec = lzma_rust2::XzReader::new(FullRead { inner: prefixed }, true);
                    DecompressInner::Xz(Box::new(BufReader::with_capacity(256 * 1024, dec)))
                }
                #[cfg(not(feature = "compressed-import"))]
                {
                    let _ = prefixed;
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "xz-compressed .qm input requires the 'compressed-import' feature",
                    ));
                }
            }
        };

        Ok((Self { inner }, format))
    }
}

fn detect_magic(head: &[u8]) -> CompressionFormat {
    if head.len() >= 6 && head[..6] == [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00] {
        return CompressionFormat::Xz;
    }
    if head.len() >= 4 && head[..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        return CompressionFormat::Zstd;
    }
    if head.len() >= 4
        && head[0] == b'B'
        && head[1] == b'Z'
        && head[2] == b'h'
        && (b'1'..=b'9').contains(&head[3])
    {
        return CompressionFormat::Bzip2;
    }
    if head.len() >= 2 && head[0] == 0x1f && head[1] == 0x8b {
        return CompressionFormat::Gzip;
    }
    CompressionFormat::Plain
}

impl<R: BufRead + ?Sized> Read for AutoDecompressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            DecompressInner::Plain(r) => r.read(buf),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Bzip2(r) => r.read(buf),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Gzip(r) => r.read(buf),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Zstd(r) => r.read(buf),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Xz(r) => r.read(buf),
        }
    }
}

impl<R: BufRead + ?Sized> BufRead for AutoDecompressReader<'_, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        match &mut self.inner {
            DecompressInner::Plain(r) => r.fill_buf(),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Bzip2(r) => r.fill_buf(),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Gzip(r) => r.fill_buf(),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Zstd(r) => r.fill_buf(),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Xz(r) => r.fill_buf(),
        }
    }

    fn consume(&mut self, amt: usize) {
        match &mut self.inner {
            DecompressInner::Plain(r) => r.consume(amt),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Bzip2(r) => r.consume(amt),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Gzip(r) => r.consume(amt),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Zstd(r) => r.consume(amt),
            #[cfg(feature = "compressed-import")]
            DecompressInner::Xz(r) => r.consume(amt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Simulates a pipe/socket that yields only 1 byte per `read()` call.
    struct OneByteReader<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl Read for OneByteReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.data.len() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.data[self.pos];
            self.pos += 1;
            Ok(1)
        }
    }

    impl BufRead for OneByteReader<'_> {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.pos >= self.data.len() {
                return Ok(&[]);
            }
            Ok(&self.data[self.pos..self.pos + 1])
        }

        fn consume(&mut self, amt: usize) {
            self.pos = (self.pos + amt).min(self.data.len());
        }
    }

    #[test]
    fn plain_and_empty_passthrough() {
        let mut empty = Cursor::new(b"".as_slice());
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut empty).unwrap();
        assert_eq!(fmt, CompressionFormat::Plain);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert!(out.is_empty());

        let sample = b"N1 :Person name:\"Alice\"\n";
        let mut slow = OneByteReader {
            data: sample,
            pos: 0,
        };
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut slow).unwrap();
        assert_eq!(fmt, CompressionFormat::Plain);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out.as_bytes(), sample);
    }

    #[cfg(feature = "compressed-import")]
    #[test]
    fn bzip2_and_multistream_bzip2_decompress_across_short_reads() {
        use bzip2::Compression;
        use bzip2::write::BzEncoder;
        use std::io::Write;

        let part1 = "N1 :Person name:\"Alice\"\n";
        let part2 = "N2 :Person name:\"Bob\"\nN1 -> N2 :KNOWS\n";

        let mut combined = Vec::new();
        for part in [part1, part2] {
            let mut enc = BzEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(part.as_bytes()).unwrap();
            combined.extend_from_slice(&enc.finish().unwrap());
        }

        let mut slow = OneByteReader {
            data: &combined,
            pos: 0,
        };
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut slow).unwrap();
        assert_eq!(fmt, CompressionFormat::Bzip2);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, format!("{part1}{part2}"));
    }

    #[cfg(feature = "compressed-import")]
    #[test]
    fn gzip_and_multimember_gzip_decompress_across_short_reads() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;

        let part1 = "N1 :Person name:\"Alice\"\n";
        let part2 = "N2 :Person name:\"Bob\"\nN1 -> N2 :KNOWS\n";

        let mut combined = Vec::new();
        for part in [part1, part2] {
            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(part.as_bytes()).unwrap();
            combined.extend_from_slice(&enc.finish().unwrap());
        }

        let mut slow = OneByteReader {
            data: &combined,
            pos: 0,
        };
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut slow).unwrap();
        assert_eq!(fmt, CompressionFormat::Gzip);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, format!("{part1}{part2}"));
    }

    #[cfg(feature = "compressed-import")]
    #[test]
    fn zstd_and_multiframe_zstd_decompress_across_short_reads() {
        use ruzstd::encoding::{CompressionLevel, compress_to_vec};

        let part1 = "N1 :Person name:\"Alice\"\n";
        let part2 = "N2 :Person name:\"Bob\"\nN1 -> N2 :KNOWS\n";

        let mut combined = Vec::new();
        for part in [part1, part2] {
            combined
                .extend_from_slice(&compress_to_vec(part.as_bytes(), CompressionLevel::Fastest));
        }

        let mut slow = OneByteReader {
            data: &combined,
            pos: 0,
        };
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut slow).unwrap();
        assert_eq!(fmt, CompressionFormat::Zstd);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, format!("{part1}{part2}"));
    }

    #[cfg(feature = "compressed-import")]
    #[test]
    fn xz_and_multistream_xz_decompress_across_short_reads() {
        use lzma_rust2::{XzOptions, XzWriter};
        use std::io::Write;

        let part1 = "N1 :Person name:\"Alice\"\n";
        let part2 = "N2 :Person name:\"Bob\"\nN1 -> N2 :KNOWS\n";

        let mut combined = Vec::new();
        for part in [part1, part2] {
            let mut enc = XzWriter::new(Vec::new(), XzOptions::with_preset(0)).unwrap();
            enc.write_all(part.as_bytes()).unwrap();
            combined.extend_from_slice(&enc.finish().unwrap());
        }

        let mut slow = OneByteReader {
            data: &combined,
            pos: 0,
        };
        let (mut r, fmt) = AutoDecompressReader::wrap(&mut slow).unwrap();
        assert_eq!(fmt, CompressionFormat::Xz);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, format!("{part1}{part2}"));
    }
}
