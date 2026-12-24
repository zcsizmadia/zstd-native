//! The seekable format (`contrib/seekable_format` of libzstd, version
//! 0.1.0): independent frames, and a table of their sizes in a skippable
//! frame at the end. Any decoder reads such a file from start to end;
//! [`SeekableDecoder`] also reads from any position, by decoding only the
//! frames it needs.
//!
//! The table is untrusted input: its size is checked against the file's
//! before anything is allocated, and every frame against its entry.

use alloc::vec::Vec;
use core::ops::Range;

use crate::error::{Error, Result};
use crate::frame::read_le32;

/// `ZSTD_SEEKABLE_MAGICNUMBER`
const SEEKABLE_MAGIC: u32 = 0x8F92_EAB1;
/// The skippable frame's magic number (`ZSTD_MAGIC_SKIPPABLE_START | 0xE`).
const TABLE_MAGIC: u32 = 0x184D_2A5E;
/// `ZSTD_seekTableFooterSize`
const FOOTER_SIZE: usize = 9;
/// `ZSTD_SKIPPABLEHEADERSIZE`
const HEADER_SIZE: usize = 8;
/// `ZSTD_SEEKABLE_MAXFRAMES`
const MAX_FRAMES: u32 = 0x800_0000;
/// `ZSTD_SEEKABLE_MAX_FRAME_DECOMPRESSED_SIZE`
#[cfg(feature = "std")]
const MAX_FRAME_SIZE: u32 = 0x4000_0000;

/// One frame of a [`SeekTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SeekableFrame {
    /// Where the compressed frame is in the file.
    pub compressed: Range<u64>,
    /// Where its content is in the decompressed data.
    pub decompressed: Range<u64>,
    /// The low 32 bits of the content's XXH64, if the table has checksums.
    pub checksum: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    /// Ends of the frame, compressed and decompressed (it starts at the
    /// previous frame's).
    c_end: u64,
    d_end: u64,
    checksum: u32,
}

/// The seek table of a file in the seekable format: where each frame is.
/// [`SeekableDecoder`] uses it for you; use it directly to decode frames
/// in parallel, or without `std`.
///
/// ```
/// use std::io::Write;
/// use zstd_native::{SeekTable, SeekableEncoder};
/// let mut enc = SeekableEncoder::new(Vec::new(), 3, 1000)?;
/// enc.write_all(&[7; 2500])?;
/// let file = enc.finish()?;
///
/// let table = SeekTable::parse(&file)?;
/// assert_eq!((table.len(), table.decompressed_size()), (3, 2500));
/// let i = table.frame_at(1234).unwrap();
/// let frame = table.frame(i).unwrap();
/// assert_eq!(frame.decompressed, 1000..2000);
/// let c = &file[frame.compressed.start as usize..frame.compressed.end as usize];
/// assert_eq!(zstd_native::decompress(c)?, [7; 1000]);
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeekTable {
    entries: Vec<Entry>,
    checksums: bool,
}

/// A table's footer.
struct Footer {
    frames: u32,
    checksums: bool,
}

impl Footer {
    fn parse(b: &[u8; FOOTER_SIZE]) -> Result<Footer> {
        if read_le32(b, 5) != SEEKABLE_MAGIC {
            return Err(Error::UnknownFrame);
        }
        let frames = read_le32(b, 0);
        // bits 2 to 6 are reserved
        if (b[4] >> 2) & 0x1f != 0 || frames > MAX_FRAMES {
            return Err(Error::Corrupted);
        }
        Ok(Footer {
            frames,
            checksums: b[4] >> 7 != 0,
        })
    }

    fn entry_size(&self) -> usize {
        8 + 4 * usize::from(self.checksums)
    }

    /// The size of the whole skippable frame (at most 1.5 GiB).
    fn table_size(&self) -> u32 {
        self.frames * self.entry_size() as u32 + (HEADER_SIZE + FOOTER_SIZE) as u32
    }
}

