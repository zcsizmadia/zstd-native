//! `set_rsyncable` and the long distance matching parameters must give
//! exactly libzstd's bytes with `ZSTD_c_rsyncable` and `ZSTD_c_ldm*`,
//! one-shot and streaming, with and without workers, and refuse the values
//! libzstd refuses.

use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer};
use zstd_bench::{Rng, log_corpus, random_corpus, source_corpus};
use zstd_native::{Compressor, EndOp, Error, LongDistanceMatching, StreamEncoder};

const MB: usize = 1 << 20;

/// Text, logs and noise with repeats from anywhere before.
fn input(n: usize, seed: u64) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(MB);
    let mut r = Rng::new(seed);
    let mut v: Vec<u8> = Vec::with_capacity(n + (1 << 16));
    while v.len() < n {
        let len = 500 + r.below(60_000) as usize;
        match r.below(10) {
            0..=4 if v.len() > len => {
                let at = r.below((v.len() - len) as u64) as usize;
                v.extend_from_within(at..at + len);
            }
            5..=7 => {
                let at = r.below((src.len() - len) as u64) as usize;
                v.extend_from_slice(&src[at..at + len]);
            }
            8 => {
                let at = r.below((log.len() - len) as u64) as usize;
                v.extend_from_slice(&log[at..at + len]);
            }
            _ => v.extend_from_slice(&random_corpus(len.min(5000))),
        }
    }
    v.truncate(n);
    v
}

#[derive(Clone, Copy, Debug, Default)]
struct Params {
    level: i32,
    window_log: u32,
    ldm: bool,
    /// `ldmHashLog`, `ldmMinMatch`, `ldmBucketSizeLog`, `ldmHashRateLog`
    tuning: [u32; 4],
    workers: u32,
    job_size: usize,
    overlap_log: u32,
    rsyncable: bool,
}

fn c_context(p: &Params) -> CCtx<'static> {
    let mut c = CCtx::create();
    for v in [
        CParameter::CompressionLevel(p.level),
        CParameter::WindowLog(p.window_log),
        CParameter::EnableLongDistanceMatching(p.ldm),
        CParameter::LdmHashLog(p.tuning[0]),
        CParameter::LdmMinMatch(p.tuning[1]),
        CParameter::LdmBucketSizeLog(p.tuning[2]),
        CParameter::LdmHashRateLog(p.tuning[3]),
        CParameter::NbWorkers(p.workers),
        CParameter::JobSize(p.job_size as u32),
        CParameter::OverlapSizeLog(p.overlap_log),
        CParameter::RSyncable(p.rsyncable),
    ] {
        c.set_parameter(v).unwrap();
    }
    c
}

fn mode(p: &Params) -> LongDistanceMatching {
    if p.ldm {
        LongDistanceMatching::Enabled
    } else {
        LongDistanceMatching::Auto
    }
}

fn compressor(p: &Params) -> Compressor {
    let mut c = Compressor::new(p.level);
    c.set_window_log(p.window_log).unwrap();
    c.set_long_distance_matching(mode(p));
    c.set_ldm_hash_log(p.tuning[0]).unwrap();
    c.set_ldm_min_match(p.tuning[1]).unwrap();
    c.set_ldm_bucket_size_log(p.tuning[2]).unwrap();
    c.set_ldm_hash_rate_log(p.tuning[3]).unwrap();
    c.set_workers(p.workers);
    c.set_job_size(p.job_size);
    c.set_overlap_log(p.overlap_log);
    c.set_rsyncable(p.rsyncable);
    c
}

fn stream_encoder(p: &Params) -> StreamEncoder {
    let mut c = StreamEncoder::new(p.level);
    c.set_window_log(p.window_log).unwrap();
    c.set_long_distance_matching(mode(p)).unwrap();
    c.set_ldm_hash_log(p.tuning[0]).unwrap();
    c.set_ldm_min_match(p.tuning[1]).unwrap();
    c.set_ldm_bucket_size_log(p.tuning[2]).unwrap();
    c.set_ldm_hash_rate_log(p.tuning[3]).unwrap();
    c.set_workers(p.workers).unwrap();
    c.set_job_size(p.job_size).unwrap();
    c.set_overlap_log(p.overlap_log).unwrap();
    c.set_rsyncable(p.rsyncable).unwrap();
    c
}

