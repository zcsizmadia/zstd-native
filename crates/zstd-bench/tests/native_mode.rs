//! zstd-native's own mode (`set_libzstd_identical(false)`): its output may
//! differ from libzstd's, so it is checked by decoding it back with both
//! libraries: one-shot frames on a reused context, streaming with small
//! windows and flushes (blocks searched against the earlier ones of the
//! frame), multithreading (jobs after the first start from a prefix), and
//! every input kind. Where the mode doesn't apply (levels 2 and up, Huffman
//! literals at negative levels, dictionaries), the output must stay
//! libzstd's.

use zstd_bench::{
    Rng, c_compress, int_column_corpus, log_corpus, numeric_corpus, random_corpus,
    short_period_corpus, source_corpus,
};
use zstd_native::{Compressor, Dictionary, EndOp, LiteralCompression, StreamEncoder};

/// Inputs from incompressible to highly repetitive, and mixes of them.
fn inputs() -> Vec<(String, Vec<u8>)> {
    let src = source_corpus();
    let mut mixed = Vec::new();
    let mut r = Rng::new(7);
    while mixed.len() < 600_000 {
        let len = 50 + r.below(5000) as usize;
        match r.below(4) {
            0 => {
                let at = r.below((src.len() - len) as u64) as usize;
                mixed.extend_from_slice(&src[at..at + len]);
            }
            1 => mixed.extend_from_slice(&random_corpus(len)),
            2 => mixed.extend_from_slice(&numeric_corpus(len)),
            _ => mixed.extend(core::iter::repeat_n(r.below(256) as u8, len)),
        }
    }
    vec![
        ("source".into(), src[..src.len().min(1 << 20)].to_vec()),
        ("log".into(), log_corpus(700_000)),
        ("numeric".into(), numeric_corpus(300_000)),
        ("random".into(), random_corpus(300_000)),
        ("zeros".into(), vec![0u8; 300_000]),
        ("period".into(), short_period_corpus(300_000)),
        ("columns".into(), int_column_corpus(300_000, 4, true)),
        ("mixed".into(), mixed),
    ]
}

const SIZES: &[usize] = &[
    0, 1, 7, 8, 9, 15, 16, 17, 100, 1000, 4096, 70_000, 131_072, 131_073,
];

#[track_caller]
fn round_trip(what: &str, compressed: &[u8], data: &[u8]) {
    let back = zstd_native::decompress(compressed)
        .unwrap_or_else(|e| panic!("{what}: zstd-native can't decode: {e}"));
    assert!(back == data, "{what}: zstd-native round trip differs");
    let back = zstd::bulk::decompress(compressed, data.len().max(1))
        .unwrap_or_else(|e| panic!("{what}: libzstd can't decode: {e}"));
    assert!(back == data, "{what}: libzstd round trip differs");
}

#[test]
fn one_shot() {
    let mut differs = 0;
    for (name, data) in inputs() {
        for level in [1, -1, -2, -5, -17, -1000, -131_072] {
            let mut c = Compressor::new(level);
            c.set_libzstd_identical(false);
            for &n in SIZES.iter().chain([data.len()].iter()) {
                let d = &data[..n.min(data.len())];
                let what = format!("{name} L{level} {}", d.len());
                let got = c.compress(d).unwrap();
                round_trip(&what, &got, d);
                differs += usize::from(got != c_compress(d, level));
            }
        }
    }
    // (tiny and incompressible inputs come out the same either way)
    assert!(
        differs > 50,
        "the mode changes the output ({differs} differ)"
    );
}

/// Large blocks of almost only literals take Huffman literals: random
/// letters from a 16-letter alphabet (4 bits per byte, no 8-byte matches)
/// compress to about half, where libzstd's raw literals store them raw.
/// Blocks just at the size limit, and incompressible ones, stay raw.
#[test]
fn literal_heavy_blocks() {
    let mut r = Rng::new(11);
    let letters: Vec<u8> = (0..300_000).map(|_| b'a' + r.below(16) as u8).collect();
    for level in [-1, -5, -40] {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        for n in [32 * 1024, 32 * 1024 + 1, 100_000, 300_000] {
            let d = &letters[..n];
            let what = format!("letters L{level} {n}");
            let got = c.compress(d).unwrap();
            round_trip(&what, &got, d);
            let raw = c_compress(d, level).len();
            assert!(raw > n, "{what}: libzstd stores it raw ({raw})");
            if n > 32 * 1024 {
                assert!(got.len() < n * 6 / 10, "{what}: {} bytes", got.len());
            } else {
                assert!(got.len() > n, "{what}: {} bytes", got.len());
            }
        }
        // Incompressible data stays raw.
        let d = random_corpus(100_000);
        let got = c.compress(&d).unwrap();
        round_trip(&format!("random L{level}"), &got, &d);
        assert!(got.len() > d.len(), "random L{level}: {} bytes", got.len());
    }
}

