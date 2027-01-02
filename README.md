# zstd-native

**Zstandard (libzstd 1.6.0), rewritten in Rust:** the same compressed bytes
as libzstd at every level, the same strictness on bad input, at or above
libzstd's speed, without the C, the build scripts or the memory-safety
risk. Sibling of [xz-native](https://github.com/zcsizmadia/xz-native).

This is a Rust crate, and "native" means written in Rust: it is not a
binding to the C library. It has nothing to do with the Node.js addon of the
same name on npm, or with zstd-jni for Java, which both wrap C libzstd.

[![CI](https://github.com/zcsizmadia/zstd-native/actions/workflows/ci.yml/badge.svg)](https://github.com/zcsizmadia/zstd-native/actions/workflows/ci.yml)
[![Fuzz](https://github.com/zcsizmadia/zstd-native/actions/workflows/fuzz.yml/badge.svg)](https://github.com/zcsizmadia/zstd-native/actions/workflows/fuzz.yml)
[![Miri](https://github.com/zcsizmadia/zstd-native/actions/workflows/miri.yml/badge.svg)](https://github.com/zcsizmadia/zstd-native/actions/workflows/miri.yml)
[![crates.io](https://img.shields.io/crates/v/zstd-native)](https://crates.io/crates/zstd-native)
[![docs.rs](https://img.shields.io/docsrs/zstd-native)](https://docs.rs/zstd-native)
[![MSRV](https://img.shields.io/crates/msrv/zstd-native)](https://crates.io/crates/zstd-native)
[![License](https://img.shields.io/crates/l/zstd-native)](LICENSE)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/zcsizmadia/zstd-native/badge)](https://scorecard.dev/viewer/?uri=github.com/zcsizmadia/zstd-native)

> **Status:** 0.5. Decompression and compression are
> complete and heavily tested; the encoder output is byte-identical to
> libzstd 1.6.0 for the same parameters (unless you opt into zstd-native's
> own, faster mode with `set_libzstd_identical(false)`). The API may still change before
> 1.0 (see [Versioning](#versioning)). See the
> [roadmap](docs/PROPOSAL.md) and the
> [issues](https://github.com/zcsizmadia/zstd-native/issues).

## Why zstd-native

- **A supply chain you can audit.** No C code, no build scripts and no
  binary blobs in the library: one dependency-free crate. C libzstd is
  used only by the benchmark and fuzz crates, as a speed and behaviour
  reference.
- **Memory safety on untrusted input.** Decompressors parse hostile data.
  `unsafe` is limited to benchmarked hot loops (bit readers, Huffman and
  sequence decoding, match finders) and the x86-64 assembly, each with a
  SAFETY argument and debug assertions. The `portable` feature selects
  generic fallbacks without the assembly and BMI2 paths (they still use
  some `unsafe`). It's fuzzed against libzstd and checked
  with Miri.
- **As fast as libzstd 1.6.0, or faster.** zstd-native 0.5.3 on one core
  of an AMD EPYC 7543, geometric mean over the
  [Silesia corpus](https://sun.aei.polsl.pl/~sdeor/index.php?page=silesia),
  against the `zstd` crate's libzstd build (`-O3`, BMI2, asm Huffman
  decoder). Machines, methods and per-file tables are in
  [BENCHMARK.md](BENCHMARK.md):

  | Speed in MiB/s of uncompressed data | zstd-native | C libzstd 1.6.0 | [structured-zstd](https://crates.io/crates/structured-zstd) 0.5.0 | vs C | vs structured-zstd |
  |---|---:|---:|---:|---:|---:|
  | Compression, level 1 | 480 | 442 | 441 | 1.09x | 1.09x |
  | Compression, level 3 (default) | 241 | 226 | 229 | 1.07x | 1.05x |
  | Compression, level 9 | 73 | 61 | 66 | 1.21x | 1.12x |
  | Compression, level 19 | 4.8 | 3.4 | 4.2 | 1.40x | 1.13x |
  | Decompression, level 1 frames | 1573 | 1428 | 1458 | 1.10x | 1.08x |
  | Decompression, level 3 frames | 1385 | 1279 | 1324 | 1.08x | 1.05x |
  | Decompression, level 9 frames | 1498 | 1392 | 1410 | 1.08x | 1.06x |
  | Decompression, level 19 frames | 1450 | 1347 | 1356 | 1.08x | 1.07x |

  With 16 threads, compression is 1.10-1.57x as fast as libzstd's
  (structured-zstd has no multithreading).

  | Compression ratio, whole corpus | zstd-native = C libzstd 1.6.0 | structured-zstd 0.5.0 |
  |---|---:|---:|
  | Level 1 | 2.894 | 2.890 |
  | Level 3 (default) | 3.205 | 3.195 |
  | Level 9 | 3.587 | 3.567 |
  | Level 19 | 4.007 | 4.003 |

  zstd-native compresses and decompresses faster than libzstd 1.6.0 on
  every Silesia file and level: decompression is 8-10% faster, and
  1.029x or more on every file. libzstd's development branch has a faster
  decoder than 1.6.0, not in these tables
  ([#111](https://github.com/zcsizmadia/zstd-native/issues/111)).
  structured-zstd 0.5.0 decodes sao at level 3 and nci at level 9 up to 3%
  faster than zstd-native, and compresses x-ray at level 3 and sao at
  level 1 at about the same speed; its compressed output differs from
  libzstd's.
  [ruzstd](https://crates.io/crates/ruzstd) decompresses 3-7x slower than
  zstd-native.

  Against every C libzstd 1.6.0 build, including upstream's own gcc and
  clang builds and `-march=native`:
  - **Decompression:** zstd-native is 1.08-1.17x faster at levels 1-19
    (geomean by build; the `zstd` crate's build is the closest).
  - **Compression:** it is 1.09-1.26x faster at levels 5-15. Against the
    `zstd` crate's build, it is 1.07-1.09x faster at levels 1-4 and 1.40x
    at level 19.
  - **Multithreaded:** it is 1.10-1.57x faster with 16 workers, one-shot
    or streaming, by the best run (streaming at level 3 varies from run to
    run: 1.09x by the median, and with 8 workers it's no faster than
    libzstd's).
  - **Small frames, flushes, dictionaries** (against the `zstd` crate):
    compression is 1.04-1.11x at levels 1-4 and 1.27-1.38x at level 19
    (geomeans; no cell is below 0.99x). Streaming decompression is
    1.07-1.08x, and `read_to_end` 1.25-2.24x. Decoding 4 KiB frames with a
    dictionary is 1.23-1.47x with one dictionary, 3.06-3.70x when
    switching between dictionaries, and 1.65-1.84x when parsing a new
    dictionary for every frame.

  Ports in other languages (Go, C#, Java, JavaScript) are slower at every
  level. They were measured once, as recorded in
  [BENCHMARK.md](BENCHMARK.md#other-implementations).
- **Drop-in compatible.** It compresses to the same bytes as libzstd for
  the same parameters. That covers every level, streaming with flushes,
  dictionaries, long distance matching and multithreading. Anything it
  decompresses, libzstd decompresses to the same output.
- **Builds anywhere.** `cargo add` and done: no C compiler, simple
  cross-compilation, wasm, and `no_std` + `alloc`.

## Usage

```toml
[dependencies]
zstd-native = "0.5"
```

The full API reference is on [docs.rs](https://docs.rs/zstd-native);
changes are in [CHANGELOG.md](CHANGELOG.md).

```rust
let compressed = zstd_native::compress(&data, 3)?; // same bytes as libzstd level 3
let data = zstd_native::decompress(&compressed)?;
```

Reuse tables and buffers across calls, and write into your own buffer:

```rust
let mut c = zstd_native::Compressor::new(3);
let compressed = c.compress(&message)?;

let mut d = zstd_native::Decompressor::new();
let n = d.decompress_to_slice(&compressed, &mut buffer)?;
```

Streaming with `std::io`. The `Encoder` writes the same bytes as libzstd's
`ZSTD_compressStream2` for the same writes and flushes:

```rust
let mut out = Vec::new();
std::io::copy(&mut zstd_native::Decoder::new(file), &mut out)?;

let mut enc = zstd_native::Encoder::new(std::fs::File::create("out.zst")?, 3);
std::io::copy(&mut input, &mut enc)?;
enc.finish()?;
```

`ReadEncoder` and `WriteDecoder` are the other two directions: compressed
data read from a reader, and compressed data written into a decoder.

Random access, with libzstd's seekable format (a normal zstd file with a
table of its frames at the end):

```rust
let mut enc = zstd_native::SeekableEncoder::new(file, 3, 1 << 20)?; // 1 MiB frames
std::io::copy(&mut input, &mut enc)?;
enc.finish()?;

let mut dec = zstd_native::SeekableDecoder::new(std::fs::File::open("out.zst")?)?;
dec.seek(std::io::SeekFrom::Start(5_000_000_000))?;
dec.read_exact(&mut record)?;
```

Dictionaries, zstd-format (`zstd --train`) or raw content. They can be
loaded into a compressor, or prepared once and shared (libzstd's
`ZSTD_CDict`):

```rust
let mut c = zstd_native::Compressor::with_dictionary(3, &dict_bytes)?;
let compressed = c.compress(&message)?;

let prepared = zstd_native::EncoderDictionary::new(&dict_bytes, 3)?;
let enc = zstd_native::Encoder::with_prepared_dictionary(Vec::new(), &prepared);

let mut d = zstd_native::Decompressor::with_dictionary(zstd_native::Dictionary::new(&dict_bytes)?);
```

With several dictionaries, `set_dictionaries` picks each frame's by the ID in
its header.

Dictionaries can be trained too, with libzstd's default trainer and its
exact output (`ZDICT_trainFromBuffer`). `DictionaryTrainer` has the
parameters:

```rust
let dict = zstd_native::train_dictionary(&samples, 100 << 10)?; // samples: &[Vec<u8>]
```

A file can also be compressed against its previous version, like
`zstd --patch-from` (libzstd's `ZSTD_CCtx_refPrefix`). The frame then holds
little more than the changes. For files larger than a few megabytes, see the
settings in [examples/patch.rs](crates/zstd-native/examples/patch.rs):

```rust
let old = zstd_native::Prefix::from(old_file); // a Vec<u8>, not copied
let mut c = zstd_native::Compressor::new(3);
c.set_prefix(&old); // for the next frame
let patch = c.compress(&new_file)?;

let new_file = zstd_native::Decompressor::new().decompress_with_prefix(&patch, &old)?;
```

Multithreaded compression, with `std`. The output is the same as libzstd's
with `ZSTD_c_nbWorkers` set to the same number:

```rust
let mut c = zstd_native::Compressor::new(3);
c.set_workers(4);
let compressed = c.compress(&large_input)?;
```

`set_job_size` and `set_overlap_log` change how the input is cut into jobs
(`ZSTD_c_jobSize`, `ZSTD_c_overlapLog`). `set_rsyncable` cuts them where
the content says so (`ZSTD_c_rsyncable`, the CLI's `--rsyncable`), so that a
small change of the input changes little of the output.

Frame options follow libzstd's defaults, and can be changed on
`Compressor`, `StreamEncoder` and `Encoder`:
- the content checksum is off by default (`ZSTD_c_checksumFlag`);
- the content size and the dictionary ID are written (`ZSTD_c_contentSizeFlag`,
  `ZSTD_c_dictIDFlag`).

```rust
let mut c = zstd_native::Compressor::new(3);
c.set_checksum(true); // like `zstd` the CLI, which writes one
let compressed = c.compress(&data)?;
```

Compression parameters can be set one by one over the level's, as
libzstd's `ZSTD_CCtx_setParameter`, on `Compressor`, `StreamEncoder` and
`Encoder`: the strategy, the window, hash, chain and search logs, the
minimum match, the target length, the literal compression mode and long
distance matching (the CLI's `--long`) with its own settings (`set_ldm_*`). The output stays libzstd's for the same parameters:

```rust
use zstd_native::{Compressor, Strategy};
let mut c = Compressor::new(3);
c.set_strategy(Some(Strategy::Lazy2));
c.set_window_log(20)?; // 1 MiB: less memory for the decoder
let compressed = c.compress(&data)?;
```

zstd-native's own mode trades byte identity for speed. Measured on the
Silesia corpus against the same level in the default mode, on average:
- **Levels 5 to 12** compress to about the same size or up to 3% smaller,
  in 0.5 to 1.06 times the time for files of 8 MiB (the higher the level,
  the larger the gain).
- **Levels 13 to 15**, for inputs over 256 KiB, take 0.2 to 0.4 times the
  time, with output up to 2% larger.
- **Levels 11 to 15, for inputs of up to 16 KiB**, take 0.24 to 0.51 times the
  time at level 11 and 0.53 to 0.75 times at levels 12 to 15, with output from
  0.5% smaller to 1.1% larger. Number-heavy data can come out 5 to 10% larger
  at level 11; level 12 then gives less output than the default level 11, in
  0.6 to 0.8 times its time.
- **Negative levels** compress 2.2 to 4.8 times as fast, with output 4 to 30%
  larger (so compare at equal ratio, as with a different level). Other data
  can differ more: some repetitive integer data comes out several times
  larger ([#65](https://github.com/zcsizmadia/zstd-native/issues/65)).

Levels 5 to 15 gain in one-shot, streaming and multithreaded compression,
with and without a dictionary. The frames are valid zstd that any
decoder reads, but they differ from libzstd's, and can change between
zstd-native versions:

```rust
let mut c = zstd_native::Compressor::new(9);
c.set_libzstd_identical(false);
let compressed = c.compress(&data)?;
```

Look at frames without decompressing them, and store your own data between
them in skippable frames:

```rust
let first = zstd_native::frame_compressed_size(&file)?; // where the next frame starts
let size = zstd_native::decompressed_size(&file)?; // all frames; None if one doesn't say

zstd_native::SkippableFrame::new(0, b"my metadata")?.write_to(&mut file);
```

Without `std`, the push-style
[`StreamDecoder`](https://docs.rs/zstd-native/latest/zstd_native/struct.StreamDecoder.html)
and
[`StreamEncoder`](https://docs.rs/zstd-native/latest/zstd_native/struct.StreamEncoder.html)
take input and output in pieces of any size, like `ZSTD_decompressStream`
and `ZSTD_compressStream2`.

### Byte identity

For the same input and parameters, zstd-native writes the same bytes as
libzstd 1.6.0. That holds one-shot and streaming, for every write and
flush pattern, and covers:

- every level from the negative ones to 22 and every strategy, with
  libzstd's block splitters;
- dictionaries, attached, copied or reloaded as libzstd would, and prefixes;
- long distance matching, set with `set_long_distance_matching` or where
  libzstd turns it on by itself (levels 16 and up, with large inputs);
- multithreaded compression, for the same worker count, job size and
  overlap, also with `set_rsyncable`.

It's tested on every dataset and size edge, and fuzzed with arbitrary
parameters (see [How it's tested](#how-its-tested)).
Another libzstd release can change libzstd's output, which is why the version names the release
it matches.

### Untrusted input

Corrupt input returns an `Error` and never panics. zstd-native is never
more lenient than libzstd: anything it accepts, libzstd 1.6.0 accepts
with the same output. Where libzstd's own decoders disagree, it follows
the stricter one. Streaming decompression refuses frames that need a
window over 2^27 bytes (128 MiB), libzstd's default; `set_window_log_max`
changes the limit.

A few bytes can decompress to gigabytes, and `decompress` has no limit by
default. For input you don't trust, set one:

```rust
let data = zstd_native::decompress_with_limit(&compressed, 16 << 20)?;
```

`Decompressor::set_max_output_size` does the same for a reused
decompressor, `decompress_to_slice` stops at the end of its slice, and
`Decoder` can be read through `std::io::Read::take`.

## Supported

| Feature | Decode | Encode |
|---|---|---|
| Zstandard frames (RFC 8878): every block type, checksums, concatenated and skippable frames | yes | yes (byte-identical to libzstd) |
| Levels -131072 to 22, every strategy (`fast` to `btultra2`), block splitters | - | yes |
| Dictionaries: zstd format and raw content, prepared (`ZSTD_DDict` / `ZSTD_CDict`) | yes | yes |
| Dictionary training (FastCOVER, `ZDICT_trainFromBuffer`), `ZDICT_finalizeDictionary` | - | yes (identical to libzstd) |
| Long distance matching | yes | yes, set or where libzstd turns it on by itself |
| Multithreaded compression (`ZSTD_c_nbWorkers`), rsyncable (`ZSTD_c_rsyncable`) | - | yes |
| Streaming: `std::io::Read` / `Write`, push API without `std` | yes | yes |
| Skippable frames as data (`SkippableFrame`), frame sizes without decompressing (`frame_compressed_size`, `decompress_bound`, `decompressed_size`) | yes | yes |
| `no_std` + `alloc` | yes | yes |
| Prefixes, for patches (`ZSTD_CCtx_refPrefix`, `ZSTD_DCtx_refPrefix`) | yes | yes |
| Legacy formats (zstd 0.x) | no (libzstd 1.6.0 also rejects them by default) | no |

### What the compressed output depends on

The same version of zstd-native with the same parameters gives the same
compressed bytes, and they are the bytes of a 64-bit libzstd 1.6.0 called
the same way. The output doesn't depend on the CPU, the operating system,
the number of workers (from 1 up) or their timing, or on what a reused
compressor did before.

It does depend on:
- **The version.** A new release can follow a new libzstd, whose output can
  differ (the `+zstd.x.y.z` part of the version says which). Don't rely on
  the exact bytes staying the same across versions.
- **Parameters**, including whether the content size is known up front
  (one-shot, or a pledged size): small inputs get other parameters.
- **Workers or none.** Multithreaded compression splits the input into jobs,
  so 0 workers and 1 worker differ. The job size and overlap matter too.
- **Flushes** and frame ends when streaming.
- **How a dictionary is given:** its content, and whether it is loaded,
  prepared or a prefix.

Decompression always gives the same output for the same frame, whatever the
version or the API.

## How it's tested

The ports follow libzstd 1.6.0's sources, kept read-only in `third_party/zstd`.

| Layer | What it checks |
|---|---|
| **Encoder byte identity** | Compressed output is compared byte for byte with C libzstd 1.6.0 on every dataset and size edge. It covers every level and strategy, streaming with flushes and pledged sizes, reused contexts, dictionaries (loaded and prepared), long distance matching and multithreading. Every frame must decode with both libraries. |
| **Differential decoding** | Everything libzstd produces at levels -5 to 22, with long distance matching, dictionaries, checksums and every block-size edge, must decode to identical bytes. That holds through every API: one-shot, streaming with 1-byte buffers, and `io::Read`. |
| **Corruption** | Hundreds of thousands of mutated frames (bit flips, truncation, header damage), with debug assertions on. Each must return an error or the same output as libzstd, never panic, and never be accepted when libzstd rejects it. |
| **Fuzzing** | cargo-fuzz with libFuzzer, differential against libzstd. Seven targets: arbitrary bytes into every decoder, streaming with arbitrary piece sizes and dictionaries, the decoder's options, the seekable format, libzstd's output with arbitrary parameters, arbitrary data and parameters through the encoder, and through the dictionary trainer. They run on every push and PR and nightly. Before the first release, the first five ran for 3 hours on 56 cores, under AddressSanitizer and with the portable fallbacks. |
| **SIMD and assembly paths** | The whole suite also runs with `--features portable`, which turns off the BMI2 and assembly paths, so the generic fallbacks are tested on every platform. Hot-path `unsafe` has debug assertions, which the CI-profile tests and the fuzzers run with. |
| **Miri** | On x86-64 and big-endian s390x, over the portable code paths: a fast set on every push and PR, and every test weekly. |

**CI** (GitHub Actions, every PR):

- fmt, clippy with `-D warnings` (also for aarch64 and the fuzz crate),
  docs with `-D warnings`
- tests (run-time CPU selection and `portable`) on Linux x64/arm64,
  Windows x64 and macOS arm64, plus 32-bit Windows (i686)
- builds for `no_std` (thumbv7em), wasm32, i686 and aarch64
- MSRV (Rust 1.89)
- the seven fuzz targets and Miri
- cargo-deny (RustSec advisories, licenses, sources)

The OpenSSF Scorecard watches the workflows themselves: actions are
pinned by SHA and tokens are read-only.

## Versioning

The crate follows SemVer for its own API. The build metadata names the
libzstd release whose output and behaviour it matches: `0.5.3+zstd.1.6.0`
is release 0.5.3, compatible with libzstd 1.6.0. Depend on it as
`zstd-native = "0.5"`; Cargo ignores the metadata.

Before 1.0, a minor release (0.6) may break code, and a patch release
(0.5.4) adds API or fixes bugs. The minimum Rust version (1.89) is raised
only in minor releases. Git tags are `vX.Y.Z`.

Following a new libzstd release is at least a minor release, never a
patch, with new metadata (for example `0.6.0+zstd.1.6.1`). Such a release
can, also after 1.0:
- change the compressed output for the same input and settings (it stays
  valid zstd that every decoder reads);
- reject invalid input that the previous release accepted, where libzstd
  now rejects it.

Neither counts as a breaking change, so don't rely on the exact compressed
bytes across minor releases.

## Development

```sh
git clone --recurse-submodules https://github.com/zcsizmadia/zstd-native
cargo test --workspace --profile ci                               # all tests
cargo test -p zstd-bench --profile ci --features zstd-native/portable # without the BMI2/asm paths
cargo bench -p zstd-bench --bench decode                          # vs libzstd and other Rust crates
cargo +nightly fuzz run decode                                    # in fuzz/
```

`third_party/zstd` is the libzstd 1.6.0 source, the reference for
porting. It is never compiled into this crate. C libzstd (the `zstd`
crate) is used only by the benchmark and fuzz crates. Design notes and
the roadmap are in [docs/PROPOSAL.md](docs/PROPOSAL.md).

## Sibling project

[xz-native](https://github.com/zcsizmadia/xz-native)
([crates.io](https://crates.io/crates/xz-native)) applies the same approach
to xz/liblzma 5.8.4:
- pure Rust;
- `.xz`, `.lzma` and `.lz` decoding, and `.xz` and `.lzma` encoding
  byte-identical to liblzma;
- the same strictness on bad input;
- at or above liblzma's speed.

The two crates share their design: run-time CPU dispatch with a `portable`
fallback, differential tests and fuzzing against the C library, and
versions that name the upstream release they match.

## License

[BSD-3-Clause](LICENSE), like zstd. zstd-native is a port of parts of it.
