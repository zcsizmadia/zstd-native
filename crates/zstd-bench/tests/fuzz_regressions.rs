//! Inputs found by the fuzz targets (`fuzz/`), checked against C libzstd
//! through every decoding API, with and without a dictionary.

use std::io::Read;

use zstd::zstd_safe::{DCtx, InBuffer, OutBuffer};
use zstd_native::{Decoder, Decompressor, Dictionary, StreamDecoder};

/// libzstd's one-shot decoder (`ZSTD_decompressDCtx`).
fn c_one_shot(src: &[u8], dict: Option<&[u8]>) -> Result<Vec<u8>, &'static str> {
    let mut d = DCtx::create();
    if let Some(dict) = dict {
        d.load_dictionary(dict)
            .map_err(zstd::zstd_safe::get_error_name)?;
    }
    let mut out = Vec::with_capacity(1 << 20);
    d.decompress(&mut out, src)
        .map_err(zstd::zstd_safe::get_error_name)?;
    Ok(out)
}

/// libzstd's streaming decoder (`ZSTD_decompressStream`) fed `piece` bytes
/// at a time: `Ok` once a frame ended with all input consumed. With the
/// whole frame in one piece and room for its content size, libzstd takes
/// its one-shot shortcut instead of the streaming stages.
fn c_stream(src: &[u8], dict: Option<&[u8]>, piece: usize) -> Result<Vec<u8>, &'static str> {
    let mut d = DCtx::create();
    if let Some(dict) = dict {
        d.load_dictionary(dict)
            .map_err(zstd::zstd_safe::get_error_name)?;
    }
    let mut out = Vec::new();
    // Not exactly one 128 KiB block: when a frame's last block fills the
    // buffer exactly, libzstd 1.5.7's streaming decoder then waits for
    // input that never comes (`raw_rle_block_larger_than_block_size_max`).
    let mut buf = vec![0u8; (1 << 17) + 7];
    let mut last = 1;
    for chunk in src.chunks(piece) {
        let mut inb = InBuffer::around(chunk);
        loop {
            let mut outb = OutBuffer::around(&mut buf[..]);
            last = d
                .decompress_stream(&mut outb, &mut inb)
                .map_err(zstd::zstd_safe::get_error_name)?;
            let w = outb.pos();
            out.extend_from_slice(&buf[..w]);
            if inb.pos() == chunk.len() && w < buf.len() {
                break;
            }
        }
    }
    if last == 0 {
        Ok(out)
    } else {
        Err("incomplete")
    }
}

/// zstd-native's streaming decoder fed `piece` bytes at a time.
fn native_stream(src: &[u8], dict: Option<&[u8]>, piece: usize) -> Result<Vec<u8>, String> {
    let mut d = match dict {
        Some(b) => StreamDecoder::with_dictionary(Dictionary::new(b).unwrap()),
        None => StreamDecoder::new(),
    };
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 17];
    for chunk in src.chunks(piece) {
        let mut input = chunk;
        loop {
            let p = d.decode(input, &mut buf).map_err(|e| format!("{e:?}"))?;
            input = &input[p.read..];
            out.extend_from_slice(&buf[..p.written]);
            if input.is_empty() && p.written < buf.len() {
                break;
            }
        }
    }
    if d.at_frame_boundary() {
        Ok(out)
    } else {
        Err("incomplete".into())
    }
}

/// zstd-native's `io::Read` decoder.
fn native_read(src: &[u8], dict: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let r = match dict {
        Some(b) => Decoder::with_dictionary(src, Dictionary::new(b).unwrap()).read_to_end(&mut out),
        None => Decoder::new(src).read_to_end(&mut out),
    };
    r.map(|_| out).map_err(|e| e.to_string())
}

/// zstd-native's one-shot decoder.
fn native_one_shot(src: &[u8], dict: Option<&[u8]>) -> Result<Vec<u8>, String> {
    match dict {
        Some(b) => Decompressor::with_dictionary(Dictionary::new(b).unwrap()).decompress(src),
        None => zstd_native::decompress(src),
    }
    .map_err(|e| format!("{e:?}"))
}

