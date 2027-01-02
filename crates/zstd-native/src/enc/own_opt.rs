//! Own mode's search for the optimal parser (levels 12 to 15 of inputs up
//! to 16 KiB): libzstd's parser and prices ([`parse`]) with the matches of
//! [`own`](super::own)'s row tables and a table of 3-byte matches in place
//! of the binary tree. With a dictionary ([`DictRows`]), also of levels 13 to
//! 16 for dictionaries over 16 KiB.
//!
//! # Memory safety
//!
//! As in `own`: the tables hold numbers of positions the search has passed,
//! and only those from `low` on, which is in the buffer, are followed.
//! Forward reads stop at the block's end; hashing reads 8 bytes at positions
//! at most `end - 8`. Debug builds check the reads with `chk`.
#![allow(unsafe_code)]

use super::opt::{BITCOST_MULTIPLIER, FindMatches, Match, OptState, parse};
use super::own::{
    DictHits, DictRows, NUM_BITS, OwnFinder, TAG_BITS, Tables, dict_rows, hits, key, tables,
};
use super::seq_store::{SeqStore, count, offset_to_offbase, read_le64};
use core::hint::select_unpredictable;

/// The ways of the short and long rows.
pub(super) const WAYS: (u8, u8) = (8, 4);
const S: usize = WAYS.0 as usize;
const L: usize = WAYS.1 as usize;
/// Bits the long key's 8 bytes are shifted left by: 7 bytes. With 8, data of
/// a period of 8 bytes, whose 4-byte matches fill the short rows, came out
/// up to 8% larger than with the tree; other data hardly differs (#195).
pub(super) const LONG_SHIFT: u32 = 8;
/// log2 of the 3-byte table's entries.
pub(super) const THIRD_LOG: u32 = 12;
/// Matches longer than this are taken without weighing others.
const SUFFICIENT_LEN: u32 = 256;
/// After a match of more than [`INDEX_ALL`] bytes, one in [`INDEX_STEP`]
/// positions is put into the tables, up to the last [`INDEX_TAIL`].
const INDEX_ALL: usize = 384;
const INDEX_STEP: usize = 16;
const INDEX_TAIL: usize = 32;

const NO_HITS: DictHits = DictHits {
    short: core::ptr::null(),
    long: core::ptr::null(),
    smask: 0,
    lmask: 0,
};

/// The search of one block (positions as numbers, see [`Tables`]).
struct Rows<const WIDE: bool, const DICT: bool> {
    t: Tables<S, L>,
    /// The dictionary's tables, with `DICT`.
    dict: DictRows<S, L>,
    /// The last position of each hash of 3 bytes, as the rows' entries.
    third: *mut u32,
    /// The lowest number in the buffer.
    first: usize,
    /// The lowest number in the tables (above `first` with `DICT`).
    first_in: usize,
    window: usize,
    /// The next position to put into the tables.
    next: usize,
    /// The block's end.
    end: usize,
}

/// The hash of the first 3 bytes of `word`: the entry's number in the
/// table, and its tag in an entry's place.
#[inline(always)]
fn third_hash(word: u64) -> (usize, u32) {
    let h = (word << 40).wrapping_mul(0x9E37_79B1_85EB_CA87) >> (64 - THIRD_LOG - TAG_BITS);
    ((h >> TAG_BITS) as usize, (h as u32) << NUM_BITS)
}

/// Puts the positions `from..to` of `t` into the 3-byte table.
///
/// # Safety
/// 8 bytes at each position must be readable, and `third` has
/// `2^THIRD_LOG` entries.
unsafe fn index_third(t: &Tables<S, L>, third: *mut u32, from: usize, to: usize) {
    for at in from..to {
        // SAFETY: per the caller; a hash is an entry's number.
        unsafe {
            let (h, tag) = third_hash(read_le64(t.base.wrapping_add(at)));
            *third.add(h) = tag | at as u32;
        }
    }
}

