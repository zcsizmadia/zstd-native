//! Dictionary training: libzstd 1.6.0's default trainer, FastCOVER
//! (dictBuilder/fastcover.c, `COVER_selectDict` and
//! `COVER_checkTotalCompressedSize` of cover.c), and
//! `ZDICT_finalizeDictionary` (zdict.c). The dictionaries are libzstd's,
//! byte for byte, for the same samples and parameters.
//!
//! FastCOVER counts how often each `d`-byte substring ("dmer") occurs in
//! the samples (by hash), cuts the samples into epochs, and takes from each
//! epoch in turn the segment of `k` bytes whose dmers are the most
//! frequent, counting each dmer once. It tries several `k` (and `d`), and
//! keeps the dictionary that compresses the samples held back for testing
//! best.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::cdict::{CDict, using_cdict_cparams};
use super::compress::{FrameCompressor, FrameParams, compress_bound};
use super::fse_enc::{fse_normalize_count, fse_write_ncount};
use super::huf_enc::{HufCTable, huf_build_ctable, huf_write_ctable};
use super::params::{
    BLOCKSIZE_MAX, CLEVEL_DEFAULT, CONTENTSIZE_UNKNOWN, CParamMode, get_cparams_internal, ldm_auto,
};
use super::seq_store::{MAX_LL, MAX_ML, REP_START_VALUE, hash_at, highbit32, seq_to_codes};
use crate::error::{Error, Result};
use crate::xxhash::xxh64;

/// `ZSTD_MAGIC_DICTIONARY`
const DICT_MAGIC: u32 = 0xEC30_A437;
/// `ZDICT_DICTSIZE_MIN`
const DICT_SIZE_MIN: usize = 256;
/// `HBUFFSIZE`: room for the header with its entropy tables.
const HEADER_SIZE_MAX: usize = 256;
/// `OFFCODE_MAX`
const OFFCODE_MAX: usize = 30;
/// `FASTCOVER_MAX_SAMPLES_SIZE`
const MAX_SAMPLES_SIZE: usize = if usize::BITS == 64 {
    u32::MAX as usize
} else {
    1 << 30
};
/// `FASTCOVER_MAX_F`, `FASTCOVER_MAX_ACCEL`
const MAX_F: u32 = 31;
const MAX_ACCEL: u32 = 10;
/// `DEFAULT_F`, `DEFAULT_ACCEL`, `FASTCOVER_DEFAULT_SPLITPOINT`
const DEFAULT_F: u32 = 20;
const DEFAULT_ACCEL: u32 = 1;
const DEFAULT_SPLIT_POINT: f64 = 0.75;
/// Bytes read to hash a dmer (`MAX(d, sizeof(U64))`).
const READ_LENGTH: usize = 8;

/// `FASTCOVER_defaultAccelParameters`, by acceleration: the percentage of
/// the training samples used for the entropy tables. (The dmers skipped
/// after each one counted are the acceleration - 1.)
const ACCEL_FINALIZE: [usize; MAX_ACCEL as usize + 1] =
    [100, 100, 50, 34, 25, 20, 17, 14, 13, 11, 10];

/// Trains a dictionary of at most `max_size` bytes on `samples`, with the
/// defaults of libzstd's `ZDICT_trainFromBuffer` (and its output). Use it
/// with [`EncoderDictionary`](crate::EncoderDictionary) and
/// [`Dictionary`](crate::Dictionary), or any zstd library. For other
/// parameters, see [`DictionaryTrainer`].
///
/// A dictionary helps with many small, similar pieces of data (up to some
/// 100 KB each) compressed separately. Give it samples of that data: a few
/// thousand, in total about 100 times `max_size`. 100 KB is a good size for
/// a dictionary.
///
/// ```
/// let samples: Vec<String> = (0..100)
///     .map(|i| format!("{{\"id\": {i}, \"name\": \"user {}\"}}", i * 7919 % 1000))
///     .collect();
/// let dict = zstd_native::train_dictionary(&samples, 500)?;
///
/// let mut c = zstd_native::Compressor::with_dictionary(3, &dict)?;
/// let small = c.compress(samples[7].as_bytes())?;
/// assert!(small.len() < zstd_native::compress(samples[7].as_bytes(), 3)?.len());
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// As [`DictionaryTrainer::train`].
pub fn train_dictionary<S: AsRef<[u8]>>(samples: &[S], max_size: usize) -> Result<Vec<u8>> {
    DictionaryTrainer::new(max_size).train(samples)
}

