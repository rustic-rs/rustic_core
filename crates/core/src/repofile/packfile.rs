use std::num::NonZeroU32;

use binrw::{BinRead, BinWrite, io::Cursor};
use log::trace;

use crate::{
    backend::{FileType, decrypt::DecryptReadBackend},
    blob::{BlobLocation, BlobType},
    error::{ErrorKind, RusticError, RusticResult},
    id::Id,
    impl_repoid,
    repofile::indexfile::{IndexBlob, IndexPack},
};

/// [`PackFileErrorKind`] describes the errors that can be returned for `PackFile`s
#[derive(thiserror::Error, Debug, displaydoc::Display)]
#[non_exhaustive]
pub enum PackFileErrorKind {
    /// Failed reading binary representation of the pack header: `{0:?}`
    ReadingBinaryRepresentationFailed(binrw::Error),
    /// Failed writing binary representation of the pack header: `{0:?}`
    WritingBinaryRepresentationFailed(binrw::Error),
}

pub(crate) type PackFileResult<T> = Result<T, PackFileErrorKind>;

impl_repoid!(PackId, FileType::Pack);

pub(super) mod constants {
    // 32 equals the size of the crypto overhead
    // TODO: use from crypto mod
    /// The overhead of compression and encryption
    pub(super) const COMP_OVERHEAD: u32 = 32;
    /// The length of the length field within the pack header
    pub(super) const LENGTH_LEN: u32 = 4;
}

/// The length field within the pack header (which is the total length of the pack header)
#[derive(BinWrite, BinRead, Debug, Clone, Copy)]
#[brw(little)]
pub struct PackHeaderLength(pub u32);

impl PackHeaderLength {
    /// Create a new [`PackHeaderLength`] from a [`u32`]
    ///
    /// # Arguments
    ///
    /// * `len` - The length of the pack header
    #[must_use]
    pub(crate) const fn from_u32(len: u32) -> Self {
        Self(len)
    }

    /// Convert this pack header length into a [`u32`]
    #[must_use]
    pub(crate) const fn to_u32(self) -> u32 {
        self.0
    }

    /// Read pack header length from binary representation
    ///
    /// # Arguments
    ///
    /// * `data` - The binary representation of the pack header length
    ///
    /// # Errors
    ///
    /// * If reading the binary representation failed
    pub(crate) fn from_binary(data: &[u8]) -> PackFileResult<Self> {
        let mut reader = Cursor::new(data);
        Self::read(&mut reader).map_err(PackFileErrorKind::ReadingBinaryRepresentationFailed)
    }

    /// Generate the binary representation of the pack header length
    ///
    /// # Errors
    ///
    /// * If writing the binary representation failed
    pub(crate) fn to_binary(self) -> PackFileResult<Vec<u8>> {
        let mut writer = Cursor::new(Vec::with_capacity(4));
        self.write(&mut writer)
            .map_err(PackFileErrorKind::WritingBinaryRepresentationFailed)?;
        Ok(writer.into_inner())
    }
}

/// An entry in the pack header
#[derive(BinRead, BinWrite, Debug, Clone, Copy)]
#[brw(little)]
pub enum HeaderEntry {
    /// Entry for an uncompressed data blob
    #[brw(magic(0u8))]
    Data {
        /// Lengths within a packfile
        len: u32,
        /// Id of data blob
        id: Id,
    },

    /// Entry for an uncompressed tree blob
    #[brw(magic(1u8))]
    Tree {
        /// Lengths within a packfile
        len: u32,
        /// Id of tree blob
        id: Id,
    },

    /// Entry for a compressed data blob
    #[brw(magic(2u8))]
    CompData {
        /// Lengths within a packfile
        len: u32,
        /// Raw blob length without compression/encryption
        len_data: u32,
        /// Id of compressed data blob
        id: Id,
    },

    /// Entry for a compressed tree blob
    #[brw(magic(3u8))]
    CompTree {
        /// Lengths within a packfile
        len: u32,
        /// Raw blob length without compression/encryption
        len_data: u32,
        /// Id of compressed tree blob
        id: Id,
    },
}

impl HeaderEntry {
    /// The length of an uncompressed header entry
    const ENTRY_LEN: u32 = 37;

    /// The length of a compressed header entry
    pub(crate) const ENTRY_LEN_COMPRESSED: u32 = 41;

