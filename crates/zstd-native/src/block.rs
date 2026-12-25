//! Compressed blocks: literals section, sequences section, and the fused
//! sequence decode + execute loop.
//!
//! Output is written through raw pointers so the same code serves a
//! `Vec`'s spare capacity, a caller's slice and the streaming window. The
//! fast path copies in 16-byte chunks that may write up to
//! [`WILDCOPY_OVERLENGTH`] bytes past the sequence end and read that far
//! past the literals, so it only runs while the output has that much room
//! and every literal buffer carries that much slack; the last sequences
//! of a buffer take the exact (slow) path, as in libzstd.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicU8, Ordering};

use crate::bits::{BitReader, SeqBits};
use crate::cpu::{Features, prefetch_l1};
use crate::error::{Error, Result};
use crate::fse::{self, LL_KIND, ML_KIND, OF_KIND, SeqSymbol, SeqTables};
use crate::huf::{self, HufDt, HufRef, HufTable};

pub(crate) const WILDCOPY_OVERLENGTH: usize = 32;
pub(crate) const BLOCK_SIZE_MAX: usize = 128 << 10;
const MIN_LITERALS_FOR_4_STREAMS: usize = 6;
const LONGNBSEQ: usize = 0x7F00;
/// The initial size of the literal buffer.
const LIT_BUF_MIN: usize = 4096;

/// Where decoded bytes go. `ptr[..cap]` must be writable (it may be
/// uninitialized); `ptr[..pos]` holds the output so far.
#[derive(Debug)]
pub(crate) struct Output {
    pub ptr: *mut u8,
    pub cap: usize,
    pub pos: usize,
}

/// Entropy state carried between the blocks of a frame.
#[derive(Clone, Debug)]
pub(crate) struct Entropy {
    pub huf: HufTable,
    pub huf_ok: bool,
    pub seq: SeqTables,
    pub fse_ok: bool,
    pub rep: [u32; 3],
}

impl Entropy {
    pub(crate) const fn new() -> Self {
        Entropy {
            huf: HufTable::new(),
            huf_ok: false,
            seq: SeqTables::new(),
            fse_ok: false,
            rep: [1, 4, 8],
        }
    }

    /// State at the start of a frame without a dictionary.
    pub(crate) fn reset(&mut self) {
        self.huf_ok = false;
        self.fse_ok = false;
        self.rep = [1, 4, 8];
    }
}

/// A dictionary's entropy tables and repeat offsets (libzstd's
/// `ZSTD_entropyDTables_t` in a `ZSTD_DDict`), used in place by the
/// frames that start on them: only the single-symbol Huffman table (the
/// decoder builds the double-symbol one into its own space), and both
/// kinds of table always valid.
#[derive(Clone, Debug)]
pub(crate) struct DictEntropy {
    pub huf: HufDt,
    pub seq: SeqTables,
    pub rep: [u32; 3],
}

/// Decoder state for blocks: entropy tables plus the literals buffer.
#[derive(Debug)]
pub(crate) struct BlockDecoder {
    /// The decoder's own tables and the repeat offsets. A frame with a
    /// dictionary starts on the dictionary's tables in place (libzstd's
    /// `ZSTD_copyDDictParameters` points at the `ZSTD_DDict`'s): `huf_dict`
    /// and `seq_dict` say which of `ent.huf` and `ent.seq` the dictionary's
    /// stand in for, until a block brings its own.
    pub ent: Entropy,
    huf_dict: bool,
    seq_dict: bool,
    /// The double-symbol table of the dictionary's Huffman table, built on
    /// its first use after the dictionary's first frame on this decoder
    /// (`dict_x2_ready`, cleared when the dictionary changes), or within
    /// that frame when its literals pay for the build.
    dict_x2: Option<Box<huf::X2Table>>,
    dict_x2_ready: bool,
    /// No frame has used the dictionary since it was installed
    /// (`dict_first`: this frame is the first).
    dict_new: bool,
    dict_first: bool,
    /// Decoded literals, always with `WILDCOPY_OVERLENGTH` readable bytes
    /// after the last literal. Its first `LIT_BUF_MIN` bytes come with the
    /// decoder (libzstd's `DCtx` holds its literal buffer from creation):
    /// a fresh decompressor's first frame doesn't allocate and fault it in.
    lit_buf: Vec<u8>,
    pub cpu: Features,
    /// `cpu::generation()` when `cpu` was detected.
    cpu_gen: u32,
    /// The dictionary was just installed and its content is likely out of
    /// cache (libzstd's `ddictIsCold`): the next compressed block takes
    /// the prefetching loop. Cleared by that block.
    pub dict_cold: bool,
}

/// The literals of one block.
struct Literals {
    ptr: *const u8,
    len: usize,
}

impl BlockDecoder {
    pub(crate) fn new() -> Self {
        BlockDecoder {
            ent: Entropy::new(),
            huf_dict: false,
            seq_dict: false,
            dict_x2: None,
            dict_x2_ready: false,
            dict_new: true,
            dict_first: false,
            lit_buf: alloc::vec![0; LIT_BUF_MIN],
            cpu_gen: crate::cpu::generation(),
            cpu: Features::detect(),
            dict_cold: false,
        }
    }

    /// The decoder's dictionary was replaced (or removed).
    pub(crate) fn dict_changed(&mut self) {
        self.dict_x2_ready = false;
        self.dict_new = true;
    }

    /// Entropy state at the start of a frame: the dictionary's tables and
    /// repeat offsets (`dict`, used in place), or none.
    pub(crate) fn start_frame(&mut self, dict: Option<&DictEntropy>) {
        // The test and benchmark overrides (`cpu::set_asm` and the others)
        // reach decoders made before them.
        let generation = crate::cpu::generation();
        if generation != self.cpu_gen {
            self.cpu_gen = generation;
            self.cpu = Features::detect();
        }
        match dict {
            Some(e) => {
                self.ent.huf_ok = true;
                self.ent.fse_ok = true;
                self.ent.rep = e.rep;
                self.huf_dict = true;
                self.seq_dict = true;
                self.dict_first = core::mem::replace(&mut self.dict_new, false);
            }
            None => {
                self.ent.reset();
                self.huf_dict = false;
                self.seq_dict = false;
            }
        }
    }

    /// Room for `n` literals in `lit_buf`, with the `WILDCOPY_OVERLENGTH`
    /// bytes after them zeroed.
    fn lit_space(&mut self, n: usize) -> &mut [u8] {
        let need = n + WILDCOPY_OVERLENGTH;
        if self.lit_buf.len() < need {
            self.lit_buf.resize(need.max(LIT_BUF_MIN), 0);
        }
        // The fast literal copy reads up to `WILDCOPY_OVERLENGTH` bytes
        // past the literals, and a short match after the last ones may not
        // overwrite all it wrote: those bytes can stay in the output's
        // slack past the returned length. Zeroed, as in libzstd 1.6.0
        // (`ZSTD_zeroLiteralsBufferPadding`, meta/zstd#5023), so the
        // literals of an earlier frame (another call of a reused decoder)
        // never reach a later caller's buffer.
        self.lit_buf[n..need].fill(0);
        &mut self.lit_buf[..n]
    }