/// Trains dictionaries with parameters of your choice (libzstd's
/// `ZDICT_optimizeTrainFromBuffer_fastCover`), or makes one from content
/// you provide ([`finalize`](Self::finalize)). [`train_dictionary`] is the
/// short form with the defaults.
///
/// Training needs about `12 << frequency_log` bytes of memory (12 MB by
/// default) besides the samples.
///
/// ```
/// use zstd_native::DictionaryTrainer;
/// let samples: Vec<String> = (0..100).map(|i| format!("GET /item/{i} HTTP/1.1")).collect();
/// let mut t = DictionaryTrainer::new(512);
/// t.set_level(1); // the level the dictionary will be used at
/// t.set_dictionary_id(40_000);
/// t.set_segment_size(64); // try this size only
/// let dict = t.train(&samples)?;
/// assert_eq!(zstd_native::Dictionary::new(&dict)?.id(), 40_000);
/// # Ok::<(), zstd_native::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct DictionaryTrainer {
    max_size: usize,
    level: i32,
    dict_id: u32,
    /// 0: tries 50 to 2000.
    k: u32,
    /// 0: tries 6 and 8.
    d: u32,
    steps: u32,
    f: u32,
    accel: u32,
    split_point: f64,
}

impl DictionaryTrainer {
    /// A trainer of dictionaries of at most `max_size` bytes (at least
    /// 256), with the parameters of `ZDICT_trainFromBuffer`.
    pub fn new(max_size: usize) -> Self {
        DictionaryTrainer {
            max_size,
            level: CLEVEL_DEFAULT,
            dict_id: 0,
            k: 0,
            d: 8,
            steps: 4,
            f: DEFAULT_F,
            accel: DEFAULT_ACCEL,
            split_point: DEFAULT_SPLIT_POINT,
        }
    }

    /// The compression level the dictionary will be used at (3 by default,
    /// and for 0): its entropy tables, and the choice between
    /// dictionaries, are for this level.
    pub fn set_level(&mut self, level: i32) {
        self.level = if level == 0 { CLEVEL_DEFAULT } else { level };
    }

    /// The dictionary's ID, which the frames compressed with it store. 0,
    /// the default, derives one from the content. For dictionaries you
    /// distribute publicly, IDs under 32768 and from 2^31 are reserved.
    pub fn set_dictionary_id(&mut self, id: u32) {
        self.dict_id = id;
    }

    /// The size in bytes of the segments a dictionary is made of (`k`), at
    /// least the dmer size and at most the dictionary's; training is then
    /// faster. 0, the default, tries several from 50 to 2000 (see
    /// [`set_steps`](Self::set_steps)).
    pub fn set_segment_size(&mut self, k: u32) {
        self.k = k;
    }

    /// The size in bytes of the substrings counted (`d`): 6, 8 (the
    /// default) or 0, which tries both.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`] for another size.
    pub fn set_dmer_size(&mut self, d: u32) -> Result<()> {
        if !matches!(d, 0 | 6 | 8) {
            return Err(Error::ParameterOutOfBound);
        }
        self.d = d;
        Ok(())
    }

    /// How many steps to take from the smallest to the largest segment
    /// size: more take longer and may find a better dictionary. 4 by
    /// default; 0 means 40, the default of
    /// `ZDICT_optimizeTrainFromBuffer_fastCover`.
    pub fn set_steps(&mut self, steps: u32) {
        self.steps = if steps == 0 { 40 } else { steps };
    }

    /// The base-2 logarithm of the number of substring counters (`f`), 1 to
    /// 31; 0 means the default, 20. More are more accurate for large
    /// samples, and need more memory.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`] if it's over 31.
    pub fn set_frequency_log(&mut self, f: u32) -> Result<()> {
        if f > MAX_F {
            return Err(Error::ParameterOutOfBound);
        }
        self.f = if f == 0 { DEFAULT_F } else { f };
        Ok(())
    }

    /// Trains faster and less accurately, 1 (the default, also for 0) to
    /// 10: counts every `accel`-th substring only, and uses fewer samples
    /// for the entropy tables.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`] if it's over 10.
    pub fn set_acceleration(&mut self, accel: u32) -> Result<()> {
        if accel > MAX_ACCEL {
            return Err(Error::ParameterOutOfBound);
        }
        self.accel = if accel == 0 { DEFAULT_ACCEL } else { accel };
        Ok(())
    }