/// What every API does with `src`: zstd-native's streaming and `io::Read`
/// decoders agree with libzstd's streaming stages (`ZSTD_decompressContinue`),
/// and its one-shot decoder with libzstd's (`ZSTD_decompressFrame`).
/// zstd-native may be stricter, never more lenient.
fn check(src: &[u8], stream_ok: bool, one_shot_ok: bool) {
    check_apis(src, stream_ok, one_shot_ok, one_shot_ok);
}

/// As [`check`], for a frame that zstd-native rejects in every API and
/// libzstd 1.6.0 only in its streaming stages.
fn check_stricter(src: &[u8], stream_ok: bool, one_shot_ok: bool) {
    check_apis(src, stream_ok, one_shot_ok, true);
}

fn check_apis(src: &[u8], stream_ok: bool, one_shot_ok: bool, c_one_shot_ok: bool) {
    for dict in [None, Some(&[255u8][..]), Some(&b"0123456789abcdef"[..])] {
        let what = |api: &str| format!("{api}, dictionary {dict:?}, frame {src:02x?}");
        // libzstd, byte by byte (the streaming stages) and whole (the
        // one-shot shortcut).
        let c_bytes = c_stream(src, dict, 1);
        let c_whole = c_stream(src, dict, src.len());
        let c_one = c_one_shot(src, dict);
        assert_eq!(
            c_bytes.is_ok(),
            stream_ok,
            "{}: {c_bytes:?}",
            what("libzstd stream")
        );
        assert_eq!(
            c_one.is_ok(),
            c_one_shot_ok,
            "{}: {c_one:?}",
            what("libzstd one-shot")
        );
        for piece in [1, 2, src.len()] {
            let n = native_stream(src, dict, piece);
            assert_eq!(
                n.is_ok(),
                stream_ok,
                "{}: {n:?}",
                what(&format!("stream {piece}"))
            );
            if let Ok(n) = &n {
                assert_eq!(Ok(n), c_bytes.as_ref(), "{}", what("stream"));
                assert_eq!(Ok(n), c_whole.as_ref(), "{}", what("stream"));
            }
        }
        let r = native_read(src, dict);
        assert_eq!(r.is_ok(), stream_ok, "{}: {r:?}", what("io::Read"));
        let o = native_one_shot(src, dict);
        assert_eq!(o.is_ok(), one_shot_ok, "{}: {o:?}", what("one-shot"));
        if let Ok(o) = &o {
            assert_eq!(Ok(o), c_one.as_ref(), "{}", what("one-shot"));
        }
    }
}

const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

fn frame(header: &[u8], blocks: &[u8]) -> Vec<u8> {
    [&MAGIC[..], header, blocks].concat()
}

/// `stream_decode`: a single-segment frame with content size 0 has a
/// window and so a largest block (`blockSizeMax`) of 0. libzstd's streaming
/// stages reject any block whose compressed size exceeds that, and an RLE
/// block's compressed size is 1 even when it regenerates 0 bytes
/// (`ZSTD_decompressContinue`, zstd_decompress.c:1315). libzstd's one-shot
/// decoder checks it only after 1.6.0 (meta/zstd#5102); zstd-native rejects
/// it in every API.
#[test]
fn empty_rle_block_in_empty_single_segment_frame() {
    // Single segment, 1-byte content size 0; RLE of 0 bytes (not last),
    // then an empty raw last block: the fuzz input.
    check_stricter(
        &frame(&[0x20, 0x00], &[0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00]),
        false,
        false,
    );
    // The RLE block of 0 bytes as the last block.
    check_stricter(
        &frame(&[0x20, 0x00], &[0x03, 0x00, 0x00, 0x5a]),
        false,
        false,
    );
    // With a checksum (of no bytes: XXH64("") = 0xef46db3751d8e999).
    check_stricter(
        &frame(
            &[0x24, 0x00],
            &[0x03, 0x00, 0x00, 0x5a, 0x99, 0xe9, 0xd8, 0x51],
        ),
        false,
        false,
    );
    // An empty raw block is fine everywhere.
    check(&frame(&[0x20, 0x00], &[0x01, 0x00, 0x00]), true, true);
    // Content size 1: the RLE block's 1 byte fits the 1-byte window.
    check(&frame(&[0x20, 0x01], &[0x0b, 0x00, 0x00, 0x5a]), true, true);
    // An RLE block of 0 bytes in a frame with a window.
    check(
        &frame(
            &[0x20, 0x01],
            &[0x02, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x5a],
        ),
        true,
        true,
    );
    check(
        &frame(&[0x00, 0x00], &[0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00]),
        true,
        true,
    );
}

