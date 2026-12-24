//! `ReadEncoder`, `WriteDecoder` and `Encoder::auto_finish` against the
//! `zstd` crate's adapters.

use std::io::{self, BufReader, Read, Write};

use zstd_bench::{Rng, c_compress, log_corpus, random_corpus, source_corpus};
use zstd_native::{Dictionary, Encoder, Error, ReadEncoder, StreamEncoder, WriteDecoder};

fn inputs() -> Vec<Vec<u8>> {
    let src = source_corpus();
    let mut v: Vec<Vec<u8>> = [0, 1, 100, 131_071, 131_072, 131_073, 700_000]
        .iter()
        .map(|&n| src[..n].to_vec())
        .collect();
    v.push(log_corpus(1_500_000));
    v.push(random_corpus(300_000));
    v.push(vec![7; 1_000_000]);
    v
}

/// Reads everything with buffers of random sizes up to `max`.
fn read_pieces(r: &mut impl Read, rng: &mut Rng, max: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; max];
    loop {
        let n = 1 + rng.below(max as u64) as usize;
        match r.read(&mut buf[..n])? {
            0 => return Ok(out),
            n => out.extend_from_slice(&buf[..n]),
        }
    }
}

#[test]
fn read_encoder_matches_libzstd() {
    let mut rng = Rng::new(175);
    for (i, data) in inputs().iter().enumerate() {
        for level in [-3, 1, 3, 6, 13] {
            let mut want = Vec::new();
            zstd::stream::read::Encoder::new(&data[..], level)
                .unwrap()
                .read_to_end(&mut want)
                .unwrap();
            if data.is_empty() {
                // The crate's reader starts the frame before it knows that
                // there is no data, so without the content size; its writer
                // doesn't.
                let e = zstd::stream::write::Encoder::new(Vec::new(), level).unwrap();
                want = e.finish().unwrap();
            }
            for (in_size, out_size) in [(128 << 10, 200_000), (1000, 7000), (70_000, 50)] {
                let reader = BufReader::with_capacity(in_size, &data[..]);
                let mut r = ReadEncoder::with_encoder(reader, StreamEncoder::new(level));
                let got = read_pieces(&mut r, &mut rng, out_size).unwrap();
                assert!(got == want, "input {i} L{level} {in_size}/{out_size}");
                assert_eq!(r.read(&mut [0; 9]).unwrap(), 0, "after the end");
            }
            let mut e = Encoder::new(Vec::new(), level);
            e.write_all(data).unwrap();
            assert!(e.finish().unwrap() == want, "Encoder, input {i} L{level}");
            assert!(zstd::decode_all(&want[..]).unwrap() == *data);
        }
    }
}

#[test]
fn read_encoder_settings_and_errors() {
    let data = log_corpus(3_000_000);
    // workers, a dictionary, a checksum, and a frame in progress
    let mut enc = StreamEncoder::with_dictionary(3, &data[..5000]).unwrap();
    enc.set_workers(3).unwrap();
    enc.set_checksum(true).unwrap();
    enc.compress(b"abandoned", &mut [0; 100], zstd_native::EndOp::Continue)
        .unwrap();
    let mut out = Vec::new();
    ReadEncoder::with_encoder(&data[..], enc)
        .read_to_end(&mut out)
        .unwrap();
    let mut back = Vec::new();
    zstd::stream::read::Decoder::with_dictionary(&out[..], &data[..5000])
        .unwrap()
        .read_to_end(&mut back)
        .unwrap();
    assert!(back == data);

    // a reader that fails now and then: nothing is lost
    struct Flaky<'a>(&'a [u8], u32);
    impl Read for Flaky<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 += 1;
            if self.1.is_multiple_of(3) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.0.read(buf)
        }
    }
    let mut r = ReadEncoder::new(Flaky(&data, 0), 1);
    let (mut out, mut buf, mut errors) = (Vec::new(), [0u8; 5000], 0);
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) => {
                assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
                errors += 1;
            }
        }
    }
    assert!(errors > 3);
    assert!(zstd::decode_all(&out[..]).unwrap() == data);

    // a wrong pledged size, then the error stays
    let mut enc = StreamEncoder::new(3);
    enc.set_pledged_src_size(Some(10)).unwrap();
    let mut r = ReadEncoder::with_encoder(&b"too short"[..], enc);
    let e = r.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert!(r.read(&mut buf).is_err());
}