    /// The part of the samples to train on, over 0 and up to 1 (0.75 by
    /// default); the last ones, the rest, are for choosing between the
    /// dictionaries. With 1, all of them are for both.
    ///
    /// With 1 and a single segment and dmer size, the dictionary is that of
    /// `ZDICT_trainFromBuffer_fastCover`.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`] for another value.
    pub fn set_split_point(&mut self, split_point: f64) -> Result<()> {
        if !(split_point > 0.0 && split_point <= 1.0) {
            return Err(Error::ParameterOutOfBound);
        }
        self.split_point = split_point;
        Ok(())
    }

    /// Trains a dictionary on `samples`. It makes one copy of them; see
    /// [`train_concatenated`](Self::train_concatenated) to avoid it.
    ///
    /// # Errors
    ///
    /// - [`Error::SrcSizeWrong`] without enough samples: at least 5 for
    ///   training (7 in all with the default split), with 8 bytes in
    ///   total, and one for testing; or with 4 GiB or more of them (1 GiB
    ///   on 32-bit targets).
    /// - [`Error::OutputTooSmall`] if the maximum size is under 256 bytes.
    /// - [`Error::ParameterOutOfBound`] if the segment size is smaller than
    ///   the dmer size or larger than the maximum size.
    /// - [`Error::OutputTooLarge`] for a dictionary of about 2 GiB or more.
    /// - [`Error::MemoryAllocation`] if the counters don't fit in the
    ///   address space (32-bit targets).
    pub fn train<S: AsRef<[u8]>>(&self, samples: &[S]) -> Result<Vec<u8>> {
        let (all, sizes) = concat(samples);
        self.train_concatenated(&all, &sizes)
    }

    /// As [`train`](Self::train), on samples one after the other in one
    /// buffer, of the given sizes.
    ///
    /// # Errors
    ///
    /// As [`train`](Self::train), and [`Error::SrcSizeWrong`] if the sizes
    /// don't add up to `samples.len()`.
    pub fn train_concatenated(&self, samples: &[u8], sizes: &[usize]) -> Result<Vec<u8>> {
        // ZDICT_optimizeTrainFromBuffer_fastCover
        let offsets = offsets(samples, sizes)?;
        if self.max_size < DICT_SIZE_MIN {
            return Err(Error::OutputTooSmall);
        }
        let (min_d, max_d) = if self.d == 0 {
            (6, 8)
        } else {
            (self.d, self.d)
        };
        let (min_k, max_k) = if self.k == 0 {
            (50, 2000)
        } else {
            (self.k, self.k)
        };
        // (every k over the dictionary's size is skipped below)
        if min_k < max_d || min_k as usize > self.max_size {
            return Err(Error::ParameterOutOfBound);
        }
        if self.f >= usize::BITS - 4 {
            // 8 bytes each
            return Err(Error::MemoryAllocation);
        }
        let step = ((max_k - min_k) / self.steps).max(1);
        let single = min_d == max_d && min_k == max_k;

        let mut scratch = Scratch::default();
        let mut fc = None;
        let mut best: Option<(usize, Vec<u8>)> = None;
        for d in (min_d..=max_d).step_by(2) {
            let ctx = Context::new(self, samples, &offsets, d)?;
            for k in (min_k..=max_k).step_by(step as usize) {
                if k as usize > self.max_size {
                    break;
                }
                // FASTCOVER_tryParameters, COVER_selectDict (shrinkDict = 0)
                let content = ctx.build(&mut scratch, k, self.max_size);
                let nb_finalize = ctx.nb_train * ACCEL_FINALIZE[self.accel as usize] / 100;
                let dict =
                    self.finalize_with(&content, samples, &offsets[..=nb_finalize], &mut fc)?;
                if single {
                    // nothing to choose between
                    return Ok(dict);
                }
                let first = if self.split_point < 1.0 {
                    ctx.nb_train
                } else {
                    0
                };
                let limit = best.as_ref().map_or(usize::MAX, |b| b.0);
                if let Some(size) = compressed_size(
                    &dict,
                    self.level,
                    samples,
                    &offsets[first..],
                    limit,
                    &mut fc,
                )? {
                    best = Some((size, dict));
                }
            }
        }
        // The first dictionary is always under the limit.
        best.map(|b| b.1).ok_or(Error::ParameterOutOfBound)
    }