/// Where the mode doesn't apply, the output is libzstd's.
#[test]
fn identical_where_unchanged() {
    let data = &inputs()[0].1[..200_000];
    for level in [2, 3, 9, 19] {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        assert!(
            c.compress(data).unwrap() == c_compress(data, level),
            "L{level}"
        );
    }
    // Huffman literals at a negative level.
    let mut c = Compressor::new(-3);
    c.set_libzstd_identical(false);
    c.set_literal_compression(LiteralCompression::Enabled);
    let want = {
        let mut cc = zstd::bulk::Compressor::new(-3).unwrap();
        cc.set_parameter(zstd::zstd_safe::CParameter::LiteralCompressionMode(
            zstd::zstd_safe::ParamSwitch::Enable,
        ))
        .unwrap();
        cc.compress(data).unwrap()
    };
    assert!(
        c.compress(data).unwrap() == want,
        "L-3 with Huffman literals"
    );
    // A dictionary.
    let dict = &inputs()[1].1[..20_000];
    for level in [-2, 1] {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        c.set_dictionary(dict).unwrap();
        let mut cc = zstd::bulk::Compressor::with_dictionary(level, dict).unwrap();
        let got = c.compress(&data[..50_000]).unwrap();
        assert!(
            got == cc.compress(&data[..50_000]).unwrap(),
            "L{level} with a dictionary"
        );
        let back = zstd_native::Decompressor::with_dictionary(Dictionary::new(dict).unwrap())
            .decompress(&got)
            .unwrap();
        assert!(back == data[..50_000], "L{level} dictionary round trip");
    }
}

/// Level 1 takes the mode's search with Huffman-coded literals: smaller
/// than the raw-literal levels, larger than libzstd's level 1, and the
/// same bytes from a one-shot compressor, a stream and an `Encoder`.
#[test]
fn level1_huffman_literals() {
    let data = &inputs()[0].1;
    let mut c = Compressor::new(1);
    c.set_libzstd_identical(false);
    let got = c.compress(data).unwrap();
    round_trip("source L1", &got, data);
    let lib = c_compress(data, 1);
    assert!(got != lib, "level 1 uses the mode's search");
    let mut raw = Compressor::new(-1);
    raw.set_libzstd_identical(false);
    let raw = raw.compress(data).unwrap();
    assert!(got.len() < raw.len(), "{} vs L-1 {}", got.len(), raw.len());
    assert!(
        got.len() < lib.len() * 6 / 5,
        "{} vs {}",
        got.len(),
        lib.len()
    );
    let mut e = StreamEncoder::new(1);
    e.set_libzstd_identical(false).unwrap();
    e.set_pledged_src_size(Some(data.len() as u64)).unwrap();
    let mut out = vec![0u8; zstd_native::compress_bound(data.len())];
    let p = e.compress(data, &mut out, EndOp::End).unwrap();
    assert_eq!(p.remaining, 0);
    assert!(out[..p.written] == got[..], "stream differs from one-shot");
    // Raw literals at level 1 take the raw-literal mode, which may store a
    // block raw: still decodable.
    let mut c = Compressor::new(1);
    c.set_libzstd_identical(false);
    c.set_literal_compression(LiteralCompression::Disabled);
    round_trip("source L1 raw literals", &c.compress(data).unwrap(), data);
    // Long distance matching runs the mode's search between long matches.
    let twice = data.repeat(2);
    let mut e = StreamEncoder::new(1);
    e.set_libzstd_identical(false).unwrap();
    e.set_long_distance_matching(true);
    let mut out = vec![0u8; zstd_native::compress_bound(twice.len())];
    let p = e.compress(&twice, &mut out, EndOp::End).unwrap();
    assert_eq!(p.remaining, 0);
    round_trip("source L1 ldm", &out[..p.written], &twice);
}