/// Neighbours of the above where libzstd's streaming stages and its
/// one-shot decoder disagree (upstream meta/zstd #4880, #4882, #3508,
/// #4832): whatever zstd-native's streaming or one-shot decoder accepts,
/// the matching libzstd decoder accepts with the same output.
#[test]
fn never_more_lenient_than_libzstd() {
    let frames: &[Vec<u8>] = &[
        // Content size 1,000,000, 5 bytes, then an empty last block:
        // libzstd's streaming stages skip the content size check after an
        // empty last block (#4880).
        frame(
            &[0xa0, 0x40, 0x42, 0x0f, 0x00],
            &[
                0x28, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o', 0x01, 0x00, 0x00,
            ],
        ),
        // The same with a checksum after the empty last block.
        frame(
            &[0xa4, 0x40, 0x42, 0x0f, 0x00],
            &[
                0x28, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o', 0x01, 0x00, 0x00, 0, 0, 0, 0,
            ],
        ),
        // A compressed block of 0 bytes: an empty block to the streaming
        // stages, too short for the one-shot decoder (#3508).
        frame(&[0x00, 0x00], &[0x05, 0x00, 0x00]),
        frame(&[0x00, 0x00], &[0x04, 0x00, 0x00, 0x01, 0x00, 0x00]),
        // RLE and raw blocks larger than a 1 KiB window: libzstd's
        // one-shot decoder checks only since 1.6.0 (#4832, and
        // `raw_rle_block_larger_than_block_size_max`).
        frame(&[0x00, 0x00], &[0x83, 0x3e, 0x00, 0x5a]),
        frame(&[0x00, 0x00], &[0x01, 0x20, 0x00]) // 1024 bytes: fits
            .into_iter()
            .chain(std::iter::repeat_n(7u8, 1024))
            .collect(),
        frame(&[0x00, 0x00], &[0x09, 0x20, 0x00])
            .into_iter()
            .chain(std::iter::repeat_n(7u8, 1025))
            .collect(),
        // A compressed block one byte over a 3-byte window (content size 3).
        frame(
            &[0x20, 0x03],
            &[0x2d, 0x00, 0x00, 0x18, 0x61, 0x62, 0x63, 0x00],
        ),
        // Skippable frames with sizes the one-shot decoder rejects (#4882).
        vec![0x50, 0x2a, 0x4d, 0x18, 0xf8, 0xff, 0xff, 0xff],
        [
            &[0x50, 0x2a, 0x4d, 0x18, 0xff, 0xff, 0xff, 0xff][..],
            &[0; 16],
        ]
        .concat(),
    ];
    for src in frames {
        for dict in [None, Some(&[255u8][..])] {
            let what = |api: &str| format!("{api}, dictionary {dict:?}, frame {src:02x?}");
            let c_bytes = c_stream(src, dict, 1);
            let c_one = c_one_shot(src, dict);
            for piece in [1, 2, src.len()] {
                if let Ok(n) = native_stream(src, dict, piece) {
                    assert_eq!(
                        Ok(&n),
                        c_bytes.as_ref(),
                        "{}",
                        what(&format!("stream {piece}"))
                    );
                }
            }
            if let Ok(r) = native_read(src, dict) {
                assert_eq!(Ok(&r), c_bytes.as_ref(), "{}", what("io::Read"));
            }
            if let Ok(o) = native_one_shot(src, dict) {
                assert_eq!(Ok(&o), c_one.as_ref(), "{}", what("one-shot"));
            }
        }
    }
}