    /// Decodes one compressed block of a frame. `out.pos - prefix` bytes of
    /// the frame are already in the output, and `dict` precedes them.
    /// `dict_ent` is the entropy of the dictionary given to `start_frame`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_block(
        &mut self,
        src: &[u8],
        out: &mut Output,
        prefix: usize,
        dict: &[u8],
        dict_ent: Option<&DictEntropy>,
        block_max: usize,
    ) -> Result<()> {
        if src.len() > block_max {
            return Err(Error::Corrupted);
        }
        let room = (out.cap - out.pos).min(block_max);
        let (lits, used) = self.decode_literals(src, block_max, room, dict_ent)?;
        let src = &src[used..];
        let (nb_seq, used) = self.decode_seq_headers(src, dict_ent)?;
        let seq_src = &src[used..];
        let cold = core::mem::take(&mut self.dict_cold);
        if nb_seq == 0 {
            // Literals only.
            if lits.len > out.cap - out.pos {
                return Err(Error::OutputTooSmall);
            }
            // SAFETY: `lits` points at `lits.len` initialized bytes (in
            // `lit_buf` or `src`), and the output has room for them.
            #[allow(unsafe_code)]
            unsafe {
                ptr::copy_nonoverlapping(lits.ptr, out.ptr.add(out.pos), lits.len)
            };
            out.pos += lits.len;
            return Ok(());
        }
        self.ent.fse_ok = true;
        let tables = match (self.seq_dict, dict_ent) {
            (true, Some(e)) => &e.seq,
            _ => &self.ent.seq,
        };
        let long = use_prefetch_loop(cold);
        let mut rep = self.ent.rep.map(|r| r as usize);
        // A block regenerates at most `block_max` bytes (the format's
        // Block_Maximum_Size). libzstd's one-shot decoder, given the room,
        // puts the literals `block_max + WILDCOPY_OVERLENGTH` after the
        // block and stops the sequences there; its streaming stages decode
        // into a `block_max` buffer. Bound the sequences the same way
        // whatever the output space, so a slice and a growing `Vec` (which
        // reserves `block_max` per block) agree. The slack keeps valid
        // blocks on the fast (wildcopy) path.
        let cap = out.cap;
        let limit = out.pos.saturating_add(block_max + WILDCOPY_OVERLENGTH);
        let start = out.pos;
        out.cap = cap.min(limit);
        let res = if long {
            run_sequences_long(
                self.cpu, tables, &mut rep, seq_src, nb_seq, &lits, out, prefix, dict,
            )
        } else {
            run_sequences(
                self.cpu, tables, &mut rep, seq_src, nb_seq, &lits, out, prefix, dict,
            )
        };
        out.cap = cap;
        self.ent.rep = rep.map(|r| r as u32);
        match res {
            // The limit, not the output space, stopped it.
            Err(Error::OutputTooSmall) if limit <= cap => Err(Error::Corrupted),
            Ok(()) if out.pos - start > block_max => Err(Error::Corrupted),
            res => res,
        }
    }

    /// Literals section (libzstd's `ZSTD_decodeLiteralsBlock`). Returns the
    /// literals and the bytes of `src` used.
    fn decode_literals(
        &mut self,
        src: &[u8],
        block_max: usize,
        room: usize,
        dict_ent: Option<&DictEntropy>,
    ) -> Result<(Literals, usize)> {
        if src.len() < 2 {
            return Err(Error::Corrupted);
        }
        let b0 = src[0];
        let kind = b0 & 3;
        let lhl = (b0 >> 2) & 3;
        match kind {
            // Raw or RLE
            0 | 1 => {
                let (lh, lit_size) = match lhl {
                    1 => (2, (u16::from_le_bytes([src[0], src[1]]) >> 4) as usize),
                    3 => {
                        if src.len() < 3 {
                            return Err(Error::Corrupted);
                        }
                        (
                            3,
                            (u32::from_le_bytes([src[0], src[1], src[2], 0]) >> 4) as usize,
                        )
                    }
                    _ => (1, (b0 >> 3) as usize),
                };
                if lit_size > block_max {
                    return Err(Error::Corrupted);
                }
                if lit_size > room {
                    return Err(Error::OutputTooSmall);
                }
                if kind == 0 {
                    if lh + lit_size + WILDCOPY_OVERLENGTH <= src.len() {
                        // Enough slack after them: use the literals in place.
                        return Ok((
                            Literals {
                                ptr: src[lh..].as_ptr(),
                                len: lit_size,
                            },
                            lh + lit_size,
                        ));
                    }
                    if lh + lit_size > src.len() {
                        return Err(Error::Corrupted);
                    }
                    self.lit_space(lit_size)
                        .copy_from_slice(&src[lh..lh + lit_size]);
                    Ok((
                        Literals {
                            ptr: self.lit_buf.as_ptr(),
                            len: lit_size,
                        },
                        lh + lit_size,
                    ))
                } else {
                    if lh >= src.len() {
                        return Err(Error::Corrupted);
                    }
                    let b = src[lh];
                    self.lit_space(lit_size).fill(b);
                    Ok((
                        Literals {
                            ptr: self.lit_buf.as_ptr(),
                            len: lit_size,
                        },
                        lh + 1,
                    ))
                }
            }
            // Compressed or treeless
            _ => {
                if src.len() < 5 {
                    return Err(Error::Corrupted);
                }
                let lhc = u32::from_le_bytes([src[0], src[1], src[2], src[3]]) as usize;
                let (lh, lit_size, lit_csize, single) = match lhl {
                    0 | 1 => (3, (lhc >> 4) & 0x3FF, (lhc >> 14) & 0x3FF, lhl == 0),
                    2 => (4, (lhc >> 4) & 0x3FFF, lhc >> 18, false),
                    _ => (
                        5,
                        (lhc >> 4) & 0x3FFFF,
                        (lhc >> 22) + ((src[4] as usize) << 10),
                        false,
                    ),
                };
                if lit_size > block_max {
                    return Err(Error::Corrupted);
                }
                if !single && lit_size < MIN_LITERALS_FOR_4_STREAMS {
                    return Err(Error::Corrupted);
                }
                if lit_csize + lh > src.len() {
                    return Err(Error::Corrupted);
                }
                if lit_size > room {
                    return Err(Error::OutputTooSmall);
                }
                let mut csrc = &src[lh..lh + lit_csize];
                if kind == 3 {
                    if !self.ent.huf_ok {
                        return Err(Error::Corrupted);
                    }
                } else {
                    if lit_csize == 0 {
                        return Err(Error::Corrupted);
                    }
                    let h = self.ent.huf.read(csrc)?;
                    if h >= csrc.len() {
                        return Err(Error::Corrupted);
                    }
                    csrc = &csrc[h..];
                    self.ent.huf_ok = true;
                    self.huf_dict = false;
                }
                let cpu = self.cpu;
                let need = lit_size + WILDCOPY_OVERLENGTH;
                if self.lit_buf.len() < need {
                    self.lit_buf.resize(need.max(LIT_BUF_MIN), 0);
                }
                let (table, x2) = match (self.huf_dict, dict_ent) {
                    (true, Some(e)) if self.dict_cold => {
                        // The table of a cold dictionary, at any size
                        // (libzstd prefetches over 768 literals; the
                        // single-stream decode of fewer is a chain of
                        // dependent misses: 4 KiB frames, 1.0-2.0 us
                        // faster). Single-symbol: half the cache lines.
                        e.huf.touch();
                        (HufRef::Shared(&e.huf, None), false)
                    }
                    (true, Some(e)) => {
                        // A warm dictionary: its double-symbol table
                        // (libzstd's dictionaries hold only that one),
                        // built once into our own space. In the
                        // dictionary's first frame (warm when it took the
                        // place of the last one, as in libzstd), only when
                        // these literals pay for the build (libzstd's
                        // decoder choice with the table build): a
                        // dictionary parsed per frame doesn't build it for
                        // small frames.
                        let x2 = e.huf.x2_capable()
                            && if self.dict_first && !self.dict_x2_ready {
                                huf::prefer_x2(lit_size, lit_csize)
                            } else {
                                huf::prefer_x2_built(lit_size, lit_csize)
                            };
                        if x2 && !self.dict_x2_ready {
                            let dt2 = self.dict_x2.get_or_insert_with(|| Box::new([0; 2048]));
                            self.ent.huf.build_x2_of(&e.huf, dt2);
                            self.dict_x2_ready = true;
                        }
                        let dt2 = self.dict_x2.as_deref().filter(|_| x2);
                        (HufRef::Shared(&e.huf, dt2), x2)
                    }
                    (true, None) => return Err(Error::Corrupted),
                    (false, _) => {
                        // With the short single-symbol loop, the double-
                        // symbol one only where most lookups decode two.
                        let x2 = !single
                            && huf::prefer_x2(lit_size, lit_csize)
                            && (!cpu.huf_x1_short
                                || self.ent.huf.pair_rate() >= huf::X2_MIN_PAIR_RATE_SHORT);
                        (HufRef::Own(&mut self.ent.huf), x2)
                    }
                };
                let out = &mut self.lit_buf[..lit_size];
                if single {
                    huf::decode_1x(out, csrc, table.get(), table.shared_x2(), cpu)?;
                } else {
                    huf::decode_4x(out, csrc, table, x2, cpu)?;
                }
                self.lit_buf[lit_size..need].fill(0);
                Ok((
                    Literals {
                        ptr: self.lit_buf.as_ptr(),
                        len: lit_size,
                    },
                    lh + lit_csize,
                ))
            }
        }
    }

    /// Sequences section header (libzstd's `ZSTD_decodeSeqHeaders`).
    fn decode_seq_headers(
        &mut self,
        src: &[u8],
        dict_ent: Option<&DictEntropy>,
    ) -> Result<(usize, usize)> {
        let Some(&b0) = src.first() else {
            return Err(Error::Corrupted);
        };
        let mut ip = 1;
        let mut nb_seq = b0 as usize;
        if nb_seq > 0x7F {
            if nb_seq == 0xFF {
                if ip + 2 > src.len() {
                    return Err(Error::Corrupted);
                }
                nb_seq = u16::from_le_bytes([src[1], src[2]]) as usize + LONGNBSEQ;
                ip += 2;
            } else {
                if ip >= src.len() {
                    return Err(Error::Corrupted);
                }
                nb_seq = ((nb_seq - 0x80) << 8) + src[1] as usize;
                ip += 1;
            }
        }
        if nb_seq == 0 {
            if ip != src.len() {
                return Err(Error::Corrupted);
            }
            return Ok((0, ip));
        }
        let Some(&modes) = src.get(ip) else {
            return Err(Error::Corrupted);
        };
        if modes & 3 != 0 {
            return Err(Error::Corrupted);
        }
        ip += 1;
        if self.seq_dict {
            let Some(e) = dict_ent else {
                return Err(Error::Corrupted);
            };
            if modes & 0xFC == 0xFC {
                // Three repeats: the dictionary's tables stay in use.
                if self.dict_cold {
                    // The tables of a cold dictionary, for any number of
                    // sequences (libzstd: over 24; 256-byte frames measured
                    // 0.3-1.1 us faster without that limit).
                    for kind in [LL_KIND, OF_KIND, ML_KIND] {
                        let n = 1 << e.seq.log[kind.index];
                        touch_area(&e.seq.cells[kind.region..kind.region + n]);
                    }
                }
                return Ok((nb_seq, ip));
            }
            // A new table: the repeated ones join it in our own tables.
            for (shift, kind) in [(6, LL_KIND), (4, OF_KIND), (2, ML_KIND)] {
                if (modes >> shift) & 3 == 3 {
                    self.ent.seq.copy_kind(&e.seq, kind);
                }
            }
            self.seq_dict = false;
        }
        let fse_ok = self.ent.fse_ok;
        let t = &mut self.ent.seq;
        let cpu = self.cpu;
        ip += t.read(modes >> 6, LL_KIND, &src[ip..], fse_ok, cpu)?;
        ip += t.read((modes >> 4) & 3, OF_KIND, &src[ip..], fse_ok, cpu)?;
        ip += t.read((modes >> 2) & 3, ML_KIND, &src[ip..], fse_ok, cpu)?;
        Ok((nb_seq, ip))
    }
}

/// History (dictionary plus the frame's output so far) up to which a block
/// takes the asm sequence loop by default: the cache-resident case where it
/// measured faster.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
const SEQ_ASM_HISTORY: usize = 512 << 10;

/// Whether a block takes the asm sequence loop ([`crate::seq_asm`]): every
/// block when forced on ([`crate::cpu::set_seq_asm`]), else, where enabled
/// (AMD), the blocks of a frame with a dictionary while the history is at
/// most [`SEQ_ASM_HISTORY`]. (Without a dictionary, blocks with many long
/// matches take it too: see [`use_wide_copy`].) EPYC 7543, against the Rust
/// loop: 4 KiB dictionary frames 4.5% to 20% faster at L1 to L19; large
/// frames without a dictionary mixed (sao, nci, xml up to 3% faster,
/// dickens L3 5% and short-period data 2% to 8% slower: with match sources
/// missing L1, the asm loop runs out of integer physical registers where
/// the Rust loop fills its reorder buffer, and overlaps fewer misses).
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline]
fn use_seq_asm(cpu: Features, out: &Output, prefix: usize, dict: &[u8]) -> bool {
    cpu.seq_asm && (cpu.seq_asm_all || (!dict.is_empty() && short_history(out, prefix, dict)))
}

/// Whether the history is at most [`SEQ_ASM_HISTORY`].
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline]
fn short_history(out: &Output, prefix: usize, dict: &[u8]) -> bool {
    dict.len() + (out.pos - prefix) <= SEQ_ASM_HISTORY
}

