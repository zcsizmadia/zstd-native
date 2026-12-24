//! Magicless frames, ignored checksums and dictionaries chosen by ID,
//! against libzstd's decoder with the same parameters, one-shot and
//! streaming.

use std::io::{Read, Write};

use zstd::zstd_safe::{
    CCtx, CParameter, DCtx, DDict, DParameter, FrameFormat, InBuffer, OutBuffer,
};
use zstd_bench::{Rng, log_corpus, random_corpus, source_corpus};
use zstd_native::{
    Compressor, Decoder, Decompressor, Dictionary, Encoder, EndOp, Error, FrameHeader,
    StreamDecoder, StreamEncoder,
};

#[derive(Clone, Copy, Default)]
struct Opts {
    magicless: bool,
    ignore_checksum: bool,
}

/// The decoders under test, with their C counterparts.
struct Decoders<'a> {
    one: Decompressor,
    stream: StreamDecoder,
    c: DCtx<'a>,
    c_stream: DCtx<'a>,
}

impl<'a> Decoders<'a> {
    fn new(o: Opts, dicts: &'a [(Dictionary, DDict<'static>)]) -> Self {
        let mut one = Decompressor::new();
        one.set_magicless(o.magicless);
        one.set_ignore_checksum(o.ignore_checksum);
        let mut stream = StreamDecoder::new();
        stream.set_magicless(o.magicless).unwrap();
        stream.set_ignore_checksum(o.ignore_checksum).unwrap();
        one.set_dictionaries(dicts.iter().map(|d| d.0.clone()));
        stream
            .set_dictionaries(dicts.iter().map(|d| d.0.clone()))
            .unwrap();
        let c = || {
            let mut c = DCtx::create();
            if o.magicless {
                c.set_parameter(DParameter::Format(FrameFormat::Magicless))
                    .unwrap();
            }
            c.set_parameter(DParameter::ForceIgnoreChecksum(o.ignore_checksum))
                .unwrap();
            c.set_parameter(DParameter::RefMultipleDDicts(true))
                .unwrap();
            for (_, d) in dicts {
                c.ref_ddict(d).unwrap();
            }
            c
        };
        Decoders {
            one,
            stream,
            c: c(),
            c_stream: c(),
        }
    }

    /// Decodes `src` with all four, and checks that they agree: whatever
    /// zstd-native accepts, libzstd accepts with the same output. With
    /// `strict` they also reject the same input.
    fn run(&mut self, what: &str, src: &[u8], max: usize, strict: bool) -> Result<Vec<u8>, Error> {
        let mut buf = vec![0u8; max];
        let got = self
            .one
            .decompress_to_slice(src, &mut buf)
            .map(|n| buf[..n].to_vec());
        let mut buf = vec![0u8; max];
        let want = self
            .c
            .decompress(&mut buf[..], src)
            .map(|n| buf[..n].to_vec());
        match (&got, &want) {
            (Ok(g), Ok(w)) => assert!(g == w, "{what}: one-shot output"),
            (Ok(_), Err(e)) => {
                panic!(
                    "{what}: only zstd-native accepts: {}",
                    zstd::zstd_safe::get_error_name(*e)
                )
            }
            (Err(e), Ok(_)) => assert!(!strict, "{what}: only libzstd accepts: {e}"),
            (Err(_), Err(_)) => {}
        }

        self.stream.reset();
        let mut out = Vec::new();
        let mut chunk = [0u8; 7001];
        let mut ip = 0;
        let streamed = loop {
            let end = src.len().min(ip + 1013);
            match self.stream.decode(&src[ip..end], &mut chunk) {
                Err(e) => break Err(e),
                Ok(p) => {
                    ip += p.read;
                    out.extend_from_slice(&chunk[..p.written]);
                    if ip == src.len() && p.written < chunk.len() {
                        break if p.at_frame_boundary {
                            Ok(out)
                        } else {
                            Err(Error::Truncated)
                        };
                    }
                }
            }
        };
        let c_streamed = self.c_stream_all(src);
        match (&streamed, &c_streamed) {
            (Ok(g), Some(w)) => assert!(g == w, "{what}: streaming output"),
            (Ok(_), None) => panic!("{what}: only zstd-native accepts (streaming)"),
            (Err(e), Some(_)) => assert!(!strict, "{what}: only libzstd streams: {e}"),
            (Err(_), None) => {}
        }
        if strict {
            assert!(got == streamed, "{what}: {got:?} {streamed:?}");
        }
        got
    }

    fn c_stream_all(&mut self, src: &[u8]) -> Option<Vec<u8>> {
        let c = &mut self.c_stream;
        c.reset(zstd::zstd_safe::ResetDirective::SessionOnly).ok()?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; 1 << 17];
        let mut input = InBuffer::around(src);
        let mut left = 0;
        loop {
            let mut o = OutBuffer::around(&mut buf[..]);
            if input.pos() == src.len() && left == 0 {
                return Some(out);
            }
            let before = input.pos();
            left = c.decompress_stream(&mut o, &mut input).ok()?;
            let n = o.pos();
            out.extend_from_slice(&buf[..n]);
            if n == 0 && input.pos() == before {
                return None; // incomplete
            }
        }
    }
}

