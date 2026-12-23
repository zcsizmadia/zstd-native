//! Trains a dictionary on arbitrary samples with arbitrary parameters, or
//! finalizes arbitrary content: the dictionary must be libzstd's
//! (`ZDICT_optimizeTrainFromBuffer_fastCover`, `ZDICT_finalizeDictionary`),
//! byte for byte, or both must fail; and both libraries must accept it.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use zstd::zstd_safe::zstd_sys::{self, ZDICT_fastCover_params_t, ZDICT_params_t};
use zstd_native::{Dictionary, DictionaryTrainer, EncoderDictionary};

#[derive(Arbitrary, Debug)]
struct Input {
    /// Finalize the first samples as content instead of training.
    finalize: bool,
    max: u16,
    k: u16,
    d: u8,
    steps: u8,
    f: u8,
    accel: u8,
    split: u8,
    level: u8,
    id: u32,
    /// Sizes of the samples, repeated.
    sizes: Vec<u16>,
    /// How often the data is repeated, for matches between samples.
    repeat: u8,
    data: Vec<u8>,
}

fuzz_target!(|i: Input| {
    let level = i32::from(i.level % 30) - 7;
    // the optimal parser is slow
    let cap = if level > 15 { 8 << 10 } else { 64 << 10 };
    let mut data = i.data.repeat(1 + usize::from(i.repeat % 8));
    data.truncate(cap);
    let mut sizes = Vec::new();
    let mut left = data.len();
    for &n in i.sizes.iter().cycle().take(500) {
        let n = usize::from(n % 4096).min(left);
        sizes.push(n);
        left -= n;
    }
    if data.len() < sizes.len() {
        // An average size of 0 means unknown: both libraries then clear
        // tables for large inputs (hundreds of MB at high levels) for each
        // sample.
        sizes.truncate(8);
    }
    data.truncate(sizes.iter().sum());

    let max = usize::from(i.max % 20_000);
    let k = if i.k.is_multiple_of(2) {
        0
    } else {
        u32::from(i.k / 2)
    };
    let d = [0, 6, 8][usize::from(i.d % 3)];
    let steps = u32::from(i.steps % 5) + 1;
    let f = u32::from(i.f % 14) + 1;
    let accel = u32::from(i.accel % 11);
    let split = f64::from(i.split.max(1)) / 255.0;

    let mut t = DictionaryTrainer::new(max);
    t.set_level(level);
    t.set_dictionary_id(i.id);
    t.set_segment_size(k);
    t.set_dmer_size(d).unwrap();
    t.set_steps(steps);
    t.set_frequency_log(f).unwrap();
    t.set_acceleration(accel).unwrap();
    t.set_split_point(split).unwrap();

    let z = ZDICT_params_t {
        compressionLevel: level,
        notificationLevel: 0,
        dictID: i.id,
    };
    let mut out = vec![0u8; max.max(1)];
    let (native, n) = if i.finalize {
        let first = sizes.first().copied().unwrap_or(0);
        let content = &data[..first];
        let mut samples = Vec::new();
        let mut at = first;
        for &n in sizes.iter().skip(1) {
            samples.push(&data[at..at + n]);
            at += n;
        }
        // SAFETY: valid buffers of the lengths given.
        let n = unsafe {
            zstd_sys::ZDICT_finalizeDictionary(
                out.as_mut_ptr().cast(),
                max,
                content.as_ptr().cast(),
                content.len(),
                data[first..].as_ptr().cast(),
                sizes.get(1..).unwrap_or(&[]).as_ptr(),
                samples.len() as u32,
                z,
            )
        };
        (t.finalize(content, &samples), n)
    } else {
        let mut c = ZDICT_fastCover_params_t {
            k,
            d,
            f,
            steps,
            nbThreads: 1,
            splitPoint: split,
            accel,
            shrinkDict: 0,
            shrinkDictMaxRegression: 0,
            zParams: z,
        };
        // SAFETY: valid buffers of the lengths given.
        let n = unsafe {
            zstd_sys::ZDICT_optimizeTrainFromBuffer_fastCover(
                out.as_mut_ptr().cast(),
                max,
                data.as_ptr().cast(),
                sizes.as_ptr(),
                sizes.len() as u32,
                &mut c,
            )
        };
        (t.train_concatenated(&data, &sizes), n)
    };
    // SAFETY: no precondition.
    let c = (unsafe { zstd_sys::ZDICT_isError(n) } == 0).then(|| &out[..n]);
    assert!(
        native.as_deref().ok() == c,
        "native {:?}, libzstd {:?} bytes",
        native.as_ref().map(Vec::len),
        c.map(<[u8]>::len)
    );
    if let Ok(dict) = &native {
        assert!(Dictionary::new(dict).is_ok());
        assert!(EncoderDictionary::new(dict, level).is_ok());
        assert!(zstd::zstd_safe::CDict::try_create(dict, level).is_some());
    }
});
