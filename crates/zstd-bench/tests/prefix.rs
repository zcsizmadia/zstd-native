//! Compression against a prefix must produce exactly libzstd's bytes
//! (`ZSTD_CCtx_refPrefix`), one-shot, streaming and multithreaded, at every
//! level, with and without long distance matching, with prefixes smaller
//! and larger than the window. Both libraries must decompress the frames
//! with the prefix (`ZSTD_DCtx_refPrefix`), through every decoding API.

use std::io::{Read, Write};

use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CParameter, DCtx, DParameter, InBuffer, OutBuffer};
use zstd_bench::{Rng, log_corpus, random_corpus, source_corpus};
use zstd_native::{
    Compressor, Decompressor, Dictionary, EndOp, Error, LongDistanceMatching, Prefix,
    StreamDecoder, StreamEncoder,
};

/// A file of `n` bytes: pieces of the corpora and some noise.
fn file(n: usize, seed: u64) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(1 << 20);
    let mut r = Rng::new(seed);
    let mut v = Vec::with_capacity(n + 20_000);
    while v.len() < n {
        let len = 100 + r.below(15_000) as usize;
        match r.below(8) {
            0..=4 => {
                let at = r.below((src.len() - len) as u64) as usize;
                v.extend_from_slice(&src[at..at + len]);
            }
            5 | 6 => {
                let at = r.below((log.len() - len) as u64) as usize;
                v.extend_from_slice(&log[at..at + len]);
            }
            _ => v.extend_from_slice(&random_corpus(len.min(3000))),
        }
    }
    v.truncate(n);
    v
}

/// The next version of `old`: some bytes changed, some pieces inserted,
/// removed and moved.
fn edited(old: &[u8], seed: u64) -> Vec<u8> {
    let mut r = Rng::new(seed);
    let mut v = Vec::with_capacity(old.len() + 10_000);
    let mut at = 0;
    while at < old.len() {
        let len = (500 + r.below(40_000) as usize).min(old.len() - at);
        match r.below(6) {
            0 => {}
            1 => v.extend_from_slice(&file(1 + r.below(2000) as usize, seed + at as u64)),
            2 => {
                let from = r.below((old.len() - len + 1) as u64) as usize;
                v.extend_from_slice(&old[from..from + len]);
            }
            _ => v.extend_from_slice(&old[at..at + len]),
        }
        if let Some(b) = v.last_mut() {
            *b ^= 1;
        }
        at += len;
    }
    v
}

#[derive(Clone, Copy, Debug)]
struct P {
    level: i32,
    /// 0: the level's
    window_log: u32,
    ldm: LongDistanceMatching,
    workers: u32,
    job_size: usize,
}

const P0: P = P {
    level: 3,
    window_log: 0,
    ldm: LongDistanceMatching::Auto,
    workers: 0,
    job_size: 0,
};

fn c_context(p: &P) -> CCtx<'static> {
    let mut c = CCtx::create();
    // (false is libzstd's automatic choice)
    let ldm = p.ldm == LongDistanceMatching::Enabled;
    for s in [
        CParameter::CompressionLevel(p.level),
        CParameter::WindowLog(p.window_log),
        CParameter::EnableLongDistanceMatching(ldm),
        CParameter::NbWorkers(p.workers),
        CParameter::JobSize(p.job_size as u32),
        CParameter::ChecksumFlag(true),
    ] {
        c.set_parameter(s).unwrap();
    }
    c
}

fn compressor(p: &P) -> Compressor {
    let mut n = Compressor::new(p.level);
    n.set_window_log(p.window_log).unwrap();
    n.set_long_distance_matching(p.ldm);
    n.set_workers(p.workers);
    n.set_job_size(p.job_size);
    n.set_checksum(true);
    n
}

