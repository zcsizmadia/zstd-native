//! Dictionary training must give exactly libzstd's dictionaries
//! (`ZDICT_trainFromBuffer`, `ZDICT_optimizeTrainFromBuffer_fastCover`,
//! `ZDICT_trainFromBuffer_fastCover`, `ZDICT_finalizeDictionary`), and fail
//! where it fails.

// The FastCOVER functions aren't in the safe wrapper (test code only).
#![allow(unsafe_code)]

use zstd::zstd_safe::zstd_sys::{self, ZDICT_fastCover_params_t, ZDICT_params_t};
use zstd_bench::{Rng, log_corpus, numeric_corpus, random_corpus, source_corpus};
use zstd_native::{Dictionary, DictionaryTrainer, Error, train_dictionary};

/// The parameters of a [`DictionaryTrainer`]; the defaults are its.
#[derive(Clone, Copy, Debug)]
struct P {
    max: usize,
    k: u32,
    d: u32,
    steps: u32,
    f: u32,
    accel: u32,
    split: f64,
    level: i32,
    id: u32,
}

const DEFAULT: P = P {
    max: 8 << 10,
    k: 0,
    d: 8,
    steps: 4,
    f: 0,
    accel: 0,
    split: 0.75,
    level: 3,
    id: 0,
};

impl P {
    fn trainer(&self) -> DictionaryTrainer {
        let mut t = DictionaryTrainer::new(self.max);
        t.set_level(self.level);
        t.set_dictionary_id(self.id);
        t.set_segment_size(self.k);
        t.set_dmer_size(self.d).unwrap();
        t.set_steps(self.steps);
        t.set_frequency_log(self.f).unwrap();
        t.set_acceleration(self.accel).unwrap();
        t.set_split_point(self.split).unwrap();
        t
    }

    fn z(&self) -> ZDICT_params_t {
        ZDICT_params_t {
            compressionLevel: self.level,
            notificationLevel: 0,
            dictID: self.id,
        }
    }

    fn c(&self) -> ZDICT_fastCover_params_t {
        ZDICT_fastCover_params_t {
            k: self.k,
            d: self.d,
            f: self.f,
            steps: self.steps,
            nbThreads: 1,
            splitPoint: self.split,
            accel: self.accel,
            shrinkDict: 0,
            shrinkDictMaxRegression: 0,
            zParams: self.z(),
        }
    }
}

/// Samples as libzstd takes them: one buffer and sizes.
#[derive(Clone)]
struct Samples(Vec<u8>, Vec<usize>);

impl Samples {
    fn slices(&self) -> Vec<&[u8]> {
        let mut rest = &self.0[..];
        self.1
            .iter()
            .map(|&n| {
                let (a, b) = rest.split_at(n);
                rest = b;
                a
            })
            .collect()
    }
}

/// The dictionary a ZDICT function wrote, or `None` for an error.
fn c_result(max: usize, f: impl FnOnce(*mut core::ffi::c_void) -> usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; max];
    let n = f(out.as_mut_ptr().cast());
    // SAFETY: no precondition.
    if unsafe { zstd_sys::ZDICT_isError(n) } != 0 {
        return None;
    }
    out.truncate(n);
    Some(out)
}

fn c_optimize(p: &P, s: &Samples) -> Option<Vec<u8>> {
    let mut c = p.c();
    // SAFETY: valid buffers of the lengths given.
    c_result(p.max, |out| unsafe {
        zstd_sys::ZDICT_optimizeTrainFromBuffer_fastCover(
            out,
            p.max,
            s.0.as_ptr().cast(),
            s.1.as_ptr(),
            s.1.len() as u32,
            &mut c,
        )
    })
}

fn c_train_fast_cover(p: &P, s: &Samples) -> Option<Vec<u8>> {
    // SAFETY: valid buffers of the lengths given.
    c_result(p.max, |out| unsafe {
        zstd_sys::ZDICT_trainFromBuffer_fastCover(
            out,
            p.max,
            s.0.as_ptr().cast(),
            s.1.as_ptr(),
            s.1.len() as u32,
            p.c(),
        )
    })
}

fn c_finalize(p: &P, content: &[u8], s: &Samples) -> Option<Vec<u8>> {
    // SAFETY: valid buffers of the lengths given.
    c_result(p.max, |out| unsafe {
        zstd_sys::ZDICT_finalizeDictionary(
            out,
            p.max,
            content.as_ptr().cast(),
            content.len(),
            s.0.as_ptr().cast(),
            s.1.as_ptr(),
            s.1.len() as u32,
            p.z(),
        )
    })
}

#[track_caller]
fn same(what: &str, p: &P, n: &Result<Vec<u8>, Error>, c: &Option<Vec<u8>>) {
    let ok = match (n, c) {
        (Ok(n), Some(c)) => n == c,
        (Err(_), None) => true,
        _ => false,
    };
    assert!(
        ok,
        "{what} {p:?}: native {:?}, libzstd {:?} bytes",
        n.as_ref().map(Vec::len),
        c.as_ref().map(Vec::len)
    );
}