/// `data` cut at `cuts`, each piece given with its operation until it is
/// done, by `step(input, output, op) -> (read, written, remaining)`.
fn drive(
    data: &[u8],
    ops: &[(usize, EndOp)],
    mut step: impl FnMut(&[u8], &mut [u8], EndOp) -> (usize, usize, usize),
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 17];
    let mut at = 0;
    for &(n, op) in ops {
        let end = at + n;
        loop {
            let (r, w, left) = step(&data[at..end], &mut buf, op);
            at += r;
            out.extend_from_slice(&buf[..w]);
            if at == end && (op == EndOp::Continue || left == 0) {
                break;
            }
        }
    }
    assert_eq!(at, data.len());
    out
}

fn check(p: &Params, data: &[u8], ops: &[(usize, EndOp)]) {
    let mut want = Vec::with_capacity(zstd_native::compress_bound(data.len()));
    c_context(p).compress2(&mut want, data).unwrap();
    let got = compressor(p).compress(data).unwrap();
    assert!(got == want, "one-shot {p:?}, {} bytes", data.len());
    assert!(zstd_native::decompress(&got).unwrap() == data, "{p:?}");

    let mut c = c_context(p);
    let want = drive(data, ops, |i, o, op| {
        let d = match op {
            EndOp::Continue => ZSTD_EndDirective::ZSTD_e_continue,
            EndOp::Flush => ZSTD_EndDirective::ZSTD_e_flush,
            EndOp::End => ZSTD_EndDirective::ZSTD_e_end,
        };
        let mut i = InBuffer::around(i);
        let mut o = OutBuffer::around(o);
        let left = c.compress_stream2(&mut o, &mut i, d).unwrap();
        (i.pos(), o.pos(), left)
    });
    let mut e = stream_encoder(p);
    let got = drive(data, ops, |i, o, op| {
        let r = e.compress(i, o, op).unwrap();
        (r.read, r.written, r.remaining)
    });
    assert!(got == want, "streaming {p:?}, {ops:?}");
    assert!(zstd_native::decompress(&got).unwrap() == data, "{p:?}");
}

/// Random pieces up to `max` bytes, some flushed, then an empty `End` or
/// the last piece with `End`.
fn pieces(r: &mut Rng, n: usize, max: usize) -> Vec<(usize, EndOp)> {
    let mut ops = Vec::new();
    let mut left = n;
    while left > 0 {
        let k = left.min(1 + r.below(max as u64) as usize);
        left -= k;
        let op = match r.below(12) {
            0 => EndOp::Flush,
            _ if left == 0 && r.below(2) == 0 => EndOp::End,
            _ => EndOp::Continue,
        };
        ops.push((k, op));
    }
    if ops.last().is_none_or(|o| o.1 != EndOp::End) {
        ops.push((0, EndOp::End));
    }
    ops
}

