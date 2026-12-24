//! The seekable format against libzstd's `contrib/seekable_format`.

use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

use zstd_bench::{Rng, log_corpus, random_corpus, source_corpus};
use zstd_native::{
    Dictionary, Error, SeekTable, SeekableDecoder, SeekableEncoder, StreamDecoder, StreamEncoder,
};
use zstd_safe::seekable::{Seekable, SeekableCStream};
use zstd_safe::{InBuffer, OutBuffer};

/// The C encoder; ends a frame after each of `cuts` (sorted offsets).
fn c_seekable(data: &[u8], level: i32, max: u32, checksums: bool, cuts: &[usize]) -> Vec<u8> {
    let mut s = SeekableCStream::create();
    s.init(level, checksums, max).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 17];
    let mut start = 0;
    for &end in cuts.iter().chain([&data.len()]) {
        let mut input = InBuffer::around(&data[start..end]);
        while input.pos() < end - start {
            let mut o = OutBuffer::around(&mut buf[..]);
            s.compress_stream(&mut o, &mut input).unwrap();
            out.extend_from_slice(o.as_slice());
        }
        // a frame that is full ends before the next one starts
        let last = end == data.len();
        loop {
            let mut o = OutBuffer::around(&mut buf[..]);
            let r = if last {
                s.end_stream(&mut o)
            } else {
                s.end_frame(&mut o)
            };
            out.extend_from_slice(o.as_slice());
            if r.unwrap() == 0 {
                break;
            }
        }
        start = end;
        if last {
            break;
        }
    }
    out
}

fn encode(data: &[u8], level: i32, max: u32, checksums: bool, cuts: &[usize]) -> Vec<u8> {
    let mut e = SeekableEncoder::new(Vec::new(), level, max).unwrap();
    e.set_table_checksums(checksums).unwrap();
    let mut start = 0;
    for &end in cuts {
        e.write_all(&data[start..end]).unwrap();
        e.end_frame().unwrap();
        start = end;
    }
    e.write_all(&data[start..]).unwrap();
    e.finish().unwrap()
}

#[test]
fn same_files_as_libzstd() {
    let (src, log, noise) = (source_corpus(), log_corpus(900_000), random_corpus(200_000));
    let inputs = [
        &src[..0],
        &src[..1],
        &src[..100_000],
        &src[..100_001],
        &log,
        &noise,
    ];
    for (i, data) in inputs.iter().enumerate() {
        for level in [-5, 1, 3, 5, 9, 16] {
            for max in [0, 1000, 20_000, 100_000, 300_000] {
                if data.len() / (max.max(1) as usize) > 200 && level > 3 && max != 0 {
                    continue;
                }
                let sums = (level + i as i32) % 2 == 0;
                let what = format!("input {i} L{level} max {max} checksums {sums}");
                let want = c_seekable(data, level, max, sums, &[]);
                let got = encode(data, level, max, sums, &[]);
                assert!(got == want, "{what}: {} vs {}", got.len(), want.len());
                assert!(zstd_native::decompress(&got).unwrap() == **data, "{what}");
            }
        }
    }
    // frames ended early
    let cuts = [10, 5000, 5001, 200_000, 640_000];
    for sums in [false, true] {
        let want = c_seekable(&log, 3, 150_000, sums, &cuts);
        assert!(encode(&log, 3, 150_000, sums, &cuts) == want);
    }
}

#[test]
fn table_matches_libzstd() {
    let data = log_corpus(500_000);
    for sums in [false, true] {
        let file = c_seekable(&data, 3, 30_000, sums, &[7, 100_000]);
        let mut c = Seekable::create();
        c.init_buff(&file).unwrap();
        let t = SeekTable::parse(&file).unwrap();
        assert_eq!(t.len(), c.num_frames() as usize);
        assert_eq!(t.decompressed_size(), data.len() as u64);
        for i in 0..t.len() {
            let f = t.frame(i).unwrap();
            let n = i as u32;
            assert_eq!(f.compressed.start, c.frame_compressed_offset(n).unwrap());
            assert_eq!(
                f.decompressed.start,
                c.frame_decompressed_offset(n).unwrap()
            );
            let content = &data[f.decompressed.start as usize..f.decompressed.end as usize];
            let want = sums.then(|| zstd_native::xxh64(content) as u32);
            assert_eq!(f.checksum, want);
        }
        assert!(t.frame(t.len()).is_none());
        for at in [0, 6, 7, 8, 30_006, 30_007, 99_999, 100_000, 499_999] {
            assert_eq!(t.frame_at(at), Some(c.offset_to_frame_index(at) as usize));
        }
        assert_eq!(t.frame_at(500_000), None);
        // the table alone
        let tail = &file[t.compressed_size() as usize..];
        assert_eq!(SeekTable::parse(tail).unwrap(), t);
        assert_eq!(SeekTable::parse(&tail[1..]), Err(Error::Truncated));
    }
}

