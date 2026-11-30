//! The bytes a decoder leaves in the caller's buffer past the returned
//! length never come from an earlier call: the fast literal copy reads up
//! to 32 bytes past a block's literals and a short match after the last
//! ones doesn't always overwrite all it wrote, so the literal buffer's
//! padding must not hold an earlier frame's literals (libzstd 1.6.0 zeroes
//! it, meta/zstd#5023). Before the fix, some of these small frames showed
//! up to 6 bytes of the earlier frame there.

use zstd_bench::Rng;
use zstd_native::{Decompressor, StreamDecoder};

/// Small frames of lowercase letters with short literal runs and matches,
/// ending with a match, at several levels.
fn frames() -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut r = Rng::new(5);
    let mut v = Vec::new();
    for case in 0..if cfg!(miri) { 20 } else { 3000 } {
        let mut b: Vec<u8> = Vec::new();
        while b.len() < 20 + (case % 200) {
            for _ in 0..1 + r.below(6) {
                b.push(b'a' + r.below(26) as u8);
            }
            let off = 1 + r.below(b.len().min(40) as u64) as usize;
            for _ in 0..3 + r.below(18) {
                b.push(b[b.len() - off]);
            }
        }
        for level in [1, 3, 9, 19] {
            v.push((zstd::bulk::compress(&b, level).unwrap(), b.clone()));
        }
    }
    v
}

#[test]
fn no_earlier_literals_past_the_output() {
    // Uppercase literals (Huffman-coded): fills the literal buffer.
    let mut r = Rng::new(7);
    let secret: Vec<u8> = (0..3000).map(|_| b'A' + r.below(26) as u8).collect();
    let secret_comp = zstd::bulk::compress(&secret, 1).unwrap();
    // The bytes after literals used in place are the frame's own input.
    let leaked = |slack: &[u8], comp: &[u8]| {
        slack
            .iter()
            .any(|c| c.is_ascii_uppercase() && !comp.contains(c))
    };

    let mut dec = Decompressor::new();
    let mut stream = StreamDecoder::new();
    for (comp, data) in frames() {
        let what = format!("{:?}", String::from_utf8_lossy(&data));
        // The per-thread cached decompressor of the one-call functions.
        assert_eq!(zstd_native::decompress(&secret_comp).unwrap(), secret);
        let mut dst = vec![0xEEu8; data.len() + 64];
        let n = zstd_native::decompress_to_slice(&comp, &mut dst).unwrap();
        assert_eq!(&dst[..n], &data[..]);
        assert!(
            !leaked(&dst[n..], &comp),
            "decompress_to_slice {what}: {:02x?}",
            &dst[n..]
        );

        // A reused decompressor.
        assert_eq!(dec.decompress(&secret_comp).unwrap(), secret);
        dst.fill(0xEE);
        let n = dec.decompress_to_slice(&comp, &mut dst).unwrap();
        assert_eq!(&dst[..n], &data[..]);
        assert!(
            !leaked(&dst[n..], &comp),
            "Decompressor {what}: {:02x?}",
            &dst[n..]
        );

        // A reused streaming decoder, decoding straight into the output.
        let mut big = vec![0u8; secret.len() + 64];
        let p = stream.decode(&secret_comp, &mut big).unwrap();
        assert_eq!(&big[..p.written], &secret[..]);
        dst.fill(0xEE);
        let p = stream.decode(&comp, &mut dst).unwrap();
        assert_eq!(&dst[..p.written], &data[..]);
        assert!(p.at_frame_boundary);
        assert!(
            !leaked(&dst[p.written..], &comp),
            "StreamDecoder {what}: {:02x?}",
            &dst[p.written..]
        );
    }
}
