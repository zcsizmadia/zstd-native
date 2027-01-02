//! zstd-native's own mode (`set_libzstd_identical(false)`): its output may
//! differ from libzstd's, so it is checked by decoding it back with both
//! libraries: one-shot frames on a reused context, streaming with small
//! windows and flushes (blocks searched against the earlier ones of the
//! frame), multithreading (jobs after the first start from a prefix), and
//! every input kind. Where the mode doesn't apply (levels 1-4 and 16 up for
//! large inputs, Huffman literals at negative levels, dictionaries), the
//! output must stay libzstd's.

use zstd_bench::{
    Rng, c_compress, int_column_corpus, log_corpus, numeric_corpus, random_corpus,
    short_period_corpus, source_corpus,
};
use zstd_native::{
    Compressor, Dictionary, EncoderDictionary, EndOp, LiteralCompression, LongDistanceMatching,
    Strategy, StreamEncoder,
};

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
        for level in [-1, -2, -5, -17, -1000, -131_072] {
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

/// The own match finder (`greedy` to `btlazy2`: levels 5 to 15, 4 to 10 for
/// small inputs): round trips, and a compressor reused across levels and
/// sizes gives a new one's bytes.
#[test]
fn own_finder() {
    let mut reused = Compressor::new(5);
    reused.set_libzstd_identical(false);
    let mut differs = 0;
    for (name, data) in inputs() {
        for level in 4..=15 {
            for &n in SIZES.iter().chain([data.len()].iter()) {
                let d = &data[data.len().saturating_sub(n)..];
                let what = format!("{name} L{level} {}", d.len());
                let mut c = Compressor::new(level);
                c.set_libzstd_identical(false);
                let got = c.compress(d).unwrap();
                round_trip(&what, &got, d);
                reused.set_level(level);
                assert!(reused.compress(d).unwrap() == got, "{what}: reused");
                differs += usize::from(got != c_compress(d, level));
            }
        }
    }
    assert!(
        differs > 200,
        "the mode changes the output ({differs} differ)"
    );
}

/// The own match finder with the optimal parser: small inputs of all sizes
/// at levels 11 to 15, and the strategies `btopt` and `btultra` with small
/// windows for larger ones, also on several threads. The size stays near the
/// default's.
#[test]
fn own_finder_optimal() {
    let mut r = Rng::new(37);
    let mut reused = Compressor::new(5);
    reused.set_libzstd_identical(false);
    for (name, data) in inputs() {
        let (mut ours, mut default) = (0, 0);
        for _ in 0..150 {
            let level = 11 + r.below(5) as i32;
            let at = r.below(data.len() as u64) as usize;
            let bits = 3 + r.below(12);
            let len = r.below(1 << bits) as usize;
            let d = &data[at..data.len().min(at + len)];
            let what = format!("{name} L{level} at {at} len {}", d.len());
            reused.set_level(level);
            let got = reused.compress(d).unwrap();
            round_trip(&what, &got, d);
            let mut c = Compressor::new(level);
            c.set_libzstd_identical(false);
            assert!(c.compress(d).unwrap() == got, "{what}: a new context");
            ours += got.len();
            default += c_compress(d, level).len();
        }
        assert!(
            ours <= default + default / 25,
            "{name}: {ours}, default {default}"
        );
        for strategy in [Strategy::BtOpt, Strategy::BtUltra] {
            for (wlog, workers) in [(10, 0), (12, 0), (14, 0), (11, 2)] {
                let what = format!("{name} {strategy:?} wlog {wlog} workers {workers}");
                let long;
                let d = if workers == 0 {
                    &data[..]
                } else {
                    long = data.repeat(1_300_000 / data.len() + 1);
                    &long
                };
                let make = || {
                    let mut c = Compressor::new(13);
                    c.set_libzstd_identical(false);
                    c.set_strategy(Some(strategy));
                    c.set_min_match(3).unwrap();
                    c.set_window_log(wlog).unwrap();
                    c.set_workers(workers);
                    c.set_job_size(512 << 10);
                    c
                };
                let mut c = make();
                let got = c.compress(d).unwrap();
                round_trip(&what, &got, d);
                assert!(c.compress(d).unwrap() == got, "{what}: reused");
                c.set_libzstd_identical(true);
                let want = c.compress(d).unwrap().len();
                // (btopt is 12% larger on the numbers with a window of 1 KiB,
                // where its whole-bit prices settle on other matches)
                assert!(
                    got.len() <= want + want / 7,
                    "{what}: {}, default {want}",
                    got.len()
                );
            }
        }
    }
}

/// One compressor for frames of both modes, in any order of levels and
/// sizes: each comes out as from a new one (own frames make none of
/// libzstd's match finder tables, and free or keep the ones there).
#[test]
fn modes_in_turn() {
    let mut r = Rng::new(17);
    let inputs = inputs();
    let mut c = Compressor::new(1);
    for i in 0..400 {
        let (name, data) = &inputs[r.below(inputs.len() as u64) as usize];
        let n = [3000, 4096, 50_000, 140_000, 300_000][r.below(5) as usize].min(data.len());
        let d = &data[..n];
        let level = r.below(18) as i32 - 2;
        let identical = r.below(2) == 0;
        c.set_level(level);
        c.set_libzstd_identical(identical);
        let what = format!("{i}: {name} L{level} {n} identical {identical}");
        let got = c.compress(d).unwrap();
        if identical {
            assert!(got == c_compress(d, level), "{what}");
        } else {
            let mut new = Compressor::new(level);
            new.set_libzstd_identical(false);
            assert!(got == new.compress(d).unwrap(), "{what}");
            round_trip(&what, &got, d);
        }
    }
}

/// Frames over 16 MiB lower the finder's 24-bit position numbers, with
/// windows below and at the frame's distances; a window over 8 MiB keeps
/// libzstd's finders.
#[test]
fn own_finder_long_frames() {
    let mut data = Vec::new();
    let mut r = Rng::new(3);
    let src = source_corpus();
    let log = log_corpus(3_000_000);
    while data.len() < 21 << 20 {
        let from = if r.below(2) == 0 { &src } else { &log };
        let len = (1000 + r.below(400_000) as usize).min(from.len());
        let at = r.below((from.len() - len + 1) as u64) as usize;
        data.extend_from_slice(&from[at..at + len]);
        data.extend_from_slice(&random_corpus(100 + r.below(3000) as usize));
    }
    for (level, window_log) in [(5, 0), (5, 23), (7, 10), (6, 17), (9, 0)] {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        c.set_window_log(window_log).unwrap();
        // the second frame starts from the numbers of the first
        let got = c.compress(&data).unwrap();
        round_trip(&format!("long L{level} W{window_log}"), &got, &data);
        assert!(c.compress(&data).unwrap() == got, "L{level} W{window_log}");
        let mut e = StreamEncoder::new(level);
        e.set_libzstd_identical(false).unwrap();
        e.set_window_log(window_log).unwrap();
        let got = stream(&mut e, &data, 300_000, 0, 1 << 18);
        round_trip(&format!("long stream L{level} W{window_log}"), &got, &data);
    }
    let data = &data[..9 << 20];
    let mut own = Compressor::new(5);
    own.set_libzstd_identical(false);
    own.set_window_log(24).unwrap();
    let mut default = Compressor::new(5);
    default.set_window_log(24).unwrap();
    assert!(own.compress(data).unwrap() == default.compress(data).unwrap());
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
    for level in [1, 3, 19] {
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
    let mut c = Compressor::new(-2);
    c.set_libzstd_identical(false);
    c.set_dictionary(dict).unwrap();
    let mut cc = zstd::bulk::Compressor::with_dictionary(-2, dict).unwrap();
    let got = c.compress(&data[..50_000]).unwrap();
    assert!(
        got == cc.compress(&data[..50_000]).unwrap(),
        "L-2 with a dictionary"
    );
    let back = zstd_native::Decompressor::with_dictionary(Dictionary::new(dict).unwrap())
        .decompress(&got)
        .unwrap();
    assert!(back == data[..50_000], "dictionary round trip");
}

/// Streaming with small windows and flushes: blocks are then searched
/// against the frame's earlier blocks, in and out of the window buffer.
#[test]
fn streaming() {
    let mut r = Rng::new(3);
    for (name, data) in inputs() {
        let data = &data[..data.len().min(400_000)];
        for _ in 0..4 {
            let level = -[1, 2, 4, 9, 40][r.below(5) as usize];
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

/// Streams `data` in pieces of `chunk` bytes, with a flush after every
/// `flush_every` of them (0: none), through output buffers of `room` bytes.
fn stream(
    e: &mut StreamEncoder,
    data: &[u8],
    chunk: usize,
    flush_every: usize,
    room: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; room];
    let ops = data.chunks(chunk).enumerate().map(|(k, p)| {
        let flush = flush_every != 0 && (k + 1) % flush_every == 0;
        (p, if flush { EndOp::Flush } else { EndOp::Continue })
    });
    for (mut piece, op) in ops.chain([(&[][..], EndOp::End)]) {
        loop {
            let p = e.compress(piece, &mut buf, op).unwrap();
            piece = &piece[p.read..];
            out.extend_from_slice(&buf[..p.written]);
            if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                break;
            }
        }
    }
    out
}

/// The own match finder in streams, with windows from much smaller than the
/// frame (the window moves back in the buffer often) to larger, with and
/// without a pledged size, on a reused encoder that also makes frames with
/// libzstd's finders in between.
#[test]
fn own_finder_streaming() {
    let mut r = Rng::new(21);
    let mut reused = StreamEncoder::new(5);
    let mut differs = 0;
    for (name, data) in inputs() {
        for i in 0..12 {
            let level = 5 + r.below(11) as i32;
            let wlog = [10, 11, 13, 14, 15, 17, 19, 0][r.below(8) as usize];
            let chunk = [100, 3000, 70_000, 200_000][r.below(4) as usize];
            let flush = [0, 0, 1, 7][r.below(4) as usize];
            let room = [500, 5000, 1 << 18][r.below(3) as usize];
            let pledge = r.below(2) == 0;
            let n = data.len() - r.below(data.len() as u64 / 2) as usize;
            let d = &data[..n];
            let what = format!(
                "{name} L{level} wlog {wlog} chunk {chunk} flush {flush} room {room} pledge {pledge} {n}"
            );
            let set = |e: &mut StreamEncoder, identical: bool| {
                e.set_level(level);
                e.set_libzstd_identical(identical).unwrap();
                e.set_window_log(wlog).unwrap();
                e.set_pledged_src_size(pledge.then_some(n as u64)).unwrap();
            };
            set(&mut reused, false);
            let got = stream(&mut reused, d, chunk, flush, room);
            round_trip(&what, &got, d);
            let mut fresh = StreamEncoder::new(1);
            set(&mut fresh, false);
            assert!(
                stream(&mut fresh, d, chunk, flush, room) == got,
                "{what}: a new encoder"
            );
            if flush == 0 {
                set(&mut fresh, false);
                assert!(
                    stream(&mut fresh, d, 12_345, 0, 1000) == got,
                    "{what}: other pieces"
                );
            }
            let mut default = StreamEncoder::new(1);
            set(&mut default, true);
            let want = stream(&mut default, d, chunk, flush, room);
            differs += usize::from(want != got);
            if i % 3 == 0 {
                set(&mut reused, true);
                assert!(
                    stream(&mut reused, d, chunk, flush, room) == want,
                    "{what}: libzstd's after an own frame"
                );
            }
        }
    }
    assert!(
        differs > 60,
        "the mode changes the output ({differs} differ)"
    );
    // A frame in one call is the one-shot frame.
    let data = &inputs()[0].1;
    for level in 5..=15 {
        let mut c = Compressor::new(level);
        c.set_libzstd_identical(false);
        let mut e = StreamEncoder::new(level);
        e.set_libzstd_identical(false).unwrap();
        let mut out = vec![0u8; zstd_native::compress_bound(data.len())];
        let p = e.compress(data, &mut out, EndOp::End).unwrap();
        assert!(c.compress(data).unwrap() == out[..p.written], "L{level}");
    }
}

/// Jobs after the first start from the previous one's end as a prefix,
/// loaded with the mode's hash.
#[test]
fn multithreaded() {
    for (name, data) in inputs() {
        let data = data.repeat(4);
        for level in [-1, -6] {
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

/// The own match finder in the jobs of multithreaded frames: one-shot and
/// streamed, whatever the overlap and the job size; the output depends on
/// neither the number of workers nor what they did before. Jobs that start
/// in runs and periods have no valid repeat offsets to continue them with.
#[test]
fn own_finder_multithreaded() {
    let mut r = Rng::new(29);
    let mut reused = Compressor::new(5);
    reused.set_libzstd_identical(false);
    let mut differs = 0;
    for (name, data) in inputs() {
        let data = data.repeat(2_600_000 / data.len() + 1);
        for _ in 0..4 {
            let level = 5 + r.below(11) as i32;
            let job = [0, 512 << 10, 700_001, 1 << 20][r.below(4) as usize];
            let overlap = r.below(10) as u32;
            let wlog = [0, 0, 10, 17, 23][r.below(5) as usize];
            let what = format!("{name} L{level} job {job} overlap {overlap} wlog {wlog}");
            let set = |c: &mut Compressor, workers: u32| {
                c.set_level(level);
                c.set_workers(workers);
                c.set_job_size(job);
                c.set_overlap_log(overlap);
                c.set_window_log(wlog).unwrap();
                c.set_checksum(true);
            };
            set(&mut reused, 3);
            let got = reused.compress(&data).unwrap();
            round_trip(&what, &got, &data);
            let mut one = Compressor::new(1);
            one.set_libzstd_identical(false);
            set(&mut one, 1);
            assert!(one.compress(&data).unwrap() == got, "{what}: 1 worker");
            one.set_libzstd_identical(true);
            differs += usize::from(one.compress(&data).unwrap() != got);

            let mut e = StreamEncoder::new(level);
            e.set_libzstd_identical(false).unwrap();
            e.set_workers(2).unwrap();
            e.set_job_size(job).unwrap();
            e.set_overlap_log(overlap).unwrap();
            e.set_window_log(wlog).unwrap();
            let flush = [0, 0, 5][r.below(3) as usize];
            let got = stream(&mut e, &data, 150_000, flush, 1 << 17);
            round_trip(&format!("{what} streamed, flush {flush}"), &got, &data);
        }
    }
    assert!(differs > 20, "{differs} differ");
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

/// The own match finder with a dictionary, one-shot: raw content and trained
/// ones from 8 bytes up, at every level it serves, for frames smaller and
/// larger than the dictionary and the window; contexts and dictionaries that
/// were used before give the bytes of new ones.
#[test]
fn own_finder_dictionary() {
    let mut r = Rng::new(31);
    let mut reused = Compressor::new(5);
    reused.set_libzstd_identical(false);
    let (mut differs, mut same) = (0, 0);
    for (name, data) in inputs() {
        let samples: Vec<&[u8]> = data.chunks(1000).take(300).collect();
        let trained = zstd_native::train_dictionary(&samples, 20_000).ok();
        for case in 0..24 {
            let dict = match &trained {
                Some(t) if case % 3 == 0 => &t[..],
                _ => {
                    let at = r.below(data.len() as u64 / 2) as usize;
                    let bits = 3 + r.below(15);
                    let len = 8 + r.below(1 << bits) as usize;
                    &data[at..data.len().min(at + len)]
                }
            };
            let level = 5 + r.below(12) as i32;
            let wlog = [0, 0, 0, 10, 14, 17][r.below(6) as usize];
            let prepared = EncoderDictionary::new(dict, level).unwrap();
            if case % 2 == 0 {
                reused.set_prepared_dictionary(&prepared);
            } else {
                reused.set_level(level);
                reused.set_dictionary(dict).unwrap();
            }
            reused.set_window_log(wlog).unwrap();
            for _ in 0..4 {
                let at = r.below(data.len() as u64) as usize;
                let bits = 3 + r.below(18);
                let len = r.below(1 << bits) as usize;
                let src = &data[at..data.len().min(at + len)];
                let what = format!(
                    "{name} L{level} dict {} wlog {wlog} at {at} len {}",
                    dict.len(),
                    src.len()
                );
                let got = reused.compress(src).unwrap();
                let back = zstd::bulk::Decompressor::with_dictionary(dict)
                    .unwrap()
                    .decompress(&got, src.len().max(1));
                assert!(back.as_deref().ok() == Some(src), "{what}: libzstd");
                let d = Dictionary::new(dict).unwrap();
                let back = zstd_native::Decompressor::with_dictionary(d).decompress(&got);
                assert!(back.as_deref().ok() == Some(src), "{what}: zstd-native");
                let new = |identical| {
                    let mut c = if case % 2 == 0 {
                        Compressor::with_prepared_dictionary(
                            &EncoderDictionary::new(dict, level).unwrap(),
                        )
                    } else {
                        Compressor::with_dictionary(level, dict).unwrap()
                    };
                    c.set_window_log(wlog).unwrap();
                    c.set_libzstd_identical(identical);
                    c.compress(src).unwrap()
                };
                assert!(new(false) == got, "{what}: new context");
                let c = new(true);
                if c == got {
                    same += 1;
                } else {
                    differs += 1;
                }
                // too small a buffer is an error, and the next frame is right
                if got.len() > 20 {
                    let mut small = vec![0; got.len() - 1];
                    assert!(reused.compress_to_slice(src, &mut small).is_err(), "{what}");
                    assert!(
                        reused.compress(src).unwrap() == got,
                        "{what}: after an error"
                    );
                }
            }
        }
    }
    assert!(differs > 300, "{differs} differ, {same} are the same");
}

/// Decodes `got` with both libraries.
#[track_caller]
fn dict_round_trip(what: &str, got: &[u8], dict: &[u8], src: &[u8]) {
    let back = zstd::bulk::Decompressor::with_dictionary(dict)
        .unwrap()
        .decompress(got, src.len().max(1));
    assert!(back.as_deref().ok() == Some(src), "{what}: libzstd");
    let d = Dictionary::new(dict).unwrap();
    let back = zstd_native::Decompressor::with_dictionary(d).decompress(got);
    assert!(back.as_deref().ok() == Some(src), "{what}: zstd-native");
}

/// The own match finder in streams with a dictionary: frames within and far
/// past the window and the dictionary's reach, with flushes, with and without
/// a pledged size, dictionaries in turn, and frames without one in between.
#[test]
fn own_finder_dictionary_streaming() {
    let mut r = Rng::new(41);
    let mut reused = StreamEncoder::new(5);
    let mut differs = 0;
    for (name, data) in inputs() {
        let samples: Vec<&[u8]> = data.chunks(1000).take(300).collect();
        let trained = zstd_native::train_dictionary(&samples, 20_000).ok();
        for i in 0..16 {
            let dict = match &trained {
                Some(t) if i % 3 == 0 => &t[..],
                _ => {
                    let at = r.below(data.len() as u64 / 2) as usize;
                    let bits = 3 + r.below(15);
                    let len = 8 + r.below(1 << bits) as usize;
                    &data[at..data.len().min(at + len)]
                }
            };
            let level = 4 + r.below(12) as i32;
            let wlog = [0, 0, 10, 12, 14, 17][r.below(6) as usize];
            let prepared = EncoderDictionary::new(dict, level).unwrap();
            for frame in 0..4 {
                let chunk = [100, 3000, 70_000, 200_000][r.below(4) as usize];
                let flush = [0, 0, 1, 7][r.below(4) as usize];
                let room = [500, 5000, 1 << 18][r.below(3) as usize];
                let pledge = r.below(2) == 0;
                let bits = 3 + r.below(18);
                let n = (r.below(1 << bits) as usize).min(data.len());
                let at = r.below((data.len() - n) as u64 + 1) as usize;
                let d = &data[at..at + n];
                let what = format!(
                    "{name} L{level} dict {} wlog {wlog} chunk {chunk} flush {flush} room {room} pledge {pledge} at {at} len {n}",
                    dict.len()
                );
                let set = |e: &mut StreamEncoder, identical: bool| {
                    e.set_prepared_dictionary(&prepared).unwrap();
                    e.set_libzstd_identical(identical).unwrap();
                    e.set_window_log(wlog).unwrap();
                    e.set_pledged_src_size(pledge.then_some(n as u64)).unwrap();
                };
                set(&mut reused, false);
                let got = stream(&mut reused, d, chunk, flush, room);
                dict_round_trip(&what, &got, dict, d);
                let mut fresh = StreamEncoder::new(1);
                set(&mut fresh, false);
                assert!(
                    stream(&mut fresh, d, chunk, flush, room) == got,
                    "{what}: a new encoder"
                );
                let mut default = StreamEncoder::new(1);
                set(&mut default, true);
                let want = stream(&mut default, d, chunk, flush, room);
                differs += usize::from(want != got);
                match frame {
                    // all in one call: as one-shot
                    0 => {
                        set(&mut reused, false);
                        let mut out = vec![0u8; zstd_native::compress_bound(n)];
                        let p = reused.compress(d, &mut out, EndOp::End).unwrap();
                        let mut c = Compressor::with_prepared_dictionary(&prepared);
                        c.set_libzstd_identical(false);
                        c.set_window_log(wlog).unwrap();
                        assert!(
                            c.compress(d).unwrap() == out[..p.written],
                            "{what}: one-shot"
                        );
                    }
                    1 => {
                        set(&mut reused, true);
                        assert!(
                            stream(&mut reused, d, chunk, flush, room) == want,
                            "{what}: libzstd's after an own frame"
                        );
                    }
                    2 => {
                        set(&mut reused, false);
                        reused.set_dictionary(&[]).unwrap();
                        reused.set_pledged_src_size(None).unwrap();
                        let got = stream(&mut reused, d, chunk, flush, room);
                        round_trip(&what, &got, d);
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(differs > 150, "{differs} differ");
}

/// The own match finder in multithreaded frames with a dictionary, which the
/// first job alone refers to: larger and smaller than it, with windows that
/// leave it in the middle of the job.
#[test]
fn own_finder_dictionary_multithreaded() {
    let data = log_corpus(1_700_000);
    let other = source_corpus();
    let mut reused = Compressor::new(5);
    reused.set_workers(2);
    for (i, level) in (5..=15).enumerate() {
        let len = [8, 20_000, 110_000, 1_500_000][i % 4];
        let dict = if i % 2 == 0 {
            &data[..len]
        } else {
            &other[..len.min(other.len())]
        };
        for (size, wlog) in [(data.len(), 0), (1_048_577, 17), (600_000, 19)] {
            let src = &data[data.len() - size..];
            let set = |c: &mut Compressor| {
                c.set_level(level);
                c.set_dictionary(dict).unwrap();
                c.set_libzstd_identical(false);
                c.set_window_log(wlog).unwrap();
                c.set_job_size(512 * 1024 + 1);
            };
            let what = format!("L{level} dict {} wlog {wlog} {size}", dict.len());
            set(&mut reused);
            let got = reused.compress(src).unwrap();
            dict_round_trip(&what, &got, dict, src);
            let mut fresh = Compressor::new(1);
            fresh.set_workers(1);
            set(&mut fresh);
            assert!(fresh.compress(src).unwrap() == got, "{what}: new workers");
            fresh.set_libzstd_identical(true);
            assert!(fresh.compress(src).unwrap() != got, "{what}: own mode");
        }
    }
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
    e.set_long_distance_matching(LongDistanceMatching::Enabled)
        .unwrap();
    let second = frame(&mut e, &letters);
    let mut fresh = StreamEncoder::new(-3);
    fresh.set_libzstd_identical(false).unwrap();
    fresh
        .set_long_distance_matching(LongDistanceMatching::Enabled)
        .unwrap();
    assert!(second == frame(&mut fresh, &letters), "LDM frame differs");
    round_trip("ldm after huffman", &second, &letters);
}
