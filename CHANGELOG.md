# Changelog

All notable changes to zstd-native. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
follows [Semantic Versioning](https://semver.org/) for its own API, with the
libzstd release it matches as build metadata (`0.2.0+zstd.1.6.0`). Before
1.0, a minor version may change the API; see the README's Versioning
section.

## [Unreleased]

## [0.5.4+zstd.1.6.0]

Faster multithreaded compression on x86-64 Linux, and faster compression with a
dictionary in zstd-native's own mode: in streams, in multithreaded frames, and
at levels 12 to 16 for small inputs. The API and the default compressed output
are those of 0.5.3.

### Changed
- Multithreaded compression puts its job input buffers of 2 MiB and more on
  huge pages (x86-64 Linux, where transparent huge pages are available). In a
  new encoder, page faults in those buffers kept the workers waiting. Streams of
  200 MiB in a new encoder (Silesia, EPYC 7543) compress 1.18 times as fast at
  level 3 with 8 workers and 1.49 times with 16, and 1.00 to 1.32 times as fast
  at the other levels measured. Peak memory grows by up to 21% with 16 workers.
- zstd-native's own mode (`set_libzstd_identical(false)`) uses its own match
  finder with a dictionary in streams and in multithreaded frames too, and runs
  the optimal parser on it with a dictionary for inputs of up to 16 KiB at
  levels 12 to 15 (16 too with a dictionary of 16 to 128 KiB) (#195).
  Against the default level, with trained dictionaries of 16 and 110 KiB
  (Silesia averages, EPYC 7543):
  - Streams of unknown size take 0.29-1.01x the time at levels 7 to 12 (1.7x
    on the worst file) for frames of 1 KiB to 4 MiB, for the same size or up to
    7% less. Level 5 takes 0.92-1.19x the time for 3-9% less.
  - Frames of 8 MiB with 4 workers take 0.24-0.86x the time at levels 7 to 12,
    for 6-8% less.
  - Frames of up to 16 KiB take 0.69-0.92x the time at level 13 for 2-5% less,
    and 0.40-0.67x at levels 14 to 16 for 0.1-1.6% more (6.4% more on the worst
    file).

  A dictionary's tables now take up to 32 times its size for such small inputs
  at level 12 and up (at most 10 MiB). The default output is unchanged.

### Documentation
- BENCHMARK.md and the figures in the README and the crate docs are
  re-measured with 0.5.3 (#206). The default mode is as fast as in 0.5.1. They
  don't include the faster multithreaded compression of 0.5.4.

## [0.5.3+zstd.1.6.0]

Faster compression in zstd-native's own mode: in multithreaded frames, with a
dictionary, and at levels 11 to 15 for inputs of up to 16 KiB. The API and the
default compressed output are those of 0.5.2.

### Changed
- zstd-native's own mode (`set_libzstd_identical(false)`) uses its own match
  finder in multithreaded frames too, at the strategies `greedy` to `btlazy2`
  (levels 5 to 15 for large inputs; #195). With 4 workers, levels 5 to 12
  take 0.68-0.85x the time of the default levels at equal size (Silesia
  geomean, EPYC 7543). The default output is unchanged.
- zstd-native's own mode uses its own match finder for one-shot frames with a
  dictionary too (`Compressor`, on one thread), at the same strategies
  (#195). Levels 5 to 12 take 0.44-0.83x the time of the default levels at
  equal size (Silesia geomeans for frames of 1 to 256 KiB with trained
  dictionaries of 16 and 110 KiB, EPYC 7543). The default output is unchanged.
- zstd-native's own mode uses its own match finder at level 11 for inputs of up
  to 16 KiB too, with or without a dictionary and in streams of known size
  (#195). It takes 0.51x the time of the default level 11 at 512 bytes, 0.32x at
  4 KiB and 0.24x at 16 KiB, for the same size or up to 0.5% less on average
  (3.4% more on the worst file; Silesia, EPYC 7543). For such inputs, level 11
  now gives about the output of level 10. The default output is unchanged.
- zstd-native's own mode runs the optimal parser on its own match finder at
  levels 12 to 15 for inputs of up to 16 KiB, without a dictionary, one-shot and
  in streams of known size (#195). It takes 0.60-0.75x the time of the default
  level at 12 and 13, 0.57-0.71x at 14 and 0.53-0.69x at 15. The size is the same
  or up to 0.4% less on average at level 12, and up to 1.1% more at 16 KiB and
  level 15 (4.1% more on the worst file; Silesia, EPYC 7543). For such inputs,
  levels 13 to 15 now all give the same output. The default output is unchanged.

### Performance
- zstd-native's own mode (`set_libzstd_identical(false)`) no longer allocates
  libzstd's match finder tables for the frames its own finder searches. A new
  `Compressor` per frame is about 2% faster on 4 and 64 KiB frames at levels 5
  to 9, and 7% at level 12 on 8 MiB (EPYC 7543). It reserves less address
  space (level 12: 15 instead of 60 MB); on Linux, the memory actually used
  hardly changes, since the tables were never touched.

## [0.5.2+zstd.1.6.0]

Faster compression at levels 5 to 15 in zstd-native's own mode. The API and
the default compressed output are those of 0.5.1.

### Changed
- **zstd-native's own mode** (`set_libzstd_identical(false)`) has its own match
  finder for the strategies `greedy` to `btlazy2` (levels 5 to 15 for large
  inputs, #195), one-shot and streaming, on one thread without a dictionary or
  long distance matching: 0.47-0.93x the time of the default levels at equal size
  at levels 5 to 12 (Silesia geomean by level and frame size, EPYC 7543).
  Levels 13 to 15 take 0.22-0.40x the time of the same default level for
  output of 0.999-1.019x the size. In this mode those
  levels are no longer byte-identical to libzstd's; the default output is
  unchanged. In streams of more than one window, the input buffer is half a
  window larger (1 to 2 MiB at the default windows).

### Documentation
- BENCHMARK.md, README.md and the crate documentation: the figures are now
  those of 0.5.1. Against C libzstd 1.6.0 on an EPYC 7543, no measured case is
  slower, and decompression is 1.07-1.10x as fast on Silesia (0.3.0:
  1.06-1.08x).

## [0.5.1+zstd.1.6.0]

Faster decompression of small frames. The API and the compressed output are
those of 0.5.0.

### Performance
- Decompression of small frames: the four-stream Huffman loops run closer to
  the end of the literals. EPYC 7543: 1.01-1.04x as fast on 1 and 4 KiB
  frames, with or without a dictionary; large files are unchanged.

## [0.5.0+zstd.1.6.0]

A minor release because `content_size` returns something else for skippable
frames. Code that doesn't pass it skippable frames needs no change. The
compressed output is that of 0.4.1.

### Changed
- **Breaking:** `content_size` returns `Some(0)` for a skippable frame, as
  libzstd's `ZSTD_getFrameContentSize` and as `decompressed_size` does. It
  returned `Error::UnknownFrame`. `FrameHeader::parse` still does.
- README, Versioning: what following a new libzstd release can change, before
  and after 1.0.

### Performance
- Decompression on AMD: blocks with many long matches take the asm sequence
  loop while the frame's history is short, and the check for them also covers
  small blocks. EPYC 7543: 1.01x as fast on 4 KiB frames without a
  dictionary (up to 1.04x on mozilla and nci), 1.04x on xml at level 1.

## [0.4.1+zstd.1.6.0]

Documentation only; the code is that of 0.4.0.

- The crate documentation compares zstd-native with the other zstd crates,
  with the main benchmark figures.
- README and BENCHMARK.md: speeds in MiB/s and compression ratios next to the
  relative figures (the 0.3.0 measurements), and a note on the unrelated
  Node.js and Java packages with similar names.
- The `pure-rust` keyword on crates.io.

## [0.4.0+zstd.1.6.0]

More of libzstd's advanced API: the
seekable format, compressing readers and decompressing writers, decoder
options, rsync-friendly output and long distance matching settings. A minor
release because some public types became `#[non_exhaustive]`; most code
compiles unchanged.

### Added
- **The other two `std::io` directions** (#175): `ReadEncoder` compresses
  what it reads from a reader, `WriteDecoder` decompresses what is written
  to it into a writer (the `zstd` crate's `read::Encoder` and
  `write::Decoder`). Both also take a configured `StreamEncoder` /
  `StreamDecoder`.
- `Encoder::auto_finish` ends the frame on drop, except after an error or
  a panic.
- **Seekable format** (#176), compatible with libzstd's
  `contrib/seekable_format`: `SeekableEncoder` writes files that any zstd
  decoder reads, with libzstd's bytes, and `SeekableDecoder` reads them from
  any position (`Read` and `Seek`). `SeekTable` gives the frames, also
  without `std`.
- **Decoder options** (#177), all off by default, on `Decompressor` and
  `StreamDecoder`: `set_dictionaries` picks each frame's dictionary by its
  ID (`ZSTD_d_refMultipleDDicts`), `set_ignore_checksum` skips content
  checksums (`ZSTD_d_forceIgnoreChecksum`), and `set_magicless` reads frames
  without the magic number. The encoders write those with their own
  `set_magicless`. `Decoder::with_decoder` takes a configured
  `StreamDecoder`.
- **More encoder parameters** (#178), byte-identical with libzstd's:
  `set_rsyncable` (`ZSTD_c_rsyncable`, with workers), `set_ldm_hash_log`,
  `set_ldm_min_match`, `set_ldm_bucket_size_log` and `set_ldm_hash_rate_log`
  for long distance matching, and, on `StreamEncoder` and `Encoder`,
  `set_src_size_hint` (`ZSTD_c_srcSizeHint`).

### Changed
- **Breaking:** `FrameHeader`, `Progress`, `CompressProgress`, `Strategy`,
  `LiteralCompression` and `LongDistanceMatching` are `#[non_exhaustive]`,
  so that later versions can add fields and variants. Reading their fields
  and passing their variants works as before; code outside the crate can no
  longer build the structs with a literal, destructure them without `..`, or
  match the enums without a `_` arm.

### Performance
- **Faster single-symbol Huffman literals on AMD** (#42): counting the bits
  used before a reload overlaps the last table lookup (as meta/zstd#5057
  does in the double-symbol loop). EPYC 7543: up to 1.06x as fast (x-ray and
  sao at level 1), 1.01x on Silesia, 1.02x on 4 and 16 KiB frames.
- **Faster long distance matching** of repetitive data (#42): matches are
  extended backwards eight bytes at a time (as meta/zstd#5223). EPYC 7543,
  with `set_long_distance_matching`: 1.18x as fast at level 1 and 1.13x at
  level 3 on nci and xml, 1.06-1.09x on samba, no change on files with few
  long matches.
- The block pre-splitter's fingerprints are compiled for each sampling rate
  and compared with 32-bit multiplies (as meta/zstd#5006): 1.005-1.01x as
  fast at level 3.
- **Faster compression of small frames with a trained dictionary**: the
  first block reads the dictionary's entropy tables in place instead of
  from a copy made for every frame, whose speed depended on where the heap
  put the buffers. EPYC 7543, 4 KiB frames of xml: 1.11x as fast at levels
  3 and 4, now 1.03-1.04x C libzstd 1.6.0 (0.93-0.94x before).

## [0.3.0+zstd.1.6.0]

New API for what libzstd offers beyond plain compression: long distance
matching, output size limits for untrusted input, frame inspection,
dictionary training and prefixes (patches). Frames with a dictionary
decompress faster on AMD, and long distance matching is faster everywhere.
On the EPYC benchmark host (Zen 3), decompression is now 1.06-1.08x as fast
as C libzstd 1.6.0 on Silesia, and 1.24-1.42x on 4 KiB frames with a
dictionary (see [BENCHMARK.md](BENCHMARK.md)).

Code written for 0.2 compiles unchanged, and compressed output is the
same. It is a minor release because decoding is stricter: some invalid
frames that 0.2 accepted are now rejected (see Changed).

### Added
- **Long distance matching** (#151): `set_long_distance_matching` with
  `LongDistanceMatching::{Auto, Enabled, Disabled}` on `Compressor`,
  `StreamEncoder` and `Encoder` (libzstd's
  `ZSTD_c_enableLongDistanceMatching`, the CLI's `--long`).
- **Job settings of multithreaded compression** (#151): `set_job_size` and
  `set_overlap_log` on the same three types (`ZSTD_c_jobSize`,
  `ZSTD_c_overlapLog`).
- **Output size limit for untrusted input** (#152):
  `decompress_with_limit` and `Decompressor::set_max_output_size` fail with
  `OutputTooLarge` instead of producing more, and allocate at most the
  limit and one block. The default stays unlimited.
- **Frame inspection** (#155), without decompressing:
  `frame_compressed_size` (where the first frame ends), `decompress_bound`
  and `decompressed_size` (all frames of an input), and `SkippableFrame` to
  read and write skippable frames.
- **Dictionary training** (#154): `train_dictionary` and
  `DictionaryTrainer`, a port of libzstd's default trainer (FastCOVER) with
  the same dictionaries, byte for byte, 1.07-1.16x as fast as C on the EPYC
  7543. `DictionaryTrainer::finalize` makes a dictionary from your own
  content (`ZDICT_finalizeDictionary`).
- **Prefixes** (#153), to compress a file against its previous version as
  `zstd --patch-from` does (`ZSTD_CCtx_refPrefix`): `set_prefix` on
  `Compressor`, `StreamEncoder` and `Encoder`, for one frame, and
  `Decompressor::decompress_with_prefix`, which doesn't copy the prefix.
  `Prefix` holds a shared buffer, and converts to a `Dictionary` for the
  streaming decoders. New example: `patch`.

### Performance
- **Faster long distance matching**: the rolling hash that looks for long
  matches takes four bytes at a time. EPYC 7543, 128 MiB window: 1.08x as
  fast at level 1, 1.06x at level 3, 1.04x at level 6; no change at level
  19.
- Loading large dictionaries at levels 5 to 12 no longer depends on where
  the linker puts the loop, which could make it 3x slower.
- **Faster decompression of frames with a dictionary on AMD** (#111): the
  asm sequence loop copies 32 bytes of a match up front, and it and the
  loop for a block's last sequences pick the match's source, dictionary or
  output, without a branch. EPYC 7543: 1.08x as fast for 256-byte and
  1 KiB frames, 1.10x for 4 KiB and 1.13x for 16 KiB.
- **Faster decompression on AMD** of data with many matches over 16 bytes
  (#111): blocks whose match length table predicts them copy 32 bytes of a
  match up front instead of 16. EPYC 7543: 1.014x as fast on Silesia, up to
  1.06x on single files.

### Changed
- **Stricter decoding of invalid frames** (#150): these are rejected as
  `Corrupted`, as libzstd will after 1.6.0. No libzstd compressor writes
  them.
  - A sequence table description with a single symbol (meta/zstd#5097).
  - One-shot: an RLE block in a frame with a window of 0
    (meta/zstd#5102); the streaming decoder already rejected it.
  - A match that reaches further back than the window before its block, or
    into the dictionary from a block that starts after the first window of
    output (meta/zstd#5226).
  - `FrameHeader::parse` and `content_size`: the reserved content sizes
    2^64-2 and 2^64-1 (meta/zstd#5114); decoding already failed.

  Dictionaries are accepted as before.

## [0.2.2+zstd.1.6.0]

Faster decompression, with no API change. Frames with a dictionary and
small frames gain most: on the EPYC benchmark host (Zen 3), 4 KiB frames
with a dictionary decode 1.14-1.23x as fast as C libzstd 1.6.0 (0.93-1.01x
in 0.2.1), and frames of 1-32 KiB without one 1.02-1.05x. The asm loops
run on AMD only until they're measured on Intel; the other changes are
plain Rust.

### Changed
- **Faster single-symbol Huffman literals on AMD**: a 4-instruction-per-
  symbol `asm!` loop for AMD CPUs with BMI2, and with it the double-symbol
  decoder only where most of its lookups decode two symbols. 1.11x
  on x-ray at level 1, 1.06x on sao at level 1 on Zen 3.
- **Faster dictionary decompression on AMD**: an `asm!` sequence loop
  that decodes and executes each sequence with its state in registers,
  used on AMD CPUs with BMI2 for frames with a dictionary while the
  dictionary plus the output so far is at most 512 KiB. 4 KiB frames
  with a dictionary decode 1.12x to 1.20x faster on Zen 3, ahead of C
  libzstd 1.6.0. Other frames keep the Rust loop, and Intel CPUs are
  unchanged until measured.
- **Faster single-stream Huffman literals** (small literals sections,
  most of them in dictionary frames): the 4-stream loops' bit reader on
  one stream, BMI2 builds, and the last symbols two at a time with the
  double-symbol table. The single-stream double-symbol decoder goes from
  18% slower than libzstd's to even; 4 KiB warm-dictionary frames decode
  1.02x faster on Zen 3.
- **Faster sequence table builds** for tables with low-probability
  symbols, which libzstd's compressor writes for blocks of 2048
  sequences or more: each cell written with one store, two chains for
  the symbol spread, and the cells built four at a time. Plain Rust, on
  every CPU. On Zen 3, frames of 16 KiB decode 1.02x to 1.04x faster
  (from 0.98x to 1.03x C libzstd 1.6.0 at levels 3 and 19), frames of
  32 KiB 1.025x, and whole Silesia files up to 1.02x.

## [0.2.1+zstd.1.6.0]

Advanced compression parameters and zstd-native's own, faster
compression mode, both new API: existing code and the default output are
unchanged, so this is a patch release (see the README's Versioning
section). Decompression is faster: 1.04x C libzstd 1.6.0 on Silesia on
the EPYC benchmark host. On the same host, decoding the same frames is
1.21x as fast as zrip 0.8.35 on Silesia and 1.42x over the benchmark's 92
cases (zrip is ahead on x-ray at level 1 by 3%, and level on random data).

### Added
- **Advanced compression parameters** (#118), on `Compressor`,
  `StreamEncoder` and `Encoder`: `set_strategy`, `set_window_log`,
  `set_hash_log`, `set_chain_log`, `set_search_log`, `set_min_match`,
  `set_target_length` and `set_literal_compression` (libzstd's
  `ZSTD_c_strategy` ... `ZSTD_c_literalCompressionMode`). Each overrides
  one parameter of the level's set; the output is byte-identical to
  libzstd 1.6.0's with the same level and parameters. New public types
  `Strategy` and `LiteralCompression`, and `Error::ParameterOutOfBound`
  for values libzstd rejects. Defaults and default output are unchanged.
  - At negative levels, `LiteralCompression::Enabled` compresses text much
    better (dickens at -5: ratio 1.47 to 2.15), and with `set_min_match(7)`
    it gives a better speed-for-ratio trade-off than the levels alone.
    Decoding such frames is about 26% slower than decoding raw literals,
    still 1.1-2.3 GB/s on the benchmark host.
- **zstd-native's own mode** (#65, #118): `set_libzstd_identical(false)`
  on `Compressor`, `StreamEncoder` and `Encoder` lets the encoder make its
  own, faster choices; the output is valid zstd but no longer
  byte-identical to libzstd's. Today it changes the `fast` strategy with
  raw literals (negative levels) and no dictionary: matches of 8 bytes or
  more, a search that steps over unmatched data faster, the predefined
  sequence tables, a raw block when the matches cover little, and
  Huffman-coded literals in blocks over 32 KiB that are almost all
  literals and compressible. Each
  level then compresses about 2.2 to 4.8 times as fast, with 4-30% larger
  output. On the EPYC benchmark host, at equal ratio on the Silesia files
  in 1-64 KiB frames, it compresses 1.06-2.09x as fast as zrip at each of
  zrip's levels -7 to 4.
  Other levels and parameters, and the default, are unchanged.
- `StreamEncoder::set_window_log` is now public and returns a `Result`
  (it panicked on an invalid value and was hidden).
- Documentation for the new parameters and the own mode: runnable
  examples on `Compressor`, `StreamEncoder`, `Encoder` and `Strategy`, a
  "Compression parameters" section in the crate docs, and README usage
  (whose status line said 0.1).

### Changed
- **Small inputs compress faster** (#118): the predefined sequence tables
  are built at compile time and copied, where libzstd builds them again
  for every block that uses them (most blocks of a small frame). On the
  EPYC benchmark host, 1 KiB frames: 1.43x at level -5, 1.22x at -1,
  1.08x at 1, 1.05x at 3; 4 KiB frames up to 1.06x. Larger inputs and the
  output are unchanged.
- **Fewer mispredicted branches in the `fast` and `dfast` searches**
  (#118): a table candidate's bytes are compared before its index is
  checked, as libzstd does (`ZSTD_match4Found_cmov`); the compiler had
  moved the index check first, a branch that mispredicts on the empty
  entries of a fresh table. The output is unchanged. This speeds up
  zstd-native's own mode (osdb in 64 KiB frames at -2: 1.36x) and the
  `portable` build (default output, 1-16 KiB frames: 1.11x on average);
  default x86-64 builds, which run assembly loops there, are unchanged.
- **Faster decoding of matches with offsets under 8** (#111): on x86-64
  with BMI2, their first 16 bytes come from one shuffle of the 8 bytes
  before the match, where libzstd (and zstd-native before) stored 4
  single bytes and read them back as 4 (a store-forwarding stall). The
  copy is inline in the sequence loop on AMD and out of line on Intel,
  and the loop tests the match's length and offset in the order each
  measured faster with. On the EPYC benchmark host, over four code
  layouts: Silesia levels 1-19 decode 1.9% faster (1.03x C libzstd's
  `dev` branch, from 1.01x), integer data with short runs up to 1.17x,
  8-byte delta-coded integers 1.5% slower (still 1.04-1.24x C). On an
  Intel i7-12800H, 4.3% faster on the cases measured there (integer data
  and text), none slower beyond noise (u64runs 0.99-1.00x).

## [0.2.0+zstd.1.6.0]

Follows libzstd 1.6.0 (2026-11-23), the release with CVE-2026-124851:
zstd-native now matches 1.6.0's compressed output and behaviour, and its
tests compare against C libzstd 1.6.0. No API change. This is a minor
release because the compressed bytes change in some configurations (see
below) and decoding and dictionary loading are stricter, so `^0.1` users
don't get them silently (see the README's Versioning section). zstd-native
had none of 1.6.0's memory-safety bugs; the fixes below are behaviour
differences and panics. Tracking issue #102.

### Changed
- **Compressed output follows libzstd 1.6.0** (byte-identical with it, no
  longer with 1.5.7) in three cases; everything else is unchanged:
  - **Long distance matching:** the gear hash reset now stores its hash
    (meta/zstd#5010). Every LDM frame changes: forced LDM, multithreaded
    LDM, and level 22 above 64 MiB or with an unknown size.
  - **Hand-made zstd-format dictionaries at levels 16-22:** the
    dictionary's literal and match length tables are built over the
    whole alphabet, and the optimal parser's statistics come from a
    defined bit cost (meta/zstd#4978). Dictionaries made by zstd's
    trainer are unaffected.
  - **Multithreaded compression on 32-bit targets:** jobs are at most
    256 MiB (job log 28), as in libzstd 1.6.0 (meta/zstd#4946, #4948), so
    level 22 with workers fits the address space.
- **Multithreaded streaming:** input given while a frame's end is being
  flushed is left for the next frame instead of failing with
  `StageWrong` (meta/zstd#4931). `Continue` during the end flush still
  fails.
- **Double-symbol Huffman literals:** once the first of the four streams
  runs out of room in the fast loop, the others keep decoding interleaved
  (three, then two, then one stream) instead of one at a time, and the
  last bytes use the double-symbol table. Literals whose quarters differ
  in entropy decode faster: mr at level 1 4% fewer cycles (#111, #113).
- **Speed against libzstd 1.6.0:** libzstd 1.6.0 decodes 7-11% faster
  than 1.5.7 (meta/zstd#4771). zstd-native decompresses 1.01-1.02x as
  fast as 1.6.0 (geomean over Silesia, levels 1-19), down from
  1.08-1.12x against 1.5.7; xml at levels 3-19 is up to 1% slower than
  1.6.0, and with one warm dictionary 4 KiB frames at level 19 decode
  7-8% slower (#111 stays open for decompression). Compression is
  unchanged: 1.06-1.40x libzstd 1.6.0 at levels 1-19. See BENCHMARK.md
  (#115).

### Fixed
- **Decoder, one-shot:** raw and RLE blocks larger than
  `Block_Maximum_Size` (min(window, 128 KiB)) are rejected as
  `Corrupted`, as libzstd 1.6.0 and the format specification (0.4.5) do;
  the streaming decoder already rejected them (#103, #107).
- **Decoder, streaming:** once a window of a frame's output precedes a
  block, the dictionary is out of reach, as in libzstd 1.6.0's streaming
  decoder (meta/zstd#5023); `StreamDecoder` accepted matches into it
  until the window buffer wrapped. The one-shot `Decompressor` keeps the
  whole dictionary, like libzstd's (#106, #112).
- **Decoder:** the bytes after the literals in the literal buffer are
  zeroed (libzstd 1.6.0, meta/zstd#5023). They held an earlier frame's
  literals, which the fast literal copy could leave in the caller's
  buffer past the returned length (initialized bytes, no undefined
  behaviour), also across calls of the per-thread cached decoder
  (#106, #112).
- **Encoder:** a zstd-format dictionary whose repcodes point beyond the
  content a prepared dictionary keeps (its last 16 MiB at levels 1-4)
  is rejected with `InvalidDictionary`, as in libzstd 1.6.0
  (meta/zstd#4915). It panicked at levels 1-2 (an `assert!` in the
  dictionary match loops) and produced output elsewhere (#104, #108).
- **Encoder:** the block splitter (levels 16-22) could write past its
  partition array at exactly 196 splits, a panic; the array has room for
  the block end now (meta/zstd#4918). Reaching it took about 30,000
  sequences in one block. Output is unchanged (#105, #109).

## [0.1.2+zstd.1.5.7]

Speed, and two fixes in streaming decompression from an independent code
review. No API change, and the compressed output is still the same bytes
as libzstd 1.5.7. Numbers are for an AMD EPYC 7543 (Zen 3), one core; see
BENCHMARK.md.

### Changed
- **Short match offsets:** matches with an offset under 16 are decoded 16
  bytes per store, with a byte shuffle (SSSE3; NEON on AArch64), from
  meta/zstd#4718. Data with short repeating periods or runs of small
  integers decompresses 1.3x to 12x faster; Silesia is unchanged (#60,
  #70).
- **Levels 1-4 with dictionaries or frequent flushes:** faster `fast` and
  `dfast` loops for dictionaries (dictMatchState, extDict) and for
  streaming once the buffer wraps (extDict), with ports of meta/zstd#4764
  and #4866. 1-4 KiB dictionary frames are up to 14% faster, and flushes
  at levels 3-4 3-9% faster (#62, #71).
- **Small blocks:** less Huffman and FSE table work per block, and a
  context with an attached dictionary continues its indices instead of
  clearing its hash table, as libzstd does. 1-4 KiB frames, with or
  without a dictionary, and frequent flushes are 3-14% faster (#72, #74).
- **`dfast` extDict loop in assembly** (levels 3-4, streaming with flushes
  and copied dictionaries): 2-5% faster. **Optimal parser** (levels
  16-22): only the prices of changed codes are recomputed, 4-42% faster
  on 4-16 KiB frames; dickens at level 19 in 4 KiB frames is 19% faster
  (#75, #77).
- **Streaming decompression into the caller's buffer:** `StreamDecoder`
  decodes blocks straight into the output when they fit, and
  `Decoder::read_to_end` straight into the `Vec`. Whole-output streaming
  is 2-12% faster and `read_to_end` 7% to 3.5x faster (#12, #73).
- **Cold dictionaries:** the first block after a dictionary is installed
  uses libzstd's prefetching sequence loop. 4 KiB frames with a cold
  110 KiB dictionary decode 23-27% faster (#11, #76).
- **Dictionary decompression:** frames use a dictionary's tables in place
  instead of copying them (`Dictionary` clones now share them, like
  `ZSTD_DCtx_refDDict`), load a cold dictionary's tables up front, use
  its double-symbol Huffman table once warm, and copy matches in the
  dictionary in 16-byte chunks; a dictionary installed again stays warm.
  4 KiB frames with a 110 KiB dictionary take 28-31% less time warm (on
  par with libzstd to 7% less) and 28-34% less right after switching
  dictionaries (17-21% less than libzstd); Silesia in 4 KiB dictionary
  frames decodes 29-51% faster (#80).
- **Dictionary parsing and fresh decompressors:** a `Dictionary` keeps
  only the tables frames use (18 KB instead of 34.5 KB, built in place),
  FSE tables with low-probability symbols are built without libzstd's
  slow spread, a decompressor's literal buffer comes with it, and a
  dictionary's first frame doesn't build its double-symbol table for
  small literal sections. With a 110 KiB dictionary, parsing is 3-8%
  faster, and 4 KiB frames through a fresh decompressor take 14-15% less
  time (8-29% less than libzstd); parsing a dictionary per frame is on par
  with libzstd. Silesia decodes about 1% faster.

### Fixed
- **`read_to_end` reservation from an untrusted header:** at the start of
  a frame, `Decoder::read_to_end` reserved the frame's declared content
  size, capped only by the window limit, so a ~20-byte frame claiming a
  large content size made it reserve 128 MiB (2 GiB with
  `set_window_log_max(31)`) before any block was checked. The reservation
  is now also bounded by what the input at hand can produce; real frames
  reserve as before (#85).
- **Progress kept when the window buffer can't be allocated:** when
  `StreamDecoder::decode` had already written part of a frame into the
  caller's buffer and then failed to allocate its window buffer, it
  returned an error and dropped the counts of what was read and written.
  It now returns that progress, and the next call returns the error until
  `reset()` (#85).

## [0.1.1+zstd.1.5.7]

Speed only: no API change, and the compressed output is the same bytes as
0.1.0 (and libzstd 1.5.7). Numbers are for an AMD EPYC 7543 (Zen 3), one
core, Silesia; see BENCHMARK.md.

### Changed
- **Levels 5-12:** 3.7-5.6% faster compression (Silesia geomean), from a
  port of meta/zstd#4841 to the row match finder: the head slot is masked
  out once, the first 16 bytes of a candidate are compared without
  branches, and the BMI2 search is inlined into the parser (#61).
- **Steadier encoder speed:** speed no longer depends on where the code
  lands in memory or on the size of the environment (#34, #66).
  - The row finder's update loop reads the next row head before the
    current stores, which also makes repetitive inputs faster at levels
    5-12. For example, nci at level 5 went from 182-221 to 232-239 MiB/s
    across binary copies.
  - The level 1-2 asm loop is aligned to 64 bytes.
  - The optimal parser's hottest loop is pinned to one alignment.
- **FSE tables** are built in one fused pass (port of meta/zstd#4836),
  for both decoding and encoding. Small frames (1-64 KB) decompress
  1.3-3.8% faster (#59).
- **Huffman asm decoding loops** use `tzcnt` instead of `bsf`: 0.7-1.8%
  faster where those loops run (#57).

## [0.1.0+zstd.1.5.7]

The first release. It is compatible with libzstd 1.5.7: the same compressed
bytes for the same parameters, and the same or stricter acceptance of
compressed input.

### Added
- **Decompression**
  - one-shot (`decompress`, `decompress_to_slice`, `Decompressor`)
  - streaming (`Decoder` over `std::io::Read`, and the push-style
    `StreamDecoder` without `std`)
  - every frame and block type, checksums, concatenated and skippable
    frames
  - dictionaries (`Dictionary`)
  - a window limit for streaming
- **Compression**, byte-identical to libzstd 1.5.7
  - every level (negative to 22) and strategy, with libzstd's pre- and
    post-block splitters
  - one-shot (`compress`, `compress_to_slice`, `Compressor`)
  - streaming (`Encoder` over `std::io::Write`, and the push-style
    `StreamEncoder`, call for call like `ZSTD_compressStream2`, flushes
    included)
  - dictionaries, loaded or prepared (`EncoderDictionary`, libzstd's
    `ZSTD_CDict`), attached, copied or reloaded as libzstd decides
  - long distance matching
  - multithreaded compression (`set_workers`)
  - frame options: content checksum, content size and dictionary ID
    (`set_checksum`, `set_content_size_flag`, `set_dict_id_flag`)
- **`no_std` + `alloc`**, with the `std` feature on by default
- **Speed:** at or above libzstd's speed on one core (see BENCHMARK.md)
  - x86-64 assembly for the Huffman decoding loops and for the level 1-4
    match finders
  - BMI2 code paths, selected at run time
  - on Linux x86-64, match finder tables of 8 MiB and more on
    transparent huge pages (`madvise`)
  - multithreaded compression at or above libzstd's speed with 1-16
    workers
  - the `portable` feature turns all of these off, to test the fallbacks
- **Fuzzing:** cargo-fuzz targets differential against libzstd (`fuzz/`)
- **CI:**
  - tests on Linux, Windows and macOS (x64, arm64, i686)
  - cross builds (`no_std`, wasm32)
  - MSRV 1.89
  - fuzzing, Miri, cargo-deny and OpenSSF Scorecard

[Unreleased]: https://github.com/zcsizmadia/zstd-native/compare/v0.5.4...HEAD
[0.5.4+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.5.4
[0.5.3+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.5.3
[0.5.2+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.5.2
[0.5.1+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.5.1
[0.5.0+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.5.0
[0.4.1+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.4.1
[0.4.0+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.4.0
[0.3.0+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.3.0
[0.2.2+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.2.2
[0.2.1+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.2.1
[0.2.0+zstd.1.6.0]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.2.0
[0.1.2+zstd.1.5.7]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.1.2
[0.1.1+zstd.1.5.7]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.1.1
[0.1.0+zstd.1.5.7]: https://github.com/zcsizmadia/zstd-native/releases/tag/v0.1.0
