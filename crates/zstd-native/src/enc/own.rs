//! The match finder of zstd-native's own mode for the strategies `greedy`
//! to `btlazy2` (levels 5 to 15 for large inputs), and for levels 11 to 15
//! of inputs up to 16 KiB (12 to 15 with the optimal parser: see
//! [`own_opt`]), not a port of libzstd's:
//! see [`Compressor::set_libzstd_identical`](crate::Compressor::set_libzstd_identical).
//!
//! The design (two tagged row tables, a parse by estimated gain) follows
//! the lazy search of [rscodec](https://github.com/loadingalias/rscodec);
//! the code is written for zstd-native.
//!
//! # Tables
//!
//! Two tables of rows, each row holding the latest positions of one key,
//! newest first: the `long` table's key is 8 bytes, the `short` table's 4
//! or 5. An entry is an 8-bit tag of the key over the 24-bit *number* of
//! the position. A search looks at the short row only when neither the
//! long row nor a repeat offset gave a good match. With `low` the
//! searched tag over the lowest number in the window, `entry - low` is less
//! than the searched number less the lowest one only when the tags are
//! equal and the entry is in the window, so one comparison checks both.
//!
//! # Numbers
//!
//! Numbers go on from frame to frame, so entries of earlier frames are
//! below the frame's first number and never used: the tables are not
//! cleared between frames, and a reused context finds the same matches as
//! a new one. Before a block could reach 2^24, all numbers are lowered
//! ([`OwnFinder::rebase`]); 0 is an empty entry.
//!
//! # Dictionaries
//!
//! The dictionary's content comes right before the frame's in the buffer.
//! For frames that aren't much larger, its positions are in tables of its
//! own ([`DictTables`]), made once, which are searched after the frame's;
//! for others they are put into the frame's tables
//! ([`OwnFinder::load_prefix`]).
#![allow(unsafe_code)]

use super::fast::log2_fp8;
use super::opt::OptState;
use super::own_opt;
use super::params::{BLOCKSIZE_MAX, CParams, Strategy};
use super::seq_store::{REP_NUM, SeqStore, count, read_le64, read32};
use super::table::Table;
use crate::cpu::prefetch_l1;
use alloc::sync::Arc;
use core::hint::select_unpredictable;

/// Bits of an entry's position number, and of its tag.
pub(super) const NUM_BITS: u32 = 24;
pub(super) const TAG_BITS: u32 = 8;
/// The largest window the 24-bit numbers serve.
const MAX_WINDOW_LOG: u32 = 23;
pub(crate) const MAX_WINDOW: usize = 1 << MAX_WINDOW_LOG;
/// Bytes between two decisions on using the long table.
const SPAN: usize = 8 << 10;
/// The distance, in positions, of the table prefetch.
const PREFETCH_AHEAD: usize = 16;
/// Tables of together at least this many entries are prefetched (1 MiB: they
/// exceed the L2 cache).
const PREFETCH_MIN_ENTRIES: usize = 1 << 18;
/// The largest window of a dictionary's parameters for the optimal parser.
const MAX_OPTIMAL_DICT_LOG: u32 = 17;
/// Dictionaries of at least this many bytes have their rows prefetched: 2-4%
/// faster at 110 KiB, no gain at 16 KiB (#195).
const DICT_PREFETCH_MIN: usize = 64 << 10;
/// How far past the positions a window limit was computed for the search may
/// go with it.
const MARGIN: usize = 32;
/// What a match must gain more per position it starts later (see [`gain`]),
/// with the long table (of up to 8 ways, or more) and without it.
const LATER: i32 = 3;
const LATER_DEEP: i32 = 5;
const LATER_SHORT_ONLY: i32 = 7;
/// The gain a first match must exceed.
const FIRST_GAIN: i32 = -8;
/// Matches over this length only index their first [`INDEX_HEAD`] and last
/// [`INDEX_TAIL`] bytes.
const INDEX_ALL: usize = 384;
const INDEX_HEAD: usize = 96;
const INDEX_TAIL: usize = 32;

const PRIME8: u64 = 0xCF1B_BCDC_B7A5_6463;
const PRIME_SHORT: u64 = 0x9E37_79B1_85EB_CA87;

/// The tables of a dictionary's content, in which a position's number is
/// the position in the content plus 1.
#[derive(Debug)]
pub(crate) struct DictTables {
    short: Table<u32>,
    long: Table<u32>,
    short_log: u32,
    long_log: u32,
    ways: (u8, u8),
    step: usize,
    short_shift: u32,
    /// As in [`OwnFinder`].
    optimal: Option<bool>,
    third: Table<u32>,
    /// The bytes of the content.
    len: usize,
}

impl DictTables {
    /// The tables of `content`, for frames with the search of `cp` (the
    /// dictionary's parameters).
    pub(crate) fn new(cp: &CParams, content: &[u8]) -> Self {
        let mut f = OwnFinder::default();
        // Half the rows of a frame of this size: 2-9% faster (fewer cache
        // misses), for at most 0.4% in size. Not for the optimal parser: 1%
        // faster for 0.1-0.25% in size (#195).
        f.start_sized(&OwnFinder::dict_cparams(cp), content, 0, 1);
        f.size_tables(cp.window_log, u32::from(f.optimal.is_none()));
        debug_assert!(f.first == 1);
        f.load_prefix(content, 0, content.len());
        DictTables {
            short: f.short,
            long: f.long,
            short_log: f.short_log,
            long_log: f.long_log,
            ways: f.ways,
            step: f.step,
            short_shift: f.short_shift,
            optimal: f.optimal,
            third: f.third,
            len: content.len(),
        }
    }

    /// The size of the tables in bytes.
    #[cfg(test)]
    fn bytes(&self) -> usize {
        4 * (self.short.len() + self.long.len() + self.third.len())
    }
}

/// See the module docs.
#[derive(Debug, Default)]
pub(crate) struct OwnFinder {
    /// The current frame uses this finder.
    pub(crate) on: bool,
    short: Table<u32>,
    long: Table<u32>,
    /// log2 of the rows in use (the tables may hold more).
    short_log: u32,
    long_log: u32,
    ways: (u8, u8),
    /// Positions searched after the best match so far.
    step: usize,
    /// Bits the short key's 8 bytes are shifted left by.
    short_shift: u32,
    pub(super) window: u32,
    /// The lowest number a match may have (at least 1): the frame's first
    /// byte (or its dictionary's), or the first one still in the buffer.
    pub(super) first: u32,
    /// The lowest number of the frame's in the tables: above `first` with
    /// `dict`.
    pub(super) first_in: u32,
    /// The tables of the frame's dictionary, while they are of use.
    dict: Option<Arc<DictTables>>,
    /// The buffer position of number 0 (wrapping).
    pub(super) origin: usize,
    /// The first position not yet in the tables.
    pub(super) next: usize,
    /// The number after the frame's last block.
    end_num: u32,
    /// The bytes of the frame before the next block.
    done: u64,
    /// Whether the next span uses the long table.
    use_long: bool,
    /// The optimal parser searches the frame ([`own_opt`]), with btultra's
    /// prices (`true`) or btopt's.
    optimal: Option<bool>,
    /// Its table of 3-byte matches.
    pub(super) third: Table<u32>,
}

/// The shape of the search: (short ways, long ways, step). More ways gain
/// next to nothing in small windows.
fn shape(cp: &CParams) -> (u8, u8, usize) {
    if OwnFinder::optimal(cp).is_some() {
        return (own_opt::WAYS.0, own_opt::WAYS.1, 0);
    }
    if cp.window_log <= 14 {
        return match (cp.strategy, cp.search_log) {
            (Strategy::Greedy | Strategy::Lazy, _) => (1, 2, 1),
            (Strategy::Lazy2, 0..=4) => (2, 2, 2),
            (Strategy::Lazy2, _) => (2, 4, 2),
            _ => (4, 8, 2),
        };
    }
    match (cp.strategy, cp.search_log) {
        (Strategy::Greedy, _) => (1, 2, 1),
        (Strategy::Lazy, 0..=3) => (2, 2, 2),
        (Strategy::Lazy, _) | (Strategy::Lazy2, 0..=3) => (2, 4, 2),
        (Strategy::Lazy2, 0..=5) => (4, 8, 2),
        _ if cp.window_log <= 17 => (4, 8, 2),
        (Strategy::Lazy2, _) => (4, 16, 2),
        _ => (4, 32, 2),
    }
}

