# zstd-native: design and roadmap

Sibling project of [xz-native](https://github.com/zcsizmadia/xz-native).

## Goals

In priority order:

1. **Performance.** On par with or faster than C libzstd 1.6.0 (built as
   distributions build it: `-O3`, run-time BMI2 dispatch, the x86-64 asm
   Huffman decoder), and so faster than every Rust zstd crate. Measured
   continuously against libzstd, ruzstd and structured-zstd.
2. **Pure Rust.** No C in the library, `no_std` + `alloc`.
3. **Compatibility with libzstd 1.6.0.** Everything libzstd produces
   decodes to the same bytes; corrupt input is rejected (never a panic).
   zstd-native may be stricter than libzstd, never more lenient.
4. **Full testing.** Differential tests against libzstd, corruption tests
   with debug assertions, fuzzing, a cross-platform CI matrix.

`third_party/zstd` (git submodule, v1.6.0) is the reference for the
algorithms and is never compiled into the library.

## Existing crates

First measurements, from the start of the project (against libzstd 1.5.7);
[BENCHMARK.md](../BENCHMARK.md) has the current ones.

| Crate | Type | Decode speed vs libzstd (EPYC 7543) |
|---|---|---|
| `zstd` | Bindings to C libzstd | the reference |
| `structured-zstd` | Pure Rust | ~0.9x |
| `ruzstd` | Pure Rust | ~0.3x |

## Layout

```
crates/zstd-native/   the library (no_std + alloc; `std` for CPU detection)
  src/bits.rs         backward bit reader (raw pointers, libzstd's BIT_DStream)
  src/fse.rs          FSE: normalized counts, Huffman-weight decoding,
                      sequence tables (one combined LL/OF/ML table)
  src/huf.rs          Huffman: X1 and X2 tables, 4-stream fast loops
  src/huf_asm.rs      x86-64 asm! Huffman loops
  src/block.rs        literals, sequences header, fused decode+execute loop
  src/seq_asm.rs      x86-64 asm! sequence loop (dictionary frames and long matches, AMD)
  src/frame.rs        frame headers
  src/dict.rs         zstd-format and raw content dictionaries
  src/enc/           the encoder (enc/mod.rs lists its modules;
                      enc/cdict.rs: compression dictionaries)
  src/decoder.rs      Decompressor, one-shot API (Vec / slice)
  src/stream.rs       StreamDecoder, push-style streaming
  src/io.rs           Decoder and Encoder over std::io
  src/error.rs        Error
  src/xxhash.rs       XXH64 content checksum
  src/cpu.rs          run-time CPU feature detection
crates/zstd-bench/    criterion benchmarks, differential and corruption
                      tests (C libzstd via the `zstd` crate), profiling driver
third_party/zstd/     zstd 1.6.0 source (reference only)
```

## Implementation notes (decoder)

- **Output** goes through raw pointers so one code path serves a `Vec`'s
  spare capacity, a caller's slice and the streaming window. The
  fast path copies in 16-byte chunks that overrun by up to 32 bytes, so it
  runs only while the output has that room; the last sequences of a
  buffer take an exact path, as in libzstd. `decompress()` reserves
  content size + 32 so every sequence takes the fast path.
- **Literals** decode into a separate buffer with 32 bytes of slack; raw
  literals with 32 bytes of slack after them in the input are used in place.
- **Sequence loop**: one combined FSE table (LL at 0, OF at 512, ML at 768,
  region offsets folded into `next_state`), so the loop needs one table
  pointer; repeat offsets as scalars; dictionary matches in a cold
  function. These cut the loop from 87% to ~95% of libzstd's speed by
  keeping its state in registers. Then to ~99-100%: bounds checks as plain
  address comparisons (in `u64`, so they can't wrap on 32-bit) instead of
  `saturating_sub` (+3%), and one read for the three FSE state updates
  (up to 26 bits, split with shifts and masks) instead of three dependent
  reads (+1-3%). Tried and rejected: decoding batches of sequences before
  executing them (-15%), prefetching the match source just before the
  copy (-3%), reading all extra bits at once when they total under 31
  bits (+1-3% on logs and numeric data, -3% on text: the extra branch
  mispredicts), reading offset and match length bits together (-9%: the
  loop's register allocation is fragile; measure every change).
  Then to 1.05-1.09x (Silesia geometric means, EPYC): a fast loop with
  the sentinel bit reader of the Huffman loops (`bits::FastBits`: the
  container kept left-aligned with a 1 bit below the valid bits, so a
  read is one shift and a reload needs no bounds check, two registers
  instead of four), run while 16 bytes remain before the stream start
  (at most two 8-byte reloads per sequence); the checked reader finishes
  the block. Rejected: decoding literals into the output buffer after the
  block's room (libzstd's `ZSTD_in_dst`, one write stream instead of
  two): neutral once code alignment was held constant. Not tried: large
  literals at the end of the block's room, to save the memory of the
  separate buffer (meta/zstd#5155). Making that memory 2x and 4x as large
  costs 0.1-0.3% on Zen 3, so there is little to save.
- **Code alignment**: the hot loops' speed swings 2-5% with their
  placement mod 64, which the linker decides from the whole binary
  (issue #19: the criterion and `profile_decode` binaries differed by
  3%). `align_hot_loop!(pad)` (an `asm!` `.p2align 6` plus `pad` nops in
  the loop's preheader, as libzstd's `.p2align` before its sequence
  loop) pins the loop's first instruction relative to the function;
  `pad` is tuned per loop so the sequence loop starts on a 64-byte
  boundary (the other three residues measured 2-4% slower) and the
  Huffman loops too (32 mod 64 measured 2% slower). The exit of the fast
  sequence loop is a `#[cold]` call so the loop, not its exit, follows
  the padding. Re-check with `objdump` after changing a loop's entry.
- **Huffman**: X1 (one symbol per lookup) and X2 (up to two), chosen per
  block with libzstd's `HUF_selectDecoder` timing table. The X2 table is
  derived from the X1 table (cell `i` = X1 at `i`, plus X1 at
  `(i << n1) & 2047` when that code fits), built from one template per code
  length. Fast loops decode 5 lookups per stream per iteration with no
  bounds checks (iteration count computed up front), until the output of a
  stream or the literals section's start is near: a stream may read on into
  the one before it, as in libzstd. The loops' code is sensitive: without
  the array of low bounds (a plain 0 instead), the X2 loop spilled more
  registers and was 4% slower. Stream tails use the
  X2 table when it's built, else X1, and every stream must be consumed
  exactly, so X1 and X2 accept exactly the same inputs. (The fast path of libzstd up to 1.6.0 skips
  that end check.)
- **CPU features**: hot loops are compiled generic and with BMI2
  (`#[target_feature]`), picked at run time; `portable` forces generic.
- **Small inputs** (per-frame setup; `examples/small_frames.rs`,
  `examples/huf_read.rs`): Huffman tree reads were 1.7x libzstd's cost.
  Fixed by building the X1 table from SSE2 per-weight symbol masks (counts
  by popcount, order by set bits) instead of a histogram and a counting
  sort, whose read-modify-write chains on equal weights serialized
  through store-to-load forwarding (portable fallback: 4 interleaved
  quarters); an inlined slow-path reload for short streams (weights,
  stream tails); FSE table builds without bounds checks and with LZCNT;
  and a per-thread cached decoder for the one-call functions (a fresh
  decoder zeroes ~40 KB of tables). 1.25-1.5x libzstd at 100 bytes,
  1.0-1.1x at 1-16 KB.
- **Huffman asm** (`huf_asm.rs`): libzstd's `huf_decompress_amd64.S` X1
  and X2 loops ported to `asm!` (same registers and instructions), run in
  bounded chunks computed by the same Rust code as the Rust loops. Which
  is faster depends on the microarchitecture: the asm is 12% faster on
  Intel Alder Lake and 6% slower on AMD Zen 3 (its `movb %ah` stores), so
  it runs on non-AMD CPUs with BMI2 and the Rust loops run on AMD. On
  literal-heavy data (`skewed`) zstd-native is 1.04x libzstd on Zen 3.
  On AMD with BMI2, single-symbol literals take a shorter asm loop of
  zstd-native's own (`huf_asm::x1_short`): 4 instructions per symbol (no
  look-ahead lookup, the `shrx` count in the table pointer's low bits,
  no stack in the loop), and with it the double-symbol loop only for
  codes short enough that most of its lookups decode two symbols
  (`huf::X2_MIN_PAIR_RATE_SHORT`). Not yet measured on Intel.

## Roadmap

1. Decoder speed at or above libzstd's. Against 1.6.0, whose decoder is
   7-11% faster than 1.5.7's: Silesia geometric means 1.08-1.10x at levels
   1-19 (0.5.3, BENCHMARK.md). Next (#111): libzstd's development branch
   has a rewritten, faster sequence decoder (meta/zstd#5155); measure
   against it, and catch up where it's ahead.
2. ~~Streaming decoder~~ (done: `stream.rs`, `io.rs`; window buffer of
   window + 2 blocks + 64 with the old segment as history after a wrap;
   0.98-1.21x libzstd's streaming decoder in first measurements), and
   straight into the caller's buffer when it can hold the frame (#12).
3. Encoder, byte-identical with libzstd per level (the oracle for tests;
   it makes speed the only variable). Done: fast (levels 1-2 and
   negative; `enc/`, issue #6) and dfast (levels 3-4, #7), 0.90-0.96x
   libzstd's speed; the lazy family (greedy, lazy, lazy2 with the hash
   chain and row-based match finders, btlazy2: levels 4/5 to 15, #8), on
   par with libzstd in first measurements; the optimal parser (btopt,
   btultra, btultra2: levels 16-22, down to 11 for small inputs, with
   btultra2's two-pass first block, `enc/opt.rs`) and the post-block
   splitter (`enc/split.rs`, #9), 0.9-1.05x libzstd's speed in first
   measurements. Streaming compression (#10, `enc/stream.rs`,
   `io.rs`): a port of `ZSTD_compressStream2` in buffered mode (input
   ring buffer of window + block, libzstd's end-of-input shortcut, flush
   and end), with the extDict variants of every match finder for the
   wrapped ring; byte-identical with libzstd for the same calls.
   Dictionaries (#22, `enc/cdict.rs`): zstd-format and raw content
   (`ZSTD_compress_insertDictionary`, `ZSTD_loadCEntropy`,
   `ZSTD_loadDictionaryContent` with its size limits), CDicts with tagged
   `fast`/`dfast` tables (`EncoderDictionary`), and how a context uses
   one (`ZSTD_compressBegin_internal`): attached for small sources (the
   `_dictMatchState` variants of every match finder search its tables),
   copied above the per-strategy cutoffs (the dictionary is then the
   extDict, kept in its own buffer), or reloaded with the frame's
   parameters for large sources; the dictionary's entropy tables seed the
   first block and the optimal parser's statistics, its ID goes in the
   frame header. Byte-identical with libzstd for loaded
   (`ZSTD_CCtx_loadDictionary`) and referenced (`ZSTD_CCtx_refCDict`)
   dictionaries, one-shot, reused and streaming; on par with libzstd's
   speed in first measurements. Not ported: dedicated dictionary search
   (off by default). Prefixes (#153, `ZSTD_CCtx_refPrefix`) are loaded
   into the context's tables for one frame, one-shot, streaming and
   multithreaded, with long distance matching. The API takes a shared
   buffer (`Prefix`) rather than a lifetime: match states and worker
   threads keep the content alive, so no new `unsafe` is needed.
   Long distance matching (#24, `enc/ldm.rs`): a port of `zstd_ldm.c`
   (gear rolling hash, XXH64-bucketed table, `ZSTD_ldm_generateSequences`
   with its window, `ZSTD_ldm_blockCompress`) and of the optimal parser's
   LDM candidates (`ZSTD_optLdm_*`), as libzstd enables it by itself
   (`btopt` and above with `windowLog >= 27`: level 22 above 64 MiB or
   for unknown sizes), with raw-content dictionaries loaded into its
   table; byte-identical with libzstd, also forced on at every level
   (`set_long_distance_matching`, #151). Not ported: the parameters that
   tune it (`ZSTD_c_ldm*`).
   Compression parameters (#118): libzstd's strategy, logs, minimum
   match, target length and literal compression mode, byte-identical with
   it at the same values.
   zstd-native's own mode (#65, `set_libzstd_identical(false)`): faster
   choices for the `fast` strategy at negative levels; valid zstd, but not
   libzstd's bytes. For `greedy` to `btlazy2` (levels 5-15 for large
   inputs), and levels 11-15 up to 16 KiB, it has a match finder of its own
   (`enc/own.rs`, #195; a dictionary is searched in tables of its own, or loaded
   for much larger frames; streams keep its window in one piece, multithreaded jobs
   load the previous one's end; levels 12-15 up to 16 KiB run libzstd's
   optimal parser on it, `enc/own_opt.rs`), 0.47-0.93x the time of the default
   levels at equal size. No change around libzstd's own finders had beaten
   the existing levels at 1-19 (#118).
   Speed (#17, #50, see BENCHMARK.md): faster than libzstd 1.6.0 at every
   level measured on one core of the EPYC host (Silesia geomean
   1.07-1.09x at levels 1-4, 1.09-1.26x at 5-15 against every C build,
   1.40x at 19).
4. ~~Multithreaded compression~~ (done, #23, `enc/mt.rs`, with `std`): a
   port of `zstdmt_compress.c` and of how `ZSTD_compressStream2` drives it
   (`nbWorkers >= 1`; still single-threaded for known sizes up to 512
   KiB). Frames are cut into jobs of `ZSTD_c_jobSize` bytes (default
   `4 << windowLog`, at least 1 MiB), or shorter at a flush or the end;
   each job is a separate compression (`ZSTDMT_compressionJob`): the
   first writes the frame header and uses the dictionary, the others
   start from the previous job's last `overlap` bytes (`ZSTD_c_overlapLog`,
   a raw-content prefix with `forceMaxWindow`) with invalidated repcodes,
   in 512 KiB chunks, the last ends the frame. Workers are std threads,
   started with the first multithreaded frame and kept by the compressor;
   jobs own their input (prefix included) and output, and are written out
   in order, so the output never depends on timing. LDM runs serially per
   job over a copy of libzstd's round input buffer (whose wrap points
   decide the LDM window's segments) and gives the job external
   sequences. Byte-identical with libzstd for the same worker count, job
   size and overlap log: one-shot (`ZSTD_compress2`) and streaming,
   every strategy, flushes, pledged sizes, dictionaries, LDM. Speed
   (#29): at or above libzstd with 1-16 workers at levels 1-19 on the
   EPYC host (1.10-1.57x libzstd 1.6.0 with 16 workers). The job input is
   placed 2 KiB from the caller's input mod 4 KiB, which avoids glibc's 4K-aliasing
   `memcpy` path. With 8+ workers the job table is twice libzstd's (up to
   256 MiB of job input). `ZSTD_c_rsyncable` is
   ported since 0.4.0 (`set_rsyncable`).
   The frame parameters `ZSTD_c_checksumFlag`, `ZSTD_c_contentSizeFlag` and
   `ZSTD_c_dictIDFlag` are exposed (`set_checksum`, `set_content_size_flag`,
   `set_dict_id_flag` on `Compressor`, `StreamEncoder` and `Encoder`), in
   every mode; as in libzstd's MT path, the multithreaded context hashes
   the input as it takes it and writes the checksum after the last job.
5. ~~Fuzzing~~ (done, #13: cargo-fuzz targets differential against
   libzstd, see [Fuzzing](#fuzzing)), Miri, CI matrix (x86-64/AArch64,
   Linux/Windows/macOS, 32-bit; done). AArch64 tuning is open (#63); it
   needs measurements on ARM hardware (#45).
6. Follow libzstd after 1.6.0 (#42), first the frames its next release
   rejects (#150).
7. Features: ~~prefix dictionaries~~ (done, #153, `prefix.rs`).
   ~~Dictionary training~~ (done, #154, `enc/train.rs`): FastCOVER, libzstd's default trainer, and
   `ZDICT_finalizeDictionary`, with libzstd 1.6.0's dictionaries byte for
   byte. Part of the crate without a feature: it is small, and not linked
   into programs that don't call it. Not ported: plain COVER, the legacy
   trainer, `shrinkDict` and training with threads.
   ~~Seekable format~~ (done, #176, `seekable.rs`): a port of
   `contrib/seekable_format`, with its bytes (it sets
   `ZSTD_c_srcSizeHint` to the frame size, so that is ported too). The
   reader is `Read + Seek`; as libzstd's it rejects frames that don't end
   where the table says.

## Benchmarks

Authoritative numbers come from the EPYC host (AMD EPYC 7543, Zen 3,
AVX2/BMI2), one pinned core (`taskset -c 8`), `cargo bench -p zstd-bench
--bench decode`. Datasets: the zstd C sources (text), synthetic logs,
numeric binary, random; add Silesia with `ZSTD_BENCH_CORPUS`.

## Fuzzing

`fuzz/` holds cargo-fuzz targets (libFuzzer, nightly only; its own
workspace, so the stable CI only checks that it compiles). Every target
compares zstd-native with C libzstd 1.6.0 (the `zstd` crate), and each
input picks its parameters with `arbitrary`:

| Target | Input | Checks |
|---|---|---|
| `decode` | arbitrary bytes | never panics; the asm and Rust Huffman loops, the slice and the `Vec` APIs agree; whatever zstd-native accepts, libzstd accepts with the same output |
| `stream_decode` | arbitrary bytes, input pieces, output sizes, a dictionary from arbitrary bytes (raw, trained, or trained and mutated), a window limit | as `decode` for `StreamDecoder` against `ZSTD_decompressStream`, plus the one-shot and `std::io::Read` decoders |
| `decode_valid` | arbitrary data and parameters (level -7 to 22, checksum, content size, window log, long distance matching, dictionary, flush points) compressed by libzstd | every zstd-native decoding API returns the data exactly, with input and output pieces of arbitrary sizes |
| `compress` | arbitrary data and parameters (level, window log, long distance matching and its parameters, workers, job size, overlap, rsyncable jobs, checksum, content size and dictionary ID flags, frames without a magic number, loaded or prepared dictionaries or a prefix from arbitrary bytes), one-shot with a reused context or a streaming script of input pieces, flushes, frame ends and output sizes | byte-identical with libzstd for the same calls; both libraries decode it back |
| `decode_options` | arbitrary bytes, or frames compressed by libzstd, intact or damaged; no magic numbers, ignored checksums, up to three dictionaries chosen by ID | as `decode` and `stream_decode` with the same options on both sides; intact frames decode |
| `seekable` | arbitrary data, frame sizes and frame ends; changes to the seek table's entries and to the file; positions to read | the file is libzstd's (`contrib/seekable_format`); whatever `SeekTable` and `SeekableDecoder` accept, libzstd reads with the same frames and content; reads from any position give that content |
| `train` | arbitrary samples and training parameters (dictionary, segment and dmer size, steps, counters, acceleration, split, level, ID), or content to finalize | the dictionary is libzstd's, or both fail; both libraries accept it |

The Huffman `asm!` loops are forced on and off per input
(`__private::set_asm`); the generic code paths need a build with
`--features portable`. Decoding arbitrary bytes caps the output at 8 MiB
(an RLE block expands 3 bytes to 128 KiB); the optimal parser gets at
most 48 KiB of data per input.

```sh
cargo install cargo-fuzz
cd fuzz
cargo +nightly run --release --bin seeds -- corpus   # seed frames for decode and stream_decode
cargo +nightly fuzz run decode -- -max_len=65536 -timeout=30
cargo +nightly fuzz run compress --features portable -- -max_len=131072 -timeout=30
cargo +nightly fuzz run compress -- -fork=8 -ignore_crashes=1 -max_len=131072 -timeout=30
cargo +nightly fuzz cmin decode                      # minimise the corpus
```

Crashes land in `fuzz/artifacts/<target>/`; `cargo fuzz fmt <target>
<file>` prints the `arbitrary` structure of an input, `cargo fuzz tmin`
minimises it. With AddressSanitizer (the default), build libzstd without
use-after-scope checks (`CFLAGS="-fsanitize=address
-fno-sanitize-address-use-after-scope"`): clang 14 poisons a constant
local table in `zstd_opt.c` that it promoted to a global, a false
positive. Every bug the fuzzers find gets a regression test in
`crates/zstd-bench/tests/`.
