//! Compression: a port of libzstd 1.6.0's compressor whose output is
//! byte-identical to libzstd's for the same input and parameters (issue #6).
//!
//! Layout (each module ports the named libzstd file; function names in
//! comments refer to libzstd):
//! - `bitwriter`: `BIT_CStream_t` (common/bitstream.h)
//! - `hist`: compress/hist.c
//! - `fse_enc`: compress/fse_compress.c (+ FSE encoder parts of common/fse.h)
//! - `huf_enc`: compress/huf_compress.c
//! - `literals`: compress/zstd_compress_literals.c
//! - `sequences`: compress/zstd_compress_sequences.c
//! - `compress`: blocks and frames from compress/zstd_compress.c
//! - `seq_store`: `SeqStore_t`, `ZSTD_storeSeq`, `ZSTD_count`, hashing
//!   (compress/zstd_compress_internal.h)
//! - `params`: compression levels and parameter adjustment (clevels.h,
//!   `ZSTD_getCParams_internal`, `ZSTD_adjustCParams_internal`)
//! - `fast`: compress/zstd_fast.c (noDict, extDict and dictMatchState
//!   variants; the window)
//! - `dfast`: compress/zstd_double_fast.c (noDict, extDict, dictMatchState)
//! - `lazy`: compress/zstd_lazy.c (greedy, lazy, lazy2, btlazy2: parser,
//!   hash chain and binary tree; noDict, extDict and dictMatchState)
//! - `row`: compress/zstd_lazy.c (the row-based match finder)
//! - `opt`: compress/zstd_opt.c (btopt, btultra, btultra2: price model,
//!   binary tree match finder, optimal parser, dictionary statistics;
//!   noDict, extDict and dictMatchState)
//! - `own`: the match finder of zstd-native's own mode (not a port)
//! - `presplit`: compress/zstd_preSplit.c
//! - `split`: the post-block splitter from compress/zstd_compress.c
//!   (`ZSTD_compressBlock_splitBlock`)
//! - `stream`: streaming compression from compress/zstd_compress.c
//!   (`ZSTD_compressStream2`, `ZSTD_compressStream_generic` in buffered
//!   mode, `ZSTD_CCtx_init_compressStream2`); the input ring buffer makes
//!   the window non-contiguous, which the match finders' extDict variants
//!   handle
//! - `cdict`: dictionaries (`ZSTD_CDict`, `ZSTD_createCDict`,
//!   `ZSTD_compress_insertDictionary`, `ZSTD_loadCEntropy`,
//!   `ZSTD_loadDictionaryContent`, `ZSTD_resetCCtx_usingCDict`): loading,
//!   CDicts with tagged tables, attaching or copying them, the parameters
//!   with a dictionary
//! - `ldm`: long distance matching, compress/zstd_ldm.c (gear rolling
//!   hash, long match generation, `ZSTD_ldm_blockCompress`), which libzstd
//!   enables by itself for `btopt` and above with a 128 MiB window; the
//!   optimal parser takes its matches as candidates (`ZSTD_optLdm_*` in
//!   `opt`)
//! - `mt` (with `std`): multithreaded compression,
//!   compress/zstdmt_compress.c (jobs compressed by worker threads, the
//!   overlap between jobs, the serial LDM step) and how
//!   `ZSTD_compressStream2` drives it with `nbWorkers >= 1`
//! - `table`: the match finder tables, 64-byte aligned like libzstd's
//!   workspace tables (`ZSTD_cwksp`)
//! - `train`: dictionary training, dictBuilder/fastcover.c and parts of
//!   cover.c and zdict.c (`ZDICT_finalizeDictionary`)
#![allow(dead_code)] // filled in step by step (issue #6)

pub(crate) mod bitwriter;
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
pub(crate) mod block_asm;
pub(crate) mod cdict;
pub(crate) mod compress;
pub(crate) mod dfast;
pub(crate) mod fast;
pub(crate) mod fse_enc;
pub(crate) mod hist;
pub(crate) mod huf_enc;
pub(crate) mod lazy;
pub(crate) mod ldm;
pub(crate) mod literals;
#[cfg(feature = "std")]
pub(crate) mod mt;
pub(crate) mod opt;
pub(crate) mod own;
mod own_opt;
pub(crate) mod params;
pub(crate) mod presplit;
pub(crate) mod row;
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
pub(crate) mod seq_asm;
pub(crate) mod seq_store;
pub(crate) mod sequences;
pub(crate) mod split;
pub(crate) mod stream;
pub(crate) mod table;
pub(crate) mod train;

pub use cdict::EncoderDictionary;
use compress::FrameParams;
pub use compress::compress_bound;
use params::{CParam, CParamOverrides};
pub use params::{LiteralCompression, LongDistanceMatching, Strategy};
pub use stream::{CompressProgress, EndOp, StreamEncoder};
pub use train::{DictionaryTrainer, train_dictionary};