/// Two trained dictionaries, with different IDs, and raw content.
fn dictionaries() -> Vec<Vec<u8>> {
    let (log, src) = (log_corpus(1 << 20), source_corpus());
    let a: Vec<&[u8]> = log.chunks(2000).collect();
    let b: Vec<&[u8]> = src.chunks(1500).take(1000).collect();
    vec![
        zstd::dict::from_samples(&a, 16 << 10).unwrap(),
        zstd::dict::from_samples(&b, 16 << 10).unwrap(),
        src[300_000..320_000].to_vec(),
    ]
}

fn inputs() -> Vec<Vec<u8>> {
    let (log, src) = (log_corpus(500_000), source_corpus());
    vec![
        Vec::new(),
        b"x".to_vec(),
        log[..300].to_vec(),
        src[..70_000].to_vec(),
        random_corpus(1000),
        vec![3; 200_000],
        log,
    ]
}

#[test]
fn magicless_frames() {
    let dicts = dictionaries();
    let raw = [(
        Dictionary::new(&dicts[0]).unwrap(),
        DDict::create(&dicts[0]),
    )];
    let o = Opts {
        magicless: true,
        ..Opts::default()
    };
    let mut d = Decoders::new(o, &raw);
    let mut concat = (Vec::new(), Vec::new());
    for (i, data) in inputs().iter().enumerate() {
        for (level, checksum, with_dict, workers) in [
            (1, false, false, 0),
            (3, true, true, 0),
            (19, true, false, 0),
            (4, true, true, 2),
        ] {
            let what = format!("input {i} L{level} dict {with_dict} workers {workers}");
            let mut c = CCtx::create();
            c.set_parameter(CParameter::CompressionLevel(level))
                .unwrap();
            c.set_parameter(CParameter::ChecksumFlag(checksum)).unwrap();
            c.set_parameter(CParameter::NbWorkers(workers)).unwrap();
            c.set_parameter(CParameter::Format(FrameFormat::Magicless))
                .unwrap();
            let mut n = Compressor::new(level);
            n.set_checksum(checksum);
            n.set_workers(workers);
            n.set_magicless(true);
            if with_dict {
                c.load_dictionary(&dicts[0]).unwrap();
                n.set_dictionary(&dicts[0]).unwrap();
            }
            let mut want = vec![0u8; zstd::zstd_safe::compress_bound(data.len())];
            // not right behind the dictionary's copy: see `dict_encode.rs`
            let mut shifted = vec![0];
            shifted.extend_from_slice(data);
            let k = c.compress2(&mut want[..], &shifted[1..]).unwrap();
            let got = n.compress(&shifted[1..]).unwrap();
            assert!(got == want[..k], "{what}");
            assert!(d.run(&what, &got, data.len(), true).unwrap() == *data);
            // the same frame, without 4 bytes
            n.set_magicless(false);
            let normal = n.compress(&shifted[1..]).unwrap();
            assert!(normal[4..] == got, "{what}");
            let (a, b) = (
                FrameHeader::parse(&normal).unwrap(),
                FrameHeader::parse_magicless(&got).unwrap(),
            );
            assert_eq!(a.header_size, b.header_size + 4);
            assert_eq!(
                FrameHeader {
                    header_size: a.header_size,
                    ..b
                },
                a
            );
            for cut in 0..b.header_size {
                let e = FrameHeader::parse_magicless(&got[..cut]);
                assert_eq!(e, Err(Error::Truncated));
            }
            // normal frames aren't accepted
            assert!(d.run(&what, &normal, data.len(), true).is_err());
            concat.0.extend(got);
            concat.1.extend_from_slice(data);
        }
    }
    let got = d.run("all frames", &concat.0, concat.1.len(), true);
    assert!(got.unwrap() == concat.1);
    // the adapters
    let data = log_corpus(300_000);
    let mut e = Encoder::new(Vec::new(), 3);
    e.set_magicless(true).unwrap();
    e.write_all(&data).unwrap();
    let mut e2 = StreamEncoder::new(3);
    e2.set_magicless(true).unwrap();
    let mut out = vec![0; 300_000];
    let p = e2.compress(b"abc", &mut out, EndOp::End).unwrap();
    assert_eq!(p.remaining, 0);
    let mut comp = e.finish().unwrap();
    comp.extend_from_slice(&out[..p.written]);
    let mut s = StreamDecoder::new();
    s.set_magicless(true).unwrap();
    let mut back = Vec::new();
    Decoder::with_decoder(&comp[..], s)
        .read_to_end(&mut back)
        .unwrap();
    assert!(back[..300_000] == data && &back[300_000..] == b"abc");
}

