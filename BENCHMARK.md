# Benchmarks

zstd-native 0.5.1 (`c6af365`) against C libzstd 1.6.0 and
[structured-zstd](https://crates.io/crates/structured-zstd) 0.5.0, the
fastest other pure-Rust zstd crate. [ruzstd](https://crates.io/crates/ruzstd)
decompresses 3-7x slower than zstd-native, so it isn't in the tables.
Other levels and multithreading, measured against C only, are in
[More levels and multithreading](#more-levels-and-multithreading); small
frames, flushes, dictionaries and streaming decompression are in
[Small frames, flushes, dictionaries, streaming](#small-frames-flushes-dictionaries-streaming).
The previous tables, of zstd-native 0.3.0 (main `28c25a5`), are in this
file's history ([#169](https://github.com/zcsizmadia/zstd-native/pull/169));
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
  best of the runs. The median gives the same geomeans within 0.02x.
  Cells whose copies differed by more than 5%, or whose best and median
  fell on different sides of 1.00x against libzstd or structured-zstd,
  got 2 more rounds (12 runs), right after the table's first two and in
  the same lane: 74 cells.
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
  ratio of zstd-native to libzstd by at most 0.12%; the repeat alone was
  within 0.03%. CPU 40 ran 0.7% slower than CPU 8, which leaves the ratio
  of the two libraries nearly unchanged (0.25%).
- **Against the previous release:** a build of zstd-native 0.3.0
  (`914d33c`, with the same zstd-sys 2.2.0) ran interleaved in the same
  rounds: compression at levels 1-4, 9 and 19, and decompression at every
  level.
- **Why three copies:** speed can move several percent with where the
  binary's data and stack land in memory (see
  [#34](https://github.com/zcsizmadia/zstd-native/issues/34)). Some cells
  are bimodal: webster decoded at levels 3 and 9 (zstd-native's copies up
  to 8% apart, libzstd's up to 16%), nci at level 19 (7% apart in 0.3.0's
  build), and libzstd's compression of nci, xml and samba at levels 5-9
  (the `zstd` crate's build up to 39% between copies, the clang CLI up to
  43%), with the same instruction count. The best of the runs takes that
  noise out of the comparison; where the median differs, the text gives
  both.
- **Reproduce:**
  `cargo run --release -p zstd-bench --example profile_encode -- <file> <level> <native|c|structured> <seconds>`
  (and `profile_decode`), with `ZSTD_BENCH_CORPUS=<silesia dir>`.

Speeds are MiB/s of uncompressed data. Above 1.00x, zstd-native is faster.
**zstd-native's output is byte-identical to libzstd 1.6.0's**, so their
ratios are the same; the compressed sizes were checked equal in every
compression cell of this file (and the 0.3.0 build's too).
structured-zstd's output differs from libzstd's, and its ratios differ by
up to 2.7% (x-ray at level 3), in either direction.

## Summary (geometric mean over the 12 files)

| | vs libzstd 1.6.0 | vs structured-zstd 0.5.0 | vs zstd-native 0.3.0 (median) |
|---|---:|---:|---:|
| Compression, level 1 | 1.06x (1.03-1.21) | 1.09x (1.01-1.18) | 0.997x (0.99-1.00) |
| Compression, level 3 | 1.07x (1.04-1.11) | 1.05x (1.01-1.16) | 1.00x (1.00-1.01) |
| Compression, level 9 | 1.20x (1.15-1.29) | 1.12x (1.07-1.15) | 1.00x (1.00-1.01) |
| Compression, level 19 | 1.40x (1.24-1.71) | 1.13x (1.05-1.24) | 0.999x (0.99-1.00) |
| Decompression, level 1 frames | 1.10x (1.04-1.25) | 1.08x (1.01-1.15) | 1.02x (1.00-1.06) |
| Decompression, level 3 frames | 1.08x (1.05-1.17) | 1.05x (0.99-1.12) | 1.02x (1.00-1.03) |
| Decompression, level 9 frames | 1.08x (1.06-1.13) | 1.06x (0.99-1.11) | 1.01x (1.00-1.03) |
| Decompression, level 19 frames | 1.07x (1.04-1.12) | 1.07x (1.01-1.12) | 1.01x (1.00-1.06) |

The same as speeds, in MiB/s (geometric mean of the per-file figures below),
and the compression ratio of the whole corpus (its size divided by the sum of
the compressed sizes):

| | zstd-native | libzstd 1.6.0 | structured-zstd 0.5.0 | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|
| Compression, level 1 | 480 | 451 | 440 | 2.894 | 2.890 |
| Compression, level 3 | 241 | 226 | 229 | 3.205 | 3.195 |
| Compression, level 9 | 73.5 | 61.3 | 65.8 | 3.587 | 3.567 |
| Compression, level 19 | 4.7 | 3.4 | 4.2 | 4.007 | 4.003 |
| Decompression, level 1 frames | 1571 | 1427 | 1457 | | |
| Decompression, level 3 frames | 1385 | 1283 | 1323 | | |
| Decompression, level 9 frames | 1501 | 1391 | 1412 | | |
| Decompression, level 19 frames | 1444 | 1346 | 1355 | | |

The ranges in brackets are the slowest and fastest file. zstd-native
compresses faster than libzstd 1.6.0 on every file and level, and faster
than structured-zstd everywhere but on x-ray at level 3, where they are
equal (1.005x by the best, 1.000x by the median; structured-zstd's output
is 2.7% larger there).

**Decompression against libzstd 1.6.0:** zstd-native decodes 7-10% faster
(1.101x, 1.079x, 1.079x and 1.073x at levels 1, 3, 9 and 19; the same
within 0.01x by the median), up from 6-8% in the 0.3.0 tables. Every file
is faster: 1.037x or more by the best of the runs (the lowest: mozilla at
level 19), 1.041x or more by the median (reymont at level 1).

**Against structured-zstd 0.5.0,** zstd-native decodes 5-8% faster
(geomean; it was 3-6% in the 0.3.0 tables). It is slower in two cells:
- sao at level 3: 0.995x (0.991x by the median);
- nci at level 9: 0.992x (0.980x by the median).

**Against zstd-native 0.3.0,** interleaved with this run: compression has
the same speed (geomean 0.996-1.005x by the median at levels 1-4, 9 and
19; no file below 0.985x). Decompression is 0.5-2.3% faster by the best,
1.1-2.3% by the median, most on x-ray, sao and osdb at level 1 (1.05-1.06x).
No file decodes slower than 0.995x.

Level 19 compression speeds have one decimal (2.3-6.4 MiB/s), so
single-file ratios there are ±2-4%.

## More levels and multithreading

Measured against C libzstd 1.6.0 only, at `c6af365`.

### Levels 1-4

One level per core, against the `zstd` crate: best of the runs, and in
brackets the median (2 rounds, 4 for cells whose copies differed by over
5%):

| File | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens | 1.04x (1.04x) | 1.03x (1.03x) | 1.04x (1.04x) | 1.03x (1.04x) |
| mozilla | 1.05x (1.05x) | 1.06x (1.06x) | 1.08x (1.08x) | 1.08x (1.08x) |
| mr | 1.07x (1.07x) | 1.07x (1.06x) | 1.07x (1.07x) | 1.06x (1.06x) |
| nci | 1.10x (1.09x) | 1.10x (1.10x) | 1.06x (1.07x) | 1.08x (1.06x) |
| ooffice | 1.06x (1.06x) | 1.06x (1.06x) | 1.09x (1.09x) | 1.09x (1.09x) |
| osdb | 1.04x (1.04x) | 1.05x (1.05x) | 1.05x (1.06x) | 1.06x (1.05x) |
| reymont | 1.03x (1.03x) | 1.03x (1.03x) | 1.04x (1.04x) | 1.03x (1.04x) |
| samba | 1.04x (1.04x) | 1.06x (1.07x) | 1.06x (1.05x) | 1.06x (1.06x) |
| sao | 1.05x (1.05x) | 1.05x (1.04x) | 1.08x (1.09x) | 1.08x (1.09x) |
| webster | 1.03x (1.03x) | 1.04x (1.04x) | 1.05x (1.05x) | 1.04x (1.04x) |
| x-ray | 1.21x (1.21x) | 1.14x (1.14x) | 1.11x (1.11x) | 1.09x (1.09x) |
| xml | 1.06x (1.07x) | 1.09x (1.09x) | 1.07x (1.06x) | 1.06x (1.06x) |
| **geometric mean** | **1.06x (1.06x)** | **1.07x (1.06x)** | **1.07x (1.07x)** | **1.06x (1.06x)** |

The slowest file is dickens at L2 (1.029x by the best, 1.028x by the
median), then webster and reymont at L1 (1.03x). zstd-native 0.3.0,
interleaved, has the same speed (geomean 0.996-1.005x by the median at each
level; the lowest file is mozilla at L2, 0.985x by the median and 0.995x by
the best).

### Levels 5-15

One level per core, all 12 files, median of the runs (3 copies of each
binary, 2 rounds, 4 for cells whose copies differed by over 5%), geomean,
zstd-native's speed divided by each implementation's:

| | `zstd` crate | libzstd, gcc -O3 | CLI clang | CLI gcc `-march=native` |
|---|---:|---:|---:|---:|
| L5 | 1.20x | 1.16x | 1.17x | 1.12x |
| L7 | 1.17x | 1.16x | 1.20x | 1.10x |
| L9 | 1.22x | 1.20x | 1.27x | 1.14x |
| L11 | 1.17x | 1.18x | 1.25x | 1.17x |
| L12 | 1.17x | 1.17x | 1.21x | 1.14x |
| L15 | 1.18x | 1.17x | 1.16x | 1.13x |

No file is below 1.03x against any build (the slowest: dickens and webster
at L5 against `-march=native`, 1.04x). By the best of the runs, zstd-native
is 1.16x faster than the `zstd` crate at L5 and L7 and 1.16-1.20x at L9-L15.

libzstd is bimodal on nci, xml and samba at levels 5-9: with the `zstd`
crate's build, nci differs by 39% between copies of the binary at L5 and
by 18% at L7. zstd-native's nci at L5 differs by 7%. Which mode a run
lands in moves the medians by a few percent, so the medians at L5-L9 differ
more from the previous tables than the best of the runs does.

The C builds, from upstream's 1.6.0 sources with gcc 11.4 and clang 14:
- **libzstd, gcc -O3:** `make libzstd.a` in `lib/`, linked into the same
  bench binary through zstd-sys's pkg-config path
  (`ZSTD_SYS_USE_PKG_CONFIG`), so it runs the same loop as the `zstd`
  crate. It is within 4% of the `zstd` crate's build (geomeans by level).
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
| L1, 4 workers | 1818 / 1607 (1.13x) | 1556 / 1464 (1.06x) |
| L1, 8 workers | 3525 / 3042 (1.16x) | 2277 / 1964 (1.16x; median 1.05x) |
| L1, 16 workers | 6558 / 5293 (1.24x) | 2376 / 1938 (1.23x) |
| L3, 4 workers | 905 / 799 (1.13x) | 809 / 728 (1.11x) |
| L3, 8 workers | 1620 / 1360 (1.19x) | 1232 / 1115 (1.11x; median 1.02x) |
| L3, 16 workers | 2321 / 1827 (1.27x) | 1653 / 1071 (1.54x; median 1.25x) |
| L9, 4 workers | 270 / 224 (1.21x) | 253 / 215 (1.17x) |
| L9, 8 workers | 407 / 318 (1.28x) | 349 / 300 (1.16x) |
| L9, 16 workers | 665 / 550 (1.21x) | 476 / 428 (1.11x) |
| L19, 8 workers | 18.4 / 14.0 (1.32x) | 18.1 / 13.9 (1.30x) |
| L19, 16 workers | 18.3 / 14.0 (1.31x; median 1.33x) | 18.6 / 13.9 (1.34x; median 1.32x) |

zstd-native's streaming at L3 varies from run to run (its copies up to 10%
apart at 16 workers), and at L1 with 8 workers, as in the previous tables;
the cells where it matters give both figures. No cell is below 1.02x, by the
best or the median. The compressed sizes were equal in every cell.

The fixes behind these are in
[#52](https://github.com/zcsizmadia/zstd-native/pull/52), with the full
1-16 worker matrix:
- **Copy aliasing:** the calling thread's input copy no longer hits
  glibc's 4K-aliasing `memcpy` path.
- **Job table:** with 8+ workers, the job table is twice libzstd's.

## Small frames, flushes, dictionaries, streaming

Against C libzstd 1.6.0 (the `zstd` crate) at `c6af365`, with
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
| dickens | 1.08x | 1.21x | 1.09x | 1.26x | 1.14x | 1.14x |
| mozilla | 1.07x | 0.90x | 1.10x | 0.92x | 1.47x | 0.84x |
| mr | 1.06x | 1.18x | 1.11x | 1.25x | 1.19x | 1.04x |
| nci | 1.09x | 1.29x | 1.10x | 1.36x | 1.63x | 1.07x |
| ooffice | 1.03x | 1.15x | 1.07x | 1.23x | 1.13x | 1.09x |
| osdb | 1.03x | 1.14x | 1.07x | 1.25x | 1.12x | 1.03x |
| reymont | 1.11x | 1.22x | 1.09x | 1.24x | 1.19x | 1.14x |
| samba | 1.08x | 1.17x | 1.09x | 1.22x | 1.46x | 1.08x |
| sao | 1.02x | 1.15x | 1.08x | 1.23x | 1.03x | 1.03x |
| webster | 1.07x | 1.21x | 1.10x | 1.26x | 1.30x | 1.15x |
| x-ray | 1.06x | 1.28x | 1.11x | 1.35x | 1.08x | 1.02x |
| xml | 1.07x | 1.23x | 1.09x | 1.30x | 1.67x | 1.10x |
| **geometric mean** | **1.06x** | **1.17x** | **1.09x** | **1.23x** | **1.27x** | **1.06x** |

No cell is below 1.00x against libzstd (the lowest: sao at L1, 1.02x).
Against structured-zstd 0.5.0, mozilla is below at every level (0.90x,
0.92x, 0.84x; its output differs).

### Streaming compression with flushes

One streaming frame (`StreamEncoder` / `ZSTD_compressStream2`) of the
whole file, with a flush after every 1, 4, 16 or 64 KiB, default window
(`profile_encode -- <file> <level> <native-flush|c-flush> 1.5 <chunk>`):

| File, flush every | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens, 1 KiB | 1.11x | 1.08x | 1.01x | 1.01x |
| dickens, 4 KiB | 1.03x | 1.06x | 1.04x | 1.06x |
| dickens, 16 KiB | 1.03x | 1.04x | 1.02x | 1.03x |
| dickens, 64 KiB | 1.02x | 1.04x | 1.01x | 1.03x |
| samba, 1 KiB | 1.21x | 1.13x | 1.09x | 1.11x |
| samba, 4 KiB | 1.05x | 1.05x | 1.05x | 1.09x |
| samba, 16 KiB | 1.05x | 1.05x | 1.06x | 1.10x |
| samba, 64 KiB | 1.03x | 1.04x | 1.04x | 1.09x |
| xml, 1 KiB | 1.30x | 1.24x | 1.21x | 1.20x |
| xml, 4 KiB | 1.06x | 1.08x | 1.08x | 1.07x |
| xml, 16 KiB | 1.07x | 1.09x | 1.09x | 1.08x |
| xml, 64 KiB | 1.06x | 1.08x | 1.08x | 1.06x |
| **geometric mean** | **1.08x** | **1.08x** | **1.06x** | **1.08x** |

No cell is below 1.00x (the lowest: dickens at L3 with a flush every 1 KiB,
1.008x).

### Dictionaries

Frames of 1, 4 or 16 KiB from up to 4 MiB of the file, each compressed
with a prepared 16 KiB dictionary (`EncoderDictionary` /
`ZSTD_createCDict`): raw content (the file's first 16 KiB) or trained
(ZDICT on 4 KiB pieces of the file's first 8 MiB)
(`ZSTD_BENCH_DICT=raw:16384|trained:16384 profile_encode -- <file> <level> <native-dict|c-dict> 1.5 <frame size>`):

| Dictionary, file, frame size | L1 | L2 | L3 | L4 | L19 |
|---|---:|---:|---:|---:|---:|
| raw, dickens, 1 KiB | 1.18x | 1.07x | 1.10x | 1.11x | 1.11x |
| raw, dickens, 4 KiB | 1.03x | 1.05x | 1.08x | 1.11x | 1.11x |
| raw, dickens, 16 KiB | 1.12x | 1.17x | 1.07x | 1.04x | 1.20x |
| raw, samba, 1 KiB | 1.20x | 1.09x | 1.11x | 1.11x | 1.25x |
| raw, samba, 4 KiB | 1.03x | 1.04x | 1.05x | 1.08x | 1.34x |
| raw, samba, 16 KiB | 1.13x | 1.14x | 1.03x | 1.02x | 1.44x |
| raw, xml, 1 KiB | 1.22x | 1.15x | 1.14x | 1.14x | 1.48x |
| raw, xml, 4 KiB | 1.01x | 1.02x | 1.01x | 1.04x | 1.68x |
| raw, xml, 16 KiB | 1.20x | 1.10x | 1.00x | 1.00x | 1.70x |
| trained, dickens, 1 KiB | 1.03x | 1.03x | 1.05x | 1.06x | 1.13x |
| trained, dickens, 4 KiB | 1.03x | 1.04x | 1.09x | 1.09x | 1.12x |
| trained, dickens, 16 KiB | 1.12x | 1.14x | 1.06x | 1.03x | 1.20x |
| trained, samba, 1 KiB | 1.05x | 1.03x | 1.04x | 1.06x | 1.32x |
| trained, samba, 4 KiB | 1.04x | 1.04x | 1.05x | 1.07x | 1.36x |
| trained, samba, 16 KiB | 1.12x | 1.16x | 1.04x | 1.03x | 1.47x |
| trained, xml, 1 KiB | 1.05x | 1.04x | 1.04x | 1.07x | 1.60x |
| trained, xml, 4 KiB | 1.03x | 1.04x | 1.02x | 1.04x | 1.63x |
| trained, xml, 16 KiB | 1.19x | 1.14x | 1.02x | 1.02x | 1.72x |
| **raw, geomean** | **1.12x** | **1.09x** | **1.07x** | **1.07x** | **1.35x** |
| **trained, geomean** | **1.07x** | **1.07x** | **1.05x** | **1.05x** | **1.38x** |

No cell is below 1.00x (the lowest: raw xml in 16 KiB frames, 1.003x at L3
and 1.005x at L4). Trained xml in 4 KiB frames at L3 and L4 was 0.92x and
0.94x in the 0.3.0 tables, and is 1.02x and 1.04x here: the dictionary's
entropy tables aren't copied for every frame anymore (since 0.4.0, see the
[changelog](CHANGELOG.md)).

### Streaming decompression

The libzstd-made frame of each file, decoded through the streaming APIs
(`profile_decode -- <file> <level> <native|c>-<mode> 1`). Geomean over the
12 files, slowest and fastest file in brackets:

| Mode | L3 frames | L19 frames |
|---|---:|---:|
| One-shot, for reference | 1.09x (1.05-1.16) | 1.08x (1.05-1.12) |
| Push (`StreamDecoder` / `ZSTD_decompressStream`), whole output | 1.08x (1.05-1.16) | 1.08x (1.06-1.12) |
| Push, 1 MiB output buffer | 1.08x (1.04-1.17) | 1.07x (1.01-1.11) |
| Push, 128 KiB output buffer | 1.08x (1.04-1.17) | 1.07x (1.02-1.11) |
| `io::Read` from a 128 KiB `BufReader`, 1 MiB reads | 1.08x (1.04-1.17) | 1.07x (1.04-1.11) |
| `io::Read`, 128 KiB reads | 1.08x (1.04-1.16) | 1.07x (1.04-1.11) |
| `read_to_end`, input in memory | 1.26x (1.11-2.47) | 2.25x (1.22-5.18) |
| `read_to_end`, through a 128 KiB `BufReader` | 1.25x (1.10-2.45) | 2.22x (1.23-5.13) |

Push into the whole output runs at one-shot speed (1378 against 1379
MiB/s geomean at L3), and `read_to_end` decodes straight into the `Vec`
([#73](https://github.com/zcsizmadia/zstd-native/pull/73)), up to 5.18x
the `zstd` crate's speed. No cell is below 1.00x, by the best or the median
(the lowest: nci at L19 pushed into a 1 MiB buffer, 1.014x).

### Dictionary decompression

4 KiB frames compressed with a 110 KiB trained dictionary, decoded by
each library with the dictionary installed in different ways
(`cold_dict -- <native|c> <level> <mode>`). Each run takes its best of 7
rounds of 2048 frames; ns per frame, median of the runs, zstd-native /
libzstd (speed ratio):

| Mode | L1 | L3 | L19 |
|---|---:|---:|---:|
| `warm`: one dictionary, installed once | 3033 / 4041 (1.33x) | 2568 / 3641 (1.42x) | 2346 / 2890 (1.23x) |
| `reinstall`: the same dictionary installed before each frame | 3040 / 4031 (1.33x) | 2567 / 3635 (1.42x) | 2357 / 2898 (1.23x) |
| `switch`: one decompressor, the next of 2048 prepared (cold) dictionaries each frame | 6943 / 21188 (3.05x) | 6323 / 21599 (3.42x) | 5313 / 19658 (3.70x) |
| `fresh`: a cold decompressor with its own cold dictionary each frame, both sides | 19833 / 26575 (1.34x) | 19280 / 26791 (1.39x) | 18555 / 24719 (1.33x) |
| `ctx`: as `fresh`, but libzstd reuses one warm `DCtx` | 19813 / 20961 (1.06x) | 19243 / 21591 (1.12x) | 18755 / 19796 (1.06x) |
| `create`: parse a cold copy of the dictionary bytes, install, decode, free (the next one may land at the same address, warm for both) | 13150 / 22987 (1.75x) | 12438 / 22808 (1.83x) | 12234 / 22019 (1.80x) |
| `create-keep`: as `create`, the previous dictionary freed after the next is parsed (every one cold) | 15329 / 24560 (1.60x) | 14523 / 24320 (1.67x) | 13809 / 23637 (1.71x) |
| `parse`: only the parse of `create` | 9388 / 18711 (1.99x) | 9319 / 18781 (2.02x) | 9325 / 19052 (2.04x) |
| `parse-warm`: `parse` from one in-cache copy of the bytes | 6745 / 7825 (1.16x) | 6907 / 7884 (1.14x) | 6699 / 7865 (1.17x) |

No mode is below 1.05x, by the best or the median. The ratios are within
4% of the 0.3.0 tables'. The asm loops behind them
([#111](https://github.com/zcsizmadia/zstd-native/issues/111)) run on AMD
only, until they're measured on Intel.

The whole Silesia corpus catenated, first 4 MiB in 4 KiB frames, each
compressed with a 110 KiB dictionary trained on them, all decoded by one
decompressor holding the dictionary (`ZSTD_BENCH_DICT=4096 profile_decode
-- cat <level> <native|c> 2`, `ZSTD_BENCH_CAT_MB=4`): 920 against 638 MiB/s
at L1 (1.44x), 971 against 662 at L3 (1.47x), 926 against 652 at L19
(1.42x).

## Per file

Best of the runs. The zstd-native 0.3.0 column in decompression is a
build of `914d33c`, run interleaved with the others.

### Compression, level 1

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 314.5 | 303.8 | 291.6 | 1.04x | 1.08x | 2.392 | 2.392 |
| mozilla | 452.6 | 431.9 | 410.5 | 1.05x | 1.10x | 2.565 | 2.554 |
| mr | 425.8 | 397.4 | 401.5 | 1.07x | 1.06x | 2.615 | 2.615 |
| nci | 940.6 | 858.2 | 798.6 | 1.10x | 1.18x | 11.779 | 11.779 |
| ooffice | 392.0 | 370.2 | 375.9 | 1.06x | 1.04x | 1.712 | 1.712 |
| osdb | 458.6 | 439.7 | 435.9 | 1.04x | 1.05x | 2.704 | 2.704 |
| reymont | 314.6 | 304.9 | 285.6 | 1.03x | 1.10x | 3.084 | 3.084 |
| samba | 532.7 | 512.7 | 494.8 | 1.04x | 1.08x | 3.937 | 3.916 |
| sao | 376.3 | 358.5 | 373.9 | 1.05x | 1.01x | 1.160 | 1.160 |
| webster | 355.1 | 344.9 | 328.0 | 1.03x | 1.08x | 3.035 | 3.035 |
| x-ray | 852.3 | 702.0 | 722.4 | 1.21x | 1.18x | 1.251 | 1.251 |
| xml | 761.7 | 716.5 | 674.1 | 1.06x | 1.13x | 7.710 | 7.688 |
| **geometric mean** | | | | **1.06x** | **1.09x** | | |

### Compression, level 3

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 164.9 | 159.2 | 157.7 | 1.04x | 1.05x | 2.782 | 2.785 |
| mozilla | 251.6 | 232.0 | 232.0 | 1.08x | 1.08x | 2.810 | 2.808 |
| mr | 201.3 | 188.3 | 193.2 | 1.07x | 1.04x | 2.811 | 2.784 |
| nci | 706.1 | 664.1 | 608.4 | 1.06x | 1.16x | 11.840 | 11.844 |
| ooffice | 180.2 | 165.1 | 171.3 | 1.09x | 1.05x | 1.968 | 1.968 |
| osdb | 244.9 | 232.5 | 241.1 | 1.05x | 1.02x | 2.880 | 2.881 |
| reymont | 214.6 | 206.3 | 203.7 | 1.04x | 1.05x | 3.420 | 3.420 |
| samba | 336.2 | 318.0 | 324.7 | 1.06x | 1.04x | 4.360 | 4.359 |
| sao | 139.8 | 128.9 | 138.7 | 1.08x | 1.01x | 1.312 | 1.311 |
| webster | 200.9 | 192.0 | 193.1 | 1.05x | 1.04x | 3.427 | 3.430 |
| x-ray | 135.9 | 122.6 | 135.2 | 1.11x | 1.01x | 1.393 | 1.357 |
| xml | 539.2 | 506.0 | 480.7 | 1.07x | 1.12x | 8.414 | 8.407 |
| **geometric mean** | | | | **1.07x** | **1.05x** | | |

### Compression, level 9

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 49.2 | 42.5 | 42.7 | 1.16x | 1.15x | 3.105 | 3.088 |
| mozilla | 77.7 | 64.8 | 69.6 | 1.20x | 1.12x | 3.073 | 3.054 |
| mr | 60.8 | 52.8 | 54.3 | 1.15x | 1.12x | 3.006 | 2.987 |
| nci | 135.4 | 112.1 | 119.2 | 1.21x | 1.14x | 14.935 | 14.970 |
| ooffice | 63.7 | 52.3 | 58.2 | 1.22x | 1.09x | 2.155 | 2.139 |
| osdb | 76.5 | 63.4 | 69.0 | 1.21x | 1.11x | 3.017 | 3.011 |
| reymont | 56.8 | 49.4 | 49.2 | 1.15x | 1.15x | 3.967 | 3.952 |
| samba | 97.2 | 80.6 | 86.8 | 1.21x | 1.12x | 4.967 | 4.931 |
| sao | 62.7 | 48.8 | 56.6 | 1.29x | 1.11x | 1.390 | 1.393 |
| webster | 60.6 | 52.1 | 54.0 | 1.16x | 1.12x | 4.041 | 4.014 |
| x-ray | 60.5 | 47.7 | 56.8 | 1.27x | 1.07x | 1.581 | 1.559 |
| xml | 127.1 | 107.1 | 115.5 | 1.19x | 1.10x | 10.340 | 10.342 |
| **geometric mean** | | | | **1.20x** | **1.12x** | | |

### Compression, level 19

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 3.2 | 2.6 | 2.8 | 1.24x | 1.14x | 3.576 | 3.576 |
| mozilla | 5.2 | 3.7 | 4.6 | 1.42x | 1.11x | 3.400 | 3.392 |
| mr | 5.3 | 4.2 | 4.7 | 1.27x | 1.12x | 3.209 | 3.209 |
| nci | 3.8 | 2.3 | 3.6 | 1.66x | 1.05x | 20.152 | 20.134 |
| ooffice | 6.3 | 4.7 | 5.3 | 1.35x | 1.19x | 2.371 | 2.371 |
| osdb | 4.9 | 3.3 | 4.2 | 1.47x | 1.17x | 3.253 | 3.253 |
| reymont | 3.4 | 2.7 | 3.0 | 1.26x | 1.11x | 4.915 | 4.915 |
| samba | 5.3 | 3.6 | 4.9 | 1.45x | 1.08x | 5.543 | 5.533 |
| sao | 6.2 | 4.7 | 5.2 | 1.32x | 1.19x | 1.450 | 1.450 |
| webster | 3.2 | 2.4 | 2.9 | 1.31x | 1.12x | 4.777 | 4.775 |
| x-ray | 6.4 | 4.3 | 5.1 | 1.46x | 1.24x | 1.652 | 1.652 |
| xml | 5.6 | 3.3 | 5.1 | 1.71x | 1.09x | 11.801 | 11.803 |
| **geometric mean** | | | | **1.40x** | **1.13x** | | |

### Decompression, level 1

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.3.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.3.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1400 | 1339 | 1398 | 1218 | 1.046x | 1.001x | 1.15x |
| mozilla | 1265 | 1176 | 1239 | 1245 | 1.076x | 1.021x | 1.02x |
| mr | 1508 | 1421 | 1506 | 1371 | 1.061x | 1.001x | 1.10x |
| nci | 2499 | 2364 | 2500 | 2453 | 1.057x | 1.000x | 1.02x |
| ooffice | 1101 | 1004 | 1061 | 1058 | 1.097x | 1.038x | 1.04x |
| osdb | 1737 | 1493 | 1661 | 1561 | 1.163x | 1.046x | 1.11x |
| reymont | 1457 | 1403 | 1455 | 1352 | 1.038x | 1.001x | 1.08x |
| samba | 2016 | 1860 | 1989 | 1870 | 1.084x | 1.014x | 1.08x |
| sao | 1151 | 1005 | 1094 | 1143 | 1.145x | 1.052x | 1.01x |
| webster | 1542 | 1411 | 1538 | 1353 | 1.093x | 1.003x | 1.14x |
| x-ray | 1328 | 1059 | 1256 | 1190 | 1.254x | 1.057x | 1.12x |
| xml | 2565 | 2303 | 2468 | 2338 | 1.114x | 1.039x | 1.10x |
| **geometric mean** | | | | | **1.101x** | **1.023x** | **1.08x** |

### Decompression, level 3

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.3.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.3.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1142 | 1086 | 1141 | 1067 | 1.052x | 1.001x | 1.07x |
| mozilla | 1190 | 1118 | 1171 | 1155 | 1.064x | 1.016x | 1.03x |
| mr | 1301 | 1224 | 1285 | 1214 | 1.063x | 1.012x | 1.07x |
| nci | 2443 | 2288 | 2403 | 2410 | 1.068x | 1.017x | 1.01x |
| ooffice | 1004 | 933 | 985 | 976 | 1.076x | 1.019x | 1.03x |
| osdb | 1716 | 1512 | 1682 | 1526 | 1.135x | 1.020x | 1.12x |
| reymont | 1316 | 1250 | 1310 | 1236 | 1.053x | 1.005x | 1.06x |
| samba | 1880 | 1778 | 1880 | 1800 | 1.057x | 1.000x | 1.04x |
| sao | 908 | 827 | 879 | 913 | 1.098x | 1.033x | 0.99x |
| webster | 1276 | 1210 | 1275 | 1205 | 1.055x | 1.001x | 1.06x |
| x-ray | 960 | 822 | 931 | 934 | 1.168x | 1.031x | 1.03x |
| xml | 2423 | 2265 | 2405 | 2341 | 1.070x | 1.007x | 1.04x |
| **geometric mean** | | | | | **1.079x** | **1.014x** | **1.05x** |

### Decompression, level 9

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.3.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.3.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1263 | 1196 | 1259 | 1159 | 1.056x | 1.003x | 1.09x |
| mozilla | 1165 | 1102 | 1151 | 1128 | 1.057x | 1.012x | 1.03x |
| mr | 1297 | 1208 | 1289 | 1170 | 1.074x | 1.006x | 1.11x |
| nci | 3248 | 3035 | 3141 | 3273 | 1.070x | 1.034x | 0.99x |
| ooffice | 994 | 927 | 979 | 942 | 1.072x | 1.015x | 1.06x |
| osdb | 1722 | 1528 | 1701 | 1564 | 1.127x | 1.012x | 1.10x |
| reymont | 1560 | 1451 | 1557 | 1443 | 1.075x | 1.002x | 1.08x |
| samba | 2079 | 1941 | 2063 | 1966 | 1.071x | 1.008x | 1.06x |
| sao | 1061 | 959 | 1033 | 1030 | 1.106x | 1.027x | 1.03x |
| webster | 1483 | 1379 | 1485 | 1391 | 1.075x | 0.999x | 1.07x |
| x-ray | 786 | 719 | 777 | 713 | 1.093x | 1.012x | 1.10x |
| xml | 3063 | 2855 | 3033 | 2935 | 1.073x | 1.010x | 1.04x |
| **geometric mean** | | | | | **1.079x** | **1.012x** | **1.06x** |

### Decompression, level 19

| File | zstd-native | libzstd 1.6.0 | zstd-native 0.3.0 | structured-zstd | vs libzstd 1.6.0 | vs zstd-native 0.3.0 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1309 | 1244 | 1312 | 1193 | 1.052x | 0.998x | 1.10x |
| mozilla | 949 | 915 | 940 | 932 | 1.037x | 1.010x | 1.02x |
| mr | 1243 | 1162 | 1236 | 1110 | 1.070x | 1.006x | 1.12x |
| nci | 3604 | 3444 | 3612 | 3552 | 1.046x | 0.998x | 1.01x |
| ooffice | 794 | 750 | 788 | 776 | 1.059x | 1.008x | 1.02x |
| osdb | 1683 | 1503 | 1664 | 1555 | 1.120x | 1.011x | 1.08x |
| reymont | 1680 | 1508 | 1689 | 1529 | 1.114x | 0.995x | 1.10x |
| samba | 1965 | 1820 | 1956 | 1847 | 1.080x | 1.005x | 1.06x |
| sao | 968 | 898 | 957 | 896 | 1.078x | 1.011x | 1.08x |
| webster | 1521 | 1416 | 1518 | 1437 | 1.074x | 1.002x | 1.06x |
| x-ray | 706 | 658 | 705 | 661 | 1.073x | 1.001x | 1.07x |
| xml | 3213 | 2999 | 3175 | 3015 | 1.071x | 1.012x | 1.07x |
| **geometric mean** | | | | | **1.073x** | **1.005x** | **1.07x** |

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