/// Every parameter at its bounds and in between, alone and together.
#[test]
fn ldm_parameters() {
    let data = input(3 * MB, 1);
    let mut r = Rng::new(2);
    let mut cases: Vec<(i32, u32, [u32; 4])> = Vec::new();
    for (i, values) in [
        &[6, 10, 17, 22][..],
        &[4, 5, 31, 63, 64, 65, 500, 4096],
        &[1, 3, 8],
        // (the largest is 24 on 32-bit targets)
        &[1, 4, 9, if usize::BITS == 32 { 24 } else { 25 }],
    ]
    .iter()
    .enumerate()
    {
        for &v in *values {
            let mut t = [0; 4];
            t[i] = v;
            cases.push((3, 20, t));
        }
    }
    for _ in 0..if cfg!(debug_assertions) { 30 } else { 150 } {
        let mut pick = |max: u64, min: u32| match r.below(3) {
            0 => 0,
            _ => min + r.below(max) as u32,
        };
        let t = [pick(17, 6), pick(120, 4), pick(8, 1), pick(12, 1)];
        let level = [-5, 1, 3, 5, 7, 12, 13, 16, 19][r.below(9) as usize];
        cases.push((level, 10 + r.below(13) as u32, t));
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&(level, window_log, tuning)) = cases.get(i) else {
                        break;
                    };
                    let mut r = Rng::new(100 + i as u64);
                    let n = if level > 7 { MB } else { data.len() };
                    let at = r.below((data.len() - n + 1) as u64) as usize;
                    let p = Params {
                        level,
                        window_log,
                        ldm: true,
                        tuning,
                        workers: (i % 3 == 2) as u32 * 2,
                        ..Params::default()
                    };
                    let ops = pieces(&mut r, n, 300_000);
                    check(&p, &data[at..at + n], &ops);
                }
            });
        }
    });
}

/// Without long distance matching the parameters change nothing.
#[test]
fn ldm_parameters_without_ldm() {
    let data = input(MB, 3);
    let p = Params {
        level: 3,
        tuning: [12, 32, 2, 4],
        ..Params::default()
    };
    check(&p, &data, &[(data.len(), EndOp::End)]);
    assert!(compressor(&p).compress(&data).unwrap() == zstd_native::compress(&data, 3).unwrap());
}

#[test]
fn ldm_parameter_bounds() {
    type Set = fn(&mut Compressor, u32) -> Result<(), Error>;
    type SetC = fn(u32) -> CParameter;
    let params: [(Set, SetC); 4] = [
        (|c, v| c.set_ldm_hash_log(v), CParameter::LdmHashLog),
        (|c, v| c.set_ldm_min_match(v), CParameter::LdmMinMatch),
        (
            |c, v| c.set_ldm_bucket_size_log(v),
            CParameter::LdmBucketSizeLog,
        ),
        (
            |c, v| c.set_ldm_hash_rate_log(v),
            CParameter::LdmHashRateLog,
        ),
    ];
    for (i, (native, c)) in params.into_iter().enumerate() {
        for v in (0..40).chain([4095, 4096, 4097, 1 << 30]) {
            let got = native(&mut Compressor::new(3), v);
            let want = CCtx::create().set_parameter(c(v));
            assert_eq!(got.is_ok(), want.is_ok(), "parameter {i}, value {v}");
            if got.is_err() {
                assert_eq!(got, Err(Error::ParameterOutOfBound));
            }
        }
    }
}

#[test]
fn rsyncable() {
    let data = input(9 * MB, 4);
    let mut r = Rng::new(5);
    let all = [(data.len(), EndOp::End)];
    let mut synced = 0;
    for (level, job_size, overlap_log, window_log, ldm) in [
        (1, 512 << 10, 0, 0, false),
        (3, 512 << 10, 1, 0, false),
        (3, 700_000, 9, 20, false),
        (3, 0, 0, 0, false),
        (1, 512 << 10, 9, 22, false), // the overlap raises the job size
        (6, 1 << 20, 3, 0, false),
        (3, 512 << 10, 0, 21, true),
    ] {
        let p = Params {
            level,
            window_log,
            ldm,
            workers: 3,
            job_size,
            overlap_log,
            rsyncable: true,
            ..Params::default()
        };
        check(&p, &data, &all);
        // pieces shorter and longer than the hash's window and the least
        // job, so that jobs are full, too short or hashed across pieces
        for max in [50_000, 131_072, 2 * MB] {
            check(&p, &data, &pieces(&mut r, data.len(), max));
        }
        let head = 700_000;
        check(&p, &data[..head], &pieces(&mut r, head, 40));
        let off = Params {
            rsyncable: false,
            ..p
        };
        let on = compressor(&p).compress(&data).unwrap();
        synced += usize::from(on != compressor(&off).compress(&data).unwrap());
    }
    assert!(synced >= 6, "synchronization points in {synced} cases");
    // nothing without workers
    let p = Params {
        level: 3,
        rsyncable: true,
        ..Params::default()
    };
    check(&p, &data[..MB], &[(MB, EndOp::End)]);
}