/// Compresses `src` into one zstd frame at `level` (1 to 22, negative for
/// faster; 0 means the default, 3), like libzstd's `ZSTD_compress`: the
/// output is byte-identical to libzstd 1.6.0's.
///
/// Every level and strategy is implemented, `fast` to `btultra2`, with
/// libzstd's block splitters and its long distance matcher, which it
/// enables by itself at level 22 for inputs over 64 MiB (a 128 MiB window;
/// memory use is then libzstd's too, about 700 MiB of tables).
///
/// ```
/// let data = b"hello hello hello hello hello hello";
/// let compressed = zstd_native::compress(data, 1)?;
/// assert_eq!(zstd_native::decompress(&compressed)?, data);
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// None in practice: the output buffer is [`compress_bound`] bytes, always
/// enough.
pub fn compress(src: &[u8], level: i32) -> crate::error::Result<alloc::vec::Vec<u8>> {
    with_cached(|fc| compress::compress_with(fc, src, level, true, FrameParams::default()))
}

/// Compresses into `dst`, returning the compressed size; `dst` of
/// [`compress_bound`]`(src.len())` bytes is always enough.
///
/// # Errors
///
/// [`Error::OutputTooSmall`](crate::Error::OutputTooSmall) if `dst` is too
/// small, or as [`compress`].
pub fn compress_to_slice(src: &[u8], dst: &mut [u8], level: i32) -> crate::error::Result<usize> {
    with_cached(|fc| {
        compress::compress_to_slice_with(fc, src, dst, level, true, FrameParams::default())
    })
}

/// Compresses `src` into one zstd frame at `level` with the dictionary
/// `dict` (zstd-format or raw content, see [`EncoderDictionary`]; an empty
/// one is no dictionary). The output is byte-identical to libzstd 1.6.0's
/// `ZSTD_CCtx_loadDictionary` then `ZSTD_compress2` on a new context (the
/// `zstd` crate's `bulk::Compressor::with_dictionary(level, dict)`). It
/// indexes the dictionary on every call: for many inputs, use a
/// [`Compressor`] (which indexes it once) or an [`EncoderDictionary`].
///
/// ```
/// let dict = b"the quick brown fox jumps over the lazy dog";
/// let compressed = zstd_native::compress_with_dictionary(b"the lazy dog jumps", dict, 3)?;
/// let mut d = zstd_native::Decompressor::with_dictionary(zstd_native::Dictionary::new(dict)?);
/// assert_eq!(d.decompress(&compressed)?, b"the lazy dog jumps");
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// [`Error::InvalidDictionary`](crate::Error::InvalidDictionary) if a
/// zstd-format dictionary is corrupt, or as [`compress`].
pub fn compress_with_dictionary(
    src: &[u8],
    dict: &[u8],
    level: i32,
) -> crate::error::Result<alloc::vec::Vec<u8>> {
    let mut slot = cdict::DictSlot::local(dict)?;
    with_cached(|fc| {
        let (fp, ov) = (FrameParams::default(), CParamOverrides::default());
        compress::compress_dict_with(fc, &mut slot, src, level, true, fp, &ov)
    })
}

type Cached = Option<alloc::boxed::Box<compress::FrameCompressor>>;

/// Runs `f` with a per-thread cached compressor (with `std`): reusing its
/// tables and buffers matters for small inputs, as in libzstd's CCtx.
#[cfg(feature = "std")]
fn with_cached<T>(f: impl FnOnce(&mut Cached) -> T) -> T {
    use core::cell::Cell;
    std::thread_local! {
        static CACHED: Cell<Cached> = const { Cell::new(None) };
    }
    let mut c = CACHED.with(Cell::take);
    let r = f(&mut c);
    CACHED.with(|cell| cell.set(c));
    r
}

#[cfg(not(feature = "std"))]
fn with_cached<T>(f: impl FnOnce(&mut Cached) -> T) -> T {
    f(&mut None)
}