    /// Read a [`HeaderEntry`] from an [`IndexBlob`]
    ///
    /// # Arguments
    ///
    /// * `blob` - The [`IndexBlob`] to read from
    fn from_blob(blob: &IndexBlob) -> Self {
        let len = blob.location.length;
        let id = *blob.id;
        match (blob.location.uncompressed_length, blob.tpe) {
            (None, BlobType::Data) => Self::Data { len, id },
            (None, BlobType::Tree) => Self::Tree { len, id },
            (Some(len_data), BlobType::Data) => Self::CompData {
                len,
                len_data: len_data.get(),
                id,
            },
            (Some(len_data), BlobType::Tree) => Self::CompTree {
                len,
                len_data: len_data.get(),
                id,
            },
        }
    }

    /// The length of this header entry
    const fn length(&self) -> u32 {
        match &self {
            Self::Data { .. } | Self::Tree { .. } => Self::ENTRY_LEN,
            Self::CompData { .. } | Self::CompTree { .. } => Self::ENTRY_LEN_COMPRESSED,
        }
    }

    /// Convert this header entry into a [`BlobLocation`]
    ///
    /// # Arguments
    ///
    /// * `offset` - The offset of the blob
    fn into_location(self, offset: u32) -> BlobLocation {
        match self {
            Self::Data { len, .. } | Self::Tree { len, .. } => BlobLocation {
                offset,
                length: len,
                uncompressed_length: None,
            },
            Self::CompData { len, len_data, .. } | Self::CompTree { len, len_data, .. } => {
                BlobLocation {
                    offset,
                    length: len,
                    uncompressed_length: NonZeroU32::new(len_data),
                }
            }
        }
    }

    /// Convert this header entry into a [`IndexBlob`]
    ///
    /// # Arguments
    ///
    /// * `offset` - The offset of the blob
    fn into_blob(self, offset: u32) -> IndexBlob {
        match self {
            Self::Tree { id, .. } | Self::CompTree { id, .. } => IndexBlob {
                id: id.into(),
                tpe: BlobType::Tree,
                location: self.into_location(offset),
            },
            Self::Data { id, .. } | Self::CompData { id, .. } => IndexBlob {
                id: id.into(),
                tpe: BlobType::Data,
                location: self.into_location(offset),
            },
        }
    }
}

/// Header of the pack file
#[derive(Debug, Clone)]
pub struct PackHeader(pub Vec<IndexBlob>);

impl PackHeader {
    /// Create a new [`PackHeader`] from a [`IndexPack`]
    ///
    /// # Arguments
    ///
    /// * `pack` - The binary representation of the pack header
    ///
    /// # Errors
    ///
    /// * If reading the binary representation failed
    pub(crate) fn from_binary(pack: &[u8]) -> PackFileResult<Self> {
        let mut reader = Cursor::new(pack);
        // Use checked arithmetic so a malformed/crafted header with huge `len`
        // fields cannot overflow `offset` (debug panic / release wrap). A header
        // whose entries do not fit in u32 is invalid; reject it.
        let mut offset: u32 = 0;
        let mut blobs = Vec::new();
        loop {
            let blob = match HeaderEntry::read(&mut reader) {
                Ok(entry) => entry.into_blob(offset),
                Err(err) if err.is_eof() => break,
                Err(err) => return Err(PackFileErrorKind::ReadingBinaryRepresentationFailed(err)),
            };
            offset = offset.checked_add(blob.location.length).ok_or(
                PackFileErrorKind::ReadingBinaryRepresentationFailed(binrw::Error::AssertFail {
                    pos: reader.position(),
                    message: "pack header blob length accumulation overflows u32".to_string(),
                }),
            )?;
            blobs.push(blob);
        }
        Ok(Self(blobs))
    }

