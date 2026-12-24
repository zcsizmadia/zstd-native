//! Compression with advanced parameters (`ZSTD_c_strategy`, `windowLog`,
//! `hashLog`, `chainLog`, `searchLog`, `minMatch`, `targetLength`,
//! `literalCompressionMode`) set on top of a level must produce exactly
//! libzstd's bytes: random parameter sets over the whole valid range
//! (`ZSTD_NATIVE_CPARAMS_ITERS` of them, 120 by default; others with
//! `ZSTD_NATIVE_CPARAMS_SEED`), each on one-shot frames of several sizes on
//! a reused context, streaming, a loaded and a prepared dictionary and, for
//! large inputs, multithreading. The setters must also accept and reject
//! exactly the values libzstd does.

use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer, ParamSwitch};
use zstd_bench::{Rng, log_corpus, numeric_corpus, random_corpus, source_corpus};
use zstd_native::{
    Compressor, Dictionary, EncoderDictionary, EndOp, LiteralCompression, LongDistanceMatching,
    Strategy, StreamEncoder,
};

/// One random parameter set (0: the level's).
#[derive(Clone, Copy, Debug)]
struct Params {
    level: i32,
    strategy: u32,
    wlog: u32,
    hlog: u32,
    clog: u32,
    slog: u32,
    mml: u32,
    tlen: u32,
    lit: LiteralCompression,
}

const STRATEGIES: [Strategy; 9] = [
    Strategy::Fast,
    Strategy::DFast,
    Strategy::Greedy,
    Strategy::Lazy,
    Strategy::Lazy2,
    Strategy::BtLazy2,
    Strategy::BtOpt,
    Strategy::BtUltra,
    Strategy::BtUltra2,
];

const C_STRATEGIES: [zstd::zstd_safe::Strategy; 9] = {
    use zstd::zstd_safe::Strategy as S;
    [
        S::ZSTD_fast,
        S::ZSTD_dfast,
        S::ZSTD_greedy,
        S::ZSTD_lazy,
        S::ZSTD_lazy2,
        S::ZSTD_btlazy2,
        S::ZSTD_btopt,
        S::ZSTD_btultra,
        S::ZSTD_btultra2,
    ]
};

impl Params {
    fn random(r: &mut Rng) -> Self {
        // each parameter is left at the level's a third of the time
        let mut pick = |lo: u32, hi: u32| {
            if r.below(3) == 0 {
                0
            } else {
                lo + r.below(u64::from(hi - lo + 1)) as u32
            }
        };
        let strategy = pick(1, 9);
        let wlog = pick(10, 27);
        let hlog = pick(6, 24);
        let clog = pick(6, 24);
        let slog = pick(1, 10);
        let mml = pick(3, 7);
        let tlen = match r.below(6) {
            0 | 1 => 0,
            2 => 1 + r.below(8) as u32,
            3 => 1 + r.below(300) as u32,
            4 => [999, 4096, 131_072][r.below(3) as usize],
            _ => 1 + r.below(64) as u32,
        };
        let lit = [
            LiteralCompression::Auto,
            LiteralCompression::Enabled,
            LiteralCompression::Disabled,
        ][r.below(3) as usize];
        // negative levels (fast with a target length), 0 (the default level)
        let level = -10 + r.below(33) as i32;
        Params {
            level,
            strategy,
            wlog,
            hlog,
            clog,
            slog,
            mml,
            tlen,
            lit,
        }
    }

    /// The optimal parsers (or a level that selects one) are slow: smaller
    /// inputs.
    fn slow(&self) -> bool {
        self.strategy >= 6 || self.strategy == 0 && self.level >= 13
    }

    fn c_list(&self) -> Vec<CParameter> {
        let mut v = vec![CParameter::CompressionLevel(self.level)];
        if self.strategy != 0 {
            v.push(CParameter::Strategy(
                C_STRATEGIES[self.strategy as usize - 1],
            ));
        }
        for (x, p) in [
            (self.wlog, CParameter::WindowLog as fn(u32) -> CParameter),
            (self.hlog, CParameter::HashLog),
            (self.clog, CParameter::ChainLog),
            (self.slog, CParameter::SearchLog),
            (self.mml, CParameter::MinMatch),
            (self.tlen, CParameter::TargetLength),
        ] {
            if x != 0 {
                v.push(p(x));
            }
        }
        v.push(CParameter::LiteralCompressionMode(match self.lit {
            LiteralCompression::Auto => ParamSwitch::Auto,
            LiteralCompression::Enabled => ParamSwitch::Enable,
            LiteralCompression::Disabled => ParamSwitch::Disable,
            other => unreachable!("{other:?}"),
        }));
        v
    }

