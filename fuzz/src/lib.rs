//! Shared by the fuzz targets: structure-aware parameters (`arbitrary`),
//! the C libzstd oracle, dictionaries.
//!
//! The targets never panic on libzstd's errors: an input libzstd rejects
//! (a corrupt dictionary, an impossible parameter) is just uninteresting.
//! They panic on zstd-native panics (caught by the fuzzer as crashes), on
//! output that differs from libzstd's, and on zstd-native accepting what
//! libzstd rejects.

use std::borrow::Cow;
use std::ptr::NonNull;
use std::sync::LazyLock;

use arbitrary::Arbitrary;
use zstd::zstd_safe::zstd_sys::{
    self, ZSTD_CCtx, ZSTD_CDict, ZSTD_EndDirective, ZSTD_inBuffer, ZSTD_outBuffer,
};
use zstd::zstd_safe::{
    CDict, CParameter, DCtx, DDict, DParameter, FrameFormat, InBuffer, OutBuffer,
};
use zstd_native::EndOp;

/// Output cap when decoding arbitrary bytes: an RLE block expands 3 bytes
/// to 128 KiB, so a 64 KiB input can legitimately mean gigabytes.
pub const OUT_CAP: usize = 8 << 20;

/// `ZSTD_decompressBound`: `None` on an error. (The `zstd-safe` wrapper also
/// takes the largest sizes, from 2^64 - 120 on, for error codes.)
pub fn c_decompress_bound(data: &[u8]) -> Option<u64> {
    // SAFETY: a valid buffer of the length given.
    let n = unsafe { zstd_sys::ZSTD_decompressBound(data.as_ptr().cast(), data.len()) };
    (n != u64::MAX - 1).then_some(n) // ZSTD_CONTENTSIZE_ERROR
}

/// Longest dictionary taken from the fuzz input.
pub const DICT_MAX: usize = 4 << 10;

/// Deterministic xorshift generator.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

/// Synthetic log-like samples: what the trained dictionary is good for.
pub fn samples(seed: u64, n: usize) -> Vec<Vec<u8>> {
    let mut r = Rng::new(seed);
    let words = [
        "GET",
        "POST",
        "/api/v1/users",
        "/api/v1/orders",
        "/static/app.js",
        "/health",
        "200",
        "404",
        "500",
        "Mozilla/5.0",
        "curl/8.5.0",
        "ms",
        "id",
        "name",
        "tags",
        "value",
        "true",
        "false",
        "null",
        "error",
        "warning",
        "info",
    ];
    (0..n)
        .map(|_| {
            let mut s = String::new();
            for _ in 0..8 + r.below(40) {
                s.push_str(words[r.below(words.len() as u64) as usize]);
                s.push(if r.below(3) == 0 { '\n' } else { ' ' });
                if r.below(4) == 0 {
                    s.push_str(&r.below(100_000).to_string());
                }
            }
            s.into_bytes()
        })
        .collect()
}

/// A dictionary trained with `ZDICT_trainFromBuffer` (zstd-format, ~8 KiB).
pub fn trained_dict() -> &'static [u8] {
    static DICT: LazyLock<Vec<u8>> =
        LazyLock::new(|| zstd::dict::from_samples(&samples(1, 400), 8 << 10).expect("ZDICT"));
    &DICT
}

/// Where a dictionary comes from.
#[derive(Arbitrary, Debug, Clone)]
pub enum DictSpec {
    None,
    /// Bytes from the fuzz input (raw content, or a zstd dictionary when
    /// they start with the magic number: both libraries must then agree).
    Bytes(Vec<u8>),
    /// The trained dictionary.
    Trained,
    /// The trained dictionary with bytes overwritten: the loaders' checks.
    Mutated(Vec<(u16, u8)>),
}

impl DictSpec {
    /// The dictionary bytes, if any.
    pub fn bytes(&self) -> Option<Cow<'_, [u8]>> {
        match self {
            DictSpec::None => None,
            DictSpec::Bytes(b) => Some(Cow::Borrowed(&b[..b.len().min(DICT_MAX)])),
            DictSpec::Trained => Some(Cow::Borrowed(trained_dict())),
            DictSpec::Mutated(edits) => {
                let mut d = trained_dict().to_vec();
                for &(pos, v) in edits.iter().take(8) {
                    let p = pos as usize % d.len();
                    d[p] = v;
                }
                Some(Cow::Owned(d))
            }
        }
    }
}

/// `n` as a compression level, -7 to 22.
pub fn level_from(n: u8) -> i32 {
    (n % 30) as i32 - 7
}

/// `n` as a window log override: 0 (the level's) or 10 to 23 (small enough
/// to keep every iteration's memory small).
pub fn window_log_from(n: u8) -> u32 {
    match n % 15 {
        0 => 0,
        k => 9 + k as u32,
    }
}

/// A chunk size list from the fuzz input: never empty, never zero.
pub fn chunk_sizes(v: &[u16]) -> Vec<usize> {
    let mut out: Vec<usize> = v.iter().take(32).map(|&n| n.max(1) as usize).collect();
    if out.is_empty() {
        out.push(4096);
    }
    out
}

pub fn directive(op: EndOp) -> ZSTD_EndDirective {
    match op {
        EndOp::Continue => ZSTD_EndDirective::ZSTD_e_continue,
        EndOp::Flush => ZSTD_EndDirective::ZSTD_e_flush,
        EndOp::End => ZSTD_EndDirective::ZSTD_e_end,
    }
}

pub fn c_error(code: usize) -> &'static str {
    zstd::zstd_safe::get_error_name(code)
}

/// A libzstd decompression context for frames with or without magic
/// numbers (`ZSTD_d_format`).
pub fn c_dctx(magicless: bool) -> DCtx<'static> {
    let mut d = DCtx::create();
    if magicless {
        d.set_parameter(DParameter::Format(FrameFormat::Magicless))
            .expect("ZSTD_d_format");
    }
    d
}