    /// Makes a dictionary from `content` you chose (libzstd's
    /// `ZDICT_finalizeDictionary`): adds a header with an ID and entropy
    /// tables made from `samples`, which should be like the data to
    /// compress. The best content goes last. The header is up to 256 bytes;
    /// if it doesn't fit in the maximum size with the content, the
    /// content's end is cut off.
    ///
    /// Only the level and the dictionary ID apply here.
    ///
    /// # Errors
    ///
    /// - [`Error::OutputTooSmall`] if the maximum size is under 256 bytes
    ///   or smaller than `content`.
    /// - [`Error::OutputTooLarge`] for content of about 2 GiB or more.
    pub fn finalize<S: AsRef<[u8]>>(&self, content: &[u8], samples: &[S]) -> Result<Vec<u8>> {
        let (all, sizes) = concat(samples);
        self.finalize_with(content, &all, &offsets(&all, &sizes)?, &mut None)
    }

    /// `ZDICT_finalizeDictionary`, with the samples between `offsets`.
    fn finalize_with(
        &self,
        content: &[u8],
        samples: &[u8],
        offsets: &[usize],
        fc: &mut Option<Box<FrameCompressor>>,
    ) -> Result<Vec<u8>> {
        if self.max_size < content.len() || self.max_size < DICT_SIZE_MIN {
            return Err(Error::OutputTooSmall);
        }
        let mut header = [0u8; HEADER_SIZE_MAX];
        header[..4].copy_from_slice(&DICT_MAGIC.to_le_bytes());
        let id = if self.dict_id != 0 {
            self.dict_id
        } else {
            // outside the reserved ranges
            (xxh64(content) % ((1 << 31) - 32768)) as u32 + 32768
        };
        header[4..8].copy_from_slice(&id.to_le_bytes());
        let h_size =
            8 + analyze_entropy(&mut header[8..], self.level, samples, offsets, content, fc)?;

        // Shrink the content if it doesn't fit (its end, as libzstd 1.6.0).
        let content = &content[..content.len().min(self.max_size - h_size)];
        // It must be at least as large as the largest repcode: pad it with
        // zeros, before it, as the best position is the last.
        let min_content = REP_START_VALUE.into_iter().max().unwrap_or(0) as usize;
        let padding = min_content.saturating_sub(content.len());
        if h_size + padding + content.len() > self.max_size {
            return Err(Error::OutputTooSmall);
        }
        let mut dict = Vec::with_capacity(h_size + padding + content.len());
        dict.extend_from_slice(&header[..h_size]);
        dict.resize(h_size + padding, 0);
        dict.extend_from_slice(content);
        Ok(dict)
    }
}

/// The samples in one buffer, and their sizes.
fn concat<S: AsRef<[u8]>>(samples: &[S]) -> (Vec<u8>, Vec<usize>) {
    let sizes: Vec<usize> = samples.iter().map(|s| s.as_ref().len()).collect();
    let mut all = Vec::with_capacity(sizes.iter().sum());
    for s in samples {
        all.extend_from_slice(s.as_ref());
    }
    (all, sizes)
}

/// Where each sample starts, and the end of the last.
fn offsets(samples: &[u8], sizes: &[usize]) -> Result<Vec<usize>> {
    let mut v = Vec::with_capacity(sizes.len() + 1);
    let mut at = 0usize;
    v.push(at);
    for &n in sizes {
        at = at.checked_add(n).ok_or(Error::SrcSizeWrong)?;
        v.push(at);
    }
    if at != samples.len() {
        return Err(Error::SrcSizeWrong);
    }
    Ok(v)
}

/// A dmer (hash) while a dictionary is built: next to each other, as the
/// selection needs both, in random order (libzstd has two arrays).
#[derive(Clone, Copy, Default)]
struct Dmer {
    /// How often it's in the samples, 0 once it's in the dictionary.
    freq: u32,
    /// How often it's in the current segment (0 between calls). Wraps in
    /// segments of over 65,535 bytes, as in libzstd.
    in_segment: u16,
}

impl Dmer {
    /// It enters the segment: what that adds to the score.
    #[inline(always)]
    fn enter(&mut self) -> u32 {
        let new = self.in_segment == 0;
        self.in_segment = self.in_segment.wrapping_add(1);
        if new { self.freq } else { 0 }
    }

