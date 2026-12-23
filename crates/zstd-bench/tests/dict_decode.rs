//! Decoding with dictionaries, against libzstd: zstd-format (trained) and
//! raw content dictionaries, frames of every size class (one block, many
//! blocks), one-shot and streaming, a decompressor switching dictionaries
//! between frames (each switch makes the dictionary "cold": the first
//! block reads the dictionary's tables in place, with the cold-dictionary
//! loads and the prefetching sequence loop), clones of one dictionary
//! shared by threads, and the first block's entropy modes the frames
//! cover (the dictionary's tables used as they are, or partly replaced).

use zstd::zstd_safe::{DCtx, DDict, InBuffer, OutBuffer};
use zstd_bench::{Rng, log_corpus, source_corpus};
use zstd_native::{Decompressor, Dictionary, Error, StreamDecoder};

struct Frame {
    /// Index in the dictionaries, `None` without one.
    dict: Option<usize>,
    data: Vec<u8>,
    comp: Vec<u8>,
}

/// Two trained dictionaries (different IDs and tables) and raw content.
fn dictionaries() -> Vec<Vec<u8>> {
    let log = log_corpus(2 << 20);
    let src = source_corpus();
    let log_samples: Vec<&[u8]> = log.chunks(2000).collect();
    let src_samples: Vec<&[u8]> = src.chunks(1500).take(1500).collect();
    vec![
        zstd::dict::from_samples(&log_samples, 32 << 10).unwrap(),
        zstd::dict::from_samples(&src_samples, 16 << 10).unwrap(),
        src[300_000..320_000].to_vec(),
    ]
}

/// Frames for every dictionary (and none) at a spread of levels and sizes:
/// libzstd keeps a dictionary's tables (repeat modes, treeless literals)
/// or replaces some of them.
fn frames(dicts: &[Vec<u8>]) -> Vec<Frame> {
    let log = log_corpus(4 << 20);
    let src = source_corpus();
    let (levels, sizes): (&[i32], &[usize]) = if cfg!(miri) {
        (&[3], &[700])
    } else {
        (
            &[-1, 1, 3, 6, 9, 13, 19],
            &[30, 500, 1500, 2500, 4096, 8000, 20_000, 300_000],
        )
    };
    let mut r = Rng::new(80);
    let mut v = Vec::new();
    for (di, dict) in dicts.iter().map(Some).chain([None]).enumerate() {
        for &level in levels {
            for &n in sizes {
                // Mostly data like the dictionary's (the log corpus for the
                // first, the source for the others), so its tables fit.
                let corpus = if (di == 0) == (r.below(4) != 0) {
                    &log
                } else {
                    &src
                };
                let at = r.below((corpus.len() - n) as u64) as usize;
                let data = corpus[at..at + n].to_vec();
                let comp = match dict {
                    Some(d) => zstd::bulk::Compressor::with_dictionary(level, d)
                        .unwrap()
                        .compress(&data)
                        .unwrap(),
                    None => zstd::bulk::compress(&data, level).unwrap(),
                };
                let dict = dict.map(|_| di);
                v.push(Frame { dict, data, comp });
            }
        }
    }
    v
}

/// libzstd's output for `f` (with a `DDict`, as the cold-dictionary case).
fn c_decode(f: &Frame, dicts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0u8; f.data.len() + 64];
    let mut dctx = DCtx::create();
    let n = match f.dict {
        Some(d) => {
            let ddict = DDict::create(&dicts[d]);
            dctx.decompress_using_ddict(&mut out[..], &f.comp, &ddict)
        }
        None => dctx.decompress(&mut out[..], &f.comp),
    }
    .unwrap();
    out.truncate(n);
    out
}