/// `decode`: a compressed block that regenerates more than the frame's
/// largest block (`Block_Maximum_Size`, here the 1 KiB window). The format
/// forbids it, and libzstd rejects it: its streaming stages decode into a
/// `blockSizeMax` buffer, and its one-shot decoder, given room, puts the
/// literals `blockSizeMax + WILDCOPY_OVERLENGTH` after the block and stops
/// the sequences there (`ZSTD_allocateLiteralsBuffer`,
/// `ZSTD_decompressSequences_body`). zstd-native's one-shot decoder bounded
/// the block only by the output space: the slice API accepted the 70,000
/// bytes into a large buffer, and the growing-vector API, which reserves
/// `Block_Maximum_Size` per compressed block, failed with `OutputTooSmall`.
#[test]
fn compressed_block_larger_than_block_size_max() {
    // No content size, 1 KiB window; 6 empty raw blocks, then a last
    // compressed block: 2 raw literals "aa", then 1 sequence (predefined
    // tables) whose match repeats them to 70,000 bytes of "a".
    let src = frame(
        &[0x00, 0x00],
        &[
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // empty raw blocks
            0x55, 0x00, 0x00, // last, compressed, 10 bytes
            0x10, 0x61, 0x61, // raw literals "aa"
            0x01, 0x00, // 1 sequence, predefined tables
            0x6b, 0x11, 0x39, 0xc0, 0x02, // the sequence bitstream
        ],
    );
    assert_eq!(src.len(), 37);
    check(&src, false, false);

    let mut buf = vec![0u8; 8 << 20];
    let mut c = DCtx::create();
    assert!(c.decompress(&mut buf[..], &src).is_err());
    // Every one-shot API rejects it the same way, whatever the room.
    let mut d = Decompressor::new();
    let corrupted = Err(zstd_native::Error::Corrupted);
    let err = |r: Result<Vec<u8>, zstd_native::Error>| r.map(|v| v.len());
    assert_eq!(d.decompress_to_slice(&src, &mut buf), corrupted);
    assert_eq!(d.decompress_to_slice(&src, &mut buf[..70_000]), corrupted);
    assert_eq!(err(d.decompress(&src)), corrupted);
    assert_eq!(err(zstd_native::decompress(&src)), corrupted);
    let mut v = Vec::with_capacity(1 << 20);
    assert_eq!(
        d.decompress_append(&src, &mut v).map(|_| v.len()),
        corrupted
    );
    // A smaller output buffer than the block's limit is still too small.
    assert_eq!(
        d.decompress_to_slice(&src, &mut buf[..100]),
        Err(zstd_native::Error::OutputTooSmall)
    );
}

/// Raw and RLE blocks larger than `Block_Maximum_Size` (min(window,
/// 128 KiB)). The format forbids them (spec 0.4.5: "Both the
/// `Block_Content` and the decompressed size of any block in the frame
/// must be no larger than `Block_Maximum_Size`"). libzstd's streaming
/// stages reject them; its one-shot decoder accepted them up to 1.5.7
/// (meta/zstd#4832) and rejects them since 1.6.0 (`ZSTD_decompressFrame`).
/// zstd-native rejects them in every API; blocks of exactly the limit
/// decode everywhere.
#[test]
fn raw_rle_block_larger_than_block_size_max() {
    let c_one_shot_checks = zstd::zstd_safe::version_number() >= 10600;
    // (window descriptor, limit): a 1 KiB window, and a 256 KiB window
    // capped at 128 KiB (131,072 bytes, not 128,000: meta/zstd#4339).
    for (wd, limit) in [(0x00u8, 1024usize), (0x40, 128 << 10)] {
        for rle in [false, true] {
            for size in [limit, limit + 1] {
                let bh = ((size as u32) << 3) | (u32::from(rle) << 1) | 1;
                let body: Vec<u8> = if rle {
                    vec![0x5a]
                } else {
                    (0..size).map(|i| i as u8).collect()
                };
                let src = frame(&[0x00, wd], &[&bh.to_le_bytes()[..3], &body].concat());
                let ok = size <= limit;
                let what = format!("window {wd:#04x}, rle {rle}, size {size}");
                for dict in [None, Some(&[255u8][..])] {
                    let c_bytes = c_stream(&src, dict, 1);
                    assert_eq!(
                        c_bytes.is_ok(),
                        ok,
                        "libzstd stream, {what}: {:?}",
                        c_bytes.as_ref().map(|v| v.len())
                    );
                    let c_one = c_one_shot(&src, dict);
                    if ok || c_one_shot_checks {
                        assert_eq!(c_one.is_ok(), ok, "libzstd one-shot, {what}");
                    }
                    for piece in [1, 4096, src.len()] {
                        let n = native_stream(&src, dict, piece);
                        assert_eq!(n.is_ok(), ok, "stream {piece}, {what}: {n:?}");
                        if let Ok(n) = n {
                            assert_eq!(Ok(&n), c_bytes.as_ref(), "stream {piece}, {what}");
                        }
                    }
                    let r = native_read(&src, dict);
                    assert_eq!(r.is_ok(), ok, "io::Read, {what}");
                    let o = native_one_shot(&src, dict);
                    assert_eq!(o.is_ok(), ok, "one-shot, {what}");
                    if let Ok(o) = o {
                        assert_eq!(Ok(&o), c_one.as_ref(), "one-shot, {what}");
                    }
                }
                // Every one-shot entry point, whatever the room.
                if !ok {
                    let corrupted = Err(zstd_native::Error::Corrupted);
                    let mut buf = vec![0u8; 1 << 20];
                    let mut d = Decompressor::new();
                    assert_eq!(d.decompress_to_slice(&src, &mut buf), corrupted, "{what}");
                    assert_eq!(d.decompress(&src).map(|v| v.len()), corrupted, "{what}");
                    assert_eq!(
                        zstd_native::decompress(&src).map(|v| v.len()),
                        corrupted,
                        "{what}"
                    );
                    let mut v = Vec::with_capacity(1 << 20);
                    assert_eq!(
                        d.decompress_append(&src, &mut v).map(|_| v.len()),
                        corrupted,
                        "{what}"
                    );
                }
            }
        }
    }
}

fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    digits
        .chunks(2)
        .map(|d| u8::from_str_radix(std::str::from_utf8(d).unwrap(), 16).unwrap())
        .collect()
}

/// Every zstd-native API on `src`, without a dictionary.
fn native_all(src: &[u8]) -> Vec<Result<Vec<u8>, String>> {
    let mut all = vec![native_one_shot(src, None), native_read(src, None)];
    all.extend([1, 2, src.len()].map(|piece| native_stream(src, None, piece)));
    all
}

/// The example frames of upstream's `doc/decompressor_permissive.md`
/// (meta/zstd `dev` at 81d77af): invalid frames that libzstd accepts up to
/// some release. zstd-native rejects them in every API (#150).
#[test]
fn permissive_decoder_examples_are_rejected() {
    for (what, src) in [
        (
            "sequence table description past its input (meta/zstd#5201)",
            "28b5 2ffd 0000 2000 0061 6263 6475 0000 0001 9480 4444 4444 4444 4400 152a",
        ),
        (
            "weight table description past its input (meta/zstd#5201)",
            "28b5 2ffd 0000 7d00 0012 c002 0911 3004 3801 27f0 02d6 0300",
        ),
        (
            "content size 2^64-1 (meta/zstd#5114)",
            "28b5 2ffd c000 ffff ffff ffff ffff 1900 0041 4243",
        ),
        (
            "content size 2^64-2 (meta/zstd#5114)",
            "28b5 2ffd c000 feff ffff ffff ffff 1900 0041 4243",
        ),
        (
            "sequence table with one symbol (meta/zstd#5097)",
            "28b5 2ffd 0000 2000 0061 6263 6445 0000 0001 94f0 0302 0080",
        ),
        (
            "RLE block with a window of 0 (meta/zstd#5102)",
            "28b5 2ffd 2000 0300 0061",
        ),
        (
            "Huffman stream not exactly consumed (meta/zstd#5103)",
            "28b5 2ffd 0000 bd01 0006 d40c 8121 0a00 0b00 0b00 ffff ffff ffff ffff ff01 \
             ffff ffff ffff ffff ffff 01ff ffff ffff ffff ffff ff01 ffff ffff ffff ffff ffff 0100",
        ),
        (
            "offset 1025 with a window of 1024 (meta/zstd#5226)",
            "28b52ffd400004030220006108000062450000000154000a000404",
        ),
        (
            "truncated Huffman state",
            "28b5 2ffd 0000 5500 0072 8001 0420 7e1f 02aa 00",
        ),
        ("offset 0", "28b5 2ffd 0000 4500 0008 0002 002f 430b ae"),
    ] {
        for r in native_all(&hex(src)) {
            assert!(r.is_err(), "{what}: {r:?}");
        }
    }
}

