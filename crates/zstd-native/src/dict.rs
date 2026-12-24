//! Dictionaries (RFC 8878 section 5): zstd-format dictionaries with
//! entropy tables, and raw content dictionaries.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::block::DictEntropy;
use crate::error::{Error, Result};
use crate::fse::SeqTables;
use crate::fse::{self, LL_KIND, ML_KIND, OF_KIND};
use crate::huf::HufDt;
use crate::prefix::Prefix;

const DICT_MAGIC: u32 = 0xEC30_A437;

/// A decompression dictionary, parsed once and reused for many frames
/// (libzstd's `ZSTD_DDict`).
///
/// Cloning is cheap: clones share the parsed content and tables (like
/// `ZSTD_DCtx_refDDict`), and a decompressor uses the tables in place
/// rather than copying them for each frame.
///
/// A frame must be decompressed with the dictionary it was compressed with.
/// The only check is the dictionary ID, when the frame has one. With another
/// dictionary that has the same ID, or for a frame without one (raw content
/// has no ID), decompression can succeed and return wrong data, as with
/// libzstd; a frame with a content checksum fails with
/// [`Error::ChecksumMismatch`] instead. So give each dictionary its own ID,
/// or turn on checksums.
#[derive(Clone)]
pub struct Dictionary {
    inner: Arc<Inner>,
}

struct Inner {
    id: u32,
    content: Arc<Vec<u8>>,
    /// Entropy tables of a zstd-format dictionary; `None` for raw content.
    entropy: Option<Box<DictEntropy>>,
}

impl core::fmt::Debug for Dictionary {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Dictionary")
            .field("id", &self.inner.id)
            .field("content_len", &self.inner.content.len())
            .field("has_entropy", &self.inner.entropy.is_some())
            .finish()
    }
}

impl Dictionary {
    /// Parses a dictionary like libzstd's `ZSTD_dct_auto`: data that starts
    /// with the dictionary magic number is a zstd dictionary (ID, entropy
    /// tables, repeat offsets, content); anything else is raw content.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidDictionary`] if a zstd-format dictionary is corrupt.
    pub fn new(data: &[u8]) -> Result<Dictionary> {
        if data.len() < 8 || u32::from_le_bytes(data[..4].try_into().unwrap()) != DICT_MAGIC {
            return Ok(Self::raw(data));
        }
        let id = u32::from_le_bytes(data[4..8].try_into().unwrap());
        // The tables are built in place in their own allocation (as a field
        // of the `Arc`'s value, they were zeroed on the stack and copied
        // twice).
        let mut ent = Box::new(DictEntropy {
            huf: HufDt::new(),
            seq: SeqTables::new(),
            rep: [0; 3],
        });
        let mut p = 8;
        p += ent
            .huf
            .read(&data[p..])
            .map_err(|_| Error::InvalidDictionary)?;
        for kind in [OF_KIND, ML_KIND, LL_KIND] {
            let mut norm = [0i16; fse::MAX_ML + 1];
            let (max_sym, log, used) = fse::read_ncount(&data[p..], kind.max, &mut norm)
                .map_err(|_| Error::InvalidDictionary)?;
            if log > kind.max_log {
                return Err(Error::InvalidDictionary);
            }
            ent.seq.build(
                kind,
                &norm,
                max_sym + 1,
                log,
                crate::cpu::Features::detect(),
            );
            p += used;
        }
        if p + 12 > data.len() {
            return Err(Error::InvalidDictionary);
        }
        let content_len = data.len() - (p + 12);
        for rep in &mut ent.rep {
            let r = u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
            p += 4;
            if r == 0 || r as usize > content_len {
                return Err(Error::InvalidDictionary);
            }
            *rep = r;
        }
        Ok(Dictionary {
            inner: Arc::new(Inner {
                id,
                content: Arc::new(data[p..].to_vec()),
                entropy: Some(ent),
            }),
        })
    }

    /// A raw content dictionary (ID 0): `data` is only history for matches.
    pub fn raw(data: &[u8]) -> Dictionary {
        Prefix::from(data).into()
    }

    /// The dictionary ID (0 for raw content).
    pub fn id(&self) -> u32 {
        self.inner.id
    }

    /// The dictionary with the ID `id` in `set` (see [`by_id`]).
    pub(crate) fn find(set: &[Dictionary], id: u32) -> Option<&Dictionary> {
        let i = set.binary_search_by_key(&id, Dictionary::id).ok()?;
        Some(&set[i])
    }

    /// Sorts `dicts` for [`find`](Self::find); of several with the same ID,
    /// the last one stays.
    pub(crate) fn by_id(dicts: impl IntoIterator<Item = Dictionary>) -> Vec<Dictionary> {
        let mut v: Vec<Dictionary> = dicts.into_iter().collect();
        v.reverse();
        v.sort_by_key(Dictionary::id); // stable
        v.dedup_by_key(|d| d.id());
        v
    }

    /// Whether `other` is a clone of this dictionary.
    pub(crate) fn same(&self, other: &Dictionary) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub(crate) fn content(&self) -> &[u8] {
        &self.inner.content
    }

    /// The entropy tables and repeat offsets frames start with.
    pub(crate) fn entropy(&self) -> Option<&DictEntropy> {
        self.inner.entropy.as_deref()
    }
}

/// A raw content dictionary that shares the prefix's buffer, to decompress
/// a stream made with it ([`StreamDecoder`](crate::StreamDecoder),
/// [`Decoder`](crate::Decoder)).
impl From<Prefix> for Dictionary {
    fn from(prefix: Prefix) -> Self {
        Dictionary {
            inner: Arc::new(Inner {
                id: 0,
                content: prefix.shared(),
                entropy: None,
            }),
        }
    }
}
