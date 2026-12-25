//! What frames hold, from their headers and block headers alone: sizes
//! without decompressing, and skippable frames.

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::frame::{self, FrameHeader};

/// Magic number and content size of a skippable frame
/// (`ZSTD_SKIPPABLEHEADERSIZE`).
const SKIPPABLE_HEADER_SIZE: usize = 8;

/// What walking one frame found (libzstd's `ZSTD_frameSizeInfo`).
struct FrameSizes {
    /// The whole frame's size in the input.
    compressed: usize,
    /// The content size its header stores (0 for a skippable frame).
    content: Option<u64>,
    /// The most it can decompress to.
    bound: u64,
}

/// Walks the frame at the start of `src` (`ZSTD_findFrameSizeInfo`). Block
/// sizes are checked as the decoder does, which libzstd 1.6.0 doesn't.
fn walk(src: &[u8]) -> Result<FrameSizes> {
    if let Some(s) = skippable(src)? {
        return Ok(FrameSizes {
            compressed: SKIPPABLE_HEADER_SIZE + s.content.len(),
            content: Some(0),
            bound: 0,
        });
    }
    let fh = FrameHeader::parse(src)?;
    let block_max = fh.block_size_max();
    let mut ip = fh.header_size;
    let mut blocks = 0u64;
    loop {
        let Some(&[a, b, c]) = src[ip..].first_chunk::<{ frame::BLOCK_HEADER_SIZE }>() else {
            return Err(Error::Truncated);
        };
        ip += frame::BLOCK_HEADER_SIZE;
        let bh = u32::from_le_bytes([a, b, c, 0]);
        let size = (bh >> 3) as usize;
        // An RLE block's size is what it decompresses to; it holds one byte,
        // which counts too when the window is 0 (see `decode_frame`).
        let (stored, checked) = match (bh >> 1) & 3 {
            0 | 2 => (size, size),
            1 => (1, size.max(1)),
            _ => return Err(Error::Corrupted),
        };
        if checked > block_max {
            return Err(Error::Corrupted);
        }
        if stored > src.len() - ip {
            return Err(Error::Truncated);
        }
        ip += stored;
        blocks += 1;
        if bh & 1 != 0 {
            break;
        }
    }
    if fh.has_checksum {
        if src.len() - ip < 4 {
            return Err(Error::Truncated);
        }
        ip += 4;
    }
    Ok(FrameSizes {
        compressed: ip,
        content: fh.content_size,
        // At most 2^17 per 3 input bytes: no overflow.
        bound: fh.content_size.unwrap_or(blocks * block_max as u64),
    })
}

/// The magic variant and content size in the header of the skippable frame
/// at the start of `src`, `None` if another kind of frame (or nothing
/// recognizable) is there.
pub(crate) fn skippable_header(src: &[u8]) -> Result<Option<(u8, usize)>> {
    let Some(magic) = src.first_chunk::<4>() else {
        return Err(Error::Truncated);
    };
    let magic = u32::from_le_bytes(*magic);
    if !frame::is_skippable(magic) {
        return Ok(None);
    }
    if src.len() < SKIPPABLE_HEADER_SIZE {
        return Err(Error::Truncated);
    }
    let size = frame::read_le32(src, 4) as usize;
    Ok(Some(((magic - frame::SKIPPABLE_MAGIC) as u8, size)))
}

/// The skippable frame at the start of `src`, `None` as in
/// [`skippable_header`].
fn skippable(src: &[u8]) -> Result<Option<SkippableFrame<'_>>> {
    let Some((magic_variant, size)) = skippable_header(src)? else {
        return Ok(None);
    };
    let content = src[SKIPPABLE_HEADER_SIZE..]
        .get(..size)
        .ok_or(Error::Truncated)?;
    Ok(Some(SkippableFrame {
        magic_variant,
        content,
    }))
}

/// Walks every frame of `src`.
fn walk_all(mut src: &[u8], mut f: impl FnMut(&FrameSizes) -> Result<()>) -> Result<()> {
    while !src.is_empty() {
        let s = walk(src)?;
        f(&s)?;
        src = &src[s.compressed..];
    }
    Ok(())
}

/// The size in bytes of the first frame of `src`, a zstd or a skippable
/// one (libzstd's `ZSTD_findFrameCompressedSize`): where the next frame
/// starts. It reads the block headers and decompresses nothing, so the
/// frame can still turn out to be corrupt.
///
/// ```
/// let mut src = zstd_native::compress(b"first", 3)?;
/// src.extend(zstd_native::compress(b"second", 3)?);
///
/// // Split concatenated frames, for example to decompress them in parallel.
/// let (first, second) = src.split_at(zstd_native::frame_compressed_size(&src)?);
/// assert_eq!(zstd_native::decompress(first)?, b"first");
/// assert_eq!(zstd_native::decompress(second)?, b"second");
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// [`Error::Truncated`] if `src` ends before the frame does,
/// [`Error::UnknownFrame`] if it doesn't start with a frame, or another
/// [`Error`] for an invalid header or block header.
pub fn frame_compressed_size(src: &[u8]) -> Result<usize> {
    Ok(walk(src)?.compressed)
}