/// Whether a block takes the sequence loop that copies 32 bytes of a match
/// up front instead of 16 ([`sequences_bmi2_wide`]): every block when
/// forced on ([`crate::cpu::set_wide_copy`]), else, where enabled (AMD),
/// the blocks whose match length table gives lengths over 16 a probability
/// of a sixth or more.
///
/// A length over 16 costs the 16-byte copy a branch that mispredicts often
/// when both sides are common; when nearly every match is short, the wider
/// copy only adds work. EPYC 7543, the wide loop for every block: files
/// with over 17% long matches up to 5% faster (xml, osdb, samba, log
/// data), those under 10% up to 6% slower (dickens, mr, x-ray, sao).
///
/// Of these blocks, the ones with a short history take the asm loop
/// instead, which copies 32 bytes up front too: 4 KiB frames of nci and
/// mozilla 2% to 4% faster. With a long history it is up to 5% slower
/// (reymont, webster, osdb).
///
/// Counting the table's cells pays from about one sequence per cell: with
/// half as many, 1 KiB frames of sao were 3% slower.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline]
fn use_wide_copy(cpu: Features, t: &SeqTables, nb_seq: usize) -> bool {
    if !cpu.wide_copy || cpu.wide_copy_all {
        return cpu.wide_copy_all;
    }
    let n = 1 << t.log[ML_KIND.index];
    if nb_seq < n {
        return false;
    }
    // A cell of the table is one state, and the states are about equally
    // likely.
    let cells = &t.cells[ML_KIND.region..ML_KIND.region + n];
    let long: u32 = cells.iter().map(|c| u32::from(c.base > 16)).sum();
    long as usize * 6 >= cells.len()
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn run_sequences(
    cpu: Features,
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
    if cpu.bmi2 {
        #[allow(unsafe_code)]
        // SAFETY: the caller detected BMI2 (and BMI1/LZCNT) on this CPU.
        return unsafe {
            if use_seq_asm(cpu, out, prefix, dict) {
                sequences_bmi2_asm(t, rep, src, nb_seq, lits, out, prefix, dict)
            } else if use_wide_copy(cpu, t, nb_seq) {
                if cpu.seq_asm && !cpu.wide_copy_all && short_history(out, prefix, dict) {
                    sequences_bmi2_asm(t, rep, src, nb_seq, lits, out, prefix, dict)
                } else {
                    sequences_bmi2_wide(t, rep, src, nb_seq, lits, out, prefix, dict)
                }
            } else if cpu.amd {
                sequences_bmi2_amd(t, rep, src, nb_seq, lits, out, prefix, dict)
            } else {
                sequences_bmi2(t, rep, src, nb_seq, lits, out, prefix, dict)
            }
        };
    }
    let _ = cpu;
    sequences_generic(t, rep, src, nb_seq, lits, out, prefix, dict)
}

#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[target_feature(enable = "bmi1,bmi2,lzcnt,ssse3")]
#[allow(clippy::too_many_arguments)]
fn sequences_bmi2(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    // `cpu.bmi2` includes SSSE3 (see `cpu::bmi2`): the shuffle copies.
    sequences_body::<true, { copy::UNDER8_CALL }, false, false>(
        t, rep, src, nb_seq, lits, out, prefix, dict,
    )
}

/// [`sequences_bmi2`] on AMD CPUs (`Features::amd`): the copy for offsets
/// under 8 inline ([`copy::UNDER8_INLINE`]), which measured faster there
/// and slower on Intel.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[target_feature(enable = "bmi1,bmi2,lzcnt,ssse3")]
#[allow(clippy::too_many_arguments)]
fn sequences_bmi2_amd(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_body::<true, { copy::UNDER8_INLINE }, false, false>(
        t, rep, src, nb_seq, lits, out, prefix, dict,
    )
}

/// [`sequences_bmi2_amd`] with 32 bytes of a match copied up front, for
/// blocks with enough long matches ([`use_wide_copy`]).
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[target_feature(enable = "bmi1,bmi2,lzcnt,ssse3")]
#[allow(clippy::too_many_arguments)]
fn sequences_bmi2_wide(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_body::<true, { copy::UNDER8_INLINE }, false, true>(
        t, rep, src, nb_seq, lits, out, prefix, dict,
    )
}

/// [`sequences_bmi2_amd`] with the `asm!` loop ([`crate::seq_asm`]) for
/// the common case first (`Features::seq_asm`).
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[target_feature(enable = "bmi1,bmi2,lzcnt,ssse3")]
#[allow(clippy::too_many_arguments)]
fn sequences_bmi2_asm(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_body::<true, { copy::UNDER8_INLINE }, true, false>(
        t, rep, src, nb_seq, lits, out, prefix, dict,
    )
}

#[allow(clippy::too_many_arguments)]
fn sequences_generic(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_body::<{ copy::SHUFFLE_BASELINE }, { copy::UNDER8_SCALAR }, false, false>(
        t, rep, src, nb_seq, lits, out, prefix, dict,
    )
}

/// Selection of the sequence loop for tests and A/B measurements
/// ([`set_seq_loop`]): auto (`use_prefetch_loop`), always the prefetching
/// loop, or never.
static SEQ_LOOP: AtomicU8 = AtomicU8::new(LOOP_AUTO);
const LOOP_AUTO: u8 = 0;
const LOOP_LONG: u8 = 1;
const LOOP_SHORT: u8 = 2;

/// Forces the prefetching sequence loop (`Some(true)`), the fused loop
/// (`Some(false)`), or restores the default (`None`). For tests
/// (every frame through either loop) and A/B measurements in one binary.
#[doc(hidden)]
pub fn set_seq_loop(long: Option<bool>) {
    let v = match long {
        None => LOOP_AUTO,
        Some(true) => LOOP_LONG,
        Some(false) => LOOP_SHORT,
    };
    SEQ_LOOP.store(v, Ordering::Relaxed);
}

#[cfg(test)]
std::thread_local! {
    /// The library's unit tests choose the loop per thread
    /// (`tests::set_thread_seq_loop`): they run in parallel, and the
    /// process-wide [`SEQ_LOOP`] would force it for the others too.
    static THREAD_SEQ_LOOP: core::cell::Cell<u8> = const { core::cell::Cell::new(LOOP_AUTO) };
}

/// Blocks decoded by the prefetching loop, in builds with debug
/// assertions (for tests that must prove they reach it).
#[cfg(debug_assertions)]
static LONG_BLOCKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Sequences executed by the asm loop (`seq_asm`), in builds with debug
/// assertions (for tests that must prove they reach it).
#[cfg(debug_assertions)]
static ASM_SEQS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The number of sequences the asm loop executed so far (`None` without
/// debug assertions).
#[doc(hidden)]
pub fn asm_seqs() -> Option<usize> {
    #[cfg(debug_assertions)]
    return Some(ASM_SEQS.load(Ordering::Relaxed));
    #[cfg(not(debug_assertions))]
    None
}

/// The number of blocks the prefetching loop decoded so far (`None`
/// without debug assertions).
#[doc(hidden)]
pub fn long_blocks() -> Option<usize> {
    #[cfg(debug_assertions)]
    return Some(LONG_BLOCKS.load(Ordering::Relaxed));
    #[cfg(not(debug_assertions))]
    None
}

/// Whether a block takes the prefetching loop: as [`set_seq_loop`] forces
/// it, else for the first compressed block after a dictionary was
/// installed (`cold`, libzstd's `ddictIsCold`), on x86-64, where the
/// prefetch exists ([`prefetch_l1`]; elsewhere decoding ahead would be
/// pure overhead).
///
/// libzstd also takes it when the history exceeds 16 MiB and offsets of
/// more than 22 extra bits hold at least 7/256 of the offset table
/// (`ZSTD_getOffsetInfo`). That half of its heuristic is left out: on Zen 3
/// the loop is slower wherever it fires (decoding ahead costs ~20
/// instructions per sequence; the out-of-order window already overlaps
/// most far-match misses). EPYC 7543, cycles against the fused loop: the
/// Silesia files catenated, window log 27, L19 +1.6% with libzstd's choice
/// (63% of the blocks), +9% for every block; the corpus followed by an
/// edited copy (matches 100 MiB back), L19 +3.0%, L9 +0.2% (+4% to +5% for
/// every block).
#[inline]
fn use_prefetch_loop(cold: bool) -> bool {
    let choice = SEQ_LOOP.load(Ordering::Relaxed);
    #[cfg(test)]
    let choice = match THREAD_SEQ_LOOP.with(core::cell::Cell::get) {
        LOOP_AUTO => choice,
        c => c,
    };
    let long = match choice {
        LOOP_LONG => true,
        LOOP_SHORT => false,
        _ => HAS_PREFETCH && cold,
    };
    #[cfg(debug_assertions)]
    if long {
        LONG_BLOCKS.fetch_add(1, Ordering::Relaxed);
    }
    long
}

const HAS_PREFETCH: bool = cfg!(target_arch = "x86_64");

/// Loads a value from every cache line of `area`: libzstd's
/// `PREFETCH_AREA` for the tables of a dictionary just installed (likely
/// out of cache), before a block looks them up at random, one dependent
/// miss after the other. With loads instead of libzstd's `prefetcht1`:
/// independent misses that overlap, where the software prefetches did
/// little on Zen 3 (EPYC 7543, 4 KiB frames with a 110 KiB dictionary:
/// 24.5 us per frame with prefetches, 21.0 us with loads).
#[inline]
pub(crate) fn touch_area<T: Copy>(area: &[T]) {
    let step = (64 / core::mem::size_of::<T>()).max(1);
    for x in area.iter().step_by(step) {
        core::hint::black_box(*x);
    }
}

/// libzstd's `ZSTD_prefetchMatch`: prefetches the first two cache lines
/// of `seq`'s match source and returns the output position after `seq`.
/// `pos` is the output position relative to `prefix_start` (where the
/// sequence starts); a match before the prefix is in the dictionary,
/// which ends at `dict_end`. Wrapping arithmetic: a corrupt offset only
/// prefetches a useless address.
#[inline(always)]
fn prefetch_match(pos: usize, seq: &Seq, prefix_start: *const u8, dict_end: *const u8) -> usize {
    let pos = pos.wrapping_add(seq.lit_len);
    let base = if seq.offset > pos {
        dict_end
    } else {
        prefix_start
    };
    let m = base.wrapping_add(pos).wrapping_sub(seq.offset);
    prefetch_l1(m);
    prefetch_l1(m.wrapping_add(64));
    pos.wrapping_add(seq.match_len)
}

/// Out of line and cold, like the loops it calls: it runs once per
/// dictionary installed. Inline (or the loops in the hot text section) it
/// changed how `decode_block` inlines the fused loop and moved the
/// per-block code: 0.2-1% slower one-shot decoding, same instructions.
#[allow(clippy::too_many_arguments)]
#[cold]
#[inline(never)]
fn run_sequences_long(
    cpu: Features,
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
    if cpu.bmi2 {
        #[allow(unsafe_code)]
        // SAFETY: the caller detected BMI2 (and BMI1/LZCNT/SSSE3) on this CPU.
        return unsafe { sequences_long_bmi2(t, rep, src, nb_seq, lits, out, prefix, dict) };
    }
    let _ = cpu;
    sequences_long_generic(t, rep, src, nb_seq, lits, out, prefix, dict)
}

#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[target_feature(enable = "bmi1,bmi2,lzcnt,ssse3")]
#[allow(clippy::too_many_arguments)]
#[cold]
fn sequences_long_bmi2(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_long_body::<true>(t, rep, src, nb_seq, lits, out, prefix, dict)
}

#[allow(clippy::too_many_arguments)]
#[cold]
#[inline(never)]
fn sequences_long_generic(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    sequences_long_body::<{ copy::SHUFFLE_BASELINE }>(t, rep, src, nb_seq, lits, out, prefix, dict)
}

/// The cell for `state` in the combined table at `tp`.
#[inline(always)]
fn cell(tp: *const SeqSymbol, state: usize) -> SeqSymbol {
    debug_assert!(state < fse::SEQ_TABLE_SIZE);
    // SAFETY: FSE construction keeps every state inside its region:
    // initial states are `log`-bit reads plus the region start, and
    // `next_state + bits` stays below region start + `1 << log` for every
    // cell (see `fse::build_seq_table`). The table outlives the loop.
    #[allow(unsafe_code)]
    unsafe {
        *tp.add(state)
    }
}

#[derive(Clone, Copy)]
struct Seq {
    lit_len: usize,
    match_len: usize,
    offset: usize,
}

/// One sequence (libzstd's `ZSTD_decodeSequence`, 64-bit flavor).
#[inline(always)]
fn decode_sequence<B: SeqBits>(
    br: &mut B,
    tp: *const SeqSymbol,
    ll: &mut usize,
    ml: &mut usize,
    of: &mut usize,
    rep: &mut [usize; 3],
    last: bool,
) -> Seq {
    let llc = cell(tp, *ll);
    let mlc = cell(tp, *ml);
    let ofc = cell(tp, *of);
    let ll_bits = u32::from(llc.nb_add_bits);
    let ml_bits = u32::from(mlc.nb_add_bits);
    let of_bits = u32::from(ofc.nb_add_bits);

    // Extra bits in libzstd's order: offset, match length, (reload),
    // literal length. Reading them together measured slower on text (an
    // extra data-dependent branch, or worse register allocation).
    let mut lit_len = llc.base as usize;
    let mut match_len = mlc.base as usize;
    let offset;
    if of_bits > 1 {
        offset = ofc.base as usize + br.read_fast(of_bits) as usize;
        rep[2] = rep[1];
        rep[1] = rep[0];
        rep[0] = offset;
    } else {
        // Constant indexes only, so the three offsets stay in registers.
        let ll0 = llc.base == 0;
        if of_bits == 0 {
            // Repeat offset 1, or 2 when the literal length is 0.
            if ll0 {
                rep.swap(0, 1);
            }
            offset = rep[0];
        } else {
            // Code 1: repeat offset 2 or 3 (3 or "1 - 1" when ll is 0).
            let o = ll0 as usize + br.read_fast(1) as usize;
            let mut temp = match o {
                0 => rep[1],
                1 => rep[2],
                _ => rep[0].wrapping_sub(1),
            };
            // 0 is invalid: make it huge so execution reports corruption.
            temp = temp.wrapping_sub((temp == 0) as usize);
            if o != 0 {
                rep[2] = rep[1];
            }
            rep[1] = rep[0];
            rep[0] = temp;
            offset = temp;
        }
    }
    if ml_bits > 0 {
        match_len += br.read_fast(ml_bits) as usize;
    }
    if ll_bits + ml_bits + of_bits
        >= 64 - 7 - (fse::LL_FSE_LOG + fse::ML_FSE_LOG + fse::OFF_FSE_LOG)
    {
        br.reload();
    }
    if ll_bits > 0 {
        lit_len += br.read_fast(ll_bits) as usize;
    }
    if !last {
        // One read for the three state updates (LL bits first, then ML, then
        // OF; at most 9 + 9 + 8 bits): one dependency on the consumed count
        // instead of three.
        let (lb, mb, ob) = (
            u32::from(llc.nb_bits),
            u32::from(mlc.nb_bits),
            u32::from(ofc.nb_bits),
        );
        let v = br.read(lb + mb + ob);
        *ll = llc.next_state as usize + (v >> (mb + ob)) as usize;
        *ml = mlc.next_state as usize + ((v >> ob) & ((1 << mb) - 1)) as usize;
        *of = ofc.next_state as usize + (v & ((1 << ob) - 1)) as usize;
        br.reload();
    }
    Seq {
        lit_len,
        match_len,
        offset,
    }
}

#[allow(unsafe_code)]
mod copy {
    //! Copy helpers; every caller guarantees the ranges are in bounds.
    use core::ptr;

    /// Copies 16 bytes; the ranges must not overlap.
    #[inline(always)]
    pub(super) unsafe fn copy16(dst: *mut u8, src: *const u8) {
        // SAFETY: per the caller.
        unsafe { ptr::copy_nonoverlapping(src, dst, 16) }
    }

    #[inline(always)]
    pub(super) unsafe fn copy8(dst: *mut u8, src: *const u8) {
        // SAFETY: per the caller.
        unsafe { ptr::copy_nonoverlapping(src, dst, 8) }
    }

    /// Copies `len` bytes in 16-byte chunks, writing and reading up to 31
    /// bytes past the end. `dst - src >= 16` or the buffers are disjoint.
    #[inline(always)]
    pub(super) unsafe fn wildcopy(dst: *mut u8, src: *const u8, len: usize) {
        // SAFETY: per the caller.
        unsafe {
            copy16(dst, src);
            if len <= 16 {
                return;
            }
            let mut d = dst.add(16);
            let mut s = src.add(16);
            let end = dst.add(len);
            loop {
                copy16(d, s);
                copy16(d.add(16), s.add(16));
                d = d.add(32);
                s = s.add(32);
                if d >= end {
                    break;
                }
            }
        }
    }

    /// [`wildcopy`] with 32 bytes copied before the first test of `len`.
    #[inline(always)]
    pub(super) unsafe fn wildcopy32(dst: *mut u8, src: *const u8, len: usize) {
        // SAFETY: per the caller, as `wildcopy`: the first 32 bytes end at
        // most 31 bytes past `len`. With `dst - src` under 32, the second
        // load reads bytes the first store wrote.
        unsafe {
            copy16(dst, src);
            copy16(dst.add(16), src.add(16));
            if len > 32 {
                wildcopy(dst.add(32), src.add(32), len - 32);
            }
        }
    }

    /// Wildcopy for `8 <= dst - src < 16`: 8 bytes at a time.
    #[inline(always)]
    pub(super) unsafe fn wildcopy8(dst: *mut u8, src: *const u8, len: usize) {
        // SAFETY: per the caller.
        unsafe {
            let mut d = dst;
            let mut s = src;
            let end = dst.add(len);
            loop {
                copy8(d, s);
                d = d.add(8);
                s = s.add(8);
                if d >= end {
                    break;
                }
            }
        }
    }

    /// libzstd's `ZSTD_overlapCopy8`: copies 8 bytes from `*m` to `*o` for
    /// an offset under 16, and leaves `*o - *m >= 8`.
    #[inline(always)]
    pub(super) unsafe fn overlap_copy8(o: &mut *mut u8, m: &mut *const u8, offset: usize) {
        const DEC32: [usize; 8] = [0, 1, 2, 1, 4, 4, 4, 4];
        const DEC64: [usize; 8] = [8, 8, 8, 7, 8, 9, 10, 11];
        // SAFETY: per the caller: `*m = *o - offset` with 8 + 8 bytes in bounds.
        unsafe {
            if offset < 8 {
                let sub2 = DEC64[offset];
                *(*o) = **m;
                *(*o).add(1) = *(*m).add(1);
                *(*o).add(2) = *(*m).add(2);
                *(*o).add(3) = *(*m).add(3);
                *m = (*m).add(DEC32[offset]);
                ptr::copy_nonoverlapping(*m, (*o).add(4), 4);
                // `- sub2` can point before the start of the output (it is
                // undone by the `+ 8` below: the net move `dec32 + 8 - dec64`
                // is never negative). Wrapping arithmetic keeps that
                // well-defined (an in-bounds `sub` there is undefined, which
                // Miri reports); it compiles to the same code.
                *m = (*m).wrapping_sub(sub2);
            } else {
                copy8(*o, *m);
            }
            *m = (*m).wrapping_add(8);
            *o = (*o).add(8);
            debug_assert!(*o as usize - *m as usize >= 8);
        }
    }

    /// Whether the generic sequence loop uses the shuffle copies: on
    /// AArch64, whose baseline has NEON. (On x86-64 only the BMI2 loop
    /// does: every BMI2 CPU has SSSE3, and `cpu::bmi2` checks it.)
    pub(super) const SHUFFLE_BASELINE: bool = cfg!(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little",
        not(feature = "portable")
    ));

    /// Matches with offsets under 16 take the shuffle copy above this
    /// length; shorter ones keep the scalar copies inline (two 8-byte
    /// copies at most), so short offset-8 matches in integer data and text
    /// run exactly the code they did before.
    const SHUFFLE_MIN: usize = 16;

    /// [`match_copy`]'s copy for offsets under 8 (with `SHUF`): libzstd's
    /// scalar `overlap_copy8`, which reads 4 bytes back from 4 single-byte
    /// stores (a store-forwarding stall).
    pub(super) const UNDER8_SCALAR: u8 = 0;
    /// The pattern from the 8 bytes before the match, no reload of bytes
    /// just stored, inline in the sequence loop ([`shuffle::pattern16`]):
    /// the faster loop on AMD (Zen 3).
    #[cfg_attr(
        not(all(target_arch = "x86_64", not(feature = "portable"))),
        allow(dead_code)
    )]
    pub(super) const UNDER8_INLINE: u8 = 1;
    /// The same copy out of line ([`shuffle::copy_under8`]): inline, the
    /// loop measured up to 5% slower on Intel (Alder Lake) on data
    /// without such offsets, and out of line up to 5% slower on AMD.
    pub(super) const UNDER8_CALL: u8 = 2;

    /// Copies a match of `match_len` bytes from `offset` bytes back,
    /// writing up to 31 bytes past its end; `in_prefix` (at least
    /// `offset`) bytes before it are written output. `SHUF` selects the
    /// shuffle copies for offsets under 16 ([`shuffle::short_copy`], and
    /// with `UNDER8` other than [`UNDER8_SCALAR`] those for offsets under
    /// 8); the caller guarantees the CPU has their instructions. `WIDE`
    /// copies 32 bytes up front for offsets of 16 or more, instead of 16.
    #[inline(always)]
    pub(super) unsafe fn match_copy<const SHUF: bool, const UNDER8: u8, const WIDE: bool>(
        mop: *mut u8,
        offset: usize,
        match_len: usize,
        in_prefix: usize,
    ) {
        debug_assert!(offset > 0 && match_len > 0 && offset <= in_prefix);
        // SAFETY: per the caller: `mop - in_prefix .. mop` is written
        // output and `mop .. mop + match_len + 32` is writable.
        unsafe {
            let mut mop = mop;
            let mut mp: *const u8 = mop.sub(offset);
            if offset >= 16 {
                if WIDE {
                    wildcopy32(mop, mp, match_len);
                } else {
                    wildcopy(mop, mp, match_len);
                }
            } else if !SHUF || UNDER8 == UNDER8_SCALAR {
                if SHUF && match_len > SHUFFLE_MIN {
                    shuffle::short_copy(mop, mp, offset, match_len, 0);
                } else {
                    overlap_copy8(&mut mop, &mut mp, offset);
                    if match_len > 8 {
                        wildcopy8(mop, mp, match_len - 8);
                    }
                }
            // The order of the tests is the CPU's. Intel (Alder Lake) is
            // 6% faster with the length tested first, as above (9 cases of
            // integer data and text on one core; u64delta 8%); AMD (Zen 3)
            // with the offset first, 1.6% on Silesia and 1.8% on
            // dictionary frames (the decode suite, 4 code layouts). Offsets
            // 8 to 15 take main's code in both: LLVM compiles `copy8` and a
            // `wildcopy8` from 8 bytes on differently, 2.7% slower on Intel
            // over those 9 cases (u64delta 6-8%).
            } else if UNDER8 == UNDER8_CALL {
                if match_len > SHUFFLE_MIN {
                    shuffle::short_copy(mop, mp, offset, match_len, in_prefix);
                } else if offset >= 8 {
                    overlap_copy8(&mut mop, &mut mp, offset);
                    if match_len > 8 {
                        wildcopy8(mop, mp, match_len - 8);
                    }
                } else {
                    shuffle::copy_under8(mop, offset, match_len, in_prefix);
                }
            } else if offset >= 8 {
                if match_len > SHUFFLE_MIN {
                    shuffle::short_copy(mop, mp, offset, match_len, 0);
                } else {
                    overlap_copy8(&mut mop, &mut mp, offset);
                    if match_len > 8 {
                        wildcopy8(mop, mp, match_len - 8);
                    }
                }
            } else if in_prefix >= 8 {
                if match_len <= SHUFFLE_MIN {
                    shuffle::pattern16(mop, offset);
                } else {
                    shuffle::short_copy(mop, mp, offset, match_len, in_prefix);
                }
            } else if match_len > SHUFFLE_MIN {
                shuffle::short_copy(mop, mp, offset, match_len, 0);
            } else {
                overlap_copy8(&mut mop, &mut mp, offset);
                if match_len > 8 {
                    wildcopy8(mop, mp, match_len - 8);
                }
            }
        }
    }

    /// Matches with offsets under 16, 16 bytes per store: one period of
    /// the pattern in a vector register, advanced by a byte shuffle with no
    /// load in the loop (libzstd's scalar loop stores 8 bytes per
    /// iteration and reloads what it just stored). From meta/zstd#4718,
    /// but the first vector is built from two 8-byte loads of already
    /// written bytes (each inside one earlier store, so store-forwarded)
    /// instead of 16 scalar bytes and a 16-byte reload.
    #[cfg(any(
        all(target_arch = "x86_64", not(feature = "portable")),
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little",
            not(feature = "portable")
        )
    ))]
    mod shuffle {
        #[cfg(target_arch = "aarch64")]
        use core::arch::aarch64::{
            uint8x16_t as V, vcombine_u8, vld1_u8, vld1q_u8, vqtbl1q_u8, vst1q_u8,
        };
        #[cfg(target_arch = "x86_64")]
        use core::arch::x86_64::{
            __m128i as V, _mm_load_si128, _mm_loadl_epi64, _mm_shuffle_epi8, _mm_storeu_si128,
            _mm_unpacklo_epi64,
        };

        /// Shuffle indexes for the short-offset copies (meta/zstd#4718). Row
        /// `o` serves offset `o` (row 0 is unused).
        #[repr(C, align(16))]
        struct ShufTables {
            /// The first 16 output bytes from the register the copy starts
            /// with. Offsets under 8 (after `overlap_copy8` wrote the first 8
            /// bytes): byte `k` is output byte `k - 8`, so lane `j` takes
            /// `(8 + j) % o`. Offsets 8 to 15: bytes 0-7 are source bytes 0-7
            /// and bytes 8-15 source bytes `o - 8 .. o`, so lane `j` takes
            /// source byte `s = j % o`, at `s` or `s + 16 - o`.
            init: [[u8; 16]; 16],
            /// The next 16 bytes of the pattern from the last 16: lane `j`
            /// takes `(16 + j) % o` (the output repeats with period `o`).
            adv: [[u8; 16]; 16],
            /// Offsets under 8: the first 16 output bytes from the 8 bytes
            /// before the match, whose last `o` are the pattern: lane `j`
            /// takes `8 - o + j % o`.
            back: [[u8; 16]; 8],
        }

        static SHUF_TABLES: ShufTables = {
            let mut init = [[0u8; 16]; 16];
            let mut adv = [[0u8; 16]; 16];
            let mut back = [[0u8; 16]; 8];
            let mut o = 1;
            while o < 16 {
                let mut j = 0;
                while j < 16 {
                    adv[o][j] = ((16 + j) % o) as u8;
                    if o < 8 {
                        back[o][j] = (8 - o + j % o) as u8;
                    }
                    init[o][j] = if o < 8 {
                        (8 + j) % o
                    } else if j % o < 8 {
                        j % o
                    } else {
                        j % o + 16 - o
                    } as u8;
                    j += 1;
                }
                o += 1;
            }
            ShufTables { init, adv, back }
        };

        /// The tables' address, for the asm sequence loop
        /// (`seq_asm::SeqAsmArgs::shuf`): `init`, `adv`, `back` in order.
        #[cfg(target_arch = "x86_64")]
        pub(in super::super) fn tables() -> *const u8 {
            (&raw const SHUF_TABLES).cast()
        }

        /// `lo[..8]` then `hi[..8]`.
        #[inline(always)]
        unsafe fn load8x2(lo: *const u8, hi: *const u8) -> V {
            // SAFETY: per the caller, 8 readable bytes at each.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                return _mm_unpacklo_epi64(_mm_loadl_epi64(lo.cast()), _mm_loadl_epi64(hi.cast()));
                #[cfg(target_arch = "aarch64")]
                return vcombine_u8(vld1_u8(lo), vld1_u8(hi));
            }
        }

        /// `p[..8]` in the low half (the high half is not used).
        #[inline(always)]
        unsafe fn load8(p: *const u8) -> V {
            // SAFETY: per the caller, 8 readable bytes.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                return _mm_loadl_epi64(p.cast());
                #[cfg(target_arch = "aarch64")]
                return vcombine_u8(vld1_u8(p), vld1_u8(p));
            }
        }

        /// `t` (16-byte aligned).
        #[inline(always)]
        fn table(t: &[u8; 16]) -> V {
            // SAFETY: 16 readable bytes, aligned (`ShufTables` is
            // `align(16)` and its rows are 16 bytes).
            unsafe {
                #[cfg(target_arch = "x86_64")]
                return _mm_load_si128(t.as_ptr().cast());
                #[cfg(target_arch = "aarch64")]
                return vld1q_u8(t.as_ptr());
            }
        }

        /// Lane `j` of the result is lane `idx[j]` of `v` (`idx[j] < 16`).
        #[inline(always)]
        unsafe fn shuffle(v: V, idx: V) -> V {
            // SAFETY: the caller guarantees SSSE3 (x86-64); NEON is in
            // the AArch64 baseline.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                return _mm_shuffle_epi8(v, idx);
                #[cfg(target_arch = "aarch64")]
                return vqtbl1q_u8(v, idx);
            }
        }

        #[inline(always)]
        unsafe fn store16(dst: *mut u8, v: V) {
            // SAFETY: per the caller, 16 writable bytes.
            unsafe {
                #[cfg(target_arch = "x86_64")]
                _mm_storeu_si128(dst.cast(), v);
                #[cfg(target_arch = "aarch64")]
                vst1q_u8(dst, v);
            }
        }

        /// Copies a match of `match_len` bytes from `mp = mop - offset`,
        /// `1 <= offset < 16`, writing up to 15 bytes past its end;
        /// `in_prefix` (0, or at least `offset`) bytes before it are
        /// written output: with 8 of them, a match with an offset under 8
        /// starts from the 8 bytes before it, as [`pattern16`]. On x86-64
        /// the CPU must have SSSE3. Cold and out of line, so the sequence
        /// loop keeps the exact code (and registers) of the scalar copy
        /// for the common short matches: inlined, or called from inside
        /// it, it measured 2-5% slower on short offset-8 matches and on
        /// nci.
        #[cold]
        #[inline(never)]
        #[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
        pub(in super::super) unsafe fn short_copy(
            mop: *mut u8,
            mp: *const u8,
            offset: usize,
            match_len: usize,
            in_prefix: usize,
        ) {
            debug_assert!((1..16).contains(&offset));
            debug_assert!(match_len > 8);
            debug_assert_eq!(mop as usize - mp as usize, offset);
            // SAFETY: per the caller: `mp .. mop` (and `mop - in_prefix ..
            // mop`) is written output and `mop .. mop + match_len + 15` is
            // writable. The loads read only written bytes: for offsets
            // under 8, `o - 8 .. o` (just written by `overlap_copy8`, or
            // `mop - 8 .. mop` in `under8_body`); else `mp .. mp + 8` and
            // `mop - 8 .. mop`, both in `mp .. mop`.
            unsafe {
                if offset < 8 && in_prefix >= 8 {
                    return under8_body(mop, offset, match_len, in_prefix);
                }
                let (mut o, r) = if offset < 8 {
                    let (mut o, mut m) = (mop, mp);
                    super::overlap_copy8(&mut o, &mut m, offset);
                    (o, load8x2(o.sub(8), o.sub(8)))
                } else {
                    (mop, load8x2(mp, mop.sub(8)))
                };
                let end = mop as usize + match_len;
                let mut p = shuffle(r, table(&SHUF_TABLES.init[offset]));
                let adv = table(&SHUF_TABLES.adv[offset]);
                loop {
                    store16(o, p);
                    o = o.add(16);
                    if o as usize >= end {
                        break;
                    }
                    p = shuffle(p, adv);
                }
            }
        }

        /// The first 16 bytes of a match with `1 <= offset < 8` at `mop`,
        /// from the 8 bytes before it (written output), with no reload of
        /// bytes just stored: enough for a match of up to 16 bytes. On
        /// x86-64 the CPU must have SSSE3.
        #[inline(always)]
        pub(in super::super) unsafe fn pattern16(mop: *mut u8, offset: usize) {
            debug_assert!((1..8).contains(&offset));
            // SAFETY: per the caller: `mop - 8 .. mop` is written output and
            // `mop .. mop + 16` writable.
            unsafe {
                store16(
                    mop,
                    shuffle(load8(mop.sub(8)), table(&SHUF_TABLES.back[offset])),
                )
            }
        }

        /// A match with `1 <= offset < 8` at `mop`, writing up to 15
        /// bytes past its end; `in_prefix` bytes before it are written
        /// output. With 8 of them, the pattern comes from the 8 bytes
        /// before the match, as [`pattern16`]. Out of line
        /// ([`UNDER8_CALL`](super::UNDER8_CALL)). On x86-64 the CPU must
        /// have SSSE3.
        #[inline(never)]
        #[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
        pub(in super::super) unsafe fn copy_under8(
            mop: *mut u8,
            offset: usize,
            match_len: usize,
            in_prefix: usize,
        ) {
            // SAFETY: per the caller.
            unsafe { under8_body(mop, offset, match_len, in_prefix) }
        }

        /// The body of [`copy_under8`] and [`short_copy`].
        #[inline(always)]
        unsafe fn under8_body(mop: *mut u8, offset: usize, match_len: usize, in_prefix: usize) {
            debug_assert!((1..8).contains(&offset) && offset <= in_prefix);
            // SAFETY: per the caller: `mop - in_prefix .. mop` is written
            // output and `mop .. mop + match_len + 15` writable.
            unsafe {
                if in_prefix < 8 {
                    let mp: *const u8 = mop.sub(offset);
                    if match_len > super::SHUFFLE_MIN {
                        short_copy(mop, mp, offset, match_len, 0);
                    } else {
                        let (mut o, mut m) = (mop, mp);
                        super::overlap_copy8(&mut o, &mut m, offset);
                        if match_len > 8 {
                            super::wildcopy8(o, m, match_len - 8);
                        }
                    }
                    return;
                }
                let mut p = shuffle(load8(mop.sub(8)), table(&SHUF_TABLES.back[offset]));
                store16(mop, p);
                if match_len <= 16 {
                    return;
                }
                let adv = table(&SHUF_TABLES.adv[offset]);
                let end = mop as usize + match_len;
                let mut o = mop.add(16);
                loop {
                    p = shuffle(p, adv);
                    store16(o, p);
                    o = o.add(16);
                    if o as usize >= end {
                        break;
                    }
                }
            }
        }
    }

    /// [`shuffle::tables`].
    #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
    pub(super) fn shuffle_tables() -> *const u8 {
        shuffle::tables()
    }

    /// Never selected here (`SHUF` is false): the scalar copies.
    #[cfg(not(any(
        all(target_arch = "x86_64", not(feature = "portable")),
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little",
            not(feature = "portable")
        )
    )))]
    mod shuffle {
        pub(in super::super) unsafe fn short_copy(
            mop: *mut u8,
            mp: *const u8,
            offset: usize,
            match_len: usize,
            _in_prefix: usize,
        ) {
            let (mut o, mut m) = (mop, mp);
            // SAFETY: per the caller.
            unsafe {
                super::overlap_copy8(&mut o, &mut m, offset);
                super::wildcopy8(o, m, match_len - 8);
            }
        }

        pub(in super::super) unsafe fn pattern16(mop: *mut u8, offset: usize) {
            // SAFETY: per the caller.
            unsafe { copy_under8(mop, offset, 16, 8) }
        }

        pub(in super::super) unsafe fn copy_under8(
            mop: *mut u8,
            offset: usize,
            match_len: usize,
            _in_prefix: usize,
        ) {
            let (mut o, mut m): (*mut u8, *const u8) = (mop, mop.wrapping_sub(offset));
            // SAFETY: per the caller.
            unsafe {
                super::overlap_copy8(&mut o, &mut m, offset);
                if match_len > 8 {
                    super::wildcopy8(o, m, match_len - 8);
                }
            }
        }
    }
}