/// The first compressed block's literals type (with 1 or 4 streams) and
/// sequence modes, as a label.
fn first_block_modes(comp: &[u8]) -> Option<String> {
    let fhd = comp[4];
    let single = (fhd >> 5) & 1 == 1;
    let did = [0, 1, 2, 4][(fhd & 3) as usize];
    let fcs = [usize::from(single), 2, 4, 8][(fhd >> 6) as usize];
    let mut p = 5 + usize::from(!single) + did + fcs;
    loop {
        let bh = u32::from_le_bytes([comp[p], comp[p + 1], comp[p + 2], 0]);
        let (last, btype, bsize) = (bh & 1 == 1, (bh >> 1) & 3, (bh >> 3) as usize);
        p += 3;
        if btype == 2 {
            break;
        }
        if last {
            return None;
        }
        p += if btype == 1 { 1 } else { bsize };
    }
    let b = &comp[p..];
    let (lt, lhl) = (b[0] & 3, (b[0] >> 2) & 3);
    let (lh, csize) = if lt < 2 {
        let (lh, n) = match lhl {
            1 => (2, (u16::from_le_bytes([b[0], b[1]]) >> 4) as usize),
            3 => (3, (u32::from_le_bytes([b[0], b[1], b[2], 0]) >> 4) as usize),
            _ => (1, (b[0] >> 3) as usize),
        };
        (lh, if lt == 0 { n } else { 1 })
    } else {
        let h = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
        match lhl {
            0 | 1 => (3, (h >> 14) & 0x3FF),
            2 => (4, h >> 18),
            _ => (5, (h >> 22) + ((b[4] as usize) << 10)),
        }
    };
    let lits = match (lt, lhl) {
        (3, 0) => "treeless-1",
        (3, _) => "treeless-4",
        (2, _) => "huffman",
        _ => "raw/rle",
    };
    let s = &b[lh + csize..];
    let (nb, ip) = match s[0] {
        0xFF => (1, 3),
        b if b > 0x7F => (1, 2),
        b => (usize::from(b), 1),
    };
    let seqs = if nb == 0 {
        "none"
    } else {
        match s[ip] >> 2 {
            0x3F => "repeat",
            m if m & 0x30 == 0x30 || m & 0xC == 0xC || m & 3 == 3 => "partial-repeat",
            _ => "new",
        }
    };
    Some(format!("{lits}/{seqs}"))
}

#[test]
fn matches_libzstd() {
    let dicts = dictionaries();
    let frames = frames(&dicts);
    let parsed: Vec<Dictionary> = dicts.iter().map(|d| Dictionary::new(d).unwrap()).collect();
    assert_ne!(parsed[0].id(), parsed[1].id());
    let mut modes = std::collections::BTreeSet::new();
    for (i, f) in frames.iter().enumerate() {
        assert!(c_decode(f, &dicts) == f.data, "libzstd, frame {i}");
        if f.dict.is_some_and(|d| d < 2)
            && let Some(m) = first_block_modes(&f.comp)
        {
            modes.insert(m);
        }
    }
    if !cfg!(miri) {
        // The ways a block can start from a dictionary's tables.
        for want in [
            "treeless-1/repeat",
            "treeless-4/repeat",
            "treeless-1/partial-repeat",
            "huffman/repeat",
        ] {
            assert!(modes.contains(want), "no {want} frame in {modes:?}");
        }
    }

    // One decompressor switching dictionaries (or keeping the same one)
    // between frames, in a random order; every sequence loop.
    let mut r = Rng::new(7);
    let mut dec = Decompressor::new();
    let mut installed = None;
    for round in 0..if cfg!(miri) { 2 } else { 5 } {
        zstd_native::__private::set_seq_loop(match round {
            0 => None,
            1 => Some(true),
            _ => Some(false),
        });
        // The asm fused loop (where the CPU has BMI2) and the Rust one.
        zstd_native::__private::set_seq_asm(Some(round % 2 == 0));
        for _ in 0..frames.len() {
            let i = r.below(frames.len() as u64) as usize;
            let f = &frames[i];
            if installed != Some(f.dict) || r.below(4) == 0 {
                dec.set_dictionary(f.dict.map(|d| parsed[d].clone()));
                installed = Some(f.dict);
            }
            if r.below(2) == 0 {
                let got = dec.decompress(&f.comp).unwrap();
                assert!(got == f.data, "frame {i} round {round}");
            } else {
                let mut out = vec![0u8; f.data.len()];
                assert_eq!(dec.decompress_to_slice(&f.comp, &mut out), Ok(f.data.len()));
                assert!(out == f.data, "frame {i} round {round} (slice)");
            }
        }
    }
    zstd_native::__private::set_seq_loop(None);
    zstd_native::__private::set_seq_asm(None);

    // A wrong dictionary (or none) for a frame with a dictionary ID.
    for f in &frames {
        if f.dict.is_some_and(|d| d < 2) {
            let other = parsed[1 - f.dict.unwrap()].clone();
            dec.set_dictionary(Some(other));
            assert_eq!(dec.decompress(&f.comp), Err(Error::DictionaryMismatch));
            dec.set_dictionary(None);
            assert_eq!(dec.decompress(&f.comp), Err(Error::DictionaryMismatch));
        }
    }
}