/// Examples from the same document that zstd-native still accepts, like
/// libzstd 1.6.0 and with its output (#150). libzstd's compressor could
/// write 12-bit Huffman codes up to 1.6.0, so those (and the weight 12 they
/// need) stay valid until zstd-native follows the next release. The limit
/// on the symbols a weight table may name comes with them: a weight above
/// 12 that is used is rejected already.
#[test]
fn permissive_decoder_examples_still_accepted() {
    for (what, src) in [
        (
            "12-bit Huffman codes (meta/zstd#5104)",
            "28b5 2ffd 0000 6500 0042 0002 8bcb a987 6543 211f 00",
        ),
        (
            "Huffman weight table naming symbol 12 (meta/zstd#5206)",
            "28b5 2ffd 0000 6d00 0042 4002 0610 f0fb 0142 0400 1000",
        ),
        (
            "Huffman weight table naming symbol 20 (meta/zstd#5206)",
            "28b5 2ffd 0000 6d00 0042 4002 0610 f0fb 5f42 0400 1000",
        ),
    ] {
        let src = hex(src);
        let c = c_one_shot(&src, None).expect(what);
        for r in native_all(&src) {
            assert_eq!(r.as_ref(), Ok(&c), "{what}");
        }
    }
}

/// The reserved content sizes are rejected when the header is parsed
/// (meta/zstd#5114); the largest valid one isn't.
#[test]
fn reserved_content_sizes() {
    let header = |cs: u64| frame(&[0xc0, 0x00], &cs.to_le_bytes());
    for cs in [u64::MAX, u64::MAX - 1] {
        let corrupted = zstd_native::Error::Corrupted;
        assert_eq!(zstd_native::content_size(&header(cs)), Err(corrupted));
        assert_eq!(
            zstd_native::FrameHeader::parse(&header(cs)).err(),
            Some(corrupted)
        );
    }
    let cs = u64::MAX - 2;
    assert_eq!(zstd_native::content_size(&header(cs)), Ok(Some(cs)));
}

/// Upstream's golden frames (`tests/golden-decompression*` of zstd 1.6.0):
/// the valid ones decode like libzstd, the invalid ones fail, in every API.
#[test]
fn golden_frames() {
    let tests =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/zstd/tests");
    let frames = |dir: &str| -> Vec<(String, Vec<u8>)> {
        let dir = tests.join(dir);
        let entries = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{}: {e} (git submodule update --init)", dir.display()));
        let v: Vec<_> = entries
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "zst"))
            .map(|p| (p.display().to_string(), std::fs::read(&p).unwrap()))
            .collect();
        assert!(!v.is_empty(), "no frames in {}", dir.display());
        v
    };
    for (name, src) in frames("golden-decompression") {
        let c = c_one_shot(&src, None).expect(&name);
        for r in native_all(&src) {
            assert!(r.as_ref() == Ok(&c), "{name}: {:?}", r.map(|v| v.len()));
        }
    }
    for (name, src) in frames("golden-decompression-errors") {
        assert!(c_one_shot(&src, None).is_err(), "{name}");
        for r in native_all(&src) {
            assert!(r.is_err(), "{name}: {:?}", r.map(|v| v.len()));
        }
    }
}

/// Frames with single-symbol sequence tables are rejected, but dictionaries
/// with them still load and compress to libzstd 1.6.0's bytes: they change
/// when zstd-native follows the next libzstd release (#150).
#[test]
fn dictionary_with_single_symbol_tables() {
    let dict = [
        &hex("37a4 30ec 2a00 0000")[..],       // magic, ID 42
        &hex("8010"),                          // Huffman: symbols 0 and 1, 1 bit each
        &hex("f003 f003 f003"),                // OF, ML, LL: only symbol 0
        &hex("0100 0000 0400 0000 0800 0000"), // repeat offsets
        b"The dictionary's content, matched by the frame below.",
    ]
    .concat();
    let data = b"The dictionary's content, matched by the frame below. And more.".repeat(3);
    for level in [1, 3, 9, 19] {
        let c = zstd::bulk::Compressor::with_dictionary(level, &dict)
            .and_then(|mut c| c.compress(&data))
            .expect("libzstd 1.6.0 takes the dictionary");
        let n = zstd_native::Compressor::with_dictionary(level, &dict)
            .and_then(|mut n| n.compress(&data))
            .expect("zstd-native takes the dictionary");
        assert!(n == c, "level {level}: output differs from libzstd's");
        assert_eq!(native_one_shot(&c, Some(&dict)).as_ref(), Ok(&data));
        assert_eq!(native_stream(&c, Some(&dict), 1).as_ref(), Ok(&data));
    }
}
