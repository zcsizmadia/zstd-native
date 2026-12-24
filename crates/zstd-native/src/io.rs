//! `std::io` adapters: [`Decoder`] and [`ReadEncoder`] (`Read`), [`Encoder`]
//! and [`WriteDecoder`] (`Write`).

use std::boxed::Box;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::string::String;
use std::vec;
use std::vec::Vec;

use crate::dict::Dictionary;
use crate::enc::{
    EncoderDictionary, EndOp, LiteralCompression, LongDistanceMatching, Strategy, StreamEncoder,
};
use crate::error::Error;
use crate::stream::StreamDecoder;

/// Decompresses a zstd stream from a reader (`std::io::Read`), frame after
/// frame, like the `zstd` crate's `Decoder`.
///
/// ```
/// use std::io::Read;
/// # let compressed: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, 0x68, 0x65, 0x6c, 0x6c, 0x6f];
/// let mut out = String::new();
/// zstd_native::Decoder::new(compressed).read_to_string(&mut out)?;
/// assert_eq!(out, "hello");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// Input that ends inside a frame is an [`io::ErrorKind::UnexpectedEof`]
/// error; corrupt input is [`io::ErrorKind::InvalidData`] (the source is an
/// [`Error`]). Empty input is zero frames: empty output, as with
/// libzstd (the `zstd` crate's reader reports an error there instead).
///
/// [`read_to_end`](Read::read_to_end) (and `read_to_string`) decode
/// straight into the `Vec`, growing it (reserving a frame's content size
/// up front, up to the window limit), without the window buffer and the
/// copy out of it that [`read`](Read::read) needs.
#[derive(Debug)]
pub struct Decoder<R> {
    reader: R,
    dec: StreamDecoder,
    failed: bool,
}

impl<R: Read> Decoder<BufReader<R>> {
    /// Reads from `reader` through a buffer (use [`with_buffer`](Decoder::with_buffer)
    /// for a reader that already buffers, such as a `&[u8]`).
    pub fn new(reader: R) -> Self {
        Decoder::with_buffer(BufReader::with_capacity(128 << 10, reader))
    }
}

impl<R: BufRead> Decoder<R> {
    /// Reads from a buffered reader.
    pub fn with_buffer(reader: R) -> Self {
        Decoder {
            reader,
            dec: StreamDecoder::new(),
            failed: false,
        }
    }

    /// Reads from a buffered reader with `decoder`'s settings. A frame
    /// `decoder` is in the middle of is abandoned.
    pub fn with_decoder(reader: R, mut decoder: StreamDecoder) -> Self {
        decoder.reset();
        Decoder {
            reader,
            dec: decoder,
            failed: false,
        }
    }

    /// Reads from a buffered reader, using `dict` for every frame.
    pub fn with_dictionary(reader: R, dict: Dictionary) -> Self {
        Decoder {
            reader,
            dec: StreamDecoder::with_dictionary(dict),
            failed: false,
        }
    }

    /// Sets the largest window accepted (see [`StreamDecoder::set_window_log_max`]).
    pub fn set_window_log_max(&mut self, log: u32) {
        self.dec.set_window_log_max(log);
    }

    /// The underlying reader.
    pub fn get_ref(&self) -> &R {
        &self.reader
    }

    /// The underlying reader, mutably (reading from it directly loses the
    /// decoder's place in the stream).
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Returns the underlying reader.
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.failed {
            return Err(io::Error::other("zstd decoder failed earlier"));
        }
        loop {
            let input = self.reader.fill_buf()?;
            let eof = input.is_empty();
            let p = match self.dec.decode(input, buf) {
                Ok(p) => p,
                Err(e) => {
                    self.failed = true;
                    return Err(e.into());
                }
            };
            self.reader.consume(p.read);
            if p.written > 0 {
                return Ok(p.written);
            }
            if eof {
                return if p.at_frame_boundary {
                    Ok(0)
                } else {
                    self.failed = true;
                    Err(Error::Truncated.into())
                };
            }
        }
    }

    /// Decodes straight into `buf`, growing it (by a frame's content size
    /// when the header gives it), without the window buffer and the copy
    /// out of it that [`read`](Read::read) needs.
    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::other("zstd decoder failed earlier"));
        }
        let start = buf.len();
        let r = self.read_to_end_direct(buf);
        if r.is_err() && !self.failed {
            // A reader error: later reads go on from the window buffer.
            if let Err(e) = self.dec.leave_direct(buf) {
                self.failed = true;
                return Err(e.into());
            }
        }
        r.map(|()| buf.len() - start)
    }

    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        // `Read`'s default would go through `read`, not `read_to_end`.
        let old = buf.len();
        let mut v = core::mem::take(buf).into_bytes();
        let r = self.read_to_end(&mut v);
        match String::from_utf8(v) {
            Ok(s) => {
                *buf = s;
                r
            }
            Err(e) => {
                // As `Read::read_to_string`: no invalid text is appended.
                let mut v = e.into_bytes();
                v.truncate(old);
                *buf = String::from_utf8(v).expect("the text before was valid UTF-8");
                r.and(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                )))
            }
        }
    }
}