/// One-shot libzstd decompression (`ZSTD_decompressDCtx`) into at most
/// `cap` bytes, with an optional dictionary: `Ok(bytes)`, or the error
/// name.
pub fn c_decompress(src: &[u8], cap: usize, dict: Option<&[u8]>) -> Result<Vec<u8>, &'static str> {
    c_decompress_with(c_dctx(false), src, cap, dict)
}

/// As [`c_decompress`], with the parameters of `d`.
pub fn c_decompress_with(
    mut d: DCtx,
    src: &[u8],
    cap: usize,
    dict: Option<&[u8]>,
) -> Result<Vec<u8>, &'static str> {
    if let Some(dict) = dict {
        d.load_dictionary(dict).map_err(c_error)?;
    }
    let mut out = Vec::with_capacity(cap);
    d.decompress(&mut out, src).map_err(c_error)?;
    Ok(out)
}

/// As [`c_decompress_with`], with `prefix` as raw content for every frame
/// (`ZSTD_DCtx_refPrefix`).
pub fn c_decompress_prefix(
    d: DCtx<'static>,
    src: &[u8],
    cap: usize,
    prefix: &[u8],
) -> Result<Vec<u8>, &'static str> {
    // (a shorter lifetime, for the prefix)
    let mut d: DCtx<'_> = d;
    d.ref_prefix(prefix).map_err(c_error)?;
    let mut out = Vec::with_capacity(cap);
    d.decompress(&mut out, src).map_err(c_error)?;
    Ok(out)
}

/// What a streaming decode did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamResult {
    pub output: Vec<u8>,
    /// All input was consumed and the decoder is between frames.
    pub complete: bool,
    /// The error name, if the decoder rejected the input.
    pub error: Option<String>,
    /// Stopped because the output reached the cap (inconclusive).
    pub capped: bool,
}

/// libzstd's streaming decoder (`ZSTD_decompressStream`) fed `input` in
/// `in_sizes` pieces, with `out_sizes` output buffers, cycling through
/// both lists.
pub fn c_stream_decode(
    input: &[u8],
    in_sizes: &[usize],
    out_sizes: &[usize],
    dict: Option<&[u8]>,
    window_log_max: u32,
    cap: usize,
) -> StreamResult {
    let mut d = DCtx::create();
    if window_log_max != 0 {
        d.set_parameter(DParameter::WindowLogMax(window_log_max))
            .expect("ZSTD_d_windowLogMax");
    }
    if let Some(dict) = dict
        && let Err(e) = d.load_dictionary(dict)
    {
        return StreamResult {
            output: Vec::new(),
            complete: false,
            error: Some(format!("load_dictionary: {}", c_error(e))),
            capped: false,
        };
    }
    c_stream_decode_with(d, input, in_sizes, out_sizes, cap)
}

/// As [`c_stream_decode`], with the parameters and dictionaries of `d`.
pub fn c_stream_decode_with(
    mut d: DCtx,
    input: &[u8],
    in_sizes: &[usize],
    out_sizes: &[usize],
    cap: usize,
) -> StreamResult {
    let mut res = StreamResult {
        output: Vec::new(),
        complete: false,
        error: None,
        capped: false,
    };
    let mut buf = vec![0u8; *out_sizes.iter().max().unwrap()];
    let mut pos = 0;
    let mut i = 0;
    // 0 once a frame is fully decoded and flushed (libzstd's return value).
    let mut last_code = 1;
    // Every piece, then empty calls until no output is pending.
    loop {
        let n = in_sizes[i % in_sizes.len()].min(input.len() - pos);
        let mut inb = InBuffer::around(&input[pos..pos + n]);
        loop {
            let o = out_sizes[i % out_sizes.len()];
            i += 1;
            let before = inb.pos();
            let mut outb = OutBuffer::around(&mut buf[..o]);
            match d.decompress_stream(&mut outb, &mut inb) {
                Ok(code) => {
                    let w = outb.pos();
                    if n != 0 || w != 0 {
                        last_code = code;
                    }
                    res.output.extend_from_slice(&buf[..w]);
                    if res.output.len() >= cap {
                        res.capped = true;
                        return res;
                    }
                    if inb.pos() == n && (n != 0 || w == 0) {
                        break;
                    }
                    assert!(
                        w != 0 || inb.pos() != before,
                        "libzstd made no progress on {} input bytes",
                        n - before
                    );
                }
                Err(e) => {
                    res.error = Some(c_error(e).to_string());
                    return res;
                }
            }
        }
        pos += n;
        if n == 0 {
            break;
        }
    }
    res.complete = last_code == 0;
    res
}

/// A dictionary for the encoders.
#[derive(Arbitrary, Debug, Clone)]
pub enum EncDict {
    None,
    /// `ZSTD_CCtx_loadDictionary`
    Loaded(DictSpec),
    /// `ZSTD_createCDict(dict, level)` + `ZSTD_CCtx_refCDict`
    Prepared(DictSpec),
    /// `ZSTD_CCtx_refPrefix`, for the first frame
    Prefix(DictSpec),
}

impl EncDict {
    pub fn spec(&self) -> Option<&DictSpec> {
        match self {
            EncDict::None => None,
            EncDict::Loaded(s) | EncDict::Prepared(s) | EncDict::Prefix(s) => Some(s),
        }
    }
}

/// Compression parameters both encoders take (`ZSTD_CCtx_setParameter`).
#[derive(Arbitrary, Debug, Clone)]
pub struct EncParams {
    pub level_n: u8,
    pub window_log_n: u8,
    pub ldm: bool,
    pub workers_n: u8,
    pub job_size_n: u8,
    pub overlap_log_n: u8,
    /// Frame parameters: bit 0 the checksum, bit 1 no content size, bit 2
    /// no dictionary ID.
    pub frame_flags_n: u8,
    pub dict: EncDict,
    /// The advanced compression parameters (`ZSTD_c_strategy` ...
    /// `ZSTD_c_literalCompressionMode`), after the dictionary so that older
    /// corpus entries keep their meaning.
    pub cparams: CParamsN,
    pub extra: ExtraN,
}