/// Trains with both, and checks that the dictionary works.
#[track_caller]
fn check(what: &str, p: &P, s: &Samples) -> Result<Vec<u8>, Error> {
    let n = p.trainer().train_concatenated(&s.0, &s.1);
    same(what, p, &n, &c_optimize(p, s));
    if let Ok(d) = &n {
        assert!(d.len() <= p.max);
        assert!(Dictionary::new(d).is_ok());
        assert!(zstd_native::EncoderDictionary::new(d, p.level).is_ok());
    }
    n
}

/// `n` pieces of `min..max` bytes of `data`.
fn pieces(data: &[u8], n: usize, min: usize, max: usize, seed: u64) -> Samples {
    let mut r = Rng::new(seed);
    let mut s = Samples(vec![], vec![]);
    for _ in 0..n {
        let len = min + r.below((max - min + 1) as u64) as usize;
        let at = r.below((data.len() - len + 1) as u64) as usize;
        s.0.extend(&data[at..at + len]);
        s.1.push(len);
    }
    s
}

fn corpora() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("source", source_corpus()),
        ("log", log_corpus(1 << 20)),
        ("numeric", numeric_corpus(1 << 20)),
        ("random", random_corpus(1 << 18)),
        ("zeros", vec![0; 1 << 18]),
    ]
}

#[test]
fn default_parameters() {
    for (name, data) in corpora() {
        for (n, min, max) in [(400, 100, 2000), (3000, 20, 200), (40, 5000, 30_000)] {
            let s = pieces(&data, n, min, max, 1);
            for size in [256, 1000, 8 << 10, 110 << 10] {
                let p = P {
                    max: size,
                    ..DEFAULT
                };
                let d = check(name, &p, &s);
                assert_eq!(d, train_dictionary(&s.slices(), size));
                let c = zstd::dict::from_continuous(&s.0, &s.1, size).ok();
                same(name, &p, &d, &c);
            }
        }
    }
}

#[test]
fn every_parameter() {
    let s = pieces(&source_corpus(), 300, 50, 3000, 2);
    for p in [
        P { d: 6, ..DEFAULT },
        P { d: 0, ..DEFAULT },
        P {
            steps: 1,
            ..DEFAULT
        },
        P {
            steps: 13,
            d: 0,
            ..DEFAULT
        },
        P {
            steps: 0,
            f: 16,
            ..DEFAULT
        },
        P { f: 1, ..DEFAULT },
        P { f: 12, ..DEFAULT },
        P { f: 23, ..DEFAULT },
        P {
            split: 1.0,
            ..DEFAULT
        },
        P {
            split: 0.3,
            ..DEFAULT
        },
        P {
            split: 0.99,
            ..DEFAULT
        },
        P {
            id: 1234,
            ..DEFAULT
        },
        P {
            id: u32::MAX,
            ..DEFAULT
        },
        P { k: 8, ..DEFAULT },
        P {
            k: 200,
            d: 0,
            ..DEFAULT
        },
        P {
            k: 8 << 10,
            ..DEFAULT
        },
        P {
            k: 70_000,
            max: 100_000,
            ..DEFAULT
        },
    ] {
        assert!(check("source", &p, &s).is_ok());
    }
    for accel in 1..=10 {
        check("source", &P { accel, ..DEFAULT }, &s).unwrap();
    }
}

#[test]
fn every_level() {
    let s = pieces(&log_corpus(1 << 20), 200, 50, 4000, 3);
    // samples of over 128 KiB, and over the dictionary's window
    let big = pieces(&source_corpus(), 12, 1000, 200_000, 4);
    for level in [-100, -5, -1].into_iter().chain(0..=22) {
        let p = P {
            level,
            f: 16,
            steps: 2,
            ..DEFAULT
        };
        check("log", &p, &s).unwrap();
        if level % 4 == 0 {
            check("big", &P { max: 50_000, ..p }, &big).unwrap();
        }
    }
}

/// One segment and dmer size and all the samples:
/// `ZDICT_trainFromBuffer_fastCover`.
#[test]
fn single_dictionary() {
    let s = pieces(&source_corpus(), 300, 50, 3000, 5);
    for k in [8, 50, 333, 2000] {
        for (d, accel) in [(6, 1), (8, 1), (8, 7)] {
            let p = P {
                k,
                d,
                accel,
                split: 1.0,
                ..DEFAULT
            };
            let n = check("source", &p, &s);
            assert!(n.is_ok());
            same("source", &p, &n, &c_train_fast_cover(&p, &s));
        }
    }
}

