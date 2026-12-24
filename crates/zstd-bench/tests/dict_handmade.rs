//! Hand-made zstd-format dictionaries (libzstd 1.6.0, meta/zstd#4978): a
//! literal length and match length NCount that stops short of the full
//! alphabet, and a Huffman table 12 bits deep. ZDICT never makes such
//! tables (it counts every symbol and limits Huffman to 11 bits), but the
//! format allows them, and the optimal parser (levels 16-22) seeds its
//! first block's prices from every symbol's cost: 1.6.0 builds the LL/ML
//! tables over the full alphabet and gives costs at or above the scale a
//! frequency of 1. The output must match libzstd's byte for byte, one-shot
//! and streaming, with the dictionary loaded and prepared.
//!
//! The entropy headers are written with libzstd's own `HUF_*` / `FSE_*`
//! writers (linked from the `zstd-sys` static library), so they are valid
//! by construction.

// The C entropy writers of the oracle (test code only, never in zstd-native).
#![allow(unsafe_code)]

use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer};
use zstd_bench::{log_corpus, source_corpus};
use zstd_native::{Compressor, Dictionary, EncoderDictionary, EndOp, StreamEncoder};

unsafe extern "C" {
    fn HUF_buildCTable_wksp(
        tree: *mut usize,
        count: *const u32,
        max_symbol_value: u32,
        max_nb_bits: u32,
        workspace: *mut core::ffi::c_void,
        wksp_size: usize,
    ) -> usize;
    fn HUF_writeCTable_wksp(
        dst: *mut core::ffi::c_void,
        max_dst_size: usize,
        ctable: *const usize,
        max_symbol_value: u32,
        huff_log: u32,
        workspace: *mut core::ffi::c_void,
        workspace_size: usize,
    ) -> usize;
    fn FSE_writeNCount(
        buffer: *mut core::ffi::c_void,
        buffer_size: usize,
        normalized_counter: *const i16,
        max_symbol_value: u32,
        table_log: u32,
    ) -> usize;
}

fn is_error(r: usize) -> bool {
    r > usize::MAX - 120
}

/// The Huffman table description of a 12-bit deep code over all 256 byte
/// values (counts falling geometrically, so the rarest symbols need 12 bits).
fn huffman_12() -> Vec<u8> {
    let mut count = [0u32; 256];
    for (s, c) in count.iter_mut().enumerate() {
        // text-like: a few very frequent symbols, a long tail of rare ones
        *c = match s as u8 {
            b' ' => 1 << 20,
            b'a'..=b'z' => 1 << (19 - (s - b'a' as usize) / 2),
            b'A'..=b'Z' | b'0'..=b'9' => 1 << 7,
            b'\n' | b'.' | b',' | b'(' | b')' | b';' | b'_' => 1 << 12,
            _ => 1,
        };
    }
    let mut tree = [0usize; 257];
    let mut wksp = vec![0u64; 2048];
    // SAFETY: `tree` holds HUF_CTABLE_SIZE_ST(255) entries, `count` 256,
    // the workspace (16 KiB) is over HUF_CTABLE_WORKSPACE_SIZE.
    let huff_log = unsafe {
        HUF_buildCTable_wksp(
            tree.as_mut_ptr(),
            count.as_ptr(),
            255,
            12,
            wksp.as_mut_ptr().cast(),
            wksp.len() * 8,
        )
    };
    assert!(!is_error(huff_log), "HUF_buildCTable_wksp");
    assert_eq!(huff_log, 12, "a 12-bit deep table");
    let mut out = vec![0u8; 512];
    // SAFETY: `out` has `out.len()` bytes, `tree` was built above for 255
    // symbols and 12 bits, the workspace is over HUF_WriteCTableWksp.
    let n = unsafe {
        HUF_writeCTable_wksp(
            out.as_mut_ptr().cast(),
            out.len(),
            tree.as_ptr(),
            255,
            12,
            wksp.as_mut_ptr().cast(),
            wksp.len() * 8,
        )
    };
    assert!(!is_error(n) && n > 0, "HUF_writeCTable_wksp");
    out.truncate(n);
    out
}