/// Raw bytes for [`EncParams::extra`]: the frame format, `ZSTD_c_rsyncable`
/// and the long distance matching parameters.
#[derive(Arbitrary, Debug, Clone, Default)]
pub struct ExtraN {
    /// Bit 0 `ZSTD_c_rsyncable`, bit 1 no magic number.
    pub flags_n: u8,
    pub ldm_hash_log_n: u8,
    pub ldm_min_match_n: u16,
    pub ldm_bucket_size_log_n: u8,
    pub ldm_hash_rate_log_n: u8,
}

impl ExtraN {
    /// `ZSTD_c_rsyncable`
    pub fn rsyncable(&self) -> bool {
        self.flags_n & 1 != 0
    }
    /// `ZSTD_c_format`: `ZSTD_f_zstd1_magicless`
    pub fn magicless(&self) -> bool {
        self.flags_n & 2 != 0
    }
    /// `ZSTD_c_ldmHashLog`, up to 20 (bigger tables only cost time).
    pub fn ldm_hash_log(&self) -> u32 {
        param_from(self.ldm_hash_log_n.into(), 6, 20)
    }
    /// `ZSTD_c_ldmMinMatch`: mostly short, or up to its maximum.
    pub fn ldm_min_match(&self) -> u32 {
        let n = u32::from(self.ldm_min_match_n);
        param_from(n >> 1, 4, if n & 1 == 0 { 100 } else { 4096 })
    }
    /// `ZSTD_c_ldmBucketSizeLog`
    pub fn ldm_bucket_size_log(&self) -> u32 {
        param_from(self.ldm_bucket_size_log_n.into(), 1, 8)
    }
    /// `ZSTD_c_ldmHashRateLog`: mostly low (higher ones rarely look for a
    /// match), or up to its maximum on 64-bit targets.
    pub fn ldm_hash_rate_log(&self) -> u32 {
        let n = u32::from(self.ldm_hash_rate_log_n);
        param_from(n >> 1, 1, if n & 1 == 0 { 7 } else { 25 })
    }

    /// Sets the parameters on a stream encoder (before its first frame).
    pub fn apply_stream(&self, e: &mut zstd_native::StreamEncoder) {
        e.set_rsyncable(self.rsyncable()).unwrap();
        e.set_magicless(self.magicless()).unwrap();
        e.set_ldm_hash_log(self.ldm_hash_log()).unwrap();
        e.set_ldm_min_match(self.ldm_min_match()).unwrap();
        e.set_ldm_bucket_size_log(self.ldm_bucket_size_log())
            .unwrap();
        e.set_ldm_hash_rate_log(self.ldm_hash_rate_log()).unwrap();
    }

    /// Sets the parameters on a one-shot compressor.
    pub fn apply(&self, c: &mut zstd_native::Compressor) {
        c.set_rsyncable(self.rsyncable());
        c.set_magicless(self.magicless());
        c.set_ldm_hash_log(self.ldm_hash_log()).unwrap();
        c.set_ldm_min_match(self.ldm_min_match()).unwrap();
        c.set_ldm_bucket_size_log(self.ldm_bucket_size_log())
            .unwrap();
        c.set_ldm_hash_rate_log(self.ldm_hash_rate_log()).unwrap();
    }
}

/// Bytes after which `ZSTD_c_rsyncable` ends a job of up to 1 MiB
/// (`RSYNC_LENGTH` of them; the hash of `zstd_compress_internal.h` has the
/// low 20 bits set). In other data that happens about once per MiB, so
/// fuzzing alone doesn't get there.
pub fn sync_window() -> &'static [u8; 32] {
    static WINDOW: LazyLock<[u8; 32]> = LazyLock::new(|| {
        const MASK: u64 = (1 << 20) - 1;
        let mut r = Rng::new(178);
        loop {
            let mut w = [0u8; 32];
            for b in w.as_chunks_mut::<8>().0 {
                *b = r.next_u64().to_le_bytes();
            }
            let hash = w.iter().fold(0u64, |h, &b| {
                h.wrapping_mul(0xCF1B_BCDC_B7A5_6463)
                    .wrapping_add(u64::from(b) + 10)
            });
            if hash & MASK == MASK {
                return w;
            }
        }
    });
    &WINDOW
}

/// What to compress. (`arbitrary` gives zeros and `false` once an input
/// has no bytes left, so those must be useful values.)
#[derive(Arbitrary, Debug, Clone)]
pub enum Content {
    /// The input's data.
    Data,
    /// At least 140 KiB with [`sync_window`]s: `ZSTD_c_rsyncable` ends
    /// jobs of at least 128 KiB there.
    Synced {
        /// Repeats this noise, or the input's data if 0 and there is any.
        noise: u8,
        /// Distance from the window before, mostly around 128 KiB.
        windows: Vec<u16>,
        /// Doesn't end pieces of input at the windows' ends, and may tell
        /// the encoder the size. Then 530 KiB at least, slower: libzstd
        /// doesn't use workers for a known size up to 512 KiB.
        whole: bool,
    },
    /// The data, some noise, and copies of what came before (position,
    /// length, literals after it): long distance matches.
    Copies {
        noise: u8,
        copies: Vec<(u16, u16, u8)>,
    },
}

impl Content {
    /// `p` with what the content is for turned on, and no slow parser (it
    /// would get too little data).
    pub fn params(&self, p: &EncParams) -> EncParams {
        let mut p = p.clone();
        match self {
            Content::Data => return p,
            Content::Synced { .. } => {
                p.extra.flags_n |= 1;
                p.workers_n |= 1;
            }
            Content::Copies { .. } => p.ldm = true,
        }
        p.level_n %= 16;
        if p.cparams.strategy() >= 6 {
            p.cparams.strategy_n = 0;
        }
        p
    }