#[test]
fn finalize() {
    let src = source_corpus();
    let s = pieces(&src, 200, 0, 3000, 6);
    let none = Samples(vec![], vec![]);
    // content that is itself a dictionary: taken as is
    let nested = train_dictionary(&s.slices(), 2000).unwrap();
    let contents: Vec<&[u8]> = vec![
        b"",
        b"1234567",
        b"12345678",
        &src[..1000],
        &src[..8000],
        &src[..200_000],
        &nested,
    ];
    let mut failed = 0;
    for content in contents {
        for max in [255, 256, 1000, content.len(), content.len() + 100, 1 << 20] {
            for level in [-3, 1, 3, 9, 19] {
                for s in [&s, &none] {
                    let p = P {
                        max,
                        level,
                        ..DEFAULT
                    };
                    let n = p.trainer().finalize(content, &s.slices());
                    same("finalize", &p, &n, &c_finalize(&p, content, s));
                    failed += usize::from(n.is_err());
                }
            }
        }
    }
    assert!(failed > 0);
}

/// A dmer more than 65,535 times in a segment: libzstd's 16-bit counter
/// wraps, which counts it again.
#[test]
fn repeated_dmer_wraps() {
    let mut data = vec![0u8; 600_000];
    let text = log_corpus(200_000);
    data[100_000..160_000].copy_from_slice(&text[..60_000]);
    data[400_000..440_000].copy_from_slice(&text[60_000..100_000]);
    let s = Samples(data, vec![60_000; 10]);
    for k in [65_542, 65_543, 65_544, 70_000, 140_000, 200_000] {
        for split in [0.75, 1.0] {
            for d in [6, 8] {
                let p = P {
                    k,
                    d,
                    split,
                    max: 200_000,
                    f: 12,
                    ..DEFAULT
                };
                assert!(check("zeros", &p, &s).is_ok());
            }
        }
    }
}

/// Few, empty and tiny samples, and other edges of what works.
#[test]
fn edges() {
    let log = log_corpus(1 << 16);
    let mut works = 0;
    for n in [0, 1, 4, 5, 6, 7, 8, 20] {
        for size in [0, 1, 7, 8, 9, 40, 1000] {
            let s = pieces(&log, n, size, size, 7);
            for p in [
                P { f: 10, ..DEFAULT },
                P {
                    f: 10,
                    max: 256,
                    split: 1.0,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    max: 255,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    max: 300,
                    k: 300,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    max: 300,
                    k: 301,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    k: 7,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    k: 7,
                    d: 6,
                    ..DEFAULT
                },
                P {
                    f: 10,
                    k: 7,
                    d: 0,
                    ..DEFAULT
                },
            ] {
                works += usize::from(check("edges", &p, &s).is_ok());
            }
        }
    }
    assert!(works > 50, "{works}");

    let t = DictionaryTrainer::new(1000);
    let no: [&[u8]; 0] = [];
    assert_eq!(t.train(&no), Err(Error::SrcSizeWrong));
    assert_eq!(
        t.train_concatenated(&[0; 99], &[10; 10]),
        Err(Error::SrcSizeWrong)
    );
    assert_eq!(
        t.train_concatenated(&[0; 99], &[usize::MAX, 100]),
        Err(Error::SrcSizeWrong)
    );
    assert_eq!(
        DictionaryTrainer::new(255).train(&[&log[..100]; 10]),
        Err(Error::OutputTooSmall)
    );
    let mut t = DictionaryTrainer::new(1000);
    let bad = Err(Error::ParameterOutOfBound);
    assert_eq!(t.set_dmer_size(7), bad);
    assert_eq!(t.set_frequency_log(32), bad);
    assert_eq!(t.set_acceleration(11), bad);
    for split in [0.0, -1.0, 1.1, f64::NAN] {
        assert_eq!(t.set_split_point(split), bad);
    }
    t.set_segment_size(1001);
    assert_eq!(t.train(&[&log[..100]; 10]), Err(Error::ParameterOutOfBound));
}

/// Random samples and parameters.
#[test]
fn random_parameters() {
    let corpora = corpora();
    let mut r = Rng::new(154);
    let mut pick = |n: u64| r.below(n);
    let mut works = 0;
    for i in 0..300 {
        let (name, data) = &corpora[pick(corpora.len() as u64) as usize];
        let max_len = [20, 300, 5000][pick(3) as usize];
        let s = pieces(data, 3 + pick(100) as usize, 0, max_len, i);
        let size_range = [500, 20_000][pick(2) as usize];
        let p = P {
            max: 250 + pick(size_range) as usize,
            k: [0, pick(3000) as u32][pick(2) as usize],
            d: [0, 6, 8][pick(3) as usize],
            steps: 1 + pick(6) as u32,
            f: 1 + pick(17) as u32,
            accel: pick(11) as u32,
            split: (1 + pick(100)) as f64 / 100.0,
            level: pick(26) as i32 - 6,
            id: 0,
        };
        works += usize::from(check(name, &p, &s).is_ok());
    }
    assert!(works > 100, "{works}");
}