/// The bytes of the short key for a frame of content `src`: 4 in windows up
/// to 16 KiB and 5 over 128 KiB, where a match of four bytes far back seldom
/// saves anything. In between, 5 when four literals take fewer bits than
/// such a match: the literals' bits are the order-0 entropy of a sample of
/// the first block, without the bytes that repeat the one before (they are
/// seldom literals), and the limit is 5.2 bits per byte in a 64 KiB window,
/// 1/4 more or less for one twice or half as large (measured on Silesia and
/// on other files: #195).
fn short_key_len(window_log: u32, src: &[u8]) -> u32 {
    match window_log {
        ..=14 => return 4,
        18.. => return 5,
        _ => {}
    }
    const PIECE: usize = 64;
    let src = &src[..src.len().min(BLOCKSIZE_MAX)];
    let mut count = [0u32; 256];
    for piece in src.chunks(PIECE).step_by((src.len() / PIECE / 32).max(1)) {
        for w in piece.windows(2) {
            count[w[1] as usize] += u32::from(w[0] != w[1]);
        }
    }
    let n: u32 = count.iter().sum();
    let saved: u64 = count.iter().map(|&c| u64::from(c) * log2_fp8(c)).sum();
    let bits = u64::from(n) * log2_fp8(n) - saved;
    let limit = 1331 + 64 * u64::from(window_log) - 64 * 16;
    if bits < limit * u64::from(n) { 5 } else { 4 }
}

impl OwnFinder {
    /// Whether the finder serves frames with these parameters.
    pub(crate) fn serves(cp: &CParams) -> bool {
        match cp.strategy {
            Strategy::Greedy | Strategy::Lazy | Strategy::Lazy2 | Strategy::BtLazy2 => {
                cp.window_log <= MAX_WINDOW_LOG
            }
            // In small windows the optimal parser with a search this weak
            // (level 11) finds no more than this finder. It does with
            // matches of 3 bytes (level 12 on) or a deeper search.
            Strategy::BtOpt if cp.min_match >= 4 => cp.window_log <= 14 && cp.search_log <= 3,
            _ => Self::optimal(cp).is_some(),
        }
    }

    /// Whether the finder serves the optimal parser for frames with these
    /// parameters: in small windows, with matches of 3 bytes and up to
    /// level 15's search (the gain is gone at level 16 on, #195). If so,
    /// whether with btultra's prices.
    pub(crate) fn optimal(cp: &CParams) -> Option<bool> {
        let ultra = match cp.strategy {
            Strategy::BtOpt => false,
            Strategy::BtUltra => true,
            _ => return None,
        };
        (cp.window_log <= 14 && cp.min_match == 3 && cp.search_log <= 7).then_some(ultra)
    }

    /// The parameters for the tables of a dictionary with the parameters
    /// `cp`, and (but for the window) for the frames that search them: the
    /// optimal parser, which serves small frames only, does so with larger
    /// dictionaries too, and always looks for matches of 3 bytes.
    pub(crate) fn dict_cparams(cp: &CParams) -> CParams {
        let optimal = matches!(cp.strategy, Strategy::BtOpt | Strategy::BtUltra)
            && !Self::serves(cp)
            && cp.window_log <= MAX_OPTIMAL_DICT_LOG;
        CParams {
            min_match: if optimal { 3 } else { cp.min_match },
            window_log: if optimal {
                cp.window_log.min(14)
            } else {
                cp.window_log
            },
            ..*cp
        }
    }

    /// Starts a frame whose first byte is at `start` of the buffer; `src`
    /// is its content, or the first part of it.
    pub(crate) fn start(&mut self, cp: &CParams, src: &[u8], start: usize) {
        self.start_sized(cp, src, start, 0);
    }

    /// [`start`](Self::start) with `1 / 2^less` of the rows.
    fn start_sized(&mut self, cp: &CParams, src: &[u8], start: usize, less: u32) {
        debug_assert!(Self::serves(cp));
        let (s, l, step) = shape(cp);
        self.ways = (s, l);
        self.step = step;
        self.optimal = Self::optimal(cp);
        if self.optimal.is_some() && self.third.is_empty() {
            self.third.reset_zeroed(1 << own_opt::THIRD_LOG);
        }
        self.size_tables(cp.window_log, less);
        self.short_shift = 64 - 8 * short_key_len(cp.window_log, src);
        self.window = 1 << cp.window_log;
        self.dict = None;
        self.first = self.end_num.max(1);
        self.first_in = self.first;
        self.origin = start.wrapping_sub(self.first as usize);
        self.next = start;
        self.done = 0;
        self.use_long = true;
        self.on = true;
    }

    /// Starts a frame of `size` bytes whose dictionary is the first `len`
    /// bytes of the buffer, followed by the frame's content. With `dict`,
    /// the dictionary's tables are searched too; else the dictionary is to
    /// be loaded with [`load_prefix`](Self::load_prefix), and `cp` and the
    /// content `src` are as for [`start`](Self::start).
    pub(crate) fn start_with_dict(
        &mut self,
        cp: &CParams,
        src: &[u8],
        len: usize,
        size: usize,
        dict: Option<Arc<DictTables>>,
    ) {
        if let Some(d) = dict {
            debug_assert!(d.len == len && len >= 8);
            (self.ways, self.step) = (d.ways, d.step);
            self.optimal = d.optimal;
            if self.optimal.is_some() && self.third.is_empty() {
                self.third.reset_zeroed(1 << own_opt::THIRD_LOG);
            }
            self.short_shift = d.short_shift;
            self.size_tables(
                (usize::BITS - size.leading_zeros()).clamp(6, cp.window_log.max(6)),
                0,
            );
            // The dictionary's numbers may be those of earlier frames: only
            // the frame's own positions go into its tables.
            self.first_in = self.end_num.max(len as u32 + 1);
            self.first = self.first_in - len as u32;
            self.origin = 0usize.wrapping_sub(self.first as usize);
            // (the last positions of the dictionary have no 8 bytes in it)
            self.next = len - 7;
            self.done = 0;
            self.use_long = true;
            self.on = true;
            self.dict = Some(d);
        } else {
            self.start(cp, src, 0);
        }
        // All of the dictionary is in reach as long as the frame is within
        // the window, whatever the distance.
        self.window = if size <= 1 << cp.window_log {
            (len + size).max(1 << 10) as u32
        } else {
            1 << cp.window_log
        };
        debug_assert!(self.window <= 1 << MAX_WINDOW_LOG);
    }

    /// Sizes the tables for a window of `2^window_log` bytes, with
    /// `1 / 2^less` of the rows.
    fn size_tables(&mut self, window_log: u32, less: u32) {
        let (s, l) = self.ways;
        // Up to 2^17 rows (2^18 of the short key for windows over 512 KiB),
        // in tables of at most twice as many entries as window positions.
        let log = |ways: u8, max: u32| (window_log + 1 - ways.trailing_zeros()).min(max) - less;
        self.short_log = log(s, if window_log > 19 { 18 } else { 17 });
        self.long_log = log(l, 17);
        for (t, rows, ways) in [
            (&mut self.short, self.short_log, s),
            (&mut self.long, self.long_log, l),
        ] {
            let n = usize::from(ways) << rows;
            if t.len() < n {
                t.reset_zeroed(n);
            }
        }
    }

    /// Puts the positions of the prefix `buf[start..end]` into the tables,
    /// where `start` is that of [`start`](Self::start): the end of a
    /// multithreaded frame's previous job, or a dictionary, which the
    /// frame's content follows.
    pub(crate) fn load_prefix(&mut self, buf: &[u8], start: usize, end: usize) {
        assert!(self.on && start <= end && end <= buf.len());
        debug_assert!(self.next == start && self.done == 0);
        self.make_room(start, end);
        self.done = (end - start) as u64;
        match self.ways {
            (1, 2) => load::<1, 2>(self, buf, start, end),
            (2, 2) => load::<2, 2>(self, buf, start, end),
            (2, 4) => load::<2, 4>(self, buf, start, end),
            own_opt::WAYS => {
                load::<{ own_opt::WAYS.0 as usize }, { own_opt::WAYS.1 as usize }>(
                    self, buf, start, end,
                );
                if end - start >= 8 {
                    own_opt::load(self, buf, start, end - 8);
                }
            }
            (4, 8) => load::<4, 8>(self, buf, start, end),
            (4, 16) => load::<4, 16>(self, buf, start, end),
            (4, 32) => load::<4, 32>(self, buf, start, end),
            w => unreachable!("no search of {w:?} ways"),
        }
    }

    /// Makes the numbers of `start..end`, the frame's next bytes, fit, and
    /// notes that they are used (so that the next frame's are above them).
    fn make_room(&mut self, start: usize, end: usize) {
        if start.wrapping_sub(self.origin) + (end - start) >= 1 << NUM_BITS {
            self.rebase(start);
        }
        self.end_num = end.wrapping_sub(self.origin) as u32;
    }