/// A synchronization point exactly at the least job size, 128 KiB: it only
/// counts when a piece ends there, as the hash is then checked before any
/// more input is loaded (libzstd's behavior, which depends on the pieces).
#[test]
fn rsyncable_at_the_least_job_size() {
    const LEAST: usize = 1 << 17;
    let p = Params {
        level: 1,
        workers: 2,
        job_size: 512 << 10,
        rsyncable: true,
        ..Params::default()
    };
    // 32 bytes whose hash has the 19 low bits set (jobs of 512 KiB)
    let noise = random_corpus(8 * MB);
    let mask = (1u64 << 19) - 1;
    let hash = |w: &[u8]| {
        w.iter().fold(0u64, |h, &b| {
            h.wrapping_mul(0xCF1B_BCDC_B7A5_6463)
                .wrapping_add(u64::from(b) + 10)
        })
    };
    let hit = noise.windows(32).find(|w| hash(w) & mask == mask).unwrap();
    let mut data = input(2 * MB, 7);
    data[LEAST - 32..LEAST].copy_from_slice(hit);
    let rest = data.len() - LEAST;
    let end = (0, EndOp::End);
    let run = |ops: &[(usize, EndOp)]| {
        check(&p, &data, ops);
        let mut e = stream_encoder(&p);
        drive(&data, ops, |i, o, op| {
            let r = e.compress(i, o, op).unwrap();
            (r.read, r.written, r.remaining)
        })
    };
    let whole = run(&[(data.len(), EndOp::Continue), end]);
    let cut = run(&[(LEAST, EndOp::Continue), (rest, EndOp::Continue), end]);
    assert!(whole != cut, "the synchronization point wasn't used");
    for lead in [1, 31, 32, 33, 1000] {
        run(&[
            (LEAST - lead, EndOp::Continue),
            (lead, EndOp::Continue),
            (rest, EndOp::Continue),
            end,
        ]);
        run(&[(LEAST - lead, EndOp::Continue), (rest + lead, EndOp::End)]);
        run(&[(LEAST + lead, EndOp::Continue), (rest - lead, EndOp::End)]);
    }
}

/// What `rsyncable` is for: after an insertion near the start, most of the
/// compressed data is the same as before.
#[test]
fn rsyncable_resynchronizes() {
    let data = input(12 * MB, 8);
    let mut changed = data.clone();
    changed.splice(1000..1000, *b"seventeen bytes..");
    let share = |rsyncable: bool| {
        let p = Params {
            level: 1,
            workers: 2,
            job_size: 512 << 10,
            overlap_log: 1,
            rsyncable,
            ..Params::default()
        };
        let a = compressor(&p).compress(&data).unwrap();
        let b = compressor(&p).compress(&changed).unwrap();
        let same = a
            .iter()
            .rev()
            .zip(b.iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        same as f64 / a.len() as f64
    };
    assert!(share(true) > 0.5, "{}", share(true));
    assert!(share(false) < 0.1, "{}", share(false));
}

#[test]
fn setters_in_the_middle_of_a_frame() {
    let mut e = StreamEncoder::new(3);
    let mut out = [0u8; 100];
    e.compress(b"started", &mut out, EndOp::Continue).unwrap();
    assert_eq!(e.set_rsyncable(true), Err(Error::StageWrong));
    assert_eq!(e.set_ldm_hash_log(10), Err(Error::StageWrong));
    assert_eq!(e.set_ldm_min_match(10), Err(Error::StageWrong));
    assert_eq!(e.set_ldm_bucket_size_log(3), Err(Error::StageWrong));
    assert_eq!(e.set_ldm_hash_rate_log(3), Err(Error::StageWrong));
}