impl SeekTable {
    /// Reads the seek table at the end of `src`: a whole file in the
    /// seekable format, or at least its table.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownFrame`] if `src` doesn't end with a seek table,
    /// [`Error::Truncated`] if it holds only a part of it,
    /// [`Error::Corrupted`] if the table is invalid.
    pub fn parse(src: &[u8]) -> Result<SeekTable> {
        let footer = src.last_chunk().ok_or(Error::UnknownFrame)?;
        let footer = Footer::parse(footer)?;
        let start = src
            .len()
            .checked_sub(footer.table_size() as usize)
            .ok_or(Error::Truncated)?;
        Self::parse_table(&src[start..], &footer)
    }

    /// Reads `table`, `footer.table_size()` bytes.
    fn parse_table(table: &[u8], footer: &Footer) -> Result<SeekTable> {
        if read_le32(table, 0) != TABLE_MAGIC
            || read_le32(table, 4) as usize != table.len() - HEADER_SIZE
        {
            return Err(Error::UnknownFrame);
        }
        let (mut c_end, mut d_end) = (0, 0);
        let entries = table[HEADER_SIZE..table.len() - FOOTER_SIZE]
            .chunks_exact(footer.entry_size())
            .map(|e| {
                c_end += u64::from(read_le32(e, 0));
                d_end += u64::from(read_le32(e, 4));
                let checksum = if footer.checksums { read_le32(e, 8) } else { 0 };
                Entry {
                    c_end,
                    d_end,
                    checksum,
                }
            })
            .collect();
        Ok(SeekTable {
            entries,
            checksums: footer.checksums,
        })
    }

    /// The number of frames.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no frames.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The size of all the content.
    pub fn decompressed_size(&self) -> u64 {
        self.entries.last().map_or(0, |e| e.d_end)
    }

    /// The size of all the compressed frames, without the seek table.
    pub fn compressed_size(&self) -> u64 {
        self.entries.last().map_or(0, |e| e.c_end)
    }

    /// The frame at `index`, if there is one.
    pub fn frame(&self, index: usize) -> Option<SeekableFrame> {
        let e = self.entries.get(index)?;
        let (c, d) = match index {
            0 => (0, 0),
            i => (self.entries[i - 1].c_end, self.entries[i - 1].d_end),
        };
        Some(SeekableFrame {
            compressed: c..e.c_end,
            decompressed: d..e.d_end,
            checksum: self.checksums.then_some(e.checksum),
        })
    }

    /// The index of the frame that holds the byte at `offset` of the
    /// decompressed data; `None` from its end on.
    pub fn frame_at(&self, offset: u64) -> Option<usize> {
        let i = self.entries.partition_point(|e| e.d_end <= offset);
        (i < self.entries.len()).then_some(i)
    }
}

#[cfg(feature = "std")]
pub use io_types::{SeekableDecoder, SeekableEncoder};

#[cfg(feature = "std")]
mod io_types {
    use std::boxed::Box;
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::vec;

    use super::*;
    use crate::dict::Dictionary;
    use crate::enc::{EndOp, StreamEncoder};
    use crate::io::{ENCODER_BUF_SIZE, enc_err};
    use crate::stream::StreamDecoder;
    use crate::xxhash::Xxh64;

    /// Compresses into a writer in the seekable format, with the bytes of
    /// libzstd's `ZSTD_seekable_compressStream`: a new frame every
    /// `max_frame_size` bytes, and the seek table at the end.
    ///
    /// Smaller frames make reading from a position faster and compress
    /// less: each starts without history. 256 KiB to 4 MiB suits most uses.
    ///
    /// ```
    /// use std::io::{Read, Seek, SeekFrom, Write};
    /// use zstd_native::{SeekableDecoder, SeekableEncoder};
    ///
    /// // (frames of 16 KiB, for little data)
    /// let mut enc = SeekableEncoder::new(Vec::new(), 3, 16 << 10)?;
    /// for i in 0..5000 {
    ///     writeln!(enc, "line {i:06}")?;
    /// }
    /// let file = enc.finish()?;
    ///
    /// let mut dec = SeekableDecoder::new(std::io::Cursor::new(&file))?;
    /// dec.seek(SeekFrom::Start(3333 * 12))?;
    /// let mut line = [0; 11];
    /// dec.read_exact(&mut line)?;
    /// assert_eq!(&line, b"line 003333");
    ///
    /// // It is still a normal zstd file.
    /// assert_eq!(zstd_native::decompress(&file).unwrap().len(), 60_000);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// Call [`finish`](Self::finish) at the end: without the table, the
    /// file isn't seekable. After an error, the file is incomplete, and
    /// every later call fails.
    #[derive(Debug)]
    pub struct SeekableEncoder<W: Write> {
        writer: W,
        enc: StreamEncoder,
        buf: Box<[u8]>,
        max_frame_size: u32,
        /// The current frame's sizes so far.
        frame_c: u64,
        frame_d: u32,
        xxh: Option<Xxh64>,
        /// The table's entries: compressed and decompressed size, checksum.
        log: Vec<[u32; 3]>,
        failed: bool,
    }