    /// The content, and where its sync windows end.
    pub fn build(&self, data: &[u8], cap: usize) -> (Vec<u8>, Vec<usize>) {
        const MIN_JOB: usize = 128 << 10;
        let mut ends = Vec::new();
        let noise = |n: u8, len: usize| {
            let mut r = Rng::new(n.into());
            (0..len).map(move |_| r.next_u64() as u8)
        };
        let mut v: Vec<u8> = data.to_vec();
        match self {
            Content::Data => {}
            Content::Synced {
                noise: n,
                windows,
                whole,
            } => {
                let least = if *whole { 530 << 10 } else { 140 << 10 };
                if *n != 0 || data.is_empty() {
                    v = noise(*n, cap.min(1000 * (1 + usize::from(*n)))).collect();
                }
                v = v.iter().copied().cycle().take(cap.min(800 << 10)).collect();
                let mut end = 0;
                for &w in windows.iter().take(6) {
                    let w = usize::from(w);
                    end += match w % 4 {
                        // the least that ends a job, one byte off, more
                        0 => MIN_JOB - 1 + (w >> 2) % 4,
                        1 => MIN_JOB - 40 + (w >> 2) % 80,
                        _ => 32 + w * 4,
                    };
                    if let Some(at) = v.get_mut(end - 32..end) {
                        at.copy_from_slice(sync_window());
                        ends.push(end);
                    }
                }
                v.truncate(ends.last().map_or(0, |e| e + 9000).max(least));
            }
            Content::Copies { noise: n, copies } => {
                v.extend(noise(*n, 100 * usize::from(*n)));
                for &(at, len, literals) in copies.iter().take(32) {
                    if !v.is_empty() {
                        let at = usize::from(at) * 4 % v.len();
                        let end = v.len().min(at + usize::from(len));
                        v.extend_from_within(at..end);
                    }
                    v.extend(noise(literals, usize::from(literals % 32)));
                    if v.len() > cap.min(200 << 10) {
                        break;
                    }
                }
            }
        }
        v.truncate(cap.max(data.len()));
        ends.retain(|&e| e <= v.len());
        (v, ends)
    }
}

/// `ops` (see [`script_from`]) with its first pieces ending at `ends`.
pub fn cut_at(ops: &mut Vec<(usize, EndOp, usize)>, ends: &[usize]) {
    let total: usize = ops.iter().map(|o| o.0).sum();
    let (_, last_op, out) = *ops.last().expect("an op");
    let mut v = Vec::new();
    let mut at = 0;
    for (i, &end) in ends.iter().enumerate() {
        // most pieces without a flush, which would end the job
        let (_, op, out) = ops[i % ops.len()];
        let op = if i % 4 == 3 { op } else { EndOp::Continue };
        v.push((end - at, op, out));
        at = end;
    }
    v.push((total - at, last_op, out));
    *ops = v;
}

/// Raw bytes for [`EncParams::cparams`]: each parameter is the level's a
/// third of the time.
#[derive(Arbitrary, Debug, Clone, Default)]
pub struct CParamsN {
    pub strategy_n: u8,
    pub hash_log_n: u8,
    pub chain_log_n: u8,
    pub search_log_n: u8,
    pub min_match_n: u8,
    pub target_length_n: u16,
    pub lit_n: u8,
}

/// 0 (the level's) a third of the time, else `lo..=hi`.
fn param_from(n: u32, lo: u32, hi: u32) -> u32 {
    if n.is_multiple_of(3) {
        0
    } else {
        lo + (n / 3) % (hi - lo + 1)
    }
}

impl CParamsN {
    /// `ZSTD_c_strategy`: 0 or 1 (fast) to 9 (btultra2).
    pub fn strategy(&self) -> u32 {
        param_from(self.strategy_n.into(), 1, 9)
    }
    /// `ZSTD_c_hashLog`, up to 20 (bigger tables only cost time).
    pub fn hash_log(&self) -> u32 {
        param_from(self.hash_log_n.into(), 6, 20)
    }
    /// `ZSTD_c_chainLog`, up to 20.
    pub fn chain_log(&self) -> u32 {
        param_from(self.chain_log_n.into(), 6, 20)
    }
    /// `ZSTD_c_searchLog`, up to 10.
    pub fn search_log(&self) -> u32 {
        param_from(self.search_log_n.into(), 1, 10)
    }
    /// `ZSTD_c_minMatch`
    pub fn min_match(&self) -> u32 {
        param_from(self.min_match_n.into(), 3, 7)
    }
    /// `ZSTD_c_targetLength`: 0, small values, or up to its maximum.
    pub fn target_length(&self) -> u32 {
        match self.target_length_n % 4 {
            0 => 0,
            1 => 1 + u32::from(self.target_length_n >> 2) % 16,
            2 => 1 + u32::from(self.target_length_n >> 2) % 1024,
            _ => 131072 >> ((self.target_length_n >> 2) % 8),
        }
    }
    /// `ZSTD_c_literalCompressionMode`: 0 auto, 1 enable, 2 disable.
    pub fn lit(&self) -> u32 {
        u32::from(self.lit_n % 3)
    }

    fn native_strategy(&self) -> Option<zstd_native::Strategy> {
        use zstd_native::Strategy::*;
        let all = [
            Fast, DFast, Greedy, Lazy, Lazy2, BtLazy2, BtOpt, BtUltra, BtUltra2,
        ];
        (self.strategy() != 0).then(|| all[self.strategy() as usize - 1])
    }

    fn native_lit(&self) -> zstd_native::LiteralCompression {
        use zstd_native::LiteralCompression::*;
        [Auto, Enabled, Disabled][self.lit() as usize]
    }