fn stream_encoder(p: &P) -> StreamEncoder {
    let mut n = StreamEncoder::new(p.level);
    n.set_window_log(p.window_log).unwrap();
    n.set_long_distance_matching(p.ldm).unwrap();
    n.set_workers(p.workers).unwrap();
    n.set_job_size(p.job_size).unwrap();
    n.set_checksum(true).unwrap();
    n
}

#[track_caller]
fn same(what: &str, got: &[u8], want: &[u8]) {
    if got != want {
        let at = got.iter().zip(want).position(|(a, b)| a != b);
        panic!(
            "{what}: differs from libzstd at {at:?} (sizes {} vs {})",
            got.len(),
            want.len()
        );
    }
}

/// Every decoder gives `data` back.
#[track_caller]
fn decodes(what: &str, frame: &[u8], prefix: &[u8], data: &[u8]) {
    let mut d = Decompressor::new();
    assert!(
        d.decompress_with_prefix(frame, prefix).unwrap() == data,
        "{what}: one-shot"
    );
    let dict = Dictionary::from(Prefix::from(prefix));
    let mut d = Decompressor::with_dictionary(dict.clone());
    assert!(d.decompress(frame).unwrap() == data, "{what}: dictionary");
    let mut dec = zstd_native::Decoder::with_dictionary(frame, dict);
    dec.set_window_log_max(31);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).unwrap();
    assert!(out == data, "{what}: stream");
    let mut c = DCtx::create();
    c.set_parameter(DParameter::WindowLogMax(27)).unwrap();
    c.ref_prefix(prefix).unwrap();
    let mut out = Vec::with_capacity(data.len());
    c.decompress(&mut out, frame).unwrap();
    assert!(out == data, "{what}: libzstd");
}

/// One-shot frames of both libraries, then a frame without the prefix on
/// the same contexts (it applies once).
#[track_caller]
fn one_shot(what: &str, p: &P, prefix: &[u8], data: &[u8]) -> usize {
    let what = format!("{what} {p:?} prefix {} data {}", prefix.len(), data.len());
    let mut c = c_context(p);
    let mut n = compressor(p);
    let shared = Prefix::from(prefix);
    let mut size = 0;
    for (i, with) in [true, false, true].into_iter().enumerate() {
        // (the frame without it is short)
        let data = if with {
            data
        } else {
            &data[..data.len().min(5000)]
        };
        let mut want = Vec::with_capacity(zstd::zstd_safe::compress_bound(data.len()));
        if with {
            c.ref_prefix(prefix).unwrap();
            n.set_prefix(&shared);
        }
        c.compress2(&mut want, data).unwrap();
        let got = n.compress(data).unwrap();
        same(&format!("{what} frame {i}"), &got, &want);
        if i == 0 {
            size = got.len();
            decodes(&what, &got, prefix, data);
        }
        if !with {
            assert!(zstd_native::decompress(&got).unwrap() == data);
        }
    }
    size
}

/// The same calls on both streaming encoders: `chunk` bytes at a time,
/// then an end without input.
#[track_caller]
fn stream(what: &str, p: &P, prefix: &[u8], data: &[u8], chunk: usize, pledge: bool) {
    let what = format!(
        "{what} stream {p:?} prefix {} data {} chunk {chunk} pledge {pledge}",
        prefix.len(),
        data.len()
    );
    let mut c = c_context(p);
    let mut n = stream_encoder(p);
    // (with a borrowed prefix, the crate streams without workers)
    c.set_prefix(prefix.to_vec()).unwrap();
    n.set_prefix(&Prefix::from(prefix)).unwrap();
    if pledge {
        c.set_pledged_src_size(Some(data.len() as u64)).unwrap();
        n.set_pledged_src_size(Some(data.len() as u64)).unwrap();
    }
    let (mut want, mut got) = (Vec::new(), Vec::new());
    let mut buf = vec![0u8; 1 << 17];
    for piece in data.chunks(chunk).chain([&[][..]]) {
        let (op, c_op) = if piece.is_empty() {
            (EndOp::End, ZSTD_EndDirective::ZSTD_e_end)
        } else {
            (EndOp::Continue, ZSTD_EndDirective::ZSTD_e_continue)
        };
        let mut input = InBuffer::around(piece);
        loop {
            let mut out = OutBuffer::around(&mut buf[..]);
            let left = c.compress_stream2(&mut out, &mut input, c_op).unwrap();
            want.extend_from_slice(out.as_slice());
            if input.pos == piece.len() && (op == EndOp::Continue || left == 0) {
                break;
            }
        }
        let mut pos = 0;
        loop {
            let r = n.compress(&piece[pos..], &mut buf, op).unwrap();
            pos += r.read;
            got.extend_from_slice(&buf[..r.written]);
            if op == EndOp::Continue {
                // in the middle of a frame
                assert_eq!(n.set_prefix(&Prefix::default()), Err(Error::StageWrong));
            }
            if pos == piece.len() && (op == EndOp::Continue || r.remaining == 0) {
                break;
            }
        }
    }
    same(&what, &got, &want);
    decodes(&what, &got, prefix, data);
}

