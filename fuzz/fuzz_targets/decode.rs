//! Decodes arbitrary bytes one-shot: must never crash or hang, the asm
//! and Rust Huffman and sequence loops must agree, and whenever
//! zstd-native accepts the input, libzstd must accept it with the same
//! output (zstd-native may reject more).
#![no_main]

use std::cell::RefCell;

use libfuzzer_sys::fuzz_target;
use zstd_native_fuzz::{OUT_CAP, c_decompress, c_decompress_bound, first_diff};

thread_local! {
    static BUF: RefCell<Vec<u8>> = RefCell::new(vec![0u8; OUT_CAP]);
}

fuzz_target!(|data: &[u8]| {
    // Header parsing never panics.
    let content = zstd_native::content_size(data);
    let _ = zstd_native::FrameHeader::parse(data);
    let first = zstd_native::frame_compressed_size(data);
    let bound = zstd_native::decompress_bound(data);
    let total = zstd_native::decompressed_size(data);
    // The sizes are libzstd's (which gives some for frames zstd-native
    // rejects).
    if let Ok(n) = content {
        assert_eq!(zstd::zstd_safe::get_frame_content_size(data).ok(), Some(n));
    }
    if let Ok(n) = first {
        assert_eq!(zstd::zstd_safe::find_frame_compressed_size(data), Ok(n));
    }
    if let Ok(n) = bound {
        assert_eq!(c_decompress_bound(data), Some(n));
    }
    if let Ok(n) = total {
        assert_eq!(zstd::zstd_safe::find_decompressed_size(data).ok(), Some(n));
    }

    BUF.with(|buf| {
        let mut buf = buf.borrow_mut();
        let mut dec = zstd_native::Decompressor::new();

        // The asm Huffman and sequence loops where the CPU has them, then the
        // Rust ones.
        zstd_native::__private::set_asm(Some(true));
        zstd_native::__private::set_seq_asm(Some(true));
        let a = dec.decompress_to_slice(data, &mut buf);
        let a_out = a.as_ref().map(|&n| buf[..n].to_vec()).ok();
        zstd_native::__private::set_asm(Some(false));
        zstd_native::__private::set_seq_asm(Some(false));
        let b = dec.decompress_to_slice(data, &mut buf);
        assert_eq!(
            format!("{a:?}"),
            format!("{b:?}"),
            "asm and Rust loops disagree"
        );
        if let (Some(a_out), Ok(n)) = (&a_out, b) {
            assert!(
                a_out[..] == buf[..n],
                "asm and Rust loops disagree: {}",
                first_diff(a_out, &buf[..n])
            );
        }
        zstd_native::__private::set_asm(None);
        zstd_native::__private::set_seq_asm(None);

        // The growing-vector API agrees with the slice API.
        if let Some(a_out) = &a_out {
            let n = a_out.len() as u64;
            assert!(bound.is_ok_and(|b| b >= n), "{bound:?} for {n} bytes");
            assert!(
                total.is_ok_and(|t| t.is_none_or(|t| t == n)),
                "{total:?} for {n} bytes"
            );
            let v = dec
                .decompress(data)
                .expect("decompress() after decompress_to_slice() ok");
            assert!(
                v == *a_out,
                "decompress() != decompress_to_slice(): {}",
                first_diff(&v, a_out)
            );
            let v = zstd_native::decompress(data).expect("one-call decompress ok");
            assert!(
                v == *a_out,
                "cached decompress() differs: {}",
                first_diff(&v, a_out)
            );
        }

        // An output limit changes nothing up to the limit, and holds.
        if a != Err(zstd_native::Error::OutputTooSmall) {
            let limit = data.first().map_or(0, |&b| usize::from(b) * 300);
            dec.set_max_output_size(Some(limit));
            let mut v = Vec::new();
            let r = dec.decompress_append(data, &mut v);
            assert!(v.len() <= limit && v.capacity() <= limit + (128 << 10) + 32);
            match &a_out {
                Some(a_out) if a_out.len() <= limit => assert!(r.is_ok() && v == *a_out),
                Some(a_out) => {
                    assert!(r == Err(zstd_native::Error::OutputTooLarge) && a_out.starts_with(&v))
                }
                None => assert!(r.is_err()),
            }
            dec.set_max_output_size(None);
        }

        // libzstd must accept what zstd-native accepts, with the same output.
        let c = c_decompress(data, OUT_CAP, None);
        match (&a, &c) {
            (Ok(_), Err(e)) => panic!("zstd-native accepts, libzstd rejects ({e})"),
            (Ok(_), Ok(c)) => {
                let a_out = a_out.as_ref().unwrap();
                assert!(
                    c == a_out,
                    "output differs from libzstd: {}",
                    first_diff(a_out, c)
                );
            }
            (Err(zstd_native::Error::OutputTooSmall), Ok(c)) => {
                panic!(
                    "zstd-native needs more than {} bytes of output, libzstd {}",
                    OUT_CAP,
                    c.len()
                )
            }
            _ => {}
        }
    });
});
