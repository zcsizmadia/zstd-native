//! `Decompressor::set_max_output_size` and `decompress_with_limit`: a call
//! succeeds exactly when its whole output fits, fails with
//! `OutputTooLarge` otherwise, and never holds more than the limit and one
//! block of memory.

use zstd_bench::{c_compress, log_corpus, random_corpus};
use zstd_native::{Decompressor, EndOp, Error, StreamEncoder, decompress_with_limit};

/// A block, and the slack the decoder's copies need after it.
const ROOM: usize = (128 << 10) + 32;

/// A frame of `data` without a content size.
fn unsized_frame(data: &[u8], level: i32) -> Vec<u8> {
    let mut e = StreamEncoder::new(level);
    let mut out = vec![0u8; zstd_native::compress_bound(data.len()) + 64];
    let (mut n, mut piece) = (0, data);
    for op in [EndOp::Continue, EndOp::End] {
        loop {
            let p = e.compress(piece, &mut out[n..], op).unwrap();
            n += p.written;
            piece = &piece[p.read..];
            if piece.is_empty() && (op == EndOp::Continue || p.remaining == 0) {
                break;
            }
        }
    }
    out.truncate(n);
    assert_eq!(zstd_native::content_size(&out), Ok(None));
    out
}

/// Every limit around the size of `data`, the output of `src`.
#[track_caller]
fn check(name: &str, src: &[u8], data: &[u8]) {
    let n = data.len();
    let mut d = Decompressor::new();
    for limit in [0, 1, n / 3, n.saturating_sub(1), n, n + 1, n + 200_000] {
        let what = format!("{name}, {n} bytes, limit {limit}");
        d.set_max_output_size(Some(limit));
        let got = d.decompress(src);
        if limit >= n {
            assert!(got.as_deref() == Ok(data), "{what}");
        } else {
            assert_eq!(got, Err(Error::OutputTooLarge), "{what}");
        }
        assert!(decompress_with_limit(src, limit) == got, "{what}");

        // Appending: the limit is what the call adds, what was there stays,
        // and an error leaves whole blocks within the limit.
        let mut v = b"before".to_vec();
        let r = d.decompress_append(src, &mut v);
        assert_eq!(r.is_ok(), limit >= n, "{what}");
        assert!(v.starts_with(b"before"), "{what}");
        assert!(v.len() - 6 <= limit, "{what}: {} bytes", v.len() - 6);
        assert!(data.starts_with(&v[6..]), "{what}");
        assert!(
            v.capacity() <= 6 + limit + ROOM,
            "{what}: capacity {}",
            v.capacity()
        );
    }
    // No limit again, and never one for the slice or the one-call function.
    d.set_max_output_size(Some(0));
    let mut out = vec![0u8; n];
    assert_eq!(d.decompress_to_slice(src, &mut out), Ok(n), "{name}");
    assert!(
        zstd_native::decompress(src).as_deref() == Ok(data),
        "{name}"
    );
    d.set_max_output_size(None);
    assert!(d.decompress(src).as_deref() == Ok(data), "{name}");
}

#[test]
fn sizes_and_block_types() {
    let log = log_corpus(1 << 20);
    let random = random_corpus(300_000);
    let zeros = vec![0u8; 1_000_000];
    for (name, data) in [("log", &log), ("random", &random), ("zeros", &zeros)] {
        for n in [0, 1, 1000, 131_072, 131_073, data.len()] {
            let data = &data[..n];
            check(name, &c_compress(data, 3), data);
            check(&format!("{name} unsized"), &unsized_frame(data, 1), data);
        }
    }
}

/// The limit counts every frame of the input.
#[test]
fn concatenated_frames() {
    let log = log_corpus(400_000);
    let mut src = Vec::new();
    for (i, piece) in log.chunks(90_000).enumerate() {
        src.extend(if i % 2 == 0 {
            c_compress(piece, 3)
        } else {
            unsized_frame(piece, 3)
        });
        // a skippable frame of 5 bytes
        src.extend(0x184D_2A53u32.to_le_bytes());
        src.extend(5u32.to_le_bytes());
        src.extend(b"skip!");
    }
    check("frames", &src, &log);
}

/// A small frame of RLE blocks, 128 KiB each, and one that declares a
/// terabyte: refused before anything is allocated for it.
#[test]
fn bombs() {
    let mut bomb = vec![0x28, 0xB5, 0x2F, 0xFD, 0, 0x58]; // window 2 MiB
    for _ in 0..8000 {
        bomb.extend(&(((128u32 << 10) << 3) | (1 << 1)).to_le_bytes()[..3]);
        bomb.push(b'x');
    }
    bomb.extend([1, 0, 0]); // last block, empty
    let mut v = Vec::new();
    let mut d = Decompressor::new();
    d.set_max_output_size(Some(1 << 20));
    let r = d.decompress_append(&bomb, &mut v);
    assert_eq!(r, Err(Error::OutputTooLarge));
    assert_eq!(v.len(), 1 << 20);
    assert!(v.capacity() <= (1 << 20) + ROOM);

    // Single-segment flag off, 8-byte content size of 2^40.
    let mut huge = vec![0x28, 0xB5, 0x2F, 0xFD, 0xC0, 0x58];
    huge.extend((1u64 << 40).to_le_bytes());
    huge.extend(&bomb[6..]);
    let mut v = Vec::new();
    let r = d.decompress_append(&huge, &mut v);
    assert_eq!(r, Err(Error::OutputTooLarge));
    assert_eq!(v.capacity(), 0);
}
