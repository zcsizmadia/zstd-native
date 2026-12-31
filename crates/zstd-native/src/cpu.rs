//! Run-time CPU feature detection.
//!
//! Hot loops are compiled twice: a generic version and one with
//! `#[target_feature]` (BMI2 on x86-64, where `shrx`/`shlx`/`bzhi` remove
//! the flag dependencies of variable shifts, the same trick as libzstd's
//! `DYNAMIC_BMI2`). [`Features::detect`] picks one once per call into the
//! decoder. Without `std`, features come from the compile-time target
//! features. The `portable` feature always selects the generic code.

use core::sync::atomic::{AtomicU8, Ordering};

/// The CPU features the decoder's specialized code paths use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Features {
    /// x86-64 BMI1 + BMI2 (+ LZCNT and SSSE3, which every BMI2 CPU has;
    /// the BMI2 sequence loop uses SSSE3 shuffles for short match offsets).
    pub bmi2: bool,
    /// Use the `asm!` Huffman loops: x86-64 with BMI2, not AMD (unless
    /// disabled with [`set_asm`] for testing and A/B measurements). On
    /// Intel (Alder Lake) they are 12% faster than the Rust loops; on AMD
    /// (Zen 3) 6% slower (their `movb %ah` stores).
    pub huf_asm: bool,
    /// An AMD (or Hygon) CPU with BMI2: the BMI2 sequence loop with the
    /// short-offset copy inline (see `block::copy::UNDER8_INLINE`).
    pub amd: bool,
    /// The short single-symbol Huffman loop (`huf_asm::x1_short`): x86-64
    /// with BMI2 on AMD (or forced with [`set_x1_short`]), and with it the
    /// double-symbol loop only for codes short enough that most of its
    /// lookups decode two symbols (`huf::X2_MIN_PAIR_RATE_SHORT`). Not
    /// measured on Intel, which keeps the libzstd-shaped loops.
    pub huf_x1_short: bool,
    /// The `asm!` sequence loop (`seq_asm`): x86-64 with BMI2 on AMD, for
    /// the blocks with a short history that belong to a dictionary frame or
    /// have many long matches (see `block::use_seq_asm` and
    /// `block::use_wide_copy`), or for every block when forced with
    /// [`set_seq_asm`]. Not enabled on Intel until measured there.
    pub seq_asm: bool,
    /// [`set_seq_asm`] forced the asm sequence loop on: every block takes
    /// it.
    pub seq_asm_all: bool,
    /// The sequence loop that copies 32 bytes of a match up front: x86-64
    /// with BMI2 on AMD, for the blocks with enough long matches (see
    /// `block::use_wide_copy`), or for every block when forced with
    /// [`set_wide_copy`]. Not enabled on Intel until measured there.
    pub wide_copy: bool,
    /// [`set_wide_copy`] forced that loop on: every block that doesn't
    /// take the asm loop takes it.
    pub wide_copy_all: bool,
}

impl Features {
    #[inline]
    pub(crate) fn detect() -> Self {
        let bmi2 = bmi2();
        let huf_asm = bmi2
            && match ASM.load(Ordering::Relaxed) {
                ASM_ON => true,
                ASM_OFF => false,
                _ => !amd(),
            };
        let huf_x1_short = bmi2
            && match X1_SHORT.load(Ordering::Relaxed) {
                ASM_ON => true,
                ASM_OFF => false,
                _ => amd(),
            };
        let seq_asm = bmi2
            && match SEQ_ASM.load(Ordering::Relaxed) {
                ASM_ON => true,
                ASM_OFF => false,
                _ => amd(),
            };
        let seq_asm_all = bmi2 && SEQ_ASM.load(Ordering::Relaxed) == ASM_ON;
        let wide_copy = bmi2
            && match WIDE_COPY.load(Ordering::Relaxed) {
                ASM_ON => true,
                ASM_OFF => false,
                _ => amd(),
            };
        let wide_copy_all = bmi2 && WIDE_COPY.load(Ordering::Relaxed) == ASM_ON;
        Features {
            bmi2,
            huf_asm,
            huf_x1_short,
            seq_asm,
            seq_asm_all,
            wide_copy,
            wide_copy_all,
            amd: bmi2
                && match AMD_LOOP.load(Ordering::Relaxed) {
                    ASM_ON => true,
                    ASM_OFF => false,
                    _ => amd(),
                },
        }
    }
}

