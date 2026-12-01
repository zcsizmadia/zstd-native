# Benchmarks

zstd-native 0.2.0 (main `2c633cf`) against C libzstd 1.6.0 and
[structured-zstd](https://crates.io/crates/structured-zstd) 0.4.3, the
fastest other pure-Rust zstd crate. [ruzstd](https://crates.io/crates/ruzstd)
decompresses 3-7x slower than zstd-native, so it isn't in the tables.
Other levels and multithreading, measured against C only, are in
[More levels and multithreading](#more-levels-and-multithreading); small
frames, flushes, dictionaries and streaming decompression are in
[Small frames, flushes, dictionaries, streaming](#small-frames-flushes-dictionaries-streaming).
The previous tables, against libzstd 1.5.7, are in this file's history
([#91](https://github.com/zcsizmadia/zstd-native/pull/91)).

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
  fell on different sides of 1.00x, got 2 more rounds (12 runs). Those
  rounds ran after all the tables, in the same lanes, because the step
  that picks the cells failed during the run.
- **One table per socket:** two tables ran at a time, with nothing else
  running: the compression tables and the flushes on CPU 8 (socket 0),
  the decompression tables and the other small-frame tables on CPU 40
  (socket 1), each with its memory on its own node (`numactl --membind`).
  Before the run, sao, osdb, nci and samba at levels 2 and 3 (both
  libraries, 3 copies, 3 rounds) ran alone on CPU 8, alone on CPU 40, on
  both at once, and alone on CPU 8 again. The cells run in parallel were
  within 0.5% of the same cells run alone (geomean 1.000-1.001), the same
  spread as the repeat alone (0.997-1.006).
- **Against the previous release:** a build of `b1d2930` (the code of
  zstd-native 0.1.2, whose `zstd` crate has libzstd 1.5.7) ran
  interleaved in the same rounds: zstd-native 0.1.2 at compression
  levels 1-4, and both zstd-native 0.1.2 and libzstd 1.5.7 in
  decompression.
- **Why three copies:** speed can move several percent with where the
  binary's data and stack land in memory (see
  [#34](https://github.com/zcsizmadia/zstd-native/issues/34)). Both
  libraries are bimodal on some cells: x-ray decoded at level 1 by
  zstd-native, webster at level 3 by both, and libzstd's compression of
  nci and xml at levels 5-9, where one copy of the binary is 10-30%
  slower than the others with the same instruction count. The best of
  the runs takes that noise out of the comparison; where the median
  differs, the text gives both.
- **Reproduce:**
  `cargo run --release -p zstd-bench --example profile_encode -- <file> <level> <native|c|structured> <seconds>`
  (and `profile_decode`), with `ZSTD_BENCH_CORPUS=<silesia dir>`.

Speeds are MiB/s of uncompressed data. Above 1.00x, zstd-native is faster.
**zstd-native's output is byte-identical to libzstd 1.6.0's**, so their
ratios are the same; the compressed sizes were checked equal in every
compression cell of this file. structured-zstd's output differs from
libzstd's, and its ratios differ by up to 2.6% (x-ray at level 3), in
either direction.

## Summary (geometric mean over the 12 files)

| | vs libzstd 1.6.0 | vs structured-zstd 0.4.3 |
|---|---:|---:|
| Compression, level 1 | 1.09x (1.06-1.20) | 1.10x (1.01-1.18) |
| Compression, level 3 | 1.06x (1.02-1.10) | 1.05x (1.00-1.16) |
| Compression, level 9 | 1.20x (1.15-1.28) | 1.14x (1.10-1.18) |
| Compression, level 19 | 1.40x (1.23-1.70) | 1.14x (1.06-1.26) |
| Decompression, level 1 frames | 1.02x (1.00-1.06) | 1.07x (0.94-1.20) |
| Decompression, level 3 frames | 1.01x (0.99-1.04) | 1.06x (0.97-1.17) |
| Decompression, level 9 frames | 1.01x (0.97-1.03) | 1.08x (0.99-1.13) |
| Decompression, level 19 frames | 1.02x (0.99-1.04) | 1.08x (1.02-1.13) |

The ranges in brackets are the slowest and fastest file. zstd-native
compresses faster than libzstd 1.6.0 and structured-zstd on every file
and level.

**Decompression against libzstd 1.6.0** is close. libzstd 1.6.0 decodes
7-11% faster than 1.5.7 (geomean by the median, interleaved with this
run: 1.07x at level 1, 1.11x at levels 3-19;
[meta/zstd#4771](https://github.com/meta/zstd/pull/4771)), and
zstd-native's own speed is unchanged since 0.1.2, so its lead went from
1.08-1.12x to 1.01-1.02x. Below 1.00x by the best of the runs: xml at
levels 3, 9 and 19 (0.990x, 0.997x, 0.995x), osdb and reymont at level 1
(0.999x, 0.998x), and mozilla at level 9 (0.968x, but 1.020x by the
median: libzstd's best run there is 6% above its others). By the median
also: webster at level 3 (0.940x; both libraries bimodal, 1.010x by the
best), x-ray at level 1 (0.989x; zstd-native bimodal, 1.061x by the best)
and nci at level 9 (0.995x). [#111](https://github.com/zcsizmadia/zstd-native/issues/111)
tracks the remaining gap.

**Against structured-zstd 0.4.3,** much faster than the 0.2.6 of the
previous tables (level 3 compression: 1.05x, was 1.37x), zstd-native is
slower at decoding sao at levels 1-9 (0.94x, 0.97x, 0.99x) and x-ray at
levels 1 and 3 (0.96x, 0.99x). x-ray at level 3 compresses at the same
speed (0.996x by the best, 0.999x by the median; their outputs differ).

**Against zstd-native 0.1.2,** interleaved with this run, speed is the
same: compression at levels 1-4 1.00x (every file 0.99-1.03x),
decompression 1.00x at every level (every file 0.98-1.06x apart from the
bimodal x-ray at level 1; the 1.06x is mr at level 1, from
[#113](https://github.com/zcsizmadia/zstd-native/pull/113)). Against
libzstd 1.5.7, zstd-native now decompresses 1.09x faster at level 1 and
1.13x at levels 3-19.

Level 19 compression speeds have one decimal (2.3-6.4 MiB/s), so
single-file ratios there are ±2-4%.

## More levels and multithreading

Measured against C libzstd 1.6.0 only, at main `2c633cf`.

### Levels 1-4

One level per core, against the `zstd` crate: best of the runs, and in
brackets the median (2 rounds, 4 for cells whose copies differed by over
5%):

| File | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens | 1.08x (1.08x) | 1.04x (1.04x) | 1.04x (1.04x) | 1.03x (1.04x) |
| mozilla | 1.07x (1.07x) | 1.06x (1.08x) | 1.05x (1.07x) | 1.06x (1.07x) |
| mr | 1.08x (1.08x) | 1.08x (1.07x) | 1.07x (1.07x) | 1.06x (1.06x) |
| nci | 1.11x (1.11x) | 1.10x (1.10x) | 1.06x (1.06x) | 1.06x (1.07x) |
| ooffice | 1.07x (1.07x) | 1.07x (1.07x) | 1.08x (1.09x) | 1.08x (1.09x) |
| osdb | 1.06x (1.07x) | 1.07x (1.07x) | 1.06x (1.06x) | 1.07x (1.07x) |
| reymont | 1.06x (1.06x) | 1.03x (1.03x) | 1.04x (1.04x) | 1.04x (1.04x) |
| samba | 1.07x (1.07x) | 1.07x (1.07x) | 1.05x (1.05x) | 1.05x (1.05x) |
| sao | 1.07x (1.07x) | 1.06x (1.06x) | 1.09x (1.09x) | 1.08x (1.08x) |
| webster | 1.06x (1.06x) | 1.05x (1.04x) | 1.02x (1.05x) | 1.03x (1.04x) |
| x-ray | 1.20x (1.20x) | 1.14x (1.13x) | 1.10x (1.10x) | 1.09x (1.10x) |
| xml | 1.09x (1.09x) | 1.09x (1.09x) | 1.05x (1.06x) | 1.06x (1.05x) |
| **geometric mean** | **1.09x (1.09x)** | **1.07x (1.07x)** | **1.06x (1.06x)** | **1.06x (1.06x)** |

No file is below 1.00x; the slowest is webster at L3 (1.02x by the best
run, 1.05x by the median). zstd-native 0.1.2, interleaved, has the same
speed (geomean 1.00x by the median at each level).

### Levels 5-15

One level per core, all 12 files, median of the runs (3 copies of each
binary, 2 rounds, 4 for cells whose copies differed by over 5%), geomean,
zstd-native's speed divided by each implementation's:

| | `zstd` crate | libzstd, gcc -O3 | CLI clang | CLI gcc `-march=native` |
|---|---:|---:|---:|---:|
| L5 | 1.18x | 1.14x | 1.14x | 1.12x |
| L7 | 1.15x | 1.13x | 1.16x | 1.08x |
| L9 | 1.21x | 1.18x | 1.22x | 1.13x |
| L11 | 1.17x | 1.17x | 1.25x | 1.17x |
| L12 | 1.17x | 1.16x | 1.21x | 1.14x |
| L15 | 1.15x | 1.16x | 1.16x | 1.13x |

No file is below 1.03x against any build (the slowest: mr at L7 against
`-march=native`, 1.035x). By the best of the runs, zstd-native is
1.14-1.16x faster than the `zstd` crate at L5 and L7 and 1.15-1.20x at
L9-L15.

libzstd is bimodal on nci and xml at levels 5-9: with the `zstd` crate's
build, nci at L5 differs by 32% between copies of the binary and at L7 by
21%; the clang CLI by up to 45%. Which mode a run lands in moves the
medians by a few percent.

The C builds, from upstream's 1.6.0 sources with gcc 11.4 and clang 14:
- **libzstd, gcc -O3:** `make libzstd.a` in `lib/`, linked into the same
  bench binary through zstd-sys's pkg-config path
  (`ZSTD_SYS_USE_PKG_CONFIG`), so it runs the same loop as the `zstd`
  crate. It is within 3% of the `zstd` crate's build, faster at L5-L9.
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
cells whose copies differed by over 5%), at least 3 s a run (8 s at
L19), MiB/s, best of the runs. Each cell is zstd-native / libzstd
(ratio; by the median of the runs where it differs by more than 0.02x):

| | One-shot | Streaming (128 KB writes) |
|---|---|---|
| L1, 4 workers | 1822 / 1572 (1.16x) | 1608 / 1438 (1.12x; median 1.09x) |
| L1, 8 workers | 3525 / 2969 (1.19x) | 2435 / 2015 (1.21x; median 1.01x) |
| L1, 16 workers | 6574 / 5169 (1.27x) | 2460 / 2002 (1.23x) |
| L3, 4 workers | 905 / 797 (1.14x) | 798 / 726 (1.10x) |
| L3, 8 workers | 1621 / 1350 (1.20x) | 1266 / 1113 (1.14x; median 1.04x) |
| L3, 16 workers | 2331 / 1838 (1.27x) | 1674 / 1090 (1.54x; median 1.30x) |
| L9, 4 workers | 269 / 227 (1.19x) | 254 / 218 (1.17x) |
| L9, 8 workers | 406 / 321 (1.26x) | 354 / 304 (1.17x) |
| L9, 16 workers | 671 / 550 (1.22x) | 485 / 442 (1.10x) |
| L19, 8 workers | 18.4 / 14.0 (1.32x) | 18.3 / 13.9 (1.32x) |
| L19, 16 workers | 18.4 / 14.0 (1.31x) | 18.4 / 13.9 (1.32x) |

zstd-native's streaming at L1 and L3 with 8-16 workers varies by 7-15%
between copies of the binary, libzstd's by under 1%, as in the previous
tables; those cells give both figures. The lowest, L1 with 8 workers
streaming, is 1.01x by the median. The compressed sizes were equal in
every cell.

No cell is below 1.00x. The fixes behind these are in
[#52](https://github.com/zcsizmadia/zstd-native/pull/52), with the full
1-16 worker matrix:
- **Copy aliasing:** the calling thread's input copy no longer hits
  glibc's 4K-aliasing `memcpy` path.
- **Job table:** with 8+ workers, the job table is twice libzstd's.

## Small frames, flushes, dictionaries, streaming

Against C libzstd 1.6.0 (the `zstd` crate) at main `2c633cf`, with
structured-zstd where it has the same API. Median of the runs: 3 copies
of the binary, 2 rounds (2 more for cells whose copies differed by over
5%, or whose best and median fell on different sides of 1.00x), all runs
of one table on one core (the 4 KiB frames, flushes and dictionary
compression at levels 1, 2 and 19 on CPU 8, the rest on CPU 40) in random
order, at least 1.5 s each (1 s for decompression). zstd-native /
libzstd; above 1.00x, zstd-native is faster. The compressed sizes were
equal in every cell.

### 4 KiB frames

The first 1 MiB of each file, compressed in independent 4 KiB frames with
a reused context
(`profile_encode -- <file> <level> <native|c|structured> 1.5 4096`):

| File | L1 vs libzstd | L1 vs structured | L3 vs libzstd | L3 vs structured | L19 vs libzstd | L19 vs structured |
|---|---:|---:|---:|---:|---:|---:|
| dickens | 1.07x | 1.21x | 1.08x | 1.27x | 1.14x | 1.13x |
| mozilla | 1.03x | 0.89x | 1.06x | 0.93x | 1.42x | 0.82x |
| mr | 1.05x | 1.19x | 1.09x | 1.27x | 1.19x | 1.04x |
| nci | 1.06x | 1.27x | 1.07x | 1.37x | 1.56x | 1.03x |
| ooffice | 1.02x | 1.16x | 1.06x | 1.26x | 1.13x | 1.09x |
| osdb | 1.03x | 1.15x | 1.07x | 1.28x | 1.12x | 1.02x |
| reymont | 1.09x | 1.22x | 1.08x | 1.27x | 1.18x | 1.12x |
| samba | 1.04x | 1.16x | 1.06x | 1.23x | 1.42x | 1.05x |
| sao | 1.01x | 1.14x | 1.07x | 1.26x | 1.03x | 1.03x |
| webster | 1.05x | 1.20x | 1.08x | 1.28x | 1.27x | 1.13x |
| x-ray | 1.01x | 1.25x | 1.10x | 1.37x | 1.09x | 1.03x |
| xml | 1.04x | 1.23x | 1.06x | 1.31x | 1.60x | 1.05x |
| **geometric mean** | **1.04x** | **1.17x** | **1.07x** | **1.25x** | **1.25x** | **1.04x** |

No cell is below 1.00x against libzstd. Against structured-zstd 0.4.3,
mozilla is below at every level (0.89x, 0.93x, 0.82x; its output
differs).

### Streaming compression with flushes

One streaming frame (`StreamEncoder` / `ZSTD_compressStream2`) of the
whole file, with a flush after every 1, 4, 16 or 64 KiB, default window
(`profile_encode -- <file> <level> <native-flush|c-flush> 1.5 <chunk>`):

| File, flush every | L1 | L2 | L3 | L4 |
|---|---:|---:|---:|---:|
| dickens, 1 KiB | 1.03x | 1.05x | 1.02x | 1.03x |
| dickens, 4 KiB | 1.01x | 1.06x | 1.03x | 1.06x |
| dickens, 16 KiB | 1.02x | 1.05x | 1.02x | 1.04x |
| dickens, 64 KiB | 1.02x | 1.05x | 1.01x | 1.03x |
| samba, 1 KiB | 1.08x | 1.04x | 1.02x | 1.05x |
| samba, 4 KiB | 1.02x | 1.04x | 1.04x | 1.08x |
| samba, 16 KiB | 1.04x | 1.05x | 1.05x | 1.10x |
| samba, 64 KiB | 1.03x | 1.05x | 1.04x | 1.10x |
| xml, 1 KiB | 1.09x | 1.07x | 1.06x | 1.05x |
| xml, 4 KiB | 1.04x | 1.05x | 1.06x | 1.05x |
| xml, 16 KiB | 1.06x | 1.09x | 1.08x | 1.07x |
| xml, 64 KiB | 1.06x | 1.08x | 1.08x | 1.07x |
| **geometric mean** | **1.04x** | **1.06x** | **1.04x** | **1.06x** |

No cell is below 1.00x.

### Dictionaries

Frames of 1, 4 or 16 KiB from up to 4 MiB of the file, each compressed
with a prepared 16 KiB dictionary (`EncoderDictionary` /
`ZSTD_createCDict`): raw content (the file's first 16 KiB) or trained
(ZDICT on 4 KiB pieces of the file's first 8 MiB)
(`ZSTD_BENCH_DICT=raw:16384|trained:16384 profile_encode -- <file> <level> <native-dict|c-dict> 1.5 <frame size>`):

| Dictionary, file, frame size | L1 | L2 | L3 | L4 | L19 |
|---|---:|---:|---:|---:|---:|
| raw, dickens, 1 KiB | 1.07x | 1.03x | 1.06x | 1.06x | 1.11x |
| raw, dickens, 4 KiB | 1.03x | 1.03x | 1.07x | 1.08x | 1.11x |
| raw, dickens, 16 KiB | 1.10x | 1.14x | 1.07x | 1.02x | 1.18x |
| raw, samba, 1 KiB | 1.06x | 1.02x | 1.04x | 1.06x | 1.25x |
| raw, samba, 4 KiB | 1.00x | 1.02x | 1.04x | 1.04x | 1.34x |
| raw, samba, 16 KiB | 1.12x | 1.12x | 1.03x | 1.02x | 1.44x |
| raw, xml, 1 KiB | 1.07x | 1.04x | 1.05x | 1.05x | 1.47x |
| raw, xml, 4 KiB | 0.99x | 1.00x | 0.98x | 1.00x | 1.67x |
| raw, xml, 16 KiB | 1.15x | 1.03x | 0.99x | 0.99x | 1.70x |
| trained, dickens, 1 KiB | 1.03x | 1.03x | 1.06x | 1.06x | 1.13x |
| trained, dickens, 4 KiB | 1.05x | 1.05x | 1.08x | 1.08x | 1.12x |
| trained, dickens, 16 KiB | 1.09x | 1.12x | 1.06x | 1.02x | 1.19x |
| trained, samba, 1 KiB | 1.04x | 1.02x | 1.03x | 1.05x | 1.31x |
| trained, samba, 4 KiB | 1.04x | 1.04x | 1.04x | 1.05x | 1.36x |
| trained, samba, 16 KiB | 1.10x | 1.12x | 1.03x | 1.02x | 1.46x |
| trained, xml, 1 KiB | 1.04x | 1.03x | 1.04x | 1.06x | 1.61x |
| trained, xml, 4 KiB | 1.02x | 1.03x | 1.03x | 1.04x | 1.63x |
| trained, xml, 16 KiB | 1.14x | 1.07x | 1.02x | 1.00x | 1.72x |
| **raw, geomean** | **1.06x** | **1.05x** | **1.04x** | **1.04x** | **1.35x** |
| **trained, geomean** | **1.06x** | **1.06x** | **1.04x** | **1.04x** | **1.38x** |

Below 1.00x, the same cells as against 1.5.7: raw xml in 4 KiB frames at
L1 and L3 (0.987x and 0.984x) and in 16 KiB frames at L3 and L4 (0.995x
and 0.989x).

### Streaming decompression

The libzstd-made frame of each file, decoded through the streaming APIs
(`profile_decode -- <file> <level> <native|c>-<mode> 1`). Geomean over the
12 files, slowest and fastest file in brackets:

| Mode | L3 frames | L19 frames |
|---|---:|---:|
| One-shot, for reference | 1.01x (0.94-1.04) | 1.02x (1.00-1.05) |
| Push (`StreamDecoder` / `ZSTD_decompressStream`), whole output | 1.01x (0.98-1.03) | 1.02x (0.97-1.04) |
| Push, 1 MiB output buffer | 1.03x (0.99-1.13) | 1.02x (0.99-1.04) |
| Push, 128 KiB output buffer | 1.03x (0.99-1.14) | 1.02x (0.99-1.04) |
| `io::Read` from a 128 KiB `BufReader`, 1 MiB reads | 1.02x (0.99-1.04) | 1.02x (0.99-1.03) |
| `io::Read`, 128 KiB reads | 1.02x (1.00-1.05) | 1.02x (1.00-1.03) |
| `read_to_end`, input in memory | 1.19x (1.05-2.32) | 2.10x (1.12-4.75) |
| `read_to_end`, through a 128 KiB `BufReader` | 1.18x (1.06-2.30) | 2.10x (1.11-4.74) |

Push into the whole output runs at one-shot speed (1288 against 1284
MiB/s geomean at L3), and `read_to_end` decodes straight into the `Vec`
([#73](https://github.com/zcsizmadia/zstd-native/pull/73)), up to 4.7x
the `zstd` crate's speed. As in one-shot decoding, xml and nci are
0.99-1.00x in most modes (within 1.2%); by the median, webster at L3
(one-shot 0.94x, push 0.98x) and nci at L19 pushed into the whole output
(0.97x) are lower, both cells with copies 7-9% apart (1.01x by the best
run).

### Dictionary decompression

4 KiB frames compressed with a 110 KiB trained dictionary, decoded by
each library with the dictionary installed in different ways
(`cold_dict -- <native|c> <level> <mode>`). Each run takes its best of 7
rounds of 2048 frames; ns per frame, median of the runs, zstd-native /
libzstd (speed ratio):

| Mode | L1 | L3 | L19 |
|---|---:|---:|---:|
| `warm`: one dictionary, installed once | 4103 / 4031 (0.98x) | 3632 / 3660 (1.01x) | 3128 / 2924 (0.93x) |
| `reinstall`: the same dictionary installed before each frame | 4112 / 4010 (0.98x) | 3636 / 3659 (1.01x) | 3139 / 2896 (0.92x) |
| `switch`: one decompressor, the next of 2048 prepared (cold) dictionaries each frame | 15635 / 20223 (1.29x) | 15143 / 21137 (1.40x) | 14014 / 18817 (1.34x) |
| `fresh`: a cold decompressor with its own cold dictionary each frame, both sides | 18754 / 25154 (1.34x) | 17975 / 25450 (1.42x) | 17324 / 23122 (1.33x) |
| `ctx`: as `fresh`, but libzstd reuses one warm `DCtx` | 18547 / 20018 (1.08x) | 18057 / 20319 (1.13x) | 17343 / 18835 (1.09x) |
| `create`: parse a cold copy of the dictionary bytes, install, decode, free (the next one may land at the same address, warm for both) | 23132 / 22751 (0.98x) | 22585 / 22114 (0.98x) | 22021 / 21277 (0.97x) |
| `create-keep`: as `create`, the previous dictionary freed after the next is parsed (every one cold) | 24217 / 24511 (1.01x) | 23578 / 23766 (1.01x) | 22459 / 22679 (1.01x) |
| `parse`: only the parse of `create` | 18210 / 18775 (1.03x) | 17807 / 18341 (1.03x) | 18185 / 18265 (1.00x) |
| `parse-warm`: `parse` from one in-cache copy of the bytes | 7433 / 7925 (1.07x) | 7815 / 7990 (1.02x) | 7519 / 7820 (1.04x) |

libzstd 1.6.0 is faster than 1.5.7 here too: with one dictionary
installed (`warm`, `reinstall`), zstd-native went from 1.06x, 1.08x and
1.00x to 0.98x, 1.01x and 0.92-0.93x at L1, L3 and L19; zstd-native's
own times are within 1% of the previous tables. Below 1.00x are those
`warm` and `reinstall` cells and `create` (0.97-0.98x). Switching
dictionaries or starting a new decompressor is still 1.29-1.42x.

The whole Silesia corpus catenated, first 4 MiB in 4 KiB frames, each
compressed with a 110 KiB dictionary trained on them, all decoded by one
decompressor holding the dictionary (`ZSTD_BENCH_DICT=4096 profile_decode
-- cat <level> <native|c> 2`, `ZSTD_BENCH_CAT_MB=4`): 708 against 638 MiB/s
at L1 (1.11x), 740 against 661 at L3 (1.12x), 697 against 652 at L19
(1.07x).

## Per file

Best of the runs. The libzstd 1.5.7 column in decompression is the
`zstd` crate of zstd-native 0.1.2, run interleaved with the others.

### Compression, level 1

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 316.4 | 292.8 | 291.3 | 1.08x | 1.09x | 2.392 | 2.392 |
| mozilla | 459.1 | 428.8 | 413.4 | 1.07x | 1.11x | 2.565 | 2.555 |
| mr | 426.1 | 394.5 | 397.4 | 1.08x | 1.07x | 2.615 | 2.615 |
| nci | 942.9 | 847.4 | 797.7 | 1.11x | 1.18x | 11.779 | 11.779 |
| ooffice | 393.6 | 366.4 | 375.8 | 1.07x | 1.05x | 1.712 | 1.712 |
| osdb | 460.5 | 433.3 | 435.1 | 1.06x | 1.06x | 2.704 | 2.704 |
| reymont | 316.6 | 297.5 | 284.2 | 1.06x | 1.11x | 3.084 | 3.084 |
| samba | 536.2 | 501.7 | 495.8 | 1.07x | 1.08x | 3.937 | 3.917 |
| sao | 378.2 | 353.9 | 375.1 | 1.07x | 1.01x | 1.160 | 1.160 |
| webster | 358.1 | 337.6 | 328.7 | 1.06x | 1.09x | 3.035 | 3.035 |
| x-ray | 850.8 | 709.3 | 719.8 | 1.20x | 1.18x | 1.251 | 1.251 |
| xml | 761.6 | 697.7 | 670.4 | 1.09x | 1.14x | 7.710 | 7.710 |
| **geometric mean** | | | | **1.09x** | **1.10x** | | |

### Compression, level 3

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 164.6 | 158.5 | 157.7 | 1.04x | 1.04x | 2.782 | 2.785 |
| mozilla | 250.9 | 238.4 | 232.1 | 1.05x | 1.08x | 2.810 | 2.808 |
| mr | 200.9 | 188.1 | 193.1 | 1.07x | 1.04x | 2.811 | 2.784 |
| nci | 706.2 | 665.1 | 606.6 | 1.06x | 1.16x | 11.840 | 11.844 |
| ooffice | 179.1 | 165.5 | 170.2 | 1.08x | 1.05x | 1.968 | 1.968 |
| osdb | 246.0 | 231.8 | 242.4 | 1.06x | 1.01x | 2.880 | 2.881 |
| reymont | 212.8 | 204.7 | 203.8 | 1.04x | 1.04x | 3.420 | 3.420 |
| samba | 335.4 | 318.0 | 324.3 | 1.05x | 1.03x | 4.360 | 4.359 |
| sao | 140.0 | 128.7 | 137.8 | 1.09x | 1.02x | 1.312 | 1.311 |
| webster | 201.9 | 197.7 | 194.4 | 1.02x | 1.04x | 3.427 | 3.430 |
| x-ray | 134.9 | 122.8 | 135.4 | 1.10x | 1.00x | 1.393 | 1.357 |
| xml | 534.6 | 508.3 | 483.4 | 1.05x | 1.11x | 8.414 | 8.407 |
| **geometric mean** | | | | **1.06x** | **1.05x** | | |

### Compression, level 9

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 49.3 | 42.7 | 41.6 | 1.16x | 1.18x | 3.105 | 3.088 |
| mozilla | 77.4 | 65.8 | 67.7 | 1.18x | 1.14x | 3.073 | 3.055 |
| mr | 60.7 | 52.8 | 52.7 | 1.15x | 1.15x | 3.006 | 2.987 |
| nci | 132.3 | 111.0 | 115.1 | 1.19x | 1.15x | 14.935 | 14.970 |
| ooffice | 63.9 | 52.5 | 56.6 | 1.22x | 1.13x | 2.155 | 2.139 |
| osdb | 75.9 | 63.5 | 67.2 | 1.20x | 1.13x | 3.017 | 3.011 |
| reymont | 56.6 | 49.2 | 47.8 | 1.15x | 1.18x | 3.967 | 3.952 |
| samba | 96.7 | 80.6 | 84.0 | 1.20x | 1.15x | 4.967 | 4.931 |
| sao | 62.6 | 48.8 | 54.9 | 1.28x | 1.14x | 1.390 | 1.393 |
| webster | 60.6 | 52.1 | 52.1 | 1.16x | 1.16x | 4.041 | 4.014 |
| x-ray | 60.2 | 47.4 | 54.9 | 1.27x | 1.10x | 1.581 | 1.559 |
| xml | 126.0 | 103.9 | 112.9 | 1.21x | 1.12x | 10.340 | 10.342 |
| **geometric mean** | | | | **1.20x** | **1.14x** | | |

### Compression, level 19

| File | zstd-native | libzstd | structured-zstd | vs libzstd | vs structured-zstd | Ratio (native = libzstd) | Ratio (structured-zstd) |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 3.2 | 2.6 | 2.8 | 1.23x | 1.14x | 3.576 | 3.576 |
| mozilla | 5.1 | 3.6 | 4.6 | 1.41x | 1.11x | 3.400 | 3.392 |
| mr | 5.3 | 4.2 | 4.7 | 1.27x | 1.12x | 3.209 | 3.209 |
| nci | 3.8 | 2.3 | 3.6 | 1.65x | 1.06x | 20.152 | 20.134 |
| ooffice | 6.3 | 4.6 | 5.2 | 1.35x | 1.21x | 2.371 | 2.371 |
| osdb | 4.8 | 3.3 | 4.1 | 1.44x | 1.17x | 3.253 | 3.253 |
| reymont | 3.4 | 2.7 | 3.0 | 1.26x | 1.13x | 4.915 | 4.915 |
| samba | 5.2 | 3.6 | 4.8 | 1.45x | 1.08x | 5.543 | 5.533 |
| sao | 6.2 | 4.7 | 5.2 | 1.30x | 1.19x | 1.450 | 1.450 |
| webster | 3.2 | 2.4 | 2.8 | 1.32x | 1.12x | 4.777 | 4.775 |
| x-ray | 6.4 | 4.4 | 5.1 | 1.46x | 1.26x | 1.652 | 1.652 |
| xml | 5.5 | 3.3 | 5.0 | 1.70x | 1.10x | 11.801 | 11.803 |
| **geometric mean** | | | | **1.40x** | **1.14x** | | |

### Decompression, level 1

| File | zstd-native | libzstd 1.6.0 | libzstd 1.5.7 | structured-zstd | vs libzstd 1.6.0 | vs libzstd 1.5.7 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1363 | 1342 | 1187 | 1132 | 1.016x | 1.15x | 1.20x |
| mozilla | 1201 | 1169 | 1115 | 1141 | 1.027x | 1.08x | 1.05x |
| mr | 1484 | 1418 | 1315 | 1286 | 1.047x | 1.13x | 1.15x |
| nci | 2384 | 2372 | 2186 | 2323 | 1.005x | 1.09x | 1.03x |
| ooffice | 1031 | 1006 | 982 | 993 | 1.025x | 1.05x | 1.04x |
| osdb | 1492 | 1493 | 1391 | 1480 | 0.999x | 1.07x | 1.01x |
| reymont | 1401 | 1404 | 1205 | 1233 | 0.998x | 1.16x | 1.14x |
| samba | 1880 | 1852 | 1707 | 1722 | 1.015x | 1.10x | 1.09x |
| sao | 1011 | 1002 | 979 | 1070 | 1.009x | 1.03x | 0.94x |
| webster | 1433 | 1411 | 1279 | 1252 | 1.016x | 1.12x | 1.14x |
| x-ray | 1123 | 1058 | 1059 | 1169 | 1.061x | 1.06x | 0.96x |
| xml | 2298 | 2294 | 2115 | 2135 | 1.002x | 1.09x | 1.08x |
| **geometric mean** | | | | | **1.018x** | **1.09x** | **1.07x** |

### Decompression, level 3

| File | zstd-native | libzstd 1.6.0 | libzstd 1.5.7 | structured-zstd | vs libzstd 1.6.0 | vs libzstd 1.5.7 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1105 | 1089 | 927 | 981 | 1.015x | 1.19x | 1.13x |
| mozilla | 1132 | 1112 | 1039 | 1055 | 1.018x | 1.09x | 1.07x |
| mr | 1235 | 1222 | 1055 | 1124 | 1.011x | 1.17x | 1.10x |
| nci | 2322 | 2310 | 2111 | 2288 | 1.005x | 1.10x | 1.01x |
| ooffice | 941 | 936 | 865 | 895 | 1.005x | 1.09x | 1.05x |
| osdb | 1517 | 1510 | 1382 | 1446 | 1.005x | 1.10x | 1.05x |
| reymont | 1258 | 1251 | 1082 | 1139 | 1.006x | 1.16x | 1.10x |
| samba | 1783 | 1783 | 1591 | 1642 | 1.000x | 1.12x | 1.09x |
| sao | 835 | 825 | 789 | 861 | 1.012x | 1.06x | 0.97x |
| webster | 1227 | 1215 | 1005 | 1046 | 1.010x | 1.22x | 1.17x |
| x-ray | 853 | 822 | 766 | 863 | 1.038x | 1.11x | 0.99x |
| xml | 2243 | 2266 | 2042 | 2116 | 0.990x | 1.10x | 1.06x |
| **geometric mean** | | | | | **1.009x** | **1.13x** | **1.06x** |

### Decompression, level 9

| File | zstd-native | libzstd 1.6.0 | libzstd 1.5.7 | structured-zstd | vs libzstd 1.6.0 | vs libzstd 1.5.7 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1214 | 1190 | 1030 | 1081 | 1.020x | 1.18x | 1.12x |
| mozilla | 1119 | 1156 | 1020 | 1027 | 0.968x | 1.10x | 1.09x |
| mr | 1235 | 1203 | 1055 | 1097 | 1.027x | 1.17x | 1.13x |
| nci | 3154 | 3106 | 2808 | 3112 | 1.015x | 1.12x | 1.01x |
| ooffice | 940 | 926 | 852 | 869 | 1.015x | 1.10x | 1.08x |
| osdb | 1561 | 1537 | 1404 | 1483 | 1.016x | 1.11x | 1.05x |
| reymont | 1459 | 1445 | 1275 | 1341 | 1.010x | 1.14x | 1.09x |
| samba | 1948 | 1940 | 1762 | 1798 | 1.004x | 1.11x | 1.08x |
| sao | 976 | 957 | 891 | 983 | 1.020x | 1.10x | 0.99x |
| webster | 1413 | 1385 | 1233 | 1278 | 1.020x | 1.15x | 1.11x |
| x-ray | 739 | 717 | 637 | 673 | 1.031x | 1.16x | 1.10x |
| xml | 2843 | 2852 | 2597 | 2666 | 0.997x | 1.09x | 1.07x |
| **geometric mean** | | | | | **1.012x** | **1.13x** | **1.08x** |

### Decompression, level 19

| File | zstd-native | libzstd 1.6.0 | libzstd 1.5.7 | structured-zstd | vs libzstd 1.6.0 | vs libzstd 1.5.7 | vs structured-zstd |
|---|---:|---:|---:|---:|---:|---:|---:|
| dickens | 1269 | 1239 | 1088 | 1137 | 1.024x | 1.17x | 1.12x |
| mozilla | 942 | 942 | 862 | 880 | 1.000x | 1.09x | 1.07x |
| mr | 1184 | 1154 | 1033 | 1052 | 1.026x | 1.15x | 1.13x |
| nci | 3505 | 3461 | 3268 | 3420 | 1.013x | 1.07x | 1.02x |
| ooffice | 764 | 752 | 682 | 697 | 1.016x | 1.12x | 1.10x |
| osdb | 1564 | 1507 | 1385 | 1487 | 1.038x | 1.13x | 1.05x |
| reymont | 1539 | 1516 | 1369 | 1437 | 1.015x | 1.12x | 1.07x |
| samba | 1846 | 1822 | 1667 | 1715 | 1.013x | 1.11x | 1.08x |
| sao | 912 | 898 | 804 | 845 | 1.016x | 1.13x | 1.08x |
| webster | 1465 | 1421 | 1283 | 1328 | 1.031x | 1.14x | 1.10x |
| x-ray | 678 | 660 | 576 | 609 | 1.027x | 1.18x | 1.11x |
| xml | 2985 | 3000 | 2727 | 2772 | 0.995x | 1.09x | 1.08x |
| **geometric mean** | | | | | **1.018x** | **1.13x** | **1.08x** |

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
  been measured ([#14](https://github.com/zcsizmadia/zstd-native/issues/14)).
- **Intel.** Changes were checked main-vs-branch on an i7-12800H laptop
  (never slower, often faster), but there's no full Intel table yet
  ([#47](https://github.com/zcsizmadia/zstd-native/issues/47)). The BMI2
  choices and the huge-page threshold of #53 were tuned on Zen 3 only.