/// The most that all the frames of `src` can decompress to (libzstd's
/// `ZSTD_decompressBound`), without decompressing them: the size a frame's
/// header stores, else its number of blocks times the largest block size.
///
/// The headers of corrupt or hostile input can claim any size: don't
/// allocate this much for input you don't trust (see
/// [`decompress_with_limit`](crate::decompress_with_limit)).
///
/// ```
/// let compressed = zstd_native::compress(&[7; 1000], 3)?;
/// assert_eq!(zstd_native::decompress_bound(&compressed)?, 1000);
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// As [`frame_compressed_size`], for every frame, or
/// [`Error::OutputTooLarge`] if the bound doesn't fit in a `u64`.
pub fn decompress_bound(src: &[u8]) -> Result<u64> {
    let mut bound = 0u64;
    walk_all(src, |f| {
        bound = add(bound, f.bound)?;
        Ok(())
    })?;
    Ok(bound)
}

/// The size all the frames of `src` decompress to, from their headers
/// (libzstd's `ZSTD_findDecompressedSize`); `None` if a frame doesn't store
/// its size (one streamed without a pledged size, for example).
/// [`content_size`](crate::content_size) reads the first frame's only.
///
/// The headers of corrupt or hostile input can claim any size: don't
/// allocate this much for input you don't trust (see
/// [`decompress_with_limit`](crate::decompress_with_limit)).
///
/// ```
/// let mut src = zstd_native::compress(&[1; 1000], 3)?;
/// src.extend(zstd_native::compress(&[2; 500], 3)?);
/// assert_eq!(zstd_native::decompressed_size(&src)?, Some(1500));
/// # Ok::<(), zstd_native::Error>(())
/// ```
///
/// # Errors
///
/// As [`decompress_bound`]. All the frames are checked, also after one
/// without a size.
pub fn decompressed_size(src: &[u8]) -> Result<Option<u64>> {
    let mut total = Some(0u64);
    walk_all(src, |f| {
        total = match (total, f.content) {
            (Some(t), Some(c)) => Some(add(t, c)?),
            _ => None,
        };
        Ok(())
    })?;
    Ok(total)
}

/// Adds sizes, below the two values libzstd reserves for "unknown" and
/// "error".
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .filter(|&s| s < u64::MAX - 1)
        .ok_or(Error::OutputTooLarge)
}

/// A skippable frame: data of any kind between zstd frames, which every
/// decoder skips. Containers use them for metadata such as a seek table.
///
/// ```
/// use zstd_native::SkippableFrame;
/// let mut file = Vec::new();
/// SkippableFrame::new(0, b"my metadata")?.write_to(&mut file);
/// file.extend(zstd_native::compress(b"data", 3)?);
///
/// let meta = SkippableFrame::parse(&file)?;
/// assert_eq!(meta.content(), b"my metadata");
/// // Decompression skips it.
/// assert_eq!(zstd_native::decompress(&file)?, b"data");
/// # Ok::<(), zstd_native::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippableFrame<'a> {
    magic_variant: u8,
    content: &'a [u8],
}

impl<'a> SkippableFrame<'a> {
    /// A skippable frame that holds `content`. `magic_variant` (0 to 15) is
    /// free to tell kinds of skippable frames apart: it gives the magic
    /// number `0x184D2A50 + magic_variant`.
    ///
    /// # Errors
    ///
    /// [`Error::ParameterOutOfBound`] if `magic_variant` is over 15 or
    /// `content` is 4 GiB or larger.
    pub fn new(magic_variant: u8, content: &'a [u8]) -> Result<Self> {
        if magic_variant > 15 || u32::try_from(content.len()).is_err() {
            return Err(Error::ParameterOutOfBound);
        }
        Ok(SkippableFrame {
            magic_variant,
            content,
        })
    }

    /// The skippable frame at the start of `src` (libzstd's
    /// `ZSTD_readSkippableFrame`). The next frame starts
    /// [`frame_compressed_size`] bytes further.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownFrame`] if `src` doesn't start with a skippable
    /// frame, [`Error::Truncated`] if it ends before the frame does.
    pub fn parse(src: &'a [u8]) -> Result<Self> {
        skippable(src)?.ok_or(Error::UnknownFrame)
    }

    /// The variant of the magic number, 0 to 15.
    pub fn magic_variant(&self) -> u8 {
        self.magic_variant
    }

    /// The frame's content.
    pub fn content(&self) -> &'a [u8] {
        self.content
    }

    /// Appends the frame to `dst` (libzstd's `ZSTD_writeSkippableFrame`):
    /// an 8-byte header and the content.
    pub fn write_to(&self, dst: &mut Vec<u8>) {
        let magic = frame::SKIPPABLE_MAGIC + u32::from(self.magic_variant);
        dst.reserve(SKIPPABLE_HEADER_SIZE + self.content.len());
        dst.extend_from_slice(&magic.to_le_bytes());
        // `new` and `parse` bound the size.
        dst.extend_from_slice(&(self.content.len() as u32).to_le_bytes());
        dst.extend_from_slice(self.content);
    }
}