impl<R: BufRead> Decoder<R> {
    /// `read_to_end` until the end of the input (or an error).
    fn read_to_end_direct(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        loop {
            let input = match self.reader.fill_buf() {
                Ok(i) => i,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let eof = input.is_empty();
            let read = match self.dec.decode_vec(input, buf) {
                Ok(n) => n,
                Err(e) => {
                    self.failed = true;
                    return Err(e.into());
                }
            };
            self.reader.consume(read);
            if eof {
                return if self.dec.at_frame_boundary() {
                    Ok(())
                } else {
                    self.failed = true;
                    Err(Error::Truncated.into())
                };
            }
        }
    }
}

/// The output buffer size of [`Encoder`]: libzstd's `ZSTD_CStreamOutSize()`
/// (a full block's compressed bound, a block header and a checksum).
pub(crate) const ENCODER_BUF_SIZE: usize = crate::compress_bound(128 << 10) + 3 + 4;

/// Compresses into a writer (`std::io::Write`), like the `zstd` crate's
/// `Encoder`: one zstd frame, ended by [`finish`](Encoder::finish). The
/// output is byte-identical to libzstd 1.6.0's streaming compressor's
/// (`ZSTD_compressStream2`) for the same level, writes and flushes.
///
/// ```
/// use std::io::Write;
/// let mut enc = zstd_native::Encoder::new(Vec::new(), 3);
/// enc.write_all(b"hello hello hello hello")?;
/// let compressed = enc.finish()?;
/// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"hello hello hello hello");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// [`flush`](Write::flush) compresses the data written so far and writes
/// it out (`ZSTD_e_flush`), without ending the frame. Dropping the encoder
/// without calling [`finish`](Encoder::finish) leaves the frame
/// incomplete. Errors are [`io::ErrorKind::InvalidInput`] for a pledged
/// size that doesn't match, [`io::ErrorKind::InvalidData`] for the others
/// (the source is an [`Error`]).
#[derive(Debug)]
pub struct Encoder<W: Write> {
    writer: W,
    enc: StreamEncoder,
    buf: Box<[u8]>,
}

impl<W: Write> Encoder<W> {
    /// Compresses at `level` (see [`compress`](crate::compress)) into `writer`.
    pub fn new(writer: W, level: i32) -> Self {
        Encoder {
            writer,
            enc: StreamEncoder::new(level),
            buf: vec![0u8; ENCODER_BUF_SIZE].into_boxed_slice(),
        }
    }

    /// Compresses at `level` with the dictionary `dict` (see
    /// [`Compressor::set_dictionary`](crate::Compressor::set_dictionary))
    /// into `writer`, like the `zstd` crate's `Encoder::with_dictionary`.
    ///
    /// ```
    /// use std::io::Write;
    /// let dict = b"hello world, hello there";
    /// let mut enc = zstd_native::Encoder::with_dictionary(Vec::new(), 3, dict)?;
    /// enc.write_all(b"hello there, hello world")?;
    /// let compressed = enc.finish()?;
    /// let dict = zstd_native::Dictionary::new(dict).unwrap();
    /// let mut d = zstd_native::Decompressor::with_dictionary(dict);
    /// assert_eq!(d.decompress(&compressed).unwrap(), b"hello there, hello world");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidData`] if a zstd-format dictionary is
    /// corrupt.
    pub fn with_dictionary(writer: W, level: i32, dict: &[u8]) -> io::Result<Self> {
        Ok(Encoder {
            writer,
            enc: StreamEncoder::with_dictionary(level, dict).map_err(enc_err)?,
            buf: vec![0u8; ENCODER_BUF_SIZE].into_boxed_slice(),
        })
    }

