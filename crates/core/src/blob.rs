pub(crate) mod packer;
pub(crate) mod tree;

use std::{cmp::Ordering, num::NonZeroU32};

use enum_map::{Enum, EnumMap};
use serde_derive::{Deserialize, Serialize};
use smallvec::{SmallVec, smallvec};

use crate::{
    crypto::hasher::hash,
    define_new_id_struct,
    error::{ErrorKind, RusticError, RusticResult},
};

pub(super) mod constants {
    /// The maximum size of pack-part which is read at once from the backend.
    /// (needed to limit the memory size used for large backends)
    pub(crate) const LIMIT_PACK_READ: u32 = 40 * 1024 * 1024; // 40 MiB
    /// The maximum size of holes which are still read when repacking
    pub(crate) const MAX_HOLESIZE: u32 = 256 * 1024; // 256 kiB
}

/// All [`BlobType`]s which are supported by the repository
pub const ALL_BLOB_TYPES: [BlobType; 2] = [BlobType::Tree, BlobType::Data];

#[derive(
    Serialize,
    Deserialize,
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Enum,
    derive_more::Display,
)]
/// The type a `blob` or a `packfile` can have
pub enum BlobType {
    #[serde(rename = "tree")]
    /// This is a tree blob
    Tree,
    #[serde(rename = "data")]
    /// This is a data blob
    Data,
}

impl BlobType {
    /// Defines the cacheability of a [`BlobType`]
    ///
    /// # Returns
    ///
    /// `true` if the [`BlobType`] is cacheable, `false` otherwise
    #[must_use]
    pub(crate) const fn is_cacheable(self) -> bool {
        match self {
            Self::Tree => true,
            Self::Data => false,
        }
    }
}

pub type BlobTypeMap<T> = EnumMap<BlobType, T>;

/// Initialize is a new trait to define the method `init()` for a [`BlobTypeMap`]
pub trait Initialize<T: Default + Sized> {
    /// Initialize a [`BlobTypeMap`] by processing a given function for each [`BlobType`]
    fn init<F: FnMut(BlobType) -> T>(init: F) -> BlobTypeMap<T>;
}

impl<T: Default> Initialize<T> for BlobTypeMap<T> {
    /// Initialize a [`BlobTypeMap`] by processing a given function for each [`BlobType`]
    ///
    /// # Arguments
    ///
    /// * `init` - The function to process for each [`BlobType`]
    ///
    /// # Returns
    ///
    /// A [`BlobTypeMap`] with the result of the function for each [`BlobType`]
    fn init<F: FnMut(BlobType) -> T>(mut init: F) -> Self {
        let mut btm = Self::default();
        for i in 0..BlobType::LENGTH {
            let bt = BlobType::from_usize(i);
            btm[bt] = init(bt);
        }
        btm
    }
}

define_new_id_struct!(BlobId, "blob");

impl BlobId {
    /// Checks that a blob's plaintext hashes to this id.
    ///
    /// A blob is named by the SHA-256 hash of its plaintext. Its MAC only proves the repository's
    /// key wrote it, so another valid blob of the same repository at the place the index gives,
    /// by a storage or sync fault, would otherwise be read as this one.
    ///
    /// # Errors
    ///
    /// * If the hash of `data` is not this id, as a verification error with code `C004`.
    pub(crate) fn verify(&self, data: &[u8]) -> RusticResult<()> {
        let computed = hash(data);
        if computed == **self {
            return Ok(());
        }
        Err(RusticError::new(
            ErrorKind::Verification,
            "Verification failed: the content of blob {id} does not match its id (computed hash: {computed}). The pack holding it may be corrupted or misplaced. Please check the backend and run `rustic check --read-data`.",
        )
        .attach_context("id", self.to_string())
        .attach_context("computed", computed.to_string())
        .attach_error_code("C004"))
    }
}

/// A marker trait for Ids which identify Blobs in pack files
pub trait PackedId: Copy + Into<BlobId> + From<BlobId> {
    /// The `BlobType` of the blob identified by the Id
    const TYPE: BlobType;
}

#[macro_export]
/// Generate newtypes for `Id`s identifying packed blobs
macro_rules! impl_blobid {
    ($a:ident, $b: expr) => {
        $crate::define_new_id_struct!($a, concat!("blob of type", stringify!($b)));
        impl From<$crate::blob::BlobId> for $a {
            fn from(id: $crate::blob::BlobId) -> Self {
                (*id).into()
            }
        }
        impl From<$a> for $crate::blob::BlobId {
            fn from(id: $a) -> Self {
                (*id).into()
            }
        }
        impl $crate::blob::PackedId for $a {
            const TYPE: $crate::blob::BlobType = $b;
        }
    };
}

impl_blobid!(DataId, BlobType::Data);

/// `BlobLocation` contains information about a blob within a pack
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobLocation {
    /// The offset of the blob within the pack
    pub offset: u32,
    /// The length of the blob
    pub length: u32,
    /// The uncompressed length of the blob
    pub uncompressed_length: Option<NonZeroU32>,
}

