# Benchmarks

zstd-native 0.2.1 (main `5f37c74`) against C libzstd 1.6.0 and
[structured-zstd](https://crates.io/crates/structured-zstd) 0.4.4, the
fastest other pure-Rust zstd crate. [ruzstd](https://crates.io/crates/ruzstd)
decompresses 3-7x slower than zstd-native, so it isn't in the tables.
0.2.2 decodes small frames and dictionary frames faster than these tables
show (see the [changelog](CHANGELOG.md)); neither it nor structured-zstd
0.5.0 has been measured here yet.
Other levels and multithreading, measured against C only, are in
[More levels and multithreading](#more-levels-and-multithreading); small
frames, flushes, dictionaries and streaming decompression are in
[Small frames, flushes, dictionaries, streaming](#small-frames-flushes-dictionaries-streaming).
The previous tables, of zstd-native 0.2.0 (main `2c633cf`), are in this
file's history ([#115](https://github.com/zcsizmadia/zstd-native/pull/115));
those against libzstd 1.5.7 are in
[#91](https://github.com/zcsizmadia/zstd-native/pull/91).

## Setup

- **Machine:** AMD EPYC 7543 (Zen 3), Ubuntu, one core per run (`taskset`).
- **libzstd:** the [`zstd`](https://crates.io/crates/zstd) crate's build
  (zstd-sys 2.2.0, libzstd 1.6.0, `-O3`, run-time BMI2 dispatch, the
  x86-64 asm Huffman decoder): what Rust users of C zstd get.
- **Data:** the [Silesia corpus](https://sun.aei.polsl.pl/~sdeor/index.php?page=silesia),
  each file compressed or decompressed whole, in memory.
- **Contexts:** every library reuses its context. zstd-native and libzstd
  write into a preallocated buffer. structured-zstd's
  `compress_slice_to_vec` returns a new `Vec`, which costs it 1-2% at most.
- **Decompression input:** frames that libzstd 1.6.0 compressed at the
  given level, so every library decodes the same frames.
- **Runs:** each file, level and library ran at least 1.5 s (8 s at
  level 19, 1 s for decompression) from each of three copies of the
  binary (made with `cp`, at paths of different lengths), in two rounds:
  six runs per cell. Each table (one level, one direction) ran on one
  core, its runs in a new random order each round. Each figure is the
  best of the runs. The median gives the same geomeans within 0.01x.
  Cells whose copies differed by more than 5%, or whose best and median
  fell on different sides of 1.00x against libzstd or structured-zstd,
  got 2 more rounds (12 runs). The step that picks those cells worked
  this time (in the 0.2.0 tables it failed, and their extra rounds ran
  after all the tables): each table's extra rounds ran right after its
  first two, in the same lane, for 75 cells.
- **One table per socket:** two tables ran at a time, with nothing else
  running: the compression tables and the flushes on CPU 8 (socket 0),
  the decompression tables and the other small-frame tables on CPU 40
  (socket 1), each with its memory on its own node (`numactl --membind`).
  Before the run, sao, osdb, nci and samba at levels 2 and 3 (both
  libraries, 3 copies, 3 rounds) ran alone on CPU 8, alone on CPU 40, on
  both at once, and alone on CPU 8 again. The cells run in parallel were
  within 1.3% of the same cells run alone (median of the runs, geomean
  1.000-1.001), the same spread as the repeat alone (0.990-1.011, geomean
  0.998). CPU 40 ran both libraries 0.5% slower than CPU 8, which leaves
  their ratio unchanged (geomean 1.000).
- **Against the previous release:** a build of `2c633cf` (the code of
  zstd-native 0.2.0, measured in the previous tables, with the same
  zstd-sys 2.2.0) ran interleaved in the same rounds: compression at
  levels 1-4, 9 and 19, and decompression at every level.
- **Why three copies:** speed can move several percent with where the
  binary's data and stack land in memory (see
  [#34](https://github.com/zcsizmadia/zstd-native/issues/34)). Some cells
  are bimodal: x-ray decoded at level 1 by zstd-native (0.2.1 and 0.2.0,
  copies 14% apart), webster decoded at level 3 by every library (3-10%),
  and libzstd's compression of nci and xml at levels 5-9 (the `zstd`
  crate's build up to 20% between copies, the gcc-built libzstd.a up to
  39%), with the same instruction count. The best of the runs takes that
  noise out of the comparison; where the median differs, the text gives
  both.
- **Reproduce:**
  `cargo run --release -p zstd-bench --example profile_encode -- <file> <level> <native|c|structured> <seconds>`
  (and `profile_decode`), with `ZSTD_BENCH_CORPUS=<silesia dir>`.

Speeds are MiB/s of uncompressed data. Above 1.00x, zstd-native is faster.
**zstd-native's output is byte-identical to libzstd 1.6.0's**, so their
ratios are the same; the compressed sizes were checked equal in every
compression cell of this file (and the 0.2.0 build's too).
structured-zstd's output differs from libzstd's, and its ratios differ by
up to 2.6% (x-ray at level 3), in either direction.

## Summary (geometric mean over the 12 files)

| | vs libzstd 1.6.0 | vs structured-zstd 0.4.4 | vs zstd-native 0.2.0 (median) |
|---|---:|---:|---:|
| Compression, level 1 | 1.07x (1.04-1.22) | 1.09x (1.01-1.19) | 1.00x (1.00-1.01) |
| Compression, level 3 | 1.06x (1.03-1.11) | 1.05x (1.01-1.14) | 1.00x (1.00-1.00) |
| Compression, level 9 | 1.19x (1.15-1.28) | 1.13x (1.10-1.18) | 1.00x (0.99-1.00) |
| Compression, level 19 | 1.41x (1.24-1.70) | 1.14x (1.06-1.24) | 1.00x (1.00-1.00) |
| Decompression, level 1 frames | 1.03x (1.02-1.06) | 1.02x (0.94-1.12) | 1.02x (1.01-1.03) |
| Decompression, level 3 frames | 1.03x (1.01-1.05) | 0.998x (0.93-1.04) | 1.02x (1.01-1.03) |
| Decompression, level 9 frames | 1.04x (1.01-1.06) | 1.02x (0.95-1.06) | 1.02x (1.00-1.03) |
| Decompression, level 19 frames | 1.04x (1.02-1.09) | 1.04x (1.01-1.07) | 1.02x (1.01-1.02) |

The ranges in brackets are the slowest and fastest file. zstd-native
compresses faster than libzstd 1.6.0 and structured-zstd on every file
and level, by the best and by the median of the runs (the closest:
structured-zstd on x-ray at level 3, 1.008x, and on sao at level 1,
1.010x by the best and 1.006x by the median).

**Decompression against libzstd 1.6.0:** zstd-native decodes 3-4% faster
(1.033x, 1.032x, 1.036x and 1.044x at levels 1, 3, 9 and 19; the same
within 0.004x by the median), up from 1.01-1.02x in the 0.2.0 tables,
with the short-offset match copies of
[#129](https://github.com/zcsizmadia/zstd-native/pull/129) and the other
decoder work since 0.2.0. By the best of the runs, every file is 1.01x
or more (the lowest: xml at levels 3 and 9, 1.012x). By the median, one
cell is below 1.00x: x-ray at level 1 (0.992x; zstd-native bimodal there,
copies 14% apart, 1.062x by the best).
[#111](https://github.com/zcsizmadia/zstd-native/issues/111) tracks the
remaining gaps (dictionary decoding of small frames, below).

**Against structured-zstd 0.4.4,** whose decoder is faster than 0.4.3's
(zstd-native's lead went from 1.06-1.08x against 0.4.3 to 1.00-1.04x;
at level 3 the geomean is 0.998x, 0.997x by the median),
zstd-native is slower at decoding these cells, by the best of the runs
(the median within 0.007x of it, apart from x-ray at level 1):
- level 1: sao 0.943x, x-ray 0.957x (0.893x by the median; bimodal),
  osdb 0.968x, nci 0.973x, mozilla 0.997x;
- level 3: sao 0.926x, x-ray 0.944x, nci 0.970x, ooffice 0.980x,
  mozilla 0.998x;
- level 9: sao 0.954x, nci 0.970x.

**Against zstd-native 0.2.0,** interleaved with this run: compression has
the same speed (geomean 0.998-1.002x at levels 1, 3, 9 and 19, 1.00x at 2
and 4; every file 0.99-1.01x by the median). Decompression is 1.6-1.8%
faster (geomean by the median; 1.013-1.020x by the best), every file
1.00-1.03x by the median. By the best, two cells are below 1.00x: mozilla
at level 9 (0.961x; 0.2.0's best run there is 6% above its median, 1.012x
by the median) and the bimodal x-ray at level 1 (0.999x, 1.012x by the
median).

**Level 1 compression against libzstd** is 1.07x here, 1.09x in the 0.2.0
tables. zstd-native's speed didn't change (the 0.2.0 build, run
interleaved, is also 1.07x against libzstd here): the `zstd` crate's build
measured up to 4% faster at level 1 in this run (2.5-3.9% on dickens,
reymont, samba, webster and xml), with the same libzstd 1.6.0 and zstd-sys
2.2.0, in a new bench binary. Level 9 moved the same way, from 1.20x to
1.19x.

Level 19 compression speeds have one decimal (2.3-6.4 MiB/s), so
single-file ratios there are ±2-4%.

## More levels and multithreading

Measured against C libzstd 1.6.0 only, at main `5f37c74`.

### Levels 1-4

One level per core, against the `zstd` crate: best of the runs, and in
brackets the median (2 rounds, 4 for cells whose copies differed by over
5%):

| File | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens | 1.04x (1.04x) | 1.04x (1.03x) | 1.03x (1.03x) | 1.03x (1.03x) |
| mozilla | 1.06x (1.06x) | 1.05x (1.07x) | 1.08x (1.08x) | 1.08x (1.08x) |
| mr | 1.07x (1.07x) | 1.07x (1.07x) | 1.06x (1.07x) | 1.06x (1.06x) |
| nci | 1.10x (1.10x) | 1.10x (1.11x) | 1.05x (1.06x) | 1.06x (1.06x) |
| ooffice | 1.06x (1.06x) | 1.07x (1.07x) | 1.08x (1.09x) | 1.08x (1.09x) |
| osdb | 1.05x (1.05x) | 1.08x (1.06x) | 1.06x (1.06x) | 1.06x (1.06x) |
| reymont | 1.04x (1.03x) | 1.03x (1.03x) | 1.03x (1.04x) | 1.03x (1.03x) |
| samba | 1.04x (1.04x) | 1.07x (1.07x) | 1.04x (1.05x) | 1.05x (1.05x) |
| sao | 1.05x (1.05x) | 1.05x (1.05x) | 1.09x (1.09x) | 1.08x (1.08x) |
| webster | 1.04x (1.04x) | 1.04x (1.04x) | 1.04x (1.04x) | 1.04x (1.04x) |
| x-ray | 1.22x (1.21x) | 1.14x (1.14x) | 1.11x (1.11x) | 1.10x (1.10x) |
| xml | 1.07x (1.07x) | 1.09x (1.10x) | 1.05x (1.05x) | 1.05x (1.05x) |
| **geometric mean** | **1.07x (1.07x)** | **1.07x (1.07x)** | **1.06x (1.06x)** | **1.06x (1.06x)** |

No file is below 1.02x; the slowest is reymont at L4 (1.029x by the best
run, 1.032x by the median). zstd-native 0.2.0, interleaved, has the same
speed (geomean 1.00x by the median at each level, every file
0.995-1.012x). On the L1 geomean, 1.09x in the 0.2.0 tables, see the
[summary](#summary-geometric-mean-over-the-12-files).

### Levels 5-15

One level per core, all 12 files, median of the runs (3 copies of each
binary, 2 rounds, 4 for cells whose copies differed by over 5%), geomean,
zstd-native's speed divided by each implementation's:

| | `zstd` crate | libzstd, gcc -O3 | CLI clang | CLI gcc `-march=native` |
|---|---:|---:|---:|---:|
| L5 | 1.16x | 1.18x | 1.11x | 1.11x |
| L7 | 1.16x | 1.16x | 1.16x | 1.09x |
| L9 | 1.19x | 1.17x | 1.20x | 1.13x |
| L11 | 1.17x | 1.18x | 1.26x | 1.17x |
| L12 | 1.17x | 1.17x | 1.21x | 1.14x |
| L15 | 1.18x | 1.17x | 1.17x | 1.14x |

No file is below 1.03x against any build (the slowest: dickens at L5
against `-march=native`, 1.035x by the median; webster there, 1.035x by
the best). By the best of the runs, zstd-native is 1.15x faster than the
`zstd` crate at L5 and L7 and 1.16-1.19x at L9-L15.

libzstd is bimodal on nci and xml at levels 5-9: with the `zstd` crate's
build, nci at L5 differs by 20% between copies of the binary and at L7 by
15%; the gcc-built libzstd.a by up to 39% (nci at L5). Which mode a run
lands in moves the medians by a few percent.

The C builds, from upstream's 1.6.0 sources with gcc 11.4 and clang 14:
- **libzstd, gcc -O3:** `make libzstd.a` in `lib/`, linked into the same
  bench binary through zstd-sys's pkg-config path
  (`ZSTD_SYS_USE_PKG_CONFIG`), so it runs the same loop as the `zstd`
  crate. It is within 2% of the `zstd` crate's build, either way.
- **CLI:** `make zstd` in `programs/` with `CC=clang`, or with
  `MOREFLAGS=-march=native` for gcc, run as `zstd -q -b<level>
  --single-thread -i2 <file>`. It reports its fastest round, which
  slightly favours C. Its compressed sizes equal zstd-native's too.

C gains as much from huge pages as zstd-native does, but only when the
user opts in (`GLIBC_TUNABLES=glibc.malloc.hugetlb=1`).

### Multithreaded compression

Silesia concatenated (211 MB), CPUs and memory of one socket
(`taskset -c 0-31,64-95`, `numactl --membind=0`), nothing else running,
3 copies, 2 rounds (6 for L1 and L3 with 8-16 workers, and 2 more for
cells whose copies differed by over 5% or whose best and median fell on
different sides of 1.00x), at least 3 s a run (8 s at L19), MiB/s, best
of the runs. Each cell is zstd-native / libzstd (ratio; by the median of
the runs where it differs by more than 0.02x):

| | One-shot | Streaming (128 KB writes) |
|---|---|---|
| L1, 4 workers | 1824 / 1613 (1.13x) | 1547 / 1461 (1.06x) |
| L1, 8 workers | 3533 / 3018 (1.17x) | 2339 / 1984 (1.18x; median 1.03x) |
| L1, 16 workers | 6606 / 5304 (1.25x) | 2399 / 1951 (1.23x) |
| L3, 4 workers | 907 / 799 (1.14x) | 802 / 726 (1.10x) |
| L3, 8 workers | 1625 / 1352 (1.20x) | 1175 / 1096 (1.07x; median 0.997x) |
| L3, 16 workers | 2337 / 1829 (1.28x) | 1629 / 1075 (1.52x; median 1.09x) |
| L9, 4 workers | 268 / 227 (1.18x) | 252 / 216 (1.17x) |
| L9, 8 workers | 403 / 319 (1.26x) | 355 / 302 (1.17x) |
| L9, 16 workers | 668 / 558 (1.20x) | 484 / 437 (1.11x) |
| L19, 8 workers | 18.5 / 13.9 (1.34x) | 18.4 / 14.0 (1.32x) |
| L19, 16 workers | 18.4 / 14.1 (1.30x) | 18.4 / 13.7 (1.34x) |

zstd-native's streaming at L1 with 8 workers and L3 with 8-16 workers
varies from run to run (its best and median 7-39% apart), libzstd's
copies by under 1%, as in the previous tables; those cells give both
figures. One is below 1.00x by the median: L3 with 8 workers, streaming
(0.997x, 1.072x by the best). The compressed sizes were equal in every
cell.

The fixes behind these are in
[#52](https://github.com/zcsizmadia/zstd-native/pull/52), with the full
1-16 worker matrix:
- **Copy aliasing:** the calling thread's input copy no longer hits
  glibc's 4K-aliasing `memcpy` path.
- **Job table:** with 8+ workers, the job table is twice libzstd's.

## Small frames, flushes, dictionaries, streaming

Against C libzstd 1.6.0 (the `zstd` crate) at main `5f37c74`, with
structured-zstd 0.4.4 where it has the same API. Median of the runs: 3
copies of the binary, 2 rounds (2 more for cells whose copies differed
by over 5%, or whose best and median fell on different sides of 1.00x),
all runs of one table on one core (the 4 KiB frames, flushes and
dictionary compression at levels 1, 2 and 19 on CPU 8, the rest on CPU
40) in random order, at least 1.5 s each (1 s for decompression).
zstd-native / libzstd; above 1.00x, zstd-native is faster. The
compressed sizes were equal in every cell.

### 4 KiB frames

The first 1 MiB of each file, compressed in independent 4 KiB frames with
a reused context
(`profile_encode -- <file> <level> <native|c|structured> 1.5 4096`):

| File | L1 vs libzstd | L1 vs structured | L3 vs libzstd | L3 vs structured | L19 vs libzstd | L19 vs structured |
|---|---:|---:|---:|---:|---:|---:|
| dickens | 1.07x | 1.22x | 1.09x | 1.27x | 1.14x | 1.12x |
| mozilla | 1.07x | 0.91x | 1.11x | 0.95x | 1.47x | 0.84x |
| mr | 1.07x | 1.20x | 1.11x | 1.26x | 1.19x | 1.04x |
| nci | 1.09x | 1.29x | 1.10x | 1.38x | 1.63x | 1.08x |
| ooffice | 1.03x | 1.15x | 1.06x | 1.26x | 1.12x | 1.07x |
| osdb | 1.03x | 1.15x | 1.07x | 1.27x | 1.12x | 1.02x |
| reymont | 1.11x | 1.24x | 1.11x | 1.28x | 1.19x | 1.13x |
| samba | 1.08x | 1.17x | 1.09x | 1.25x | 1.45x | 1.07x |
| sao | 1.02x | 1.15x | 1.08x | 1.26x | 1.03x | 1.02x |
| webster | 1.05x | 1.20x | 1.09x | 1.28x | 1.30x | 1.14x |
| x-ray | 1.06x | 1.31x | 1.09x | 1.39x | 1.08x | 1.01x |
| xml | 1.07x | 1.25x | 1.08x | 1.32x | 1.67x | 1.09x |
| **geometric mean** | **1.06x** | **1.18x** | **1.09x** | **1.26x** | **1.27x** | **1.05x** |

No cell is below 1.00x against libzstd (the lowest: sao at L1, 1.02x).
Against structured-zstd 0.4.4, mozilla is below at every level (0.91x,
0.95x, 0.84x by the best and by the median; its output differs).

### Streaming compression with flushes

One streaming frame (`StreamEncoder` / `ZSTD_compressStream2`) of the
whole file, with a flush after every 1, 4, 16 or 64 KiB, default window
(`profile_encode -- <file> <level> <native-flush|c-flush> 1.5 <chunk>`):

| File, flush every | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens, 1 KiB | 1.12x | 1.09x | 1.02x | 1.03x |
| dickens, 4 KiB | 1.03x | 1.08x | 1.05x | 1.07x |
| dickens, 16 KiB | 1.03x | 1.05x | 1.02x | 1.04x |
| dickens, 64 KiB | 1.02x | 1.04x | 1.02x | 1.04x |
| samba, 1 KiB | 1.21x | 1.14x | 1.10x | 1.13x |
| samba, 4 KiB | 1.06x | 1.07x | 1.06x | 1.09x |
| samba, 16 KiB | 1.05x | 1.06x | 1.06x | 1.11x |
| samba, 64 KiB | 1.03x | 1.04x | 1.04x | 1.09x |
| xml, 1 KiB | 1.31x | 1.25x | 1.22x | 1.21x |
| xml, 4 KiB | 1.07x | 1.09x | 1.09x | 1.07x |
| xml, 16 KiB | 1.07x | 1.10x | 1.10x | 1.09x |
| xml, 64 KiB | 1.06x | 1.10x | 1.08x | 1.07x |
| **geometric mean** | **1.08x** | **1.09x** | **1.07x** | **1.09x** |

No cell is below 1.00x.

### Dictionaries

Frames of 1, 4 or 16 KiB from up to 4 MiB of the file, each compressed
with a prepared 16 KiB dictionary (`EncoderDictionary` /
`ZSTD_createCDict`): raw content (the file's first 16 KiB) or trained
(ZDICT on 4 KiB pieces of the file's first 8 MiB)
(`ZSTD_BENCH_DICT=raw:16384|trained:16384 profile_encode -- <file> <level> <native-dict|c-dict> 1.5 <frame size>`):

| Dictionary, file, frame size | L1 | L2 | L3 | L4 | L19 |
|---|---:|---:|---:|---:|---:|
| raw, dickens, 1 KiB | 1.18x | 1.07x | 1.09x | 1.10x | 1.12x |
| raw, dickens, 4 KiB | 1.03x | 1.07x | 1.08x | 1.09x | 1.11x |
| raw, dickens, 16 KiB | 1.11x | 1.16x | 1.07x | 1.02x | 1.19x |
| raw, samba, 1 KiB | 1.17x | 1.09x | 1.10x | 1.10x | 1.26x |
| raw, samba, 4 KiB | 1.03x | 1.04x | 1.04x | 1.06x | 1.34x |
| raw, samba, 16 KiB | 1.14x | 1.15x | 1.03x | 1.02x | 1.44x |
| raw, xml, 1 KiB | 1.20x | 1.13x | 1.13x | 1.11x | 1.49x |
| raw, xml, 4 KiB | 1.02x | 1.02x | 1.01x | 1.03x | 1.68x |
| raw, xml, 16 KiB | 1.19x | 1.10x | 1.01x | 1.00x | 1.68x |
| trained, dickens, 1 KiB | 1.02x | 1.03x | 1.05x | 1.06x | 1.14x |
| trained, dickens, 4 KiB | 1.04x | 1.06x | 1.08x | 1.07x | 1.12x |
| trained, dickens, 16 KiB | 1.11x | 1.14x | 1.07x | 1.01x | 1.19x |
| trained, samba, 1 KiB | 1.03x | 1.02x | 1.03x | 1.06x | 1.32x |
| trained, samba, 4 KiB | 1.04x | 1.04x | 1.04x | 1.05x | 1.36x |
| trained, samba, 16 KiB | 1.11x | 1.16x | 1.03x | 1.02x | 1.46x |
| trained, xml, 1 KiB | 1.03x | 1.02x | 1.02x | 1.05x | 1.61x |
| trained, xml, 4 KiB | 1.03x | 1.03x | 1.02x | 1.03x | 1.64x |
| trained, xml, 16 KiB | 1.17x | 1.15x | 1.02x | 1.00x | 1.70x |
| **raw, geomean** | **1.12x** | **1.09x** | **1.06x** | **1.06x** | **1.35x** |
| **trained, geomean** | **1.07x** | **1.07x** | **1.04x** | **1.04x** | **1.38x** |

No cell is below 1.00x, by the best or the median. Raw xml in 4 and 16
KiB frames, 0.98-1.00x at L1-L4 in the 0.2.0 tables, is 1.00-1.02x; the
lowest cells are raw and trained xml in 16 KiB frames at L4 (1.003x).

### Streaming decompression

The libzstd-made frame of each file, decoded through the streaming APIs
(`profile_decode -- <file> <level> <native|c>-<mode> 1`). Geomean over the
12 files, slowest and fastest file in brackets:

| Mode | L3 frames | L19 frames |
|---|---:|---:|
| One-shot, for reference | 1.03x (1.01-1.05) | 1.04x (1.01-1.06) |
| Push (`StreamDecoder` / `ZSTD_decompressStream`), whole output | 1.03x (1.01-1.05) | 1.05x (1.02-1.09) |
| Push, 1 MiB output buffer | 1.06x (1.01-1.17) | 1.04x (1.00-1.06) |
| Push, 128 KiB output buffer | 1.05x (0.99-1.18) | 1.04x (1.00-1.06) |
| `io::Read` from a 128 KiB `BufReader`, 1 MiB reads | 1.03x (1.00-1.06) | 1.04x (1.00-1.06) |
| `io::Read`, 128 KiB reads | 1.04x (1.00-1.06) | 1.04x (1.00-1.06) |
| `read_to_end`, input in memory | 1.21x (1.09-2.37) | 2.16x (1.20-4.85) |
| `read_to_end`, through a 128 KiB `BufReader` | 1.20x (1.09-2.37) | 2.15x (1.21-4.82) |

Push into the whole output runs at one-shot speed (1308 against 1310
MiB/s geomean at L3), and `read_to_end` decodes straight into the `Vec`
([#73](https://github.com/zcsizmadia/zstd-native/pull/73)), up to 4.85x
the `zstd` crate's speed. Below 1.00x: nci at L19 with a 128 KiB output
buffer (0.999x by the best and the median), with 1 MiB reads (0.996x,
0.997x) and with 128 KiB reads (0.999x by the median, 1.002x by the
best); and osdb at L3 with a 128 KiB output buffer by the median (0.988x;
both libraries' copies 7% apart, 1.023x by the best).

### Dictionary decompression

4 KiB frames compressed with a 110 KiB trained dictionary, decoded by
each library with the dictionary installed in different ways
(`cold_dict -- <native|c> <level> <mode>`). Each run takes its best of 7
rounds of 2048 frames; ns per frame, median of the runs, zstd-native /
libzstd (speed ratio):

| Mode | L1 | L3 | L19 |
|---|---:|---:|---:|
| `warm`: one dictionary, installed once | 4071 / 4045 (0.99x) | 3616 / 3655 (1.01x) | 3126 / 2905 (0.93x) |
| `reinstall`: the same dictionary installed before each frame | 4079 / 4042 (0.99x) | 3619 / 3646 (1.01x) | 3109 / 2916 (0.94x) |
| `switch`: one decompressor, the next of 2048 prepared (cold) dictionaries each frame | 16434 / 21112 (1.28x) | 15538 / 21210 (1.37x) | 14906 / 19546 (1.31x) |
| `fresh`: a cold decompressor with its own cold dictionary each frame, both sides | 20786 / 26742 (1.29x) | 18992 / 26860 (1.41x) | 18517 / 24798 (1.34x) |
| `ctx`: as `fresh`, but libzstd reuses one warm `DCtx` | 20818 / 21042 (1.01x) | 19066 / 21028 (1.10x) | 18607 / 19228 (1.03x) |
| `create`: parse a cold copy of the dictionary bytes, install, decode, free (the next one may land at the same address, warm for both) | 23859 / 23291 (0.98x) | 23506 / 22565 (0.96x) | 23376 / 21766 (0.93x) |
| `create-keep`: as `create`, the previous dictionary freed after the next is parsed (every one cold) | 25000 / 24633 (0.99x) | 24835 / 24365 (0.98x) | 23755 / 23269 (0.98x) |
| `parse`: only the parse of `create` | 18943 / 18800 (0.99x) | 18866 / 18742 (0.99x) | 18614 / 18516 (0.99x) |
| `parse-warm`: `parse` from one in-cache copy of the bytes | 7791 / 7856 (1.01x) | 7848 / 7876 (1.00x) | 7766 / 7923 (1.02x) |

With one dictionary installed (`warm`, `reinstall`), zstd-native is 0.99x,
1.01x and 0.93-0.94x at L1, L3 and L19, as in the 0.2.0 tables (0.98x,
1.01x, 0.92-0.93x): libzstd 1.6.0 decodes these small frames faster at L19
([#111](https://github.com/zcsizmadia/zstd-native/issues/111)). Below
1.00x by the median are those `warm` and `reinstall` cells at L1 and L19,
`create` (0.93-0.98x), `create-keep` (0.98-0.99x) and `parse` (0.99x). By
the best of the runs the same, apart from `create-keep` at L3 (1.017x) and
`parse` at L1 (1.031x). Both libraries ran the cold modes 3-12% slower
than in the 0.2.0 tables, with similar ratios. Switching dictionaries or
starting a new decompressor is still 1.28-1.41x. `ctx` at L1 is 1.01x by
the median, 1.08x by the best (zstd-native's copies 14% apart).

The whole Silesia corpus catenated, first 4 MiB in 4 KiB frames, each
compressed with a 110 KiB dictionary trained on them, all decoded by one
decompressor holding the dictionary (`ZSTD_BENCH_DICT=4096 profile_decode
-- cat <level> <native|c> 2`, `ZSTD_BENCH_CAT_MB=4`): 707 against 634 MiB/s
at L1 (1.12x), 740 against 662 at L3 (1.12x), 702 against 650 at L19
(1.08x).

## Per file

Best of the runs. The zstd-native 0.2.0 column in decompression is a
build of `2c633cf`, run interleaved with the others.

### Compression, level 1

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 316.5 | 304.2 | 293.4 | 1.04x | 1.08x | 2.392 | 2.392 |
| mozilla | 458.0 | 433.1 | 417.1 | 1.06x | 1.10x | 2.565 | 2.555 |
| mr | 427.0 | 397.2 | 399.6 | 1.07x | 1.07x | 2.615 | 2.615 |
| nci | 947.2 | 860.4 | 802.9 | 1.10x | 1.18x | 11.779 | 11.779 |
| ooffice | 393.2 | 370.7 | 377.0 | 1.06x | 1.04x | 1.712 | 1.712 |
| osdb | 460.9 | 439.0 | 436.6 | 1.05x | 1.06x | 2.704 | 2.704 |
| reymont | 316.3 | 305.6 | 285.6 | 1.04x | 1.11x | 3.084 | 3.084 |
| samba | 535.8 | 516.5 | 498.5 | 1.04x | 1.07x | 3.937 | 3.917 |
| sao | 377.7 | 359.0 | 374.0 | 1.05x | 1.01x | 1.160 | 1.160 |
| webster | 359.3 | 346.1 | 330.0 | 1.04x | 1.09x | 3.035 | 3.035 |
| x-ray | 856.2 | 701.9 | 718.0 | 1.22x | 1.19x | 1.251 | 1.251 |
| xml | 763.8 | 715.5 | 675.5 | 1.07x | 1.13x | 7.710 | 7.710 |
| **geometric mean** | | | | **1.07x** | **1.09x** | | |

### Compression, level 3

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 164.1 | 158.6 | 157.5 | 1.03x | 1.04x | 2.782 | 2.785 |
| mozilla | 250.7 | 232.2 | 232.2 | 1.08x | 1.08x | 2.810 | 2.808 |
| mr | 201.1 | 189.0 | 193.7 | 1.06x | 1.04x | 2.811 | 2.784 |
| nci | 700.3 | 665.9 | 612.6 | 1.05x | 1.14x | 11.840 | 11.844 |
| ooffice | 179.3 | 165.3 | 170.6 | 1.08x | 1.05x | 1.968 | 1.968 |
| osdb | 245.8 | 231.8 | 241.8 | 1.06x | 1.02x | 2.880 | 2.881 |
| reymont | 212.0 | 204.9 | 205.0 | 1.03x | 1.03x | 3.420 | 3.420 |
| samba | 333.7 | 319.5 | 325.6 | 1.04x | 1.03x | 4.360 | 4.359 |
| sao | 139.8 | 128.3 | 138.4 | 1.09x | 1.01x | 1.312 | 1.311 |
| webster | 202.2 | 194.7 | 195.3 | 1.04x | 1.04x | 3.427 | 3.430 |
| x-ray | 135.1 | 121.9 | 134.0 | 1.11x | 1.01x | 1.393 | 1.357 |
| xml | 533.7 | 506.5 | 484.1 | 1.05x | 1.10x | 8.414 | 8.407 |
| **geometric mean** | | | | **1.06x** | **1.05x** | | |

### Compression, level 9

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 49.0 | 42.3 | 41.7 | 1.16x | 1.18x | 3.105 | 3.088 |
| mozilla | 76.9 | 64.8 | 67.7 | 1.19x | 1.14x | 3.073 | 3.055 |
| mr | 60.6 | 52.9 | 52.4 | 1.15x | 1.16x | 3.006 | 2.987 |
| nci | 133.0 | 112.6 | 118.7 | 1.18x | 1.12x | 14.935 | 14.970 |
| ooffice | 63.7 | 52.3 | 56.7 | 1.22x | 1.12x | 2.155 | 2.139 |
| osdb | 75.8 | 63.0 | 67.9 | 1.20x | 1.12x | 3.017 | 3.011 |
| reymont | 56.6 | 49.2 | 48.1 | 1.15x | 1.18x | 3.967 | 3.952 |
| samba | 96.0 | 80.8 | 84.6 | 1.19x | 1.14x | 4.967 | 4.931 |
| sao | 62.5 | 48.8 | 55.3 | 1.28x | 1.13x | 1.390 | 1.393 |
| webster | 60.4 | 51.7 | 52.5 | 1.17x | 1.15x | 4.041 | 4.014 |
| x-ray | 60.3 | 47.6 | 55.0 | 1.27x | 1.10x | 1.581 | 1.559 |
| xml | 125.3 | 109.0 | 114.2 | 1.15x | 1.10x | 10.340 | 10.342 |
| **geometric mean** | | | | **1.19x** | **1.13x** | | |

### Compression, level 19

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 3.2 | 2.6 | 2.8 | 1.24x | 1.14x | 3.576 | 3.576 |
| mozilla | 5.1 | 3.6 | 4.6 | 1.42x | 1.11x | 3.400 | 3.392 |
| mr | 5.3 | 4.2 | 4.7 | 1.27x | 1.12x | 3.209 | 3.209 |
| nci | 3.8 | 2.3 | 3.6 | 1.66x | 1.06x | 20.152 | 20.134 |
| ooffice | 6.3 | 4.6 | 5.2 | 1.36x | 1.20x | 2.371 | 2.371 |
| osdb | 4.8 | 3.3 | 4.1 | 1.46x | 1.17x | 3.253 | 3.253 |
| reymont | 3.4 | 2.6 | 3.0 | 1.27x | 1.12x | 4.915 | 4.915 |
| samba | 5.3 | 3.6 | 4.8 | 1.46x | 1.09x | 5.543 | 5.533 |
| sao | 6.2 | 4.7 | 5.2 | 1.32x | 1.19x | 1.450 | 1.450 |
| webster | 3.2 | 2.4 | 2.8 | 1.33x | 1.13x | 4.777 | 4.775 |
| x-ray | 6.4 | 4.3 | 5.1 | 1.47x | 1.24x | 1.652 | 1.652 |
| xml | 5.5 | 3.3 | 5.1 | 1.70x | 1.09x | 11.801 | 11.803 |
| **geometric mean** | | | | **1.41x** | **1.14x** | | |

### Decompression, level 1

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1381 | 1333 | 1363 | 1234 | 1.036x | 1.013x | 1.12x |
| mozilla | 1209 | 1175 | 1203 | 1213 | 1.029x | 1.005x | 1.00x |
| mr | 1499 | 1417 | 1481 | 1379 | 1.058x | 1.012x | 1.09x |
| nci | 2403 | 2355 | 2382 | 2469 | 1.020x | 1.009x | 0.97x |
| ooffice | 1041 | 1000 | 1031 | 1035 | 1.041x | 1.010x | 1.01x |
| osdb | 1519 | 1492 | 1490 | 1570 | 1.018x | 1.019x | 0.97x |
| reymont | 1434 | 1406 | 1399 | 1382 | 1.020x | 1.025x | 1.04x |
| samba | 1907 | 1852 | 1880 | 1858 | 1.030x | 1.014x | 1.03x |
| sao | 1022 | 1001 | 1011 | 1084 | 1.021x | 1.011x | 0.94x |
| webster | 1465 | 1409 | 1429 | 1356 | 1.040x | 1.025x | 1.08x |
| x-ray | 1122 | 1056 | 1123 | 1173 | 1.062x | 0.999x | 0.96x |
| xml | 2330 | 2292 | 2297 | 2272 | 1.017x | 1.014x | 1.03x |
| **geometric mean** | | | | | **1.033x** | **1.013x** | **1.02x** |

### Decompression, level 3

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1130 | 1089 | 1103 | 1088 | 1.038x | 1.024x | 1.04x |
| mozilla | 1145 | 1119 | 1132 | 1147 | 1.023x | 1.011x | 1.00x |
| mr | 1261 | 1213 | 1234 | 1245 | 1.040x | 1.022x | 1.01x |
| nci | 2354 | 2269 | 2332 | 2427 | 1.037x | 1.009x | 0.97x |
| ooffice | 952 | 934 | 942 | 971 | 1.019x | 1.011x | 0.98x |
| osdb | 1551 | 1509 | 1519 | 1530 | 1.028x | 1.021x | 1.01x |
| reymont | 1294 | 1245 | 1259 | 1255 | 1.039x | 1.028x | 1.03x |
| samba | 1824 | 1778 | 1783 | 1786 | 1.026x | 1.023x | 1.02x |
| sao | 850 | 822 | 836 | 918 | 1.034x | 1.017x | 0.93x |
| webster | 1264 | 1211 | 1222 | 1214 | 1.044x | 1.034x | 1.04x |
| x-ray | 863 | 822 | 851 | 914 | 1.050x | 1.014x | 0.94x |
| xml | 2281 | 2255 | 2253 | 2256 | 1.012x | 1.012x | 1.01x |
| **geometric mean** | | | | | **1.032x** | **1.019x** | **0.998x** |

### Decompression, level 9

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1243 | 1189 | 1213 | 1174 | 1.045x | 1.025x | 1.06x |
| mozilla | 1132 | 1097 | 1178 | 1103 | 1.032x | 0.961x | 1.03x |
| mr | 1266 | 1208 | 1240 | 1193 | 1.048x | 1.021x | 1.06x |
| nci | 3143 | 3075 | 3131 | 3241 | 1.022x | 1.004x | 0.97x |
| ooffice | 954 | 927 | 942 | 940 | 1.029x | 1.013x | 1.01x |
| osdb | 1594 | 1528 | 1566 | 1562 | 1.043x | 1.018x | 1.02x |
| reymont | 1502 | 1447 | 1461 | 1454 | 1.038x | 1.028x | 1.03x |
| samba | 1994 | 1940 | 1948 | 1939 | 1.028x | 1.024x | 1.03x |
| sao | 986 | 959 | 977 | 1034 | 1.028x | 1.009x | 0.95x |
| webster | 1447 | 1378 | 1408 | 1373 | 1.050x | 1.028x | 1.05x |
| x-ray | 758 | 718 | 740 | 718 | 1.056x | 1.024x | 1.06x |
| xml | 2889 | 2856 | 2843 | 2811 | 1.012x | 1.016x | 1.03x |
| **geometric mean** | | | | | **1.036x** | **1.014x** | **1.02x** |

### Decompression, level 19

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1296 | 1235 | 1265 | 1215 | 1.049x | 1.025x | 1.07x |
| mozilla | 983 | 902 | 970 | 917 | 1.090x | 1.013x | 1.07x |
| mr | 1205 | 1156 | 1182 | 1133 | 1.042x | 1.019x | 1.06x |
| nci | 3538 | 3476 | 3492 | 3490 | 1.018x | 1.013x | 1.01x |
| ooffice | 778 | 749 | 764 | 756 | 1.039x | 1.018x | 1.03x |
| osdb | 1587 | 1506 | 1569 | 1551 | 1.054x | 1.011x | 1.02x |
| reymont | 1575 | 1514 | 1530 | 1528 | 1.040x | 1.029x | 1.03x |
| samba | 1875 | 1810 | 1837 | 1831 | 1.036x | 1.021x | 1.02x |
| sao | 934 | 896 | 911 | 910 | 1.042x | 1.025x | 1.03x |
| webster | 1496 | 1416 | 1458 | 1407 | 1.056x | 1.026x | 1.06x |
| x-ray | 692 | 658 | 676 | 659 | 1.052x | 1.024x | 1.05x |
| xml | 3038 | 2990 | 2984 | 2936 | 1.016x | 1.018x | 1.03x |
| **geometric mean** | | | | | **1.044x** | **1.020x** | **1.04x** |

## Other implementations

A one-time snapshot at main `fecceab`, before the speedups of #52 and #53:
the other implementations aren't re-measured routinely. The same machine
and corpus, on CPU 8. The figures are zstd-native's speed divided by each
implementation's: above 1.00x, zstd-native is faster.

**Method:**
- Each implementation ran single-threaded on whole files in memory, with
  reused contexts and preallocated buffers.
- Each measurement ran at least 2 s for compression (8 s at level 19) and
  1.5 s for decompression. Java, C# and Node were warmed up for 3 s first.
- Every implementation decoded the same libzstd-made frames, and each
  decode was checked against the original file.

**The C builds:**
- **libzstd, gcc -O3:** libzstd 1.5.7 built with upstream's Makefile and
  timed with the same loop as the Rust benches.
- **CLI:** upstream's `zstd --single-thread -b`, which reports its fastest
  round and so slightly favours C.

| | `zstd` crate | libzstd, gcc -O3 | CLI gcc | CLI clang | CLI gcc `-march=native` | ZstdSharp 0.8.8 (C#) | klauspost/compress (Go) | aircompressor 3.14 (Java) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Compress L1 | 1.03x | 1.02x | 1.03x | 1.08x | 1.02x | 1.16x | 1.42x* | |
| Compress L3 | 1.00x | 0.99x | 1.00x | 1.02x | 1.07x | 1.18x | 1.20x* | 1.84x* |
| Compress L7 | 1.04x | 1.03x | 1.04x | 1.05x | 0.99x | | 0.62x* | |
| Compress L9 | 1.03x | 1.02x | 1.01x | 1.06x | 0.98x | 1.24x | | |
| Compress L11 | 0.98x | 0.98x | 0.98x | 1.06x | 0.99x | | 1.29x* | |
| Compress L19 | 1.30x | 1.30x | 1.31x | 1.33x | 1.15x | 1.38x | | |
| Decompress L1 | 1.05x | 1.05x | 1.05x | 1.07x | 1.09x | 1.27x | 1.14x | 1.84x |
| Decompress L3 | 1.09x | 1.08x | 1.08x | 1.11x | 1.14x | 1.22x | 1.15x | 1.75x |
| Decompress L9 | 1.08x | 1.08x | 1.08x | 1.12x | 1.15x | 1.21x | 1.17x | 1.78x |
| Decompress L19 | 1.10x | 1.09x | 1.09x | 1.13x | 1.15x | 1.20x | 1.15x | 1.77x |

\* **Different output:** these implementations don't produce libzstd's
output at that level, so their compression ratio differs.
- Go has presets, not levels. They are listed at the nearest level:
  Fastest at 1, Default at 3, Better at 7, Best at 11.
- Compared at equal compression ratio, zstd-native is 1.42x faster than
  Fastest, 1.41x faster than Default, 1.25x faster than Better and 2.36x
  faster than Best. Better compresses less than level 7, which is why it
  shows 0.62x.
- aircompressor's pure-Java compressor (`ZstdJavaCompressor`) is fixed at
  level 3. Its default `ZstdCompressor` uses a bundled native libzstd when
  one is present.

**Notes:**
- **ZstdSharp** produces libzstd's output (it is a C# port of libzstd
  1.5.7). It ran on .NET 10.
- **JavaScript:** both pure-JavaScript ports are about 10x slower at
  decompression (xml: fzstd 0.1.1 at 207 MiB/s, zstdify 1.4.0 at 246 MiB/s,
  against zstd-native's 2196 MiB/s), so they weren't measured further.
- **Bindings** to C libzstd (Python, zstd-jni, DataDog/zstd for Go) run at
  C's speed, minus the cost of calling across the language boundary.

**Where C was faster at `fecceab`:**
- **Level 11:** gcc-built libzstd was 2% faster.
- **Levels 7 and 9:** a build with `-march=native` for this exact CPU was
  1-2% faster.

Both gaps are closed by
[#53](https://github.com/zcsizmadia/zstd-native/pull/53) (see
[More levels and multithreading](#more-levels-and-multithreading)).

## Not measured yet

- **AArch64.** All hand-written assembly is x86-64; on ARM the Rust
  fallbacks run. CI tests them on Linux and macOS arm64, but speed hasn't
  been measured ([#45](https://github.com/zcsizmadia/zstd-native/issues/45)).
- **Intel.** Changes were checked main-vs-branch on an i7-12800H laptop
  (never slower, often faster), but there's no full Intel table yet
  ([#47](https://github.com/zcsizmadia/zstd-native/issues/47)). The BMI2
  choices and the huge-page threshold of #53 were tuned on Zen 3 only.