/// A reusable compressor (libzstd's `ZSTD_CCtx`): keeps its tables and
/// buffers between frames, which matters for many small inputs, and
/// optionally a dictionary.
///
/// ```
/// let mut c = zstd_native::Compressor::new(1);
/// let a = c.compress(b"first message, first message")?;
/// let b = c.compress(b"second message")?;
/// assert_eq!(zstd_native::decompress(&a)?, b"first message, first message");
/// assert_eq!(zstd_native::decompress(&b)?, b"second message");
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// With a dictionary, its frames are byte-identical to those of libzstd's
/// context with the dictionary loaded (`ZSTD_CCtx_loadDictionary`, the
/// `zstd` crate's `bulk::Compressor::with_dictionary`) or referenced
/// (`ZSTD_CCtx_refCDict`, `with_prepared_dictionary`):
///
/// ```
/// let dict = b"{\"id\": 0, \"name\": \"\", \"tags\": []}";
/// let mut c = zstd_native::Compressor::with_dictionary(3, dict)?;
/// let a = c.compress(b"{\"id\": 1, \"name\": \"one\", \"tags\": [\"a\"]}")?;
/// let mut d = zstd_native::Decompressor::with_dictionary(zstd_native::Dictionary::new(dict)?);
/// assert_eq!(d.decompress(&a)?, b"{\"id\": 1, \"name\": \"one\", \"tags\": [\"a\"]}");
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// With `std`, it can compress with worker threads
/// ([`set_workers`](Self::set_workers)), as libzstd's `ZSTD_compress2` with
/// `ZSTD_c_nbWorkers`.
pub struct Compressor {
    level: i32,
    inner: Cached,
    dict: cdict::DictSlot,
    fparams: FrameParams,
    /// The compression parameters set on it (see [`set_strategy`] and the
    /// other setters).
    ///
    /// [`set_strategy`]: Self::set_strategy
    params: CParamOverrides,
    #[cfg(feature = "std")]
    mt_params: mt::MtParams,
    #[cfg(feature = "std")]
    mt: Option<alloc::boxed::Box<mt::MtCtx>>,
}

impl core::fmt::Debug for Compressor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("Compressor");
        d.field("level", &self.level)
            .field("dict", &self.dict)
            .field("checksum", &self.fparams.checksum);
        if !self.params.is_default() {
            d.field("params", &self.params);
        }
        #[cfg(feature = "std")]
        d.field("workers", &self.mt_params.workers);
        d.finish_non_exhaustive()
    }
}

impl Compressor {
    /// A compressor for `level` (see [`compress`]).
    pub fn new(level: i32) -> Self {
        Compressor {
            level,
            inner: None,
            dict: cdict::DictSlot::None,
            fparams: FrameParams::default(),
            params: CParamOverrides::default(),
            #[cfg(feature = "std")]
            mt_params: mt::MtParams::default(),
            #[cfg(feature = "std")]
            mt: None,
        }
    }

    /// The frame parameters with the literal compression mode.
    fn frame_params(&self) -> FrameParams {
        FrameParams {
            literals: self.params.literals,
            native: self.params.native,
            ..self.fparams
        }
    }