    /// The buffer's content from `by` on was moved to its start: the frame
    /// goes on there, and nothing before it is used any more. At least the
    /// window's bytes before the next block must be left. (A dictionary is
    /// then out of reach.)
    pub(crate) fn slide(&mut self, by: usize) {
        // (below 0 when the numbers were lowered past it)
        let num = (by.wrapping_sub(self.origin) as isize).max(0) as u32;
        self.first = self.first.max(num);
        self.first_in = self.first_in.max(num);
        self.dict = None;
        self.origin = self.origin.wrapping_sub(by);
        self.next = self.next.saturating_sub(by);
    }

    /// Lowers every number so that the block starting at `start` gets the
    /// number just above the window.
    #[cold]
    fn rebase(&mut self, start: usize) {
        let num = start.wrapping_sub(self.origin) as u32;
        let new = (num - self.first).min(self.window) + 1;
        let delta = num - new;
        for t in [&mut self.short, &mut self.long, &mut self.third] {
            for e in t.iter_mut() {
                let n = *e & ((1 << NUM_BITS) - 1);
                *e = if n > delta { *e - delta } else { 0 };
            }
        }
        self.first = self.first.saturating_sub(delta).max(1);
        self.first_in = self.first_in.saturating_sub(delta).max(1);
        self.origin = self.origin.wrapping_add(delta as usize);
    }
}

/// Finds the sequences of the block `buf[start..end]`, the next one of the
/// frame started with [`OwnFinder::start`]; updates all three repeat
/// offsets and returns the number of trailing literals. `opt`: the optimal
/// parser's state, if the frame needs it ([`OwnFinder::optimal`]).
#[inline(never)]
pub(crate) fn compress_block(
    f: &mut OwnFinder,
    opt: Option<&mut OptState>,
    ss: &mut SeqStore,
    rep: &mut [u32; 3],
    buf: &[u8],
    start: usize,
    end: usize,
) -> usize {
    assert!(f.on && start <= end && end <= buf.len());
    assert!(end - start <= super::params::BLOCKSIZE_MAX);
    f.make_room(start, end);
    let wide = crate::cpu::avx2();
    if let Some(ultra) = f.optimal {
        let st = opt.expect("optimal parser state");
        f.done += (end - start) as u64;
        return own_opt::block(f, st, ultra, ss, rep, buf, start, end, wide);
    }
    let trailing = match f.ways {
        (1, 2) => block::<1, 2>(f, ss, rep, buf, start, end, wide),
        (2, 2) => block::<2, 2>(f, ss, rep, buf, start, end, wide),
        (2, 4) => block::<2, 4>(f, ss, rep, buf, start, end, wide),
        (4, 8) => block::<4, 8>(f, ss, rep, buf, start, end, wide),
        (4, 16) => block::<4, 16>(f, ss, rep, buf, start, end, wide),
        (4, 32) => block::<4, 32>(f, ss, rep, buf, start, end, wide),
        w => unreachable!("no search of {w:?} ways"),
    };
    f.done += (end - start) as u64;
    trailing
}

/// The tables of `f` for a block in `buf`.
pub(super) fn tables<const S: usize, const L: usize>(
    f: &mut OwnFinder,
    buf: &[u8],
) -> Tables<S, L> {
    // These make the raw-pointer accesses of `Tables` sound.
    assert!(f.short.len() >= S << f.short_log && f.long.len() >= L << f.long_log);
    assert!((1..=31).contains(&f.short_log) && (1..=31).contains(&f.long_log));
    Tables {
        base: buf.as_ptr().wrapping_add(f.origin),
        short: f.short.as_mut_ptr().cast(),
        long: f.long.as_mut_ptr().cast(),
        short_shr: 64 - f.short_log - TAG_BITS,
        long_shr: 64 - f.long_log - TAG_BITS,
        short_mul: PRIME_SHORT << f.short_shift,
        ahead: if (S << f.short_log) + (L << f.long_log) >= PREFETCH_MIN_ENTRIES {
            PREFETCH_AHEAD
        } else {
            0
        },
    }
}

/// See [`OwnFinder::load_prefix`].
fn load<const S: usize, const L: usize>(f: &mut OwnFinder, buf: &[u8], start: usize, end: usize) {
    let Some(last) = end.checked_sub(8).filter(|&l| l >= start) else {
        return; // (the first block indexes a few bytes before it)
    };
    assert!(end <= buf.len() && end.wrapping_sub(f.origin) < 1 << NUM_BITS);
    let t = tables::<S, L>(f, buf);
    let num = |pos: usize| pos.wrapping_sub(f.origin);
    // (every position: with fewer, the time saved isn't worth the size, #195)
    for p in num(start)..=num(last) {
        // SAFETY: 8 bytes from `last` on, and so from `p` on, are in `buf`.
        unsafe {
            t.prefetch::<true>(p, num(last));
            t.insert::<true>(t.look(p), p);
        }
    }
    f.next = end - 7;
}

fn block<const S: usize, const L: usize>(
    f: &mut OwnFinder,
    ss: &mut SeqStore,
    rep: &mut [u32; 3],
    buf: &[u8],
    start: usize,
    end: usize,
    wide: bool,
) -> usize {
    if end - start < 8 {
        return end - start;
    }
    // This makes the raw-pointer accesses of `span` sound (with those of
    // `tables`).
    assert!(f.first >= 1 && f.origin.wrapping_add(f.first as usize) <= start);
    assert!(end.wrapping_sub(f.origin) < 1 << NUM_BITS);
    ss.reserve(end - start);
    let t = tables::<S, L>(f, buf);
    let d = dict_rows::<S, L>(f, start);
    let (first, window) = (f.first as usize, f.window as usize);
    let num = |pos: usize| pos.wrapping_sub(f.origin);
    // The last positions of the previous block had no 8 bytes to hash.
    for p in num(f.next.max(start.saturating_sub(16)))..num(start) {
        // SAFETY: 8 bytes from `p` on are before `start + 8 <= end`.
        unsafe { t.insert::<true>(t.look(p), p) };
    }
    let mut at = Parse {
        anchor: num(start),
        // (one of a dictionary may reach back further than the window)
        rep: rep.map(|r| if r == 0 || r > f.window { NO_REP } else { r }),
        covered: 0,
        long: 0,
    };
    let with_dict = d.end != 0;
    let lim = Limits {
        dict: d,
        first,
        first_in: f.first_in as usize,
        window,
        end: num(end),
        origin: f.origin,
        step: f.step,
    };
    loop {
        let from = at.anchor;
        // SAFETY: the assertions above; `ss` has room for the block's
        // sequences (`reserve`), each at least 4 bytes long. The CPU has
        // the features of the `wide` variants (`cpu::avx2`).
        let more = unsafe {
            match (wide, f.use_long) {
                #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
                (true, true) if with_dict => {
                    span_avx2::<S, L, true, true>(&t, &lim, &mut at, ss, buf)
                }
                #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
                (true, false) if with_dict => {
                    span_avx2::<S, L, false, true>(&t, &lim, &mut at, ss, buf)
                }
                (_, true) if with_dict => span_any::<S, L, true, true>(&t, &lim, &mut at, ss, buf),
                (_, false) if with_dict => {
                    span_any::<S, L, false, true>(&t, &lim, &mut at, ss, buf)
                }
                #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
                (true, true) => span_avx2::<S, L, true, false>(&t, &lim, &mut at, ss, buf),
                #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
                (true, false) => span_avx2::<S, L, false, false>(&t, &lim, &mut at, ss, buf),
                (_, true) => span_any::<S, L, true, false>(&t, &lim, &mut at, ss, buf),
                (_, false) => span_any::<S, L, false, false>(&t, &lim, &mut at, ss, buf),
            }
        };
        if !more {
            break;
        }
        // The long table pays when its matches cover enough of the span,
        // or are most of what was found.
        let early = if f.done + ((from - num(start)) as u64) < 1 << 17 {
            2
        } else {
            1
        };
        let cheap = if L > 2 { 1 } else { 2 };
        f.use_long =
            4 * early * cheap * at.long >= at.anchor - from || 3 * at.long >= 2 * at.covered;
    }
    f.next = end - 7;
    *rep = at.rep.map(|r| if r == NO_REP { 0 } else { r });
    lim.end - at.anchor
}

/// An invalid repeat offset (0 outside of this module): those of a
/// multithreaded frame's jobs after the first, until matches replace them.
/// Larger than any distance, so that the checks against the frame's start
/// reject it.
const NO_REP: u32 = u32::MAX;

/// The parse between two spans (positions as numbers).
struct Parse {
    anchor: usize,
    rep: [u32; 3],
    /// Bytes of the span in matches, and in matches of 8 bytes or more.
    covered: usize,
    long: usize,
}