/// A dictionary parsed for each frame and dropped after it (libzstd's
/// `ZSTD_createDDict` + `ZSTD_freeDDict` per frame: the allocator often
/// gives the next one the same address, which counts as warm, as in
/// libzstd), or dropped only when the next one replaces it (always cold);
/// frames up to 300 KB, so first blocks with 128 KiB of literals.
#[test]
fn parsed_for_each_frame() {
    let dicts = dictionaries();
    let frames = frames(&dicts);
    let mut dec = Decompressor::new();
    for keep in [false, true] {
        for (i, f) in frames.iter().enumerate() {
            let Some(d) = f.dict else { continue };
            dec.set_dictionary(Some(Dictionary::new(&dicts[d]).unwrap()));
            let mut out = vec![0u8; f.data.len()];
            assert_eq!(dec.decompress_to_slice(&f.comp, &mut out), Ok(f.data.len()));
            assert!(out == f.data, "frame {i} keep {keep}");
            if !keep {
                dec.set_dictionary(None);
            }
        }
    }
}

/// Every frame of one dictionary concatenated, through a fresh decompressor
/// and a stream decoder (random input and output pieces).
#[test]
fn concatenated_frames_and_streaming() {
    let dicts = dictionaries();
    let frames = frames(&dicts);
    let mut r = Rng::new(11);
    for (d, dict) in dicts.iter().enumerate() {
        let mine: Vec<&Frame> = frames.iter().filter(|f| f.dict == Some(d)).collect();
        let comp: Vec<u8> = mine.iter().flat_map(|f| f.comp.iter().copied()).collect();
        let want: Vec<u8> = mine.iter().flat_map(|f| f.data.iter().copied()).collect();
        let parsed = Dictionary::new(dict).unwrap();
        let mut dec = Decompressor::with_dictionary(parsed.clone());
        assert!(dec.decompress(&comp).unwrap() == want, "dict {d}");

        let mut s = StreamDecoder::with_dictionary(parsed);
        let mut got = Vec::new();
        let mut out = vec![0u8; 1 << 17];
        let mut ip = 0;
        for step in 0.. {
            assert!(step < 1_000_000, "dict {d}: no progress");
            let inn = (1 + r.below(70_000) as usize).min(comp.len() - ip);
            let on = 1 + r.below(out.len() as u64) as usize;
            let p = s.decode(&comp[ip..ip + inn], &mut out[..on]).unwrap();
            ip += p.read;
            got.extend_from_slice(&out[..p.written]);
            if ip == comp.len() && p.written < on && p.at_frame_boundary {
                break;
            }
        }
        assert!(got == want, "dict {d} streamed");
    }
}

