//! One-shot decompression: whole input in memory.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::block::{BLOCK_SIZE_MAX, BlockDecoder, Output, WILDCOPY_OVERLENGTH};
use crate::dict::Dictionary;
use crate::error::{Error, Result};
use crate::frame::{self, FrameHeader};
use crate::inspect;
use crate::xxhash::Xxh64;

/// A reusable decompressor (libzstd's `ZSTD_DCtx`).
///
/// Keeps its tables and buffers between calls, so decompressing many
/// small inputs doesn't allocate each time, and optionally holds a
/// [`Dictionary`].
///
/// ```
/// # let compressed: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, 0x68, 0x65, 0x6c, 0x6c, 0x6f];
/// let mut d = zstd_native::Decompressor::new();
/// assert_eq!(d.decompress(compressed)?, b"hello");
/// # Ok::<(), zstd_native::Error>(())
/// ```
pub struct Decompressor {
    block: Box<BlockDecoder>,
    dict: Option<Dictionary>,
    /// Where the content of the dictionary of the last frame ends (an
    /// address; 0 for none). A frame whose dictionary ends elsewhere finds
    /// it cold (libzstd's `ddictIsCold`: `dctx->dictEnd != dictEnd`), see
    /// `BlockDecoder::dict_cold`.
    dict_end: usize,
    /// The most output one `decompress` or `decompress_append` call may
    /// produce ([`Decompressor::set_max_output_size`]).
    max_output: usize,
    /// The dictionaries to choose from by ID, sorted (empty: always `dict`).
    dicts: Vec<Dictionary>,
    magicless: bool,
    ignore_checksum: bool,
}

impl core::fmt::Debug for Decompressor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Decompressor")
            .field("dict", &self.dict)
            .field("max_output", &self.max_output)
            .finish_non_exhaustive()
    }
}

impl Default for Decompressor {
    fn default() -> Self {
        Self::new()
    }
}

/// Where a frame's output goes: a growable `Vec` or a fixed slice.
enum Sink<'a> {
    /// The vector, and the most bytes it may hold.
    Vec(&'a mut Vec<u8>, usize),
    Slice,
}

impl Decompressor {
    /// A decompressor without a dictionary.
    pub fn new() -> Self {
        Decompressor {
            block: Box::new(BlockDecoder::new()),
            dict: None,
            dict_end: 0,
            max_output: usize::MAX,
            dicts: Vec::new(),
            magicless: false,
            ignore_checksum: false,
        }
    }

    /// A decompressor that uses `dict` for every frame.
    pub fn with_dictionary(dict: Dictionary) -> Self {
        Decompressor {
            dict: Some(dict),
            ..Self::new()
        }
    }

    /// Replaces (or removes) the dictionary, and any set by
    /// [`set_dictionaries`](Self::set_dictionaries).
    pub fn set_dictionary(&mut self, dict: Option<Dictionary>) {
        self.dicts.clear();
        self.install(dict);
    }

    /// Uses for each frame the dictionary its header asks for by ID
    /// (libzstd's `ZSTD_d_refMultipleDDicts`), instead of one dictionary
    /// for all. Of several with the same ID, the last one counts.
    ///
    /// A frame whose ID isn't among them fails with
    /// [`Error::DictionaryMismatch`]. A frame without an ID uses the
    /// dictionary without one (raw content) if there is one, else none.
    ///
    /// ```
    /// use zstd_native::{Compressor, Decompressor, Dictionary};
    /// # // (not trained: that takes an hour in Miri)
    /// # let dictionary = |s: &str| {
    /// #     let samples: Vec<_> = (0..9).map(|i| format!("{s} {i}: {}", i * 7919 % 1000)).collect();
    /// #     zstd_native::DictionaryTrainer::new(1000).finalize(samples.concat().as_bytes(), &samples)
    /// # };
    /// # let (old, new) = (dictionary("user name")?, dictionary("order number")?);
    /// // `old` and `new`: two dictionaries from `train_dictionary`
    /// let a = Compressor::with_dictionary(3, &old)?.compress(b"user name 5: 123")?;
    /// let b = Compressor::with_dictionary(3, &new)?.compress(b"order number 6: 7")?;
    ///
    /// let mut d = Decompressor::new();
    /// d.set_dictionaries([Dictionary::new(&old)?, Dictionary::new(&new)?]);
    /// assert_eq!(d.decompress(&a)?, b"user name 5: 123");
    /// assert_eq!(d.decompress(&b)?, b"order number 6: 7");
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_dictionaries(&mut self, dicts: impl IntoIterator<Item = Dictionary>) {
        self.install(None);
        self.dicts = Dictionary::by_id(dicts);
    }

