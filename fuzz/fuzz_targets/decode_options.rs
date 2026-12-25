//! The decoder's options: frames without magic numbers, ignored checksums
//! and dictionaries chosen by ID, on arbitrary bytes and on libzstd's
//! frames, intact or damaged. Whatever zstd-native accepts, libzstd must
//! accept with the same options and output, one-shot and streaming; intact
//! frames that libzstd decodes, zstd-native must decode too.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use zstd::zstd_safe::{CDict, CParameter, DCtx, DDict, DParameter};
use zstd_native::{Decompressor, Dictionary, StreamDecoder};
use zstd_native_fuzz::{
    DictSpec, ExtraN, OUT_CAP, RawCCtx, Rng, c_dctx, c_decompress_with, c_stream_decode_with,
    chunk_sizes, first_diff, level_from, native_stream_decode_with,
};

/// The most output compared (a call allocates it).
const CAP: usize = OUT_CAP / 8;

/// The bytes at the end of a dictionary that `Dict::tail` replaces.
const TAIL: usize = 64;

#[derive(Arbitrary, Debug)]
struct Dict {
    spec: DictSpec,
    /// The ID of a dictionary in zstd's format: 1 to 3, or 0 its own.
    /// Often the same for several.
    id: u8,
    /// Unless 0, other content at the end.
    tail: u8,
}

impl Dict {
    fn bytes(&self) -> Option<Vec<u8>> {
        let mut d = self.spec.bytes()?.into_owned();
        if !self.id.is_multiple_of(4)
            && d.starts_with(&0xEC30_A437u32.to_le_bytes())
            && d.len() >= 8
        {
            d[4..8].copy_from_slice(&u32::from(self.id % 4).to_le_bytes());
        }
        if self.tail != 0 && d.len() >= TAIL {
            let at = d.len() - TAIL;
            let mut r = Rng::new(self.tail.into());
            d[at..].fill_with(|| r.next_u64() as u8);
        }
        Some(d)
    }
}

#[derive(Arbitrary, Debug)]
struct Frame {
    level_n: u8,
    /// Bit 0 a checksum, bit 1 no dictionary ID, bit 2 a wrong checksum,
    /// bit 3 the other format than the decoder's, bit 4 the end of the
    /// dictionary as content.
    flags: u8,
    /// One of the dictionaries, or none.
    dict_n: u8,
    len: u16,
}

#[derive(Arbitrary, Debug)]
enum Source {
    Bytes,
    /// `data` compressed by libzstd, then bytes replaced.
    Frames(Vec<Frame>, Vec<(u16, u8)>),
}

#[derive(Arbitrary, Debug)]
struct Input {
    /// Bit 0 no magic numbers, bit 1 ignored checksums.
    options: u8,
    dicts: Vec<Dict>,
    source: Source,
    in_sizes: Vec<u16>,
    out_sizes: Vec<u16>,
    asm: bool,
    data: Vec<u8>,
}

/// The frames, and their content if nothing is damaged.
fn compress(
    frames: &[Frame],
    dicts: &[Vec<u8>],
    mut data: &[u8],
    magicless: bool,
) -> (Vec<u8>, Vec<u8>) {
    let (mut out, mut content) = (Vec::new(), Vec::new());
    for f in frames.iter().take(4) {
        let piece;
        (piece, data) = data.split_at(usize::from(f.len).min(data.len()));
        let level = level_from(f.level_n);
        let dict = dicts.get(usize::from(f.dict_n) % (dicts.len() + 1));
        let piece = match dict {
            Some(d) if f.flags & 16 != 0 => &d[d.len().saturating_sub(TAIL)..],
            _ => piece,
        };
        let mut c = RawCCtx::create();
        c.set_parameter(CParameter::CompressionLevel(level))
            .unwrap();
        c.set_parameter(CParameter::ChecksumFlag(f.flags & 1 != 0))
            .unwrap();
        c.set_parameter(CParameter::DictIdFlag(f.flags & 2 == 0))
            .unwrap();
        c.set_extra(&ExtraN {
            flags_n: u8::from(magicless != (f.flags & 8 != 0)) << 1,
            ..ExtraN::default()
        })
        .unwrap();
        if let Some(d) = dict
            && CDict::try_create(d, level).is_some()
        {
            c.load_dictionary(d).unwrap();
        }
        let mut frame = Vec::with_capacity(zstd::zstd_safe::compress_bound(piece.len()));
        c.compress2(&mut frame, piece).unwrap();
        if f.flags & 5 == 5 {
            *frame.last_mut().unwrap() ^= 1 + (f.flags >> 5);
        }
        out.extend(frame);
        content.extend_from_slice(piece);
    }
    (out, content)
}

