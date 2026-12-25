//! The seekable format: arbitrary data in frames of arbitrary sizes must
//! give the file of libzstd's `contrib/seekable_format`. Then the seek
//! table's entries are changed and bytes are replaced or cut off: whatever
//! `SeekTable` and `SeekableDecoder` accept, libzstd's reader must accept
//! with the same frames and content, and reads from any position must give
//! that content.
#![no_main]

use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::sync::LazyLock;

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use zstd_native::{SeekTable, SeekableDecoder, SeekableEncoder};
use zstd_native_fuzz::{Content, OUT_CAP, first_diff, samples};
use zstd_safe::seekable::{Seekable, SeekableCStream};
use zstd_safe::{InBuffer, OutBuffer};

/// The most content read from a damaged file.
const CAP: usize = OUT_CAP / 8;

#[derive(Arbitrary, Debug)]
enum Edit {
    /// Adds to a number of an entry: which entry, which number, how much.
    Entry(u8, u8, i8),
    /// Makes an entry cover the next one's frame too, which becomes empty.
    Merge(u8),
    /// Replaces a byte, counted from the start.
    Byte(u16, u8),
    /// Replaces a byte, counted from the end.
    End(u8, u8),
    /// Cuts bytes off the start.
    Cut(u8),
}

#[derive(Arbitrary, Debug)]
struct Input {
    /// Positions and lengths to read. An odd position is a distance back
    /// from where the last read ended. (First, so that short inputs have
    /// them.)
    reads: Vec<(u32, u16)>,
    edits: Vec<Edit>,
    checksums: bool,
    max_frame_n: u16,
    level_n: u8,
    /// Lengths of the pieces written, and whether each ends a frame.
    pieces: Vec<(u16, bool)>,
    source: Content,
    /// Less text before the data (none at 255).
    no_text: u8,
    data: Vec<u8>,
}

/// The pieces of `data`: at most 12, and the rest.
fn split<'a>(input: &Input, data: &'a [u8]) -> Vec<(&'a [u8], bool)> {
    let mut left = data;
    let mut v = Vec::new();
    for &(n, end) in input.pieces.iter().take(12) {
        let piece;
        (piece, left) = left.split_at(usize::from(n).min(left.len()));
        v.push((piece, end));
    }
    v.push((left, false));
    v
}

/// Content for the inputs that have little of their own.
fn text() -> &'static [u8] {
    static TEXT: LazyLock<Vec<u8>> = LazyLock::new(|| samples(176, 200).concat());
    &TEXT[..255 * 20]
}

fn c_encode(pieces: &[(&[u8], bool)], level: i32, max: u32, checksums: bool) -> Vec<u8> {
    let mut s = SeekableCStream::create();
    s.init(level, checksums, max).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 17];
    let mut frame = 0;
    for &(piece, end) in pieces {
        let mut input = InBuffer::around(piece);
        while input.pos() < piece.len() {
            let mut o = OutBuffer::around(&mut buf[..]);
            s.compress_stream(&mut o, &mut input).unwrap();
            out.extend_from_slice(o.as_slice());
        }
        frame += piece.len();
        if max != 0 {
            frame %= max as usize;
        }
        // `end_frame` does nothing in a frame without content, where
        // `ZSTD_seekable_endFrame` writes an empty frame.
        let mut open = end && frame != 0;
        if end {
            frame = 0;
        }
        while open {
            let mut o = OutBuffer::around(&mut buf[..]);
            let left = s.end_frame(&mut o).unwrap();
            out.extend_from_slice(o.as_slice());
            open = left != 0;
        }
    }
    loop {
        let mut o = OutBuffer::around(&mut buf[..]);
        let left = s.end_stream(&mut o).unwrap();
        out.extend_from_slice(o.as_slice());
        if left == 0 {
            return out;
        }
    }
}

