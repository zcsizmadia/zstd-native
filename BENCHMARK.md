# Benchmarks

zstd-native 0.5.3 (`539ce8e`) against C libzstd 1.6.0 and
[structured-zstd](https://crates.io/crates/structured-zstd) 0.5.0, the
fastest other pure-Rust zstd crate. [ruzstd](https://crates.io/crates/ruzstd)
decompresses 3-7x slower than zstd-native, so it isn't in the tables.
Other levels and multithreading, measured against C only, are in
[More levels and multithreading](#more-levels-and-multithreading); small
frames, flushes, dictionaries and streaming decompression are in
[Small frames, flushes, dictionaries, streaming](#small-frames-flushes-dictionaries-streaming).
Everything here is the default mode, whose output is byte-identical to
libzstd's; the gains of zstd-native's own mode are in the
[changelog](CHANGELOG.md).
The previous tables, of zstd-native 0.5.1 (`c6af365`), are in this
file's history ([#192](https://github.com/zcsizmadia/zstd-native/pull/192));
those against libzstd 1.5.7 are in
[#91](https://github.com/zcsizmadia/zstd-native/pull/91).

## Setup

- **Machine:** AMD EPYC 7543 (Zen 3), Ubuntu, one core per run (`taskset`).
- **libzstd:** the [`zstd`](https://crates.io/crates/zstd) crate's build
  (zstd-sys 2.2.1, libzstd 1.6.0, `-O3`, run-time BMI2 dispatch, the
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
  best of the runs. In the summary, the median gives the same geomeans within 0.01x.
  Cells whose copies differed by more than 5%, or whose best and median
  fell on different sides of 1.00x against libzstd or structured-zstd,
  got 2 more rounds (12 runs), right after the table's first two and in
  the same lane: 66 cells.
- **Eight tables at a time:** eight cores measured side by side, four per
  socket (CPUs 8, 16, 24 and 28; 40, 48, 56 and 60), each with its own L3
  cache and its memory on its own node (`numactl --membind`), with nothing
  else running. Each core took the next table when it finished one;
  compression at level 19 was split by file over four cores. The
  multithreaded tables ran alone, after the others.
  Before the run, sao, osdb, nci and samba, compressed at levels 2 and 3
  and decompressed at level 3 (both libraries, 3 copies, 2 rounds), ran
  alone on CPU 8, alone on CPU 40, on all eight at once, and alone on CPU 8
  again. Running together changed the speeds by at most 0.5% per core
  (geomean of the medians, against the same socket's core alone), and the
  ratio of zstd-native to libzstd by at most 0.21%; the repeat alone was
  within 0.07%. CPU 40 ran 0.2% slower than CPU 8, which leaves the ratio
  of the two libraries unchanged (0.01%).
- **Against the previous release:** a build of zstd-native 0.5.1
  (`c6af365`, with zstd-sys 2.2.0) ran interleaved in the same rounds:
  compression at levels 1-4, 9 and 19, and decompression at every level.
- **Why three copies:** speed can move several percent with where the
  binary's data and stack land in memory (see
  [#34](https://github.com/zcsizmadia/zstd-native/issues/34)). Some cells
  are bimodal: webster decoded at level 3 (zstd-native's copies 5% apart),
  and libzstd's compression of nci, xml, samba and mozilla at levels 5-9
  (the `zstd` crate's build up to 18% between copies, the clang CLI up to
  36%), with the same instruction count. The best of the runs takes that
  noise out of the comparison; where the median differs, the text gives
  both.
- **Reproduce:**
  `cargo run --release -p zstd-bench --example profile_encode -- <file> <level> <native|c|structured> <seconds>`
  (and `profile_decode`), with `ZSTD_BENCH_CORPUS=<silesia dir>`.

Speeds are MiB/s of uncompressed data. Above 1.00x, zstd-native is faster.
**zstd-native's output is byte-identical to libzstd 1.6.0's**, so their
ratios are the same; the compressed sizes were checked equal in every
compression cell of this file (and the 0.5.1 build's too).
structured-zstd's output differs from libzstd's, and its ratios differ by
up to 2.7% (x-ray at level 3), in either direction.

## Summary (geometric mean over the 12 files)

| | vs libzstd 1.6.0 | vs structured-zstd 0.5.0 | vs zstd-native 0.5.1 (median) |
|---|---:|---:|---:|
| Compression, level 1 | 1.09x (1.06-1.20) | 1.09x (1.01-1.18) | 1.00x (0.99-1.01) |
| Compression, level 3 | 1.07x (1.05-1.09) | 1.05x (1.00-1.16) | 0.999x (0.99-1.00) |
| Compression, level 9 | 1.21x (1.15-1.28) | 1.12x (1.07-1.16) | 0.996x (0.97-1.00) |
| Compression, level 19 | 1.40x (1.24-1.71) | 1.13x (1.05-1.25) | 1.00x (1.00-1.01) |
| Decompression, level 1 frames | 1.10x (1.04-1.25) | 1.08x (1.01-1.15) | 1.00x (1.00-1.00) |
| Decompression, level 3 frames | 1.08x (1.05-1.16) | 1.05x (1.00-1.12) | 1.00x (1.00-1.01) |
| Decompression, level 9 frames | 1.08x (1.03-1.13) | 1.06x (0.98-1.11) | 1.000x (1.00-1.00) |
| Decompression, level 19 frames | 1.08x (1.04-1.12) | 1.07x (1.01-1.12) | 1.00x (1.00-1.00) |

The same as speeds, in MiB/s (geometric mean of the per-file figures below),
and the compression ratio of the whole corpus (its size divided by the sum of
the compressed sizes):

| | zstd-native | libzstd 1.6.0 | structured-zstd 0.5.0 | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|
| Compression, level 1 | 480 | 442 | 441 | 2.894 | 2.890 |
| Compression, level 3 | 241 | 226 | 229 | 3.205 | 3.195 |
| Compression, level 9 | 73.3 | 60.8 | 65.7 | 3.587 | 3.567 |
| Compression, level 19 | 4.8 | 3.4 | 4.2 | 4.007 | 4.003 |
| Decompression, level 1 frames | 1573 | 1428 | 1458 | | |
| Decompression, level 3 frames | 1385 | 1279 | 1324 | | |
| Decompression, level 9 frames | 1498 | 1392 | 1410 | | |
| Decompression, level 19 frames | 1450 | 1347 | 1356 | | |

The ranges in brackets are the slowest and fastest file. zstd-native
compresses faster than libzstd 1.6.0 on every file and level, and faster
than structured-zstd too, but for two cells where they are about equal:
x-ray at level 3 (1.003x by the best, 1.006x by the median;
structured-zstd's output is 2.7% larger there) and sao at level 1 (1.006x
and 1.003x).

**Decompression against libzstd 1.6.0:** zstd-native decodes 8-10% faster
(1.102x, 1.083x, 1.076x and 1.077x at levels 1, 3, 9 and 19; the same
within 0.01x by the median). Every file is faster: 1.029x or more by the
best of the runs (the lowest: nci at level 9), 1.038x or more by the median
(reymont at level 1).

**Against structured-zstd 0.5.0,** zstd-native decodes 5-8% faster
(geomean). It is slower in two cells:
- sao at level 3: 0.996x (0.991x by the median);
- nci at level 9: 0.978x (0.972x by the median).

**Against zstd-native 0.5.1,** interleaved with this run: the same speed.
The geomeans by the median are 0.996-1.003x for compression at levels 1-4, 9
and 19, and 1.000-1.001x for decompression. The lowest file is nci compressed
at level 9 (0.972x by the median, 0.991x by the best; the 0.5.1 build's
copies differ by 5% there).

Level 19 compression speeds have one decimal (2.3-6.4 MiB/s), so
single-file ratios there are ±2-4%.

## More levels and multithreading

Measured against C libzstd 1.6.0 only, at `539ce8e`.

### Levels 1-4

One level per core, against the `zstd` crate: best of the runs, and in
brackets the median (2 rounds, 4 for cells whose copies differed by over
5%):

| File | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens | 1.08x (1.07x) | 1.04x (1.04x) | 1.05x (1.04x) | 1.04x (1.05x) |
| mozilla | 1.07x (1.07x) | 1.06x (1.05x) | 1.08x (1.08x) | 1.09x (1.09x) |
| mr | 1.08x (1.08x) | 1.07x (1.07x) | 1.07x (1.07x) | 1.06x (1.07x) |
| nci | 1.12x (1.12x) | 1.10x (1.10x) | 1.07x (1.07x) | 1.07x (1.07x) |
| ooffice | 1.07x (1.07x) | 1.07x (1.07x) | 1.09x (1.09x) | 1.09x (1.09x) |
| osdb | 1.06x (1.07x) | 1.06x (1.06x) | 1.06x (1.06x) | 1.06x (1.06x) |
| reymont | 1.06x (1.06x) | 1.03x (1.04x) | 1.05x (1.05x) | 1.05x (1.04x) |
| samba | 1.06x (1.07x) | 1.07x (1.07x) | 1.05x (1.06x) | 1.05x (1.06x) |
| sao | 1.07x (1.07x) | 1.06x (1.06x) | 1.09x (1.09x) | 1.08x (1.08x) |
| webster | 1.07x (1.06x) | 1.04x (1.05x) | 1.05x (1.05x) | 1.05x (1.05x) |
| x-ray | 1.20x (1.18x) | 1.14x (1.13x) | 1.09x (1.10x) | 1.10x (1.10x) |
| xml | 1.09x (1.10x) | 1.09x (1.09x) | 1.06x (1.06x) | 1.06x (1.07x) |
| **geometric mean** | **1.09x (1.08x)** | **1.07x (1.07x)** | **1.07x (1.07x)** | **1.07x (1.07x)** |

The slowest file is reymont at L2 (1.033x by the best, 1.036x by the
median), then dickens at L2 and L4 (1.04x). zstd-native 0.5.1,
interleaved, has the same speed (geomean 0.999-1.003x by the median at each
level; the lowest file is mozilla at L2, 0.985x by the median and 1.000x by
the best).

### Levels 5-15

One level per core, all 12 files, median of the runs (3 copies of each
binary, 2 rounds, 4 for cells whose copies differed by over 5%), geomean,
zstd-native's speed divided by each implementation's:

| | `zstd` crate | libzstd, gcc -O3 | CLI clang | CLI gcc `-march=native` |
|---|---:|---:|---:|---:|
| L5 | 1.21x | 1.13x | 1.15x | 1.10x |
| L7 | 1.17x | 1.13x | 1.17x | 1.09x |
| L9 | 1.21x | 1.17x | 1.22x | 1.12x |
| L11 | 1.19x | 1.18x | 1.26x | 1.17x |
| L12 | 1.19x | 1.17x | 1.22x | 1.15x |
| L15 | 1.16x | 1.17x | 1.17x | 1.13x |

No file is below 1.03x against any build (the slowest: dickens and webster
at L5 against `-march=native`, 1.03x). By the best of the runs, zstd-native
is 1.18x faster than the `zstd` crate at L5, 1.16x at L7 and 1.16-1.21x at
L9-L15.

libzstd is bimodal on nci, xml and samba at levels 5-9: with the `zstd`
crate's build, nci differs by 18% between copies of the binary at L5 and
by 12% at L9, and xml by 15% at L5. zstd-native's nci differs by 4% at L5
and by 6% at L7. Which mode a run lands in moves the medians by a few
percent, so the medians at L5-L9 differ more from the previous tables than
the best of the runs does.

The C builds, from upstream's 1.6.0 sources with gcc 11.4 and clang 14:
- **libzstd, gcc -O3:** `make libzstd.a` in `lib/`, linked into the same
  bench binary through zstd-sys's pkg-config path
  (`ZSTD_SYS_USE_PKG_CONFIG`), so it runs the same loop as the `zstd`
  crate. It is 7% faster than the `zstd` crate's build at L5, and within
  4% at the other levels (geomeans).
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
| L1, 4 workers | 1821 / 1574 (1.16x) | 1595 / 1432 (1.11x; median 1.09x) |
| L1, 8 workers | 3523 / 2960 (1.19x) | 2122 / 1953 (1.09x; median 1.04x) |
| L1, 16 workers | 6571 / 5172 (1.27x) | 2378 / 1943 (1.22x; median 1.20x) |
| L3, 4 workers | 908 / 797 (1.14x) | 798 / 725 (1.10x) |
| L3, 8 workers | 1621 / 1351 (1.20x) | 1130 / 1091 (1.04x; median 0.99x) |
| L3, 16 workers | 2347 / 1816 (1.29x) | 1681 / 1069 (1.57x; median 1.09x) |
| L9, 4 workers | 269 / 224 (1.20x) | 252 / 217 (1.16x) |
| L9, 8 workers | 406 / 321 (1.27x) | 348 / 299 (1.17x) |
| L9, 16 workers | 667 / 548 (1.22x) | 481 / 438 (1.10x) |
| L19, 8 workers | 18.5 / 14.0 (1.32x; median 1.34x) | 18.4 / 14.0 (1.31x) |
| L19, 16 workers | 18.4 / 14.1 (1.31x) | 18.4 / 13.8 (1.34x) |

zstd-native's streaming at L1 and L3 with 8 and 16 workers varies from run
to run (its copies up to 10% apart), as in the previous tables; the cells
where it matters give both figures. One cell is at parity: streaming at L3
with 8 workers, 1.04x by the best and 0.994x by the median. No other cell is
below 1.03x, by the best or the median. The compressed sizes were equal in
every cell.

The fixes behind these are in
[#52](https://github.com/zcsizmadia/zstd-native/pull/52), with the full
1-16 worker matrix:
- **Copy aliasing:** the calling thread's input copy no longer hits
  glibc's 4K-aliasing `memcpy` path.
- **Job table:** with 8+ workers, the job table is twice libzstd's.

## Small frames, flushes, dictionaries, streaming

Against C libzstd 1.6.0 (the `zstd` crate) at `539ce8e`, with
structured-zstd 0.5.0 where it has the same API. Median of the runs: 3
copies of the binary, 2 rounds (2 more for cells whose copies differed
by over 5%, or whose best and median fell on different sides of 1.00x),
all runs of one table on one core in random order, at least 1.5 s each
(1 s for decompression).
zstd-native / libzstd; above 1.00x, zstd-native is faster. The
compressed sizes were equal in every cell.

### 4 KiB frames

The first 1 MiB of each file, compressed in independent 4 KiB frames with
a reused context
(`profile_encode -- <file> <level> <native|c|structured> 1.5 4096`):

| File | L1 vs libzstd | L1 vs structured | L3 vs libzstd | L3 vs structured | L19 vs libzstd | L19 vs structured |
|---|---:|---:|---:|---:|---:|---:|
| dickens | 1.08x | 1.22x | 1.09x | 1.28x | 1.15x | 1.14x |
| mozilla | 1.07x | 0.91x | 1.11x | 0.94x | 1.46x | 0.84x |
| mr | 1.07x | 1.20x | 1.12x | 1.27x | 1.20x | 1.04x |
| nci | 1.08x | 1.28x | 1.09x | 1.38x | 1.64x | 1.08x |
| ooffice | 1.03x | 1.16x | 1.09x | 1.27x | 1.13x | 1.10x |
| osdb | 1.03x | 1.15x | 1.07x | 1.28x | 1.12x | 1.03x |
| reymont | 1.09x | 1.23x | 1.10x | 1.28x | 1.19x | 1.14x |
| samba | 1.06x | 1.17x | 1.09x | 1.24x | 1.46x | 1.08x |
| sao | 1.02x | 1.14x | 1.09x | 1.27x | 1.02x | 1.03x |
| webster | 1.06x | 1.21x | 1.08x | 1.28x | 1.30x | 1.15x |
| x-ray | 1.06x | 1.32x | 1.13x | 1.43x | 1.09x | 1.02x |
| xml | 1.06x | 1.24x | 1.08x | 1.31x | 1.67x | 1.10x |
| **geometric mean** | **1.06x** | **1.18x** | **1.10x** | **1.26x** | **1.27x** | **1.06x** |

No cell is below 1.00x against libzstd (the lowest: sao at L1, 1.02x).
Against structured-zstd 0.5.0, mozilla is below at every level (0.91x,
0.94x, 0.84x; its output differs).

### Streaming compression with flushes

One streaming frame (`StreamEncoder` / `ZSTD_compressStream2`) of the
whole file, with a flush after every 1, 4, 16 or 64 KiB, default window
(`profile_encode -- <file> <level> <native-flush|c-flush> 1.5 <chunk>`):

| File, flush every | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens, 1 KiB | 1.09x | 1.08x | 1.01x | 1.02x |
| dickens, 4 KiB | 1.02x | 1.07x | 1.05x | 1.06x |
| dickens, 16 KiB | 1.03x | 1.04x | 1.02x | 1.04x |
| dickens, 64 KiB | 1.03x | 1.04x | 1.02x | 1.04x |
| samba, 1 KiB | 1.19x | 1.12x | 1.08x | 1.11x |
| samba, 4 KiB | 1.03x | 1.05x | 1.04x | 1.09x |
| samba, 16 KiB | 1.03x | 1.05x | 1.05x | 1.11x |
| samba, 64 KiB | 1.03x | 1.04x | 1.05x | 1.10x |
| xml, 1 KiB | 1.28x | 1.23x | 1.19x | 1.18x |
| xml, 4 KiB | 1.05x | 1.07x | 1.08x | 1.07x |
| xml, 16 KiB | 1.06x | 1.08x | 1.09x | 1.08x |
| xml, 64 KiB | 1.06x | 1.08x | 1.08x | 1.07x |
| **geometric mean** | **1.07x** | **1.08x** | **1.06x** | **1.08x** |

No cell is below 1.00x (the lowest: dickens at L3 with a flush every 1 KiB,
1.014x).

### Dictionaries

Frames of 1, 4 or 16 KiB from up to 4 MiB of the file, each compressed
with a prepared 16 KiB dictionary (`EncoderDictionary` /
`ZSTD_createCDict`): raw content (the file's first 16 KiB) or trained
(ZDICT on 4 KiB pieces of the file's first 8 MiB)
(`ZSTD_BENCH_DICT=raw:16384|trained:16384 profile_encode -- <file> <level> <native-dict|c-dict> 1.5 <frame size>`):

| Dictionary, file, frame size | L1 | L2 | L3 | L4 | L19 |
|---|---:|---:|---:|---:|---:|
| raw, dickens, 1 KiB | 1.16x | 1.06x | 1.07x | 1.11x | 1.12x |
| raw, dickens, 4 KiB | 1.03x | 1.05x | 1.08x | 1.11x | 1.11x |
| raw, dickens, 16 KiB | 1.11x | 1.14x | 1.08x | 1.03x | 1.19x |
| raw, samba, 1 KiB | 1.18x | 1.08x | 1.09x | 1.10x | 1.26x |
| raw, samba, 4 KiB | 1.02x | 1.03x | 1.05x | 1.06x | 1.34x |
| raw, samba, 16 KiB | 1.13x | 1.11x | 1.04x | 1.02x | 1.44x |
| raw, xml, 1 KiB | 1.20x | 1.13x | 1.12x | 1.11x | 1.49x |
| raw, xml, 4 KiB | 1.01x | 1.02x | 0.996x | 1.01x | 1.68x |
| raw, xml, 16 KiB | 1.18x | 1.04x | 1.00x | 1.000x | 1.70x |
| trained, dickens, 1 KiB | 1.04x | 1.03x | 1.06x | 1.06x | 1.14x |
| trained, dickens, 4 KiB | 1.05x | 1.06x | 1.07x | 1.08x | 1.12x |
| trained, dickens, 16 KiB | 1.11x | 1.12x | 1.06x | 1.02x | 1.20x |
| trained, samba, 1 KiB | 1.05x | 1.03x | 1.05x | 1.07x | 1.32x |
| trained, samba, 4 KiB | 1.04x | 1.04x | 1.06x | 1.05x | 1.36x |
| trained, samba, 16 KiB | 1.11x | 1.12x | 1.04x | 1.01x | 1.46x |
| trained, xml, 1 KiB | 1.05x | 1.04x | 1.03x | 1.06x | 1.61x |
| trained, xml, 4 KiB | 1.04x | 1.04x | 1.02x | 1.04x | 1.63x |
| trained, xml, 16 KiB | 1.17x | 1.07x | 1.02x | 1.00x | 1.72x |
| **raw, geomean** | **1.11x** | **1.07x** | **1.06x** | **1.06x** | **1.35x** |
| **trained, geomean** | **1.07x** | **1.06x** | **1.05x** | **1.04x** | **1.38x** |

The raw xml dictionary is at parity at L3 and L4: 0.996x for 4 KiB frames at
L3 (1.006x by the best of the runs), and 1.000x for 16 KiB frames at L4
(0.994x by the best). No other cell is below 1.00x.

### Streaming decompression

The libzstd-made frame of each file, decoded through the streaming APIs
(`profile_decode -- <file> <level> <native|c>-<mode> 1`). Geomean over the
12 files, slowest and fastest file in brackets:

| Mode | L3 frames | L19 frames |
|---|---:|---:|
| One-shot, for reference | 1.08x (1.05-1.16) | 1.08x (1.05-1.12) |
| Push (`StreamDecoder` / `ZSTD_decompressStream`), whole output | 1.08x (1.05-1.16) | 1.08x (1.05-1.12) |
| Push, 1 MiB output buffer | 1.08x (1.04-1.19) | 1.07x (1.02-1.11) |
| Push, 128 KiB output buffer | 1.08x (1.04-1.19) | 1.07x (1.02-1.12) |
| `io::Read` from a 128 KiB `BufReader`, 1 MiB reads | 1.08x (1.03-1.17) | 1.07x (1.04-1.11) |
| `io::Read`, 128 KiB reads | 1.08x (1.04-1.17) | 1.07x (1.04-1.11) |
| `read_to_end`, input in memory | 1.26x (1.08-2.47) | 2.24x (1.21-5.16) |
| `read_to_end`, through a 128 KiB `BufReader` | 1.25x (1.08-2.45) | 2.21x (1.22-5.11) |

Push into the whole output runs at one-shot speed (1370 against 1368
MiB/s geomean at L3), and `read_to_end` decodes straight into the `Vec`
([#73](https://github.com/zcsizmadia/zstd-native/pull/73)), up to 5.16x
the `zstd` crate's speed. No cell is below 1.00x, by the best or the median
(the lowest: nci at L19 pushed into a 1 MiB buffer, 1.02x).

### Dictionary decompression

4 KiB frames compressed with a 110 KiB trained dictionary, decoded by
each library with the dictionary installed in different ways
(`cold_dict -- <native|c> <level> <mode>`). Each run takes its best of 7
rounds of 2048 frames; ns per frame, median of the runs, zstd-native /
libzstd (speed ratio):

| Mode | L1 | L3 | L19 |
|---|---:|---:|---:|
| `warm`: one dictionary, installed once | 3041 / 4030 (1.33x) | 2567 / 3631 (1.41x) | 2358 / 2894 (1.23x) |
| `reinstall`: the same dictionary installed before each frame | 3029 / 4035 (1.33x) | 2570 / 3623 (1.41x) | 2358 / 2918 (1.24x) |
| `switch`: one decompressor, the next of 2048 prepared (cold) dictionaries each frame | 6907 / 21131 (3.06x) | 6251 / 21391 (3.42x) | 5305 / 19610 (3.70x) |
| `fresh`: a cold decompressor with its own cold dictionary each frame, both sides | 19628 / 26612 (1.36x) | 19025 / 26417 (1.39x) | 18449 / 24283 (1.32x) |
| `ctx`: as `fresh`, but libzstd reuses one warm `DCtx` | 19687 / 21963 (1.12x) | 18983 / 21248 (1.12x) | 18393 / 19483 (1.06x) |
| `create`: parse a cold copy of the dictionary bytes, install, decode, free (the next one may land at the same address, warm for both) | 13076 / 23479 (1.80x) | 12434 / 22893 (1.84x) | 12214 / 22094 (1.81x) |
| `create-keep`: as `create`, the previous dictionary freed after the next is parsed (every one cold) | 15335 / 25228 (1.65x) | 14471 / 24892 (1.72x) | 13781 / 23343 (1.69x) |
| `parse`: only the parse of `create` | 9314 / 18846 (2.02x) | 9313 / 18944 (2.03x) | 9335 / 19249 (2.06x) |
| `parse-warm`: `parse` from one in-cache copy of the bytes | 6734 / 7811 (1.16x) | 6779 / 7984 (1.18x) | 6777 / 7798 (1.15x) |

No mode is below 1.05x, by the best or the median. The ratios are within
4% of the 0.5.1 tables', but for `ctx` at L1 (1.06x there).
The asm loops behind them
([#111](https://github.com/zcsizmadia/zstd-native/issues/111)) run on AMD
only, until they're measured on Intel.

The whole Silesia corpus catenated, first 4 MiB in 4 KiB frames, each
compressed with a 110 KiB dictionary trained on them, all decoded by one
decompressor holding the dictionary (`ZSTD_BENCH_DICT=4096 profile_decode
-- cat <level> <native|c> 2`, `ZSTD_BENCH_CAT_MB=4`): 922 against 638 MiB/s
at L1 (1.44x), 974 against 662 at L3 (1.47x), 932 against 652 at L19
(1.43x).

## Per file

Best of the runs. The zstd-native 0.5.1 column in decompression is a
build of `c6af365`, run interleaved with the others.

### Compression, level 1

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 315.1 | 292.6 | 292.9 | 1.08x | 1.08x | 2.392 | 2.392 |
| mozilla | 454.9 | 426.1 | 413.4 | 1.07x | 1.10x | 2.565 | 2.554 |
| mr | 425.3 | 393.4 | 399.3 | 1.08x | 1.06x | 2.615 | 2.615 |
| nci | 940.7 | 840.5 | 805.8 | 1.12x | 1.17x | 11.779 | 11.779 |
| ooffice | 391.1 | 364.6 | 377.3 | 1.07x | 1.04x | 1.712 | 1.712 |
| osdb | 459.6 | 431.7 | 436.4 | 1.06x | 1.05x | 2.704 | 2.704 |
| reymont | 315.2 | 297.0 | 284.6 | 1.06x | 1.11x | 3.084 | 3.084 |
| samba | 533.9 | 501.6 | 496.2 | 1.06x | 1.08x | 3.937 | 3.916 |
| sao | 376.1 | 353.0 | 373.9 | 1.07x | 1.01x | 1.160 | 1.160 |
| webster | 356.6 | 334.9 | 330.1 | 1.07x | 1.08x | 3.035 | 3.035 |
| x-ray | 848.5 | 706.3 | 718.1 | 1.20x | 1.18x | 1.251 | 1.251 |
| xml | 762.4 | 696.3 | 677.3 | 1.09x | 1.13x | 7.710 | 7.688 |
| **geometric mean** | | | | **1.09x** | **1.09x** | | |

### Compression, level 3

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 165.5 | 158.2 | 158.7 | 1.05x | 1.04x | 2.782 | 2.785 |
| mozilla | 250.6 | 231.3 | 232.1 | 1.08x | 1.08x | 2.810 | 2.808 |
| mr | 201.3 | 188.8 | 193.2 | 1.07x | 1.04x | 2.811 | 2.784 |
| nci | 708.8 | 663.1 | 611.5 | 1.07x | 1.16x | 11.840 | 11.844 |
| ooffice | 180.8 | 166.5 | 170.5 | 1.09x | 1.06x | 1.968 | 1.968 |
| osdb | 246.5 | 232.6 | 242.3 | 1.06x | 1.02x | 2.880 | 2.881 |
| reymont | 214.3 | 204.8 | 205.1 | 1.05x | 1.04x | 3.420 | 3.420 |
| samba | 335.2 | 318.4 | 326.1 | 1.05x | 1.03x | 4.360 | 4.359 |
| sao | 140.1 | 128.9 | 137.1 | 1.09x | 1.02x | 1.312 | 1.311 |
| webster | 201.4 | 192.5 | 194.3 | 1.05x | 1.04x | 3.427 | 3.430 |
| x-ray | 135.3 | 123.9 | 134.9 | 1.09x | 1.00x | 1.393 | 1.357 |
| xml | 540.6 | 509.5 | 485.0 | 1.06x | 1.11x | 8.414 | 8.407 |
| **geometric mean** | | | | **1.07x** | **1.05x** | | |

### Compression, level 9

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 49.1 | 42.5 | 42.4 | 1.16x | 1.16x | 3.105 | 3.088 |
| mozilla | 77.7 | 65.9 | 69.5 | 1.18x | 1.12x | 3.073 | 3.054 |
| mr | 60.8 | 52.7 | 54.1 | 1.15x | 1.12x | 3.006 | 2.987 |
| nci | 135.1 | 106.5 | 119.8 | 1.27x | 1.13x | 14.935 | 14.970 |
| ooffice | 63.6 | 52.4 | 58.0 | 1.21x | 1.10x | 2.155 | 2.139 |
| osdb | 76.3 | 63.8 | 69.3 | 1.19x | 1.10x | 3.017 | 3.011 |
| reymont | 56.7 | 49.4 | 49.3 | 1.15x | 1.15x | 3.967 | 3.952 |
| samba | 96.8 | 80.5 | 86.9 | 1.20x | 1.11x | 4.967 | 4.931 |
| sao | 62.6 | 48.9 | 56.5 | 1.28x | 1.11x | 1.390 | 1.393 |
| webster | 60.6 | 51.8 | 53.7 | 1.17x | 1.13x | 4.041 | 4.014 |
| x-ray | 60.3 | 47.5 | 56.2 | 1.27x | 1.07x | 1.581 | 1.559 |
| xml | 126.9 | 100.9 | 116.2 | 1.26x | 1.09x | 10.340 | 10.342 |
| **geometric mean** | | | | **1.21x** | **1.12x** | | |

### Compression, level 19

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 3.2 | 2.6 | 2.9 | 1.24x | 1.13x | 3.576 | 3.576 |
| mozilla | 5.2 | 3.7 | 4.7 | 1.42x | 1.11x | 3.400 | 3.392 |
| mr | 5.3 | 4.2 | 4.7 | 1.27x | 1.12x | 3.209 | 3.209 |
| nci | 3.8 | 2.3 | 3.6 | 1.66x | 1.05x | 20.152 | 20.134 |
| ooffice | 6.4 | 4.7 | 5.3 | 1.36x | 1.20x | 2.371 | 2.371 |
| osdb | 4.9 | 3.3 | 4.1 | 1.47x | 1.18x | 3.253 | 3.253 |
| reymont | 3.4 | 2.7 | 3.0 | 1.26x | 1.11x | 4.915 | 4.915 |
| samba | 5.3 | 3.6 | 4.9 | 1.45x | 1.08x | 5.543 | 5.533 |
| sao | 6.3 | 4.8 | 5.3 | 1.31x | 1.18x | 1.450 | 1.450 |
| webster | 3.2 | 2.4 | 2.9 | 1.32x | 1.12x | 4.777 | 4.775 |
| x-ray | 6.5 | 4.4 | 5.2 | 1.47x | 1.25x | 1.652 | 1.652 |
| xml | 5.6 | 3.3 | 5.1 | 1.71x | 1.09x | 11.801 | 11.803 |
| **geometric mean** | | | | **1.40x** | **1.13x** | | |

### Decompression, level 1

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.5.1 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.5.1 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1398 | 1337 | 1398 | 1220 | 1.046x | 1.000x | 1.15x |
| mozilla | 1273 | 1179 | 1269 | 1245 | 1.080x | 1.003x | 1.02x |
| mr | 1511 | 1418 | 1511 | 1372 | 1.066x | 1.000x | 1.10x |
| nci | 2510 | 2364 | 2505 | 2449 | 1.062x | 1.002x | 1.02x |
| ooffice | 1102 | 1004 | 1101 | 1060 | 1.098x | 1.001x | 1.04x |
| osdb | 1739 | 1493 | 1739 | 1564 | 1.165x | 1.000x | 1.11x |
| reymont | 1457 | 1405 | 1460 | 1352 | 1.037x | 0.998x | 1.08x |
| samba | 2016 | 1860 | 2017 | 1873 | 1.084x | 1.000x | 1.08x |
| sao | 1149 | 1005 | 1149 | 1143 | 1.143x | 1.000x | 1.01x |
| webster | 1540 | 1411 | 1542 | 1349 | 1.091x | 0.999x | 1.14x |
| x-ray | 1329 | 1061 | 1328 | 1192 | 1.253x | 1.001x | 1.11x |
| xml | 2568 | 2301 | 2573 | 2337 | 1.116x | 0.998x | 1.10x |
| **geometric mean** | | | | | **1.102x** | **1.000x** | **1.08x** |

### Decompression, level 3

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.5.1 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.5.1 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1146 | 1093 | 1146 | 1067 | 1.048x | 1.000x | 1.07x |
| mozilla | 1191 | 1119 | 1185 | 1159 | 1.064x | 1.005x | 1.03x |
| mr | 1299 | 1220 | 1302 | 1215 | 1.065x | 0.998x | 1.07x |
| nci | 2439 | 2290 | 2406 | 2419 | 1.065x | 1.014x | 1.01x |
| ooffice | 1004 | 936 | 1005 | 977 | 1.073x | 0.999x | 1.03x |
| osdb | 1706 | 1514 | 1712 | 1530 | 1.127x | 0.996x | 1.12x |
| reymont | 1320 | 1247 | 1319 | 1233 | 1.059x | 1.001x | 1.07x |
| samba | 1885 | 1778 | 1880 | 1796 | 1.060x | 1.003x | 1.05x |
| sao | 910 | 829 | 908 | 914 | 1.098x | 1.002x | 0.996x |
| webster | 1275 | 1148 | 1274 | 1205 | 1.111x | 1.001x | 1.06x |
| x-ray | 961 | 825 | 960 | 936 | 1.165x | 1.001x | 1.03x |
| xml | 2422 | 2264 | 2427 | 2338 | 1.070x | 0.998x | 1.04x |
| **geometric mean** | | | | | **1.083x** | **1.001x** | **1.05x** |

### Decompression, level 9

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.5.1 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.5.1 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1261 | 1194 | 1260 | 1158 | 1.056x | 1.001x | 1.09x |
| mozilla | 1174 | 1094 | 1165 | 1123 | 1.073x | 1.008x | 1.05x |
| mr | 1295 | 1213 | 1292 | 1168 | 1.068x | 1.002x | 1.11x |
| nci | 3176 | 3087 | 3167 | 3248 | 1.029x | 1.003x | 0.98x |
| ooffice | 993 | 930 | 994 | 943 | 1.068x | 0.999x | 1.05x |
| osdb | 1725 | 1530 | 1724 | 1567 | 1.127x | 1.001x | 1.10x |
| reymont | 1560 | 1452 | 1561 | 1440 | 1.074x | 0.999x | 1.08x |
| samba | 2084 | 1935 | 2078 | 1974 | 1.077x | 1.003x | 1.06x |
| sao | 1060 | 959 | 1061 | 1032 | 1.105x | 0.999x | 1.03x |
| webster | 1482 | 1376 | 1486 | 1388 | 1.077x | 0.997x | 1.07x |
| x-ray | 785 | 723 | 781 | 711 | 1.086x | 1.005x | 1.10x |
| xml | 3058 | 2845 | 3060 | 2935 | 1.075x | 0.999x | 1.04x |
| **geometric mean** | | | | | **1.076x** | **1.001x** | **1.06x** |

### Decompression, level 19

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.5.1 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.5.1 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1315 | 1238 | 1317 | 1194 | 1.062x | 0.998x | 1.10x |
| mozilla | 1001 | 924 | 961 | 945 | 1.083x | 1.042x | 1.06x |
| mr | 1240 | 1155 | 1240 | 1104 | 1.074x | 1.000x | 1.12x |
| nci | 3600 | 3454 | 3595 | 3559 | 1.042x | 1.001x | 1.01x |
| ooffice | 793 | 752 | 794 | 773 | 1.055x | 0.999x | 1.03x |
| osdb | 1682 | 1500 | 1681 | 1562 | 1.121x | 1.001x | 1.08x |
| reymont | 1691 | 1517 | 1690 | 1526 | 1.115x | 1.001x | 1.11x |
| samba | 1959 | 1815 | 1958 | 1848 | 1.079x | 1.001x | 1.06x |
| sao | 970 | 901 | 968 | 896 | 1.077x | 1.002x | 1.08x |
| webster | 1513 | 1413 | 1515 | 1435 | 1.071x | 0.999x | 1.05x |
| x-ray | 707 | 658 | 706 | 661 | 1.074x | 1.001x | 1.07x |
| xml | 3217 | 2998 | 3219 | 3021 | 1.073x | 0.999x | 1.06x |
| **geometric mean** | | | | | **1.077x** | **1.004x** | **1.07x** |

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