    impl<W: Write> SeekableEncoder<W> {
        /// Compresses at `level` into `writer`, in frames of
        /// `max_frame_size` bytes of content (0: the most possible, 1 GiB).
        ///
        /// # Errors
        ///
        /// [`io::ErrorKind::InvalidInput`] if `max_frame_size` is over 1 GiB.
        pub fn new(writer: W, level: i32, max_frame_size: u32) -> io::Result<Self> {
            Self::with_encoder(writer, StreamEncoder::new(level), max_frame_size)
        }

        /// As [`new`](Self::new) with `encoder`'s settings, for example
        /// workers or a dictionary (which the decoder then needs too). Its
        /// source size hint is replaced, its frames get magic numbers, and a
        /// frame it is in the middle of is abandoned.
        ///
        /// # Errors
        ///
        /// [`io::ErrorKind::InvalidInput`] if `max_frame_size` is over 1 GiB.
        pub fn with_encoder(
            writer: W,
            mut encoder: StreamEncoder,
            max_frame_size: u32,
        ) -> io::Result<Self> {
            if max_frame_size > MAX_FRAME_SIZE {
                return Err(invalid_input(Error::ParameterOutOfBound));
            }
            let max_frame_size = match max_frame_size {
                0 => MAX_FRAME_SIZE,
                n => n,
            };
            encoder.reset();
            encoder
                .set_src_size_hint(max_frame_size)
                .and_then(|()| encoder.set_magicless(false))
                .map_err(invalid_input)?;
            Ok(SeekableEncoder {
                writer,
                enc: encoder,
                buf: vec![0; ENCODER_BUF_SIZE].into_boxed_slice(),
                max_frame_size,
                frame_c: 0,
                frame_d: 0,
                xxh: None,
                log: Vec::new(),
                failed: false,
            })
        }

        /// Stores a checksum of each frame's content in the seek table (off
        /// by default). [`SeekableDecoder`] checks it. It is separate from
        /// [`StreamEncoder::set_checksum`], which every decoder checks.
        ///
        /// # Errors
        ///
        /// [`io::ErrorKind::InvalidInput`] after the first write.
        pub fn set_table_checksums(&mut self, on: bool) -> io::Result<()> {
            if self.frame_d > 0 || !self.log.is_empty() {
                return Err(invalid_input(Error::StageWrong));
            }
            self.xxh = on.then(Xxh64::new);
            Ok(())
        }

        /// Ends the current frame, if it has any content: what is written
        /// next can be read without decoding what came before. Useful at
        /// the boundaries of records.
        ///
        /// # Errors
        ///
        /// The writer's, or [`io::ErrorKind::InvalidInput`] for more frames
        /// than the format allows (2^27).
        pub fn end_frame(&mut self) -> io::Result<()> {
            self.guard(|s| {
                if s.frame_d > 0 {
                    s.close_frame()
                } else {
                    Ok(())
                }
            })
        }

        /// The underlying writer.
        pub fn get_ref(&self) -> &W {
            &self.writer
        }

        /// Ends the last frame, writes the seek table, flushes the writer
        /// and returns it. As libzstd's, it writes an empty last frame if
        /// the content ends with a full one.
        ///
        /// # Errors
        ///
        /// As [`end_frame`](Self::end_frame).
        pub fn finish(mut self) -> io::Result<W> {
            self.guard(|s| {
                s.close_frame()?;
                s.write_table()?;
                s.writer.flush()
            })?;
            Ok(self.writer)
        }

