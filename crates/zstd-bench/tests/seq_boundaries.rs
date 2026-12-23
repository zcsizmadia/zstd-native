//! Sequences at the boundaries of the decoder's copies, one by one: short
//! offsets right after the frame's start, matches that end near the
//! dictionary's end or cross it, lengths around 16 and 32, and offsets one
//! past the history. `ZSTD_compressSequences` writes the frames; the asm
//! and the Rust sequence loops (with 16 and 32 bytes of a match copied up
//! front) decode them, against a bytewise model.

// libzstd's sequence API isn't in the safe wrapper (test code only, never
// in zstd-native).
#![allow(unsafe_code)]

use zstd::zstd_safe::zstd_sys;
use zstd_bench::Rng;
use zstd_native::__private::{set_seq_asm, set_wide_copy};
use zstd_native::{Decompressor, Dictionary, Error};

fn sequence(lit: usize, offset: usize, len: usize) -> zstd_sys::ZSTD_Sequence {
    zstd_sys::ZSTD_Sequence {
        offset: offset as u32,
        litLength: lit as u32,
        matchLength: len as u32,
        rep: 0,
    }
}

/// A libzstd compression context that takes sequences with block
/// delimiters, not validated, for frames with the raw dictionary `dict`.
struct SequenceWriter(*mut zstd_sys::ZSTD_CCtx);

impl SequenceWriter {
    fn new(dict: &[u8]) -> Self {
        // SAFETY: a new context, checked, and a valid dictionary, which
        // libzstd copies.
        unsafe {
            let c = zstd_sys::ZSTD_createCCtx();
            assert!(!c.is_null());
            // ZSTD_c_blockDelimiters = ZSTD_sf_explicitBlockDelimiters,
            // ZSTD_c_validateSequences = 0.
            for (p, v) in [
                (zstd_sys::ZSTD_cParameter::ZSTD_c_experimentalParam11, 1),
                (zstd_sys::ZSTD_cParameter::ZSTD_c_experimentalParam12, 0),
            ] {
                assert_eq!(
                    zstd_sys::ZSTD_isError(zstd_sys::ZSTD_CCtx_setParameter(c, p, v)),
                    0
                );
            }
            let r = zstd_sys::ZSTD_CCtx_loadDictionary(c, dict.as_ptr().cast(), dict.len());
            assert_eq!(zstd_sys::ZSTD_isError(r), 0);
            Self(c)
        }
    }

    /// A frame of one block with the sequences (literal length, offset,
    /// match length) `seqs` and no literals after them. `src` holds the
    /// output; only its literals are read.
    fn compress(&mut self, src: &[u8], seqs: &[(usize, usize, usize)]) -> Vec<u8> {
        let mut s: Vec<_> = seqs.iter().map(|&(l, o, m)| sequence(l, o, m)).collect();
        s.push(sequence(0, 0, 0)); // block delimiter
        let mut out = vec![0u8; zstd::zstd_safe::compress_bound(src.len()) + 64];
        // SAFETY: a live context and valid buffers of the lengths given.
        let n = unsafe {
            let n = zstd_sys::ZSTD_compressSequences(
                self.0,
                out.as_mut_ptr().cast(),
                out.len(),
                s.as_ptr(),
                s.len(),
                src.as_ptr().cast(),
                src.len(),
            );
            assert_eq!(zstd_sys::ZSTD_isError(n), 0, "{seqs:?}");
            n
        };
        out.truncate(n);
        out
    }
}

impl Drop for SequenceWriter {
    fn drop(&mut self) {
        // SAFETY: created in `new`, freed once.
        unsafe { zstd_sys::ZSTD_freeCCtx(self.0) };
    }
}

#[test]
#[cfg_attr(miri, ignore = "calls libzstd")]
fn matches_at_every_boundary() {
    const DICT: usize = 100;
    let mut r = Rng::new(0x5E9);
    let mut random = |n: usize| -> Vec<u8> { (0..n).map(|_| r.next_u64() as u8).collect() };
    let dict = random(DICT);
    let lits = random(200);
    let mut writer = SequenceWriter::new(&dict);
    let mut dec = Decompressor::with_dictionary(Dictionary::raw(&dict));

    let (mut valid, mut corrupt) = (0, 0);
    for lit in [1, 2, 7, 8, 9, 15, 16, 17, 24, 32, 33, 40] {
        // In the output, in the dictionary (1 to all of it), past it.
        for offset in (1..=lit + DICT + 1).filter(|o| *o <= lit + 50 || *o >= lit + DICT - 1) {
            for len in [3, 4, 8, 15, 16, 17, 18, 31, 32, 33, 34, 48, 64, 65, 100] {
                // The sequence under test first, then enough others that it
                // is far from the block's end (the asm loop leaves the last
                // ones to the Rust loop).
                let mut seqs = vec![(lit, offset, len)];
                seqs.extend((0..40).map(|i| (1, lit + 2 + i % 3, 40)));
                let ok = offset <= lit + DICT;
                let mut out = dict.clone();
                let mut lp = 0;
                for &(l, o, m) in &seqs {
                    out.extend_from_slice(&lits[lp..lp + l]);
                    lp += l;
                    for _ in 0..m {
                        // Past the dictionary: any byte, never compared.
                        out.push(*out.get(out.len().wrapping_sub(o)).unwrap_or(&0));
                    }
                }
                let want = &out[DICT..];
                let frame = writer.compress(want, &seqs);
                // The block is compressed (type 2), not stored.
                assert!(frame.len() < want.len() / 2);
                for (asm, wide) in [(true, false), (false, false), (false, true)] {
                    set_seq_asm(Some(asm));
                    set_wide_copy(Some(wide));
                    let what = format!(
                        "literals {lit}, offset {offset}, length {len}, asm {asm}, wide {wide}"
                    );
                    let got = dec.decompress(&frame);
                    if ok {
                        assert!(
                            got.as_deref() == Ok(want),
                            "{what}: {:?}",
                            got.map(|v| v.len())
                        );
                        valid += 1;
                    } else {
                        assert_eq!(got, Err(Error::Corrupted), "{what}");
                        corrupt += 1;
                    }
                    // Without the dictionary, only the output is history.
                    let got = zstd_native::decompress(&frame);
                    if offset <= lit {
                        assert!(got.as_deref() == Ok(want), "{what}, no dictionary");
                    } else {
                        assert_eq!(got, Err(Error::Corrupted), "{what}, no dictionary");
                    }
                }
            }
        }
    }
    set_seq_asm(None);
    set_wide_copy(None);
    assert!(valid > 10_000 && corrupt > 300, "{valid} {corrupt}");
}