    /// Sets the parameters on a stream encoder (before its first frame).
    pub fn apply_stream(&self, e: &mut zstd_native::StreamEncoder) {
        e.set_strategy(self.native_strategy()).unwrap();
        e.set_hash_log(self.hash_log()).unwrap();
        e.set_chain_log(self.chain_log()).unwrap();
        e.set_search_log(self.search_log()).unwrap();
        e.set_min_match(self.min_match()).unwrap();
        e.set_target_length(self.target_length()).unwrap();
        e.set_literal_compression(self.native_lit()).unwrap();
    }

    /// Sets the parameters on a one-shot compressor.
    pub fn apply(&self, c: &mut zstd_native::Compressor) {
        c.set_strategy(self.native_strategy());
        c.set_hash_log(self.hash_log()).unwrap();
        c.set_chain_log(self.chain_log()).unwrap();
        c.set_search_log(self.search_log()).unwrap();
        c.set_min_match(self.min_match()).unwrap();
        c.set_target_length(self.target_length()).unwrap();
        c.set_literal_compression(self.native_lit());
    }
}

impl EncParams {
    pub fn level(&self) -> i32 {
        level_from(self.level_n)
    }
    /// The window log override; never the level's own for long distance
    /// matching or levels 20-22 with an unknown size (a 128 MiB input ring
    /// per iteration).
    pub fn window_log(&self) -> u32 {
        match window_log_from(self.window_log_n) {
            0 if self.ldm || self.level() >= 20 => 20,
            w => w,
        }
    }
    /// `ZSTD_c_enableLongDistanceMatching`
    pub fn long_distance_matching(&self) -> zstd_native::LongDistanceMatching {
        if self.ldm {
            zstd_native::LongDistanceMatching::Enabled
        } else {
            zstd_native::LongDistanceMatching::Auto
        }
    }
    pub fn workers(&self) -> u32 {
        (self.workers_n % 4) as u32
    }
    /// `ZSTD_c_jobSize`: automatic, or the smallest allowed. Never
    /// automatic with long distance matching and workers: libzstd then
    /// sizes jobs by the chain log (512 MiB at level 22) and allocates
    /// `(workers + 3) * jobSize` for its round buffer.
    pub fn job_size(&self) -> usize {
        match self.job_size_n % 3 {
            0 if self.ldm && self.workers() > 0 => 1 << 20,
            0 => 0,
            1 => 512 << 10,
            _ => 1 << 20,
        }
    }
    pub fn overlap_log(&self) -> u32 {
        (self.overlap_log_n % 10) as u32
    }
    /// `ZSTD_c_checksumFlag`
    pub fn checksum(&self) -> bool {
        self.frame_flags_n & 1 != 0
    }
    /// `ZSTD_c_contentSizeFlag`
    pub fn content_size(&self) -> bool {
        self.frame_flags_n & 2 == 0
    }
    /// `ZSTD_c_dictIDFlag`
    pub fn dict_id(&self) -> bool {
        self.frame_flags_n & 4 == 0
    }

    /// Longest input for the level and strategy (the optimal parser and
    /// the binary trees are slow).
    pub fn data_cap(&self) -> usize {
        if self.level() >= 16 || self.cparams.strategy() >= 6 {
            48 << 10
        } else {
            256 << 10
        }
    }
}

/// Whether libzstd accepts the dictionary `p` asks for. A loaded
/// dictionary (`ZSTD_CCtx_loadDictionary`) is only parsed when the first
/// frame starts, with `ZSTD_createCDict_advanced2`, and a corrupt one is
/// then reported as a memory allocation error; so the check is
/// `ZSTD_createCDict` for both kinds.
pub fn c_accepts_dict(p: &EncParams) -> bool {
    if let EncDict::Prefix(_) = p.dict {
        return true; // raw content
    }
    match p.dict.spec().and_then(|s| s.bytes()) {
        Some(d) => CDict::try_create(&d, p.level()).is_some(),
        None => true,
    }
}

/// A libzstd compression context driven through `zstd_sys` directly: the
/// oracle. zstd-safe (since 8.3) keeps its own account of the frames of a
/// context with worker threads, and answers some calls without reaching
/// libzstd (one that starts a frame with no input and `ZSTD_e_continue` or
/// `ZSTD_e_flush`): libzstd would start the frame there, with an unknown
/// size, and then writes a different frame. The oracle must be libzstd
/// itself.
pub struct RawCCtx {
    cctx: NonNull<ZSTD_CCtx>,
    /// The prepared dictionary it references (`ZSTD_CCtx_refCDict`), freed
    /// after the context.
    cdict: Option<NonNull<ZSTD_CDict>>,
    /// The prefix it references (`ZSTD_CCtx_refPrefix`).
    prefix: Vec<u8>,
}

impl Drop for RawCCtx {
    fn drop(&mut self) {
        // SAFETY: both were created by libzstd and are freed once; the
        // context (which waits for its workers) goes before the dictionary
        // it references.
        unsafe {
            zstd_sys::ZSTD_freeCCtx(self.cctx.as_ptr());
            if let Some(d) = self.cdict {
                zstd_sys::ZSTD_freeCDict(d.as_ptr());
            }
        }
    }
}

/// `Ok(code)` unless `code` is a libzstd error code.
fn c_result(code: usize) -> Result<usize, usize> {
    // SAFETY: a pure function of its argument.
    if unsafe { zstd_sys::ZSTD_isError(code) } != 0 {
        Err(code)
    } else {
        Ok(code)
    }
}

impl RawCCtx {
    /// `ZSTD_createCCtx`.
    pub fn create() -> Self {
        // SAFETY: no arguments; a null result (allocation failure) panics.
        let cctx = NonNull::new(unsafe { zstd_sys::ZSTD_createCCtx() }).expect("ZSTD_createCCtx");
        RawCCtx {
            cctx,
            cdict: None,
            prefix: Vec::new(),
        }
    }