/// Clones of a dictionary share its tables: threads decoding at once.
#[test]
fn shared_between_threads() {
    let dicts = dictionaries();
    let frames = frames(&dicts);
    let parsed: Vec<Dictionary> = dicts.iter().map(|d| Dictionary::new(d).unwrap()).collect();
    std::thread::scope(|sc| {
        for t in 0..if cfg!(miri) { 2 } else { 4 } {
            let (frames, parsed) = (&frames, &parsed);
            sc.spawn(move || {
                let mut dec = Decompressor::new();
                for f in frames.iter().skip(t).step_by(2) {
                    dec.set_dictionary(f.dict.map(|d| parsed[d].clone()));
                    assert!(dec.decompress(&f.comp).unwrap() == f.data);
                }
            });
        }
    });
}

/// A frame with a 1 KiB window (no checksum, no dictionary ID): a raw
/// block of `fill` bytes, then a compressed block with one sequence (no
/// literals) whose 16-byte match starts 100 bytes before the end of the
/// dictionary, `fill + 100` bytes back. With the content size when
/// `with_size`.
fn dict_match_after(fill: usize, with_size: bool) -> Vec<u8> {
    let mut f = vec![0x28, 0xB5, 0x2F, 0xFD];
    if with_size {
        // 2-byte content size (stored minus 256), window 2^10.
        let cs = (fill + 16 - 256) as u16;
        f.extend_from_slice(&[0x40, 0x00]);
        f.extend_from_slice(&cs.to_le_bytes());
    } else {
        f.extend_from_slice(&[0x00, 0x00]);
    }
    // Raw blocks of at most the window (Block_Maximum_Size).
    let content: Vec<u8> = (0..fill).map(|i| b'a' + (i % 26) as u8).collect();
    for raw in content.chunks(1024) {
        f.extend_from_slice(&((raw.len() as u32) << 3).to_le_bytes()[..3]);
        f.extend_from_slice(raw);
    }
    // The offset value (offset + 3) in `n + 1` bits: code `n`, its `n`
    // extra bits, then the end mark. Literal length 0 and match length 16
    // (code 13) take no extra bits, and RLE tables no state bits.
    let ov = fill + 100 + 3;
    assert!((256..1 << 15).contains(&ov));
    let block = [
        0x00, // raw literals, none
        0x01, // one sequence
        0x54, // RLE literal lengths, offsets and match lengths
        0x00,
        ov.ilog2() as u8,
        13,
        ov as u8,
        (ov >> 8) as u8,
    ];
    f.extend_from_slice(&(((block.len() as u32) << 3) | 0b101).to_le_bytes()[..3]);
    f.extend_from_slice(&block);
    f
}

/// libzstd's streaming decoder with a raw content dictionary, fed `piece`
/// bytes at a time.
fn c_stream_dict(src: &[u8], dict: &[u8], piece: usize) -> Result<Vec<u8>, &'static str> {
    let mut d = DCtx::create();
    d.load_dictionary(dict)
        .map_err(zstd::zstd_safe::get_error_name)?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 4096];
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

/// zstd-native's streaming decoder fed `piece` bytes at a time into an
/// output of `out_len` bytes.
fn native_stream_dict(
    src: &[u8],
    dict: &Dictionary,
    piece: usize,
    out_len: usize,
) -> Result<Vec<u8>, Error> {
    let mut d = StreamDecoder::with_dictionary(dict.clone());
    let mut out = Vec::new();
    let mut buf = vec![0u8; out_len];
    for chunk in src.chunks(piece) {
        let mut input = chunk;
        loop {
            let p = d.decode(input, &mut buf)?;
            input = &input[p.read..];
            out.extend_from_slice(&buf[..p.written]);
            if input.is_empty() && p.written < buf.len() {
                break;
            }
        }
    }
    assert!(d.at_frame_boundary());
    Ok(out)
}