impl<const WIDE: bool, const DICT: bool> Rows<WIDE, DICT> {
    /// Puts the positions before `at` into the tables.
    ///
    /// # Safety
    /// 8 bytes at number `at` must be readable.
    #[inline(always)]
    unsafe fn index_to(&mut self, at: usize) {
        // SAFETY: positions before `at`; `third` has an entry per hash.
        unsafe {
            if at.saturating_sub(self.next) > INDEX_ALL {
                let tail = at - INDEX_TAIL;
                while self.next < tail {
                    self.t.insert::<true>(self.t.look(self.next), self.next);
                    self.next += INDEX_STEP;
                }
                self.next = tail;
            }
            while self.next < at {
                let look = self.t.look(self.next);
                self.t.insert::<true>(look, self.next);
                let (h, tag) = third_hash(look.word);
                *self.third.add(h) = tag | self.next as u32;
                self.next += 1;
            }
        }
    }
}

impl<const WIDE: bool, const DICT: bool> FindMatches for Rows<WIDE, DICT> {
    /// One bit, whatever the level: more skipping is faster but gives larger
    /// output (#195).
    const SKIP_WITHIN: i32 = BITCOST_MULTIPLIER as i32;

    #[inline(always)]
    unsafe fn find(
        &mut self,
        matches: &mut [Match],
        ip: *const u8,
        iend: *const u8,
        rep: &[u32; 3],
        ll0: u32,
        min_match: u32,
    ) -> u32 {
        debug_assert!(min_match == 3);
        // (the base, the buffer less a number, may have wrapped around)
        let at = (ip as usize).wrapping_sub(self.t.base as usize);
        debug_assert!(at >= self.first && at + 8 <= self.end);
        // At most one match for each repeat offset, 3-byte entry and way.
        assert!(matches.len() > 4 + S + L);
        // SAFETY: 8 bytes at `ip` are readable (caller). A match's start is
        // at a number from `first` on and before `at`, since `low >= first`
        // and `reach = at - low`; for the repeat offsets, `r <= at - first`.
        // `len_at` reads 8 bytes there, and then up to `iend`. The hashes'
        // bits over the tag are rows' numbers. With `WIDE`, the CPU has AVX2.
        unsafe {
            self.index_to(at);
            let look = self.t.look(at);
            let word = look.word;
            let (h3, tag3) = third_hash(word);
            let dict_low = at.saturating_sub(self.window).max(self.first);
            let low = if DICT {
                dict_low.max(self.first_in)
            } else {
                dict_low
            };
            let reach = (at - low) as u32;
            let back = at - self.first;
            let srow = self.t.short.add(look.short >> TAG_BITS);
            let lrow = self.t.long.add(look.long >> TAG_BITS);
            let third = self.third.add(h3);
            let mut smask = hits::<S, WIDE>(srow, key(look.short, low), reach);
            // (as in `hits`: below `reach` if the tag is right and the
            // number in the window)
            let e3 = (*third).wrapping_sub(tag3 | low as u32);

            // One branch for all positions without a match.
            let valid = |r: u32| (r.wrapping_sub(1) as usize) < back;
            let rep_hit = |r: u32| {
                let ok = valid(r);
                let q = ip.wrapping_sub(select_unpredictable(ok, r as usize, 0));
                self.chk(q, 8);
                ok & ((read_le64(q) ^ word) << 40 == 0)
            };
            let first_rep = if ll0 == 0 {
                rep[0]
            } else {
                rep[0].wrapping_sub(1)
            };
            let any_rep = rep_hit(first_rep) | rep_hit(rep[1]) | rep_hit(rep[2]);
            let (d3, mut dict) = if DICT {
                self.dict.ahead::<true>(self.t.base, at, self.end - 8);
                (
                    self.dict.third(h3, tag3, dict_low),
                    self.dict.search::<true, WIDE>(word, dict_low),
                )
            } else {
                (None, NO_HITS)
            };
            let any = any_rep | (smask != 0) | (e3 < reach);
            let any = any | (DICT && d3.is_some() | (dict.smask | dict.lmask != 0));

            let m = matches.as_mut_ptr();
            let mut n = 0usize;
            let mut best = 2usize;
            let len_at = |c: *const u8| -> usize {
                self.chk(c, 8);
                let d = read_le64(c) ^ word;
                if d != 0 {
                    (d.trailing_zeros() >> 3) as usize
                } else {
                    8 + count(ip.add(8), c.add(8), iend)
                }
            };
            'search: {
                if !any {
                    break 'search;
                }
                if any_rep {
                    for code in ll0..3 + ll0 {
                        let r = if code == 3 {
                            rep[0].wrapping_sub(1)
                        } else {
                            rep[code as usize]
                        };
                        if !valid(r) {
                            continue;
                        }
                        let len = len_at(ip.sub(r as usize));
                        if len > best {
                            best = len;
                            *m.add(n) = Match {
                                off: code - ll0 + 1,
                                len: len as u32,
                            };
                            n += 1;
                            if len > SUFFICIENT_LEN as usize || ip.add(len) == iend {
                                break 'search;
                            }
                        }
                    }
                }
                let mut take = |num: usize| {
                    let len = len_at(self.t.base.wrapping_add(num));
                    if len > best {
                        best = len;
                        *m.add(n) = Match {
                            off: offset_to_offbase((at - num) as u32),
                            len: len as u32,
                        };
                        n += 1;
                    }
                };
                if e3 < reach {
                    take(low + e3 as usize);
                }
                const NUM: u32 = (1 << NUM_BITS) - 1;
                // (what matches the long key is in the short rows too, unless
                // newer positions have pushed it out)
                let mut lmask = if smask != 0 {
                    hits::<L, WIDE>(lrow, key(look.long, low), reach)
                } else {
                    0
                };
                while smask != 0 {
                    let way = smask.trailing_zeros() as usize;
                    take((*srow.cast::<u32>().add(way) & NUM) as usize);
                    smask &= smask - 1;
                }
                while lmask != 0 {
                    let way = lmask.trailing_zeros() as usize;
                    take((*lrow.cast::<u32>().add(way) & NUM) as usize);
                    lmask &= lmask - 1;
                }
                if DICT {
                    // farther ones, taken when longer
                    if let Some(num) = d3 {
                        take(num);
                    }
                    while dict.smask != 0 {
                        let way = dict.smask.trailing_zeros() as usize;
                        take(self.dict.number(*dict.short.add(way)));
                        dict.smask &= dict.smask - 1;
                    }
                    while dict.lmask != 0 {
                        let way = dict.lmask.trailing_zeros() as usize;
                        take(self.dict.number(*dict.long.add(way)));
                        dict.lmask &= dict.lmask - 1;
                    }
                }
            }
            // (a position may be searched again: see `FindMatches::find`. The
            // entries of later ones are then not below `reach`.)
            if self.next <= at {
                self.t.insert::<true>(look, at);
                *third = tag3 | at as u32;
                self.next = at + 1;
            }
            n as u32
        }
    }

    #[inline(always)]
    fn chk(&self, p: *const u8, n: usize) {
        let num = (p as usize).wrapping_sub(self.t.base as usize);
        debug_assert!(
            num >= self.first && num + n <= self.end,
            "read out of the window"
        );
    }
}