    /// Compresses with a prepared dictionary, at its level, into `writer`
    /// (the `zstd` crate's `Encoder::with_prepared_dictionary`).
    pub fn with_prepared_dictionary(writer: W, dict: &EncoderDictionary) -> Self {
        Encoder {
            writer,
            enc: StreamEncoder::with_prepared_dictionary(dict),
            buf: vec![0u8; ENCODER_BUF_SIZE].into_boxed_slice(),
        }
    }

    /// Compresses against `prefix`, replacing any dictionary (see
    /// [`Prefix`](crate::Prefix)). Must be called before the first write.
    ///
    /// ```
    /// use std::io::{Read, Write};
    /// use zstd_native::{Decoder, Dictionary, Encoder, Prefix};
    ///
    /// let old = Prefix::from(b"the first version of the text".to_vec());
    /// let mut enc = Encoder::new(Vec::new(), 3);
    /// enc.set_prefix(&old)?;
    /// enc.write_all(b"the second version of the text")?;
    /// let patch = enc.finish()?;
    ///
    /// let mut dec = Decoder::with_dictionary(&patch[..], Dictionary::from(old));
    /// let mut new = Vec::new();
    /// dec.read_to_end(&mut new)?;
    /// assert_eq!(new, b"the second version of the text");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_prefix(&mut self, prefix: &crate::Prefix) -> io::Result<()> {
        self.enc
            .set_prefix(prefix)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Declares the size of the data to be written (see
    /// [`StreamEncoder::set_pledged_src_size`]): the frame header then
    /// holds it. Must be called before the first write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_pledged_src_size(&mut self, size: Option<u64>) -> io::Result<()> {
        self.enc
            .set_pledged_src_size(size)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Tells the encoder about how much data will be written (see
    /// [`StreamEncoder::set_src_size_hint`]).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write, or over
    /// `i32::MAX`.
    pub fn set_src_size_hint(&mut self, size: u32) -> io::Result<()> {
        Self::param(self.enc.set_src_size_hint(size))
    }

    /// Ends the frame with a content checksum (see
    /// [`StreamEncoder::set_checksum`]; the `zstd` crate's
    /// `Encoder::include_checksum`). Must be called before the first write.
    ///
    /// ```
    /// use std::io::Write;
    /// let mut enc = zstd_native::Encoder::new(Vec::new(), 3);
    /// enc.set_checksum(true)?;
    /// enc.write_all(b"checked, checked, checked")?;
    /// let compressed = enc.finish()?;
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"checked, checked, checked");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_checksum(&mut self, on: bool) -> io::Result<()> {
        self.enc
            .set_checksum(on)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Writes the content size into the frame header when it is pledged
    /// (see [`StreamEncoder::set_content_size_flag`]; the `zstd` crate's
    /// `Encoder::include_contentsize`). Must be called before the first
    /// write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_content_size_flag(&mut self, on: bool) -> io::Result<()> {
        self.enc
            .set_content_size_flag(on)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Writes the dictionary's ID into the frame header (see
    /// [`StreamEncoder::set_dict_id_flag`]; the `zstd` crate's
    /// `Encoder::include_dictid`). Must be called before the first write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_dict_id_flag(&mut self, on: bool) -> io::Result<()> {
        self.enc
            .set_dict_id_flag(on)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Leaves out the frame's magic number (see
    /// [`Compressor::set_magicless`](crate::Compressor::set_magicless)). Must
    /// be called before the first write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_magicless(&mut self, on: bool) -> io::Result<()> {
        Self::param(self.enc.set_magicless(on))
    }

    /// Compresses with `n` worker threads (see
    /// [`StreamEncoder::set_workers`]; the `zstd` crate's
    /// `Encoder::multithread`), with libzstd's output for the same worker
    /// count. Must be called before the first write.
    ///
    /// ```
    /// use std::io::Write;
    /// let data = b"hello hello hello hello ".repeat(100_000);
    /// let mut enc = zstd_native::Encoder::new(Vec::new(), 3);
    /// enc.set_workers(4)?;
    /// enc.write_all(&data)?;
    /// let compressed = enc.finish()?;
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), data);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_workers(&mut self, n: u32) -> io::Result<()> {
        self.enc
            .set_workers(n)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// Sets the job size of multithreaded compression (see
    /// [`Compressor::set_job_size`](crate::Compressor::set_job_size)). Must
    /// be called before the first write.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_job_size(&mut self, size: usize) -> io::Result<()> {
        Self::param(self.enc.set_job_size(size))
    }