/// Once a frame's output fills its window, a match can't reach the
/// dictionary any more in streaming (libzstd 1.6.0's `ZSTD_checkContinuity`,
/// meta/zstd#5023). Until then all of the dictionary is reachable, at any
/// offset. libzstd 1.6.0's one-shot decoding (`ZSTD_decompressDCtx`, and its
/// streaming shortcut: the whole frame, with a content size, in one input
/// and room for it in the output) keeps the whole dictionary; zstd-native's
/// doesn't, like libzstd's after 1.6.0 (meta/zstd#5226).
#[test]
fn dictionary_out_of_reach_after_a_full_window() {
    let raw: Vec<u8> = (0..2000u32).map(|i| (i * 7 + i / 13) as u8).collect();
    let dict = Dictionary::raw(&raw);
    let c160 = zstd::zstd_safe::version_number() >= 10600;
    for with_size in [false, true] {
        for fill in [1000, 1023, 1024, 1500] {
            let src = dict_match_after(fill, with_size);
            let mut want: Vec<u8> = (0..fill).map(|i| b'a' + (i % 26) as u8).collect();
            want.extend_from_slice(&raw[raw.len() - 100..raw.len() - 84]);
            let what = format!("fill {fill}, content size {with_size}");
            let live = fill < 1024;

            // One-shot: always the whole dictionary in libzstd 1.6.0.
            let mut c = DCtx::create();
            let mut got = vec![0u8; fill + 16];
            let n = c
                .decompress_using_dict(&mut got[..], &src, &raw)
                .unwrap_or_else(|e| panic!("{what}: libzstd one-shot {e}"));
            assert_eq!(&got[..n], &want[..], "{what}: libzstd one-shot");
            let mut dec = Decompressor::with_dictionary(dict.clone());
            let n = dec.decompress(&src);
            if live {
                assert_eq!(n.as_deref(), Ok(&want[..]), "{what}: one-shot");
            } else {
                assert_eq!(n, Err(Error::Corrupted), "{what}: one-shot");
            }

            // libzstd's streaming stages (byte by byte), and its shortcut.
            let c_bytes = c_stream_dict(&src, &raw, 1);
            if live || !c160 {
                assert_eq!(c_bytes.as_deref(), Ok(&want[..]), "{what}: libzstd stream");
            } else {
                assert!(c_bytes.is_err(), "{what}: libzstd stream");
            }
            let c_whole = c_stream_dict(&src, &raw, src.len());
            if with_size || live || !c160 {
                assert_eq!(c_whole.as_deref(), Ok(&want[..]), "{what}: libzstd whole");
            } else {
                assert!(c_whole.is_err(), "{what}: libzstd whole");
            }

            // zstd-native's streaming decoder, buffered (small output) or
            // direct, in any input pieces: never more lenient than
            // libzstd's streaming stages.
            for piece in [1, 7, src.len()] {
                for out_len in [100, 4096] {
                    let n = native_stream_dict(&src, &dict, piece, out_len);
                    let how = format!("{what}: piece {piece}, output {out_len}");
                    if live {
                        assert_eq!(n.as_deref(), Ok(&want[..]), "{how}");
                    } else {
                        assert_eq!(n, Err(Error::Corrupted), "{how}");
                    }
                }
            }
            let mut r = zstd_native::Decoder::with_dictionary(&src[..], dict.clone());
            let mut got = Vec::new();
            let res = std::io::Read::read_to_end(&mut r, &mut got);
            assert_eq!(res.is_ok(), live, "{what}: io::Read {res:?}");
        }
    }
}

/// A frame with a 1 KiB window: raw blocks of the sizes `blocks` of
/// `content`, then a block of `lits` more bytes of it (raw literals) and a
/// 16-byte match at `offset`.
fn match_at(content: &[u8], blocks: &[usize], lits: usize, offset: usize) -> Vec<u8> {
    let mut f = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x00];
    let mut at = 0;
    for &n in blocks {
        f.extend_from_slice(&((n as u32) << 3).to_le_bytes()[..3]);
        f.extend_from_slice(&content[at..at + n]);
        at += n;
    }
    // As in `dict_match_after`; literal length codes under 16 take no
    // extra bits.
    let ov = offset + 3;
    assert!((256..1 << 15).contains(&ov) && lits < 16);
    let mut block = vec![(lits as u8) << 3];
    block.extend_from_slice(&content[at..at + lits]);
    block.extend_from_slice(&[0x01, 0x54, lits as u8, ov.ilog2() as u8, 13]);
    block.extend_from_slice(&(ov as u16).to_le_bytes());
    f.extend_from_slice(&(((block.len() as u32) << 3) | 0b101).to_le_bytes()[..3]);
    f.extend_from_slice(&block);
    f
}

