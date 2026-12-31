//! Pure Rust Zstandard (zstd, RFC 8878) decompression and compression,
//! built to match or beat C libzstd 1.6.0 in speed. No C code, `no_std` +
//! `alloc` capable.
//!
//! "Native" means written in Rust: this is not a binding to the C library,
//! and it is unrelated to the Node.js addon of the same name and to zstd-jni
//! for Java. It has no dependencies and no build script. `unsafe` and x86-64
//! assembly are limited to the hot loops.
//!
//! # One-shot
//!
//! ```
//! // A frame holding "hello" as a raw block.
//! let compressed = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o'];
//! assert_eq!(zstd_native::decompress(&compressed)?, b"hello");
//! # Ok::<(), zstd_native::Error>(())
//! ```
//!
//! [`Decompressor`] keeps its tables and buffers between calls (and can
//! hold a [`Dictionary`]); [`decompress_to_slice`] writes into a buffer
//! you provide.
//!
//! # Streaming
//!
//! [`Decoder`] reads a zstd stream from any `std::io::Read` (frame after
//! frame), and `WriteDecoder` writes what it decompresses into a
//! `std::io::Write`; [`StreamDecoder`] is the push API underneath (input and output
//! in pieces of any size, no `std` needed).
//!
//! ```
//! use std::io::Read;
//! # let compressed: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x05, 0x29, 0x00, 0x00, b'h', b'e', b'l', b'l', b'o'];
//! let mut text = String::new();
//! zstd_native::Decoder::new(compressed).read_to_string(&mut text)?;
//! # assert_eq!(text, "hello");
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! # Compression
//!
//! [`compress`] (and [`Compressor`], [`compress_to_slice`]) produce the
//! same bytes as libzstd 1.6.0 at every level. [`Encoder`] compresses into
//! any `std::io::Write`, `ReadEncoder` what it reads from a
//! `std::io::Read`; [`StreamEncoder`] is the push API underneath
//! (libzstd's `ZSTD_compressStream2`, byte-identical for the same calls).
//! All of them take dictionaries too ([`compress_with_dictionary`],
//! [`Compressor::with_dictionary`], or an [`EncoderDictionary`] prepared
//! once), with libzstd's output; [`train_dictionary`] makes one from
//! samples. With `std`, [`Compressor`],
//! [`StreamEncoder`] and [`Encoder`] also compress with worker threads
//! (`set_workers`, libzstd's `ZSTD_c_nbWorkers`; `set_job_size` and
//! `set_overlap_log` cut the input into jobs, `set_rsyncable` where the
//! content says so), with libzstd's multithreaded output. Their `set_checksum` ends frames with a content
//! checksum (`ZSTD_c_checksumFlag`, off by default).
//!
//! ```
//! use std::io::Write;
//! let mut enc = zstd_native::Encoder::new(Vec::new(), 3);
//! enc.write_all(b"hello, hello, hello")?;
//! let compressed = enc.finish()?;
//! assert_eq!(zstd_native::decompress(&compressed).unwrap(), b"hello, hello, hello");
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! # Compression parameters
//!
//! Each level is a set of parameters, and [`Compressor`],
//! [`StreamEncoder`] and [`Encoder`] can override them one by one, as
//! libzstd's `ZSTD_CCtx_setParameter`: the [`Strategy`], the window, hash,
//! chain and search logs, the minimum match, the target length, the
//! [`LiteralCompression`] mode and [`LongDistanceMatching`] with its
//! settings (`set_ldm_*`). The output stays libzstd's for the same parameters.
//!
//! [`set_libzstd_identical(false)`](Compressor::set_libzstd_identical)
//! lets zstd-native make its own choices where they compress faster
//! (today the `fast` strategy of the negative levels, and one-shot frames
//! at the strategies `greedy` to `btlazy2`, levels 5-12): the frames are
//! valid zstd, which any decoder reads, but not libzstd's bytes.
//!
//! ```
//! use zstd_native::{Compressor, LiteralCompression, Strategy};
//! let data = b"parameters, parameters, parameters, ".repeat(100);
//!
//! let mut c = Compressor::new(5);
//! c.set_strategy(Some(Strategy::Lazy2));
//! c.set_window_log(18)?;
//! let tuned = c.compress(&data)?;
//!
//! let mut fast = Compressor::new(-3);
//! fast.set_libzstd_identical(false);
//! let own = fast.compress(&data)?;
//!
//! assert_eq!(zstd_native::decompress(&tuned)?, data);
//! assert_eq!(zstd_native::decompress(&own)?, data);
//! # let _ = LiteralCompression::Auto;
//! # Ok::<(), zstd_native::Error>(())
//! ```
//!
//! # Patches
//!
//! A [`Prefix`] is data to compress one frame against, such as the
//! previous version of a file (the CLI's `--patch-from`): `set_prefix` on
//! the three encoders, and [`Decompressor::decompress_with_prefix`].
//!
//! # Random access
//!
//! `SeekableEncoder` writes libzstd's seekable format: a normal zstd file of
//! independent frames, with a table of them at the end. `SeekableDecoder`
//! reads it from any position, and [`SeekTable`] gives the frames, for
//! example to decode them in parallel.
//!
//! # Compared with other zstd crates
//!
//! | Crate | Implementation | Compressed output |
//! |---|---|---|
//! | `zstd-native` | pure Rust | the same bytes as libzstd 1.6.0 |
//! | [`zstd`](https://crates.io/crates/zstd) | bindings to C libzstd, needs a C compiler | libzstd |
//! | [`structured-zstd`](https://crates.io/crates/structured-zstd) | pure Rust | its own |
//! | [`ruzstd`](https://crates.io/crates/ruzstd) | pure Rust, decompresses 3-7x slower than zstd-native | its own |
//!
//! Speed in MiB/s of uncompressed data, on one core of an AMD EPYC 7543
//! (x86-64, Zen 3), geometric mean over the 12 files of the Silesia corpus,
//! measured with zstd-native 0.5.1:
//!
//! | | zstd-native | C libzstd 1.6.0 (`zstd` crate) | structured-zstd 0.5.0 |
//! |---|---:|---:|---:|
//! | Compression, level 1 | 480 | 451 | 440 |
//! | Compression, level 3 (default) | 241 | 226 | 229 |
//! | Compression, level 9 | 73 | 61 | 66 |
//! | Compression, level 19 | 4.7 | 3.4 | 4.2 |
//! | Decompression, level 1 frames | 1571 | 1427 | 1457 |
//! | Decompression, level 3 frames | 1385 | 1283 | 1323 |
//! | Decompression, level 19 frames | 1444 | 1346 | 1355 |
//!
//! Single files differ: structured-zstd decompresses two of them up to 2%
//! faster at one level. ARM runs the Rust code without the assembly, and its speed hasn't
//! been measured. Methods and per-file figures are in
//! [BENCHMARK.md](https://github.com/zcsizmadia/zstd-native/blob/main/BENCHMARK.md).
//!
//! # Untrusted input
//!
//! Corrupt input returns an [`Error`] and never panics, but a few bytes can
//! decompress to gigabytes, and there is no limit by default. Set one with
//! [`decompress_with_limit`] or [`Decompressor::set_max_output_size`]:
//!
//! ```
//! use zstd_native::{Error, decompress_with_limit};
//! let compressed = zstd_native::compress(&[0; 5000], 3)?;
//! assert_eq!(decompress_with_limit(&compressed, 1000), Err(Error::OutputTooLarge));
//! # Ok::<(), zstd_native::Error>(())
//! ```
//!
//! # Frames
//!
//! [`frame_compressed_size`], [`decompress_bound`], [`decompressed_size`]
//! and [`FrameHeader`] tell about frames without decompressing them, and
//! [`SkippableFrame`] reads and writes the frames that hold other data.
//!
//! # Speed
//!
//! The hot loops (4-stream Huffman decoding, sequence decoding and
//! execution) are compiled twice, generic and with BMI2, and the CPU picks
//! one at run time (with `std`; without it the compile-time target
//! features decide). The `portable` feature forces the generic code.
#![no_std]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(any(feature = "std", test))]
extern crate std;