    /// It leaves the segment: what that takes off the score.
    #[inline(always)]
    fn leave(&mut self) -> u32 {
        self.in_segment = self.in_segment.wrapping_sub(1);
        if self.in_segment == 0 { self.freq } else { 0 }
    }
}

/// Buffers of [`Context::build`], kept between dictionaries.
#[derive(Default)]
struct Scratch {
    /// By hash.
    dmers: Vec<Dmer>,
    /// The hashes of the current epoch.
    epoch: Vec<u32>,
}

/// `COVER_segment_t`: a range of dmers.
struct Segment {
    begin: usize,
    end: usize,
    score: u32,
}

/// `FASTCOVER_ctx_t`: the counted dmers of the training samples.
struct Context<'a> {
    samples: &'a [u8],
    nb_train: usize,
    nb_dmers: usize,
    freqs: Vec<u32>,
    d: u32,
    f: u32,
}

impl<'a> Context<'a> {
    /// `FASTCOVER_ctx_init`
    fn new(t: &DictionaryTrainer, samples: &'a [u8], offsets: &[usize], d: u32) -> Result<Self> {
        let nb_samples = offsets.len() - 1;
        let (nb_train, nb_test) = if t.split_point < 1.0 {
            let n = (nb_samples as f64 * t.split_point) as usize;
            (n, nb_samples - n)
        } else {
            (nb_samples, nb_samples)
        };
        let train_size = offsets[nb_train];
        if samples.len() >= MAX_SAMPLES_SIZE
            || nb_train < 5
            || nb_test < 1
            || train_size < READ_LENGTH
        {
            return Err(Error::SrcSizeWrong);
        }
        // FASTCOVER_computeFrequency
        let mut freqs = vec![0u32; 1 << t.f];
        for w in offsets[..=nb_train].windows(2) {
            let mut at = w[0];
            while at + READ_LENGTH <= w[1] {
                let n = &mut freqs[hash_at(samples, at, t.f, d)];
                *n = n.wrapping_add(1);
                at += t.accel as usize;
            }
        }
        Ok(Context {
            samples,
            nb_train,
            nb_dmers: train_size - READ_LENGTH + 1,
            freqs,
            d,
            f: t.f,
        })
    }

    /// `FASTCOVER_buildDictionary`: the dictionary's content, at most
    /// `max_size` bytes, of segments of `k` bytes.
    fn build(&self, s: &mut Scratch, k: u32, max_size: usize) -> Vec<u8> {
        s.dmers.clear();
        s.dmers.extend(self.freqs.iter().map(|&freq| Dmer {
            freq,
            in_segment: 0,
        }));
        let (d, k) = (self.d as usize, k as usize);
        let (nb_epochs, epoch_size) = epochs(max_size, self.nb_dmers, k);
        const MAX_ZERO_SCORE_RUN: usize = 10;
        let mut zero_score_run = 0;
        let mut segments: Vec<&[u8]> = Vec::new();
        let mut room = max_size;
        let mut epoch = 0;
        while room > 0 {
            let begin = epoch * epoch_size;
            epoch = (epoch + 1) % nb_epochs;
            let seg = self.select_segment(s, begin, begin + epoch_size, k - d + 1);
            // No new dmer: other epochs may still have some, go on for a
            // while.
            if seg.score == 0 {
                zero_score_run += 1;
                if zero_score_run >= MAX_ZERO_SCORE_RUN {
                    break;
                }
                continue;
            }
            zero_score_run = 0;
            let size = (seg.end - seg.begin + d - 1).min(room);
            if size < d {
                break;
            }
            room -= size;
            segments.push(&self.samples[seg.begin..seg.begin + size]);
        }
        // Filled from the back: the best segments get the smallest offsets.
        segments.reverse();
        segments.concat()
    }