/// What stays the same in a block (positions as numbers).
struct Limits<const S: usize, const L: usize> {
    dict: DictRows<S, L>,
    first: usize,
    /// The lowest number in the tables.
    first_in: usize,
    window: usize,
    end: usize,
    origin: usize,
    step: usize,
}

/// The bytes at a position and the hashes of its keys: a row number over
/// the 8 bits of the tag.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub(super) word: u64,
    pub(super) short: usize,
    pub(super) long: usize,
}

/// The tables, for one block: `2^short_log` rows of `S` entries and
/// `2^long_log` of `L`. The byte at number `n` is `base + n`.
#[derive(Clone, Copy)]
pub(super) struct Tables<const S: usize, const L: usize> {
    pub(super) base: *const u8,
    pub(super) short: *mut [u32; S],
    pub(super) long: *mut [u32; L],
    short_shr: u32,
    long_shr: u32,
    short_mul: u64,
    /// Prefetch the rows of the position this far ahead (0: don't).
    ahead: usize,
}

impl<const S: usize, const L: usize> Tables<S, L> {
    /// The long key is 7 bytes for the optimal parser ([`own_opt`]), else 8.
    const LONG_MUL: u64 = if S == own_opt::WAYS.0 as usize {
        PRIME8 << own_opt::LONG_SHIFT
    } else {
        PRIME8
    };

    /// # Safety
    /// 8 bytes at number `at` must be readable.
    #[inline(always)]
    pub(super) unsafe fn look(&self, at: usize) -> Look {
        // SAFETY: per the caller.
        let word = unsafe { read_le64(self.base.wrapping_add(at)) };
        Look {
            word,
            short: (word.wrapping_mul(self.short_mul) >> self.short_shr) as usize,
            long: (word.wrapping_mul(Self::LONG_MUL) >> self.long_shr) as usize,
        }
    }

    /// Puts the position `at` first in its rows.
    ///
    /// # Safety
    /// `look` comes from [`look`](Self::look).
    #[inline(always)]
    pub(super) unsafe fn insert<const BOTH: bool>(&self, look: Look, at: usize) {
        // SAFETY: a hash's bits over the tag are a row's number.
        unsafe {
            push(self.short.add(look.short >> TAG_BITS), key(look.short, at));
            if BOTH {
                push(self.long.add(look.long >> TAG_BITS), key(look.long, at));
            }
        }
    }

    /// Prefetches the rows of the position [`ahead`](Self::ahead) of `at`.
    ///
    /// # Safety
    /// 8 bytes at number `last >= at` must be readable.
    #[inline(always)]
    unsafe fn prefetch<const BOTH: bool>(&self, at: usize, last: usize) {
        if self.ahead != 0 {
            // SAFETY: per the caller.
            let look = unsafe { self.look((at + self.ahead).min(last)) };
            prefetch_l1(self.short.wrapping_add(look.short >> TAG_BITS).cast());
            if BOTH {
                let row = self.long.wrapping_add(look.long >> TAG_BITS);
                prefetch_l1(row.cast());
                if L > 16 {
                    prefetch_l1(row.cast::<u8>().wrapping_add(64));
                }
            }
        }
    }
}

/// The dictionary's tables ([`DictTables`]) for one block: an entry's
/// number in the block is its number in them plus `shift`.
pub(super) struct DictRows<const S: usize, const L: usize> {
    short: *const [u32; S],
    long: *const [u32; L],
    /// The table of 3-byte matches, if the search has one.
    third: *const u32,
    short_shr: u32,
    long_shr: u32,
    short_mul: u64,
    shift: isize,
    /// The number after the dictionary's last; 0 without one.
    pub(super) end: usize,
    /// Prefetch the rows of positions ahead.
    prefetch: bool,
}

/// What the dictionary's rows hold for a position: its rows, and which
/// entries have the right tag, as bit masks.
#[derive(Clone, Copy)]
pub(super) struct DictHits {
    pub(super) short: *const u32,
    pub(super) long: *const u32,
    pub(super) smask: u32,
    pub(super) lmask: u32,
}

/// The rows of the dictionary of `f` for a block at `start`, if any of it
/// is in reach.
pub(super) fn dict_rows<const S: usize, const L: usize>(
    f: &OwnFinder,
    start: usize,
) -> DictRows<S, L> {
    let none = DictRows {
        short: core::ptr::null(),
        long: core::ptr::null(),
        third: core::ptr::null(),
        short_shr: 0,
        long_shr: 0,
        short_mul: 0,
        shift: 0,
        end: 0,
        prefetch: false,
    };
    let Some(d) = f
        .dict
        .as_deref()
        .filter(|d| start < d.len + f.window as usize)
    else {
        return none;
    };
    // These make the raw-pointer accesses of `DictRows` sound.
    assert!(d.ways == (S as u8, L as u8) && d.short_shift == f.short_shift);
    assert!(d.short.len() >= S << d.short_log && d.long.len() >= L << d.long_log);
    assert!((1..=31).contains(&d.short_log) && (1..=31).contains(&d.long_log));
    assert!(d.len <= start);
    DictRows {
        short: d.short.as_ptr().cast(),
        long: d.long.as_ptr().cast(),
        third: if d.optimal.is_some() {
            assert!(d.third.len() == 1 << own_opt::THIRD_LOG);
            d.third.as_ptr()
        } else {
            core::ptr::null()
        },
        short_shr: 64 - d.short_log - TAG_BITS,
        long_shr: 64 - d.long_log - TAG_BITS,
        short_mul: PRIME_SHORT << d.short_shift,
        // The position `e - 1` has the number `e - 1 - origin`.
        shift: 0usize.wrapping_sub(f.origin).wrapping_sub(1) as isize,
        end: d.len + 1,
        prefetch: d.len >= DICT_PREFETCH_MIN,
    }
}

impl<const S: usize, const L: usize> DictRows<S, L> {
    /// The hashes of the keys at the start of `word`, as in [`Look`].
    #[inline(always)]
    fn hashes(&self, word: u64) -> (usize, usize) {
        (
            (word.wrapping_mul(self.short_mul) >> self.short_shr) as usize,
            (word.wrapping_mul(Tables::<S, L>::LONG_MUL) >> self.long_shr) as usize,
        )
    }

    /// Searches the rows of `word` for entries of numbers from `low` on.
    ///
    /// # Safety
    /// There is a dictionary (`end != 0`), and with `WIDE` the CPU has AVX2.
    // (out of line on 32-bit x86: inlined, it makes rustc 1.100 and 1.101 crash
    // for i686-pc-windows-msvc when optimizing with debug assertions)
    #[cfg_attr(target_arch = "x86", inline(never))]
    #[cfg_attr(not(target_arch = "x86"), inline(always))]
    pub(super) unsafe fn search<const BOTH: bool, const WIDE: bool>(
        &self,
        word: u64,
        low: usize,
    ) -> DictHits {
        let (s, l) = self.hashes(word);
        let (from, reach) = self.range(low);
        // SAFETY: a hash's bits over the tag are a row's number.
        unsafe {
            let short = self.short.add(s >> TAG_BITS);
            let long = self.long.add(l >> TAG_BITS);
            DictHits {
                short: short.cast(),
                long: long.cast(),
                smask: hits::<S, WIDE>(short, key(s, from), reach),
                lmask: if BOTH {
                    hits::<L, WIDE>(long, key(l, from), reach)
                } else {
                    0
                },
            }
        }
    }

    /// The dictionary's own numbers of those from `low` on: the lowest, and
    /// how many.
    #[inline(always)]
    fn range(&self, low: usize) -> (usize, u32) {
        let from = ((low as isize - self.shift).max(1) as usize).min(self.end);
        (from, (self.end - from) as u32)
    }

    /// The position of the 3-byte table's entry `hash` with the tag `tag`, if
    /// it is from number `low` on.
    ///
    /// # Safety
    /// There is a dictionary of the optimal parser, and `hash` is below
    /// `2^THIRD_LOG`.
    #[inline(always)]
    pub(super) unsafe fn third(&self, hash: usize, tag: u32, low: usize) -> Option<usize> {
        let (from, reach) = self.range(low);
        // SAFETY: per the caller.
        let e = unsafe { *self.third.add(hash) };
        (e.wrapping_sub(tag | from as u32) < reach).then(|| self.number(e))
    }