#[test]
fn ignored_checksums() {
    let mut on = Decoders::new(Opts::default(), &[]);
    let o = Opts {
        ignore_checksum: true,
        ..Opts::default()
    };
    let mut off = Decoders::new(o, &[]);
    for (i, data) in inputs().iter().enumerate() {
        let mut c = Compressor::new(3);
        c.set_checksum(true);
        let mut f = c.compress(data).unwrap();
        let what = format!("input {i}");
        assert!(on.run(&what, &f, data.len(), true).unwrap() == *data);
        assert!(off.run(&what, &f, data.len(), true).unwrap() == *data);
        // it must still be there
        let cut = &f[..f.len() - 1];
        assert_eq!(off.run(&what, cut, data.len(), true), Err(Error::Truncated));
        *f.last_mut().unwrap() ^= 1;
        let e = on.run(&what, &f, data.len(), true);
        assert_eq!(e, Err(Error::ChecksumMismatch));
        assert!(off.run(&what, &f, data.len(), true).unwrap() == *data);
        // and the next frame is found after it
        let n = f.len();
        f.extend_from_within(..);
        let twice = off.run(&what, &f, 2 * data.len(), true).unwrap();
        assert!(twice[..data.len()] == **data && twice[data.len()..] == **data);
        assert!(f.len() == 2 * n);
    }
}