    /// `FASTCOVER_selectSegment`: the best segment of `dmers` dmers (or
    /// fewer) in the epoch `begin..end`, by the sum of the counts of the
    /// different dmers in it. Their counts are then set to 0.
    fn select_segment(&self, s: &mut Scratch, begin: usize, end: usize, dmers: usize) -> Segment {
        // Each dmer of the epoch is hashed once (libzstd hashes it again
        // when it leaves the segment).
        let bytes = &self.samples[begin..end + READ_LENGTH - 1];
        s.epoch.clear();
        if self.d == 6 {
            let hashes = bytes.windows(READ_LENGTH);
            s.epoch
                .extend(hashes.map(|w| hash_at(w, 0, self.f, 6) as u32));
        } else {
            let hashes = bytes.windows(READ_LENGTH);
            s.epoch
                .extend(hashes.map(|w| hash_at(w, 0, self.f, 8) as u32));
        }
        let epoch = &s.epoch[..];
        let mask = (1usize << self.f) - 1;
        let table = &mut s.dmers[..=mask];

        let mut score = 0u32;
        let (mut best_score, mut best_end) = (0u32, 0);
        let first = dmers.min(epoch.len());
        // Fill the segment,
        for (at, &i) in epoch[..first].iter().enumerate() {
            score = score.wrapping_add(table[i as usize & mask].enter());
            if score > best_score {
                (best_score, best_end) = (score, at + 1);
            }
        }
        // then slide it.
        for (at, (&i, &out)) in epoch[first..].iter().zip(epoch).enumerate() {
            score = score.wrapping_add(table[i as usize & mask].enter());
            score = score.wrapping_sub(table[out as usize & mask].leave());
            if score > best_score {
                (best_score, best_end) = (score, first + at + 1);
            }
        }
        for &i in &epoch[epoch.len() - first..] {
            table[i as usize & mask].in_segment = 0;
        }
        let best_begin = best_end.saturating_sub(dmers);
        for &i in &epoch[best_begin..best_end] {
            table[i as usize & mask].freq = 0;
        }
        Segment {
            begin: begin + best_begin,
            end: begin + best_end,
            score: best_score,
        }
    }
}

/// `COVER_computeEpochs` (one pass): the number of epochs and their size in
/// dmers.
fn epochs(max_size: usize, nb_dmers: usize, k: usize) -> (usize, usize) {
    let min_size = k.saturating_mul(10);
    let num = (max_size / k).max(1);
    let size = nb_dmers / num;
    if size >= min_size {
        return (num, size);
    }
    let size = min_size.min(nb_dmers);
    (nb_dmers / size, size)
}

/// `COVER_checkTotalCompressedSize`: the size of the dictionary and of the
/// samples between `offsets` compressed with it. `None` as soon as it
/// reaches `limit` (the best size yet).
fn compressed_size(
    dict: &[u8],
    level: i32,
    samples: &[u8],
    offsets: &[usize],
    limit: usize,
    fc: &mut Option<Box<FrameCompressor>>,
) -> Result<Option<usize>> {
    let cd = Arc::new(CDict::new(dict, level, false)?);
    let max = offsets.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
    let mut dst = vec![0; compress_bound(max)];
    if let Some(f) = fc.as_deref_mut() {
        // as the new context libzstd makes
        f.ms.clear_hash_salt();
    }
    let mut total = dict.len();
    for w in offsets.windows(2) {
        if total >= limit {
            return Ok(None);
        }
        let src = &samples[w[0]..w[1]];
        // ZSTD_compress_usingCDict
        let cp = using_cdict_cparams(&cd, src.len() as u64);
        let pledged = Some(src.len() as u64);
        let f = FrameCompressor::start_frame(fc, cp, Some(&cd), pledged, ldm_auto(&cp), false);
        f.set_frame_params(FrameParams::default());
        total += f.compress(&mut dst, src)?;
    }
    Ok((total < limit).then_some(total))
}

/// Symbol counts for the entropy tables. Every symbol counts once more
/// than it occurs: the tables must describe all of them.
struct Stats {
    lit: [u32; 256],
    of: [u32; OFFCODE_MAX + 2],
    ml: [u32; MAX_ML as usize + 1],
    ll: [u32; MAX_LL as usize + 1],
}

