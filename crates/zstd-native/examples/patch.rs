//! Makes and applies patches: the new version of a file compressed against
//! the old one, like `zstd --patch-from`.
//!
//! ```text
//! cargo run --release --example patch -- make OLD NEW PATCH
//! cargo run --release --example patch -- apply OLD PATCH NEW
//! ```

use std::error::Error;
use std::fs;

use zstd_native::{Compressor, Decompressor, LongDistanceMatching, Prefix};

/// `new` as a patch against `old`.
fn make(old: Vec<u8>, new: &[u8]) -> Result<Vec<u8>, zstd_native::Error> {
    // The window has to reach from any point of the new file back to the
    // same place in the old one. Decoders need as much memory; the `zstd`
    // command and streaming decoders refuse more than 27 by default.
    let span = old.len().max(new.len()) as u64 + 1;
    let window_log = span.next_power_of_two().ilog2().clamp(10, 30);

    let mut c = Compressor::new(3);
    c.set_window_log(window_log)?;
    // Finds the long matches, however large the files are.
    c.set_long_distance_matching(LongDistanceMatching::Enabled);
    // Applying the patch to another file then fails.
    c.set_checksum(true);
    c.set_prefix(&Prefix::from(old));
    c.compress(new)
}

/// The new file, from `old` and the patch.
fn apply(old: &[u8], patch: &[u8]) -> Result<Vec<u8>, zstd_native::Error> {
    Decompressor::new().decompress_with_prefix(patch, old)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["make", old, new, patch] => fs::write(patch, make(fs::read(old)?, &fs::read(new)?)?)?,
        ["apply", old, patch, new] => fs::write(new, apply(&fs::read(old)?, &fs::read(patch)?)?)?,
        _ => return Err("usage: patch make OLD NEW PATCH | patch apply OLD PATCH NEW".into()),
    }
    Ok(())
}