    /// Sets the match finding strategy (libzstd's `ZSTD_c_strategy`), in
    /// place of the level's; `None` restores the level's. Like the other
    /// compression parameter setters, it overrides one parameter of the
    /// level's set and keeps the others; the output stays byte-identical to
    /// libzstd 1.6.0's with the same level and parameters (`ZSTD_compress2`
    /// after `ZSTD_CCtx_setParameter`). The parameters are then adjusted
    /// to the input size, as libzstd does: a small input gets smaller
    /// tables and window.
    ///
    /// The setters apply to the next [`compress`](Self::compress) calls
    /// and stay set until changed; [`set_level`](Self::set_level) keeps
    /// them.
    ///
    /// ```
    /// use zstd_native::{Compressor, Strategy};
    /// let data = b"level 3's tables, with the lazy2 search of level 8, ".repeat(100);
    /// let mut c = Compressor::new(3);
    /// c.set_strategy(Some(Strategy::Lazy2));
    /// c.set_search_log(4)?;
    /// let frame = c.compress(&data)?;
    /// assert_eq!(zstd_native::decompress(&frame)?, data);
    ///
    /// c.set_strategy(None); // back to level 3's (`dfast`)
    /// c.set_search_log(0)?;
    /// assert_eq!(c.compress(&data)?, zstd_native::compress(&data, 3)?);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_strategy(&mut self, strategy: Option<Strategy>) {
        self.params.strategy = strategy;
    }

    /// Sets the window log (libzstd's `ZSTD_c_windowLog`): matches reach
    /// back at most `1 << log` bytes, and decoders need a window that
    /// large. 0 restores the level's. Inputs smaller than the window get
    /// a smaller one, as in libzstd. Over 27 (128 MiB), streaming decoders
    /// refuse the frame unless their limit is raised
    /// ([`StreamDecoder::set_window_log_max`](crate::StreamDecoder::set_window_log_max),
    /// [`Decoder::set_window_log_max`](crate::Decoder::set_window_log_max);
    /// `zstd -d --long=31` with the CLI).
    ///
    /// ```
    /// let data = b"a smaller window: less memory to compress and decompress, ".repeat(100);
    /// let mut c = zstd_native::Compressor::new(19);
    /// c.set_window_log(16)?; // 64 KiB instead of level 19's 8 MiB
    /// let frame = c.compress(&data)?;
    /// assert_eq!(zstd_native::decompress(&frame)?, data);
    /// assert!(c.set_window_log(9).is_err());
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 10 to 31 (30 on 32-bit targets).
    pub fn set_window_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::WindowLog, log)
    }

    /// Sets the hash log (libzstd's `ZSTD_c_hashLog`): the main match
    /// finder table has `1 << log` entries of 4 bytes. 0 restores the
    /// level's. On 32-bit targets, a frame whose tables (after the
    /// adjustment to its size) don't fit in the address space fails with
    /// [`Error::MemoryAllocation`](crate::Error::MemoryAllocation), as in
    /// libzstd: a hash log of 30, or a chain log of 29, on a large input
    /// or a stream of unknown size.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 6 to 30.
    pub fn set_hash_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::HashLog, log)
    }

    /// Sets the chain log (libzstd's `ZSTD_c_chainLog`): the size of the
    /// second table (match chains or binary trees; the long-match table of
    /// `dfast`), `1 << log` entries of 4 bytes. 0 restores the level's.
    /// (On 32-bit targets, see [`set_hash_log`](Self::set_hash_log) for
    /// tables too large.)
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 6 to 30 (29 on 32-bit targets).
    pub fn set_chain_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::ChainLog, log)
    }

    /// Sets the search log (libzstd's `ZSTD_c_searchLog`): the strategies
    /// from `greedy` on try up to `1 << log` candidates per position. 0
    /// restores the level's.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 1 to 30 (29 on 32-bit targets).
    pub fn set_search_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::SearchLog, log)
    }

    /// Sets the minimum match length (libzstd's `ZSTD_c_minMatch`). The
    /// match finders clamp it: `fast` and `dfast` use 4 to 7 (`dfast` 4 to 6
    /// on an external dictionary), `greedy` to `btlazy2` 4 to 6, the optimal
    /// parsers 3 to 6. 0 restores the level's.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `len` is 0 or 3 to 7.
    pub fn set_min_match(&mut self, len: u32) -> crate::error::Result<()> {
        self.params.set(CParam::MinMatch, len)
    }

    /// Sets the target length (libzstd's `ZSTD_c_targetLength`): for
    /// `fast`, the acceleration (larger is faster and compresses less;
    /// negative levels set it to minus the level); for the optimal parsers,
    /// the match length that ends the search; for the others, unused. 0
    /// restores the level's.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// if `len` is over 131072.
    pub fn set_target_length(&mut self, len: u32) -> crate::error::Result<()> {
        self.params.set(CParam::TargetLength, len)
    }

    /// Sets whether literals are Huffman-coded (libzstd's
    /// `ZSTD_c_literalCompressionMode`). By default
    /// ([`LiteralCompression::Auto`]) they are, except with `fast` at
    /// negative levels; [`LiteralCompression::Enabled`] Huffman-codes them
    /// there too (better ratio, a little slower to compress and decompress).
    ///
    /// For example, Huffman-coded literals with a minimum match of 7 at
    /// negative levels compress text noticeably better than the level
    /// alone, at about the same speed:
    ///
    /// ```
    /// use zstd_native::{Compressor, LiteralCompression};
    /// let text = b"a fast level with Huffman-coded literals, ".repeat(100);
    /// let mut c = Compressor::new(-5);
    /// c.set_literal_compression(LiteralCompression::Enabled);
    /// c.set_min_match(7)?;
    /// let frame = c.compress(&text)?;
    /// assert_eq!(zstd_native::decompress(&frame)?, text);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_literal_compression(&mut self, mode: LiteralCompression) {
        self.params.literals = mode;
    }

    /// Sets whether long distance matching is used (libzstd's
    /// `ZSTD_c_enableLongDistanceMatching`; the CLI's `--long`): a second
    /// match finder looks for repeats of 64 bytes or more anywhere in the
    /// window, further back than the level's own tables remember. It helps
    /// large inputs with repeats far apart (backups, disk images, source
    /// trees of several versions) and costs time and memory on the others.
    ///
    /// [`LongDistanceMatching::Enabled`] sets the window to 128 MiB
    /// (smaller for smaller inputs) unless
    /// [`set_window_log`](Self::set_window_log) sets another: a streaming
    /// decoder then needs that much memory. That is the most decoders accept
    /// by default; for a larger window, their limit must be raised
    /// ([`StreamDecoder::set_window_log_max`](crate::StreamDecoder::set_window_log_max),
    /// [`Decoder::set_window_log_max`](crate::Decoder::set_window_log_max);
    /// `zstd -d --long=31` with the CLI).
    ///
    /// The default, [`LongDistanceMatching::Auto`], uses it at level 22 for
    /// inputs over 64 MiB or of unknown size, as libzstd does. The output
    /// is byte-identical to libzstd 1.6.0's with the same setting.
    ///
    /// ```
    /// use zstd_native::{Compressor, LongDistanceMatching};
    /// let data = b"a backup of the same files as yesterday, ".repeat(100);
    /// let mut c = Compressor::new(3);
    /// c.set_long_distance_matching(LongDistanceMatching::Enabled);
    /// let long = c.compress(&data)?;
    /// assert_eq!(zstd_native::decompress(&long)?, data);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_long_distance_matching(&mut self, mode: LongDistanceMatching) {
        self.params.ldm = mode;
    }

    /// Sets the size of the table of [long distance
    /// matching](Self::set_long_distance_matching) (libzstd's
    /// `ZSTD_c_ldmHashLog`): `1 << log` entries of 8 bytes. A larger table
    /// remembers more of the window and takes more memory. 0, the default, is
    /// automatic: 1/128 of the window at the fast levels, 1/16 at the highest.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 6 to 30.
    pub fn set_ldm_hash_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::LdmHashLog, log)
    }

    /// Sets the shortest match [long distance
    /// matching](Self::set_long_distance_matching) looks for, in bytes
    /// (libzstd's `ZSTD_c_ldmMinMatch`). 0, the default, is automatic: 64, or
    /// 32 from `btultra` on.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `length` is 0 or 4 to 4096.
    pub fn set_ldm_min_match(&mut self, length: u32) -> crate::error::Result<()> {
        self.params.set(CParam::LdmMinMatch, length)
    }

    /// Sets how many positions with the same hash [long distance
    /// matching](Self::set_long_distance_matching) keeps (libzstd's
    /// `ZSTD_c_ldmBucketSizeLog`): `1 << log`. More find better matches and
    /// take more time. 0, the default, is automatic: 4 to 8 by strategy.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is 0 or 1 to 8.
    pub fn set_ldm_bucket_size_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::LdmBucketSizeLog, log)
    }

    /// Sets how often [long distance
    /// matching](Self::set_long_distance_matching) looks for a match and
    /// remembers a position (libzstd's `ZSTD_c_ldmHashRateLog`): every
    /// `1 << log` bytes on average. Higher is faster and finds less. 0, the
    /// default, is automatic: as often as fills the table set with
    /// [`set_ldm_hash_log`](Self::set_ldm_hash_log), else every 128 bytes at
    /// the fast levels to every 16 at the highest.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`](crate::Error::ParameterOutOfBound)
    /// unless `log` is at most 25 (24 on 32-bit targets).
    pub fn set_ldm_hash_rate_log(&mut self, log: u32) -> crate::error::Result<()> {
        self.params.set(CParam::LdmHashRateLog, log)
    }

    /// Whether the output is byte-identical to libzstd 1.6.0's (`true`, the
    /// default). With `false`, zstd-native makes its own choices where they
    /// compress faster: the output is valid zstd, which every decoder
    /// reads, but differs from libzstd's, and from one zstd-native version
    /// to the next.
    ///
    /// Today there are two sets of choices.
    ///
    /// The first is a match finder of zstd-native's own for the strategies
    /// `greedy` to `btlazy2` (levels 5 to 15 for inputs over 256 KiB, 4 to 10
    /// up to 16 KiB) and for levels 11 to 15 of inputs up to 16 KiB, on one
    /// thread or several (with no long distance matching and a window of at
    /// most 8 MiB): it gives about the same size in less time at most levels.
    /// For inputs up to 16 KiB, level 11 gives about the output of level 10,
    /// and levels 13 to 15 all give the same output.
    /// Levels 13 to 15 for inputs over 256 KiB all give the same output, up
    /// to 2% larger than libzstd's level 15 in a quarter to a third of its time.
    /// It serves frames with a dictionary too (not a prefix), for inputs up
    /// to 16 KiB at level 16 as well with a dictionary of 16 to 128 KiB.
    /// The first frame that isn't much larger than the dictionary makes
    /// the dictionary's tables, which take 8 to 16 times its size in memory
    /// (up to 32 times from level 12 on for small inputs; at most 10 MiB) and,
    /// with `std`, are shared by all users of an [`EncoderDictionary`].
    ///
    /// The second, without a dictionary, is for the `fast` strategy with raw literals
    /// (negative levels, or [`LiteralCompression::Disabled`]):
    /// matches of 8 bytes or more only, a search that steps
    /// over unmatched data faster, the predefined sequence tables, a raw
    /// block when the matches cover little, and Huffman-coded literals in
    /// blocks over 32 KiB that are almost all literals and compressible
    /// (text, for example). Such a level compresses
    /// about 2.2 to 4.8 times as fast, to output 4 to 30% larger: it is a
    /// different speed for ratio trade-off, so compare at equal ratio. Other
    /// levels and parameters are unchanged (and stay byte-identical).
    ///
    /// ```
    /// let data = b"repeat, repeat, repeat, repeat, repeat, repeat".repeat(100);
    /// let mut c = zstd_native::Compressor::new(-1);
    /// // The default: libzstd's bytes.
    /// assert_eq!(c.compress(&data)?, zstd_native::compress(&data, -1)?);
    ///
    /// c.set_libzstd_identical(false);
    /// let a = c.compress(&data)?;
    /// // Any zstd decoder reads it (libzstd, the `zstd` CLI, this crate).
    /// assert_eq!(zstd_native::decompress(&a)?, data);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_libzstd_identical(&mut self, identical: bool) {
        self.params.native = !identical;
    }

    /// Ends each frame with a content checksum (libzstd's
    /// `ZSTD_c_checksumFlag`; off by default): the low 32 bits of the
    /// XXH64 of the frame's content, which decoders verify. It costs 4
    /// bytes per frame and the time to hash the input.
    ///
    /// ```
    /// let mut c = zstd_native::Compressor::new(3);
    /// c.set_checksum(true);
    /// let a = c.compress(b"checked, checked, checked")?;
    /// assert_eq!(zstd_native::decompress(&a)?, b"checked, checked, checked");
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_checksum(&mut self, on: bool) {
        self.fparams.checksum = on;
    }

    /// Writes the content size into the frame header (libzstd's
    /// `ZSTD_c_contentSizeFlag`; on by default). Off, the header leaves it
    /// out (decoders then cannot tell the size before decoding); the
    /// compressed blocks are the same.
    pub fn set_content_size_flag(&mut self, on: bool) {
        self.fparams.content_size = on;
    }

    /// Writes the dictionary's ID into the frame header, when a
    /// dictionary with an ID is used (libzstd's `ZSTD_c_dictIDFlag`; on by
    /// default). Off, the header leaves it out (decoders then cannot check
    /// that they have the right dictionary); the compressed blocks are the
    /// same.
    pub fn set_dict_id_flag(&mut self, on: bool) {
        self.fparams.dict_id = on;
    }

    /// Leaves out the 4-byte magic number at the start of the frame
    /// (libzstd's `ZSTD_f_zstd1_magicless` format; off by default), for
    /// many small frames where something else tells that they are zstd.
    /// Decoders must be told: see
    /// [`Decompressor::set_magicless`](crate::Decompressor::set_magicless).
    ///
    /// ```
    /// let mut c = zstd_native::Compressor::new(3);
    /// let normal = c.compress(b"a small message")?;
    /// c.set_magicless(true);
    /// let short = c.compress(b"a small message")?;
    /// assert_eq!(short, normal[4..]);
    ///
    /// let mut d = zstd_native::Decompressor::new();
    /// d.set_magicless(true);
    /// assert_eq!(d.decompress(&short)?, b"a small message");
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    pub fn set_magicless(&mut self, on: bool) {
        self.fparams.magicless = on;
    }

    /// Compresses with `n` worker threads (libzstd's `ZSTD_c_nbWorkers`; at
    /// most 256, 64 on 32-bit targets); 0, the default, compresses in the
    /// calling thread. The output is byte-identical to libzstd's
    /// `ZSTD_compress2` with the same worker count (a different count
    /// changes it, see below).
    ///
    /// As in libzstd, inputs of at most 512 KiB are still compressed in the
    /// calling thread; larger ones are cut into jobs (by default `4 <<
    /// windowLog` bytes, at least 1 MiB: 8 MiB at level 3, 32 MiB at level
    /// 19), each compressed by a worker starting from the end of the
    /// previous one, so a frame needs several jobs to use several workers.
    /// Multithreaded output differs from single-threaded output, and
    /// compresses slightly less well.
    ///
    /// The threads are started at the first frame that uses them and kept
    /// until the compressor is dropped (or the count changes). Memory: per
    /// worker, a compressor's tables for the level; per job in flight (at
    /// most the smallest power of 2 above the worker count plus 2), its
    /// input and output.
    ///
    /// On 32-bit targets, large jobs and many workers can need more memory
    /// than the address space has: libzstd's round buffer of the input is
    /// `workers + 3` jobs (`+ 2` without overlap; at least the window plus
    /// the slack jobs with long distance matching), so with level 22's
    /// 256 MiB jobs (the largest there) it reaches 2 GiB from 5 workers on.
    /// Compressing a frame then fails with
    /// [`Error::MemoryAllocation`](crate::Error::MemoryAllocation), as
    /// libzstd fails to allocate it (`memory_allocation`).
    #[cfg(feature = "std")]
    pub fn set_workers(&mut self, n: u32) {
        self.mt_params.set_workers(n);
    }

    /// The worker thread count (see [`set_workers`](Self::set_workers)).
    #[cfg(feature = "std")]
    pub fn workers(&self) -> u32 {
        self.mt_params.workers
    }

    /// Sets the job size of multithreaded compression in bytes (libzstd's
    /// `ZSTD_c_jobSize`): how much input each worker compresses at a time.
    /// 0, the default, is automatic (see [`set_workers`](Self::set_workers));
    /// other sizes are raised to 512 KiB or lowered to 1 GiB (256 MiB on
    /// 32-bit targets), as in libzstd. Smaller jobs spread a frame over more
    /// workers and take less memory, and compress a little less well. The
    /// size changes the output, which stays byte-identical to libzstd's with
    /// the same settings. Without workers it does nothing.
    ///
    /// ```
    /// let data = b"frames over 512 KiB are cut into jobs, ".repeat(100);
    /// let mut c = zstd_native::Compressor::new(3);
    /// c.set_workers(4);
    /// c.set_job_size(1 << 20); // level 3's default is 8 MiB
    /// c.set_overlap_log(9); // each job starts with a whole window
    /// let frame = c.compress(&data)?;
    /// assert_eq!(zstd_native::decompress(&frame)?, data);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    #[cfg(feature = "std")]
    pub fn set_job_size(&mut self, size: usize) {
        self.mt_params.set_job_size(size);
    }

    /// Sets how much of the previous job's input a job of multithreaded
    /// compression can refer to (libzstd's `ZSTD_c_overlapLog`): 9 is a whole
    /// window, each step below halves it, and 1 is none. More overlap
    /// compresses better and takes longer. 0, the default, is automatic: 6 to
    /// 9 depending on the strategy. With long distance matching, it is a
    /// fraction of the job size instead of the window if that is smaller.
    /// Larger values are lowered to 9, as in libzstd. Without workers it does
    /// nothing.
    #[cfg(feature = "std")]
    pub fn set_overlap_log(&mut self, log: u32) {
        self.mt_params.set_overlap_log(log);
    }

    /// Sets whether multithreaded compression ends its jobs where the content
    /// says so (libzstd's `ZSTD_c_rsyncable`; the CLI's `--rsyncable`), instead
    /// of every [job size](Self::set_job_size) bytes. After a local change of
    /// the input, the compressed data is then soon the same as before, so that
    /// `rsync` and deduplicating storage transfer or store little of it. Jobs
    /// are half the job size on average, at least 128 KiB. Off by default;
    /// without [workers](Self::set_workers) it does nothing.
    ///
    /// ```
    /// let data = b"files over 512 KiB are compressed in jobs, ".repeat(100);
    /// let mut c = zstd_native::Compressor::new(3);
    /// c.set_workers(2);
    /// c.set_rsyncable(true);
    /// let frame = c.compress(&data)?;
    /// assert_eq!(zstd_native::decompress(&frame)?, data);
    /// # Ok::<(), zstd_native::Error>(())
    /// ```
    #[cfg(feature = "std")]
    pub fn set_rsyncable(&mut self, on: bool) {
        self.mt_params.rsyncable = on;
    }

    /// `ZSTD_compress2` with workers: the multithreaded path for `src`, if
    /// it is taken; the output written into `dst` (or a new vector if
    /// `None`).
    #[cfg(feature = "std")]
    fn compress_mt(
        &mut self,
        src: &[u8],
        dst: Option<&mut [u8]>,
    ) -> Option<crate::error::Result<(alloc::vec::Vec<u8>, usize)>> {
        let pledged = Some(src.len() as u64);
        if !self.mt_params.applies(pledged) {
            return None;
        }
        Some((|| {
            let (cd, level) = self.dict.for_frame(self.level, &self.params)?;
            let cp = cdict::frame_cparams(level, cd.as_deref(), pledged, &self.params)?;
            let ldm = self.params.ldm_enabled(&cp);
            let fp = self.frame_params();
            let m = self
                .mt
                .get_or_insert_with(|| alloc::boxed::Box::new(mt::MtCtx::new()));
            m.init_frame(&self.mt_params, cp, ldm, cd, pledged, fp)?;
            match dst {
                Some(d) => {
                    let p = m.compress(src, d, EndOp::End)?;
                    if p.remaining != 0 {
                        m.abandon();
                        return Err(crate::Error::OutputTooSmall);
                    }
                    Ok((alloc::vec::Vec::new(), p.written))
                }
                None => {
                    let mut v = alloc::vec::Vec::with_capacity(compress_bound(src.len()));
                    m.compress_end_to_vec(src, &mut v)?;
                    let n = v.len();
                    Ok((v, n))
                }
            }
        })())
    }

    /// A compressor for `level` with the dictionary `dict` (see
    /// [`set_dictionary`](Self::set_dictionary)).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidDictionary`](crate::Error::InvalidDictionary) if a
    /// zstd-format dictionary is corrupt.
    pub fn with_dictionary(level: i32, dict: &[u8]) -> crate::error::Result<Self> {
        let mut c = Self::new(level);
        c.set_dictionary(dict)?;
        Ok(c)
    }

    /// A compressor with a prepared dictionary, at its level (see
    /// [`set_prepared_dictionary`](Self::set_prepared_dictionary)).
    pub fn with_prepared_dictionary(dict: &EncoderDictionary) -> Self {
        let mut c = Self::new(dict.level());
        c.set_prepared_dictionary(dict);
        c
    }

    /// Changes the level for the next frames. With a prepared dictionary,
    /// frames take the dictionary's level instead; a dictionary given to
    /// [`set_dictionary`](Self::set_dictionary) is indexed at the level of
    /// the first frame that uses it (as in libzstd).
    pub fn set_level(&mut self, level: i32) {
        self.level = level;
    }

    /// Uses `dict` for the next frames (libzstd's
    /// `ZSTD_CCtx_loadDictionary`), replacing any dictionary; an empty
    /// `dict` removes it. Zstd-format dictionaries (starting with the
    /// magic number `0xEC30A437`) and raw content are both accepted, see
    /// [`EncoderDictionary`]. The dictionary is indexed for the level of the
    /// next frame, then kept.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidDictionary`](crate::Error::InvalidDictionary) if a
    /// zstd-format dictionary is corrupt; the compressor then has no
    /// dictionary.
    pub fn set_dictionary(&mut self, dict: &[u8]) -> crate::error::Result<()> {
        self.dict = cdict::DictSlot::None;
        self.dict = cdict::DictSlot::local(dict)?;
        Ok(())
    }

    /// Uses the prepared `dict` for the next frames, at its level (libzstd's
    /// `ZSTD_CCtx_refCDict`), replacing any dictionary.
    pub fn set_prepared_dictionary(&mut self, dict: &EncoderDictionary) {
        self.dict = cdict::DictSlot::Prepared(dict.inner.clone());
    }

    /// Compresses the next frame, and only that one, against `prefix`
    /// (libzstd's `ZSTD_CCtx_refPrefix`), replacing any dictionary; an
    /// empty one removes it. See [`Prefix`](crate::Prefix) for an example
    /// and for the settings large files need.
    ///
    /// The frame uses the prefix up even if it fails, for example with
    /// [`Error::OutputTooSmall`](crate::Error::OutputTooSmall).
    pub fn set_prefix(&mut self, prefix: &crate::Prefix) {
        self.dict = cdict::DictSlot::prefix(prefix);
    }

    /// Removes the dictionary or prefix.
    pub fn clear_dictionary(&mut self) {
        self.dict = cdict::DictSlot::None;
    }

    /// Compresses `src` as one frame (see [`compress`]).
    ///
    /// # Errors
    ///
    /// As [`compress`].
    pub fn compress(&mut self, src: &[u8]) -> crate::error::Result<alloc::vec::Vec<u8>> {
        #[cfg(feature = "std")]
        if let Some(r) = self.compress_mt(src, None) {
            return r.map(|(v, _)| v);
        }
        if !matches!(self.dict, cdict::DictSlot::None) || !self.params.is_default() {
            let fp = self.frame_params();
            return compress::compress_dict_with(
                &mut self.inner,
                &mut self.dict,
                src,
                self.level,
                false,
                fp,
                &self.params,
            );
        }
        compress::compress_with(&mut self.inner, src, self.level, false, self.fparams)
    }

    /// Compresses `src` as one frame into `dst` (see [`compress_to_slice`]).
    ///
    /// # Errors
    ///
    /// As [`compress_to_slice`].
    pub fn compress_to_slice(&mut self, src: &[u8], dst: &mut [u8]) -> crate::error::Result<usize> {
        #[cfg(feature = "std")]
        if let Some(r) = self.compress_mt(src, Some(&mut *dst)) {
            return r.map(|(_, n)| n);
        }
        if !matches!(self.dict, cdict::DictSlot::None) || !self.params.is_default() {
            let fp = self.frame_params();
            return compress::compress_dict_to_slice_with(
                &mut self.inner,
                &mut self.dict,
                src,
                dst,
                self.level,
                false,
                fp,
                &self.params,
            );
        }
        compress::compress_to_slice_with(&mut self.inner, src, dst, self.level, false, self.fparams)
    }
}