    /// Read the pack header directly from a packfile using the backend
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to use
    /// * `id` - The id of the packfile
    /// * `size_hint` - The size hint for the pack header
    /// * `pack_size` - The size of the packfile
    ///
    /// # Errors
    ///
    /// * If reading the binary representation failed
    /// * If the header length is too large
    /// * If the header length does not match the header contents
    /// * If the pack size computed from the header does not match the real pack file size
    pub(crate) fn from_file(
        be: &impl DecryptReadBackend,
        id: PackId,
        size_hint: Option<u32>,
        pack_size: u32,
    ) -> RusticResult<Self> {
        // guess the header size from size_hint and pack_size
        // If the guess is too small, we have to re-read. If the guess is too large, we have to have read too much
        // but this should normally not matter too much. So we try to overguess here...
        let size_guess = size_hint.unwrap_or(0);

        // read (guessed) header + length field
        let read_size = size_guess + constants::LENGTH_LEN;
        let offset = pack_size - read_size;
        let mut data = be.read_partial(FileType::Pack, &id, false, offset, read_size)?;

        // get header length from the file
        let size_real = PackHeaderLength::from_binary(&data.split_off(size_guess as usize))
            .map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Internal,
                    "Reading pack header length failed",
                    err,
                )
            })?
            .to_u32();
        trace!("header size: {size_real}");

        if size_real + constants::LENGTH_LEN > pack_size {
            return Err(RusticError::new(
                ErrorKind::Internal,
                "Read header length `{size_real}` + `{length}` is larger than `{pack_size}`!",
            )
            .attach_context("size_real", size_real.to_string())
            .attach_context("pack_size", pack_size.to_string())
            .attach_context("length", constants::LENGTH_LEN.to_string()));
        }

        // now read the header
        let data = if size_real <= size_guess {
            // header was already read
            data.split_off((size_guess - size_real) as usize)
        } else {
            // size_guess was too small; we have to read again
            let offset = pack_size - size_real - constants::LENGTH_LEN;
            be.read_partial(FileType::Pack, &id, false, offset, size_real)?
        };

        let header = Self::from_binary(&be.decrypt(&data)?).map_err(|err| {
            RusticError::with_source(ErrorKind::Internal, "Reading pack header failed.", err)
        })?;

        if header.size() != size_real {
            return Err(RusticError::new(
                ErrorKind::Internal,
                "Read header length doesn't match header contents!",
            )
            .attach_context("size_real", size_real.to_string())
            .attach_context("size_computed", header.size().to_string()));
        }

        if header.pack_size() != pack_size {
            return Err(RusticError::new(
                ErrorKind::Internal,
                "pack size `{size_computed}` computed from header doesn't match real pack file size `{size_real}`!",
            )
            .attach_context("size_real", pack_size.to_string())
            .attach_context("size_computed", header.pack_size().to_string()));
        }

        Ok(header)
    }

    /// Convert this [`PackHeader`] into a [`Vec`] of [`IndexBlob`]s
    // Clippy lint: Destructor for [`PackHeader`] cannot be evaluated at compile time
    #[allow(clippy::missing_const_for_fn)]
    #[must_use]
    pub(crate) fn into_blobs(self) -> Vec<IndexBlob> {
        self.0
    }

    /// Calculate the pack header size from the contained blobs
    fn size(&self) -> u32 {
        PackHeaderRef(&self.0).size()
    }

    /// Calculate the pack size from the contained blobs
    fn pack_size(&self) -> u32 {
        PackHeaderRef(&self.0).pack_size()
    }
}

/// As [`PackHeader`], but utilizing a reference instead
#[derive(Debug, Clone)]
pub struct PackHeaderRef<'a>(pub &'a [IndexBlob]);

impl<'a> PackHeaderRef<'a> {
    /// Create a new [`PackHeaderRef`] from a [`IndexPack`]
    ///
    /// # Arguments
    ///
    /// * `pack` - The [`IndexPack`] to create the [`PackHeaderRef`] from
    #[must_use]
    pub(crate) fn from_index_pack(pack: &'a IndexPack) -> Self {
        Self(&pack.blobs)
    }

    /// Calculate the pack header size from the contained blobs
    #[must_use]
    pub(crate) fn size(&self) -> u32 {
        self.0.iter().fold(constants::COMP_OVERHEAD, |acc, blob| {
            acc + HeaderEntry::from_blob(blob).length()
        })
    }

    /// Calculate the pack size from the contained blobs
    #[must_use]
    pub(crate) fn pack_size(&self) -> u32 {
        self.0.iter().fold(
            constants::COMP_OVERHEAD + constants::LENGTH_LEN,
            |acc, blob| acc + blob.location.length + HeaderEntry::from_blob(blob).length(),
        )
    }

    /// Generate the binary representation of the pack header
    ///
    /// # Errors
    ///
    /// * If writing the binary representation failed
    pub(crate) fn to_binary(&self) -> PackFileResult<Vec<u8>> {
        let mut writer = Cursor::new(Vec::with_capacity(self.size() as usize));
        // collect header entries
        for blob in self.0 {
            HeaderEntry::from_blob(blob)
                .write(&mut writer)
                .map_err(PackFileErrorKind::WritingBinaryRepresentationFailed)?;
        }
        Ok(writer.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::BlobId;

    /// Build a raw `HeaderEntry` wire encoding: magic byte + fields (little-endian).
    /// Uncompressed entries: magic + len(u32) + id(32 raw bytes) = 37 bytes.
    /// Compressed entries: magic + len(u32) + len_data(u32) + id(32) = 41 bytes.
    fn entry(magic: u8, len: u32, id: [u8; 32]) -> Vec<u8> {
        let mut v = vec![magic];
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(&id);
        v
    }

    fn entry_comp(magic: u8, len: u32, len_data: u32, id: [u8; 32]) -> Vec<u8> {
        let mut v = vec![magic];
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(&len_data.to_le_bytes());
        v.extend_from_slice(&id);
        v
    }

    /// A valid single uncompressed-data entry parses to one blob with the right
    /// location, and `into_blobs` preserves it.
    #[test]
    fn pack_header_parses_valid_single_entry() {
        let id = [0xAB; 32];
        // `from_binary` consumes entries until EOF; do NOT append a length field
        // (that is the trailing `PackHeaderLength`, parsed separately by callers).
        let data = entry(0, 100, id);

        let header = PackHeader::from_binary(&data).expect("valid header must parse");
        let blobs = header.into_blobs();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].location.length, 100);
        assert_eq!(blobs[0].location.offset, 0);
        assert_eq!(blobs[0].tpe, BlobType::Data);
    }