/// An NCount of `norm` (summing to `1 << table_log`), its last symbol the
/// last one described.
fn ncount(norm: &[i16], table_log: u32) -> Vec<u8> {
    assert_eq!(
        norm.iter()
            .map(|&c| if c == -1 { 1 } else { c as i32 })
            .sum::<i32>(),
        1 << table_log
    );
    let mut out = vec![0u8; 512];
    // SAFETY: `out` has `out.len()` bytes and `norm` `max_symbol_value + 1`
    // entries.
    let n = unsafe {
        FSE_writeNCount(
            out.as_mut_ptr().cast(),
            out.len(),
            norm.as_ptr(),
            norm.len() as u32 - 1,
            table_log,
        )
    };
    assert!(!is_error(n), "FSE_writeNCount");
    out.truncate(n);
    out
}

/// `n` counts falling off from the first, summing to `1 << table_log`.
fn falling(n: usize, table_log: u32) -> Vec<i16> {
    // every symbol at least 1, the rest halved from one symbol to the next
    let total = 1i32 << table_log;
    assert!(n as i32 <= total);
    let mut norm = vec![1i16; n];
    let mut left = total - n as i32;
    for c in norm.iter_mut() {
        let k = left / 2;
        *c += k as i16;
        left -= k;
    }
    norm[0] += left as i16;
    norm
}

/// A zstd-format dictionary: the 12-bit Huffman table, offsets over 0..=20,
/// match lengths over 0..=`ml_max` only, literal lengths over 0..=`ll_max`
/// only, repcodes 1, 4, 8, then `content`.
fn handmade(ml_max: usize, ll_max: usize, content: &[u8]) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&0xEC30_A437u32.to_le_bytes());
    d.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    d.extend_from_slice(&huffman_12());
    d.extend_from_slice(&ncount(&falling(21, 8), 8)); // offsets, log 8
    // match lengths, log 6: an absent symbol costs 7 bits, under the 10-bit
    // scale of the parser's seed, so its frequency (8) depends on the table
    // covering it
    d.extend_from_slice(&ncount(&falling(ml_max + 1, 6), 6));
    d.extend_from_slice(&ncount(&falling(ll_max + 1, 6), 6)); // literal lengths, log 6
    for r in [1u32, 4, 8] {
        d.extend_from_slice(&r.to_le_bytes());
    }
    d.extend_from_slice(content);
    d
}

fn dictionaries() -> Vec<(String, Vec<u8>)> {
    let src = source_corpus();
    let content = &src[10_000..40_000];
    vec![
        // both LL and ML short (and the 12-bit literals)
        ("ml20-ll15".into(), handmade(20, 15, content)),
        // only ML short
        ("ml30-ll35".into(), handmade(30, 35, content)),
        // only LL short
        ("ml52-ll10".into(), handmade(52, 10, content)),
        // full alphabets: only the Huffman depth differs from a ZDICT table
        ("ml52-ll35".into(), handmade(52, 35, content)),
    ]
}

fn input(n: usize) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(1 << 20);
    let mut v = Vec::with_capacity(n);
    let mut i = 0;
    while v.len() < n {
        let (data, at) = if i % 3 == 2 {
            (&log, (i * 7919) % (log.len() - 4000))
        } else {
            (&src, (i * 104_729) % (src.len() - 4000))
        };
        v.extend_from_slice(&data[at..at + 500 + (i * 37) % 3000]);
        i += 1;
    }
    v.truncate(n);
    v
}

#[track_caller]
fn compare(what: &str, got: &[u8], want: &[u8]) {
    if got != want {
        let at = got
            .iter()
            .zip(want)
            .position(|(a, b)| a != b)
            .unwrap_or(got.len().min(want.len()));
        panic!(
            "{what}: output differs from libzstd at byte {at} (sizes {} vs {})",
            got.len(),
            want.len()
        );
    }
}

#[track_caller]
fn round_trip(what: &str, compressed: &[u8], dict: &[u8], data: &[u8]) {
    let mut d = zstd_native::Decompressor::with_dictionary(Dictionary::new(dict).unwrap());
    assert!(
        d.decompress(compressed).unwrap() == data,
        "{what}: round trip"
    );
    let c = zstd::bulk::Decompressor::with_dictionary(dict)
        .unwrap()
        .decompress(compressed, data.len())
        .unwrap();
    assert!(c == data, "{what}: libzstd round trip");
}

const LEVELS: std::ops::RangeInclusive<i32> = 16..=22;
const SIZES: &[usize] = &[1000, 5000, 20_000, 70_000, 200_000];