/// Executes one sequence inside a decode loop: the fast path when the
/// sequence (plus the wildcopy slack) fits in the output and the literals,
/// else `exec_sequence_end`; then `continue`s the loop. The loop's
/// cursors (`op`, `lp`) and bounds are passed by name so the fast and the
/// checked loop share it with everything in registers.
macro_rules! exec_seq {
    ($shuf:ident, $under8:expr, $wide:expr, $dict_frame:expr; $seq:expr; $op:ident, $lp:ident; $base:ident, $cap:ident, $prefix_start:ident,
     $oend_w:ident, $lit_start:ident, $lit_end:ident, $lit_total:expr, $prefix:ident,
     $dict:ident) => {{
        let seq = $seq;
        let seq_len = seq.lit_len + seq.match_len;
        // In u64 so the sums can't wrap on 32-bit targets (free on 64-bit).
        if $lp as u64 + seq.lit_len as u64 > $lit_end as u64
            || $op as u64 + seq_len as u64 > $oend_w as u64
        {
            let o = $op as usize - $base as usize;
            let mut lit = $lp as usize - $lit_start as usize;
            let o = exec_sequence_end(
                $base,
                $cap,
                o,
                seq.lit_len,
                seq.match_len,
                seq.offset,
                $lit_start,
                $lit_total,
                &mut lit,
                $prefix,
                $dict,
            )?;
            // SAFETY: the new positions are within the output and literals.
            unsafe {
                $op = $base.add(o);
                $lp = $lit_start.add(lit);
            }
            continue;
        }
        // SAFETY: the sequence plus WILDCOPY_OVERLENGTH fits in the
        // output, so every wildcopy write is in bounds; the literals have
        // WILDCOPY_OVERLENGTH readable bytes past their end (see
        // `decode_literals`); match sources are checked to lie in the
        // dictionary (here or in `dict_match`) or in already written output.
        unsafe {
            copy::copy16($op, $lp);
            if seq.lit_len > 16 {
                copy::wildcopy($op.add(16), $lp.add(16), seq.lit_len - 16);
            }
            $lp = $lp.add(seq.lit_len);
            let mop = $op.add(seq.lit_len);
            let op_end = $op.add(seq_len);
            let match_len = seq.match_len;
            let offset = seq.offset;
            let in_prefix = mop as usize - $prefix_start as usize;
            // In small frames with a dictionary (`$dict_frame`), whether a
            // match starts in the dictionary or in the output is close to
            // random: no branch on it, as in the asm loop (`seq_asm`), which
            // leaves the last sequences of a block to this one (many of a
            // 256-byte frame's). `back1` is how far before the dictionary's
            // end it starts, minus 1; for a match in the output that wraps,
            // far over any match length. So the copy, which reads up to 31
            // bytes past the match, stays in the dictionary.
            if $dict_frame && offset >= 16 {
                let back1 = offset.wrapping_sub(in_prefix).wrapping_sub(1);
                if offset <= in_prefix + $dict.len() && back1 >= match_len + 31 {
                    let in_dict = $dict
                        .as_ptr_range()
                        .end
                        .wrapping_sub(offset.wrapping_sub(in_prefix));
                    let in_output = mop.cast_const().wrapping_sub(offset);
                    let mp =
                        core::hint::select_unpredictable(offset > in_prefix, in_dict, in_output);
                    copy::wildcopy32(mop, mp, match_len);
                    $op = op_end;
                    continue;
                }
            }
            if offset > in_prefix {
                dict_match(mop, offset, in_prefix, match_len, $prefix_start, $dict)?;
                $op = op_end;
                continue;
            }
            copy::match_copy::<$shuf, { $under8 }, { $wide }>(mop, offset, match_len, in_prefix);
            $op = op_end;
        }
    }};
}

