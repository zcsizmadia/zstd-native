//! Matches with offsets under 16, which the BMI2 sequence loop copies with
//! byte shuffles, in two variants (`set_amd_loop`: the AMD one copies
//! offsets under 8 inline, the other out of line): both, and the generic
//! loop, must give the input back. Periods 1 to 15 at every match length,
//! next to literals and longer offsets, and matches in the first bytes of
//! a frame (less than 8 bytes of history). Each also through the asm
//! sequence loop (`set_seq_asm`), which copies them with its own shuffles.
//!
//! The loop selection is process-wide, so the tests of this file run one
//! at a time.

use std::sync::Mutex;

use zstd_bench::{Rng, c_compress, int_column_corpus, short_period_corpus, source_corpus};
use zstd_native::__private::{set_amd_loop, set_seq_asm};

static SERIAL: Mutex<()> = Mutex::new(());

/// Pieces with periods 1 to 15 of 1 to 300 bytes, between random literals
/// and copies of earlier text.
fn short_period_mix(len: usize, seed: u64) -> Vec<u8> {
    let mut r = Rng::new(seed);
    let text = source_corpus();
    let mut v = Vec::with_capacity(len + 400);
    while v.len() < len {
        match r.below(3) {
            0 => {
                let period = 1 + r.below(15) as usize;
                let n = 1 + r.below(300) as usize;
                let pattern: Vec<u8> = (0..period).map(|_| r.next_u64() as u8).collect();
                v.extend((0..n).map(|i| pattern[i % period]));
            }
            1 => v.extend((0..1 + r.below(12)).map(|_| r.next_u64() as u8)),
            _ => {
                let n = 4 + r.below(60) as usize;
                let at = r.below((text.len() - n) as u64) as usize;
                v.extend_from_slice(&text[at..at + n]);
            }
        }
    }
    v
}

fn check(what: &str, data: &[u8], frame: &[u8]) {
    for amd in [None, Some(true), Some(false)] {
        for asm in [false, true] {
            set_amd_loop(amd);
            set_seq_asm(Some(asm));
            let back = zstd_native::decompress(frame)
                .unwrap_or_else(|e| panic!("{what} {amd:?} asm={asm}: {e}"));
            assert!(back == data, "{what} {amd:?} asm={asm}: differs");
        }
    }
    set_amd_loop(None);
    set_seq_asm(None);
}

#[test]
fn periods_and_lengths() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let inputs = [
        ("mix", short_period_mix(400_000, 1)),
        ("mix2", short_period_mix(100_000, 2)),
        ("period", short_period_corpus(200_000)),
        ("columns", int_column_corpus(200_000, 2, true)),
    ];
    for (name, data) in &inputs {
        for level in [1, 3, 9, 19] {
            check(&format!("{name} L{level}"), data, &c_compress(data, level));
        }
    }
}

/// Frames that start with a short period: matches with fewer than 8
/// bytes before them.
#[test]
fn frame_starts() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut r = Rng::new(9);
    for period in 1..16 {
        for len in [4, 7, 8, 9, 15, 16, 17, 24, 33, 64, 200] {
            let pattern: Vec<u8> = (0..period).map(|_| r.next_u64() as u8).collect();
            let mut data: Vec<u8> = (0..len + period).map(|i| pattern[i % period]).collect();
            data.extend((0..r.below(20)).map(|_| r.next_u64() as u8));
            for level in [1, 19] {
                check(
                    &format!("period {period} len {len} L{level}"),
                    &data,
                    &c_compress(&data, level),
                );
            }
        }
    }
}
