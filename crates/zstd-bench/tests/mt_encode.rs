//! Multithreaded compression must produce exactly libzstd's bytes for the
//! same worker count, level, job size and overlap log
//! (`ZSTD_c_nbWorkers`, `ZSTD_c_jobSize`, `ZSTD_c_overlapLog`):
//! - one-shot (`Compressor` with workers vs `ZSTD_compress2`), every
//!   strategy, inputs from empty to tens of MiB over many jobs, every
//!   overlap log;
//! - streaming (`StreamEncoder` / `Encoder` with workers vs
//!   `ZSTD_compressStream2`): chunked input, flushes (including ones that
//!   leave a job's prefix under 8 bytes), unknown and pledged sizes, `End`
//!   with input, small output buffers;
//! - dictionaries (raw content and trained, loaded and prepared);
//! - long distance matching, forced on with small windows so that the round
//!   buffer wraps;
//! - contexts reused across frames, with the worker count changing.
//!
//! Small job sizes (libzstd's minimum, 512 KiB) give many jobs cheaply.

use std::io::Write;

use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CDict, CParameter, InBuffer, OutBuffer};
use zstd_bench::{Rng, log_corpus, random_corpus, source_corpus};
use zstd_native::{
    Compressor, Dictionary, EncoderDictionary, EndOp, LongDistanceMatching, StreamEncoder,
};

const KB: usize = 1 << 10;
const MB: usize = 1 << 20;

/// An input with long repeats: chunks of the corpora and noise, each a new
/// one or (often) a copy of an earlier chunk, slightly changed, up to
/// `reach` bytes back.
fn input(n: usize, reach: usize, seed: u64) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(1 << 20);
    let mut r = Rng::new(seed);
    let mut v: Vec<u8> = Vec::with_capacity(n + (1 << 16));
    while v.len() < n {
        let len = 1000 + r.below(60_000) as usize;
        let k = r.below(10);
        if k < 4 && v.len() > len + 1000 {
            let back = (r.below(reach.min(v.len() - len) as u64) as usize).max(1) + len;
            let at = v.len() - back.min(v.len());
            v.extend_from_within(at..at + len);
            for _ in 0..r.below(4) {
                let p = v.len() - 1 - r.below(len as u64) as usize;
                v[p] = v[p].wrapping_add(1 + r.below(255) as u8);
            }
        } else if k < 8 {
            let at = r.below((src.len() - len) as u64) as usize;
            v.extend_from_slice(&src[at..at + len]);
        } else if k < 9 {
            let at = r.below((log.len() - len) as u64) as usize;
            v.extend_from_slice(&log[at..at + len]);
        } else {
            v.extend_from_slice(&random_corpus(len.min(5000)));
        }
    }
    v.truncate(n);
    v
}