    /// Reads frames without the magic number (see
    /// [`Compressor::set_magicless`](crate::Compressor::set_magicless); off by
    /// default). Skippable frames aren't recognized then.
    pub fn set_magicless(&mut self, on: bool) {
        self.magicless = on;
    }

    /// Doesn't check the frames' content checksums (libzstd's
    /// `ZSTD_d_forceIgnoreChecksum`; off by default). This is a little
    /// faster, but corrupt data that still decodes goes unnoticed: use it
    /// only if something else checks the data.
    pub fn set_ignore_checksum(&mut self, on: bool) {
        self.ignore_checksum = on;
    }

    fn install(&mut self, dict: Option<Dictionary>) {
        // The same dictionary installed again keeps what was built for it.
        let same = matches!((&self.dict, &dict), (Some(a), Some(b)) if a.same(b));
        if !same {
            self.block.dict_changed();
        }
        self.dict = dict;
    }

    /// Limits what one [`decompress`](Self::decompress),
    /// [`decompress_append`](Self::decompress_append) or
    /// [`decompress_with_prefix`](Self::decompress_with_prefix) call may
    /// produce, all frames of the input together; `None`, the default, is no limit. Set
    /// one for input you don't trust: a few bytes can decompress to
    /// gigabytes.
    ///
    /// A call that would go over the limit fails with
    /// [`Error::OutputTooLarge`]: at once if a frame header declares a
    /// larger size, else at the block that goes over it. It allocates at most
    /// the limit and one block (128 KiB) more.
    ///
    /// [`decompress_to_slice`](Self::decompress_to_slice) is limited by its
    /// slice instead.
    ///
    /// ```
    /// use zstd_native::{Decompressor, Error};
    /// let bomb = zstd_native::compress(&[0; 20_000], 3)?;
    /// assert!(bomb.len() < 50);
    ///
    /// let mut d = Decompressor::new();
    /// d.set_max_output_size(Some(10_000));
    /// assert_eq!(d.decompress(&bomb), Err(Error::OutputTooLarge));
    ///
    /// d.set_max_output_size(Some(20_000));
    /// assert_eq!(d.decompress(&bomb)?.len(), 20_000);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_max_output_size(&mut self, max: Option<usize>) {
        self.max_output = max.unwrap_or(usize::MAX);
    }

    /// Decompresses every frame in `src` (concatenated frames and skippable
    /// frames are allowed) into a new vector.
    ///
    /// The output can be far larger than the input: for input you don't
    /// trust, see [`set_max_output_size`](Self::set_max_output_size).
    ///
    /// # Errors
    ///
    /// Any [`Error`] for corrupt, truncated or unsupported input.
    pub fn decompress(&mut self, src: &[u8]) -> Result<Vec<u8>> {
        self.decompress_max(src, self.max_output)
    }

    /// Like [`decompress`](Self::decompress) but appends to `dst`, reusing
    /// its capacity.
    ///
    /// # Errors
    ///
    /// Any [`Error`] for corrupt, truncated or unsupported input; `dst`
    /// then holds the data decoded before the error.
    pub fn decompress_append(&mut self, src: &[u8], dst: &mut Vec<u8>) -> Result<()> {
        self.append_max(src, dst, None, self.max_output)
    }

    /// Like [`decompress`](Self::decompress), with `prefix`, the data the
    /// frames were compressed against, instead of the dictionary, for this
    /// call only (libzstd's `ZSTD_DCtx_refPrefix`). The prefix isn't
    /// copied. See [`Prefix`](crate::Prefix) for an example; one can be
    /// passed here, but any slice will do.
    ///
    /// # Errors
    ///
    /// Any [`Error`] for corrupt, truncated or unsupported input. Another
    /// prefix than the one compressed against gives
    /// [`Error::Corrupted`] or wrong data: only a
    /// [checksum](crate::Compressor::set_checksum) tells for sure.
    pub fn decompress_with_prefix(&mut self, src: &[u8], prefix: &[u8]) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        let r = self.append_max(src, &mut v, Some(prefix), self.max_output);
        // what was built for the dictionary may be gone
        self.block.dict_changed();
        r.map(|()| v)
    }

    /// [`decompress`](Self::decompress) with at most `max` bytes of output.
    fn decompress_max(&mut self, src: &[u8], max: usize) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.append_max(src, &mut v, None, max)?;
        Ok(v)
    }

    /// [`decompress_append`](Self::decompress_append) with at most `max`
    /// bytes of output, and with `prefix`, if any, instead of the dictionary.
    fn append_max(
        &mut self,
        src: &[u8],
        dst: &mut Vec<u8>,
        prefix: Option<&[u8]>,
        max: usize,
    ) -> Result<()> {
        let limit = dst.len().saturating_add(max);
        let mut out = Output {
            ptr: dst.as_mut_ptr(),
            cap: dst.capacity(),
            pos: dst.len(),
        };
        let res = self.decode_frames(src, prefix, &mut out, &mut Sink::Vec(&mut *dst, limit));
        // SAFETY: `out.pos` only advances over bytes the decoder wrote.
        #[allow(unsafe_code)]
        unsafe {
            dst.set_len(out.pos)
        };
        res
    }

    /// Decompresses every frame in `src` into `dst`, returning the
    /// decompressed size.
    ///
    /// All of `dst` may be used as workspace: the bytes past the returned
    /// size can be overwritten, and after an error the content of `dst` is
    /// unspecified. To decompress next to data you keep, pass only the part
    /// of the buffer the output may use.
    ///
    /// # Errors
    ///
    /// [`Error::OutputTooSmall`] if `dst` can't hold the result, or any
    /// other [`Error`] for corrupt, truncated or unsupported input.
    pub fn decompress_to_slice(&mut self, src: &[u8], dst: &mut [u8]) -> Result<usize> {
        let mut out = Output {
            ptr: dst.as_mut_ptr(),
            cap: dst.len(),
            pos: 0,
        };
        self.decode_frames(src, None, &mut out, &mut Sink::Slice)?;
        Ok(out.pos)
    }

    fn decode_frames(
        &mut self,
        src: &[u8],
        raw: Option<&[u8]>,
        out: &mut Output,
        sink: &mut Sink<'_>,
    ) -> Result<()> {
        let mut ip = 0;
        if self.magicless {
            while ip < src.len() {
                ip += self.decode_frame(&src[ip..], raw, out, sink)?;
            }
            return Ok(());
        }
        while src.len() - ip >= frame::STARTING_INPUT_LENGTH {
            let magic = frame::read_le32(src, ip);
            if frame::is_skippable(magic) {
                if src.len() - ip < 8 {
                    return Err(Error::Truncated);
                }
                let size = frame::read_le32(src, ip + 4) as usize;
                if size > src.len() - ip - 8 {
                    return Err(Error::Truncated);
                }
                ip += 8 + size;
                continue;
            }
            ip += self.decode_frame(&src[ip..], raw, out, sink)?;
        }
        if ip != src.len() {
            return Err(Error::Truncated);
        }
        Ok(())
    }

    /// Decodes one frame, with the content `raw` instead of the dictionary
    /// if given; returns the input bytes it used.
    fn decode_frame(
        &mut self,
        src: &[u8],
        raw: Option<&[u8]>,
        out: &mut Output,
        sink: &mut Sink<'_>,
    ) -> Result<usize> {
        let fh = if self.magicless {
            FrameHeader::parse_magicless(src)?
        } else {
            if src.len() < frame::FRAME_HEADER_SIZE_MIN + frame::BLOCK_HEADER_SIZE {
                return Err(Error::Truncated);
            }
            FrameHeader::parse(src)?
        };
        let mut ip = fh.header_size;
        if src.len() < ip + frame::BLOCK_HEADER_SIZE {
            return Err(Error::Truncated);
        }
        if !self.dicts.is_empty() && raw.is_none() {
            let d = Dictionary::find(&self.dicts, fh.dict_id).cloned();
            self.install(d);
        }
        let own = if raw.is_none() {
            self.dict.as_ref()
        } else {
            None
        };
        let dict: &[u8] = match own {
            Some(d) => {
                if fh.dict_id != 0 && fh.dict_id != d.id() {
                    return Err(Error::DictionaryMismatch);
                }
                self.block.start_frame(d.entropy());
                d.content()
            }
            None => {
                if fh.dict_id != 0 {
                    return Err(Error::DictionaryMismatch);
                }
                self.block.start_frame(None);
                raw.unwrap_or_default()
            }
        };
        let dict_ent = own.and_then(Dictionary::entropy);
        // libzstd's `ddictIsCold`: another dictionary than the last frame's
        // (one installed again stays warm, and so does a new one where the
        // last one was, just written; a frame without compressed blocks
        // uses it up too).
        let end = if dict.is_empty() {
            0
        } else {
            dict.as_ptr_range().end as usize
        };
        self.block.dict_cold = end != 0 && end != core::mem::replace(&mut self.dict_end, end);
        let block_max = fh.block_size_max();
        let prefix = out.pos;

        let limit = match sink {
            Sink::Vec(_, limit) => *limit,
            Sink::Slice => usize::MAX,
        };
        if let Sink::Vec(v, _) = sink {
            // Room for the whole frame when its size is known (bounded by
            // what the input could possibly expand to), else per block.
            if let Some(cs) = fh.content_size {
                if cs > (limit - prefix) as u64 {
                    return Err(Error::OutputTooLarge);
                }
                let bound = ((src.len() as u64 / 3) + 1).saturating_mul(BLOCK_SIZE_MAX as u64);
                let want = cs.min(bound).saturating_add(WILDCOPY_OVERLENGTH as u64);
                let want = usize::try_from(want).map_err(|_| Error::OutputTooLarge)?;
                reserve_to(v, out, want, limit)?;
            }
        }

        let mut xxh = (fh.has_checksum && !self.ignore_checksum).then(Xxh64::new);
        loop {
            if src.len() - ip < frame::BLOCK_HEADER_SIZE {
                return Err(Error::Truncated);
            }
            let bh = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], 0]);
            ip += frame::BLOCK_HEADER_SIZE;
            let last = bh & 1 != 0;
            let btype = (bh >> 1) & 3;
            let bsize = (bh >> 3) as usize;
            let start = out.pos;
            match btype {
                0 => {
                    // Raw
                    // Block_Maximum_Size bounds what a block regenerates
                    // (format spec 0.4.5; libzstd 1.6.0 checks it in
                    // one-shot mode too, `ZSTD_decompressFrame`).
                    if bsize > block_max {
                        return Err(Error::Corrupted);
                    }
                    if bsize > src.len() - ip {
                        return Err(Error::Truncated);
                    }
                    if let Sink::Vec(v, _) = sink {
                        reserve_to(v, out, bsize + WILDCOPY_OVERLENGTH, limit)?;
                    }
                    if bsize > out.cap - out.pos {
                        return Err(Error::OutputTooSmall);
                    }
                    // SAFETY: `bsize` input bytes exist and the output has room.
                    #[allow(unsafe_code)]
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            src.as_ptr().add(ip),
                            out.ptr.add(out.pos),
                            bsize,
                        )
                    };
                    out.pos += bsize;
                    ip += bsize;
                }
                1 => {
                    // RLE: `bsize` copies of one byte. Its compressed size, 1,
                    // counts too: with a window of 0 even an RLE block of 0
                    // bytes is too large (libzstd's streaming decoder, and
                    // its one-shot one after 1.6.0, meta/zstd#5102).
                    if bsize.max(1) > block_max {
                        return Err(Error::Corrupted);
                    }
                    if ip >= src.len() {
                        return Err(Error::Truncated);
                    }
                    if let Sink::Vec(v, _) = sink {
                        reserve_to(v, out, bsize + WILDCOPY_OVERLENGTH, limit)?;
                    }
                    if bsize > out.cap - out.pos {
                        return Err(Error::OutputTooSmall);
                    }
                    // SAFETY: the output has room for `bsize` bytes.
                    #[allow(unsafe_code)]
                    unsafe {
                        core::ptr::write_bytes(out.ptr.add(out.pos), src[ip], bsize)
                    };
                    out.pos += bsize;
                    ip += 1;
                }
                2 => {
                    if bsize > src.len() - ip {
                        return Err(Error::Truncated);
                    }
                    if let Sink::Vec(v, _) = sink {
                        reserve_to(v, out, block_max + WILDCOPY_OVERLENGTH, limit)?;
                    }
                    // Once the frame's output fills the window, a block
                    // reaches the last window of it and no dictionary
                    // (libzstd's streaming decoder, and its one-shot one
                    // after 1.6.0: `ZSTD_clipHistory`, meta/zstd#5226).
                    // Until then, the whole dictionary.
                    let done = out.pos - prefix;
                    let (hist, dict) = if done == 0 || (done as u64) < fh.window_size {
                        (prefix, dict)
                    } else {
                        (out.pos - fh.window_size as usize, &[][..])
                    };
                    self.block.decode_block(
                        &src[ip..ip + bsize],
                        out,
                        hist,
                        dict,
                        dict_ent,
                        block_max,
                    )?;
                    ip += bsize;
                }
                _ => return Err(Error::Corrupted),
            }
            // One test per block, after it: the room reserved for a block is
            // bounded (`reserve_to`), and small frames measured 2% slower
            // with a test before each kind of block.
            if out.pos > limit {
                out.pos = start; // the output stays within the limit
                return Err(Error::OutputTooLarge);
            }
            if let Some(x) = &mut xxh {
                // SAFETY: `start..out.pos` was just written.
                #[allow(unsafe_code)]
                let produced =
                    unsafe { core::slice::from_raw_parts(out.ptr.add(start), out.pos - start) };
                x.update(produced);
            }
            if last {
                break;
            }
        }
        if let Some(cs) = fh.content_size
            && (out.pos - prefix) as u64 != cs
        {
            return Err(Error::Corrupted);
        }
        if fh.has_checksum {
            if src.len() - ip < 4 {
                return Err(Error::Truncated);
            }
            if xxh.is_some_and(|x| frame::read_le32(src, ip) != x.digest() as u32) {
                return Err(Error::ChecksumMismatch);
            }
            ip += 4;
        }
        Ok(ip)
    }
}

