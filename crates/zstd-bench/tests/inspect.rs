//! `content_size`, `frame_compressed_size`, `decompress_bound`,
//! `decompressed_size` and `SkippableFrame` against libzstd: the same answers on valid input,
//! truncated anywhere, and an answer on corrupt input only where libzstd
//! gives the same one (zstd-native also checks block sizes).

// `ZSTD_writeSkippableFrame` / `ZSTD_readSkippableFrame` aren't in the safe
// wrapper (test code only).
#![allow(unsafe_code)]

use zstd::zstd_safe::{self, zstd_sys};
use zstd_bench::{Rng, c_compress, log_corpus, random_corpus};
use zstd_native::{
    Error, SkippableFrame, content_size, decompress_bound, decompressed_size, frame_compressed_size,
};

fn c_write_skippable(variant: u32, content: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; content.len() + 8];
    // SAFETY: valid buffers of the lengths given.
    let n = unsafe {
        zstd_sys::ZSTD_writeSkippableFrame(
            out.as_mut_ptr().cast(),
            out.len(),
            content.as_ptr().cast(),
            content.len(),
            variant,
        )
    };
    assert_eq!(n, out.len());
    out
}

fn c_read_skippable(src: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut out = vec![0u8; src.len()];
    let mut variant = 0;
    // SAFETY: valid buffers of the lengths given.
    let n = unsafe {
        zstd_sys::ZSTD_readSkippableFrame(
            out.as_mut_ptr().cast(),
            out.len(),
            &mut variant,
            src.as_ptr().cast(),
            src.len(),
        )
    };
    // SAFETY: no precondition.
    if unsafe { zstd_sys::ZSTD_isError(n) } != 0 {
        return None;
    }
    out.truncate(n);
    Some((variant as u8, out))
}