#[test]
fn write_decoder_round_trips() {
    let mut rng = Rng::new(176);
    for (i, data) in inputs().iter().enumerate() {
        let mut src = c_compress(data, 3);
        src.extend(c_compress(b"a second frame", 1));
        let mut want = data.clone();
        want.extend_from_slice(b"a second frame");
        for max in [1usize, 50, 3000, 10_000_000] {
            if max == 1 && src.len() > 100_000 {
                continue;
            }
            let mut d = WriteDecoder::new(Vec::new());
            let mut ip = 0;
            while ip < src.len() {
                let n = (1 + rng.below(max as u64) as usize).min(src.len() - ip);
                assert_eq!(d.write(&src[ip..ip + n]).unwrap(), n);
                ip += n;
            }
            // all of it is there before `finish`
            assert!(*d.get_ref() == want, "input {i} pieces {max}");
            assert!(d.finish().unwrap() == want);
        }
    }
}

#[test]
fn write_decoder_errors() {
    let data = log_corpus(400_000);
    let src = c_compress(&data, 3);
    let truncated = |e: io::Error| {
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    };
    for n in [1, 4, 9, 1000, src.len() - 1] {
        let mut d = WriteDecoder::new(Vec::new());
        d.write_all(&src[..n]).unwrap();
        truncated(d.finish().unwrap_err());
    }
    assert!(WriteDecoder::new(Vec::new()).finish().unwrap().is_empty());

    let mut d = WriteDecoder::new(Vec::new());
    let e = d.write_all(b"this isn't zstd").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    assert!(e.get_ref().unwrap().downcast_ref::<Error>().is_some());
    assert!(d.write_all(&src).is_err() && d.finish().is_err());

    // a writer that fails: the error is final, no output goes missing
    let mut room = [0u8; 200_000];
    let mut d = WriteDecoder::new(&mut room[..]);
    assert_eq!(
        d.write_all(&src).unwrap_err().kind(),
        io::ErrorKind::WriteZero
    );
    assert!(d.write_all(&src).is_err() && d.finish().is_err());

    // dictionaries and the window limit
    let dict = &data[..10_000];
    let src = zstd::bulk::Compressor::with_dictionary(3, dict)
        .unwrap()
        .compress(&data)
        .unwrap();
    let mut d = WriteDecoder::with_dictionary(Vec::new(), Dictionary::new(dict).unwrap());
    d.write_all(&src).unwrap();
    assert!(d.finish().unwrap() == data);
    let mut d = WriteDecoder::with_dictionary(Vec::new(), Dictionary::new(dict).unwrap());
    d.set_window_log_max(10);
    assert!(d.write_all(&src).is_err());
}

#[test]
fn auto_finish() {
    let data = log_corpus(300_000);
    let mut want = Encoder::new(Vec::new(), 3);
    want.write_all(&data).unwrap();
    let want = want.finish().unwrap();
    let mut out = Vec::new();
    Encoder::new(&mut out, 3)
        .auto_finish()
        .write_all(&data)
        .unwrap();
    assert!(out == want);

    // after an error, no frame that looks complete but misses data
    struct Fails(Vec<u8>, bool);
    impl Write for &mut Fails {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if std::mem::take(&mut self.1) {
                return Err(io::Error::other("once"));
            }
            self.0.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut w = Fails(Vec::new(), true);
    let mut e = Encoder::new(&mut w, 3).auto_finish();
    assert!(e.write_all(&data).and_then(|()| e.flush()).is_err());
    drop(e);
    assert!(w.0.is_empty());

    // nor after a panic
    let mut w = Fails(Vec::new(), false);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut e = Encoder::new(&mut w, 3).auto_finish();
        e.write_all(&data).unwrap();
        e.flush().unwrap();
        panic!("on purpose");
    }));
    assert!(r.is_err());
    assert!(!w.0.is_empty() && zstd::decode_all(&w.0[..]).is_err());
}