/// [`reserve`] for an output of at most `limit` bytes in all: `v` doesn't
/// grow past the limit and one block, as doubling its capacity could.
fn reserve_to(v: &mut Vec<u8>, out: &mut Output, extra: usize, limit: usize) -> Result<()> {
    if out.cap - out.pos >= extra {
        return Ok(());
    }
    if limit == usize::MAX {
        return reserve(v, out, extra);
    }
    let most = (limit - out.pos).saturating_add(BLOCK_SIZE_MAX + WILDCOPY_OVERLENGTH);
    let extra = extra.max(out.cap.min(most));
    // SAFETY: as in `reserve`.
    #[allow(unsafe_code)]
    unsafe {
        v.set_len(out.pos)
    };
    v.try_reserve_exact(extra)
        .map_err(|_| Error::OutputTooLarge)?;
    out.ptr = v.as_mut_ptr();
    out.cap = v.capacity();
    Ok(())
}

/// Makes room for `extra` more bytes after `out.pos` in `v`.
pub(crate) fn reserve(v: &mut Vec<u8>, out: &mut Output, extra: usize) -> Result<()> {
    if out.cap - out.pos >= extra {
        return Ok(());
    }
    // SAFETY: `out.pos` bytes were written; record them so `reserve` keeps them.
    #[allow(unsafe_code)]
    unsafe {
        v.set_len(out.pos)
    };
    v.try_reserve(extra).map_err(|_| Error::OutputTooLarge)?;
    out.ptr = v.as_mut_ptr();
    out.cap = v.capacity();
    Ok(())
}