    /// Prefetches the rows of a position some way after `at`.
    ///
    /// # Safety
    /// 8 bytes at number `last >= at` of `base` must be readable.
    #[inline(always)]
    pub(super) unsafe fn ahead<const BOTH: bool>(&self, base: *const u8, at: usize, last: usize) {
        if self.prefetch {
            // SAFETY: per the caller.
            let word = unsafe { read_le64(base.wrapping_add((at + PREFETCH_AHEAD).min(last))) };
            let (s, l) = self.hashes(word);
            prefetch_l1(self.short.wrapping_add(s >> TAG_BITS).cast());
            if BOTH {
                prefetch_l1(self.long.wrapping_add(l >> TAG_BITS).cast());
            }
        }
    }

    /// The number of the block that `entry` is.
    #[inline(always)]
    pub(super) fn number(&self, entry: u32) -> usize {
        ((entry & ((1 << NUM_BITS) - 1)) as isize + self.shift) as usize
    }
}

/// The entry of number `at` under the tag of `hash`.
#[inline(always)]
pub(super) fn key(hash: usize, at: usize) -> u32 {
    (hash as u32) << NUM_BITS | at as u32
}

/// Inserts `entry` at the front of the row, dropping the last.
///
/// # Safety
/// `row` must be valid.
#[inline(always)]
unsafe fn push<const W: usize>(row: *mut [u32; W], entry: u32) {
    let row = row.cast::<u32>();
    // SAFETY: `W` entries, per the caller.
    unsafe {
        core::ptr::copy(row, row.add(1), W - 1);
        *row = entry;
    }
}

/// The entries of the row with the tag of `low` and a number from `low`'s
/// to `reach` above it, exclusive, as a bit mask.
///
/// # Safety
/// `row` must be valid, and with `WIDE` the CPU must have AVX2.
#[inline(always)]
pub(super) unsafe fn hits<const W: usize, const WIDE: bool>(
    row: *const [u32; W],
    low: u32,
    reach: u32,
) -> u32 {
    let row = row.cast::<u32>();
    let mut mask = 0;
    #[cfg(target_arch = "x86_64")]
    if W >= 8 && WIDE {
        use core::arch::x86_64::{
            __m256i, _mm256_castsi256_ps, _mm256_cmpgt_epi32, _mm256_loadu_si256,
            _mm256_movemask_ps, _mm256_set1_epi32, _mm256_sub_epi32,
        };
        // SAFETY: the CPU has AVX2 (caller); `W` is a multiple of 8.
        unsafe {
            // unsigned `entry - low < reach`, with the sign bits flipped
            let l = _mm256_set1_epi32((low ^ 0x8000_0000) as i32);
            let r = _mm256_set1_epi32((reach ^ 0x8000_0000) as i32);
            let mut i = 0;
            while i < W {
                let e = _mm256_loadu_si256(row.add(i).cast::<__m256i>());
                let hit = _mm256_cmpgt_epi32(r, _mm256_sub_epi32(e, l));
                mask |= (_mm256_movemask_ps(_mm256_castsi256_ps(hit)) as u32) << i;
                i += 8;
            }
        }
        return mask;
    }
    #[cfg(target_arch = "x86_64")]
    if W >= 4 {
        use core::arch::x86_64::{
            __m128i, _mm_castsi128_ps, _mm_cmpgt_epi32, _mm_loadu_si128, _mm_movemask_ps,
            _mm_set1_epi32, _mm_sub_epi32,
        };
        // SAFETY: SSE2 is in the x86-64 baseline; `W` is a multiple of 4.
        unsafe {
            let l = _mm_set1_epi32((low ^ 0x8000_0000) as i32);
            let r = _mm_set1_epi32((reach ^ 0x8000_0000) as i32);
            let mut i = 0;
            while i < W {
                let e = _mm_loadu_si128(row.add(i).cast::<__m128i>());
                let hit = _mm_cmpgt_epi32(r, _mm_sub_epi32(e, l));
                mask |= (_mm_movemask_ps(_mm_castsi128_ps(hit)) as u32) << i;
                i += 4;
            }
        }
        return mask;
    }
    for i in 0..W {
        // SAFETY: per the caller.
        let e = unsafe { *row.add(i) };
        mask |= u32::from(e.wrapping_sub(low) < reach) << i;
    }
    mask
}

/// The estimated gain of a match: 8 for each byte, less twice the bits of
/// the offset.
#[inline(always)]
fn gain(len: usize, off_base: u32) -> i32 {
    8 * len as i32 - 2 * (31 - (off_base | 1).leading_zeros()) as i32
}

/// How many bytes before `p` equal those `dist` before them, at most `max`.
///
/// # Safety
/// `max <= before`, the readable bytes before `p - dist`.
#[inline(always)]
unsafe fn equal_before(p: *const u8, dist: usize, max: usize, before: usize) -> usize {
    debug_assert!(max <= before);
    // SAFETY: `n + 8 <= before` where 8 bytes are read, else `n < max`.
    unsafe {
        let mut n = 0;
        while n + 8 <= before {
            let q = p.sub(n + 8);
            let diff = read_le64(q) ^ read_le64(q.sub(dist));
            n += (diff.leading_zeros() >> 3) as usize;
            if diff != 0 || n >= max {
                return n.min(max);
            }
        }
        while n < max && *p.sub(n + 1) == *p.sub(n + 1 + dist) {
            n += 1;
        }
        n
    }
}

/// A match found: at number `at`, with `off_base` as [`SeqStore`] has it.
#[derive(Clone, Copy)]
struct Match {
    at: usize,
    len: usize,
    dist: u32,
    off_base: u32,
}

/// A stored sequence, to take it back: its match's start, the first of its
/// literals and the repeat offsets before it.
#[derive(Clone, Copy)]
struct Past {
    from: usize,
    anchor: usize,
    rep: [u32; 3],
}
/// How many sequences a match can replace (a power of two).
const PAST: usize = 8;

/// [`span`] for any CPU.
///
/// # Safety
/// As [`span`].
#[inline(never)]
unsafe fn span_any<const S: usize, const L: usize, const BOTH: bool, const DICT: bool>(
    t: &Tables<S, L>,
    lim: &Limits<S, L>,
    p: &mut Parse,
    ss: &mut SeqStore,
    buf: &[u8],
) -> bool {
    // SAFETY: per the caller.
    unsafe { span::<S, L, BOTH, false, DICT>(t, lim, p, ss, buf) }
}

/// [`span`] with AVX2, BMI1, BMI2 and LZCNT.
///
/// # Safety
/// As [`span`], on a CPU with these features.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline(never)]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn span_avx2<const S: usize, const L: usize, const BOTH: bool, const DICT: bool>(
    t: &Tables<S, L>,
    lim: &Limits<S, L>,
    p: &mut Parse,
    ss: &mut SeqStore,
    buf: &[u8],
) -> bool {
    // SAFETY: per the caller.
    unsafe { span::<S, L, BOTH, true, DICT>(t, lim, p, ss, buf) }
}

/// Parses [`SPAN`] bytes or a little more; without `BOTH`, with the short
/// table only; with `DICT`, also searches the dictionary's rows. Returns
/// whether the block goes on.
///
/// # Safety
/// `t` and, with `DICT`, `lim.dict` are as their docs say, `t` with entries only of
/// numbers below `lim.first_in >= lim.first` (never used) or of bytes of the frame before `p.anchor`; the frame's
/// bytes from `lim.first` to `lim.end` are in `buf`, `p.anchor` is one of
/// them, `lim.end - lim.first >= 8`, the repeat offsets reach no byte before
/// `lim.first` from `p.anchor` (but for the frame's initial ones), and `ss`
/// has room for the rest of the block.
#[inline(always)]
unsafe fn span<
    const S: usize,
    const L: usize,
    const BOTH: bool,
    const WIDE: bool,
    const DICT: bool,