    /// `ZSTD_CCtx_refPrefix` of a copy of `prefix`, once per context.
    pub fn ref_prefix(&mut self, prefix: &[u8]) -> Result<(), usize> {
        assert!(self.prefix.is_empty());
        self.prefix = prefix.to_vec();
        // SAFETY: a valid context, and a buffer that stays in place until
        // after the context is freed.
        c_result(unsafe {
            zstd_sys::ZSTD_CCtx_refPrefix(
                self.cctx.as_ptr(),
                self.prefix.as_ptr().cast(),
                self.prefix.len(),
            )
        })
        .map(drop)
    }

    /// `ZSTD_CCtx_setParameter`, for the parameters the targets use.
    pub fn set_parameter(&mut self, p: CParameter) -> Result<(), usize> {
        use zstd_sys::ZSTD_cParameter::*;
        let (param, value) = match p {
            CParameter::CompressionLevel(v) => (ZSTD_c_compressionLevel, v),
            CParameter::WindowLog(v) => (ZSTD_c_windowLog, v as i32),
            CParameter::EnableLongDistanceMatching(v) => {
                (ZSTD_c_enableLongDistanceMatching, v as i32)
            }
            CParameter::NbWorkers(v) => (ZSTD_c_nbWorkers, v as i32),
            CParameter::JobSize(v) => (ZSTD_c_jobSize, v as i32),
            CParameter::OverlapSizeLog(v) => (ZSTD_c_overlapLog, v as i32),
            CParameter::ChecksumFlag(v) => (ZSTD_c_checksumFlag, v as i32),
            CParameter::ContentSizeFlag(v) => (ZSTD_c_contentSizeFlag, v as i32),
            CParameter::DictIdFlag(v) => (ZSTD_c_dictIDFlag, v as i32),
            other => unimplemented!("RawCCtx::set_parameter({other:?})"),
        };
        // SAFETY: a valid context.
        c_result(unsafe { zstd_sys::ZSTD_CCtx_setParameter(self.cctx.as_ptr(), param, value) })
            .map(drop)
    }

    /// `ZSTD_CCtx_setParameter` for the advanced compression parameters
    /// (0 keeps the level's).
    pub fn set_cparams(&mut self, c: &CParamsN) -> Result<(), usize> {
        use zstd_sys::ZSTD_cParameter::*;
        for (param, value) in [
            (ZSTD_c_strategy, c.strategy()),
            (ZSTD_c_hashLog, c.hash_log()),
            (ZSTD_c_chainLog, c.chain_log()),
            (ZSTD_c_searchLog, c.search_log()),
            (ZSTD_c_minMatch, c.min_match()),
            (ZSTD_c_targetLength, c.target_length()),
            // ZSTD_c_literalCompressionMode
            (ZSTD_c_experimentalParam5, c.lit()),
        ] {
            // SAFETY: a valid context.
            c_result(unsafe {
                zstd_sys::ZSTD_CCtx_setParameter(self.cctx.as_ptr(), param, value as i32)
            })?;
        }
        Ok(())
    }

    /// `ZSTD_CCtx_setParameter` for [`ExtraN`].
    pub fn set_extra(&mut self, x: &ExtraN) -> Result<(), usize> {
        use zstd_sys::ZSTD_cParameter::*;
        for (param, value) in [
            // ZSTD_c_rsyncable
            (ZSTD_c_experimentalParam1, x.rsyncable().into()),
            // ZSTD_c_format
            (ZSTD_c_experimentalParam2, x.magicless().into()),
            (ZSTD_c_ldmHashLog, x.ldm_hash_log()),
            (ZSTD_c_ldmMinMatch, x.ldm_min_match()),
            (ZSTD_c_ldmBucketSizeLog, x.ldm_bucket_size_log()),
            (ZSTD_c_ldmHashRateLog, x.ldm_hash_rate_log()),
        ] {
            // SAFETY: a valid context.
            c_result(unsafe {
                zstd_sys::ZSTD_CCtx_setParameter(self.cctx.as_ptr(), param, value as i32)
            })?;
        }
        Ok(())
    }

    /// `ZSTD_CCtx_loadDictionary` (libzstd copies `dict`).
    pub fn load_dictionary(&mut self, dict: &[u8]) -> Result<(), usize> {
        // SAFETY: a valid context; `dict` is only read during the call.
        c_result(unsafe {
            zstd_sys::ZSTD_CCtx_loadDictionary(self.cctx.as_ptr(), dict.as_ptr().cast(), dict.len())
        })
        .map(drop)
    }

    /// `ZSTD_createCDict` of `dict` at `level`, referenced with
    /// `ZSTD_CCtx_refCDict` and owned by the context.
    pub fn ref_new_cdict(&mut self, dict: &[u8], level: i32) -> Result<(), usize> {
        // SAFETY: `ZSTD_createCDict` copies `dict`; null means rejected.
        let cdict = NonNull::new(unsafe {
            zstd_sys::ZSTD_createCDict(dict.as_ptr().cast(), dict.len(), level)
        })
        .expect("ZSTD_createCDict");
        // SAFETY: a valid context and dictionary, which `self` keeps alive
        // until after the context is freed.
        let res =
            c_result(unsafe { zstd_sys::ZSTD_CCtx_refCDict(self.cctx.as_ptr(), cdict.as_ptr()) });
        if let Some(old) = self.cdict.replace(cdict) {
            // SAFETY: the context no longer references the old dictionary.
            unsafe { zstd_sys::ZSTD_freeCDict(old.as_ptr()) };
        }
        res.map(drop)
    }