    /// Sets the overlap between the jobs of multithreaded compression (see
    /// [`Compressor::set_overlap_log`](crate::Compressor::set_overlap_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_overlap_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_overlap_log(log))
    }

    /// Sets whether multithreaded compression ends its jobs where the content
    /// says so (see
    /// [`Compressor::set_rsyncable`](crate::Compressor::set_rsyncable)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_rsyncable(&mut self, on: bool) -> io::Result<()> {
        Self::param(self.enc.set_rsyncable(on))
    }

    /// Sets the match finding strategy (see
    /// [`Compressor::set_strategy`](crate::Compressor::set_strategy)). Must
    /// be called before the first write, as the other compression parameter
    /// setters below.
    ///
    /// ```
    /// use std::io::Write;
    /// use zstd_native::{Encoder, LiteralCompression, Strategy};
    /// let mut enc = Encoder::new(Vec::new(), 3);
    /// enc.set_strategy(Some(Strategy::Lazy2))?;
    /// enc.set_window_log(20)?;
    /// enc.set_literal_compression(LiteralCompression::Enabled)?;
    /// enc.write_all(b"tuned, tuned, tuned")?;
    /// let compressed = enc.finish()?;
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"tuned, tuned, tuned");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_strategy(&mut self, strategy: Option<Strategy>) -> io::Result<()> {
        Self::param(self.enc.set_strategy(strategy))
    }

    /// Sets the window log (see
    /// [`Compressor::set_window_log`](crate::Compressor::set_window_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_window_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_window_log(log))
    }

    /// Sets the hash log (see
    /// [`Compressor::set_hash_log`](crate::Compressor::set_hash_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_hash_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_hash_log(log))
    }

    /// Sets the chain log (see
    /// [`Compressor::set_chain_log`](crate::Compressor::set_chain_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_chain_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_chain_log(log))
    }

    /// Sets the search log (see
    /// [`Compressor::set_search_log`](crate::Compressor::set_search_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_search_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_search_log(log))
    }

    /// Sets the minimum match length (see
    /// [`Compressor::set_min_match`](crate::Compressor::set_min_match)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_min_match(&mut self, len: u32) -> io::Result<()> {
        Self::param(self.enc.set_min_match(len))
    }

    /// Sets the target length (see
    /// [`Compressor::set_target_length`](crate::Compressor::set_target_length)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write or for a value
    /// out of bound.
    pub fn set_target_length(&mut self, len: u32) -> io::Result<()> {
        Self::param(self.enc.set_target_length(len))
    }

    /// Sets whether literals are Huffman-coded (see
    /// [`Compressor::set_literal_compression`](crate::Compressor::set_literal_compression)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_literal_compression(&mut self, mode: LiteralCompression) -> io::Result<()> {
        Self::param(self.enc.set_literal_compression(mode))
    }

    /// Sets whether long distance matching is used (see
    /// [`Compressor::set_long_distance_matching`](crate::Compressor::set_long_distance_matching)
    /// for what it does and what decoders need, and
    /// [`StreamEncoder::set_long_distance_matching`] for the memory it takes;
    /// the `zstd` crate's `Encoder::long_distance_matching`).
    ///
    /// ```
    /// use std::io::Write;
    /// use zstd_native::{Encoder, LongDistanceMatching};
    /// let data = b"far apart ".repeat(100);
    /// let mut enc = Encoder::new(Vec::new(), 3);
    /// enc.set_long_distance_matching(LongDistanceMatching::Enabled)?;
    /// enc.set_window_log(20)?; // 1 MiB instead of 128 MiB
    /// enc.write_all(&data)?;
    /// let compressed = enc.finish()?;
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), data);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_long_distance_matching(&mut self, mode: LongDistanceMatching) -> io::Result<()> {
        Self::param(self.enc.set_long_distance_matching(mode))
    }

    /// Sets the size of the long distance matching table
    /// (see
    /// [`Compressor::set_ldm_hash_log`](crate::Compressor::set_ldm_hash_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write, or unless
    /// `log` is 0 or 6 to 30.
    pub fn set_ldm_hash_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_ldm_hash_log(log))
    }

    /// Sets the shortest match of long distance matching
    /// (see
    /// [`Compressor::set_ldm_min_match`](crate::Compressor::set_ldm_min_match)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write, or unless
    /// `length` is 0 or 4 to 4096.
    pub fn set_ldm_min_match(&mut self, length: u32) -> io::Result<()> {
        Self::param(self.enc.set_ldm_min_match(length))
    }

    /// Sets how many positions with the same hash long distance matching keeps
    /// (see
    /// [`Compressor::set_ldm_bucket_size_log`](crate::Compressor::set_ldm_bucket_size_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write, or unless
    /// `log` is 0 or 1 to 8.
    pub fn set_ldm_bucket_size_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_ldm_bucket_size_log(log))
    }

    /// Sets how often long distance matching looks for a match
    /// (see
    /// [`Compressor::set_ldm_hash_rate_log`](crate::Compressor::set_ldm_hash_rate_log)).
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write, or unless
    /// `log` is at most 25 (24 on 32-bit targets).
    pub fn set_ldm_hash_rate_log(&mut self, log: u32) -> io::Result<()> {
        Self::param(self.enc.set_ldm_hash_rate_log(log))
    }

    /// Sets whether the output is byte-identical to libzstd 1.6.0's (see
    /// [`Compressor::set_libzstd_identical`](crate::Compressor::set_libzstd_identical)).
    ///
    /// ```
    /// use std::io::Write;
    /// let data = b"written in zstd-native's own mode, ".repeat(50);
    /// let mut enc = zstd_native::Encoder::new(Vec::new(), -3);
    /// enc.set_libzstd_identical(false)?;
    /// enc.write_all(&data)?;
    /// let compressed = enc.finish()?;
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), data);
    /// # Ok::<(), std::io::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::InvalidInput`] after the first write.
    pub fn set_libzstd_identical(&mut self, identical: bool) -> io::Result<()> {
        Self::param(self.enc.set_libzstd_identical(identical))
    }

    fn param(r: crate::error::Result<()>) -> io::Result<()> {
        r.map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    /// The underlying writer.
    pub fn get_ref(&self) -> &W {
        &self.writer
    }

    /// The underlying writer, mutably (writing to it directly corrupts the
    /// compressed stream).
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Ends the frame (`ZSTD_e_end`), writes out everything and returns the
    /// writer.
    ///
    /// # Errors
    ///
    /// As the writer's, or as [`StreamEncoder::compress`].
    pub fn finish(mut self) -> io::Result<W> {
        self.end()?;
        Ok(self.writer)
    }

    /// Ends the frame when dropped, for code that only sees a
    /// [`Write`] (the `zstd` crate's `Encoder::auto_finish`). Errors are lost
    /// then: use [`finish`](Encoder::finish) where possible.
    ///
    /// ```
    /// use std::io::Write;
    /// let mut compressed = Vec::new();
    /// {
    ///     let mut enc = zstd_native::Encoder::new(&mut compressed, 3).auto_finish();
    ///     enc.write_all(b"ended by the drop")?;
    /// }
    /// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"ended by the drop");
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn auto_finish(self) -> AutoFinishEncoder<W> {
        AutoFinishEncoder {
            enc: self,
            failed: false,
        }
    }

    fn end(&mut self) -> io::Result<()> {
        self.run(EndOp::End)?;
        self.writer.flush()
    }

    /// Runs `op` (flush or end) with no more input until it completes.
    fn run(&mut self, op: EndOp) -> io::Result<()> {
        loop {
            let p = self.enc.compress(&[], &mut self.buf, op).map_err(enc_err)?;
            self.writer.write_all(&self.buf[..p.written])?;
            if p.remaining == 0 {
                return Ok(());
            }
        }
    }
}

