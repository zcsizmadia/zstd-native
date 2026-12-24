# Benchmarks

zstd-native 0.3.0 (main `28c25a5`) against C libzstd 1.6.0 and
[structured-zstd](https://crates.io/crates/structured-zstd) 0.5.0, the
fastest other pure-Rust zstd crate. [ruzstd](https://crates.io/crates/ruzstd)
decompresses 3-7x slower than zstd-native, so it isn't in the tables.
Other levels and multithreading, measured against C only, are in
[More levels and multithreading](#more-levels-and-multithreading); small
frames, flushes, dictionaries and streaming decompression are in
[Small frames, flushes, dictionaries, streaming](#small-frames-flushes-dictionaries-streaming).
The previous tables, of zstd-native 0.2.1 (main `5f37c74`), are in this
file's history ([#134](https://github.com/zcsizmadia/zstd-native/pull/134));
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
  got 2 more rounds (12 runs), right after the table's first two and in
  the same lane: 101 cells.
- **One table per socket:** two tables ran at a time, with nothing else
  running: the compression tables and the flushes on CPU 8 (socket 0),
  the decompression tables and the other small-frame tables on CPU 40
  (socket 1), each with its memory on its own node (`numactl --membind`).
  Before the run, sao, osdb, nci and samba at levels 2 and 3 (both
  libraries, 3 copies, 3 rounds) ran alone on CPU 8, alone on CPU 40, on
  both at once, and alone on CPU 8 again. The cells run in parallel were
  within 0.7% of the same cells run alone (median of the runs, geomean
  1.000), the same spread as the repeat alone (0.997-1.007, geomean
  1.001). CPU 40 ran 0.7% slower than CPU 8, which leaves the ratio of the
  two libraries unchanged (geomean 1.003).
- **Against the previous release:** a build of zstd-native 0.2.2
  (`a348e41`, with the same zstd-sys 2.2.0) ran interleaved in the same
  rounds: compression at levels 1-4, 9 and 19, and decompression at every
  level.
- **Why three copies:** speed can move several percent with where the
  binary's data and stack land in memory (see
  [#34](https://github.com/zcsizmadia/zstd-native/issues/34)). Some cells
  are bimodal: webster decoded at levels 3 and 9 (zstd-native's copies 6%
  and 20% apart), nci at level 19 (8%), and libzstd's compression of nci,
  xml and samba at levels 5-9 (the `zstd` crate's build up to 36% between
  copies, the clang CLI up to 40%), with the same instruction count. The
  best of the runs takes that noise out of the comparison; where the median
  differs, the text gives both.
- **Reproduce:**
  `cargo run --release -p zstd-bench --example profile_encode -- <file> <level> <native|c|structured> <seconds>`
  (and `profile_decode`), with `ZSTD_BENCH_CORPUS=<silesia dir>`.

Speeds are MiB/s of uncompressed data. Above 1.00x, zstd-native is faster.
**zstd-native's output is byte-identical to libzstd 1.6.0's**, so their
ratios are the same; the compressed sizes were checked equal in every
compression cell of this file (and the 0.2.2 build's too).
structured-zstd's output differs from libzstd's, and its ratios differ by
up to 2.7% (x-ray at level 3), in either direction.

## Summary (geometric mean over the 12 files)

| | vs libzstd 1.6.0 | vs structured-zstd 0.5.0 | vs zstd-native 0.2.2 (median) |
|---|---:|---:|---:|
| Compression, level 1 | 1.07x (1.04-1.20) | 1.09x (1.01-1.18) | 0.999x (0.97-1.01) |
| Compression, level 3 | 1.07x (1.05-1.11) | 1.05x (0.99-1.16) | 1.00x (0.99-1.00) |
| Compression, level 9 | 1.20x (1.14-1.29) | 1.12x (1.08-1.16) | 0.997x (0.99-1.01) |
| Compression, level 19 | 1.41x (1.24-1.70) | 1.14x (1.05-1.25) | 1.00x (1.00-1.01) |
| Decompression, level 1 frames | 1.08x (1.04-1.18) | 1.05x (0.95-1.14) | 1.02x (1.00-1.05) |
| Decompression, level 3 frames | 1.06x (1.05-1.13) | 1.03x (0.96-1.10) | 1.01x (1.00-1.05) |
| Decompression, level 9 frames | 1.06x (1.01-1.11) | 1.05x (0.95-1.10) | 1.01x (0.99-1.03) |
| Decompression, level 19 frames | 1.07x (1.04-1.12) | 1.06x (1.01-1.12) | 1.01x (0.96-1.06) |

The same as speeds, in MiB/s (geometric mean of the per-file figures below),
and the compression ratio of the whole corpus (its size divided by the sum of
the compressed sizes):

| | zstd-native | libzstd 1.6.0 | structured-zstd 0.5.0 | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|
| Compression, level 1 | 482 | 451 | 443 | 2.894 | 2.889 |
| Compression, level 3 | 240 | 224 | 230 | 3.205 | 3.195 |
| Compression, level 9 | 73.2 | 61.3 | 65.4 | 3.587 | 3.567 |
| Compression, level 19 | 4.8 | 3.4 | 4.1 | 4.007 | 4.003 |
| Decompression, level 1 frames | 1534 | 1424 | 1455 | | |
| Decompression, level 3 frames | 1364 | 1281 | 1320 | | |
| Decompression, level 9 frames | 1481 | 1396 | 1411 | | |
| Decompression, level 19 frames | 1442 | 1349 | 1360 | | |

The ranges in brackets are the slowest and fastest file. zstd-native
compresses faster than libzstd 1.6.0 on every file and level, and faster
than structured-zstd everywhere but on x-ray at level 3, where they are
equal (0.992x by the best, 1.001x by the median; structured-zstd's output
is 2.7% larger there).

**Decompression against libzstd 1.6.0:** zstd-native decodes 6-8% faster
(1.078x, 1.065x, 1.061x and 1.069x at levels 1, 3, 9 and 19; the same
within 0.005x by the median), up from 3-4% in the 0.2.1 tables. By the
best of the runs, every file is 1.008x or more (the lowest: mozilla at
level 9, 1.027x or more by the median for every file there). By the
median, one cell is below 1.00x: nci at level 19 (0.976x; bimodal, 1.039x
by the best).

**Against structured-zstd 0.5.0,** zstd-native decodes 3-6% faster
(geomean; it was 1.00-1.04x against 0.4.4). It is slower in these cells,
by the best of the runs:
- level 1: sao 0.955x, mozilla 0.997x;
- level 3: sao 0.960x, nci and x-ray 0.998x;
- level 9: nci 0.947x (0.969x by the median).

By the median also sao at level 9 (0.997x) and the bimodal nci at level 19
(0.962x, 1.011x by the best).

**Against zstd-native 0.2.2,** interleaved with this run: compression has
the same speed (geomean 0.997-1.002x by the median at levels 1-4, 9 and
19). Decompression is 1.0-1.7% faster by the best, 0.9-1.6% by the median,
most on osdb (up to 1.05x) and reymont (up to 1.07x). By the best no file
is below 0.99x. By the median, one decompression cell is below that: the
bimodal nci at level 19 (0.955x, 1.003x by the best).

Level 19 compression speeds have one decimal (2.3-6.4 MiB/s), so
single-file ratios there are ±2-4%.

## More levels and multithreading

Measured against C libzstd 1.6.0 only, at main `28c25a5`.

### Levels 1-4

One level per core, against the `zstd` crate: best of the runs, and in
brackets the median (2 rounds, 4 for cells whose copies differed by over
5%):

| File | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens | 1.04x (1.04x) | 1.04x (1.04x) | 1.05x (1.05x) | 1.04x (1.04x) |
| mozilla | 1.06x (1.06x) | 1.06x (1.06x) | 1.09x (1.09x) | 1.09x (1.09x) |
| mr | 1.07x (1.07x) | 1.07x (1.07x) | 1.07x (1.07x) | 1.06x (1.07x) |
| nci | 1.10x (1.10x) | 1.11x (1.11x) | 1.07x (1.07x) | 1.08x (1.07x) |
| ooffice | 1.06x (1.06x) | 1.06x (1.06x) | 1.09x (1.09x) | 1.09x (1.11x) |
| osdb | 1.05x (1.05x) | 1.07x (1.06x) | 1.07x (1.07x) | 1.07x (1.07x) |
| reymont | 1.04x (1.04x) | 1.04x (1.04x) | 1.05x (1.05x) | 1.04x (1.04x) |
| samba | 1.05x (1.05x) | 1.07x (1.07x) | 1.06x (1.07x) | 1.07x (1.07x) |
| sao | 1.04x (1.04x) | 1.05x (1.05x) | 1.09x (1.09x) | 1.09x (1.09x) |
| webster | 1.04x (1.04x) | 1.04x (1.04x) | 1.06x (1.06x) | 1.05x (1.05x) |
| x-ray | 1.20x (1.17x) | 1.13x (1.11x) | 1.11x (1.12x) | 1.10x (1.10x) |
| xml | 1.08x (1.08x) | 1.09x (1.09x) | 1.06x (1.06x) | 1.06x (1.06x) |
| **geometric mean** | **1.07x (1.07x)** | **1.07x (1.07x)** | **1.07x (1.07x)** | **1.07x (1.07x)** |

No file is below 1.03x; the slowest is dickens at L2 (1.037x by the best)
and webster at L1 (1.035x by the median). zstd-native 0.2.2, interleaved,
has the same speed (geomean 0.999-1.002x by the median at each level; the
lowest file is x-ray at L1 and L2, 0.97-0.98x by the median and 0.99-1.00x
by the best).

### Levels 5-15

One level per core, all 12 files, median of the runs (3 copies of each
binary, 2 rounds, 4 for cells whose copies differed by over 5%), geomean,
zstd-native's speed divided by each implementation's:

| | `zstd` crate | libzstd, gcc -O3 | CLI clang | CLI gcc `-march=native` |
|---|---:|---:|---:|---:|
| L5 | 1.21x | 1.19x | 1.12x | 1.09x |
| L7 | 1.24x | 1.18x | 1.20x | 1.09x |
| L9 | 1.21x | 1.20x | 1.22x | 1.13x |
| L11 | 1.17x | 1.18x | 1.26x | 1.17x |
| L12 | 1.17x | 1.16x | 1.21x | 1.14x |
| L15 | 1.16x | 1.17x | 1.17x | 1.14x |

No file is below 1.03x against any build (the slowest: dickens at L5
against `-march=native`, 1.035x by the median). By the best of the runs,
zstd-native is 1.15x faster than the `zstd` crate at L5 and 1.17-1.20x at
L7-L15.

libzstd is bimodal on nci, xml and samba at levels 5-9: with the `zstd`
crate's build, nci differs by 36% between copies of the binary at L5 and
by 28% at L7. zstd-native's nci at L5 differs by 11%. Which mode a run
lands in moves the medians by a few percent: most of the higher medians at
L5 and L7 than in the 0.2.1 tables (1.16x) come from that, as the best of
the runs hardly moved.

The C builds, from upstream's 1.6.0 sources with gcc 11.4 and clang 14:
- **libzstd, gcc -O3:** `make libzstd.a` in `lib/`, linked into the same
  bench binary through zstd-sys's pkg-config path
  (`ZSTD_SYS_USE_PKG_CONFIG`), so it runs the same loop as the `zstd`
  crate. It is within 5% of the `zstd` crate's build (geomeans by level).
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
| L1, 4 workers | 1823 / 1602 (1.14x) | 1600 / 1456 (1.10x; median 1.06x) |
| L1, 8 workers | 3522 / 3027 (1.16x) | 2402 / 1978 (1.21x; median 1.04x) |
| L1, 16 workers | 6576 / 5267 (1.25x) | 2422 / 1959 (1.24x; median 1.20x) |
| L3, 4 workers | 906 / 796 (1.14x) | 796 / 719 (1.11x) |
| L3, 8 workers | 1619 / 1343 (1.21x) | 1268 / 1109 (1.14x; median 1.04x) |
| L3, 16 workers | 2325 / 1812 (1.28x) | 1797 / 1080 (1.66x; median 1.29x) |
| L9, 4 workers | 269 / 229 (1.17x) | 253 / 218 (1.16x) |
| L9, 8 workers | 405 / 322 (1.26x) | 350 / 302 (1.16x) |
| L9, 16 workers | 669 / 560 (1.19x) | 483 / 441 (1.10x) |
| L19, 8 workers | 18.6 / 14.0 (1.33x) | 18.5 / 13.9 (1.33x) |
| L19, 16 workers | 18.5 / 14.1 (1.32x) | 18.5 / 14.0 (1.32x) |

zstd-native's streaming at L1 and L3 varies from run to run (its copies up
to 17% apart at 16 workers), as in the previous tables; the cells where it
matters give both figures. No cell is below 1.00x, by the best or the
median. The compressed sizes were equal in every cell.

The fixes behind these are in
[#52](https://github.com/zcsizmadia/zstd-native/pull/52), with the full
1-16 worker matrix:
- **Copy aliasing:** the calling thread's input copy no longer hits
  glibc's 4K-aliasing `memcpy` path.
- **Job table:** with 8+ workers, the job table is twice libzstd's.

## Small frames, flushes, dictionaries, streaming

Against C libzstd 1.6.0 (the `zstd` crate) at main `28c25a5`, with
structured-zstd 0.5.0 where it has the same API. Median of the runs: 3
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
| dickens | 1.08x | 1.22x | 1.10x | 1.28x | 1.16x | 1.13x |
| mozilla | 1.06x | 0.90x | 1.10x | 0.93x | 1.46x | 0.84x |
| mr | 1.07x | 1.19x | 1.11x | 1.26x | 1.20x | 1.04x |
| nci | 1.08x | 1.29x | 1.09x | 1.36x | 1.63x | 1.07x |
| ooffice | 1.04x | 1.16x | 1.07x | 1.26x | 1.14x | 1.08x |
| osdb | 1.04x | 1.14x | 1.08x | 1.27x | 1.13x | 1.02x |
| reymont | 1.10x | 1.23x | 1.10x | 1.28x | 1.20x | 1.13x |
| samba | 1.07x | 1.17x | 1.09x | 1.25x | 1.46x | 1.08x |
| sao | 1.01x | 1.14x | 1.08x | 1.26x | 1.04x | 1.02x |
| webster | 1.07x | 1.22x | 1.08x | 1.28x | 1.31x | 1.15x |
| x-ray | 1.06x | 1.29x | 1.09x | 1.38x | 1.10x | 1.02x |
| xml | 1.07x | 1.25x | 1.09x | 1.31x | 1.67x | 1.10x |
| **geometric mean** | **1.06x** | **1.18x** | **1.09x** | **1.26x** | **1.28x** | **1.05x** |

No cell is below 1.00x against libzstd (the lowest: sao at L1, 1.01x).
Against structured-zstd 0.5.0, mozilla is below at every level (0.90x,
0.93x, 0.84x; its output differs).

### Streaming compression with flushes

One streaming frame (`StreamEncoder` / `ZSTD_compressStream2`) of the
whole file, with a flush after every 1, 4, 16 or 64 KiB, default window
(`profile_encode -- <file> <level> <native-flush|c-flush> 1.5 <chunk>`):

| File, flush every | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens, 1 KiB | 1.10x | 1.08x | 1.00x | 1.01x |
| dickens, 4 KiB | 1.02x | 1.07x | 1.04x | 1.06x |
| dickens, 16 KiB | 1.02x | 1.04x | 1.02x | 1.03x |
| dickens, 64 KiB | 1.02x | 1.04x | 1.02x | 1.03x |
| samba, 1 KiB | 1.20x | 1.13x | 1.08x | 1.11x |
| samba, 4 KiB | 1.05x | 1.05x | 1.04x | 1.08x |
| samba, 16 KiB | 1.04x | 1.05x | 1.04x | 1.09x |
| samba, 64 KiB | 1.03x | 1.04x | 1.04x | 1.09x |
| xml, 1 KiB | 1.30x | 1.24x | 1.21x | 1.20x |
| xml, 4 KiB | 1.06x | 1.08x | 1.09x | 1.07x |
| xml, 16 KiB | 1.06x | 1.08x | 1.09x | 1.08x |
| xml, 64 KiB | 1.05x | 1.08x | 1.08x | 1.07x |
| **geometric mean** | **1.08x** | **1.08x** | **1.06x** | **1.08x** |

No cell is below 1.00x (the lowest: dickens at L3 with a flush every 1 KiB,
1.004x).

### Dictionaries

Frames of 1, 4 or 16 KiB from up to 4 MiB of the file, each compressed
with a prepared 16 KiB dictionary (`EncoderDictionary` /
`ZSTD_createCDict`): raw content (the file's first 16 KiB) or trained
(ZDICT on 4 KiB pieces of the file's first 8 MiB)
(`ZSTD_BENCH_DICT=raw:16384|trained:16384 profile_encode -- <file> <level> <native-dict|c-dict> 1.5 <frame size>`):

| Dictionary, file, frame size | L1 | L2 | L3 | L4 | L19 |
|---|---:|---:|---:|---:|---:|
| raw, dickens, 1 KiB | 1.16x | 1.06x | 1.08x | 1.09x | 1.12x |
| raw, dickens, 4 KiB | 1.04x | 1.05x | 1.07x | 1.10x | 1.11x |
| raw, dickens, 16 KiB | 1.09x | 1.13x | 1.06x | 1.04x | 1.20x |
| raw, samba, 1 KiB | 1.17x | 1.09x | 1.08x | 1.10x | 1.26x |
| raw, samba, 4 KiB | 1.03x | 1.02x | 1.06x | 1.06x | 1.34x |
| raw, samba, 16 KiB | 1.12x | 1.11x | 1.02x | 1.02x | 1.45x |
| raw, xml, 1 KiB | 1.21x | 1.13x | 1.11x | 1.11x | 1.49x |
| raw, xml, 4 KiB | 1.02x | 1.02x | 1.00x | 1.03x | 1.68x |
| raw, xml, 16 KiB | 1.16x | 1.02x | 0.998x | 0.99x | 1.70x |
| trained, dickens, 1 KiB | 1.02x | 1.02x | 1.04x | 1.04x | 1.13x |
| trained, dickens, 4 KiB | 1.04x | 1.05x | 1.07x | 1.08x | 1.12x |
| trained, dickens, 16 KiB | 1.10x | 1.12x | 1.04x | 1.03x | 1.20x |
| trained, samba, 1 KiB | 1.02x | 1.01x | 1.02x | 1.04x | 1.32x |
| trained, samba, 4 KiB | 1.04x | 1.03x | 1.02x | 1.05x | 1.36x |
| trained, samba, 16 KiB | 1.10x | 1.13x | 1.02x | 1.01x | 1.47x |
| trained, xml, 1 KiB | 1.04x | 1.02x | 1.03x | 1.03x | 1.61x |
| trained, xml, 4 KiB | 1.03x | 1.03x | 0.92x | 0.94x | 1.62x |
| trained, xml, 16 KiB | 1.16x | 1.06x | 1.01x | 1.01x | 1.73x |
| **raw, geomean** | **1.11x** | **1.07x** | **1.05x** | **1.06x** | **1.36x** |
| **trained, geomean** | **1.06x** | **1.05x** | **1.02x** | **1.03x** | **1.38x** |

Three cells are below 1.00x:
- **Trained xml in 4 KiB frames at L3 and L4** (0.92x and 0.94x; 1.02x and
  1.03x in the 0.2.1 tables). The code isn't slower: the time goes to one
  `memmove` per frame, of the dictionary's entropy tables, whose speed
  depends on where the heap puts the buffers. With another heap layout
  (`GLIBC_TUNABLES=glibc.malloc.mmap_threshold=65536`) the same binary ran
  at 441 and 442 MiB/s, instead of 398 and 406. 0.2.2 has the same copy and
  was fast in this cell. Fixed after 0.3.0 (see the CHANGELOG): the tables
  aren't copied anymore.
- **Raw xml in 16 KiB frames at L4** (0.99x; 0.998x at L3 by the median).

### Streaming decompression

The libzstd-made frame of each file, decoded through the streaming APIs
(`profile_decode -- <file> <level> <native|c>-<mode> 1`). Geomean over the
12 files, slowest and fastest file in brackets:

| Mode | L3 frames | L19 frames |
|---|---:|---:|
| One-shot, for reference | 1.06x (0.97-1.13) | 1.06x (0.97-1.11) |
| Push (`StreamDecoder` / `ZSTD_decompressStream`), whole output | 1.06x (0.97-1.13) | 1.07x (0.99-1.12) |
| Push, 1 MiB output buffer | 1.07x (1.04-1.15) | 1.06x (1.01-1.11) |
| Push, 128 KiB output buffer | 1.07x (1.03-1.14) | 1.06x (1.01-1.11) |
| `io::Read` from a 128 KiB `BufReader`, 1 MiB reads | 1.06x (1.03-1.13) | 1.06x (1.03-1.11) |
| `io::Read`, 128 KiB reads | 1.06x (1.04-1.13) | 1.06x (1.04-1.10) |
| `read_to_end`, input in memory | 1.24x (1.10-2.44) | 2.20x (1.20-5.04) |
| `read_to_end`, through a 128 KiB `BufReader` | 1.24x (1.11-2.41) | 2.17x (1.21-5.03) |

Push into the whole output runs at one-shot speed (1348 against 1349
MiB/s geomean at L3), and `read_to_end` decodes straight into the `Vec`
([#73](https://github.com/zcsizmadia/zstd-native/pull/73)), up to 5.04x
the `zstd` crate's speed. Below 1.00x are only bimodal cells, one-shot or
pushed into the whole output. By the median: webster at L3 (0.970x and
0.975x; 1.04x by the best) and nci at L19 (0.973x and 0.990x; 1.04x by the
best). By the best: one-shot mozilla at L19 (0.997x; 1.046x by the
median).

### Dictionary decompression

4 KiB frames compressed with a 110 KiB trained dictionary, decoded by
each library with the dictionary installed in different ways
(`cold_dict -- <native|c> <level> <mode>`). Each run takes its best of 7
rounds of 2048 frames; ns per frame, median of the runs, zstd-native /
libzstd (speed ratio):

| Mode | L1 | L3 | L19 |
|---|---:|---:|---:|
| `warm`: one dictionary, installed once | 3011 / 4028 (1.34x) | 2567 / 3653 (1.42x) | 2344 / 2896 (1.24x) |
| `reinstall`: the same dictionary installed before each frame | 3021 / 4051 (1.34x) | 2582 / 3628 (1.41x) | 2340 / 2915 (1.25x) |
| `switch`: one decompressor, the next of 2048 prepared (cold) dictionaries each frame | 6867 / 20313 (2.96x) | 6268 / 20656 (3.30x) | 5270 / 18858 (3.58x) |
| `fresh`: a cold decompressor with its own cold dictionary each frame, both sides | 18965 / 25479 (1.34x) | 18203 / 25612 (1.41x) | 17533 / 24049 (1.37x) |
| `ctx`: as `fresh`, but libzstd reuses one warm `DCtx` | 18977 / 20304 (1.07x) | 18327 / 20713 (1.13x) | 17660 / 18654 (1.06x) |
| `create`: parse a cold copy of the dictionary bytes, install, decode, free (the next one may land at the same address, warm for both) | 13074 / 22805 (1.74x) | 12394 / 22356 (1.80x) | 12257 / 21466 (1.75x) |
| `create-keep`: as `create`, the previous dictionary freed after the next is parsed (every one cold) | 15289 / 24678 (1.61x) | 14442 / 24003 (1.66x) | 13857 / 22985 (1.66x) |
| `parse`: only the parse of `create` | 9323 / 18610 (2.00x) | 9305 / 18526 (1.99x) | 9332 / 18736 (2.01x) |
| `parse-warm`: `parse` from one in-cache copy of the bytes | 6699 / 7841 (1.17x) | 6789 / 7915 (1.17x) | 6812 / 7786 (1.14x) |

No mode is below 1.00x, by the best or the median. In the 0.2.1 tables,
`warm` and `reinstall` were 0.93-1.01x, `switch` 1.28-1.37x and the parsing
modes 0.93-1.02x. The changes since then are in the
[changelog](CHANGELOG.md), under 0.2.2 and 0.3.0
([#111](https://github.com/zcsizmadia/zstd-native/issues/111)). The asm
loops among them run on AMD only, until they're measured on Intel.

The whole Silesia corpus catenated, first 4 MiB in 4 KiB frames, each
compressed with a 110 KiB dictionary trained on them, all decoded by one
decompressor holding the dictionary (`ZSTD_BENCH_DICT=4096 profile_decode
-- cat <level> <native|c> 2`, `ZSTD_BENCH_CAT_MB=4`): 892 against 636 MiB/s
at L1 (1.40x), 974 against 662 at L3 (1.47x), 929 against 652 at L19
(1.43x).

## Per file

Best of the runs. The zstd-native 0.2.2 column in decompression is a
build of `a348e41`, run interleaved with the others.

### Compression, level 1

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 315.9 | 304.0 | 293.9 | 1.04x | 1.07x | 2.392 | 2.392 |
| mozilla | 458.1 | 432.1 | 413.8 | 1.06x | 1.11x | 2.565 | 2.554 |
| mr | 426.9 | 398.0 | 403.2 | 1.07x | 1.06x | 2.615 | 2.615 |
| nci | 943.2 | 854.8 | 806.4 | 1.10x | 1.17x | 11.779 | 11.779 |
| ooffice | 393.6 | 371.7 | 378.2 | 1.06x | 1.04x | 1.712 | 1.712 |
| osdb | 460.2 | 439.3 | 439.1 | 1.05x | 1.05x | 2.704 | 2.704 |
| reymont | 316.3 | 303.5 | 287.1 | 1.04x | 1.10x | 3.084 | 3.084 |
| samba | 534.8 | 511.8 | 498.4 | 1.05x | 1.07x | 3.937 | 3.916 |
| sao | 377.9 | 362.7 | 375.4 | 1.04x | 1.01x | 1.160 | 1.160 |
| webster | 358.9 | 345.9 | 332.0 | 1.04x | 1.08x | 3.035 | 3.035 |
| x-ray | 852.8 | 707.8 | 722.9 | 1.20x | 1.18x | 1.251 | 1.251 |
| xml | 764.5 | 711.1 | 675.6 | 1.08x | 1.13x | 7.710 | 7.688 |
| **geometric mean** | | | | **1.07x** | **1.09x** | | |

### Compression, level 3

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 164.5 | 157.3 | 158.8 | 1.05x | 1.04x | 2.782 | 2.785 |
| mozilla | 250.5 | 230.8 | 233.6 | 1.09x | 1.07x | 2.810 | 2.808 |
| mr | 201.3 | 187.6 | 195.5 | 1.07x | 1.03x | 2.811 | 2.784 |
| nci | 707.2 | 658.9 | 612.3 | 1.07x | 1.16x | 11.840 | 11.844 |
| ooffice | 179.9 | 164.8 | 170.4 | 1.09x | 1.06x | 1.968 | 1.968 |
| osdb | 245.1 | 229.6 | 242.4 | 1.07x | 1.01x | 2.880 | 2.881 |
| reymont | 212.8 | 203.4 | 205.5 | 1.05x | 1.04x | 3.420 | 3.420 |
| samba | 335.8 | 316.7 | 326.5 | 1.06x | 1.03x | 4.360 | 4.359 |
| sao | 139.4 | 127.9 | 138.8 | 1.09x | 1.00x | 1.312 | 1.311 |
| webster | 201.1 | 190.6 | 194.9 | 1.06x | 1.03x | 3.427 | 3.430 |
| x-ray | 135.0 | 121.5 | 136.0 | 1.11x | 0.99x | 1.393 | 1.357 |
| xml | 533.7 | 501.2 | 483.6 | 1.06x | 1.10x | 8.414 | 8.407 |
| **geometric mean** | | | | **1.07x** | **1.05x** | | |

### Compression, level 9

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 48.9 | 42.7 | 42.6 | 1.15x | 1.15x | 3.105 | 3.088 |
| mozilla | 77.4 | 65.6 | 69.1 | 1.18x | 1.12x | 3.073 | 3.054 |
| mr | 60.6 | 53.0 | 54.1 | 1.14x | 1.12x | 3.006 | 2.987 |
| nci | 135.3 | 108.6 | 119.7 | 1.25x | 1.13x | 14.935 | 14.970 |
| ooffice | 63.6 | 52.8 | 57.6 | 1.21x | 1.10x | 2.155 | 2.139 |
| osdb | 76.0 | 65.1 | 68.2 | 1.17x | 1.11x | 3.017 | 3.011 |
| reymont | 56.7 | 49.7 | 49.1 | 1.14x | 1.16x | 3.967 | 3.952 |
| samba | 96.9 | 81.1 | 86.3 | 1.20x | 1.12x | 4.967 | 4.931 |
| sao | 62.7 | 48.6 | 56.0 | 1.29x | 1.12x | 1.390 | 1.393 |
| webster | 60.4 | 52.3 | 53.6 | 1.16x | 1.13x | 4.041 | 4.014 |
| x-ray | 60.6 | 47.8 | 56.2 | 1.27x | 1.08x | 1.581 | 1.559 |
| xml | 125.7 | 103.1 | 114.8 | 1.22x | 1.10x | 10.340 | 10.342 |
| **geometric mean** | | | | **1.20x** | **1.12x** | | |

### Compression, level 19

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 3.2 | 2.6 | 2.8 | 1.24x | 1.14x | 3.576 | 3.576 |
| mozilla | 5.2 | 3.6 | 4.6 | 1.43x | 1.12x | 3.400 | 3.392 |
| mr | 5.3 | 4.2 | 4.7 | 1.27x | 1.12x | 3.209 | 3.209 |
| nci | 3.8 | 2.3 | 3.6 | 1.65x | 1.05x | 20.152 | 20.134 |
| ooffice | 6.3 | 4.6 | 5.2 | 1.37x | 1.20x | 2.371 | 2.371 |
| osdb | 4.9 | 3.3 | 4.1 | 1.46x | 1.18x | 3.253 | 3.253 |
| reymont | 3.4 | 2.6 | 3.0 | 1.28x | 1.12x | 4.915 | 4.915 |
| samba | 5.3 | 3.6 | 4.9 | 1.45x | 1.08x | 5.543 | 5.533 |
| sao | 6.2 | 4.7 | 5.2 | 1.31x | 1.19x | 1.450 | 1.450 |
| webster | 3.2 | 2.4 | 2.8 | 1.33x | 1.13x | 4.777 | 4.775 |
| x-ray | 6.4 | 4.3 | 5.1 | 1.47x | 1.25x | 1.652 | 1.652 |
| xml | 5.6 | 3.3 | 5.1 | 1.70x | 1.09x | 11.801 | 11.803 |
| **geometric mean** | | | | **1.41x** | **1.14x** | | |

### Decompression, level 1

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.2 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.2 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1395 | 1337 | 1395 | 1219 | 1.043x | 1.000x | 1.14x |
| mozilla | 1234 | 1168 | 1238 | 1238 | 1.057x | 0.997x | 0.997x |
| mr | 1506 | 1417 | 1511 | 1371 | 1.063x | 0.997x | 1.10x |
| nci | 2498 | 2366 | 2436 | 2452 | 1.056x | 1.025x | 1.02x |
| ooffice | 1061 | 1002 | 1057 | 1056 | 1.059x | 1.004x | 1.00x |
| osdb | 1658 | 1490 | 1580 | 1557 | 1.113x | 1.049x | 1.06x |
| reymont | 1453 | 1400 | 1451 | 1351 | 1.038x | 1.001x | 1.08x |
| samba | 1997 | 1851 | 1931 | 1878 | 1.079x | 1.034x | 1.06x |
| sao | 1092 | 1001 | 1094 | 1144 | 1.091x | 0.998x | 0.95x |
| webster | 1536 | 1410 | 1477 | 1345 | 1.089x | 1.040x | 1.14x |
| x-ray | 1250 | 1056 | 1251 | 1188 | 1.184x | 0.999x | 1.05x |
| xml | 2458 | 2295 | 2352 | 2326 | 1.071x | 1.045x | 1.06x |
| **geometric mean** | | | | | **1.078x** | **1.016x** | **1.05x** |

### Decompression, level 3

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.2 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.2 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1139 | 1087 | 1142 | 1062 | 1.048x | 0.997x | 1.07x |
| mozilla | 1167 | 1112 | 1167 | 1155 | 1.049x | 1.000x | 1.01x |
| mr | 1283 | 1220 | 1284 | 1213 | 1.052x | 0.999x | 1.06x |
| nci | 2405 | 2284 | 2364 | 2411 | 1.053x | 1.017x | 0.998x |
| ooffice | 981 | 930 | 982 | 974 | 1.055x | 0.999x | 1.01x |
| osdb | 1679 | 1509 | 1600 | 1521 | 1.113x | 1.049x | 1.10x |
| reymont | 1307 | 1247 | 1309 | 1227 | 1.048x | 0.998x | 1.07x |
| samba | 1880 | 1780 | 1849 | 1792 | 1.056x | 1.017x | 1.05x |
| sao | 878 | 828 | 881 | 915 | 1.060x | 0.997x | 0.96x |
| webster | 1277 | 1212 | 1266 | 1202 | 1.054x | 1.009x | 1.06x |
| x-ray | 929 | 821 | 929 | 931 | 1.132x | 1.000x | 0.998x |
| xml | 2399 | 2258 | 2312 | 2331 | 1.062x | 1.038x | 1.03x |
| **geometric mean** | | | | | **1.065x** | **1.010x** | **1.03x** |

### Decompression, level 9

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.2 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.2 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1255 | 1186 | 1257 | 1150 | 1.058x | 0.998x | 1.09x |
| mozilla | 1155 | 1146 | 1152 | 1126 | 1.008x | 1.003x | 1.03x |
| mr | 1283 | 1207 | 1283 | 1167 | 1.063x | 1.000x | 1.10x |
| nci | 3155 | 3116 | 3144 | 3330 | 1.013x | 1.003x | 0.95x |
| ooffice | 979 | 924 | 976 | 943 | 1.060x | 1.003x | 1.04x |
| osdb | 1692 | 1527 | 1632 | 1559 | 1.108x | 1.037x | 1.09x |
| reymont | 1555 | 1445 | 1516 | 1440 | 1.076x | 1.026x | 1.08x |
| samba | 2068 | 1941 | 2007 | 1963 | 1.065x | 1.030x | 1.05x |
| sao | 1028 | 959 | 1026 | 1028 | 1.072x | 1.002x | 1.00x |
| webster | 1483 | 1385 | 1457 | 1387 | 1.071x | 1.018x | 1.07x |
| x-ray | 772 | 716 | 772 | 712 | 1.078x | 1.000x | 1.08x |
| xml | 3015 | 2848 | 2920 | 2926 | 1.059x | 1.033x | 1.03x |
| **geometric mean** | | | | | **1.061x** | **1.013x** | **1.05x** |

### Decompression, level 19

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.2.2 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.2.2 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1317 | 1241 | 1319 | 1196 | 1.061x | 0.998x | 1.10x |
| mozilla | 986 | 947 | 953 | 979 | 1.041x | 1.035x | 1.01x |
| mr | 1238 | 1156 | 1233 | 1107 | 1.071x | 1.004x | 1.12x |
| nci | 3586 | 3450 | 3576 | 3546 | 1.039x | 1.003x | 1.01x |
| ooffice | 788 | 752 | 789 | 774 | 1.048x | 0.999x | 1.02x |
| osdb | 1649 | 1499 | 1617 | 1558 | 1.100x | 1.020x | 1.06x |
| reymont | 1694 | 1516 | 1584 | 1524 | 1.117x | 1.069x | 1.11x |
| samba | 1957 | 1820 | 1899 | 1856 | 1.075x | 1.031x | 1.05x |
| sao | 954 | 898 | 960 | 894 | 1.062x | 0.994x | 1.07x |
| webster | 1513 | 1411 | 1506 | 1439 | 1.072x | 1.005x | 1.05x |
| x-ray | 710 | 656 | 702 | 660 | 1.082x | 1.011x | 1.08x |
| xml | 3184 | 2989 | 3066 | 3016 | 1.065x | 1.038x | 1.06x |
| **geometric mean** | | | | | **1.069x** | **1.017x** | **1.06x** |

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
