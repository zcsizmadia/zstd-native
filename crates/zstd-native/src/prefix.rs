//! Prefix dictionaries (`ZSTD_CCtx_refPrefix`, `ZSTD_DCtx_refPrefix`): the
//! data a single frame is compressed against.

use alloc::sync::Arc;
use alloc::vec::Vec;

/// Data to compress one frame against, typically the previous version of
/// the same file: the frame then holds little more than the difference (the
/// `zstd` command's `--patch-from`). Decompressing it takes the same data.
///
/// It holds a shared buffer: a `Vec` becomes one without a copy, and
/// clones share it. Set it for the next frame with
/// [`Compressor::set_prefix`](crate::Compressor::set_prefix),
/// [`StreamEncoder::set_prefix`](crate::StreamEncoder::set_prefix) or
/// [`Encoder::set_prefix`](crate::Encoder::set_prefix). To decompress, use
/// [`Decompressor::decompress_with_prefix`](crate::Decompressor::decompress_with_prefix),
/// or for streams a [`Dictionary`](crate::Dictionary) made from it, which
/// shares the buffer too.
///
/// The data is always raw content, whatever it starts with. Unlike an
/// [`EncoderDictionary`](crate::EncoderDictionary), it is indexed again for
/// each frame, with the parameters that suit the frame: for many small
/// frames with the same data, use a dictionary.
///
/// Matches can only reach as far back as the frame's window. If the data to
/// compress is known in full or its size is pledged, the window covers it
/// up to the level's largest one (8 MiB at level 19). For larger files,
/// [`set_window_log`](crate::Compressor::set_window_log) to cover the file
/// and turn on
/// [long distance matching](crate::Compressor::set_long_distance_matching).
///
/// ```
/// use zstd_native::{Compressor, Decompressor, Prefix};
///
/// let old: Vec<u8> = (0..3000u32).flat_map(|i| (i * i).to_le_bytes()).collect();
/// let mut new = old.clone();
/// new[5000..5004].copy_from_slice(b"edit");
///
/// let old = Prefix::from(old);
/// let mut c = Compressor::new(3);
/// c.set_prefix(&old);
/// let patch = c.compress(&new)?;
/// assert!(patch.len() < 100);
///
/// let mut d = Decompressor::new();
/// assert_eq!(d.decompress_with_prefix(&patch, &old)?, new);
/// # Ok::<(), zstd_native::Error>(())
/// ```
#[derive(Clone, Default)]
pub struct Prefix {
    data: Arc<Vec<u8>>,
}

impl Prefix {
    /// The buffer, shared.
    pub(crate) fn shared(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.data)
    }
}

impl core::fmt::Debug for Prefix {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Prefix")
            .field("len", &self.data.len())
            .finish()
    }
}

impl core::ops::Deref for Prefix {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl AsRef<[u8]> for Prefix {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

/// Takes the vector, without a copy.
impl From<Vec<u8>> for Prefix {
    fn from(data: Vec<u8>) -> Self {
        Arc::new(data).into()
    }
}

/// Shares the vector, without a copy.
impl From<Arc<Vec<u8>>> for Prefix {
    fn from(data: Arc<Vec<u8>>) -> Self {
        Prefix { data }
    }
}

/// Copies the data.
impl From<&[u8]> for Prefix {
    fn from(data: &[u8]) -> Self {
        data.to_vec().into()
    }
}