/// A dictionary for both encoders.
#[derive(Clone, Copy)]
enum Dict<'a> {
    None,
    /// `ZSTD_CCtx_loadDictionary`
    Loaded(&'a [u8]),
    /// `ZSTD_createCDict(dict, level)` + `ZSTD_CCtx_refCDict`
    Prepared(&'a [u8], i32),
}

/// The parameters of a frame.
#[derive(Clone, Copy, Debug)]
struct Params {
    level: i32,
    workers: u32,
    job_size: usize,
    overlap_log: u32,
    window_log: u32,
    ldm: bool,
    /// `ZSTD_c_checksumFlag`, `ZSTD_c_contentSizeFlag`, `ZSTD_c_dictIDFlag`
    checksum: bool,
    content_size: bool,
    dict_id: bool,
}

impl Params {
    fn new(level: i32, workers: u32, job_size: usize, overlap_log: u32) -> Self {
        Params {
            level,
            workers,
            job_size,
            overlap_log,
            window_log: 0,
            ldm: false,
            checksum: false,
            content_size: true,
            dict_id: true,
        }
    }
}

fn set_c(c: &mut CCtx<'_>, p: &Params) {
    c.set_parameter(CParameter::CompressionLevel(p.level))
        .unwrap();
    c.set_parameter(CParameter::NbWorkers(p.workers)).unwrap();
    c.set_parameter(CParameter::JobSize(p.job_size as u32))
        .unwrap();
    c.set_parameter(CParameter::OverlapSizeLog(p.overlap_log))
        .unwrap();
    c.set_parameter(CParameter::WindowLog(p.window_log))
        .unwrap();
    c.set_parameter(CParameter::EnableLongDistanceMatching(p.ldm))
        .unwrap();
    c.set_parameter(CParameter::ChecksumFlag(p.checksum))
        .unwrap();
    c.set_parameter(CParameter::ContentSizeFlag(p.content_size))
        .unwrap();
    c.set_parameter(CParameter::DictIdFlag(p.dict_id)).unwrap();
}

fn ldm(p: &Params) -> LongDistanceMatching {
    if p.ldm {
        LongDistanceMatching::Enabled
    } else {
        LongDistanceMatching::Auto
    }
}

fn set_native(e: &mut StreamEncoder, p: &Params) {
    e.set_level(p.level);
    e.set_workers(p.workers).unwrap();
    e.set_job_size(p.job_size).unwrap();
    e.set_overlap_log(p.overlap_log).unwrap();
    e.set_window_log(p.window_log).unwrap();
    e.set_long_distance_matching(ldm(p)).unwrap();
    e.set_checksum(p.checksum).unwrap();
    e.set_content_size_flag(p.content_size).unwrap();
    e.set_dict_id_flag(p.dict_id).unwrap();
}

fn c_context(dict: Dict<'_>) -> CCtx<'static> {
    let mut c = CCtx::create();
    match dict {
        Dict::None => {}
        Dict::Loaded(d) => {
            c.load_dictionary(d).unwrap();
        }
        Dict::Prepared(d, level) => {
            // leaked: the context references it ('static)
            let cd: &'static CDict<'static> = Box::leak(Box::new(CDict::create(d, level)));
            c.ref_cdict(cd).unwrap();
        }
    }
    c
}

fn native_encoder(dict: Dict<'_>) -> StreamEncoder {
    match dict {
        Dict::None => StreamEncoder::new(3),
        Dict::Loaded(d) => StreamEncoder::with_dictionary(3, d).unwrap(),
        Dict::Prepared(d, level) => {
            StreamEncoder::with_prepared_dictionary(&EncoderDictionary::new(d, level).unwrap())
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

/// One frame: parameters, pledged size, and the calls (input length,
/// operation), each repeated until its input is consumed and, for flush and
/// end, nothing remains; with output buffers of `out_size` bytes.
#[derive(Clone, Debug)]
struct Frame {
    p: Params,
    pledged: Option<u64>,
    ops: Vec<(usize, EndOp)>,
    out_size: usize,
}

impl Frame {
    /// `n` bytes in `chunk`-byte `Continue` calls, a `Flush` after every
    /// `flush_every` of them (0: never), then an `End` without input.
    fn streamed(p: Params, n: usize, chunk: usize, flush_every: usize) -> Self {
        let mut ops = Vec::new();
        let mut left = n;
        let mut i = 0;
        while left > 0 {
            let k = chunk.min(left);
            left -= k;
            i += 1;
            ops.push((k, EndOp::Continue));
            if flush_every != 0 && i % flush_every == 0 {
                ops.push((0, EndOp::Flush));
            }
        }
        ops.push((0, EndOp::End));
        Frame {
            p,
            pledged: None,
            ops,
            out_size: 1 << 17,
        }
    }

    fn total(&self) -> usize {
        self.ops.iter().map(|o| o.0).sum()
    }
}

/// Runs `frames` one after the other on `data` with libzstd (one context).
fn run_c(frames: &[Frame], data: &[u8], dict: Dict<'_>) -> Vec<Vec<u8>> {
    let mut c = c_context(dict);
    let mut outs = Vec::new();
    let mut pos = 0;
    for f in frames {
        set_c(&mut c, &f.p);
        if f.pledged.is_some() {
            c.set_pledged_src_size(f.pledged).unwrap();
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; f.out_size];
        for &(len, op) in &f.ops {
            let piece = &data[pos..pos + len];
            pos += len;
            let mut input = InBuffer::around(piece);
            loop {
                let mut output = OutBuffer::around(&mut buf[..]);
                let remaining = c
                    .compress_stream2(&mut output, &mut input, directive(op))
                    .unwrap_or_else(|e| panic!("libzstd: {}", zstd::zstd_safe::get_error_name(e)));
                let n = output.pos();
                out.extend_from_slice(&buf[..n]);
                if input.pos() == piece.len() && (op == EndOp::Continue || remaining == 0) {
                    break;
                }
            }
        }
        outs.push(out);
    }
    outs
}

/// As [`run_c`], with zstd-native's [`StreamEncoder`] (`enc` if given).
fn run_native(
    frames: &[Frame],
    data: &[u8],
    dict: Dict<'_>,
    enc: Option<&mut StreamEncoder>,
) -> Vec<Vec<u8>> {
    let mut own;
    let enc = match enc {
        Some(e) => e,
        None => {
            own = native_encoder(dict);
            &mut own
        }
    };
    let mut outs = Vec::new();
    let mut pos = 0;
    for f in frames {
        set_native(enc, &f.p);
        if f.pledged.is_some() {
            enc.set_pledged_src_size(f.pledged).unwrap();
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; f.out_size];
        for &(len, op) in &f.ops {
            let mut piece = &data[pos..pos + len];
            pos += len;
            loop {
                let p = enc
                    .compress(piece, &mut buf, op)
                    .unwrap_or_else(|e| panic!("zstd-native: {e}"));
                piece = &piece[p.read..];
                out.extend_from_slice(&buf[..p.written]);
                if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                    break;
                }
            }
        }
        assert!(enc.at_frame_boundary());
        outs.push(out);
    }
    outs
}

fn decoder(dict: Dict<'_>) -> zstd_native::Decompressor {
    match dict {
        Dict::None => zstd_native::Decompressor::new(),
        Dict::Loaded(d) | Dict::Prepared(d, _) => {
            zstd_native::Decompressor::with_dictionary(Dictionary::new(d).unwrap())
        }
    }
}

#[track_caller]
fn compare(what: &str, got: &[u8], want: &[u8]) {
    if got != want {
        let first = got
            .iter()
            .zip(want)
            .position(|(a, b)| a != b)
            .unwrap_or(got.len().min(want.len()));
        panic!(
            "{what}: output differs from libzstd at byte {first} (sizes {} vs {})",
            got.len(),
            want.len()
        );
    }
}

/// Compresses `data` frame by frame with both, compares, and round trips
/// every frame through the native decoder.
#[track_caller]
fn check(name: &str, frames: &[Frame], data: &[u8], dict: Dict<'_>) {
    let want = run_c(frames, data, dict);
    let got = run_native(frames, data, dict, None);
    let mut d = decoder(dict);
    let mut pos = 0;
    for (k, f) in frames.iter().enumerate() {
        compare(&format!("{name} frame {k} {:?}", f.p), &got[k], &want[k]);
        let n = f.total();
        assert!(
            d.decompress(&got[k]).unwrap() == data[pos..pos + n],
            "{name} frame {k}: round trip"
        );
        pos += n;
    }
}

/// libzstd's `ZSTD_compress2` with the parameters.
fn c_one_shot(p: &Params, data: &[u8], dict: Dict<'_>) -> Vec<u8> {
    let mut c = c_context(dict);
    set_c(&mut c, p);
    let mut out = Vec::with_capacity(zstd::zstd_safe::compress_bound(data.len()));
    c.compress2(&mut out, data)
        .unwrap_or_else(|e| panic!("libzstd: {}", zstd::zstd_safe::get_error_name(e)));
    out
}

fn native_compressor(p: &Params, dict: Dict<'_>) -> Compressor {
    let mut c = match dict {
        Dict::None => Compressor::new(p.level),
        Dict::Loaded(d) => Compressor::with_dictionary(p.level, d).unwrap(),
        Dict::Prepared(d, level) => {
            Compressor::with_prepared_dictionary(&EncoderDictionary::new(d, level).unwrap())
        }
    };
    c.set_level(p.level);
    c.set_workers(p.workers);
    c.set_job_size(p.job_size);
    c.set_overlap_log(p.overlap_log);
    c.set_window_log(p.window_log).unwrap();
    c.set_long_distance_matching(ldm(p));
    c.set_checksum(p.checksum);
    c.set_content_size_flag(p.content_size);
    c.set_dict_id_flag(p.dict_id);
    c
}

/// One-shot with both (and `compress_to_slice` too, with `to_slice`).
#[track_caller]
fn check_one_shot(name: &str, p: &Params, data: &[u8], dict: Dict<'_>, to_slice: bool) {
    let want = c_one_shot(p, data, dict);
    let mut c = native_compressor(p, dict);
    let got = c.compress(data).unwrap();
    compare(&format!("{name} {p:?} ({} bytes)", data.len()), &got, &want);
    assert!(
        decoder(dict).decompress(&got).unwrap() == data,
        "{name}: round trip"
    );
    if to_slice {
        let mut dst = vec![0u8; zstd_native::compress_bound(data.len())];
        let n = c.compress_to_slice(data, &mut dst).unwrap();
        compare(&format!("{name} {p:?} to slice"), &dst[..n], &want);
        // too small
        if n > 0 {
            let mut small = vec![0u8; n - 1];
            assert_eq!(
                c.compress_to_slice(data, &mut small),
                Err(zstd_native::Error::OutputTooSmall)
            );
        }
        // and the compressor still works after the error
        compare(
            &format!("{name} {p:?} after error"),
            &c.compress(data).unwrap(),
            &want,
        );
    }
}

#[test]
fn one_shot_every_strategy() {
    let data = input(3 * MB + 12_345, 1 << 20, 1);
    let levels = [-5, -1, 1, 2, 3, 4, 5, 6, 7, 9, 12, 13, 16, 17, 19, 22];
    for (i, &level) in levels.iter().enumerate() {
        let workers = [1, 2, 4][i % 3];
        let overlap_log = (i % 10) as u32;
        // the slow levels on less input
        let n = if level >= 16 { 1_200_000 } else { data.len() };
        let p = Params::new(level, workers, 512 * KB, overlap_log);
        check_one_shot("one shot", &p, &data[..n], Dict::None, level == 3);
        // the automatic job size and overlap: one job, or a few at low levels
        let p = Params::new(level, workers, 0, 0);
        check_one_shot("one shot auto", &p, &data[..n], Dict::None, false);
    }
}

#[test]
fn encoder_job_settings() {
    // `Encoder`'s setters: the frame `StreamEncoder` (and so libzstd)
    // writes with the same ones.
    use std::io::Write;
    let data = input(3 * MB, 2 * MB, 22);
    let mut p = Params::new(3, 3, 512 * KB, 9);
    p.ldm = true;
    p.window_log = 21;
    let mut e = StreamEncoder::new(p.level);
    set_native(&mut e, &p);
    let mut want = vec![0u8; zstd_native::compress_bound(data.len())];
    let mut n = 0;
    let mut piece = &data[..];
    for op in [EndOp::Continue, EndOp::End] {
        loop {
            let r = e.compress(piece, &mut want[n..], op).unwrap();
            n += r.written;
            piece = &piece[r.read..];
            if piece.is_empty() && (op == EndOp::Continue || r.remaining == 0) {
                break;
            }
        }
    }
    let mut e = zstd_native::Encoder::new(Vec::new(), p.level);
    e.set_workers(p.workers).unwrap();
    e.set_job_size(p.job_size).unwrap();
    e.set_overlap_log(p.overlap_log).unwrap();
    e.set_window_log(p.window_log).unwrap();
    e.set_long_distance_matching(ldm(&p)).unwrap();
    e.write_all(&data).unwrap();
    // After the first write: too late.
    assert!(e.set_job_size(0).is_err() && e.set_overlap_log(0).is_err());
    assert!(
        e.set_long_distance_matching(LongDistanceMatching::Auto)
            .is_err()
    );
    let got = e.finish().unwrap();
    compare("Encoder", &got, &want[..n]);
}

#[test]
fn one_shot_ldm() {
    let data = input(4 * MB, 3 * MB, 21);
    for (i, level) in [-3, 1, 3, 5, 9, 13, 16, 19].into_iter().enumerate() {
        let n = if level >= 16 { 1_300_000 } else { data.len() };
        let mut p = Params::new(level, 1 + i as u32 % 3, 512 * KB, (i % 10) as u32);
        p.ldm = true;
        p.window_log = [21, 22, 0][i % 3];
        check_one_shot("one shot LDM", &p, &data[..n], Dict::None, i == 0);
    }
}

#[test]
fn one_shot_sizes() {
    let data = input(26 * MB, 8 * MB, 2);
    let job = 512 * KB;
    let sizes = [
        0,
        1,
        1000,
        job - 1,
        job, // still single-threaded
        job + 1,
        2 * job - 1,
        2 * job,
        2 * job + 1,
        3 * job,
        3 * job + 7,
        5 * MB + 3,
    ];
    for (i, &n) in sizes.iter().enumerate() {
        let p = Params::new([1, 3, 6][i % 3], [1, 2, 3][i % 3], job, 0);
        check_one_shot("sizes", &p, &data[..n], Dict::None, i % 4 == 0);
    }
    // tens of MiB, with the automatic job size (2 MiB at level 1: 13 jobs)
    check_one_shot("large", &Params::new(1, 4, 0, 0), &data, Dict::None, false);
    // and with the minimum job size
    check_one_shot(
        "large",
        &Params::new(-3, 3, job, 2),
        &data,
        Dict::None,
        false,
    );
}

#[test]
fn overlap_logs() {
    let data = input(2 * MB + 99, 1 << 20, 3);
    for level in [3, 7, 13] {
        // over 9: lowered to 9
        for ov in 0..=11 {
            let p = Params::new(level, 2, 512 * KB, ov);
            check_one_shot("overlap", &p, &data, Dict::None, false);
        }
    }
    for ov in [0, 1, 5, 9] {
        let p = Params::new(17, 3, 512 * KB, ov);
        check_one_shot("overlap", &p, &data[..1_100_000], Dict::None, false);
    }
}

#[test]
fn source_alignment() {
    // where the input sits relative to a page (which decides where each
    // job's data starts in its buffer) changes nothing in the output
    let data = input(3 * MB + 4096, 1 << 20, 5);
    for (i, off) in [0, 1, 15, 255, 2047, 2048, 2049, 4095]
        .into_iter()
        .enumerate()
    {
        let p = Params::new([1, 3][i % 2], 3, 512 * KB, [0, 6][i / 4]);
        let src = &data[off..off + 3 * MB - 7];
        check_one_shot("alignment", &p, src, Dict::None, i % 4 == 0);
    }
    // and streaming, with writes of odd sizes
    let mut w = zstd_native::Encoder::new(Vec::new(), 1);
    w.set_workers(2).unwrap();
    for piece in data[3..].chunks(100_003) {
        std::io::Write::write_all(&mut w, piece).unwrap();
    }
    let got = w.finish().unwrap();
    let mut want = Vec::new();
    let mut e = zstd::stream::write::Encoder::new(&mut want, 1).unwrap();
    e.multithread(2).unwrap();
    for piece in data[3..].chunks(100_003) {
        std::io::Write::write_all(&mut e, piece).unwrap();
    }
    e.finish().unwrap();
    compare("alignment streaming", &got, &want);
}

#[test]
fn output_does_not_depend_on_worker_count() {
    // without LDM, only the jobs matter, not who compresses them
    let data = input(4 * MB, 1 << 20, 4);
    let p = Params::new(5, 1, 512 * KB, 4);
    let want = c_one_shot(&p, &data, Dict::None);
    for workers in [1, 2, 3, 8, 17] {
        let mut c = native_compressor(&Params { workers, ..p }, Dict::None);
        compare(
            &format!("{workers} workers"),
            &c.compress(&data).unwrap(),
            &want,
        );
    }
}

#[test]
fn streaming() {
    let data = input(5 * MB, 2 * MB, 5);
    let job = 512 * KB;
    let s = Frame::streamed;
    let p = Params::new;
    // small output buffers
    let mut small_out = s(p(5, 2, job, 0), 2 * MB, 65_536, 5);
    small_out.out_size = 1000;
    let frames = [
        // unknown size, chunks of every size, with and without flushes
        s(p(3, 2, job, 0), 3 * MB, 100_000, 0),
        s(p(1, 3, job, 3), 2 * MB, 7_777, 40),
        s(p(6, 2, job, 7), 2 * MB + 5, 300_001, 2),
        s(p(12, 4, job, 0), 1_500_000, 1 << 20, 1),
        s(p(-2, 1, job, 9), 3 * MB, 3 * MB, 0),
        // the automatic job size (8 MiB at level 3: one job), all at once
        s(p(3, 2, 0, 0), 5 * MB, 5 * MB, 0),
        // input ending exactly at job boundaries
        s(p(4, 2, job, 0), 3 * job, job, 0),
        s(p(4, 2, job, 0), 2 * job, 2 * job, 0),
        small_out,
        // empty frames, and tiny ones (multithreaded: the size is unknown)
        s(p(3, 2, job, 0), 0, 1, 0),
        s(p(3, 2, job, 0), 5, 1, 0),
    ];
    for f in &frames {
        let n = f.total();
        check("streaming", std::slice::from_ref(f), &data[..n], Dict::None);
    }
}

#[test]
fn streaming_flush_edge_cases() {
    let data = input(4 * MB, MB, 6);
    let job = 512 * KB;
    let p = Params::new(3, 2, job, 0);
    let mut frames = Vec::new();
    // flushes after a few bytes: the next job's prefix is under 8 bytes
    // (not loaded) or just 8
    for tiny in [1, 5, 7, 8, 9, 100] {
        frames.push(Frame {
            p,
            pledged: None,
            ops: vec![
                (700_000, EndOp::Continue),
                (tiny, EndOp::Flush),
                (900_000, EndOp::Flush),
                (tiny, EndOp::Flush),
                (300_000, EndOp::Continue),
                (0, EndOp::End),
            ],
            out_size: 1 << 17,
        });
    }
    // End with input (more than one job of it), flush with no input,
    // repeated flushes
    frames.push(Frame {
        p: Params::new(7, 3, job, 0),
        pledged: None,
        ops: vec![
            (0, EndOp::Flush),
            (100_000, EndOp::Continue),
            (0, EndOp::Flush),
            (0, EndOp::Flush),
            (1_700_000, EndOp::End),
        ],
        out_size: 1 << 17,
    });
    // End with input only: the size becomes known (multithreaded above
    // 512 KiB)
    frames.push(Frame {
        p,
        pledged: None,
        ops: vec![(job, EndOp::End)],
        out_size: 1 << 17,
    });
    frames.push(Frame {
        p,
        pledged: None,
        ops: vec![(job + 1, EndOp::End)],
        out_size: 1 << 17,
    });
    for f in &frames {
        let n = f.total();
        check("flushes", std::slice::from_ref(f), &data[..n], Dict::None);
    }
}

#[test]
fn pledged_sizes() {
    let data = input(3 * MB, MB, 7);
    let job = 512 * KB;
    for (n, chunk) in [
        (job, 100_000), // single-threaded
        (job + 1, 100_000),
        (2 * MB + 17, 250_000),
        (3 * MB, 3 * MB),
    ] {
        let mut f = Frame::streamed(Params::new(3, 2, job, 0), n, chunk, 0);
        f.pledged = Some(n as u64);
        check("pledged", std::slice::from_ref(&f), &data[..n], Dict::None);
    }
    // pledged and flushed
    let mut f = Frame::streamed(Params::new(9, 3, job, 3), 2 * MB, 200_000, 3);
    f.pledged = Some(2 * MB as u64);
    check(
        "pledged flushed",
        std::slice::from_ref(&f),
        &data,
        Dict::None,
    );
}

#[test]
fn wrong_pledged_size() {
    let data = input(2 * MB, MB, 8);
    let mut buf = vec![0u8; 1 << 17];
    for (pledged, n) in [(MB, MB + 1), (MB, MB - 1), (MB, 2 * MB)] {
        let mut e = StreamEncoder::new(3);
        e.set_workers(2).unwrap();
        e.set_job_size(512 * KB).unwrap();
        e.set_pledged_src_size(Some(pledged as u64)).unwrap();
        // the input in pieces, then the end
        let mut err = None;
        for (piece, op) in data[..n]
            .chunks(100_000)
            .map(|c| (c, EndOp::Continue))
            .chain([(&[][..], EndOp::End)])
        {
            let mut piece = piece;
            loop {
                match e.compress(piece, &mut buf, op) {
                    Ok(p) => {
                        piece = &piece[p.read..];
                        if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                            break;
                        }
                    }
                    Err(x) => {
                        err = Some(x);
                        break;
                    }
                }
            }
            if err.is_some() {
                break;
            }
        }
        assert_eq!(err, Some(zstd_native::Error::SrcSizeWrong), "{pledged} {n}");
        assert!(e.at_frame_boundary());
        // the encoder still works
        let mut out = Vec::new();
        let mut piece = &data[..MB];
        loop {
            let p = e.compress(piece, &mut buf, EndOp::End).unwrap();
            piece = &piece[p.read..];
            out.extend_from_slice(&buf[..p.written]);
            if piece.is_empty() && p.remaining == 0 {
                break;
            }
        }
        assert!(zstd_native::decompress(&out).unwrap() == data[..MB]);
    }
}

#[test]
fn io_encoder() {
    let data = input(3 * MB, MB, 9);
    for (level, workers, chunk) in [(3, 2, 10_000), (6, 4, 1 << 20), (1, 1, 333)] {
        let mut want = zstd::stream::Encoder::new(Vec::new(), level).unwrap();
        want.multithread(workers).unwrap();
        let mut got = zstd_native::Encoder::new(Vec::new(), level);
        got.set_workers(workers).unwrap();
        for (k, piece) in data.chunks(chunk).enumerate() {
            want.write_all(piece).unwrap();
            got.write_all(piece).unwrap();
            if k % 97 == 50 {
                want.flush().unwrap();
                got.flush().unwrap();
            }
        }
        let want = want.finish().unwrap();
        let got = got.finish().unwrap();
        compare(&format!("Encoder L{level} {workers} workers"), &got, &want);
        assert!(zstd_native::decompress(&got).unwrap() == data);
    }
    // not after the first write
    let mut e = zstd_native::Encoder::new(Vec::new(), 3);
    e.write_all(b"x").unwrap();
    assert_eq!(
        e.set_workers(2).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}

/// Samples to train a dictionary on.
fn trained(size: usize) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(2 << 20);
    let mut r = Rng::new(17);
    let mut samples = Vec::new();
    for i in 0..2000 {
        let data = if i % 2 == 0 { &src } else { &log };
        let len = 200 + r.below(2000) as usize;
        let at = r.below((data.len() - len) as u64) as usize;
        samples.push(data[at..at + len].to_vec());
    }
    zstd::dict::from_samples(&samples, size).expect("ZDICT")
}

#[test]
fn dictionaries() {
    let data = input(3 * MB, MB, 10);
    let src = source_corpus();
    let dicts: Vec<(&str, Vec<u8>)> = vec![
        ("trained", trained(32 * KB)),
        ("raw5", src[1000..1005].to_vec()),
        ("raw3000", src[50_000..53_000].to_vec()),
        ("raw300k", src[100_000..400_000].to_vec()),
    ];
    let job = 512 * KB;
    for (k, (name, d)) in dicts.iter().enumerate() {
        for (i, level) in [1, 4, 9, 16].into_iter().enumerate() {
            let n = if level >= 16 { 1_100_000 } else { 2 * MB };
            let dict = if (k + i) % 2 == 0 {
                Dict::Loaded(d)
            } else {
                Dict::Prepared(d, level)
            };
            let p = Params::new(level, 2, job, 0);
            check_one_shot(name, &p, &data[..n], dict, false);
            let f = Frame::streamed(p, n, 150_000, 4);
            check(name, std::slice::from_ref(&f), &data[..n], dict);
        }
    }
}

#[test]
fn long_distance_matching() {
    // long repeats over the whole input, a small window and job size: the
    // round buffer (window + 3 jobs) wraps several times
    let data = input(7 * MB, 6 * MB, 11);
    let job = 512 * KB;
    let cases: &[(i32, u32, u32, u32, usize)] = &[
        // level, workers, window log, overlap log, size
        (1, 2, 20, 0, 7 * MB),
        (3, 1, 20, 3, 6 * MB),
        (5, 4, 21, 0, 7 * MB),
        (7, 3, 20, 9, 5 * MB),
        (16, 2, 20, 0, 3 * MB),
        (19, 3, 20, 5, 2 * MB + 1),
    ];
    for &(level, workers, window_log, overlap_log, n) in cases {
        let mut p = Params::new(level, workers, job, overlap_log);
        p.window_log = window_log;
        p.ldm = true;
        let f = Frame::streamed(p, n, 400_000, 0);
        check("ldm", std::slice::from_ref(&f), &data[..n], Dict::None);
    }
    // pledged, flushed, with a dictionary (not loaded into the LDM table in
    // multithreaded mode)
    let mut p = Params::new(4, 2, job, 0);
    p.window_log = 20;
    p.ldm = true;
    let mut f = Frame::streamed(p, 3 * MB, 500_000, 2);
    f.pledged = Some(3 * MB as u64);
    let dict = &data[6 * MB..6 * MB + 100_000];
    check(
        "ldm dict",
        std::slice::from_ref(&f),
        &data,
        Dict::Loaded(dict),
    );
}

#[test]
fn long_distance_matching_small_windows() {
    // windows smaller than a job's LDM chunk (up to 1 MiB): the maximum
    // distance moves the LDM window's prefix start into the chunk (found
    // by the `compress` fuzz target, window log 10)
    let data = input(3 * MB, 2 * MB, 12);
    for (window_log, level, workers, overlap_log) in [
        (10, 1, 2, 0),
        (11, 3, 3, 9),
        (14, 5, 2, 0),
        (17, 7, 4, 5),
        (19, 16, 2, 0),
    ] {
        let mut p = Params::new(level, workers, 512 * KB, overlap_log);
        p.window_log = window_log;
        p.ldm = true;
        let f = Frame::streamed(p, data.len(), 700_000, 2);
        check(
            "ldm small window",
            std::slice::from_ref(&f),
            &data,
            Dict::None,
        );
    }
}

#[test]
fn reused_across_frames() {
    let data = input(9 * MB, 2 * MB, 12);
    let job = 512 * KB;
    let mut ldm = Params::new(3, 3, job, 0);
    ldm.window_log = 20;
    ldm.ldm = true;
    let frames = vec![
        Frame::streamed(Params::new(3, 2, job, 0), 2 * MB, 200_000, 0),
        // single-threaded in between
        Frame::streamed(Params::new(3, 0, job, 0), MB, 200_000, 0),
        Frame::streamed(Params::new(5, 4, job, 6), 2 * MB, 1 << 20, 0),
        Frame::streamed(ldm, 2 * MB, 300_000, 0),
        // small frames with workers: single-threaded once the size is known
        Frame {
            p: Params::new(7, 2, job, 0),
            pledged: None,
            ops: vec![(400_000, EndOp::End)],
            out_size: 1 << 17,
        },
        Frame::streamed(Params::new(1, 1, job, 0), 1_500_000, 70_000, 0),
    ];
    let total: usize = frames.iter().map(Frame::total).sum();
    check("reused", &frames, &data[..total], Dict::None);

    // one-shot: a compressor reused, the worker count changing
    let mut c = Compressor::new(3);
    for (i, workers) in [2, 0, 3, 3, 1].into_iter().enumerate() {
        let p = Params::new(3 + i as i32, workers, job, 0);
        c.set_level(p.level);
        c.set_workers(workers);
        c.set_job_size(job);
        let n = MB + i * 300_000;
        let want = c_one_shot(&p, &data[..n], Dict::None);
        compare(
            &format!("reused one shot {p:?}"),
            &c.compress(&data[..n]).unwrap(),
            &want,
        );
    }
}
/// One call of a streaming compressor: compresses `input` with `op` into
/// `out`, returns (bytes read, bytes written, nothing left to flush).
type Step<'a> = dyn FnMut(&[u8], &mut [u8], EndOp) -> (usize, usize, bool) + 'a;

/// `a` with `Continue` (every whole job is posted), an `End` without input
/// into `out_size` bytes (the last job is created, the end flush begins),
/// then `b` with `End` until done. Returns the output
/// and the number of calls on `b` made while the first frame was still
/// being written out (none of `b` may be taken by them).
fn end_then_more(
    step: &mut Step<'_>,
    a: &[u8],
    b: &[u8],
    out_size: usize,
    what: &str,
) -> (Vec<u8>, usize) {
    let mut buf = vec![0u8; 1 << 20];
    let mut out = Vec::new();
    for piece in a.chunks(100_000) {
        let mut pos = 0;
        while pos < piece.len() {
            let (r, w, _) = step(&piece[pos..], &mut buf, EndOp::Continue);
            pos += r;
            out.extend_from_slice(&buf[..w]);
        }
    }
    let buf = &mut buf[..out_size];
    let (_, w, mut done) = step(&[], buf, EndOp::End);
    out.extend_from_slice(&buf[..w]);
    let mut waiting = 0;
    while !done {
        let (r, w, d) = step(b, buf, EndOp::End);
        assert_eq!(r, 0, "{what}: input taken before the frame is out");
        out.extend_from_slice(&buf[..w]);
        waiting += 1;
        done = d;
    }
    let mut pos = 0;
    loop {
        let (r, w, d) = step(&b[pos..], buf, EndOp::End);
        pos += r;
        out.extend_from_slice(&buf[..w]);
        if pos == b.len() && d {
            break;
        }
    }
    (out, waiting)
}

/// The reference for `end_then_more`: `a` as in it (`Continue`, then an
/// `End` into `out_size` bytes until the frame is out), then `b` with `End`
/// as a frame of its own, never overlapping the first one's end flush.
fn one_after_the_other(step: &mut Step<'_>, a: &[u8], b: &[u8], out_size: usize) -> Vec<u8> {
    let mut buf = vec![0u8; 1 << 20];
    let mut out = Vec::new();
    for piece in a.chunks(100_000) {
        let mut pos = 0;
        while pos < piece.len() {
            let (r, w, _) = step(&piece[pos..], &mut buf, EndOp::Continue);
            pos += r;
            out.extend_from_slice(&buf[..w]);
        }
    }
    let buf = &mut buf[..out_size];
    loop {
        let (_, w, done) = step(&[], buf, EndOp::End);
        out.extend_from_slice(&buf[..w]);
        if done {
            break;
        }
    }
    let mut pos = 0;
    loop {
        let (r, w, done) = step(&b[pos..], buf, EndOp::End);
        pos += r;
        out.extend_from_slice(&buf[..w]);
        if pos == b.len() && done {
            break;
        }
    }
    out
}

/// A libzstd context called directly, without zstd-safe: zstd-safe (8.3)
/// refuses input given during the end flush of a multithreaded frame
/// itself (libzstd up to 1.5.7 could hand it to a worker as a job after the
/// last one, which waited forever), so the oracle for that case must be
/// libzstd itself.
struct RawCCtx(std::ptr::NonNull<zstd::zstd_safe::zstd_sys::ZSTD_CCtx>);

#[allow(unsafe_code)]
impl RawCCtx {
    fn new(p: &Params, pledged: Option<u64>) -> Self {
        use sys::ZSTD_cParameter::*;
        use zstd::zstd_safe::zstd_sys as sys;
        // SAFETY: no arguments; null (allocation failure) panics.
        let c = RawCCtx(std::ptr::NonNull::new(unsafe { sys::ZSTD_createCCtx() }).unwrap());
        for (param, value) in [
            (ZSTD_c_compressionLevel, p.level),
            (ZSTD_c_nbWorkers, p.workers as i32),
            (ZSTD_c_jobSize, p.job_size as i32),
            (ZSTD_c_overlapLog, p.overlap_log as i32),
        ] {
            // SAFETY: a valid context.
            let r = unsafe { sys::ZSTD_CCtx_setParameter(c.0.as_ptr(), param, value) };
            // SAFETY: a pure function.
            assert_eq!(unsafe { sys::ZSTD_isError(r) }, 0);
        }
        if let Some(n) = pledged {
            // SAFETY: a valid context.
            let r = unsafe { sys::ZSTD_CCtx_setPledgedSrcSize(c.0.as_ptr(), n) };
            // SAFETY: a pure function.
            assert_eq!(unsafe { sys::ZSTD_isError(r) }, 0);
        }
        c
    }

    /// `ZSTD_compressStream2`: (read, written, nothing left to flush).
    fn compress(&mut self, src: &[u8], dst: &mut [u8], op: EndOp) -> (usize, usize, bool) {
        self.try_compress(src, dst, op)
            .unwrap_or_else(|e| panic!("libzstd: error {e}"))
    }

    /// `ZSTD_compressStream2`, or its error code (`ZSTD_getErrorCode`).
    fn try_compress(
        &mut self,
        src: &[u8],
        dst: &mut [u8],
        op: EndOp,
    ) -> Result<(usize, usize, bool), u32> {
        use zstd::zstd_safe::zstd_sys as sys;
        let mut input = sys::ZSTD_inBuffer {
            src: src.as_ptr().cast(),
            size: src.len(),
            pos: 0,
        };
        let mut output = sys::ZSTD_outBuffer {
            dst: dst.as_mut_ptr().cast(),
            size: dst.len(),
            pos: 0,
        };
        // SAFETY: a valid context; libzstd reads `src` and writes at most
        // `dst.len()` bytes into `dst` during the call.
        let r = unsafe {
            sys::ZSTD_compressStream2(self.0.as_ptr(), &mut output, &mut input, directive(op))
        };
        // SAFETY: a pure function.
        if unsafe { sys::ZSTD_isError(r) } != 0 {
            // SAFETY: a pure function.
            return Err(unsafe { sys::ZSTD_getErrorCode(r) } as u32);
        }
        Ok((input.pos, output.pos, r == 0))
    }
}

#[allow(unsafe_code)]
impl Drop for RawCCtx {
    fn drop(&mut self) {
        // SAFETY: created by libzstd, freed once (it waits for its workers).
        unsafe { zstd::zstd_safe::zstd_sys::ZSTD_freeCCtx(self.0.as_ptr()) };
    }
}

/// Input given while the end of a frame is being flushed belongs to the
/// next frame (libzstd 1.6.0, meta/zstd#4931): it is left untouched until
/// the frame is written out, then starts a new frame (zstd-native returned
/// `StageWrong`). Both encoders get the same calls with the same output
/// buffer sizes; the frames must match.
#[test]
fn input_during_end_flush() {
    let data = input(2 * MB, MB, 21);
    // Two whole jobs, then the next frame; or 64 KiB less, so that `End`
    // creates the last job with input in it. Its output doesn't fit in the
    // smaller buffers, so the end flush takes several calls whatever the
    // timing. (Fast workers can compress two whole jobs during the
    // `Continue` calls, which write them out: `End` is then done in one
    // call, as seen on macOS arm64.)
    for (len, workers, pledged, out_size) in [
        (MB, 2, false, 1000),
        (MB, 3, true, 20_000),
        (MB, 2, false, 1 << 20),
        (MB - 64 * KB, 2, false, 1000),
        (MB - 64 * KB, 3, true, 20_000),
    ] {
        let (a, b) = data.split_at(len);
        let p = Params::new(3, workers, 512 * KB, 0);
        let what = format!("len {len} workers {workers} pledged {pledged} out {out_size}");
        let pledge = pledged.then_some(a.len() as u64);
        let mut c = RawCCtx::new(&p, pledge);
        let mut n = StreamEncoder::new(3);
        set_native(&mut n, &p);
        n.set_pledged_src_size(pledge).unwrap();
        // libzstd gets the two frames one after the other: given `b` during
        // the end flush, 1.6.0 still adds it to the first frame when the
        // workers haven't taken its last job yet (a race on loaded
        // machines, also seen as srcSize_wrong with a pledged size).
        // zstd-native gets the overlapping calls and must write the same
        // bytes, whatever the timing.
        let want = one_after_the_other(
            &mut |src: &[u8], buf: &mut [u8], op: EndOp| c.compress(src, buf, op),
            a,
            b,
            out_size,
        );
        let (got, waiting_n) = end_then_more(
            &mut |src: &[u8], buf: &mut [u8], op: EndOp| {
                let p = n.compress(src, buf, op).unwrap();
                (p.read, p.written, p.remaining == 0)
            },
            a,
            b,
            out_size,
            &what,
        );
        if len < MB {
            assert!(waiting_n > 0, "{what}: end flush in one call");
        }
        compare(&what, &got, &want);
        let mut d = zstd_native::Decompressor::new();
        let out = d.decompress(&got).unwrap();
        assert!(out == data, "{what}: round trip");
    }
    // `Continue` with input while the end is being flushed: an error in both.
    // As above, 64 KiB less than two whole jobs: the end flush is still going
    // after `End` whatever the timing.
    let (head, b) = data.split_at(MB - 64 * KB);
    let p = Params::new(3, 2, 512 * KB, 0);
    let mut c = RawCCtx::new(&p, None);
    let mut n = StreamEncoder::new(3);
    set_native(&mut n, &p);
    let mut big = vec![0u8; 1 << 20];
    for piece in head.chunks(100_000) {
        let mut pos = 0;
        while pos < piece.len() {
            pos += c.compress(&piece[pos..], &mut big, EndOp::Continue).0;
        }
        let mut pos = 0;
        while pos < piece.len() {
            pos += n
                .compress(&piece[pos..], &mut big, EndOp::Continue)
                .unwrap()
                .read;
        }
    }
    let mut buf = vec![0u8; 100];
    assert!(!c.compress(&[], &mut buf, EndOp::End).2);
    assert!(n.compress(&[], &mut buf, EndOp::End).unwrap().remaining > 0);
    // libzstd returns stage_wrong only once the frame's last job is created
    // (`frameEnded`, zstdmt_compress.c:1886); while the workers are still
    // busy it isn't, and the call succeeds (it may even take the input into
    // the frame being ended). That depends on timing, so only the error
    // code is checked. zstd-native always rejects it (stricter on a misuse).
    if let Err(e) = c.try_compress(&b[..10], &mut buf, EndOp::Continue) {
        assert_eq!(e, 60, "stage_wrong");
    }
    assert_eq!(
        n.compress(&b[..10], &mut buf, EndOp::Continue),
        Err(zstd_native::Error::StageWrong)
    );
}

#[test]
fn abandoned_frames() {
    // a frame abandoned in the middle (reset, or an error) does not affect
    // the next one
    let data = input(4 * MB, MB, 13);
    let p = Params::new(3, 3, 512 * KB, 0);
    let mut e = StreamEncoder::new(3);
    set_native(&mut e, &p);
    let mut buf = vec![0u8; 1000];
    let pr = e
        .compress(&data[..3 * MB], &mut buf, EndOp::Continue)
        .unwrap();
    assert!(pr.read > 0);
    e.reset();
    let f = Frame::streamed(p, 2 * MB, 300_000, 0);
    let got = run_native(std::slice::from_ref(&f), &data, Dict::None, Some(&mut e));
    let want = run_c(std::slice::from_ref(&f), &data, Dict::None);
    compare("after reset", &got[0], &want[0]);
    // workers can't change in the middle of a frame
    let _ = e.compress(&data[..MB], &mut buf, EndOp::Continue).unwrap();
    assert_eq!(e.set_workers(1), Err(zstd_native::Error::StageWrong));
    // dropping it in the middle of a frame
    drop(e);
}

// libzstd's level-22 multithreaded context (round buffer of window + jobs)
// does not fit a 32-bit address space: "Allocation error : not enough
// memory". Both encoders fail there (the 32-bit version of this test below).
#[test]
fn level22_automatic_ldm() {
    // level 22 with an unknown size: 128 MiB window, LDM on by itself, the
    // default job size (512 MiB, 256 MiB on 32-bit targets since libzstd
    // 1.6.0: a 1.25 GiB round buffer there) and overlap (the whole 128 MiB
    // window)
    let data = input(1_200_000, MB, 14);
    let f = Frame::streamed(Params::new(22, 2, 0, 0), data.len(), 300_000, 0);
    check("level 22", std::slice::from_ref(&f), &data, Dict::None);
}

// On 32-bit targets, with 64 workers (the most there) the same frame fails
// in both: the round buffer (64 jobs of 256 MiB + 3 of slack, 16.75 GiB)
// doesn't fit `size_t`. libzstd 1.6.0 computes it in 64 bits and returns
// `memory_allocation` (1.5.7 wrapped around, meta/zstd#4946); zstd-native
// returns `Error::MemoryAllocation` before allocating anything.
#[cfg(target_pointer_width = "32")]
#[test]
fn level22_automatic_ldm_too_many_workers() {
    let data = input(1_200_000, MB, 14);
    let p = Params::new(22, 64, 0, 0);
    let mut out = vec![0u8; 1 << 16];

    let mut c = c_context(Dict::None);
    set_c(&mut c, &p);
    let mut ob = OutBuffer::around(&mut out[..]);
    let mut ib = InBuffer::around(&data[..300_000]);
    let r = c.compress_stream2(&mut ob, &mut ib, ZSTD_EndDirective::ZSTD_e_continue);
    let err = r.expect_err("libzstd allocates its round buffer");
    assert_eq!(
        zstd::zstd_safe::get_error_name(err),
        "Allocation error : not enough memory"
    );

    let mut e = StreamEncoder::new(3);
    set_native(&mut e, &p);
    assert_eq!(
        e.compress(&data[..300_000], &mut out, EndOp::Continue),
        Err(zstd_native::Error::MemoryAllocation)
    );
}

/// With the content checksum (`ZSTD_c_checksumFlag`), which the
/// multithreaded context computes as it takes the input and writes after
/// the last job (a single job writes its own), and without the content
/// size or dictionary ID in the header.
#[test]
fn frame_flags() {
    let data = input(5 * MB, 2 * MB, 13);
    let job = 512 * KB;
    let flags = |mut p: Params, checksum: bool, content_size: bool, dict_id: bool| {
        p.checksum = checksum;
        p.content_size = content_size;
        p.dict_id = dict_id;
        p
    };
    // one-shot: several jobs, one job (the automatic job size), single-threaded
    // (512 KiB or less); every strategy
    let levels = [-3, 1, 3, 5, 7, 12, 16, 19];
    for (i, &level) in levels.iter().enumerate() {
        let n = if level >= 16 { 1_200_000 } else { 3 * MB + 7 };
        let workers = [1, 2, 3, 4][i % 4];
        let p = flags(Params::new(level, workers, job, 0), true, i % 2 == 0, true);
        check_one_shot("checksum", &p, &data[..n], Dict::None, i % 3 == 0);
        let p = flags(Params::new(level, workers, 0, 0), true, true, true);
        check_one_shot("checksum one job", &p, &data[..n], Dict::None, false);
        check_one_shot("checksum small", &p, &data[..job], Dict::None, false);
    }
    // streaming
    let s = Frame::streamed;
    let p = |level, workers| flags(Params::new(level, workers, job, 0), true, true, true);
    let mut small_out = s(p(5, 2), 2 * MB, 65_536, 5);
    small_out.out_size = 3;
    let mut pledged = s(
        flags(Params::new(3, 3, job, 0), true, false, true),
        2 * MB,
        100_000,
        3,
    );
    pledged.pledged = Some(2 * MB as u64);
    let frames = [
        s(p(3, 2), 3 * MB, 100_000, 0),
        s(p(1, 3), 2 * MB, 7_777, 40),
        s(p(6, 2), 2 * MB + 5, 300_001, 2),
        s(p(12, 4), 1_500_000, 1 << 20, 1),
        // one job (the automatic job size)
        s(
            flags(Params::new(3, 2, 0, 0), true, true, true),
            3 * MB,
            MB,
            0,
        ),
        // input ending exactly at job boundaries: a last empty block
        s(p(4, 2), 3 * job, job, 0),
        s(p(4, 2), 2 * job, 2 * job, 0),
        // a flush right before the end
        s(p(4, 2), 2 * job, job, 2),
        small_out,
        pledged,
        // empty frames, and tiny ones
        s(p(3, 2), 0, 1, 0),
        s(p(3, 2), 5, 1, 0),
    ];
    for f in &frames {
        let n = f.total();
        check(
            "checksum streaming",
            std::slice::from_ref(f),
            &data[..n],
            Dict::None,
        );
    }
    // several frames on one context, the flag switched
    let mut fr = Vec::new();
    for k in 0..5 {
        let n = [2 * MB, 100, 3 * job, 0, MB + 1][k];
        fr.push(s(
            flags(Params::new(3, 2, job, 0), k % 2 == 0, k != 2, true),
            n,
            200_000,
            3,
        ));
    }
    check("checksum frames", &fr, &data, Dict::None);
    // dictionaries, without their IDs
    let d = trained(32 * KB);
    for (i, level) in [1, 4, 16].into_iter().enumerate() {
        let n = if level >= 16 { 1_100_000 } else { 2 * MB };
        let dict = if i % 2 == 0 {
            Dict::Loaded(&d)
        } else {
            Dict::Prepared(&d, level)
        };
        for dict_id in [true, false] {
            let p = flags(Params::new(level, 2, job, 0), true, true, dict_id);
            check_one_shot("checksum dict", &p, &data[..n], dict, false);
            let f = Frame::streamed(p, n, 150_000, 4);
            check("checksum dict", std::slice::from_ref(&f), &data[..n], dict);
        }
    }
    // long distance matching (the serial step)
    for (level, workers) in [(3, 2), (16, 3)] {
        let mut p = flags(Params::new(level, workers, job, 0), true, true, true);
        p.window_log = 20;
        p.ldm = true;
        let n = if level >= 16 { 2 * MB } else { 5 * MB };
        let f = Frame::streamed(p, n, 400_000, 0);
        check(
            "checksum ldm",
            std::slice::from_ref(&f),
            &data[..n],
            Dict::None,
        );
    }
    // the io::Write encoder
    let mut want = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
    want.multithread(3).unwrap();
    want.include_checksum(true).unwrap();
    let mut got = zstd_native::Encoder::new(Vec::new(), 3);
    got.set_workers(3).unwrap();
    got.set_checksum(true).unwrap();
    for (k, piece) in data.chunks(100_000).enumerate() {
        want.write_all(piece).unwrap();
        got.write_all(piece).unwrap();
        if k % 13 == 5 {
            want.flush().unwrap();
            got.flush().unwrap();
        }
    }
    let want = want.finish().unwrap();
    let got = got.finish().unwrap();
    compare("Encoder checksum", &got, &want);
    assert!(zstd_native::decompress(&got).unwrap() == data);
}