#[test]
fn every_level() {
    let old = file(300_000, 1);
    let new = edited(&old, 2);
    for level in -5..=22 {
        let p = P { level, ..P0 };
        let size = one_shot("edited", &p, &old, &new);
        let plain = zstd_native::compress(&new, level).unwrap().len();
        assert!(
            size < plain,
            "L{level}: {size} with the prefix, {plain} without"
        );
        one_shot("small", &p, &old, &new[..5000]);
        stream("edited", &p, &old, &new, 50_000, level % 2 == 0);
    }
}

#[test]
fn sizes() {
    let old = file(200_000, 3);
    let new = edited(&old, 4);
    for level in [-1, 1, 3, 5, 7, 12, 13, 16, 18, 19] {
        for prefix in [0, 1, 7, 8, 9, 15, 16, 17, 100, 5000, 131_073] {
            for data in [0, 1, 7, 100, 9000, 140_000] {
                one_shot("sizes", &P { level, ..P0 }, &old[..prefix], &new[..data]);
            }
        }
    }
}

/// Windows and tables smaller than the prefix, with and without long
/// distance matching.
#[test]
fn windows() {
    let old = file(900_000, 5);
    let new = edited(&old, 6);
    for level in [-3, 1, 3, 5, 7, 12, 13, 16, 19] {
        for window_log in [10, 15, 18, 20, 21] {
            for ldm in [LongDistanceMatching::Auto, LongDistanceMatching::Enabled] {
                let p = P {
                    level,
                    window_log,
                    ldm,
                    ..P0
                };
                let data = if level > 12 {
                    &new[..250_000]
                } else {
                    &new[..]
                };
                one_shot("windows", &p, &old, data);
                stream("windows", &p, &old, data, 70_001, window_log == 18);
            }
        }
    }
}

#[test]
fn workers() {
    let old = file(2_500_000, 7);
    let new = edited(&old, 8);
    for level in [-2, 1, 4, 6, 9, 13] {
        for ldm in [LongDistanceMatching::Auto, LongDistanceMatching::Enabled] {
            for (prefix, window_log) in [(5, 0), (30_000, 19), (old.len(), 0), (old.len(), 22)] {
                let p = P {
                    level,
                    window_log,
                    ldm,
                    workers: 3,
                    job_size: 600_000,
                };
                let old = &old[..prefix];
                one_shot("workers", &p, old, &new);
                stream("workers", &p, old, &new, 1 << 17, false);
            }
        }
    }
}

/// A prefix is raw content, even if it's a zstd-format dictionary.
#[test]
fn raw_content() {
    let data = file(400_000, 9);
    let samples: Vec<&[u8]> = data.chunks(1000).collect();
    let dict = zstd_native::train_dictionary(&samples, 20_000).unwrap();
    assert_eq!(dict[..4], 0xEC30_A437u32.to_le_bytes());
    for level in [1, 3, 6, 19] {
        let p = P { level, ..P0 };
        one_shot("trained", &p, &dict, &data[..50_000]);
        stream("trained", &p, &dict, &data[..50_000], 9000, true);
    }
}