/// Aligns the code that follows to a 64-byte boundary plus `$pad` bytes
/// of `nop`, for the top of a hot loop (libzstd does the same before its
/// sequence loop). The hot loops' speed swings by a few percent with where
/// the linker puts them; this pins their placement to the function instead
/// of the whole binary. `$pad` is tuned per loop so that the loop's first
/// instruction (after the compiler's own preheader tail) lands where it
/// measured fastest. The padding runs once per loop entry.
macro_rules! align_hot_loop {
    ($pad:literal) => {
        #[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
        // SAFETY: an alignment directive and `nop`s; they touch no state.
        #[allow(unsafe_code, unused_unsafe)]
        unsafe {
            core::arch::asm!(
                ".p2align 6",
                concat!(".rept ", $pad),
                "nop",
                ".endr",
                options(nomem, nostack, preserves_flags)
            );
        }
    };
}

mod bits;
mod block;
mod cpu;
mod decoder;
mod dict;
mod enc;
mod error;
mod frame;
mod fse;
pub(crate) mod huf;
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
mod huf_asm;
mod inspect;
#[cfg(feature = "std")]
mod io;
mod prefix;
mod seekable;
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
mod seq_asm;
mod stream;
mod xxhash;

pub use decoder::{
    Decompressor, content_size, decompress, decompress_to_slice, decompress_with_limit,
};
pub use dict::Dictionary;
pub use enc::{
    CompressProgress, Compressor, DictionaryTrainer, EncoderDictionary, EndOp, LiteralCompression,
    LongDistanceMatching, Strategy, StreamEncoder, compress, compress_bound, compress_to_slice,
    compress_with_dictionary, train_dictionary,
};
pub use error::Error;
pub use frame::FrameHeader;
pub use inspect::{SkippableFrame, decompress_bound, decompressed_size, frame_compressed_size};
#[cfg(feature = "std")]
pub use io::{AutoFinishEncoder, Decoder, Encoder, ReadEncoder, WriteDecoder};
pub use prefix::Prefix;
pub use seekable::{SeekTable, SeekableFrame};
#[cfg(feature = "std")]
pub use seekable::{SeekableDecoder, SeekableEncoder};
pub use stream::{Progress, StreamDecoder};
pub use xxhash::xxh64;

#[doc(hidden)]
pub mod __private {
    pub use crate::block::{asm_seqs, long_blocks, set_seq_loop};
    pub use crate::cpu::{
        selected_paths, set_amd_loop, set_asm, set_seq_asm, set_wide_copy, set_x1_short,
    };
    pub use crate::huf::{
        bench_read as huf_bench_read, first_tree_description as huf_first_tree_description,
    };
}