/// A streamed frame, without a content size, with a checksum.
fn streamed(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = zstd_native::Encoder::new(Vec::new(), 1);
    e.set_checksum(true).unwrap();
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Every kind of frame, with its decompressed size and whether the header
/// stores it.
fn frames() -> Vec<(Vec<u8>, usize, bool)> {
    let log = log_corpus(400_000);
    let mut v = vec![];
    for n in [0, 1, 300, 5000, 131_072, 131_073, 400_000] {
        v.push((c_compress(&log[..n], 3), n, true));
        // an empty stream ends in its first call: its size is known
        v.push((streamed(&log[..n]), n, n == 0));
    }
    v.push((c_compress(&random_corpus(200_000), 1), 200_000, true));
    v.push((c_compress(&vec![0; 300_000], 1), 300_000, true));
    v.push((streamed(&vec![0; 300_000]), 300_000, false));
    v.push((c_write_skippable(3, b"skipped"), 0, true));
    v.push((c_write_skippable(15, b""), 0, true));
    v
}

/// `ZSTD_decompressBound`: `None` on an error. (The `zstd-safe` wrapper also
/// takes the largest sizes, from 2^64 - 120 on, for error codes.)
fn c_decompress_bound(src: &[u8]) -> Option<u64> {
    // SAFETY: a valid buffer of the length given.
    let n = unsafe { zstd_sys::ZSTD_decompressBound(src.as_ptr().cast(), src.len()) };
    (n != u64::MAX - 1).then_some(n) // ZSTD_CONTENTSIZE_ERROR
}

/// The answers equal libzstd's; with `strict_ok`, zstd-native may reject
/// what libzstd accepts.
#[track_caller]
fn compare(src: &[u8], strict_ok: bool) -> bool {
    let c = zstd_safe::get_frame_content_size(src).ok();
    let n = content_size(src).ok();
    assert!(n == c || (strict_ok && n.is_none()), "content {n:?} {c:?}");
    let c = zstd_safe::find_frame_compressed_size(src).ok();
    let n = frame_compressed_size(src).ok();
    assert!(n == c || (strict_ok && n.is_none()), "size {n:?} {c:?}");
    let c = c_decompress_bound(src);
    let b = decompress_bound(src).ok();
    assert!(b == c || (strict_ok && b.is_none()), "bound {b:?} {c:?}");
    let c = zstd_safe::find_decompressed_size(src).ok();
    let d = decompressed_size(src).ok();
    // libzstd stops at the first frame without a size; zstd-native checks
    // the others too.
    assert!(
        d == c || (d.is_none() && (strict_ok || c == Some(None))),
        "decompressed {d:?} {c:?}"
    );
    let s = SkippableFrame::parse(src).ok();
    let c = c_read_skippable(src);
    assert_eq!(s.map(|s| (s.magic_variant(), s.content().to_vec())), c);
    n.is_some()
}

#[test]
fn valid_frames() {
    let mut all = Vec::new();
    let (mut total, mut sized) = (0, true);
    for (f, n, stored) in frames() {
        assert_eq!(frame_compressed_size(&f), Ok(f.len()));
        assert!(decompress_bound(&f).unwrap() >= n as u64);
        assert_eq!(decompressed_size(&f), Ok(stored.then_some(n as u64)));
        compare(&f, false);
        // More data after it doesn't matter.
        let mut g = f.clone();
        g.extend(b"garbage");
        assert_eq!(frame_compressed_size(&g), Ok(f.len()));
        compare(&g, false);

        all.extend(&f);
        total += n as u64;
        sized &= stored;
        compare(&all, false);
        assert!(decompress_bound(&all).unwrap() >= total);
        assert_eq!(decompressed_size(&all), Ok(sized.then_some(total)));
    }
    // The frames one after the other.
    let mut rest = &all[..];
    for (f, ..) in frames() {
        let (a, b) = rest.split_at(frame_compressed_size(rest).unwrap());
        assert!(a == f);
        rest = b;
    }
    assert!(rest.is_empty());
    assert_eq!(frame_compressed_size(&[]), Err(Error::Truncated));
    assert_eq!(decompress_bound(&[]), Ok(0));
    assert_eq!(decompressed_size(&[]), Ok(Some(0)));
}

/// Headers that claim sizes near 2^64, where libzstd's API has its error codes
/// (the first one found by fuzzing).
#[test]
fn huge_content_sizes() {
    let mut f = *b"\x28\xb5\x2f\xfd\xe0________\x01\x00\x00";
    for below in [3u64, 4, 100, 120, 121, 200, 1 << 40] {
        f[5..13].copy_from_slice(&(below.wrapping_neg()).to_le_bytes());
        assert!(compare(&f, false));
        assert_eq!(decompress_bound(&f), Ok(below.wrapping_neg()));
    }
    // the values of ZSTD_CONTENTSIZE_UNKNOWN and ZSTD_CONTENTSIZE_ERROR
    for below in [1u64, 2] {
        f[5..13].copy_from_slice(&(below.wrapping_neg()).to_le_bytes());
        compare(&f, true);
    }
}

#[test]
fn truncated_frames() {
    for (f, ..) in frames() {
        let step = (f.len() / 200).max(1);
        for n in (0..f.len())
            .step_by(step)
            .chain(f.len().saturating_sub(12)..f.len())
        {
            assert_eq!(frame_compressed_size(&f[..n]), Err(Error::Truncated), "{n}");
            compare(&f[..n], false);
        }
    }
}

/// On corrupt input: libzstd's answer or an error; and what the decoder
/// accepts, the functions describe.
#[test]
fn mutated_frames() {
    let small: Vec<_> = frames().into_iter().filter(|f| f.0.len() < 3000).collect();
    let mut r = Rng::new(155);
    let (mut answers, mut decoded) = (0, 0);
    for i in 0..30_000 {
        let mut f = small[i % small.len()].0.clone();
        f.extend(&small[r.below(small.len() as u64) as usize].0);
        for _ in 0..1 + r.below(3) {
            // mostly in the headers
            let head = r.below(2) == 0;
            let p = r.below(if head { 20.min(f.len()) } else { f.len() } as u64);
            f[p as usize] = r.next_u64() as u8;
        }
        answers += usize::from(compare(&f, true));
        if let Ok(v) = zstd_native::decompress_with_limit(&f, 1 << 20) {
            decoded += 1;
            assert!(frame_compressed_size(&f).unwrap() <= f.len());
            assert!(decompress_bound(&f).unwrap() >= v.len() as u64);
            if let Some(n) = decompressed_size(&f).unwrap() {
                assert_eq!(n, v.len() as u64);
            }
        }
    }
    assert!(answers > 1000 && decoded > 100, "{answers} {decoded}");
}

/// A block larger than the frame's window allows: the decoder rejects it,
/// so no size either (libzstd 1.6.0 reports one, meta/zstd#5218).
#[test]
fn oversized_block() {
    // Single segment, content size 5: blocks of at most 5 bytes.
    let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, 5];
    f.extend(&((6u32 << 3) | 1).to_le_bytes()[..3]);
    f.extend(b"6bytes");
    assert_eq!(zstd_native::decompress(&f), Err(Error::Corrupted));
    assert_eq!(frame_compressed_size(&f), Err(Error::Corrupted));
    assert!(zstd_safe::find_frame_compressed_size(&f).is_ok());
}

/// Sizes that add up to more than a `u64`.
#[test]
fn overflow() {
    let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0xE0];
    f.extend((1u64 << 63).to_le_bytes());
    f.extend([1, 0, 0]); // last block, raw, empty
    assert_eq!(decompressed_size(&f), Ok(Some(1 << 63)));
    let two = [&f[..], &f[..]].concat();
    assert_eq!(decompressed_size(&two), Err(Error::OutputTooLarge));
    assert_eq!(decompress_bound(&two), Err(Error::OutputTooLarge));
    compare(&two, false);
}

#[test]
fn skippable_frames() {
    for variant in 0..16u8 {
        let content = &b"some metadata"[..usize::from(variant) % 14];
        let s = SkippableFrame::new(variant, content).unwrap();
        let mut v = b"x".to_vec();
        s.write_to(&mut v);
        assert_eq!(v[1..], c_write_skippable(variant.into(), content));
        assert_eq!(SkippableFrame::parse(&v[1..]), Ok(s));
        assert_eq!(c_read_skippable(&v[1..]), Some((variant, content.to_vec())));
        assert_eq!(zstd_native::decompress(&v[1..]).unwrap(), b"");
        // The header is enough for the content size, but all of it.
        for n in 1..v.len() {
            let want = if n < 8 {
                Err(Error::Truncated)
            } else {
                Ok(Some(0))
            };
            assert_eq!(content_size(&v[1..][..n]), want, "{n}");
            compare(&v[1..][..n], false);
        }
    }
    assert_eq!(
        SkippableFrame::new(16, b""),
        Err(Error::ParameterOutOfBound)
    );
    let zstd = c_compress(b"data", 1);
    assert_eq!(SkippableFrame::parse(&zstd), Err(Error::UnknownFrame));
}