/// Decompresses every frame in `src` into a new vector.
///
/// ```
/// // A frame holding "hello" as a raw block.
/// let compressed = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o'];
/// assert_eq!(zstd_native::decompress(&compressed)?, b"hello");
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// The output can be far larger than the input: a few bytes can decompress
/// to gigabytes. For input you don't trust, use [`decompress_with_limit`].
///
/// # Errors
///
/// Any [`Error`] for corrupt, truncated or unsupported input.
pub fn decompress(src: &[u8]) -> Result<Vec<u8>> {
    with_cached(|d| d.decompress(src))
}

/// Decompresses every frame in `src` into a new vector of at most
/// `max_size` bytes, for input you don't trust (see
/// [`Decompressor::set_max_output_size`]).
///
/// ```
/// use zstd_native::{Error, decompress_with_limit};
/// let compressed = zstd_native::compress(&[b'a'; 5000], 3)?;
/// assert_eq!(decompress_with_limit(&compressed, 5000)?, [b'a'; 5000]);
/// assert_eq!(decompress_with_limit(&compressed, 4999), Err(Error::OutputTooLarge));
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// [`Error::OutputTooLarge`] if the output is larger than `max_size`, or
/// any other [`Error`] for corrupt, truncated or unsupported input.
pub fn decompress_with_limit(src: &[u8], max_size: usize) -> Result<Vec<u8>> {
    with_cached(|d| d.decompress_max(src, max_size))
}