/// The fused decode + execute loop (libzstd's `ZSTD_decompressSequences_body`).
/// (Decoding batches of sequences first and executing them after was
/// measured 15% slower.) `SHUF` enables the byte-shuffle copy for long
/// matches with offsets under 16, and `UNDER8` selects the copy for
/// offsets under 8 and `WIDE` the 32-byte copy ([`copy::match_copy`]); the caller guarantees SSSE3
/// (x86-64) or NEON (AArch64). `ASM` runs the asm loop first, and copies
/// matches from the dictionary without a branch (it's for frames with one).
#[inline(always)]
#[allow(clippy::too_many_arguments, unsafe_code)]
fn sequences_body<const SHUF: bool, const UNDER8: u8, const ASM: bool, const WIDE: bool>(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    let mut br = BitReader::new(src)?;
    let tp = t.cells.as_ptr();
    let mut ll = LL_KIND.region + br.read(t.log[0]) as usize;
    br.reload();
    let mut of = OF_KIND.region + br.read(t.log[1]) as usize;
    br.reload();
    let mut ml = ML_KIND.region + br.read(t.log[2]) as usize;
    br.reload();
    let mut reps = *rep;

    // Pointers rather than base + index: fewer live registers. Addresses
    // are compared as integers so a corrupt length never forms an
    // out-of-bounds pointer.
    let base = out.ptr;
    let cap = out.cap;
    // SAFETY: `out.pos <= cap` and `prefix <= out.pos`.
    let (mut op, prefix_start) = unsafe { (base.add(out.pos), base.add(prefix)) };
    let oend_w = base as usize + cap.saturating_sub(WILDCOPY_OVERLENGTH);
    let lit_start = lits.ptr;
    let lit_end = lits.ptr as usize + lits.len;
    let mut lp = lits.ptr;

    let mut n = nb_seq;
    // Fast loop: the sentinel bit reader (`FastBits`), whose reloads have
    // no bounds checks. A sequence reloads at most twice, 8 bytes each, so
    // it runs while 16 bytes remain before the window.
    if n > 0 && br.pos() >= 16 {
        let mut fb = br.fast();
        // SAFETY: `pos() >= 16`.
        let limit = unsafe { br.start().add(16) };
        // The asm loop first (`ASM`, x86-64 only), for every sequence it
        // executes; a sequence it returns decoded but not executed
        // (`pending`) runs here, then the asm resumes.
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        if ASM {
            while n > 1 && fb.ip >= limit {
                let mut a = crate::seq_asm::SeqAsmArgs {
                    bits: fb.raw(),
                    ip: fb.ip,
                    ll: tp.wrapping_add(ll),
                    ml: tp.wrapping_add(ml),
                    of: tp.wrapping_add(of),
                    rep: reps,
                    op,
                    lp,
                    n,
                    tp,
                    limit,
                    lit_end: lit_start.wrapping_add(lits.len),
                    oend_w: base.wrapping_add(cap.saturating_sub(WILDCOPY_OVERLENGTH)),
                    prefix_start,
                    dict_end: dict.as_ptr().wrapping_add(dict.len()),
                    dict_len: dict.len(),
                    shuf: copy::shuffle_tables(),
                    pend_lit: 0,
                    pend_match: 0,
                    pending: 0,
                };
                debug_assert!(ll < fse::SEQ_TABLE_SIZE && ml < fse::SEQ_TABLE_SIZE);
                debug_assert!(of < fse::SEQ_TABLE_SIZE);
                // SAFETY: this function runs only on CPUs with BMI1, BMI2
                // and SSSE3 (`sequences_bmi2_asm`); `n > 1` and `ip >=
                // limit` (the start of the bitstream plus 16), `fb` is the
                // reader at `ip`; the states are cells of `t`; the literals
                // carry `WILDCOPY_OVERLENGTH` readable bytes; `op` is at
                // most `cap`, with the output from `prefix_start` to `op`
                // written; the dictionary is another buffer than the
                // output's writable part (see `dict_match`).
                unsafe { crate::seq_asm::run(&mut a) };
                debug_assert!(a.n < n && a.ip >= br.start());
                debug_assert!(a.op as usize <= base as usize + cap);
                debug_assert!(a.lp as usize <= lit_end);
                #[cfg(debug_assertions)]
                ASM_SEQS.fetch_add(n - a.n - a.pending, Ordering::Relaxed);
                fb = crate::bits::FastBits::from_raw(a.bits, a.ip);
                ll = (a.ll as usize - tp as usize) / core::mem::size_of::<SeqSymbol>();
                ml = (a.ml as usize - tp as usize) / core::mem::size_of::<SeqSymbol>();
                of = (a.of as usize - tp as usize) / core::mem::size_of::<SeqSymbol>();
                debug_assert!(ll < fse::SEQ_TABLE_SIZE && ml < fse::SEQ_TABLE_SIZE);
                debug_assert!(of < fse::SEQ_TABLE_SIZE);
                reps = a.rep;
                op = a.op;
                lp = a.lp;
                n = a.n;
                if a.pending == 0 {
                    break;
                }
                let seq = Seq {
                    lit_len: a.pend_lit,
                    match_len: a.pend_match,
                    offset: reps[0],
                };
                exec_seq!(SHUF, UNDER8, WIDE, ASM; seq; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
            }
        }
        // The padding places the loop's code in 64-byte lines: 8 bytes
        // measured best (EPYC 7543: 1.3% over 32 on 100 decode cases, and
        // 0, 16, 24, 40, 48 and 56 tried); re-measure after changes to
        // the loop.
        align_hot_loop!(8);
        while n > 0 && fb.ip >= limit {
            n -= 1;
            let seq = decode_sequence(&mut fb, tp, &mut ll, &mut ml, &mut of, &mut reps, n == 0);
            exec_seq!(SHUF, UNDER8, WIDE, ASM; seq; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
        }
        br = br.resume(fb);
    }
    // The last sequences, with the checked reader.
    while n > 0 {
        n -= 1;
        let seq = decode_sequence(&mut br, tp, &mut ll, &mut ml, &mut of, &mut reps, n == 0);
        exec_seq!(SHUF, UNDER8, WIDE, ASM; seq; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
    }
    *rep = reps;
    if !br.is_end() {
        return Err(Error::Corrupted);
    }
    // Last literals.
    let last = lit_end - lp as usize;
    let o = op as usize - base as usize;
    if last > cap - o {
        return Err(Error::OutputTooSmall);
    }
    // SAFETY: `last` literals remain and the output has room for them.
    unsafe { ptr::copy_nonoverlapping(lp, op, last) };
    out.pos = o + last;
    Ok(())
}

/// Sequences decoded ahead of execution in the prefetching loop
/// (libzstd's `ADVANCED_SEQS`).
const ADVANCED_SEQS: usize = 8;

/// The prefetching loop (libzstd's `ZSTD_decompressSequencesLong_body`):
/// sequences are decoded [`ADVANCED_SEQS`] ahead of their execution, and
/// each one's match source is prefetched when it is decoded, so that the
/// cache misses of long offsets (or a cold dictionary) overlap. Same
/// execution as [`sequences_body`].
#[inline(always)]
#[allow(clippy::too_many_arguments, unsafe_code)]
fn sequences_long_body<const SHUF: bool>(
    t: &SeqTables,
    rep: &mut [usize; 3],
    src: &[u8],
    nb_seq: usize,
    lits: &Literals,
    out: &mut Output,
    prefix: usize,
    dict: &[u8],
) -> Result<()> {
    let mut br = BitReader::new(src)?;
    let tp = t.cells.as_ptr();
    let mut ll = LL_KIND.region + br.read(t.log[0]) as usize;
    br.reload();
    let mut of = OF_KIND.region + br.read(t.log[1]) as usize;
    br.reload();
    let mut ml = ML_KIND.region + br.read(t.log[2]) as usize;
    br.reload();
    let mut reps = *rep;

    let base = out.ptr;
    let cap = out.cap;
    // SAFETY: `out.pos <= cap` and `prefix <= out.pos`.
    let (mut op, prefix_start) = unsafe { (base.add(out.pos), base.add(prefix)) };
    let oend_w = base as usize + cap.saturating_sub(WILDCOPY_OVERLENGTH);
    let lit_start = lits.ptr;
    let lit_end = lits.ptr as usize + lits.len;
    let mut lp = lits.ptr;
    let dict_end = dict.as_ptr().wrapping_add(dict.len());
    // Output position (relative to the prefix) after the sequences decoded
    // so far, for the prefetches.
    let mut pf = out.pos - prefix;

    let mut ring = [Seq {
        lit_len: 0,
        match_len: 0,
        offset: 0,
    }; ADVANCED_SEQS];
    let advance = nb_seq.min(ADVANCED_SEQS);
    let mut i = 0;
    while i < advance {
        let seq = decode_sequence(
            &mut br,
            tp,
            &mut ll,
            &mut ml,
            &mut of,
            &mut reps,
            i + 1 == nb_seq,
        );
        pf = prefetch_match(pf, &seq, prefix_start, dict_end);
        ring[i] = seq;
        i += 1;
    }
    // Decode sequence `i`, execute sequence `i - ADVANCED_SEQS` (whose ring
    // slot it takes). The sentinel bit reader while 16 bytes remain before
    // the window, as in `sequences_body`. (Counting down instead, as
    // `sequences_body` does, measured 3% slower.)
    if i < nb_seq && br.pos() >= 16 {
        let mut fb = br.fast();
        // SAFETY: `pos() >= 16`.
        let limit = unsafe { br.start().add(16) };
        while i < nb_seq && fb.ip >= limit {
            let seq = decode_sequence(
                &mut fb,
                tp,
                &mut ll,
                &mut ml,
                &mut of,
                &mut reps,
                i + 1 == nb_seq,
            );
            pf = prefetch_match(pf, &seq, prefix_start, dict_end);
            let exec = core::mem::replace(&mut ring[i % ADVANCED_SEQS], seq);
            i += 1;
            exec_seq!(SHUF, copy::UNDER8_SCALAR, false, false; exec; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
        }
        br = br.resume(fb);
    }
    while i < nb_seq {
        let seq = decode_sequence(
            &mut br,
            tp,
            &mut ll,
            &mut ml,
            &mut of,
            &mut reps,
            i + 1 == nb_seq,
        );
        pf = prefetch_match(pf, &seq, prefix_start, dict_end);
        let exec = core::mem::replace(&mut ring[i % ADVANCED_SEQS], seq);
        i += 1;
        exec_seq!(SHUF, copy::UNDER8_SCALAR, false, false; exec; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
    }
    if !br.is_end() {
        return Err(Error::Corrupted);
    }
    // The last `advance` sequences, still in the ring.
    let mut i = nb_seq - advance;
    while i < nb_seq {
        let exec = ring[i % ADVANCED_SEQS];
        i += 1;
        exec_seq!(SHUF, copy::UNDER8_SCALAR, false, false; exec; op, lp; base, cap, prefix_start, oend_w, lit_start, lit_end, lits.len, prefix, dict);
    }
    *rep = reps;
    // Last literals.
    let last = lit_end - lp as usize;
    let o = op as usize - base as usize;
    if last > cap - o {
        return Err(Error::OutputTooSmall);
    }
    // SAFETY: `last` literals remain and the output has room for them.
    unsafe { ptr::copy_nonoverlapping(lp, op, last) };
    out.pos = o + last;
    Ok(())
}

/// Exact-size execution near the end of the buffer (libzstd's
/// `ZSTD_execSequenceEnd`). Returns the new output position.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments, unsafe_code)]
fn exec_sequence_end(
    base: *mut u8,
    cap: usize,
    o: usize,
    lit_len: usize,
    match_len: usize,
    offset: usize,
    lit_base: *const u8,
    lit_total: usize,
    lit: &mut usize,
    prefix: usize,
    dict: &[u8],
) -> Result<usize> {
    let total = lit_len.checked_add(match_len).ok_or(Error::Corrupted)?;
    if total > cap - o {
        return Err(Error::OutputTooSmall);
    }
    if lit_len > lit_total - *lit {
        return Err(Error::Corrupted);
    }
    let o_lit_end = o + lit_len;
    let in_prefix = o_lit_end - prefix;
    if offset > in_prefix + dict.len() {
        return Err(Error::Corrupted);
    }
    // SAFETY: the literal and output ranges were checked above; the match
    // source is in the dictionary or before `op` in the output.
    unsafe {
        ptr::copy_nonoverlapping(lit_base.add(*lit), base.add(o), lit_len);
        *lit += lit_len;
        let mut op = base.add(o_lit_end);
        let mut match_len = match_len;
        if offset > in_prefix {
            let back = offset - in_prefix;
            let dp = dict.as_ptr().add(dict.len() - back);
            let n = back.min(match_len);
            ptr::copy_nonoverlapping(dp, op, n);
            op = op.add(n);
            match_len -= n;
            if match_len == 0 {
                return Ok(o + total);
            }
            // The rest starts at the beginning of the prefix.
            let mp = base.add(prefix);
            overlapping_copy(op, mp, match_len);
        } else {
            let mp = op.sub(offset);
            overlapping_copy(op, mp, match_len);
        }
    }
    Ok(o + total)
}

/// Forward copy where `src` may be less than `len` bytes before `dst`
/// (the copy repeats the pattern, like LZ77).
#[inline]
#[allow(unsafe_code)]
unsafe fn overlapping_copy(dst: *mut u8, src: *const u8, len: usize) {
    let dist = dst as usize - src as usize;
    // SAFETY: per the caller, `src < dst` and both ranges are in bounds.
    unsafe {
        if dist >= len {
            ptr::copy_nonoverlapping(src, dst, len);
        } else {
            for i in 0..len {
                *dst.add(i) = *src.add(i);
            }
        }
    }
}

/// A match that starts in the dictionary (rare: kept out of the hot loop
/// so the dictionary's pointer and length don't take registers there).
/// The output has `WILDCOPY_OVERLENGTH` writable bytes after the match
/// (the fast path of `exec_seq!`).
#[cold]
#[inline(never)]
#[allow(unsafe_code)]
fn dict_match(
    mop: *mut u8,
    offset: usize,
    in_prefix: usize,
    match_len: usize,
    prefix_start: *mut u8,
    dict: &[u8],
) -> Result<()> {
    if offset > in_prefix + dict.len() {
        return Err(Error::Corrupted);
    }
    let back = offset - in_prefix;
    if back >= match_len + WILDCOPY_OVERLENGTH {
        // All in the dictionary, with `WILDCOPY_OVERLENGTH` readable bytes
        // after it: copied in 16-byte chunks rather than by a `memcpy`
        // call (libzstd's `ZSTD_execSequence` calls `memmove`). Most
        // matches of a small frame are in its dictionary.
        // SAFETY: `back <= dict.len()` and the bytes read and written past
        // the match are in the dictionary and in the output's slack; the
        // dictionary is another buffer than the output written (or window
        // history after the output's capacity).
        unsafe { copy::wildcopy(mop, dict.as_ptr().add(dict.len() - back), match_len) };
        return Ok(());
    }
    let n = back.min(match_len);
    // SAFETY: `back <= dict.len()`; the caller checked the output has room
    // for the match; the rest of the match starts at `prefix_start`, which
    // is `offset` bytes before its destination.
    unsafe {
        ptr::copy_nonoverlapping(dict.as_ptr().add(dict.len() - back), mop, n);
        if match_len > n {
            overlapping_copy(mop.add(n), prefix_start, match_len - n);
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use alloc::{format, vec};

    /// Whether `copy::match_copy::<true>` may run here.
    fn shuffle_ok() -> bool {
        #[cfg(all(target_arch = "x86_64", not(feature = "portable"), feature = "std"))]
        return std::is_x86_feature_detected!("ssse3");
        // AArch64 (NEON baseline), or the scalar stand-in.
        #[allow(unreachable_code)]
        true
    }

    /// Every offset 1-31 and lengths around the 8/16/32-byte steps, with
    /// exactly `WILDCOPY_OVERLENGTH` bytes of room after the match (then
    /// guard bytes that must stay untouched) and the source at the start
    /// of the buffer.
    fn check_match_copy<const SHUF: bool, const UNDER8: u8, const WIDE: bool>() {
        const GUARD: usize = 16;
        let lens: &[usize] = if cfg!(miri) {
            &[1, 3, 8, 9, 16, 17, 33]
        } else {
            &[
                1, 2, 3, 4, 5, 7, 8, 9, 10, 15, 16, 17, 18, 23, 24, 25, 31, 32, 33, 34, 47, 48, 49,
                63, 64, 65, 100, 255,
            ]
        };
        // `lead` bytes of earlier output before the match's source: with
        // 8 or more before the match, offsets under 8 take the copy from
        // the 8 bytes before it.
        for lead in [0, 1, 7, 9] {
            for offset in 1..32 {
                for &len in lens {
                    let start = lead + offset;
                    let total = start + len + WILDCOPY_OVERLENGTH + GUARD;
                    let mut buf = vec![0xA5u8; total];
                    for (i, b) in buf[..start].iter_mut().enumerate() {
                        *b = (i * 37 + offset * 11 + 1) as u8;
                    }
                    let mut want = buf[..start].to_vec();
                    for i in 0..len {
                        want.push(want[lead + i]);
                    }
                    // SAFETY: `start` written bytes precede the match and
                    // `len + WILDCOPY_OVERLENGTH` bytes follow it.
                    unsafe {
                        copy::match_copy::<SHUF, UNDER8, WIDE>(
                            buf.as_mut_ptr().add(start),
                            offset,
                            len,
                            start,
                        )
                    };
                    let what = format!(
                        "lead {lead} offset {offset} len {len} shuffle {SHUF} {UNDER8} wide {WIDE}"
                    );
                    assert!(buf[..start + len] == want[..], "{what}");
                    assert!(
                        buf[total - GUARD..].iter().all(|&b| b == 0xA5),
                        "{what}: wrote past the slack"
                    );
                }
            }
        }
    }

    #[test]
    fn match_copy_scalar() {
        check_match_copy::<false, { copy::UNDER8_SCALAR }, false>();
        check_match_copy::<false, { copy::UNDER8_SCALAR }, true>();
    }

    #[test]
    fn match_copy_shuffle() {
        if shuffle_ok() {
            check_match_copy::<true, { copy::UNDER8_SCALAR }, false>();
            check_match_copy::<true, { copy::UNDER8_INLINE }, false>();
            check_match_copy::<true, { copy::UNDER8_INLINE }, true>();
            check_match_copy::<true, { copy::UNDER8_CALL }, false>();
        }
    }

    /// Text-like data with repeats near and far.
    fn text(len: usize) -> Vec<u8> {
        let words: [&[u8]; 8] = [
            b"zstd ",
            b"window ",
            b"prefetch ",
            b"the ",
            b"sequence ",
            b"of ",
            b"long ",
            b"\n",
        ];
        let mut v = Vec::with_capacity(len + 16);
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        while v.len() < len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            if x.is_multiple_of(7) && v.len() > 100 {
                // Copy an earlier stretch.
                let from = (x >> 20) as usize % (v.len() - 50);
                let n = 8 + (x >> 40) as usize % 40;
                for i in 0..n {
                    v.push(v[from + i]);
                }
            } else {
                v.extend_from_slice(words[(x >> 33) as usize % 8]);
                v.push((x >> 50) as u8);
            }
        }
        v.truncate(len);
        v
    }

    /// Forces the sequence loop as [`set_seq_loop`] does, for this thread
    /// only (the tests run in parallel).
    fn set_thread_seq_loop(long: Option<bool>) {
        let v = match long {
            None => LOOP_AUTO,
            Some(true) => LOOP_LONG,
            Some(false) => LOOP_SHORT,
        };
        THREAD_SEQ_LOOP.with(|c| c.set(v));
    }

    /// The prefetching loop decodes what the fused loop does: blocks of 1
    /// to many sequences (ending with the ring partly full), and matches
    /// reaching into a dictionary.
    #[test]
    fn prefetch_loop_matches_fused() {
        let data = text(if cfg!(miri) { 3000 } else { 300_000 });
        let sizes: &[usize] = if cfg!(miri) {
            &[30, 400, 3000]
        } else {
            &[1, 30, 60, 100, 200, 400, 1000, 3000, 20_000, 300_000]
        };
        let levels: &[i32] = if cfg!(miri) { &[1] } else { &[1, 3, 19] };
        let dict = text(if cfg!(miri) { 500 } else { 20_000 });
        for &n in sizes {
            let src = &data[data.len() - n..];
            for &level in levels {
                let plain = crate::compress(src, level).unwrap();
                let with_dict = crate::compress_with_dictionary(src, &dict, level).unwrap();
                for long in [false, true] {
                    set_thread_seq_loop(Some(long));
                    let got = crate::decompress(&plain).unwrap();
                    assert!(got == src, "{n} bytes L{level} long={long}");
                    let mut d = crate::Decompressor::with_dictionary(crate::Dictionary::raw(&dict));
                    let got = d.decompress(&with_dict).unwrap();
                    assert!(got == src, "{n} bytes L{level} dict long={long}");
                    // Too small an output: an error, not a write past it.
                    let mut buf = vec![0u8; n - 1];
                    assert!(d.decompress_to_slice(&with_dict, &mut buf).is_err());
                }
            }
        }
        set_thread_seq_loop(None);
    }

    /// The asm sequence loop (forced on where the CPU has BMI2) decodes
    /// what the Rust loop does: plain frames of 1 to many sequences,
    /// dictionary frames (matches into the dictionary, across its end),
    /// short offsets, and outputs that end exactly (the last sequences
    /// returned to the Rust loop as pending), or are too small.
    #[test]
    fn seq_asm_matches_rust() {
        let data = text(if cfg!(miri) { 3000 } else { 300_000 });
        let mut short = Vec::new();
        for p in 1..40usize {
            for i in 0..(200 + p * 7) {
                short.push((i % p) as u8 ^ (p as u8).wrapping_mul(37));
            }
            // Wraps within the smaller Miri input.
            let at = p * 100 % (data.len() - 64);
            short.extend_from_slice(&data[at..at + p]);
        }
        let dict = text(if cfg!(miri) { 500 } else { 20_000 });
        let sizes: &[usize] = if cfg!(miri) {
            &[30, 3000]
        } else {
            &[1, 9, 30, 60, 100, 400, 1000, 4096, 20_000, 300_000]
        };
        let levels: &[i32] = if cfg!(miri) { &[1] } else { &[1, 3, 9, 19] };
        for src_all in [&data, &short] {
            for &n in sizes {
                let src = &src_all[src_all.len() - n.min(src_all.len())..];
                for &level in levels {
                    let plain = crate::compress(src, level).unwrap();
                    let with_dict = crate::compress_with_dictionary(src, &dict, level).unwrap();
                    // Off, forced on, and the default (dictionary blocks).
                    for mode in [Some(false), Some(true), None] {
                        crate::cpu::set_seq_asm(mode);
                        let asm = mode == Some(true);
                        let before = asm_seqs();
                        let got = crate::decompress(&plain).unwrap();
                        assert!(got == src, "{n} bytes L{level} asm={asm}");
                        let mut d =
                            crate::Decompressor::with_dictionary(crate::Dictionary::raw(&dict));
                        let got = d.decompress(&with_dict).unwrap();
                        assert!(got == src, "{n} bytes L{level} dict asm={asm}");
                        let mut buf = vec![0u8; src.len()];
                        let k = d.decompress_to_slice(&with_dict, &mut buf).unwrap();
                        assert!(
                            k == src.len() && buf == src,
                            "{n} bytes L{level} exact asm={asm}"
                        );
                        if !src.is_empty() {
                            let mut buf = vec![0u8; src.len() - 1];
                            assert!(d.decompress_to_slice(&with_dict, &mut buf).is_err());
                        }
                        if asm
                            && before.is_some()
                            && n >= 4096
                            && crate::cpu::Features::detect().seq_asm
                        {
                            assert!(asm_seqs() > before, "{n} bytes L{level}: asm loop not run");
                        }
                    }
                }
            }
        }
        crate::cpu::set_seq_asm(None);
    }
}