#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline]
fn bmi2() -> bool {
    #[cfg(feature = "std")]
    {
        std::is_x86_feature_detected!("bmi2")
            && std::is_x86_feature_detected!("bmi1")
            && std::is_x86_feature_detected!("lzcnt")
            && std::is_x86_feature_detected!("ssse3")
    }
    #[cfg(not(feature = "std"))]
    {
        cfg!(all(
            target_feature = "bmi2",
            target_feature = "bmi1",
            target_feature = "lzcnt",
            target_feature = "ssse3"
        ))
    }
}

#[cfg(not(all(target_arch = "x86_64", not(feature = "portable"))))]
#[inline]
fn bmi2() -> bool {
    false
}

/// x86-64 AVX2 with BMI1, BMI2 and LZCNT, for the encoder's own match
/// finder (`enc::own`).
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
#[inline]
pub(crate) fn avx2() -> bool {
    #[cfg(feature = "std")]
    {
        std::is_x86_feature_detected!("avx2") && bmi2()
    }
    #[cfg(not(feature = "std"))]
    {
        cfg!(target_feature = "avx2") && bmi2()
    }
}

#[cfg(not(all(target_arch = "x86_64", not(feature = "portable"))))]
#[inline]
pub(crate) fn avx2() -> bool {
    false
}

/// Names of the specialized paths the running CPU selects, for tests that
/// must prove they don't only exercise the generic code
/// (`ZSTD_NATIVE_REQUIRE_SIMD`).
#[doc(hidden)]
pub fn selected_paths() -> &'static [&'static str] {
    let f = Features::detect();
    match (f.bmi2, f.huf_asm) {
        (true, true) => &["bmi2", "asm"],
        (true, false) => &["bmi2"],
        _ => &[],
    }
}

/// Bumped by every `set_*` override below, so decoders made before the
/// call pick it up at their next frame ([`generation`]).
static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The number of `set_*` override calls so far: a decoder whose
/// [`Features`] predate the last one detects them again.
#[inline]
pub(crate) fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

const ASM_AUTO: u8 = 0;
const ASM_ON: u8 = 1;
const ASM_OFF: u8 = 2;
static ASM: AtomicU8 = AtomicU8::new(ASM_AUTO);