/// Decompresses every frame in `src` into `dst`, returning the size.
///
/// # Errors
///
/// [`Error::OutputTooSmall`] if `dst` is too small, or any other [`Error`]
/// for corrupt, truncated or unsupported input.
pub fn decompress_to_slice(src: &[u8], dst: &mut [u8]) -> Result<usize> {
    with_cached(|d| d.decompress_to_slice(src, dst))
}

/// Runs `f` with a per-thread cached [`Decompressor`] (with `std`), so the
/// one-call functions don't allocate and zero the decoder's ~40 KB of
/// tables on every call: that dominated small inputs.
#[cfg(feature = "std")]
fn with_cached<T>(f: impl FnOnce(&mut Decompressor) -> T) -> T {
    use core::cell::Cell;
    std::thread_local! {
        static CACHED: Cell<Option<Box<Decompressor>>> = const { Cell::new(None) };
    }
    // Take it out while in use (re-entrancy and panics just make a new one).
    let mut d = CACHED
        .with(Cell::take)
        .unwrap_or_else(|| Box::new(Decompressor::new()));
    let r = f(&mut d);
    CACHED.with(|c| c.set(Some(d)));
    r
}

#[cfg(not(feature = "std"))]
fn with_cached<T>(f: impl FnOnce(&mut Decompressor) -> T) -> T {
    f(&mut Decompressor::new())
}

/// The decompressed size stored in the header of the first frame, or
/// `None` when the header doesn't store it (libzstd's
/// `ZSTD_getFrameContentSize`). A skippable frame decompresses to nothing:
/// its size is 0. For all the frames of an input, see
/// [`decompressed_size`](crate::decompressed_size).
///
/// Only the header is read, so `src` can be just the start of the frame.
///
/// ```
/// let frame = zstd_native::compress(&[1; 1000], 3)?;
/// assert_eq!(zstd_native::content_size(&frame)?, Some(1000));
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// As [`FrameHeader::parse`], but skippable frames are no error, unless
/// their 8-byte header is incomplete ([`Error::Truncated`]).
pub fn content_size(src: &[u8]) -> Result<Option<u64>> {
    if inspect::skippable_header(src)?.is_some() {
        return Ok(Some(0));
    }
    Ok(FrameHeader::parse(src)?.content_size)
}