>(
    t: &Tables<S, L>,
    lim: &Limits<S, L>,
    p: &mut Parse,
    ss: &mut SeqStore,
    buf: &[u8],
) -> bool {
    let t = *t;
    let d = &lim.dict;
    let Limits {
        first,
        first_in,
        window,
        end,
        origin,
        step,
        ..
    } = *lim;
    let base = t.base;
    let later = if !BOTH {
        LATER_SHORT_ONLY
    } else if L > 8 {
        LATER_DEEP
    } else {
        LATER
    };
    let [mut rep0, mut rep1, mut rep2] = p.rep;
    let (mut covered, mut long) = (0, 0);
    let mut more = true;
    let last = end - 8;
    let mut anchor = p.anchor;
    let stop = (anchor + SPAN).min(end);
    let mut past = [Past {
        from: 0,
        anchor: 0,
        rep: [0; 3],
    }; PAST];
    let (mut at_past, mut kept) = (0usize, 0usize);
    // The lowest number for matches of positions up to `n + MARGIN`.
    let low_for = |n: usize| (n + MARGIN).saturating_sub(window).max(first);
    // The same for the frame's tables.
    let own_low = |low: usize| if DICT { low.max(first_in) } else { low };
    // SAFETY (whole block): 8 bytes are read only at numbers up to `last`
    // and at lower ones from `first` on: a match's is at least
    // `low >= first`, a repeat offset is checked against `first` or was
    // that of a match before. A match's distance is at most `window` since
    // no position over `cap <= limit + MARGIN` is searched with the `low`
    // of `limit`. `count` compares up to `end`.
    unsafe {
        let iend = base.wrapping_add(end);
        let read4 = |n: usize| u32::from_le(read32(base.wrapping_add(n)));
        'span: while anchor < stop {
            let mut at = anchor;
            let mut low = low_for(anchor);
            let mut cap = last.min(anchor + MARGIN);
            let mut best = Match {
                at,
                len: 0,
                dist: 0,
                off_base: 0,
            };
            let mut need = FIRST_GAIN;
            // (the byte before is a harmless stand-in for the scan: the
            // repeat offsets are checked again after it)
            let scan_rep = if rep0 == NO_REP { 1 } else { rep0 as usize };
            let mut left = step;
            loop {
                let look = if best.len != 0 || at == anchor {
                    if at > cap {
                        if best.len == 0 {
                            more = false;
                            break 'span;
                        }
                        break;
                    }
                    t.prefetch::<BOTH>(at, last);
                    if DICT {
                        d.ahead::<BOTH>(base, at, last);
                    }
                    t.look(at)
                } else {
                    // Most positions have nothing: a small loop for them.
                    // The stride grows by one every 256 bytes.
                    'scan: loop {
                        if at > last {
                            more = false;
                            break 'span;
                        }
                        let stride = ((at - anchor) >> 8) + 1;
                        let limit = anchor + (stride << 8);
                        low = low_for(limit);
                        cap = last.min(limit + MARGIN);
                        let limit = limit.min(last + 1);
                        while at < limit {
                            t.prefetch::<BOTH>(at, last);
                            if DICT {
                                d.ahead::<BOTH>(base, at, last);
                            }
                            let look = t.look(at);
                            let dict_low = low;
                            let low = own_low(low);
                            let reach = (at - low) as u32;
                            let srow = t.short.add(look.short >> TAG_BITS);
                            let lrow = t.long.add(look.long >> TAG_BITS);
                            let mut hit = hits::<S, WIDE>(srow, key(look.short, low), reach);
                            if BOTH {
                                hit |= hits::<L, WIDE>(lrow, key(look.long, low), reach);
                            }
                            if DICT {
                                let h = d.search::<BOTH, WIDE>(look.word, dict_low);
                                hit |= h.smask | h.lmask;
                            }
                            let again = read4(at - scan_rep) == look.word as u32;
                            if (hit != 0) | again {
                                break 'scan look;
                            }
                            t.insert::<BOTH>(look, at);
                            at += stride;
                        }
                    }
                };
                let ip = base.wrapping_add(at);
                // (a block can start below `low` of the window's limit only
                // when `at == first`)
                let dict_low = low;
                let low = own_low(low);
                let reach = (at - low) as u32;
                let srow = t.short.add(look.short >> TAG_BITS);
                let lrow = t.long.add(look.long >> TAG_BITS);
                let smask = hits::<S, WIDE>(srow, key(look.short, low), reach);
                let lmask = if BOTH {
                    hits::<L, WIDE>(lrow, key(look.long, low), reach)
                } else {
                    0
                };
                let mut better = false;
                // Repeat offsets: without literals before the match, codes 1
                // and 2 are the second and the third.
                let ll0 = at == anchor;
                let reps = if ll0 {
                    [rep1, rep2, NO_REP]
                } else {
                    [rep0, rep1, rep2]
                };
                for (i, rep) in reps.into_iter().enumerate() {
                    if rep as usize <= at - first && read4(at - rep as usize) == look.word as u32 {
                        let len = 4 + count(ip.add(4), ip.add(4).sub(rep as usize), iend);
                        let g = gain(len, i as u32 + 1);
                        if g > need {
                            need = g;
                            better = true;
                            best = Match {
                                at,
                                len,
                                dist: rep,
                                off_base: i as u32 + 1,
                            };
                        }
                    }
                }
                // the longest match, the nearest of equal ones
                let mut len = 0;
                let mut from = low;
                let mut m = lmask;
                if L <= 2 && m != 0 {
                    // Both ways, without a branch on which one hit: the
                    // other stands for `low` instead (a match there, if
                    // any, is as good as an entry's).
                    for i in 0..L {
                        let e = (*lrow.cast::<u32>().add(i)).wrapping_sub(key(look.long, low));
                        let c = low + select_unpredictable(e < reach, e, 0) as usize;
                        if read_le64(base.wrapping_add(c)) == look.word {
                            let n = 8 + count(ip.add(8), base.wrapping_add(c + 8), iend);
                            if n > len {
                                (len, from) = (n, c);
                            }
                        }
                    }
                    m = 0;
                }
                while m != 0 {
                    let i = m.trailing_zeros() as usize;
                    m &= m - 1;
                    let e = (*lrow.cast::<u32>().add(i)) as usize & ((1 << NUM_BITS) - 1);
                    if read_le64(base.wrapping_add(e)) == look.word {
                        let n = 8 + count(ip.add(8), base.wrapping_add(e + 8), iend);
                        if n > len {
                            (len, from) = (n, e);
                        }
                    }
                }
                // The dictionary's: the same again, a farther match only when
                // it is longer.
                let mut dict = (0, 0);
                if DICT {
                    let h = d.search::<BOTH, WIDE>(look.word, dict_low);
                    let mut m = h.lmask;
                    while m != 0 {
                        let c = d.number(*h.long.add(m.trailing_zeros() as usize));
                        m &= m - 1;
                        if read_le64(base.wrapping_add(c)) == look.word {
                            let n = 8 + count(ip.add(8), base.wrapping_add(c + 8), iend);
                            if n > len {
                                (len, from) = (n, c);
                            }
                        }
                    }
                    let mut m = if (len == 0) & (best.len < 10) {
                        h.smask
                    } else {
                        0
                    };
                    while m != 0 {
                        let c = d.number(*h.short.add(m.trailing_zeros() as usize));
                        m &= m - 1;
                        let diff = read_le64(base.wrapping_add(c)) ^ look.word;
                        let n = if diff == 0 {
                            8 + count(ip.add(8), base.wrapping_add(c + 8), iend)
                        } else {
                            (diff.trailing_zeros() >> 3) as usize
                        };
                        if n > dict.0 {
                            dict = (n, c);
                        }
                    }
                }
                if (len == 0) & (best.len < 10) & (smask != 0) {
                    // every way, as above
                    for i in 0..S {
                        let e = (*srow.cast::<u32>().add(i)).wrapping_sub(key(look.short, low));
                        let c = low + select_unpredictable(e < reach, e, 0) as usize;
                        let diff = read_le64(base.wrapping_add(c)) ^ look.word;
                        let n = (diff.trailing_zeros() >> 3) as usize;
                        (len, from) = select_unpredictable(n > len, (n, c), (len, from));
                    }
                    if len == 8 {
                        len += count(ip.add(8), base.wrapping_add(from + 8), iend);
                    }
                }
                if DICT && dict.0 > len {
                    (len, from) = dict;
                }
                t.insert::<BOTH>(look, at);
                if len >= 4 {
                    let dist = (at - from) as u32;
                    let g = gain(len, dist + REP_NUM);
                    if g > need {
                        need = g;
                        better = true;
                        best = Match {
                            at,
                            len,
                            dist,
                            off_base: dist + REP_NUM,
                        };
                    }
                }
                if best.len == 0 {
                    at += ((at - anchor) >> 8) + 1;
                    continue;
                }
                at += 1;
                need += later;
                left = if better { step } else { left - 1 };
                if left == 0 {
                    break;
                }
            }
            let Match {
                at: mut from,
                mut len,
                dist,
                mut off_base,
            } = best;
            let to = from + len;
            // Extend backwards (a repeat offset keeps a literal before it:
            // without one, its code means another offset).
            let floor = if off_base > REP_NUM {
                anchor
            } else {
                from.min(anchor + 1)
            };
            // The match may start `before` bytes earlier in the frame, and
            // the distance stays in the window.
            let mut before = from - first - dist as usize;
            let n = equal_before(
                base.wrapping_add(from),
                dist as usize,
                before.min(from - floor),
                before,
            );
            from -= n;
            len += n;
            if from == anchor && off_base > REP_NUM && kept > 0 {
                // The bytes before may be equal too: when all of the last
                // match is, this one replaces it (and so on).
                before -= n;
                while kept > 0 {
                    let last = &past[at_past.wrapping_sub(1) % PAST];
                    // (up to the match and its literals)
                    let n = equal_before(
                        base.wrapping_add(from),
                        dist as usize,
                        before.min(from - last.anchor),
                        before,
                    );
                    if n < from - last.from {
                        break;
                    }
                    kept -= 1;
                    at_past = at_past.wrapping_sub(1);
                    ss.nb_seq -= 1;
                    ss.lit_len -= last.from - last.anchor;
                    anchor = last.anchor;
                    [rep0, rep1, rep2] = last.rep;
                    from -= n;
                    len += n;
                    before -= n;
                    // the earlier repeat offsets may hold this one
                    let ll0 = from == anchor;
                    off_base = if dist == rep0 && !ll0 {
                        1
                    } else if dist == rep1 {
                        2 - u32::from(ll0)
                    } else if dist == rep2 {
                        3 - u32::from(ll0)
                    } else {
                        dist + REP_NUM
                    };
                    if !ll0 {
                        break;
                    }
                }
            }
            past[at_past % PAST] = Past {
                from,
                anchor,
                rep: [rep0, rep1, rep2],
            };
            at_past = at_past.wrapping_add(1);
            let lits = from - anchor;
            // (a length over 16 bits is noted apart in `ss`: not taken back)
            kept = if (len | lits) >> 16 == 0 {
                (kept + 1).min(PAST)
            } else {
                0
            };
            ss.store_seq_unchecked(
                buf,
                origin.wrapping_add(anchor),
                lits,
                origin.wrapping_add(end),
                off_base,
                len,
            );
            match off_base + u32::from(lits == 0) {
                1 => {}
                2 => (rep0, rep1) = (rep1, rep0),
                _ => (rep0, rep1, rep2) = (dist, rep0, rep1),
            }
            covered += len;
            if len >= 8 {
                long += len;
            }
            // Index the match: densely at first, then every fourth position,
            // and of a long one only the start and the end.
            anchor = to;
            let dense = at + if L > 4 { 24 } else { 8 };
            let skip = to.saturating_sub(at) > INDEX_ALL;
            let head = if skip { at + INDEX_HEAD } else { to };
            for (until, skipped) in [(head, true), (to, skip)] {
                if !skipped {
                    break;
                }
                let until = until.min(last + 1);
                while at < until {
                    if at < dense {
                        t.prefetch::<BOTH>(at, last);
                    }
                    t.insert::<BOTH>(t.look(at), at);
                    at += if at < dense { 1 } else { 4 };
                }
                at = at.max(to.saturating_sub(INDEX_TAIL));
            }
        }
    }
    p.anchor = anchor;
    p.rep = [rep0, rep1, rep2];
    p.covered = covered;
    p.long = long;
    more && anchor <= last
}