/// A reader that returns few bytes at a time.
struct Slow(Cursor<Vec<u8>>, usize);

impl Read for Slow {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.1);
        self.0.read(&mut buf[..n])
    }
}

impl Seek for Slow {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

#[test]
fn random_access() {
    let mut data = log_corpus(700_000);
    data.extend(random_corpus(300_000));
    data.extend(vec![9; 500_000]);
    let mut r = Rng::new(176);
    for (max, sums, slow) in [
        (0, true, 1 << 20),
        (1000, false, 70_000),
        (65_536, true, 1 << 20),
        (300_000, true, 777),
    ] {
        let file = c_seekable(&data, 3, max, sums, &[]);
        let mut d = SeekableDecoder::new(Slow(Cursor::new(file.clone()), slow)).unwrap();
        let mut all = Vec::new();
        d.read_to_end(&mut all).unwrap();
        assert!(all == data, "max {max}");
        assert_eq!(d.read(&mut [0; 5]).unwrap(), 0);
        for i in 0..150 {
            let at = r.below(data.len() as u64 + 1) as usize;
            let n = 1 + r.below([10, 3000, 200_000][i % 3]) as usize;
            match i % 4 {
                0 => assert_eq!(d.seek(SeekFrom::Start(at as u64)).unwrap(), at as u64),
                1 => {
                    let back = at as i64 - data.len() as i64;
                    assert_eq!(d.seek(SeekFrom::End(back)).unwrap(), at as u64);
                }
                _ => {
                    let from = d.stream_position().unwrap() as i64;
                    let to = d.seek(SeekFrom::Current(at as i64 - from)).unwrap();
                    assert_eq!(to, at as u64);
                }
            }
            let want = &data[at..data.len().min(at + n)];
            let mut got = Vec::new();
            (&mut d).take(n as u64).read_to_end(&mut got).unwrap();
            assert!(got == want, "max {max} at {at} n {n}");
        }
        // past the end, and before the start
        d.seek(SeekFrom::End(10)).unwrap();
        assert_eq!(d.read(&mut [0; 5]).unwrap(), 0);
        let e = d.seek(SeekFrom::Current(-(data.len() as i64) - 11));
        assert_eq!(e.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}

#[test]
fn settings_flush_and_errors() {
    let data = log_corpus(600_000);
    let dict = &data[..20_000];
    let mut enc = StreamEncoder::with_dictionary(5, dict).unwrap();
    enc.set_workers(2).unwrap();
    enc.set_checksum(true).unwrap();
    let mut e = SeekableEncoder::with_encoder(Vec::new(), enc, 100_000).unwrap();
    e.write_all(&data[..150_000]).unwrap();
    e.flush().unwrap();
    // everything so far can be read
    let mut back = Vec::new();
    let mut dec = zstd::stream::read::Decoder::with_dictionary(&e.get_ref()[..], dict).unwrap();
    assert!(dec.read_to_end(&mut back).is_err());
    assert!(back[..] == data[..150_000]);
    assert!(e.set_table_checksums(true).is_err());
    e.write_all(&data[150_000..]).unwrap();
    let file = e.finish().unwrap();
    let new = Dictionary::new(dict).unwrap();
    let mut d = SeekableDecoder::with_dictionary(Cursor::new(&file), new).unwrap();
    d.seek(SeekFrom::Start(456_789)).unwrap();
    let mut got = Vec::new();
    d.read_to_end(&mut got).unwrap();
    assert!(got[..] == data[456_789..]);
    // the window limit of the decoder given
    let file = encode(&data, 3, 0, false, &[]);
    let mut dec = StreamDecoder::new();
    dec.set_window_log_max(10);
    let mut d = SeekableDecoder::with_decoder(Cursor::new(&file), dec).unwrap();
    assert!(d.read(&mut [0; 10]).is_err());

    assert!(SeekableEncoder::new(Vec::new(), 3, (1 << 30) + 1).is_err());
    let mut room = [0u8; 100];
    let mut e = SeekableEncoder::new(&mut room[..], 3, 1000).unwrap();
    assert!(e.write_all(&data).is_err());
    assert!(e.write_all(&data).is_err() && e.finish().is_err());
}

/// What the C reader gives for the whole file.
fn c_read(file: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut c = Seekable::create();
    c.init_buff(file).ok()?;
    let mut out = vec![0u8; size];
    let n = c.decompress(&mut out[..], 0).ok()?;
    out.truncate(n);
    Some(out)
}

fn read(file: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    SeekableDecoder::new(Cursor::new(file))?.read_to_end(&mut out)?;
    Ok(out)
}

#[test]
fn corrupt_files() {
    let data = log_corpus(40_000);
    let mut r = Rng::new(177);
    let (mut ok, mut bad) = (0, 0);
    for sums in [false, true] {
        let file = c_seekable(&data, 3, 3000, sums, &[]);
        let table = SeekTable::parse(&file).unwrap().compressed_size() as usize;
        for i in 0..6000 {
            let mut f = file.clone();
            // mostly the table, which nothing else tests
            let at = match i % 4 {
                0 => r.below(f.len() as u64) as usize,
                1 => f.len() - 1 - r.below(9) as usize,
                _ => table + r.below((f.len() - table) as u64) as usize,
            };
            f[at] ^= 1 << r.below(8);
            if i % 7 == 0 {
                f.drain(..r.below(20) as usize);
            }
            match read(&f) {
                Ok(got) => {
                    ok += 1;
                    let c = c_read(&f, got.len() + 1);
                    assert!(c.as_ref() == Some(&got), "accepted, not by C: bit in {at}");
                }
                Err(e) => {
                    bad += 1;
                    assert!(
                        matches!(
                            e.kind(),
                            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                        ),
                        "{e:?}"
                    );
                }
            }
        }
        // cut off, or without a table
        for n in [0, 5, 9, 16, table, file.len() - 1] {
            assert!(read(&file[..n]).is_err());
        }
    }
    assert!(ok > 20 && bad > 5000, "{ok} {bad}");
}

/// An entry that covers two frames: libzstd's reader rejects it, since the
/// first one ends before the entry does.
#[test]
fn two_frames_in_an_entry() {
    let file = |sizes: [[u32; 2]; 2]| {
        let mut f = zstd_native::compress(&[1; 100], 3).unwrap();
        f.extend(zstd_native::compress(&[2; 100], 3).unwrap());
        let mut t = Vec::new();
        for v in sizes.as_flattened() {
            t.extend(v.to_le_bytes());
        }
        t.extend(2u32.to_le_bytes());
        t.push(0);
        t.extend(0x8F92_EAB1u32.to_le_bytes());
        zstd_native::SkippableFrame::new(14, &t)
            .unwrap()
            .write_to(&mut f);
        f
    };
    let n = zstd_native::compress(&[1; 100], 3).unwrap().len() as u32;
    let good = file([[n, 100], [n, 100]]);
    assert_eq!(read(&good).unwrap(), c_read(&good, 200).unwrap());
    let bad = file([[2 * n, 200], [0, 0]]);
    assert!(c_read(&bad, 200).is_none());
    // with every size of read, also when the output ends a frame's call
    for size in [1, 7, 99, 100, 101, 200, 300] {
        let mut d = SeekableDecoder::new(Cursor::new(&bad)).unwrap();
        let mut buf = vec![0; size];
        let failed = loop {
            match d.read(&mut buf) {
                Ok(0) => break false,
                Ok(_) => {}
                Err(_) => break true,
            }
        };
        assert!(failed, "reads of {size}");
    }
}