/// Setting, replacing and removing; frames after a prefix.
#[test]
fn single_use() {
    let old = file(50_000, 10);
    let new = edited(&old, 11);
    let plain = zstd_native::compress(&new, 3).unwrap();
    let mut n = Compressor::new(3);
    let prefix = Prefix::from(old.clone());

    n.set_prefix(&prefix);
    let patch = n.compress(&new).unwrap();
    assert!(patch.len() < plain.len() / 2);
    assert!(n.compress(&new).unwrap() == plain);
    n.set_prefix(&prefix);
    n.clear_dictionary();
    assert!(n.compress(&new).unwrap() == plain);
    n.set_dictionary(&old).unwrap();
    n.set_prefix(&Prefix::default()); // removes the dictionary
    assert!(n.compress(&new).unwrap() == plain);
    // used up by a frame that fails
    n.set_prefix(&prefix);
    assert_eq!(
        n.compress_to_slice(&new, &mut [0; 5]),
        Err(Error::OutputTooSmall)
    );
    assert!(n.compress(&new).unwrap() == plain);

    // the decompressor's own dictionary comes back after the call
    let samples: Vec<&[u8]> = old.chunks(500).collect();
    let dict = zstd_native::train_dictionary(&samples, 5000).unwrap();
    let with_dict = zstd_native::compress_with_dictionary(&new[..3000], &dict, 3).unwrap();
    let mut d = Decompressor::with_dictionary(Dictionary::new(&dict).unwrap());
    for _ in 0..3 {
        assert!(d.decompress(&with_dict).unwrap() == new[..3000]);
        assert!(d.decompress_with_prefix(&patch, &prefix).unwrap() == new);
        // a prefix is not the dictionary the frame asks for
        assert_eq!(
            d.decompress_with_prefix(&with_dict, &dict),
            Err(Error::DictionaryMismatch)
        );
    }
    d.set_max_output_size(Some(new.len() - 1));
    assert_eq!(
        d.decompress_with_prefix(&patch, &prefix),
        Err(Error::OutputTooLarge)
    );
}

/// The `std::io` encoder, and corrupted patches or prefixes: an error or
/// other data, never a panic.
#[test]
fn io_and_corruption() {
    let old = file(60_000, 12);
    let new = edited(&old, 13);
    let mut e = zstd_native::Encoder::new(Vec::new(), 5);
    e.set_prefix(&Prefix::from(old.clone())).unwrap();
    e.set_checksum(true).unwrap();
    e.write_all(&new).unwrap();
    assert!(e.set_prefix(&Prefix::default()).is_err());
    let patch = e.finish().unwrap();
    decodes("io", &patch, &old, &new);

    let mut r = Rng::new(14);
    let mut d = Decompressor::new();
    for i in 0..3000 {
        let mut frame = patch.clone();
        let mut prefix = old.clone();
        if i % 3 == 0 {
            prefix.truncate(r.below(old.len() as u64) as usize);
        } else {
            let at = r.below(frame.len() as u64) as usize;
            frame[at] ^= 1 << r.below(8);
        }
        if let Ok(v) = d.decompress_with_prefix(&frame, &prefix) {
            let mut c = DCtx::create();
            c.ref_prefix(&prefix).unwrap();
            let mut out = Vec::with_capacity(v.len());
            c.decompress(&mut out, &frame).expect("libzstd rejects it");
            assert!(out == v);
        }
        let mut s = StreamDecoder::with_dictionary(Dictionary::from(Prefix::from(prefix)));
        let mut out = vec![0; 1 << 17];
        let _ = s.decode(&frame, &mut out);
    }
}