impl PartialOrd<Self> for BlobLocation {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BlobLocation {
    fn cmp(&self, other: &Self) -> Ordering {
        self.offset.cmp(&other.offset)
    }
}

impl BlobLocation {
    /// Get the length of the data contained in this blob
    ///
    /// The `length` originates from repository metadata and may be corrupt. A blob that is
    /// shorter than the encryption overhead of 32 bytes is reported as empty instead of
    /// underflowing; reading such a blob fails later when decrypting.
    pub const fn data_length(&self) -> u32 {
        match self.uncompressed_length {
            None => self.length.saturating_sub(32),
            Some(length) => NonZeroU32::get(length),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BlobLocations<T> {
    pub offset: u32,
    pub length: u32,
    pub blobs: SmallVec<[(BlobLocation, T); 1]>,
}

impl<T: Eq + PartialEq> PartialOrd<Self> for BlobLocations<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: Eq> Ord for BlobLocations<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.offset.cmp(&other.offset)
    }
}

impl<T> BlobLocations<T> {
    pub fn length(&self) -> u32 {
        self.blobs.iter().map(|bl| bl.0.length).sum()
    }

    pub fn from_blob_location(location: BlobLocation, target: T) -> Self {
        Self {
            offset: location.offset,
            length: location.length,
            blobs: smallvec![(location, target)],
        }
    }
    pub fn can_coalesce(&self, other: &Self) -> bool {
        // offsets and lengths stem from the index and are not trusted: never coalesce if they overflow
        let (Some(end), Some(other_end)) = (
            self.offset.checked_add(self.length),
            other.offset.checked_add(other.length),
        ) else {
            return false;
        };

        // if the blobs are (almost) contiguous and we don't trespass the limit, blobs can be read in one partial read
        other.offset >= end
            && other.offset - end <= constants::MAX_HOLESIZE
            && other_end - self.offset <= constants::LIMIT_PACK_READ
    }

    pub fn append(mut self, mut other: Self) -> Self {
        self.length = other.offset + other.length - self.offset; // read till the end of other
        self.blobs.append(&mut other.blobs);
        self
    }

    #[allow(clippy::result_large_err)]
    /// coalesce two `BlobLocations` if possible
    pub fn coalesce(self, other: Self) -> Result<Self, (Self, Self)> {
        if self.can_coalesce(&other) {
            Ok(self.append(other))
        } else {
            Err((self, other))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(12, 123, 0, 123, None)] // second before first
    #[case(12, 123, 12, 123, None)] // second overlaps
    #[case(12, 123, 134, 123, None)] // second still overlaps
    #[case(12, 123, 135, 123, Some(246))] // second contiguous to first => OK
    #[case(12, 123, 136, 123, Some(247))] // small hole => OK
    #[case(12, 123, 135 + constants::MAX_HOLESIZE, 123, Some(246 + constants::MAX_HOLESIZE))] // maximum hole => OK
    #[case(12, 123, 136 + constants::MAX_HOLESIZE, 123, None)] // hole too large
    #[case(12, constants::LIMIT_PACK_READ - 15, constants::LIMIT_PACK_READ - 3, 15, Some(constants::LIMIT_PACK_READ))] // maximum length
    #[case(12, constants::LIMIT_PACK_READ - 15, constants::LIMIT_PACK_READ - 3, 16, None)] // exceeds limit to read
    #[case(12, constants::LIMIT_PACK_READ - 15, constants::LIMIT_PACK_READ, 12, Some(constants::LIMIT_PACK_READ))] // maximum length with hole
    #[case(12, constants::LIMIT_PACK_READ - 15, constants::LIMIT_PACK_READ + 1, 12, None)] // exceeds limit
    #[case(u32::MAX - 10, 5, u32::MAX - 3, 2, Some(9))] // near the end of the u32 range => OK
    #[case(u32::MAX - 10, 5, u32::MAX - 3, 4, None)] // end of second overflows u32
    #[case(u32::MAX - 5, 10, u32::MAX, 1, None)] // end of first overflows u32
    #[case(0, u32::MAX, u32::MAX, 1, None)] // end of second overflows u32
    fn test_coalesce(
        #[case] offset1: u32,
        #[case] length1: u32,
        #[case] offset2: u32,
        #[case] length2: u32,
        #[case] expected: Option<u32>,
    ) {
        // helper to create BlobLocations
        let bl = |offset, length| {
            BlobLocations::from_blob_location(
                BlobLocation {
                    offset,
                    length,
                    uncompressed_length: None,
                },
                (),
            )
        };

        let coalesced_length = bl(offset1, length1)
            .coalesce(bl(offset2, length2))
            .ok()
            .map(|bl| bl.length);
        assert_eq!(coalesced_length, expected);
    }

    #[rstest]
    #[case(0, None, 0)] // corrupt: shorter than the encryption overhead
    #[case(31, None, 0)] // corrupt: one byte short of the encryption overhead
    #[case(32, None, 0)] // empty blob
    #[case(33, None, 1)]
    #[case(1000, None, 968)]
    #[case(0, NonZeroU32::new(7), 7)] // compressed blobs report their uncompressed length
    #[case(1000, NonZeroU32::new(7), 7)]
    fn test_data_length(
        #[case] length: u32,
        #[case] uncompressed_length: Option<NonZeroU32>,
        #[case] expected: u32,
    ) {
        let location = BlobLocation {
            offset: 0,
            length,
            uncompressed_length,
        };
        assert_eq!(location.data_length(), expected);
    }

    #[test]
    fn test_data_length_from_untrusted_index() {
        // `length` comes straight from the (untrusted) index file
        let location: BlobLocation =
            serde_json::from_str(r#"{"offset":0,"length":5}"#).expect("valid json");
        assert_eq!(location.uncompressed_length, None);
        assert_eq!(location.data_length(), 0);
    }
}