#[test]
fn one_shot_loaded_and_prepared() {
    // Not at the start of its buffer: libzstd's bytes differ for an input
    // right behind the loaded dictionary's copy (see `dict_encode.rs`).
    let data = input(200_001);
    for (name, dict) in dictionaries() {
        for level in LEVELS {
            let mut c = zstd::bulk::Compressor::with_dictionary(level, &dict).unwrap();
            let mut n = Compressor::with_dictionary(level, &dict).unwrap();
            let cdict = zstd::dict::EncoderDictionary::copy(&dict, level);
            let mut cp = zstd::bulk::Compressor::with_prepared_dictionary(&cdict).unwrap();
            let edict = EncoderDictionary::new(&dict, level).unwrap();
            let mut np = Compressor::with_prepared_dictionary(&edict);
            for &size in SIZES {
                let src = &data[1..=size];
                let what = format!("{name} L{level} n={size}");
                let want = c.compress(src).unwrap();
                let got = n.compress(src).unwrap();
                compare(&format!("{what} loaded"), &got, &want);
                round_trip(&what, &got, &dict, src);
                let want = cp.compress(src).unwrap();
                let got = np.compress(src).unwrap();
                compare(&format!("{what} prepared"), &got, &want);
                round_trip(&what, &got, &dict, src);
            }
        }
    }
}

fn directive(op: EndOp) -> ZSTD_EndDirective {
    match op {
        EndOp::Continue => ZSTD_EndDirective::ZSTD_e_continue,
        EndOp::Flush => ZSTD_EndDirective::ZSTD_e_flush,
        EndOp::End => ZSTD_EndDirective::ZSTD_e_end,
    }
}

/// `data` in pieces of `chunk` (a flush after every third), then an `End`,
/// through both streaming compressors.
fn stream_both(
    c: &mut CCtx<'_>,
    n: &mut StreamEncoder,
    data: &[u8],
    chunk: usize,
) -> (Vec<u8>, Vec<u8>) {
    let (mut want, mut got) = (Vec::new(), Vec::new());
    let mut buf = vec![0u8; 1 << 17];
    let pieces: Vec<&[u8]> = data.chunks(chunk).collect();
    let mut ops: Vec<(&[u8], EndOp)> = pieces
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                *p,
                if i % 3 == 2 {
                    EndOp::Flush
                } else {
                    EndOp::Continue
                },
            )
        })
        .collect();
    ops.push((&[], EndOp::End));
    for (piece, op) in ops {
        let mut input = InBuffer::around(piece);
        loop {
            let mut output = OutBuffer::around(&mut buf[..]);
            let remaining = c
                .compress_stream2(&mut output, &mut input, directive(op))
                .unwrap();
            let k = output.pos();
            want.extend_from_slice(&buf[..k]);
            if input.pos() == piece.len() && (op == EndOp::Continue || remaining == 0) {
                break;
            }
        }
        let mut piece = piece;
        loop {
            let p = n.compress(piece, &mut buf, op).unwrap();
            piece = &piece[p.read..];
            got.extend_from_slice(&buf[..p.written]);
            if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                break;
            }
        }
    }
    (got, want)
}

#[test]
fn streaming_loaded_and_prepared() {
    let data = input(200_001);
    for (name, dict) in dictionaries() {
        for level in LEVELS {
            for &(size, chunk) in &[(5000usize, 1000usize), (200_000, 30_000)] {
                let src = &data[1..=size];
                let what = format!("{name} stream L{level} n={size}");
                let mut c = CCtx::create();
                c.set_parameter(CParameter::CompressionLevel(level))
                    .unwrap();
                c.load_dictionary(&dict).unwrap();
                let mut n = StreamEncoder::with_dictionary(level, &dict).unwrap();
                let (got, want) = stream_both(&mut c, &mut n, src, chunk);
                compare(&format!("{what} loaded"), &got, &want);
                round_trip(&what, &got, &dict, src);

                let cdict = zstd::dict::EncoderDictionary::copy(&dict, level);
                let mut c = CCtx::create();
                c.ref_cdict(cdict.as_cdict()).unwrap();
                let edict = EncoderDictionary::new(&dict, level).unwrap();
                let mut n = StreamEncoder::with_prepared_dictionary(&edict);
                let (got, want) = stream_both(&mut c, &mut n, src, chunk);
                compare(&format!("{what} prepared"), &got, &want);
                round_trip(&what, &got, &dict, src);
            }
        }
    }
}