/// As [`own::compress_block`](super::own::compress_block), which calls it:
/// with the optimal parser, `st` its state and btultra's prices if `ultra`.
#[allow(clippy::too_many_arguments)]
pub(super) fn block(
    f: &mut OwnFinder,
    st: &mut OptState,
    ultra: bool,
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
    let dict = dict_rows::<S, L>(f, start).end != 0;
    match (dict, wide, ultra) {
        // SAFETY: with `wide`, the CPU has these features (`cpu::avx2`).
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        (false, true, false) => unsafe { block_avx2::<0, false>(f, st, ss, rep, buf, start, end) },
        // SAFETY: with `wide`, the CPU has these features (`cpu::avx2`).
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        (false, true, true) => unsafe { block_avx2::<2, false>(f, st, ss, rep, buf, start, end) },
        (false, _, false) => block_any::<0, false>(f, st, ss, rep, buf, start, end),
        (false, _, true) => block_any::<2, false>(f, st, ss, rep, buf, start, end),
        // SAFETY: with `wide`, the CPU has these features (`cpu::avx2`).
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        (true, true, false) => unsafe { block_avx2::<0, true>(f, st, ss, rep, buf, start, end) },
        // SAFETY: with `wide`, the CPU has these features (`cpu::avx2`).
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        (true, true, true) => unsafe { block_avx2::<2, true>(f, st, ss, rep, buf, start, end) },
        (true, _, false) => block_any::<0, true>(f, st, ss, rep, buf, start, end),
        (true, _, true) => block_any::<2, true>(f, st, ss, rep, buf, start, end),
    }
}