#[test]
fn dictionaries_by_id() {
    let dicts = dictionaries();
    let all: Vec<_> = dicts
        .iter()
        .map(|d| (Dictionary::new(d).unwrap(), DDict::create(d)))
        .collect();
    assert!(all[0].0.id() != all[1].0.id() && all[2].0.id() == 0);
    let data = inputs();
    let mut r = Rng::new(178);
    // which dictionaries are set; frames of the others fail
    for set in [&all[..], &all[..2], &all[1..], &all[..1], &all[2..]] {
        let mut d = Decoders::new(Opts::default(), set);
        let mut good = (Vec::new(), Vec::new());
        let mut fails = 0;
        for i in 0..80 {
            let which = r.below(4) as usize;
            let data = &data[r.below(data.len() as u64) as usize];
            let mut c = match dicts.get(which) {
                Some(d) => Compressor::with_dictionary(3, d).unwrap(),
                None => Compressor::new(3),
            };
            c.set_checksum(true);
            let f = c.compress(data).unwrap();
            let what = format!("set of {} frame {i} dictionary {which}", set.len());
            // Frames without an ID use the raw content if it is set: wrong
            // for those made without a dictionary, unless they don't
            // reach it. libzstd does the same.
            match d.run(&what, &f, data.len(), true) {
                Ok(got) => {
                    assert!(got == *data, "{what}");
                    good.0.extend(f);
                    good.1.extend(got);
                }
                Err(e) => {
                    fails += 1;
                    if which < 2 {
                        assert_eq!(e, Error::DictionaryMismatch, "{what}");
                    }
                }
            }
        }
        assert!(set.len() == 3 || fails > 0);
        // frames that switch dictionaries in one call
        let got = d.run("all frames", &good.0, good.1.len(), true);
        assert!(got.unwrap() == good.1);
    }
    // one dictionary again, and the last one of an ID counts
    let mut d = Decompressor::new();
    d.set_dictionaries([Dictionary::raw(b"other"), all[2].0.clone()]);
    let f = Compressor::with_dictionary(3, &dicts[2])
        .unwrap()
        .compress(&dicts[2][500..9000])
        .unwrap();
    assert!(d.decompress(&f).unwrap() == dicts[2][500..9000]);
    d.set_dictionary(Some(all[0].0.clone()));
    let f = Compressor::with_dictionary(3, &dicts[0])
        .unwrap()
        .compress(&data[2])
        .unwrap();
    assert!(d.decompress(&f).unwrap() == data[2]);
    d.set_dictionaries([]);
    assert_eq!(d.decompress(&f), Err(Error::DictionaryMismatch));
}

#[test]
fn setters_between_frames_only() {
    let f = zstd_native::compress(b"some data, some data, some data", 3).unwrap();
    let mut d = StreamDecoder::new();
    let mut out = [0; 100];
    d.decode(&f[..7], &mut out).unwrap();
    assert_eq!(d.set_magicless(true), Err(Error::StageWrong));
    assert_eq!(d.set_ignore_checksum(true), Err(Error::StageWrong));
    assert_eq!(d.set_dictionaries([]), Err(Error::StageWrong));
    let p = d.decode(&f[7..], &mut out).unwrap();
    assert!(p.at_frame_boundary);
    d.set_magicless(true).unwrap();
    assert!(d.at_frame_boundary());
    let p = d.decode(&f[4..], &mut out).unwrap();
    assert!(p.at_frame_boundary && p.written == 31);
    d.set_magicless(false).unwrap();
    assert!(d.decode(&f, &mut out).unwrap().at_frame_boundary);
}

#[test]
fn corrupt_input() {
    let dicts = dictionaries();
    let all: Vec<_> = dicts
        .iter()
        .map(|d| (Dictionary::new(d).unwrap(), DDict::create(d)))
        .collect();
    let log = log_corpus(60_000);
    let mut r = Rng::new(179);
    let (mut ok, mut bad) = (0, 0);
    for o in 0..4 {
        let o = Opts {
            magicless: o & 1 != 0,
            ignore_checksum: o & 2 != 0,
        };
        let mut d = Decoders::new(o, &all);
        for i in 0..1500 {
            let n = [40, 900, 5000, 60_000][i % 4];
            let mut c = match dicts.get(i % 5) {
                Some(d) => Compressor::with_dictionary(3, d).unwrap(),
                None => Compressor::new(1),
            };
            c.set_checksum(i % 3 != 0);
            c.set_magicless(o.magicless);
            let mut f = c.compress(&log[..n]).unwrap();
            f.extend_from_within(..);
            for _ in 0..1 + i % 2 {
                // often in a header
                let at = match i % 3 {
                    0 => r.below(14.min(f.len() as u64)) as usize,
                    _ => r.below(f.len() as u64) as usize,
                };
                f[at] ^= 1 << r.below(8);
            }
            if i % 9 == 0 {
                f.truncate(r.below(f.len() as u64) as usize);
            }
            match d.run(&format!("case {i}"), &f, 200_000, false) {
                Ok(_) => ok += 1,
                Err(_) => bad += 1,
            }
        }
    }
    assert!(ok > 200 && bad > 2000, "{ok} {bad}");
}