fuzz_target!(|input: Input| {
    let magicless = input.options & 1 != 0;
    let ignore_checksum = input.options & 2 != 0;
    let mut dicts = Vec::new();
    let mut native = Vec::new();
    let mut c_dicts = Vec::new();
    for bytes in input.dicts.iter().take(3).filter_map(Dict::bytes) {
        // zstd-native may be stricter than libzstd.
        let Ok(d) = Dictionary::new(&bytes) else {
            continue;
        };
        c_dicts.push(
            DDict::try_create(&bytes).expect("zstd-native accepts a dictionary libzstd rejects"),
        );
        native.push(d);
        dicts.push(bytes);
    }
    let (src, intact) = match &input.source {
        Source::Bytes => (input.data.clone(), None),
        Source::Frames(frames, edits) => {
            let (mut src, content) = compress(frames, &dicts, &input.data, magicless);
            if !src.is_empty() {
                for &(at, v) in edits.iter().take(8) {
                    let at = usize::from(at) % src.len();
                    src[at] = v;
                }
            }
            (src, edits.is_empty().then_some(content))
        }
    };
    if magicless {
        let _ = zstd_native::FrameHeader::parse_magicless(&src);
    }

    let c_context = || {
        let mut c: DCtx = c_dctx(magicless);
        c.set_parameter(DParameter::ForceIgnoreChecksum(ignore_checksum))
            .unwrap();
        c.set_parameter(DParameter::RefMultipleDDicts(true))
            .unwrap();
        for d in &c_dicts {
            c.ref_ddict(d).unwrap();
        }
        c
    };

    // One-shot.
    zstd_native::__private::set_asm(Some(input.asm));
    zstd_native::__private::set_seq_asm(Some(input.asm));
    let mut dec = Decompressor::new();
    dec.set_magicless(magicless);
    dec.set_ignore_checksum(ignore_checksum);
    dec.set_dictionaries(native.iter().cloned());
    let mut buf = vec![0u8; CAP];
    let one = dec.decompress_to_slice(&src, &mut buf).map(|n| &buf[..n]);
    let want = c_decompress_with(c_context(), &src, CAP, None);
    match (&one, &want) {
        (Ok(a), Ok(b)) => assert!(a == b, "one-shot output differs: {}", first_diff(a, b)),
        (Ok(_), Err(e)) => panic!("zstd-native accepts, libzstd rejects ({e})"),
        (Err(e), Ok(b)) => assert!(
            intact.as_ref() != Some(b),
            "zstd-native rejects intact frames: {e:?}"
        ),
        (Err(_), Err(_)) => {}
    }

    // Streaming.
    let mut dec = StreamDecoder::new();
    dec.set_magicless(magicless).unwrap();
    dec.set_ignore_checksum(ignore_checksum).unwrap();
    dec.set_dictionaries(native).unwrap();
    let in_sizes = chunk_sizes(&input.in_sizes);
    let out_sizes = chunk_sizes(&input.out_sizes);
    let n = native_stream_decode_with(dec, &src, &in_sizes, &out_sizes, CAP);
    zstd_native::__private::set_asm(None);
    zstd_native::__private::set_seq_asm(None);
    if n.capped {
        return;
    }
    let c = c_stream_decode_with(c_context(), &src, &in_sizes, &out_sizes, CAP);
    let common = n.output.len().min(c.output.len());
    assert!(
        n.output[..common] == c.output[..common],
        "streaming output differs from libzstd: {} (native {:?}, libzstd {:?})",
        first_diff(&n.output, &c.output),
        (n.complete, &n.error),
        (c.complete, &c.error)
    );
    if n.complete {
        assert!(
            c.error.is_none() && n.output.len() == c.output.len(),
            "zstd-native completes, libzstd doesn't: {:?}, {}",
            c.error,
            first_diff(&n.output, &c.output)
        );
        assert!(
            one.is_ok_and(|v| *v == n.output),
            "the one-shot decoder differs: {:?}",
            one.map(<[u8]>::len)
        );
    } else {
        // (the one-shot decoder has no window limit)
        assert!(
            one.is_err() || n.error.as_deref() == Some("WindowTooLarge"),
            "only the one-shot decoder accepts: {:?}",
            n.error
        );
    }
});