        /// Runs `f`; its error (or panic) is final.
        fn guard<T>(&mut self, f: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
            if core::mem::replace(&mut self.failed, true) {
                return Err(io::Error::other("zstd encoder failed earlier"));
            }
            let r = f(self);
            self.failed = r.is_err();
            r
        }

        /// Compresses `data`, all of it into the current frame, then does `op`.
        fn compress(&mut self, mut data: &[u8], op: EndOp) -> io::Result<()> {
            loop {
                let p = self
                    .enc
                    .compress(data, &mut self.buf, op)
                    .map_err(enc_err)?;
                self.writer.write_all(&self.buf[..p.written])?;
                self.frame_c += p.written as u64;
                data = &data[p.read..];
                if data.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                    return Ok(());
                }
            }
        }

        /// `ZSTD_seekable_endFrame`
        fn close_frame(&mut self) -> io::Result<()> {
            if self.log.len() == MAX_FRAMES as usize {
                return Err(invalid_input(Error::SrcSizeWrong));
            }
            self.compress(&[], EndOp::End)?;
            let checksum = match &mut self.xxh {
                Some(x) => core::mem::take(x).digest() as u32,
                None => 0,
            };
            // Flushes can make a frame larger than its content.
            let c_size =
                u32::try_from(self.frame_c).map_err(|_| invalid_input(Error::SrcSizeWrong))?;
            self.log.push([c_size, self.frame_d, checksum]);
            self.frame_c = 0;
            self.frame_d = 0;
            Ok(())
        }