/// Small inputs, for Miri (the round trips through libzstd and the large
/// inputs are in `zstd-bench`'s `native_mode` tests).
#[cfg(test)]
mod tests {
    use crate::enc::compress::{FrameCompressor, FrameParams, compress_bound};
    use crate::enc::params::{CParamOverrides, CParams, LiteralCompression};
    use crate::{Compressor, EndOp, StreamEncoder};
    use alloc::vec::Vec;

    /// Words, runs, copies from far back and noise.
    fn data(n: usize) -> Vec<u8> {
        let mut x = 0x1234_5678u32;
        let mut d: Vec<u8> = b"match finder, own mode; ".to_vec();
        while d.len() < n {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let len = 4 + (x >> 8) as usize % 40;
            match x % 4 {
                0 | 1 => {
                    let at = (x >> 16) as usize % d.len();
                    for i in 0..len {
                        d.push(d[at + i]);
                    }
                }
                2 => d.resize(d.len() + len, (x >> 24) as u8),
                _ => d.extend_from_slice(&x.to_le_bytes()),
            }
        }
        d.truncate(n);
        d
    }

    fn own(level: i32) -> Compressor {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        c
    }

    #[track_caller]
    fn check(c: &mut Compressor, level: i32, d: &[u8]) {
        c.set_level(level);
        let got = c.compress(d).unwrap();
        assert!(c.inner.as_ref().unwrap().ms.own.on);
        assert!(crate::decompress(&got).unwrap() == d);
        assert!(own(level).compress(d).unwrap() == got, "a new context");
    }

    #[test]
    fn round_trips() {
        let d = data(3000);
        let mut c = own(5);
        // (1, 2), (2, 2), (2, 4) and (4, 8) ways for small windows
        for level in [5, 6, 7, 9, 11, 12, 13] {
            for n in [7, 8, 9, 40, 3000] {
                check(&mut c, level, &d[..n]);
            }
        }
        check(&mut c, 5, &[0; 1500]);
    }

    /// Of the optimal parser's levels, only 11 to 15 for small inputs.
    #[test]
    fn serves_optimal() {
        let cp = crate::enc::params::one_shot_cparams;
        for (level, size, served) in [
            (11, 1000, true),
            (11, 16 << 10, true),
            (12, 1000, true),
            (15, 16 << 10, true),
            (16, 16 << 10, false),
            (14, 17 << 10, false),
            (16, 1 << 20, false),
        ] {
            let cp = cp(level, size);
            assert!(cp.strategy >= crate::Strategy::BtOpt, "L{level} {size}");
            assert_eq!(super::OwnFinder::serves(&cp), served, "L{level} {size}");
        }
    }

    /// The optimal parser over several blocks and windows, with matches
    /// long enough to index only some of their positions, which also cross
    /// blocks; with literals it must not count on compressing, too.
    #[test]
    fn optimal_blocks() {
        let mut d = data(2500);
        d.resize(3700, b'r');
        d.extend_from_within(200..1900);
        let mut c = own(5);
        for (level, wlog) in [(12, 10), (13, 10), (15, 11)] {
            c.set_window_log(wlog).unwrap();
            c.set_level(level);
            let got = c.compress(&d).unwrap();
            assert!(c.inner.as_ref().unwrap().ms.own.optimal.is_some());
            assert!(crate::decompress(&got).unwrap() == d);
            let mut new = own(level);
            new.set_window_log(wlog).unwrap();
            assert!(new.compress(&d).unwrap() == got, "a new context");
        }
        c.set_literal_compression(LiteralCompression::Disabled);
        let got = c.compress(&d).unwrap();
        assert!(crate::decompress(&got).unwrap() == d);
    }