/// Forces the assembly Huffman loops on (`Some(true)`, where the CPU has
/// BMI2) or off (`Some(false)`), or back to the per-vendor default (`None`).
/// For tests and benchmarks; results are identical either way.
#[doc(hidden)]
pub fn set_asm(mode: Option<bool>) {
    let v = match mode {
        None => ASM_AUTO,
        Some(true) => ASM_ON,
        Some(false) => ASM_OFF,
    };
    ASM.store(v, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// [`set_x1_short`]'s choice: auto, on or off (as [`ASM`]).
static X1_SHORT: AtomicU8 = AtomicU8::new(ASM_AUTO);

/// Forces the short single-symbol Huffman loop on or off on any CPU with
/// BMI2, or back to the vendor's default (`None`). For tests and
/// benchmarks; results are identical either way.
#[doc(hidden)]
pub fn set_x1_short(mode: Option<bool>) {
    let v = match mode {
        None => ASM_AUTO,
        Some(true) => ASM_ON,
        Some(false) => ASM_OFF,
    };
    X1_SHORT.store(v, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// [`set_seq_asm`]'s choice: auto, on or off (as [`ASM`]).
static SEQ_ASM: AtomicU8 = AtomicU8::new(ASM_AUTO);

/// Forces the `asm!` sequence loop on (`Some(true)`: every block, on any
/// CPU with BMI2) or off (`Some(false)`), or back to the default (`None`:
/// on AMD, for blocks with a short history and a dictionary or many long
/// matches). For tests and benchmarks; results are identical either way.
#[doc(hidden)]
pub fn set_seq_asm(mode: Option<bool>) {
    let v = match mode {
        None => ASM_AUTO,
        Some(true) => ASM_ON,
        Some(false) => ASM_OFF,
    };
    SEQ_ASM.store(v, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// [`set_wide_copy`]'s choice: auto, on or off (as [`ASM`]).
static WIDE_COPY: AtomicU8 = AtomicU8::new(ASM_AUTO);

/// Forces the sequence loop with 32-byte match copies on (`Some(true)`:
/// every block that doesn't take the asm loop, on any CPU with BMI2) or
/// off (`Some(false)`), or back to the default (`None`: on AMD, for blocks
/// with enough long matches). For tests and benchmarks; results are
/// identical either way.
#[doc(hidden)]
pub fn set_wide_copy(mode: Option<bool>) {
    let v = match mode {
        None => ASM_AUTO,
        Some(true) => ASM_ON,
        Some(false) => ASM_OFF,
    };
    WIDE_COPY.store(v, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// [`set_amd_loop`]'s choice: auto, on or off (as [`ASM`]).
static AMD_LOOP: AtomicU8 = AtomicU8::new(ASM_AUTO);

/// Forces the AMD variant of the BMI2 sequence loop on (`Some(true)`) or
/// off (`Some(false)`) on any CPU with BMI2, or back to the vendor's
/// (`None`; see `Features::amd`). For tests and benchmarks; results are
/// identical either way.
#[doc(hidden)]
pub fn set_amd_loop(mode: Option<bool>) {
    let v = match mode {
        None => ASM_AUTO,
        Some(true) => ASM_ON,
        Some(false) => ASM_OFF,
    };
    AMD_LOOP.store(v, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// AMD or Hygon CPU (CPUID vendor string), where the Rust Huffman loops
/// beat the asm ones.
/// Cached `amd()`: 0 = not checked yet, 1 = AMD/Hygon, 2 = other.
#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
static VENDOR: AtomicU8 = AtomicU8::new(0);

#[cfg(all(target_arch = "x86_64", not(feature = "portable")))]
fn amd() -> bool {
    match VENDOR.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    // SAFETY: CPUID leaf 0 exists on every x86-64 CPU.
    #[allow(unsafe_code, unused_unsafe)]
    let r = unsafe { core::arch::x86_64::__cpuid(0) };
    let vendor = (
        r.ebx.to_le_bytes(),
        r.edx.to_le_bytes(),
        r.ecx.to_le_bytes(),
    );
    let amd = vendor == (*b"Auth", *b"enti", *b"cAMD") || vendor == (*b"Hygo", *b"nGen", *b"uine");
    VENDOR.store(if amd { 1 } else { 2 }, Ordering::Relaxed);
    amd
}

#[cfg(not(all(target_arch = "x86_64", not(feature = "portable"))))]
fn amd() -> bool {
    false
}

/// Prefetches the cache line at `p` into L1 (`PREFETCH_L1`, `prefetcht0`):
/// shared by the decoder's prefetching sequence loop and the encoder's
/// match finders. Any address is fine: a prefetch never faults. A no-op
/// off x86-64 and under Miri.
#[inline(always)]
pub(crate) fn prefetch_l1(p: *const u8) {
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    // SAFETY: `prefetcht0` only hints the cache; it doesn't dereference
    // `p` (no fault, no memory access visible to the program) and SSE is
    // in the x86-64 baseline.
    #[allow(unsafe_code, unused_unsafe)]
    unsafe {
        use core::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        _mm_prefetch::<_MM_HINT_T0>(p.cast());
    }
    #[cfg(not(all(target_arch = "x86_64", not(miri))))]
    let _ = p;
}