        /// `ZSTD_seekable_writeSeekTable`
        fn write_table(&mut self) -> io::Result<()> {
            let footer = Footer {
                frames: self.log.len() as u32,
                checksums: self.xxh.is_some(),
            };
            let mut t = Vec::with_capacity(footer.table_size() as usize);
            t.extend_from_slice(&TABLE_MAGIC.to_le_bytes());
            t.extend_from_slice(&(footer.table_size() - HEADER_SIZE as u32).to_le_bytes());
            for e in &self.log {
                for v in &e[..footer.entry_size() / 4] {
                    t.extend_from_slice(&v.to_le_bytes());
                }
            }
            t.extend_from_slice(&footer.frames.to_le_bytes());
            t.push(u8::from(footer.checksums) << 7);
            t.extend_from_slice(&SEEKABLE_MAGIC.to_le_bytes());
            self.writer.write_all(&t)
        }
    }

    impl<W: Write> Write for SeekableEncoder<W> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.guard(|s| {
                let room = (s.max_frame_size - s.frame_d) as usize;
                let n = data.len().min(room);
                if n == 0 {
                    return Ok(0);
                }
                s.compress(&data[..n], EndOp::Continue)?;
                if let Some(x) = &mut s.xxh {
                    x.update(&data[..n]);
                }
                s.frame_d += n as u32;
                if s.frame_d == s.max_frame_size {
                    s.close_frame()?;
                }
                Ok(n)
            })
        }

        /// Writes out everything compressed so far, without ending the frame.
        fn flush(&mut self) -> io::Result<()> {
            self.guard(|s| {
                if s.frame_d > 0 {
                    s.compress(&[], EndOp::Flush)?;
                }
                s.writer.flush()
            })
        }
    }

    fn invalid_input(e: Error) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, e)
    }

    /// Input buffer size, and the most decoded at once to skip to a position.
    const BUF_SIZE: usize = 128 << 10;

    /// Reads the content of a file in the seekable format from any position
    /// ([`Read`] and [`Seek`], in offsets of the decompressed data). Reading
    /// decodes from the start of the frame that holds the position;
    /// reading on from there, or forward in the same frame, continues.
    ///
    /// See [`SeekableEncoder`] for an example. `reader` needs no buffering
    /// of its own.
    ///
    /// The frames must match their sizes in the table, and their checksums
    /// if it has them, else reading fails with
    /// [`io::ErrorKind::InvalidData`]. As with every checksum, a frame's
    /// first bytes are returned before its end is checked.
    #[derive(Debug)]
    pub struct SeekableDecoder<R> {
        reader: R,
        table: SeekTable,
        dec: StreamDecoder,
        /// The position in the content.
        pos: u64,
        cur: Option<Current>,
        /// `input[ip..len]` is the file's data up to `input_end`, where the
        /// reader is (`None`: unknown, seek first).
        input: Box<[u8]>,
        ip: usize,
        len: usize,
        input_end: Option<u64>,
        /// Output that is skipped.
        skip: Vec<u8>,
    }

    /// The frame being decoded.
    #[derive(Debug)]
    struct Current {
        frame: SeekableFrame,
        /// The decoder's position in the content.
        pos: u64,
        /// Compressed bytes not yet decoded.
        left: u64,
        xxh: Option<Xxh64>,
    }

    impl<R: Read + Seek> SeekableDecoder<R> {
        /// Reads the seek table at the end of `reader`, whose start must be
        /// the first frame's.
        ///
        /// # Errors
        ///
        /// [`io::ErrorKind::InvalidData`] if the file doesn't end with a
        /// valid seek table, or the reader's errors.
        pub fn new(reader: R) -> io::Result<Self> {
            Self::with_decoder(reader, StreamDecoder::new())
        }

        /// As [`new`](Self::new), using `dict` for every frame.
        ///
        /// # Errors
        ///
        /// As [`new`](Self::new).
        pub fn with_dictionary(reader: R, dict: Dictionary) -> io::Result<Self> {
            Self::with_decoder(reader, StreamDecoder::with_dictionary(dict))
        }

        /// As [`new`](Self::new), with `decoder`'s settings.
        ///
        /// # Errors
        ///
        /// As [`new`](Self::new).
        pub fn with_decoder(mut reader: R, mut decoder: StreamDecoder) -> io::Result<Self> {
            let table = read_table(&mut reader)?;
            decoder.reset();
            decoder.set_magicless(false)?;
            decoder.set_single_frame(true);
            Ok(SeekableDecoder {
                reader,
                table,
                dec: decoder,
                pos: 0,
                cur: None,
                input: vec![0; BUF_SIZE].into_boxed_slice(),
                ip: 0,
                len: 0,
                input_end: None,
                skip: Vec::new(),
            })
        }

        /// The file's seek table.
        pub fn seek_table(&self) -> &SeekTable {
            &self.table
        }

        /// The underlying reader.
        pub fn get_ref(&self) -> &R {
            &self.reader
        }

        /// Returns the underlying reader, at an unspecified position.
        pub fn into_inner(self) -> R {
            self.reader
        }

        /// Starts decoding the frame `index`.
        fn start_frame(&mut self, index: usize) -> io::Result<()> {
            let frame = self.table.frame(index).expect("a frame of the table");
            let at = frame.compressed.start;
            match self.input_end {
                Some(end) if at <= end && end - at <= self.len as u64 => {
                    self.ip = self.len - (end - at) as usize;
                }
                _ => {
                    self.input_end = None;
                    (self.ip, self.len) = (0, 0);
                    self.input_end = Some(self.reader.seek(SeekFrom::Start(at))?);
                }
            }
            self.dec.reset();
            self.cur = Some(Current {
                pos: frame.decompressed.start,
                left: frame.compressed.end - at,
                xxh: frame.checksum.map(|_| Xxh64::new()),
                frame,
            });
            Ok(())
        }

        /// Decodes some of the current frame into `out`; returns the size.
        /// The bytes that end the frame are returned once it's checked.
        fn decode(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let cur = self.cur.as_mut().expect("a current frame");
            let corrupted = || io::Error::from(Error::Corrupted);
            let room = cur.frame.decompressed.end - cur.pos;
            let n = out.len().min(usize::try_from(room).unwrap_or(usize::MAX));
            let mut written = 0;
            loop {
                if self.ip == self.len && cur.left > 0 {
                    let end = self.input_end.take().expect("a known position");
                    (self.ip, self.len) = (0, 0);
                    let got = loop {
                        match self.reader.read(&mut self.input) {
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                            r => break r?,
                        }
                    };
                    if got == 0 {
                        return Err(Error::Truncated.into());
                    }
                    self.len = got;
                    self.input_end = Some(end + got as u64);
                }
                let avail =
                    (self.len - self.ip).min(usize::try_from(cur.left).unwrap_or(usize::MAX));
                let input = &self.input[self.ip..self.ip + avail];
                // With all the content decoded, only the frame's end may
                // follow: any more output is an error.
                let mut extra = [0u8];
                let full = written == n;
                let dst = if full {
                    &mut extra[..]
                } else {
                    &mut out[written..n]
                };
                let p = self.dec.decode(input, dst)?;
                self.ip += p.read;
                cur.left -= p.read as u64;
                if full && p.written > 0 {
                    return Err(corrupted());
                }
                if let Some(x) = &mut cur.xxh {
                    x.update(&dst[..p.written]);
                }
                written += p.written;
                cur.pos += p.written as u64;
                let started = cur.left < cur.frame.compressed.end - cur.frame.compressed.start;
                if p.at_frame_boundary && started {
                    let sum = cur.xxh.as_ref().map(|x| x.digest() as u32);
                    if cur.pos != cur.frame.decompressed.end {
                        return Err(corrupted());
                    }
                    if sum != cur.frame.checksum {
                        return Err(Error::ChecksumMismatch.into());
                    }
                    self.cur = None;
                    return Ok(written);
                }
                if written > 0 && cur.pos < cur.frame.decompressed.end {
                    return Ok(written);
                }
                if p.read == 0 && p.written == 0 && cur.left == 0 {
                    return Err(corrupted());
                }
            }
        }

        fn read_at_pos(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(index) = self.table.frame_at(self.pos) else {
                return Ok(0);
            };
            let reuse = self
                .cur
                .as_ref()
                .is_some_and(|c| c.pos <= self.pos && self.pos < c.frame.decompressed.end);
            if !reuse {
                self.start_frame(index)?;
            }
            while let Some(c) = &self.cur
                && c.pos < self.pos
            {
                let n = (self.pos - c.pos).min(BUF_SIZE as u64) as usize;
                let mut skip = core::mem::take(&mut self.skip);
                skip.resize(BUF_SIZE, 0);
                let r = self.decode(&mut skip[..n]);
                self.skip = skip;
                r?;
            }
            let n = self.decode(buf)?;
            self.pos += n as u64;
            Ok(n)
        }
    }

    /// `ZSTD_seekable_loadSeekTable`
    fn read_table<R: Read + Seek>(reader: &mut R) -> io::Result<SeekTable> {
        let size = reader.seek(SeekFrom::End(0))?;
        let footer_at = size
            .checked_sub(FOOTER_SIZE as u64)
            .ok_or(Error::UnknownFrame)?;
        reader.seek(SeekFrom::Start(footer_at))?;
        let mut footer = [0; FOOTER_SIZE];
        reader.read_exact(&mut footer)?;
        let footer = Footer::parse(&footer)?;
        let start = size
            .checked_sub(u64::from(footer.table_size()))
            .ok_or(Error::Corrupted)?;
        reader.seek(SeekFrom::Start(start))?;
        // At most the file's size.
        let mut table = vec![0; footer.table_size() as usize];
        reader.read_exact(&mut table)?;
        let table = SeekTable::parse_table(&table, &footer)?;
        if table.compressed_size() > start {
            return Err(Error::Corrupted.into());
        }
        Ok(table)
    }

    impl<R: Read + Seek> Read for SeekableDecoder<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let r = self.read_at_pos(buf);
            if r.is_err() {
                // The next read starts the frame again.
                self.cur = None;
                self.input_end = None;
                (self.ip, self.len) = (0, 0);
            }
            r
        }
    }

    impl<R: Read + Seek> Seek for SeekableDecoder<R> {
        /// Moves to a position of the decompressed data, possibly past its
        /// end. It does no I/O: the next read decodes from there.
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let pos = match to {
                SeekFrom::Start(n) => Some(n),
                SeekFrom::Current(d) => self.pos.checked_add_signed(d),
                SeekFrom::End(d) => self.table.decompressed_size().checked_add_signed(d),
            };
            self.pos = pos.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "seek to a negative or overflowing position",
                )
            })?;
            Ok(self.pos)
        }
    }
}