    fn c_cctx(&self) -> CCtx<'static> {
        let mut c = CCtx::create();
        for p in self.c_list() {
            c.set_parameter(p).unwrap();
        }
        c
    }

    fn c_bulk(&self, c: &mut zstd::bulk::Compressor<'_>) {
        for p in self.c_list() {
            c.set_parameter(p).unwrap();
        }
    }

    fn native(&self, c: &mut Compressor) {
        c.set_level(self.level);
        c.set_strategy(self.strategy());
        c.set_window_log(self.wlog).unwrap();
        c.set_hash_log(self.hlog).unwrap();
        c.set_chain_log(self.clog).unwrap();
        c.set_search_log(self.slog).unwrap();
        c.set_min_match(self.mml).unwrap();
        c.set_target_length(self.tlen).unwrap();
        c.set_literal_compression(self.lit);
    }

    fn native_stream(&self, e: &mut StreamEncoder) {
        e.set_level(self.level);
        e.set_strategy(self.strategy()).unwrap();
        e.set_window_log(self.wlog).unwrap();
        e.set_hash_log(self.hlog).unwrap();
        e.set_chain_log(self.clog).unwrap();
        e.set_search_log(self.slog).unwrap();
        e.set_min_match(self.mml).unwrap();
        e.set_target_length(self.tlen).unwrap();
        e.set_literal_compression(self.lit).unwrap();
    }

    fn strategy(&self) -> Option<Strategy> {
        (self.strategy != 0).then(|| STRATEGIES[self.strategy as usize - 1])
    }
}