    /// `ZSTD_CCtx_setPledgedSrcSize`.
    pub fn set_pledged_src_size(&mut self, size: u64) -> Result<(), usize> {
        // SAFETY: a valid context.
        c_result(unsafe { zstd_sys::ZSTD_CCtx_setPledgedSrcSize(self.cctx.as_ptr(), size) })
            .map(drop)
    }

    /// `ZSTD_compress2` into the spare capacity of `dst`: the size written.
    pub fn compress2(&mut self, dst: &mut Vec<u8>, src: &[u8]) -> Result<usize, usize> {
        let spare = dst.spare_capacity_mut();
        // SAFETY: a valid context; libzstd writes at most `spare.len()`
        // bytes into `spare` and reads `src`.
        let n = c_result(unsafe {
            zstd_sys::ZSTD_compress2(
                self.cctx.as_ptr(),
                spare.as_mut_ptr().cast(),
                spare.len(),
                src.as_ptr().cast(),
                src.len(),
            )
        })?;
        // SAFETY: libzstd initialized the first `n` spare bytes.
        unsafe { dst.set_len(dst.len() + n) };
        Ok(n)
    }

    /// `ZSTD_compressStream2`: compresses from `src[*src_pos..]` into
    /// `dst[*dst_pos..]`, advancing both positions; libzstd's return value
    /// (a lower bound of what is left to flush).
    pub fn compress_stream2(
        &mut self,
        dst: &mut [u8],
        dst_pos: &mut usize,
        src: &[u8],
        src_pos: &mut usize,
        op: ZSTD_EndDirective,
    ) -> Result<usize, usize> {
        let mut output = ZSTD_outBuffer {
            dst: dst.as_mut_ptr().cast(),
            size: dst.len(),
            pos: *dst_pos,
        };
        let mut input = ZSTD_inBuffer {
            src: src.as_ptr().cast(),
            size: src.len(),
            pos: *src_pos,
        };
        // SAFETY: a valid context; the buffers describe `dst` and `src`,
        // which outlive the call.
        let res = c_result(unsafe {
            zstd_sys::ZSTD_compressStream2(self.cctx.as_ptr(), &mut output, &mut input, op)
        });
        *dst_pos = output.pos;
        *src_pos = input.pos;
        res
    }
}

/// A libzstd context with `p` applied; the dictionary must be accepted
/// (see [`c_accepts_dict`]).
pub fn c_context(p: &EncParams) -> RawCCtx {
    let mut c = RawCCtx::create();
    c.set_parameter(CParameter::CompressionLevel(p.level()))
        .unwrap();
    c.set_parameter(CParameter::WindowLog(p.window_log()))
        .unwrap();
    c.set_parameter(CParameter::EnableLongDistanceMatching(p.ldm))
        .unwrap();
    c.set_parameter(CParameter::NbWorkers(p.workers())).unwrap();
    c.set_parameter(CParameter::JobSize(p.job_size() as u32))
        .unwrap();
    c.set_parameter(CParameter::OverlapSizeLog(p.overlap_log()))
        .unwrap();
    c.set_parameter(CParameter::ChecksumFlag(p.checksum()))
        .unwrap();
    c.set_parameter(CParameter::ContentSizeFlag(p.content_size()))
        .unwrap();
    c.set_parameter(CParameter::DictIdFlag(p.dict_id()))
        .unwrap();
    c.set_cparams(&p.cparams).unwrap();
    c.set_extra(&p.extra).unwrap();
    match &p.dict {
        EncDict::None => {}
        EncDict::Loaded(s) => {
            if let Some(d) = s.bytes() {
                c.load_dictionary(&d).expect("ZSTD_CCtx_loadDictionary");
            }
        }
        EncDict::Prepared(s) => {
            if let Some(d) = s.bytes() {
                c.ref_new_cdict(&d, p.level()).expect("ZSTD_CCtx_refCDict");
            }
        }
        EncDict::Prefix(s) => {
            if let Some(d) = s.bytes() {
                c.ref_prefix(&d).expect("ZSTD_CCtx_refPrefix");
            }
        }
    }
    c
}

/// Whether libzstd accepts `dict` for decompression.
pub fn c_accepts_ddict(dict: &[u8]) -> bool {
    DDict::try_create(dict).is_some()
}

/// Runs a streaming compression script on libzstd: `ops` are
/// `(input length, op, output buffer size)`.
pub fn c_stream_compress(
    c: &mut RawCCtx,
    data: &[u8],
    ops: &[(usize, EndOp, usize)],
    pledged: Option<u64>,
) -> Vec<u8> {
    if let Some(p) = pledged {
        c.set_pledged_src_size(p).unwrap();
    }
    let mut out = Vec::new();
    let mut pos = 0;
    let mut buf = Vec::new();
    for &(len, op, out_size) in ops {
        let piece = &data[pos..pos + len];
        pos += len;
        let mut in_pos = 0;
        buf.resize(out_size, 0);
        loop {
            let mut n = 0;
            let remaining = c
                .compress_stream2(&mut buf, &mut n, piece, &mut in_pos, directive(op))
                .unwrap_or_else(|e| panic!("libzstd: {}", c_error(e)));
            out.extend_from_slice(&buf[..n]);
            if in_pos == piece.len() && (op == EndOp::Continue || remaining == 0) {
                break;
            }
        }
    }
    out
}