impl Stats {
    /// `ZDICT_countEStats`: adds the literals and sequences of the block
    /// `samples[start..end]`, compressed after the dictionary `cd`.
    fn count(
        &mut self,
        fc: &mut Option<Box<FrameCompressor>>,
        cd: &Arc<CDict>,
        dst: &mut [u8],
        samples: &[u8],
        start: usize,
        end: usize,
    ) {
        // ZSTD_compressBegin_usingCDict, ZSTD_compressBlock
        let cp = using_cdict_cparams(cd, CONTENTSIZE_UNKNOWN);
        let f = FrameCompressor::start_frame(fc, cp, Some(cd), None, ldm_auto(&cp), false);
        f.set_frame_params(FrameParams::default());
        // A sample larger than the window, or that doesn't compress, isn't
        // counted.
        if !matches!(f.compress_one_block(dst, samples, start, end), Ok(1..)) {
            return;
        }
        let ss = &mut f.ss;
        for &b in ss.literals() {
            self.lit[usize::from(b)] += 1;
        }
        seq_to_codes(ss);
        let n = ss.nb_seq;
        for &c in &ss.of_code[..n] {
            self.of[usize::from(c)] += 1;
        }
        for &c in &ss.ml_code[..n] {
            self.ml[usize::from(c)] += 1;
        }
        for &c in &ss.ll_code[..n] {
            self.ll[usize::from(c)] += 1;
        }
    }
}

/// `ZDICT_analyzeEntropy`: writes the entropy tables for the samples
/// between `offsets`, compressed with the dictionary content `content`, and
/// the repcodes. Returns their size.
fn analyze_entropy(
    dst: &mut [u8],
    level: i32,
    samples: &[u8],
    offsets: &[usize],
    content: &[u8],
    fc: &mut Option<Box<FrameCompressor>>,
) -> Result<usize> {
    if content.len() >= (1 << 31) - (128 << 10) {
        // dictionaryCreation_failed: offset codes over OFFCODE_MAX
        return Err(Error::OutputTooLarge);
    }
    let of_max = highbit32(content.len() as u32 + (128 << 10));
    let mut stats = Stats {
        lit: [1; 256],
        of: [0; OFFCODE_MAX + 2],
        ml: [1; MAX_ML as usize + 1],
        ll: [1; MAX_LL as usize + 1],
    };
    stats.of[..=of_max as usize].fill(1);

    let nb_samples = offsets.len() - 1;
    let average = (offsets[nb_samples] - offsets[0]) / nb_samples.max(1);
    // ZSTD_getParams, where a size of 0 means unknown
    let size = match average as u64 {
        0 => CONTENTSIZE_UNKNOWN,
        n => n,
    };
    let cp = get_cparams_internal(level, size, content.len() as u64, CParamMode::Unknown);
    let cd = Arc::new(CDict::raw_with_cparams(content, &cp)?);
    // protection against large samples
    let block_max = BLOCKSIZE_MAX.min(1 << cp.window_log);
    let mut block = vec![0; BLOCKSIZE_MAX];
    if let Some(f) = fc.as_deref_mut() {
        // as the new context libzstd makes
        f.ms.clear_hash_salt();
    }
    for w in offsets.windows(2) {
        let end = w[1].min(w[0] + block_max);
        stats.count(fc, &cd, &mut block, samples, w[0], end);
    }

    let mut huf = HufCTable::new();
    let mut huf_log = huf_build_ctable(&mut huf, &stats.lit, 255, 11)?;
    if huf_log == 8 {
        // Not compressible, and so without a table description: takes a
        // mostly flat distribution that has one (ZDICT_flatLit).
        stats.lit = [2; 256];
        stats.lit[0] = 4;
        stats.lit[253] = 1;
        stats.lit[254] = 1;
        huf_log = huf_build_ctable(&mut huf, &stats.lit, 255, 11)?;
    }
    let mut n = huf_write_ctable(dst, &huf, 255, huf_log)?;
    // (the offset codes over `of_max` aren't described: the distribution is
    // complete before them)
    for (counts, max, log, described) in [
        (&stats.of[..], of_max, 8, OFFCODE_MAX as u32),
        (&stats.ml[..], u32::from(MAX_ML), 9, u32::from(MAX_ML)),
        (&stats.ll[..], u32::from(MAX_LL), 9, u32::from(MAX_LL)),
    ] {
        let mut norm = [0i16; MAX_ML as usize + 1];
        let total = counts[..=max as usize].iter().map(|&c| c as usize).sum();
        let log = fse_normalize_count(&mut norm, log, counts, total, max, true)?;
        n += fse_write_ncount(&mut dst[n..], &norm, described, log)?;
    }
    if dst.len() - n < 12 {
        return Err(Error::OutputTooSmall);
    }
    // libzstd counts the most common first offsets, but doesn't use them.
    for r in REP_START_VALUE {
        dst[n..n + 4].copy_from_slice(&r.to_le_bytes());
        n += 4;
    }
    Ok(n)
}