/// Maps a compression error to an I/O error.
pub(crate) fn enc_err(e: Error) -> io::Error {
    let kind = match e {
        Error::SrcSizeWrong | Error::StageWrong => io::ErrorKind::InvalidInput,
        Error::MemoryAllocation => io::ErrorKind::OutOfMemory,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(kind, e)
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        loop {
            let p = self
                .enc
                .compress(data, &mut self.buf, EndOp::Continue)
                .map_err(enc_err)?;
            self.writer.write_all(&self.buf[..p.written])?;
            if p.read > 0 {
                return Ok(p.read);
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.run(EndOp::Flush)?;
        self.writer.flush()
    }
}

/// An [`Encoder`] that ends its frame when dropped, made by
/// [`Encoder::auto_finish`].
///
/// The frame is left incomplete, so that decoders report it as truncated,
/// after an error of a write or flush, and when dropped by a panic.
#[derive(Debug)]
pub struct AutoFinishEncoder<W: Write> {
    enc: Encoder<W>,
    failed: bool,
}

impl<W: Write> AutoFinishEncoder<W> {
    /// The underlying writer.
    pub fn get_ref(&self) -> &W {
        self.enc.get_ref()
    }

    /// The underlying writer, mutably (writing to it directly corrupts the
    /// compressed stream).
    pub fn get_mut(&mut self) -> &mut W {
        self.enc.get_mut()
    }
}

impl<W: Write> Write for AutoFinishEncoder<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let r = self.enc.write(data);
        self.failed |= r.is_err();
        r
    }

    fn flush(&mut self) -> io::Result<()> {
        let r = self.enc.flush();
        self.failed |= r.is_err();
        r
    }
}