/// Streaming with small windows and flushes: blocks are then searched
/// against the frame's earlier blocks, in and out of the window buffer.
#[test]
fn streaming() {
    let mut r = Rng::new(3);
    for (name, data) in inputs() {
        let data = &data[..data.len().min(400_000)];
        for _ in 0..4 {
            let level = [1, -1, -2, -4, -9, -40][r.below(6) as usize];
            let wlog = [10, 11, 14, 17, 0][r.below(5) as usize];
            let chunk = [1, 100, 3000, 70_000][r.below(4) as usize];
            let flush_every = [0, 1, 3, 20][r.below(4) as usize];
            let what = format!("{name} L{level} wlog {wlog} chunk {chunk} flush {flush_every}");
            let mut e = StreamEncoder::new(level);
            e.set_libzstd_identical(false).unwrap();
            e.set_window_log(wlog).unwrap();
            let mut out = Vec::new();
            let mut buf = vec![0u8; 1 << 17];
            let mut ops: Vec<(&[u8], EndOp)> = data
                .chunks(chunk)
                .enumerate()
                .map(|(k, p)| {
                    let flush = flush_every != 0 && (k + 1) % flush_every == 0;
                    (p, if flush { EndOp::Flush } else { EndOp::Continue })
                })
                .collect();
            ops.push((&[], EndOp::End));
            for (mut piece, op) in ops {
                loop {
                    let p = e.compress(piece, &mut buf, op).unwrap();
                    piece = &piece[p.read..];
                    out.extend_from_slice(&buf[..p.written]);
                    if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                        break;
                    }
                }
            }
            round_trip(&what, &out, data);
        }
    }
}

/// Jobs after the first start from the previous one's end as a prefix,
/// loaded with the mode's hash.
#[test]
fn multithreaded() {
    for (name, data) in inputs() {
        let data = data.repeat(4);
        for level in [1, -1, -6] {
            let mut c = Compressor::new(level);
            c.set_libzstd_identical(false);
            c.set_workers(3);
            c.set_job_size(512 * 1024);
            round_trip(
                &format!("{name} L{level} mt"),
                &c.compress(&data).unwrap(),
                &data,
            );
        }
    }
}

/// A multithreaded frame with a dictionary keeps libzstd's choices in
/// every job, not only in the first (the later ones start from a prefix,
/// without the dictionary's tables).
#[test]
fn multithreaded_dictionary() {
    let data = log_corpus(2_000_000);
    let dict = &source_corpus()[..20_000];
    let mut c = Compressor::new(-2);
    c.set_libzstd_identical(false);
    c.set_dictionary(dict).unwrap();
    c.set_workers(2);
    c.set_job_size(512 * 1024);
    let got = c.compress(&data).unwrap();
    let mut cc = zstd::bulk::Compressor::with_dictionary(-2, dict).unwrap();
    cc.set_parameter(zstd::zstd_safe::CParameter::NbWorkers(2))
        .unwrap();
    cc.set_parameter(zstd::zstd_safe::CParameter::JobSize(512 * 1024))
        .unwrap();
    assert!(
        got == cc.compress(&data).unwrap(),
        "L-2 mt with a dictionary"
    );
}

/// A frame with long distance matching after one whose last block had
/// Huffman literals (`literal_heavy`): the same bytes as a new encoder's.
#[test]
fn ldm_after_huffman_block() {
    // Letters from a small alphabet: no matches, compressible literals.
    let mut r = Rng::new(11);
    let letters: Vec<u8> = (0..300_000).map(|_| b'a' + r.below(12) as u8).collect();
    let frame = |e: &mut StreamEncoder, data: &[u8]| {
        let mut out = vec![0u8; zstd_native::compress_bound(data.len())];
        let p = e.compress(data, &mut out, EndOp::End).unwrap();
        assert_eq!(p.remaining, 0);
        out.truncate(p.written);
        out
    };
    let mut e = StreamEncoder::new(-3);
    e.set_libzstd_identical(false).unwrap();
    let first = frame(&mut e, &letters);
    assert!(
        first.len() < letters.len() * 3 / 4,
        "Huffman literals expected"
    );
    e.set_long_distance_matching(true);
    let second = frame(&mut e, &letters);
    let mut fresh = StreamEncoder::new(-3);
    fresh.set_libzstd_identical(false).unwrap();
    fresh.set_long_distance_matching(true);
    assert!(second == frame(&mut fresh, &letters), "LDM frame differs");
    round_trip("ldm after huffman", &second, &letters);
}