/// A block reaches the last window of output before it, plus its own; the
/// whole dictionary while it starts before a window of output, none of it
/// after (upstream's `test_decompressClipHistory`, meta/zstd#5226). Every
/// API draws the line at the same byte, whatever the buffers.
#[test]
fn history_is_clipped_to_the_window() {
    let mut x = 0xC119u32;
    let mut random = |n: usize| -> Vec<u8> {
        std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .take(n)
        .collect()
    };
    let content = random(16 << 10);
    let dict = random(64);
    let no_dict: &[u8] = &[];
    // Blocks before the match's, its literals, the furthest valid offset.
    // The window buffer wraps after three full blocks.
    let mut cases = vec![];
    for blocks in [
        &[1024][..],
        &[1024, 1],
        &[1024, 1024],
        &[1024, 1024, 500],
        &[1024, 1024, 1024],
        &[1024, 1024, 1024, 256],
        &[1024, 1024, 1024, 1024, 1023],
        &[1024, 1024, 1024, 1024, 1024, 1024, 1024, 3],
    ] {
        for lits in [0, 1, 4, 15] {
            cases.push((blocks, lits, no_dict, 1024 + lits));
            cases.push((blocks, lits, &dict[..], 1024 + lits));
        }
    }
    for lits in [0, 1, 4, 15] {
        cases.push((&[1023], lits, &dict[..], 1023 + lits + 64));
        cases.push((&[1000], lits, &dict[..], 1000 + lits + 64));
        cases.push((&[1000, 23], lits, &dict[..], 1023 + lits + 64));
        cases.push((&[1023], lits, no_dict, 1023 + lits));
        cases.push((&[500, 100], lits, no_dict, 600 + lits));
    }
    for (blocks, lits, dict, max) in cases {
        let d = Dictionary::raw(dict);
        for offset in [max - 1, max, max + 1, max + 40, max + 2000] {
            let what = format!(
                "blocks {blocks:?}, literals {lits}, dictionary {}, offset {offset}",
                dict.len()
            );
            let src = match_at(&content, blocks, lits, offset);
            let end = blocks.iter().sum::<usize>() + lits;
            let want = (offset <= max).then(|| {
                let mut v = [dict, &content[..end]].concat();
                for _ in 0..16 {
                    v.push(v[v.len() - offset]);
                }
                v.split_off(dict.len())
            });
            let check = |got: Result<Vec<u8>, Error>, api: &str| {
                assert_eq!(got, want.clone().ok_or(Error::Corrupted), "{what}: {api}");
            };
            check(
                Decompressor::with_dictionary(d.clone()).decompress(&src),
                "one-shot",
            );
            // Output appended after other bytes: they aren't history.
            let mut v = vec![7u8; 5000];
            let r = Decompressor::with_dictionary(d.clone()).decompress_append(&src, &mut v);
            check(r.map(|_| v.split_off(5000)), "append");
            for piece in [1, 7, 1500, src.len()] {
                for out_len in [100, 1500, 16 << 10] {
                    check(
                        native_stream_dict(&src, &d, piece, out_len),
                        &format!("piece {piece}, output {out_len}"),
                    );
                }
            }
            if let Some(want) = &want {
                // libzstd accepts them, with the same output.
                let mut got = vec![0u8; want.len()];
                let n = DCtx::create()
                    .decompress_using_dict(&mut got[..], &src, dict)
                    .unwrap_or_else(|e| panic!("{what}: libzstd one-shot {e}"));
                assert_eq!(&got[..n], &want[..], "{what}: libzstd one-shot");
                for piece in [1, src.len()] {
                    let c = c_stream_dict(&src, dict, piece);
                    assert_eq!(c.as_ref(), Ok(want), "{what}: libzstd stream {piece}");
                }
            }
        }
    }
}