impl<W: Write> Drop for AutoFinishEncoder<W> {
    fn drop(&mut self) {
        // While unwinding, a writer that panics again would abort.
        if !self.failed && !std::thread::panicking() {
            let _ = self.enc.end();
        }
    }
}

/// Compresses what it reads from a reader: a `std::io::Read` of the
/// compressed data, like the `zstd` crate's `read::Encoder`. One zstd
/// frame, with [`Encoder`]'s bytes for the same data and settings.
///
/// ```
/// use std::io::Read;
/// let mut compressed = Vec::new();
/// zstd_native::ReadEncoder::new(&b"hello hello hello"[..], 3).read_to_end(&mut compressed)?;
/// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"hello hello hello");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// For other settings than the level, configure a [`StreamEncoder`]:
///
/// ```
/// use std::io::Read;
/// use zstd_native::{ReadEncoder, StreamEncoder};
/// let mut enc = StreamEncoder::new(3);
/// enc.set_checksum(true).unwrap();
/// let mut compressed = Vec::new();
/// ReadEncoder::with_encoder(&b"checked"[..], enc).read_to_end(&mut compressed)?;
/// assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"checked");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// An error of the reader is returned as it is, and reading can go on after
/// it. Compression errors are as [`Encoder`]'s, and final.
#[derive(Debug)]
pub struct ReadEncoder<R> {
    reader: R,
    enc: StreamEncoder,
    state: ReadState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadState {
    Reading,
    /// The reader is at its end: the frame is being ended.
    Ending,
    Done,
    Failed,
}

impl<R: Read> ReadEncoder<BufReader<R>> {
    /// Compresses `reader`'s data at `level` (see
    /// [`compress`](crate::compress)), reading through a buffer (use
    /// [`with_encoder`](ReadEncoder::with_encoder) for a reader that already
    /// buffers).
    pub fn new(reader: R, level: i32) -> Self {
        ReadEncoder::with_encoder(
            BufReader::with_capacity(128 << 10, reader),
            StreamEncoder::new(level),
        )
    }
}

impl<R: BufRead> ReadEncoder<R> {
    /// Compresses a buffered reader's data with `encoder`'s settings
    /// (level, dictionary, workers and so on). A frame `encoder` is in the
    /// middle of is abandoned.
    pub fn with_encoder(reader: R, mut encoder: StreamEncoder) -> Self {
        if !encoder.at_frame_boundary() {
            encoder.reset();
        }
        ReadEncoder {
            reader,
            enc: encoder,
            state: ReadState::Reading,
        }
    }

    /// The underlying reader.
    pub fn get_ref(&self) -> &R {
        &self.reader
    }

    /// The underlying reader, mutably (data read from it directly is
    /// missing from the compressed data).
    pub fn get_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    /// Returns the underlying reader. Compressed data not read yet is lost.
    pub fn into_inner(self) -> R {
        self.reader
    }
}

impl<R: BufRead> Read for ReadEncoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let (input, op): (&[u8], _) = match self.state {
                ReadState::Reading => (self.reader.fill_buf()?, EndOp::Continue),
                ReadState::Ending => (&[], EndOp::End),
                ReadState::Done => return Ok(0),
                ReadState::Failed => {
                    return Err(io::Error::other("zstd encoder failed earlier"));
                }
            };
            if op == EndOp::Continue && input.is_empty() {
                self.state = ReadState::Ending;
                continue;
            }
            let p = match self.enc.compress(input, buf, op) {
                Ok(p) => p,
                Err(e) => {
                    self.state = ReadState::Failed;
                    return Err(enc_err(e));
                }
            };
            if op == EndOp::Continue {
                self.reader.consume(p.read);
            } else if p.remaining == 0 {
                self.state = ReadState::Done;
            }
            if p.written > 0 {
                return Ok(p.written);
            }
        }
    }
}