/// Builds a zstd-native streaming encoder with `p` applied: `None` if the
/// dictionary is rejected.
pub fn native_encoder(p: &EncParams) -> Option<zstd_native::StreamEncoder> {
    let mut e = zstd_native::StreamEncoder::new(p.level());
    match &p.dict {
        EncDict::None => {}
        EncDict::Loaded(s) => {
            if let Some(d) = s.bytes() {
                e.set_dictionary(&d).ok()?;
            }
        }
        EncDict::Prepared(s) => {
            if let Some(d) = s.bytes() {
                let cd = zstd_native::EncoderDictionary::new(&d, p.level()).ok()?;
                e.set_prepared_dictionary(&cd).unwrap();
            }
        }
        EncDict::Prefix(s) => {
            if let Some(d) = s.bytes() {
                e.set_prefix(&zstd_native::Prefix::from(&d[..])).unwrap();
            }
        }
    }
    e.set_window_log(p.window_log()).unwrap();
    e.set_long_distance_matching(p.long_distance_matching())
        .unwrap();
    e.set_workers(p.workers()).unwrap();
    e.set_job_size(p.job_size()).unwrap();
    e.set_overlap_log(p.overlap_log()).unwrap();
    e.set_checksum(p.checksum()).unwrap();
    e.set_content_size_flag(p.content_size()).unwrap();
    e.set_dict_id_flag(p.dict_id()).unwrap();
    p.cparams.apply_stream(&mut e);
    p.extra.apply_stream(&mut e);
    Some(e)
}

/// Runs a streaming compression script on zstd-native (see
/// [`c_stream_compress`]).
pub fn native_stream_compress(
    e: &mut zstd_native::StreamEncoder,
    data: &[u8],
    ops: &[(usize, EndOp, usize)],
    pledged: Option<u64>,
) -> Vec<u8> {
    if let Some(p) = pledged {
        e.set_pledged_src_size(Some(p)).unwrap();
    }
    let mut out = Vec::new();
    let mut pos = 0;
    let mut buf = Vec::new();
    for &(len, op, out_size) in ops {
        let mut piece = &data[pos..pos + len];
        pos += len;
        buf.resize(out_size, 0);
        loop {
            let p = e
                .compress(piece, &mut buf[..], op)
                .unwrap_or_else(|e| panic!("zstd-native: {e:?}"));
            piece = &piece[p.read..];
            out.extend_from_slice(&buf[..p.written]);
            if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                break;
            }
        }
    }
    out
}

/// A streaming script from the fuzz input's `raw` `(length, op, output
/// size)` triples (at most 12): input pieces, ops and output sizes, ending
/// the last frame with whatever is left of the data.
pub fn script_from(
    raw: &[(u32, u8, u16)],
    final_out: u16,
    data_len: usize,
) -> Vec<(usize, EndOp, usize)> {
    let mut ops = Vec::with_capacity(raw.len().min(12) + 1);
    let mut left = data_len;
    for &(len, kind, out) in raw.iter().take(12) {
        let len = (len as usize % (data_len + 1)).min(left);
        left -= len;
        let op = match kind % 5 {
            0 => EndOp::Flush,
            1 => EndOp::End,
            _ => EndOp::Continue,
        };
        ops.push((len, op, out.max(1) as usize));
    }
    ops.push((left, EndOp::End, final_out.max(1) as usize));
    ops
}

/// zstd-native's streaming decoder fed `input` in `in_sizes` pieces with
/// `out_sizes` output buffers (see [`c_stream_decode`]). Panics if a call
/// makes no progress.
pub fn native_stream_decode(
    input: &[u8],
    in_sizes: &[usize],
    out_sizes: &[usize],
    dict: Option<zstd_native::Dictionary>,
    window_log_max: u32,
    cap: usize,
) -> StreamResult {
    let mut d = match dict {
        Some(d) => zstd_native::StreamDecoder::with_dictionary(d),
        None => zstd_native::StreamDecoder::new(),
    };
    if window_log_max != 0 {
        d.set_window_log_max(window_log_max);
    }
    native_stream_decode_with(d, input, in_sizes, out_sizes, cap)
}

/// As [`native_stream_decode`], with the settings of `d`.
pub fn native_stream_decode_with(
    mut d: zstd_native::StreamDecoder,
    input: &[u8],
    in_sizes: &[usize],
    out_sizes: &[usize],
    cap: usize,
) -> StreamResult {
    let mut res = StreamResult {
        output: Vec::new(),
        complete: false,
        error: None,
        capped: false,
    };
    let mut buf = vec![0u8; *out_sizes.iter().max().unwrap()];
    let mut pos = 0;
    let mut i = 0;
    // Every piece, then empty calls until no output is pending.
    loop {
        let n = in_sizes[i % in_sizes.len()].min(input.len() - pos);
        let mut piece = &input[pos..pos + n];
        loop {
            let o = out_sizes[i % out_sizes.len()];
            i += 1;
            match d.decode(piece, &mut buf[..o]) {
                Ok(p) => {
                    res.output.extend_from_slice(&buf[..p.written]);
                    if res.output.len() >= cap {
                        res.capped = true;
                        return res;
                    }
                    piece = &piece[p.read..];
                    if piece.is_empty() && (n != 0 || p.written == 0) {
                        break;
                    }
                    assert!(
                        p.written != 0 || p.read != 0,
                        "zstd-native made no progress on {} input bytes",
                        piece.len()
                    );
                }
                Err(e) => {
                    res.error = Some(format!("{e:?}"));
                    return res;
                }
            }
        }
        pos += n;
        if n == 0 {
            break;
        }
    }
    res.complete = d.at_frame_boundary();
    res
}

/// The content of the first frame of `ops` (its pledged size).
pub fn first_frame_len(ops: &[(usize, EndOp, usize)]) -> u64 {
    let mut n = 0u64;
    for &(len, op, _) in ops {
        n += len as u64;
        if op == EndOp::End {
            break;
        }
    }
    n
}

/// Hex dump of the first bytes, for assertion messages.
pub fn head(v: &[u8]) -> String {
    v.iter()
        .take(32)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where two byte strings first differ, for assertion messages.
pub fn first_diff(a: &[u8], b: &[u8]) -> String {
    match a.iter().zip(b).position(|(x, y)| x != y) {
        Some(i) => format!(
            "first difference at {i} (lengths {} / {})",
            a.len(),
            b.len()
        ),
        None => format!("lengths {} / {}", a.len(), b.len()),
    }
}