/// `ZSTD_NATIVE_CPARAMS_SEED` (0 by default) picks other parameter sets.
fn seed(n: u64) -> u64 {
    let s: u64 = std::env::var("ZSTD_NATIVE_CPARAMS_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    n + s * 1000
}

fn iters() -> u64 {
    std::env::var("ZSTD_NATIVE_CPARAMS_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120)
}

/// Mixed text, logs, numbers and noise.
fn input(n: usize, seed: u64) -> Vec<u8> {
    let src = source_corpus();
    let log = log_corpus(4 << 20);
    let mut r = Rng::new(seed);
    let mut v = Vec::with_capacity(n + 4096);
    while v.len() < n {
        let len = 50 + r.below(3000) as usize;
        match r.below(10) {
            0..=4 => {
                let at = r.below((src.len() - len) as u64) as usize;
                v.extend_from_slice(&src[at..at + len]);
            }
            5..=7 => {
                let at = r.below((log.len() - len) as u64) as usize;
                v.extend_from_slice(&log[at..at + len]);
            }
            8 => v.extend_from_slice(&numeric_corpus(len)),
            _ => v.extend_from_slice(&random_corpus(len.min(200))),
        }
    }
    v.truncate(n);
    v
}

fn first_diff(got: &[u8], want: &[u8]) -> usize {
    got.iter()
        .zip(want)
        .position(|(a, b)| a != b)
        .unwrap_or(got.len().min(want.len()))
}

#[track_caller]
fn compare(what: &str, got: &[u8], want: &[u8]) {
    if got != want {
        panic!(
            "{what}: output differs from libzstd at byte {} (sizes {} vs {})",
            first_diff(got, want),
            got.len(),
            want.len()
        );
    }
}

#[track_caller]
fn round_trip(what: &str, compressed: &[u8], dict: Option<&[u8]>, data: &[u8]) {
    let out = match dict {
        Some(d) => zstd_native::Decompressor::with_dictionary(Dictionary::new(d).unwrap())
            .decompress(compressed),
        None => zstd_native::decompress(compressed),
    };
    assert!(out.unwrap() == data, "{what}: round trip");
}

const SIZES: &[usize] = &[0, 1, 9, 300, 5000, 40_000, 131_073, 400_000];

fn sizes(p: &Params) -> impl Iterator<Item = usize> + '_ {
    SIZES
        .iter()
        .copied()
        .filter(move |&n| !p.slow() || n <= 131_073)
}

#[test]
fn one_shot_reused() {
    let data = input(400_000, 1);
    let mut r = Rng::new(seed(2));
    for i in 0..iters() {
        let p = Params::random(&mut r);
        let mut c = zstd::bulk::Compressor::new(0).unwrap();
        p.c_bulk(&mut c);
        let mut n = Compressor::new(0);
        p.native(&mut n);
        // sizes up, then down, on one context
        let s: Vec<usize> = sizes(&p).collect();
        for &len in s.iter().chain(s.iter().rev()) {
            let at = (i as usize * 7919) % (data.len() - len + 1);
            let src = &data[at..at + len];
            let what = format!("#{i} {p:?} n={len}");
            let want = c.compress(src).unwrap();
            let got = n.compress(src).unwrap_or_else(|e| panic!("{what}: {e}"));
            compare(&what, &got, &want);
            round_trip(&what, &got, None, src);
            // into a slice, too
            let mut buf = vec![0u8; zstd_native::compress_bound(len)];
            let k = n.compress_to_slice(src, &mut buf).unwrap();
            let want = c.compress(src).unwrap();
            compare(&format!("{what} slice"), &buf[..k], &want);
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

/// Feeds `data` in `chunk` pieces (a flush every `flush_every`, 0: never),
/// then an `End` without input, to both encoders.
fn stream_both(
    c: &mut CCtx<'_>,
    n: &mut StreamEncoder,
    data: &[u8],
    chunk: usize,
    flush_every: usize,
) -> (Vec<u8>, Vec<u8>) {
    let mut ops = Vec::new();
    for (k, piece) in data.chunks(chunk.max(1)).enumerate() {
        let flush = flush_every != 0 && (k + 1) % flush_every == 0;
        ops.push((piece, if flush { EndOp::Flush } else { EndOp::Continue }));
    }
    ops.push((&[][..], EndOp::End));
    let (mut want, mut got) = (Vec::new(), Vec::new());
    let mut buf = vec![0u8; 1 << 17];
    for (piece, op) in ops {
        let mut input = InBuffer::around(piece);
        loop {
            let mut output = OutBuffer::around(&mut buf[..]);
            let remaining = c
                .compress_stream2(&mut output, &mut input, directive(op))
                .unwrap_or_else(|e| panic!("libzstd: {}", zstd::zstd_safe::get_error_name(e)));
            let k = output.pos();
            want.extend_from_slice(&buf[..k]);
            if input.pos() == piece.len() && (op == EndOp::Continue || remaining == 0) {
                break;
            }
        }
        let mut piece = piece;
        loop {
            let p = n
                .compress(piece, &mut buf, op)
                .unwrap_or_else(|e| panic!("zstd-native: {e}"));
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
fn streaming() {
    let data = input(400_000, 3);
    let mut r = Rng::new(seed(4));
    for i in 0..iters() {
        let p = Params::random(&mut r);
        let mut c = p.c_cctx();
        let mut n = StreamEncoder::new(0);
        p.native_stream(&mut n);
        let len = if p.slow() { 100_000 } else { 400_000 };
        let src = &data[..len];
        let chunk = [1000, 7000, 65_536, 200_000][r.below(4) as usize];
        let flush_every = [0, 0, 3][r.below(3) as usize];
        // twice: the second frame on a reused context, the size pledged
        for frame in 0..2 {
            let what = format!("#{i} {p:?} chunk {chunk} flush {flush_every} frame {frame}");
            if frame == 1 {
                c.set_pledged_src_size(Some(len as u64)).unwrap();
                n.set_pledged_src_size(Some(len as u64)).unwrap();
            }
            let (got, want) = stream_both(&mut c, &mut n, src, chunk, flush_every);
            compare(&what, &got, &want);
            round_trip(&what, &got, None, src);
        }
    }
}

/// A ZDICT-trained dictionary from pieces of the corpus.
fn trained(size: usize) -> Vec<u8> {
    let data = input(2 << 20, 9);
    let mut r = Rng::new(10);
    let samples: Vec<&[u8]> = (0..2000)
        .map(|_| {
            let len = 200 + r.below(2000) as usize;
            let at = r.below((data.len() - len) as u64) as usize;
            &data[at..at + len]
        })
        .collect();
    zstd::dict::from_samples(&samples, size).expect("ZDICT")
}

#[test]
fn dictionaries() {
    let data = input(400_000, 5);
    let dicts = [trained(16 << 10), data[200_000..260_000].to_vec()];
    let mut r = Rng::new(seed(6));
    for i in 0..iters() {
        let p = Params::random(&mut r);
        let dict = &dicts[r.below(2) as usize];
        // loaded: the local dictionary takes the parameters
        let mut c = zstd::bulk::Compressor::with_dictionary(p.level, dict).unwrap();
        p.c_bulk(&mut c);
        let mut n = Compressor::with_dictionary(p.level, dict).unwrap();
        p.native(&mut n);
        // prepared: the dictionary's own parameters may win
        let cdict = zstd::dict::EncoderDictionary::copy(dict, p.level);
        let mut cp = zstd::bulk::Compressor::with_prepared_dictionary(&cdict).unwrap();
        p.c_bulk(&mut cp);
        let edict = EncoderDictionary::new(dict, p.level).unwrap();
        let mut np = Compressor::with_prepared_dictionary(&edict);
        p.native(&mut np);
        for len in sizes(&p) {
            let at = (i as usize * 104_729) % (data.len() - len + 1);
            let src = &data[at..at + len];
            let what = format!("#{i} {p:?} dict {} n={len}", dict.len());
            let want = c.compress(src).unwrap();
            let got = n.compress(src).unwrap_or_else(|e| panic!("{what}: {e}"));
            compare(&format!("{what} loaded"), &got, &want);
            round_trip(&what, &got, Some(dict), src);
            let want = cp.compress(src).unwrap();
            let got = np.compress(src).unwrap_or_else(|e| panic!("{what}: {e}"));
            compare(&format!("{what} prepared"), &got, &want);
            round_trip(&what, &got, Some(dict), src);
        }
    }
}

#[test]
fn multithreaded() {
    let data = input(3 << 20, 7);
    let mut r = Rng::new(seed(8));
    for i in 0..iters().div_ceil(4) {
        let mut p = Params::random(&mut r);
        if p.slow() {
            p.strategy = 1 + r.below(5) as u32;
        }
        let workers = 1 + r.below(4) as u32;
        let mut c = zstd::bulk::Compressor::new(0).unwrap();
        p.c_bulk(&mut c);
        c.set_parameter(CParameter::NbWorkers(workers)).unwrap();
        let mut n = Compressor::new(0);
        p.native(&mut n);
        n.set_workers(workers);
        let what = format!("#{i} {p:?} workers {workers}");
        let want = c.compress(&data).unwrap();
        let got = n.compress(&data).unwrap_or_else(|e| panic!("{what}: {e}"));
        compare(&what, &got, &want);
        round_trip(&what, &got, None, &data);
    }
}

/// Each setter accepts exactly the values libzstd's `ZSTD_CCtx_setParameter`
/// does.
#[test]
fn bounds() {
    type Set = fn(&mut Compressor, u32) -> Result<(), zstd_native::Error>;
    type CSet = fn(u32) -> CParameter;
    let cases: [(&str, CSet, Set); 6] = [
        ("windowLog", CParameter::WindowLog, |c, v| {
            c.set_window_log(v)
        }),
        ("hashLog", CParameter::HashLog, |c, v| c.set_hash_log(v)),
        ("chainLog", CParameter::ChainLog, |c, v| c.set_chain_log(v)),
        ("searchLog", CParameter::SearchLog, |c, v| {
            c.set_search_log(v)
        }),
        ("minMatch", CParameter::MinMatch, |c, v| c.set_min_match(v)),
        ("targetLength", CParameter::TargetLength, |c, v| {
            c.set_target_length(v)
        }),
    ];
    let values: Vec<u32> = (0..=40)
        .chain([63, 64, 1000, 131_071, 131_072, 131_073, 1 << 20, u32::MAX])
        .collect();
    for (name, cp, set) in cases {
        for &v in &values {
            let want = CCtx::create().set_parameter(cp(v)).is_ok();
            let mut n = Compressor::new(3);
            let got = set(&mut n, v);
            assert_eq!(got.is_ok(), want, "{name} {v}: {got:?}");
            if let Err(e) = got {
                assert_eq!(e, zstd_native::Error::ParameterOutOfBound);
            }
            let mut s = StreamEncoder::new(3);
            let got = match name {
                "windowLog" => s.set_window_log(v),
                "hashLog" => s.set_hash_log(v),
                "chainLog" => s.set_chain_log(v),
                "searchLog" => s.set_search_log(v),
                "minMatch" => s.set_min_match(v),
                _ => s.set_target_length(v),
            };
            assert_eq!(got.is_ok(), want, "stream {name} {v}: {got:?}");
        }
    }
}

/// The stream encoder refuses parameter changes in the middle of a frame,
/// and takes them from the next one.
#[test]
fn stream_stage() {
    let mut e = StreamEncoder::new(3);
    let mut out = vec![0u8; 1 << 16];
    e.compress(b"some input", &mut out, EndOp::Continue)
        .unwrap();
    let wrong = Err(zstd_native::Error::StageWrong);
    assert_eq!(e.set_window_log(20), wrong);
    assert_eq!(e.set_hash_log(20), wrong);
    assert_eq!(e.set_strategy(Some(Strategy::Lazy)), wrong);
    assert_eq!(e.set_job_size(1 << 20), wrong);
    assert_eq!(e.set_overlap_log(3), wrong);
    assert_eq!(
        e.set_long_distance_matching(LongDistanceMatching::Enabled),
        wrong
    );
    assert_eq!(
        e.set_literal_compression(LiteralCompression::Enabled),
        wrong
    );
    let p = e.compress(&[], &mut out, EndOp::End).unwrap();
    assert_eq!(p.remaining, 0);
    e.set_window_log(20).unwrap();
    e.set_literal_compression(LiteralCompression::Disabled)
        .unwrap();
}