    /// An unknown magic byte is a hard error (not silently skipped, not a panic).
    #[test]
    fn pack_header_rejects_unknown_magic() {
        let data = entry(9, 50, [0; 32]);
        let res = PackHeader::from_binary(&data);
        assert!(res.is_err(), "unknown magic must error, got {res:?}");
    }

    /// A truncated entry (fewer bytes than the entry length) errors, does not panic.
    #[test]
    fn pack_header_rejects_truncated_entry() {
        // uncompressed entry needs 37 bytes; give only 10
        let data = entry(0, 50, [0; 32]);
        let data = data[..10].to_vec();
        let res = PackHeader::from_binary(&data);
        assert!(res.is_err(), "truncated entry must error, got {res:?}");
    }

    /// Empty input parses to zero blobs (clean EOF), not an error or panic.
    #[test]
    fn pack_header_empty_input_is_empty() {
        let header = PackHeader::from_binary(&[]).expect("empty input must parse");
        assert_eq!(header.into_blobs().len(), 0);
    }

    /// Multiple entries accumulate offsets correctly (offset of entry N = sum of
    /// preceding lengths).
    #[test]
    fn pack_header_accumulates_offsets() {
        let mut data = entry(0, 10, [1; 32]);
        data.extend_from_slice(&entry(1, 20, [2; 32]).as_slice());
        data.extend_from_slice(&entry_comp(2, 30, 15, [3; 32]).as_slice());

        let header = PackHeader::from_binary(&data).expect("multi-entry header must parse");
        let blobs = header.into_blobs();
        assert_eq!(blobs.len(), 3);
        assert_eq!(blobs[0].location.offset, 0);
        assert_eq!(blobs[1].location.offset, 10);
        assert_eq!(blobs[2].location.offset, 30);
        // compressed entry carries uncompressed_length
        assert_eq!(
            blobs[2].location.uncompressed_length.map(|n| n.get()),
            Some(15)
        );
    }

    /// A huge `len` on an entry must not panic during parse; with the fix the
    /// offset accumulation uses checked arithmetic and the malformed header is
    /// rejected with a clean error. (Without the fix this panics on overflow in
    /// debug builds / wraps in release.) Pins the "valid-length wrong-content"
    /// axis: the danger is in *consumers* of the parsed locations, not the
    /// parser — but the parser must still not blow up on crafted input.
    #[test]
    fn pack_header_huge_len_is_rejected_not_panicking() {
        // Two entries; the second claims a huge length so the accumulation
        // `offset += length` would overflow u32.
        let mut data = entry(0, 10, [1; 32]);
        data.extend_from_slice(&entry(0, u32::MAX, [2; 32]).as_slice());
        let res = std::panic::catch_unwind(|| PackHeader::from_binary(&data));
        assert!(res.is_ok(), "parse with huge len must not panic");
        assert!(
            res.unwrap().is_err(),
            "a header whose lengths overflow u32 must be rejected"
        );
    }

    /// Overflow probe: two entries each with len = u32::MAX / 2 + 1 force the
    /// `offset += length` accumulation to exceed u32. Must be rejected cleanly,
    /// never panic (debug) or silently wrap (release).
    #[test]
    fn pack_header_offset_overflow_is_rejected() {
        let half = (u32::MAX / 2) + 1;
        let mut data = entry(0, half, [1; 32]);
        data.extend_from_slice(&entry(0, half, [2; 32]).as_slice());
        let res = std::panic::catch_unwind(|| PackHeader::from_binary(&data));
        assert!(res.is_ok(), "offset overflow must not panic");
        assert!(
            res.unwrap().is_err(),
            "a header whose accumulated offsets overflow u32 must be rejected"
        );
    }
}