fn edit(file: &mut Vec<u8>, e: &Edit, frames: usize, checksums: bool) {
    let size = if checksums { 12 } else { 8 };
    let numbers = |i: u8| (file.len() - 9).checked_sub((frames - usize::from(i) % frames) * size);
    let get = |f: &[u8], at: usize| u32::from_le_bytes(f[at..at + 4].try_into().unwrap());
    match *e {
        Edit::Entry(i, field, by) => {
            let Some(at) = numbers(i) else { return };
            let at = at + usize::from(field) % (size / 4) * 4;
            let v = get(file, at).wrapping_add_signed(by.into());
            file[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        Edit::Merge(i) => {
            if usize::from(i) % frames == frames - 1 {
                return;
            }
            let Some(at) = numbers(i) else { return };
            for at in [at, at + 4] {
                let v = get(file, at).wrapping_add(get(file, at + size));
                file[at..at + 4].copy_from_slice(&v.to_le_bytes());
                file[at + size..at + size + 4].fill(0);
            }
        }
        Edit::Byte(at, v) => {
            let at = usize::from(at) % file.len();
            file[at] = v;
        }
        Edit::End(at, v) => {
            let at = file.len() - 1 - usize::from(at) % file.len();
            file[at] = v;
        }
        Edit::Cut(n) => {
            // the footer stays, for the edits after it
            let n = usize::from(n).min(file.len() - 9);
            file.drain(..n);
        }
    }
}

/// `SeekTable` gives what libzstd's reader does.
fn check_table(file: &[u8], offsets: &[(u32, u16)]) {
    let Ok(t) = SeekTable::parse(file) else {
        return;
    };
    let mut c = Seekable::create();
    c.init_buff(file)
        .expect("zstd-native accepts a seek table libzstd rejects");
    assert_eq!(t.len(), c.num_frames() as usize);
    for i in 0..t.len() {
        let (f, n) = (t.frame(i).unwrap(), i as u32);
        assert_eq!(f.compressed.start, c.frame_compressed_offset(n).unwrap());
        assert_eq!(
            f.decompressed.start,
            c.frame_decompressed_offset(n).unwrap()
        );
    }
    for &(at, _) in offsets.iter().take(8) {
        if let Some(i) = t.frame_at(at.into()) {
            assert_eq!(i, c.offset_to_frame_index(at.into()) as usize, "{at}");
        }
    }
}

fuzz_target!(|input: Input| {
    let mut data = text()[..usize::from(!input.no_text) * 20].to_vec();
    data.extend(input.data.iter().take(60 << 10));
    let (data, _) = input.source.build(&data, 16 << 10);
    let data = &data[..];
    // Levels -7 to 12: a frame size of 1 GiB asks for large tables. Files
    // to damage take a fast one, since then the decoder is what matters.
    let level = match input.edits.is_empty() {
        true => i32::from(input.level_n % 20) - 7,
        false => 1,
    };
    // At most 16 frames, and those that the pieces end.
    let max = match input.max_frame_n {
        // (no limit: slow, because of the tables)
        u16::MAX => 0,
        n => u32::from(n).max(data.len() as u32 / 16 + 1),
    };
    let pieces = split(&input, data);
    let mut e = SeekableEncoder::new(Vec::new(), level, max).unwrap();
    e.set_table_checksums(input.checksums).unwrap();
    for &(piece, end) in &pieces {
        e.write_all(piece).unwrap();
        if end {
            e.end_frame().unwrap();
        }
    }
    let mut file = e.finish().unwrap();
    let want = c_encode(&pieces, level, max, input.checksums);
    assert!(
        file == want,
        "the file differs from libzstd's: {}",
        first_diff(&file, &want)
    );
    assert!(
        zstd_native::decompress(&file).unwrap() == data,
        "round trip differs"
    );

    let frames = SeekTable::parse(&file).unwrap().len();
    for e in input.edits.iter().take(8) {
        edit(&mut file, e, frames, input.checksums);
    }
    check_table(&file, &input.reads);

    let Ok(mut d) = SeekableDecoder::new(Cursor::new(&file)) else {
        assert!(!input.edits.is_empty(), "an intact file is rejected");
        return;
    };
    let mut all = Vec::new();
    let whole = (&mut d).take(CAP as u64).read_to_end(&mut all);
    let ok = whole.is_ok() && all.len() < CAP;
    if input.edits.is_empty() {
        assert!(ok && all == data, "an intact file isn't read: {whole:?}");
    }
    if ok {
        assert_eq!(all.len() as u64, d.seek_table().decompressed_size());
        let mut c = Seekable::create();
        c.init_buff(&file)
            .expect("zstd-native accepts a file libzstd rejects");
        let mut out = vec![0u8; all.len() + 1];
        let n = c
            .decompress(&mut out[..], 0)
            .unwrap_or_else(|e| panic!("only zstd-native reads: {}", zstd_safe::get_error_name(e)));
        assert!(
            out[..n] == all,
            "content differs from libzstd's: {}",
            first_diff(&all, &out[..n])
        );
    }
    // On the same reader, also after an error.
    for &(at, n) in input.reads.iter().take(8) {
        let at = match at as usize / 2 {
            back if at % 2 == 1 => {
                (d.stream_position().unwrap() as usize).saturating_sub(back % 256)
            }
            at => at % (all.len() + 10),
        };
        // (64 bytes for an input that ends before it)
        let n = n ^ 64;
        d.seek(SeekFrom::Start(at as u64)).unwrap();
        let mut got = Vec::new();
        let r = (&mut d).take(n.into()).read_to_end(&mut got);
        if ok {
            r.expect("a part of a readable file isn't readable");
            let want = &all[at.min(all.len())..all.len().min(at + usize::from(n))];
            assert!(got == want, "read of {n} bytes at {at} differs");
        }
    }
});