    /// Over 16 KiB: the key by the data, both ways.
    #[test]
    fn short_key() {
        let d = data(17_000);
        check(&mut own(5), 5, &d);
        assert_eq!(super::short_key_len(16, &b"abcd".repeat(5000)), 5);
        let noise: Vec<u8> = (0..20_000u32)
            .map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8)
            .collect();
        assert_eq!(super::short_key_len(16, &noise), 4);
    }

    fn stream(e: &mut StreamEncoder, d: &[u8], piece: usize, flush: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 700];
        let ops = d.chunks(piece).enumerate().map(|(i, p)| {
            let f = flush != 0 && i % flush == 0;
            (p, if f { EndOp::Flush } else { EndOp::Continue })
        });
        for (mut p, op) in ops.chain([(&[][..], EndOp::End)]) {
            loop {
                let r = e.compress(p, &mut buf, op).unwrap();
                p = &p[r.read..];
                out.extend_from_slice(&buf[..r.written]);
                if p.is_empty() && (op == EndOp::Continue || r.remaining == 0) {
                    break;
                }
            }
        }
        out
    }

    /// Streams of several windows: the buffer's end is reached, and the
    /// window moves back, many times. The pieces of the input don't matter.
    #[test]
    fn streams() {
        let d = data(9000);
        let mut e = StreamEncoder::new(5);
        e.set_libzstd_identical(false).unwrap();
        for (level, flush) in [(5, 0), (9, 0), (6, 3), (13, 0), (12, 3)] {
            e.set_level(level);
            // (the optimal parser is for small frames)
            let size = (level > 11).then_some(d.len() as u64);
            e.set_pledged_src_size(size).unwrap();
            e.set_window_log(10).unwrap();
            let a = stream(&mut e, &d, 700, flush);
            assert!(crate::decompress(&a).unwrap() == d);
            if flush == 0 {
                e.set_pledged_src_size(size).unwrap();
                assert!(stream(&mut e, &d, 5000, 0) == a, "other pieces");
            }
        }
    }

    /// Own frames make none of libzstd's tables, free those that don't fit
    /// the parameters, and keep those that do; frames with libzstd's finders
    /// in between come out as from a new context.
    #[test]
    fn libzstd_tables() {
        let d = data(2500);
        let mut c = own(5);
        let len = |c: &Compressor| {
            let ms = &c.inner.as_ref().unwrap().ms;
            [
                ms.hash_table.len(),
                ms.chain_table.len() + ms.tag_table.len(),
            ]
        };
        check(&mut c, 5, &d);
        assert_eq!(len(&c), [0, 0]);
        for (level, freed) in [(6, false), (7, true), (9, false)] {
            c.set_level(level);
            c.set_libzstd_identical(true);
            assert!(c.compress(&d).unwrap() == crate::compress(&d, level).unwrap());
            let made = len(&c);
            assert!(made[0] > 0 && made[1] > 0);
            c.set_libzstd_identical(false);
            check(&mut c, if freed { 5 } else { level }, &d);
            assert_eq!(len(&c), if freed { [0, 0] } else { made });
            c.set_level(level);
            c.set_libzstd_identical(true);
            assert!(c.compress(&d).unwrap() == crate::compress(&d, level).unwrap());
            c.set_libzstd_identical(false);
        }
    }

    /// Jobs as the multithreaded compressor's (`mt::run_job`), but smaller:
    /// each after the first has a prefix and no valid repeat offsets.
    #[test]
    fn jobs_with_prefixes() {
        let mut slot = None;
        let mut d = data(4000);
        d.resize(6000, b'r'); // runs: a job starts in one
        d.extend_from_within(..1000);
        for (level, job, prefix) in [
            (5, 1500, 1000),
            (7, 2000, 5),
            (9, 2500, 2500),
            (13, 2500, 1000),
            (12, 2000, 5),
        ] {
            let cp = crate::enc::cdict::frame_cparams(
                level,
                None,
                Some(d.len() as u64),
                &CParamOverrides::default(),
            )
            .unwrap();
            let mut out = Vec::new();
            for start in (0..d.len()).step_by(job) {
                let end = (start + job).min(d.len());
                let from = start.saturating_sub(prefix);
                let buf = &d[from..end];
                let at = start - from;
                let mut dst = alloc::vec![0u8; compress_bound(job) + 64];
                let fc = if start == 0 {
                    let total = Some(d.len() as u64);
                    let fc = FrameCompressor::start_frame(&mut slot, cp, None, total, None, true);
                    fc.set_frame_params(FrameParams {
                        native: true,
                        ..FrameParams::default()
                    });
                    fc
                } else {
                    let size = Some((end - start) as u64);
                    let fc =
                        FrameCompressor::start_frame_for_prefix(&mut slot, cp, size, None, true);
                    fc.set_job_params(LiteralCompression::Auto, true, false);
                    fc.set_own_prefix(at);
                    fc.compress_continue(&mut dst, buf, at, at, false).unwrap();
                    fc.rep = [0; 3];
                    fc
                };
                assert!(fc.own_frame);
                let last = end == d.len();
                let n = if last {
                    fc.compress_end(&mut dst, buf, at, buf.len())
                } else {
                    fc.compress_continue(&mut dst, buf, at, buf.len(), false)
                };
                out.extend_from_slice(&dst[..n.unwrap()]);
            }
            assert!(crate::decompress(&out).unwrap() == d, "L{level}");
        }
    }

    /// Frames with a dictionary, which is searched in its own tables or
    /// loaded into the frame's, also past the window and past the 24-bit
    /// numbers.
    #[test]
    fn dictionaries() {
        let d = data(9000);
        for (level, len, window_log) in [
            (5, 8, 0),
            (6, 2500, 0),
            (9, 2500, 10),
            (12, 2500, 10),
            (13, 2500, 0),
        ] {
            let dict = &d[1000..1000 + len];
            let mut c = own(level);
            c.set_dictionary(dict).unwrap();
            c.set_window_log(window_log).unwrap();
            let prepared = crate::Dictionary::new(dict).unwrap();
            let mut back = crate::Decompressor::with_dictionary(prepared);
            for (round, size) in [0, 5, 700, 2500, 6000, 700].into_iter().enumerate() {
                if round == 5 {
                    let f = c.inner.as_mut().unwrap();
                    f.ms.own.end_num = (1 << super::NUM_BITS) - 300;
                }
                let src = &d[3000..3000 + size];
                let out = c.compress(src).unwrap();
                assert!(back.decompress(&out).unwrap() == src, "L{level} {size}");
                assert!(c.inner.as_ref().unwrap().own_frame, "L{level} {size}");
            }
        }
    }

    /// Streams with a dictionary: frames whose size isn't known, within the
    /// window and past it (the dictionary is then left behind), on a reused
    /// encoder and on new ones.
    #[test]
    fn dictionary_streams() {
        let d = data(9000);
        let dict = &d[..1500];
        for (level, window_log) in [(6, 10), (13, 11)] {
            let mut e = StreamEncoder::with_dictionary(level, dict).unwrap();
            let new = |e: &mut StreamEncoder| {
                e.set_libzstd_identical(false).unwrap();
                e.set_window_log(window_log).unwrap();
            };
            let prepared = crate::Dictionary::new(dict).unwrap();
            let mut back = crate::Decompressor::with_dictionary(prepared);
            for (size, flush) in [(300, 0), (6000, 3), (700, 1)] {
                let src = &d[3000..3000 + size];
                new(&mut e);
                let out = stream(&mut e, src, 450, flush);
                assert!(back.decompress(&out).unwrap() == src, "L{level} {size}");
                assert!(e.own_dictionary(), "L{level} {size}");
                let mut fresh = StreamEncoder::with_dictionary(level, dict).unwrap();
                new(&mut fresh);
                assert!(stream(&mut fresh, src, 450, flush) == out, "a new encoder");
            }
        }
    }

    /// A small frame's window doesn't make the finder serve a dictionary
    /// whose own parameters it doesn't (level 18, for over 16 KiB: too deep a
    /// search), and it serves those of level 13.
    #[test]
    fn dictionary_not_served() {
        let d = data(32_000);
        let dict = &d[..30_000];
        for (level, served) in [(13, true), (18, false)] {
            let mut c = Compressor::with_dictionary(level, dict).unwrap();
            c.set_libzstd_identical(false);
            let out = c.compress(&d[30_000..]).unwrap();
            assert!(c.inner.as_ref().unwrap().own_frame == served, "L{level}");
            let dict = crate::Dictionary::new(dict).unwrap();
            let mut back = crate::Decompressor::with_dictionary(dict);
            assert!(back.decompress(&out).unwrap() == d[30_000..]);
        }
    }

    /// A dictionary can be dropped after the numbers were lowered past it.
    #[test]
    fn slide_after_rebase() {
        let cp = CParams {
            window_log: 10,
            ..crate::enc::params::one_shot_cparams(5, 1 << 20)
        };
        let mut f = super::OwnFinder::default();
        f.start(&cp, &[0; 100], 0);
        f.rebase(50_000);
        f.slide(180);
        assert_eq!(f.origin.wrapping_add(f.first as usize), 50_000 - 180 - 1024);
    }

    /// The size of a dictionary's tables, as documented.
    #[cfg(not(miri))]
    #[test]
    fn dictionary_memory() {
        for len in [2000, 16 << 10, 110 << 10, 1 << 20, 4 << 20] {
            let d = data(len);
            for level in 4..=16 {
                let cd = crate::enc::cdict::CDict::new(&d, level, false).unwrap();
                let cp = super::OwnFinder::dict_cparams(&cd.cparams);
                if super::OwnFinder::serves(&cp) {
                    let n = cd.own_tables().bytes();
                    // (the parameters allow for a small frame)
                    let max = if super::OwnFinder::optimal(&cp).is_some() {
                        32 * (len + 513) + (16 << 10)
                    } else {
                        16 * (len + 513)
                    };
                    assert!(n <= max.min(10 << 20), "L{level} {len}: {n}");
                }
            }
        }
    }

    /// A frame that would pass the 24-bit numbers lowers them first.
    #[test]
    fn rebase() {
        let d = data(2000);
        for level in [7, 13] {
            let mut c = own(level);
            check(&mut c, level, &d);
            // before the first block, and (with a window of 1 KiB) later
            for wlog in [0, 10] {
                let f = &mut c.inner.as_mut().unwrap().ms.own;
                f.end_num = (1 << super::NUM_BITS) - 1100;
                c.set_window_log(wlog).unwrap();
                let got = c.compress(&d).unwrap();
                assert!(crate::decompress(&got).unwrap() == d);
                let mut new = own(level);
                new.set_window_log(wlog).unwrap();
                assert!(new.compress(&d).unwrap() == got, "a new context");
                assert!(c.inner.as_ref().unwrap().ms.own.end_num < 10_000);
            }
        }
    }
}