/// [`block_impl`] for any CPU.
#[inline(never)]
fn block_any<const OPT_LEVEL: u32, const DICT: bool>(
    f: &mut OwnFinder,
    st: &mut OptState,
    ss: &mut SeqStore,
    rep: &mut [u32; 3],
    buf: &[u8],
    start: usize,
    end: usize,
) -> usize {
    // SAFETY: not `WIDE`.
    unsafe { block_impl::<OPT_LEVEL, false, DICT>(f, st, ss, rep, buf, start, end) }
}

/// [`block_impl`] with AVX2, BMI1, BMI2 and LZCNT.
///
/// # Safety
/// The CPU has these features.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline(never)]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
unsafe fn block_avx2<const OPT_LEVEL: u32, const DICT: bool>(
    f: &mut OwnFinder,
    st: &mut OptState,
    ss: &mut SeqStore,
    rep: &mut [u32; 3],
    buf: &[u8],
    start: usize,
    end: usize,
) -> usize {
    // SAFETY: per the caller.
    unsafe { block_impl::<OPT_LEVEL, true, DICT>(f, st, ss, rep, buf, start, end) }
}

/// # Safety
/// With `WIDE`, the CPU has AVX2.
#[inline(always)]
unsafe fn block_impl<const OPT_LEVEL: u32, const WIDE: bool, const DICT: bool>(
    f: &mut OwnFinder,
    st: &mut OptState,
    ss: &mut SeqStore,
    rep: &mut [u32; 3],
    buf: &[u8],
    start: usize,
    end: usize,
) -> usize {
    // These make the raw-pointer accesses of `Rows` sound (with those of
    // `tables`).
    assert!(start + 8 <= end && end <= buf.len());
    assert!(f.first >= 1 && f.origin.wrapping_add(f.first as usize) <= start);
    assert!(end.wrapping_sub(f.origin) < 1 << NUM_BITS);
    assert!(f.third.len() == 1 << THIRD_LOG);
    let origin = f.origin;
    let num = |pos: usize| pos.wrapping_sub(origin);
    let first = f.first as usize;
    let first_in = f.first_in as usize;
    let dict = dict_rows::<S, L>(f, start);
    assert!(DICT == (dict.end != 0));
    let mut s = Rows::<WIDE, DICT> {
        dict,
        first,
        first_in,
        window: f.window as usize,
        // (the last positions of the previous block had no 8 bytes to hash)
        next: num(f.next).max(first_in),
        end: num(end),
        t: tables::<S, L>(f, buf),
        third: f.third.as_mut_ptr(),
    };
    debug_assert!(s.next <= num(start));
    // A frame's first position has nothing before it.
    let skip_first = num(start) == first;
    *rep = rep.map(|r| if r > f.window { 0 } else { r });
    // SAFETY: the assertions above.
    let last_ll_size = unsafe {
        parse::<_, OPT_LEVEL>(
            &mut s,
            st,
            ss,
            rep,
            buf,
            start,
            end,
            skip_first,
            SUFFICIENT_LEN,
        )
    };
    f.next = s.next.wrapping_add(f.origin);
    last_ll_size
}

/// Puts the positions of `buf[start..=last]` into the 3-byte table of `f`.
pub(super) fn load(f: &mut OwnFinder, buf: &[u8], start: usize, last: usize) {
    assert!(start <= last && last + 8 <= buf.len());
    assert!(f.third.len() == 1 << THIRD_LOG);
    let origin = f.origin;
    let num = |pos: usize| pos.wrapping_sub(origin);
    let (from, to) = (num(start), num(last) + 1);
    let t = tables::<S, L>(f, buf);
    // SAFETY: the assertions above.
    unsafe { index_third(&t, f.third.as_mut_ptr(), from, to) };
}