/// Decompresses what is written to it into a writer: a `std::io::Write` of
/// compressed data, like the `zstd` crate's `write::Decoder`. Takes frame
/// after frame, as [`Decoder`].
///
/// ```
/// use std::io::Write;
/// let compressed = zstd_native::compress(b"hello hello hello", 3).unwrap();
/// let mut dec = zstd_native::WriteDecoder::new(Vec::new());
/// for piece in compressed.chunks(5) {
///     dec.write_all(piece)?;
/// }
/// assert_eq!(dec.finish()?, b"hello hello hello");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// Everything that can be decompressed from the data written so far is
/// passed to the writer before [`write`](Write::write) returns. Call
/// [`finish`](WriteDecoder::finish) at the end: only it can tell that the
/// data is incomplete.
///
/// Corrupt data is an [`io::ErrorKind::InvalidData`] error (the source is an
/// [`Error`]). Every error is final, the writer's too.
#[derive(Debug)]
pub struct WriteDecoder<W: Write> {
    writer: W,
    dec: StreamDecoder,
    buf: Box<[u8]>,
    failed: bool,
}

/// The output buffer size of [`WriteDecoder`]: libzstd's
/// `ZSTD_DStreamOutSize()`, a full block.
const DECODER_BUF_SIZE: usize = 128 << 10;

impl<W: Write> WriteDecoder<W> {
    /// Decompresses into `writer`.
    pub fn new(writer: W) -> Self {
        WriteDecoder::with_decoder(writer, StreamDecoder::new())
    }

    /// Decompresses into `writer`, using `dict` for every frame.
    pub fn with_dictionary(writer: W, dict: Dictionary) -> Self {
        WriteDecoder::with_decoder(writer, StreamDecoder::with_dictionary(dict))
    }

    /// Decompresses into `writer` with `decoder`'s settings. A frame
    /// `decoder` is in the middle of is abandoned.
    pub fn with_decoder(writer: W, mut decoder: StreamDecoder) -> Self {
        decoder.reset();
        WriteDecoder {
            writer,
            dec: decoder,
            buf: vec![0u8; DECODER_BUF_SIZE].into_boxed_slice(),
            failed: false,
        }
    }

    /// Sets the largest window accepted (see [`StreamDecoder::set_window_log_max`]).
    pub fn set_window_log_max(&mut self, log: u32) {
        self.dec.set_window_log_max(log);
    }

    /// The underlying writer.
    pub fn get_ref(&self) -> &W {
        &self.writer
    }

    /// The underlying writer, mutably.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Returns the underlying writer, without checking that the data is
    /// complete.
    pub fn into_inner(self) -> W {
        self.writer
    }

    /// Checks that the data ended with a frame, flushes the writer and
    /// returns it.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::UnexpectedEof`] if the data ends inside a frame, or
    /// the writer's errors.
    pub fn finish(mut self) -> io::Result<W> {
        self.decode(&[])?;
        if !self.dec.at_frame_boundary() {
            return Err(Error::Truncated.into());
        }
        self.writer.flush()?;
        Ok(self.writer)
    }

    /// Decompresses all of `data` and writes everything it gives.
    fn decode(&mut self, mut data: &[u8]) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("zstd decoder failed earlier"));
        }
        // Until it's done: an error (or a panic of the writer) loses output.
        self.failed = true;
        loop {
            let p = self.dec.decode(data, &mut self.buf)?;
            self.writer.write_all(&self.buf[..p.written])?;
            data = &data[p.read..];
            // A full buffer: there may be more output.
            if data.is_empty() && p.written < self.buf.len() {
                self.failed = false;
                return Ok(());
            }
        }
    }
}

impl<W: Write> Write for WriteDecoder<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.decode(data)?;
        Ok(data.len())
    }

    /// Flushes the writer; it already has all the output.
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}
