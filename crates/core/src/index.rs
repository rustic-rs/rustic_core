use std::{sync::Arc, thread::sleep, time::Duration};

use bytes::Bytes;
use log::warn;

use crate::{
    backend::{FileType, decrypt::DecryptReadBackend},
    blob::{BlobId, BlobLocation, BlobType, DataId, tree::TreeId},
    error::{ErrorKind, RusticError, RusticResult},
    index::binarysorted::{Index, IndexCollector, IndexType},
    progress::Progress,
    repofile::{
        indexfile::{IndexBlob, IndexFile},
        packfile::PackId,
    },
};

pub(crate) mod binarysorted;
pub(crate) mod indexer;

/// An entry in the index
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexEntry {
    /// The type of the blob
    pub blob_type: BlobType,
    /// The pack the blob is in
    pub pack: PackId,
    /// The location of the blob in the pack
    pub location: BlobLocation,
}

impl IndexEntry {
    /// Create an [`IndexEntry`] from an [`IndexBlob`]
    ///
    /// # Arguments
    ///
    /// * `blob` - The [`IndexBlob`] to create the [`IndexEntry`] from
    /// * `pack` - The pack the blob is in
    #[must_use]
    pub const fn from_index_blob(blob: &IndexBlob, pack: PackId) -> Self {
        Self {
            blob_type: blob.tpe,
            pack,
            location: blob.location,
        }
    }

    /// Get the blob `id`, described by [`IndexEntry`], from the backend
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `id` - The id of the blob, which its content is checked against
    ///
    /// # Errors
    ///
    /// * If the blob could not be read or decrypted.
    /// * If the blob's content does not hash to `id`.
    pub fn read_data<B: DecryptReadBackend>(&self, be: &B, id: &BlobId) -> RusticResult<Bytes> {
        let data = be.read_encrypted_partial(
            FileType::Pack,
            &self.pack,
            self.blob_type.is_cacheable(),
            self.location,
        )?;
        id.verify(&data)?;

        Ok(data)
    }

    /// Get the length of the data described by the [`IndexEntry`]
    #[must_use]
    pub const fn data_length(&self) -> u32 {
        self.location.data_length()
    }
}

/// The index of the repository
///
/// The index is a list of [`IndexEntry`]s
pub trait ReadIndex {
    /// Get an [`IndexEntry`] from the index
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the blob
    /// * `id` - The id of the blob
    ///
    /// # Returns
    ///
    /// The [`IndexEntry`] - If it exists otherwise `None`
    fn get_id(&self, tpe: BlobType, id: &BlobId) -> Option<IndexEntry>;

    /// Get every [`IndexEntry`] of a blob, those of unmarked packs first
    ///
    /// A blob two clients wrote at once, or a copy wrote again, is in several packs. Every
    /// read of a blob reads it from [`ReadIndex::get_id`]'s entry, and from these only where
    /// that fails, so finding them stays off the common path.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the blob
    /// * `id` - The id of the blob
    ///
    /// # Returns
    ///
    /// Every [`IndexEntry`] of the blob; none if the index does not hold it. The default
    /// returns [`ReadIndex::get_id`]'s entry alone.
    fn get_ids<'a>(
        &'a self,
        tpe: BlobType,
        id: &'a BlobId,
    ) -> impl Iterator<Item = IndexEntry> + 'a {
        self.get_id(tpe, id).into_iter()
    }

    /// Get the total size of all blobs of the given type
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the blobs
    fn total_size(&self, tpe: BlobType) -> u64;

    /// Check if the index contains the given blob - doesn't use marked packfiles
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the blob
    /// * `id` - The id of the blob
    fn has(&self, tpe: BlobType, id: &BlobId) -> bool;

    /// Get a tree from the index
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the tree
    ///
    /// # Returns
    ///
    /// The [`IndexEntry`] of the tree if it exists otherwise `None`
    fn get_tree(&self, id: &TreeId) -> Option<IndexEntry> {
        self.get_id(BlobType::Tree, &BlobId::from(**id))
    }

    /// Get a data blob from the index
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the data blob
    ///
    /// # Returns
    ///
    /// The [`IndexEntry`] of the data blob if it exists otherwise `None`
    fn get_data(&self, id: &DataId) -> Option<IndexEntry> {
        self.get_id(BlobType::Data, &BlobId::from(**id))
    }

    /// Check if the index contains the given tree - doesn't use marked packfiles
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the tree
    ///
    /// # Returns
    ///
    /// `true` if the index contains the tree otherwise `false`
    fn has_tree(&self, id: &TreeId) -> bool {
        self.has(BlobType::Tree, &BlobId::from(**id))
    }

    /// Check if the index contains the given data blob - doesn't use marked packfiles
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the data blob
    ///
    /// # Returns
    ///
    /// `true` if the index contains the data blob otherwise `false`
    fn has_data(&self, id: &DataId) -> bool {
        self.has(BlobType::Data, &BlobId::from(**id))
    }

    /// Get a blob from the backend
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the blob
    /// * `id` - The id of the blob
    ///
    /// # Errors
    ///
    /// * If the blob could not be found in the index
    fn blob_from_backend(
        &self,
        be: &impl DecryptReadBackend,
        tpe: BlobType,
        id: &BlobId,
    ) -> RusticResult<Bytes> {
        self.get_id(tpe, id).map_or_else(
            || {
                Err(RusticError::new(
                    ErrorKind::Internal,
                    "Blob `{id}` with type `{type}` not found in index",
                )
                .attach_context("id", id.to_string())
                .attach_context("type", tpe.to_string()))
            },
            |ie| self.read_blob(be, ie, id),
        )
    }

    /// Read a blob from `entry`, and where that fails, from each other entry the index holds
    /// for it, as restic's `LoadBlob` tries every location of a blob
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `entry` - The entry to read first, as [`ReadIndex::get_id`] gives it
    /// * `id` - The id of the blob, which its content is checked against
    ///
    /// # Errors
    ///
    /// * The error of reading `entry`, if no other entry reads either.
    fn read_blob(
        &self,
        be: &impl DecryptReadBackend,
        entry: IndexEntry,
        id: &BlobId,
    ) -> RusticResult<Bytes> {
        let err = match entry.read_data(be, id) {
            Ok(data) => return Ok(data),
            Err(err) => err,
        };
        for other in self
            .get_ids(entry.blob_type, id)
            .filter(|other| *other != entry)
        {
            match other.read_data(be, id) {
                Ok(data) => {
                    warn!(
                        "reading blob {id} from pack {} failed, read it from pack {}: {}",
                        entry.pack,
                        other.pack,
                        err.display_log()
                    );
                    return Ok(data);
                }
                Err(other_err) => warn!(
                    "reading blob {id} from pack {} failed too: {}",
                    other.pack,
                    other_err.display_log()
                ),
            }
        }
        Err(err)
    }
}

/// A trait for a global index
pub trait ReadGlobalIndex: ReadIndex + Clone + Sync + Send + 'static {}

/// A global index
#[derive(Clone, Debug)]
pub struct GlobalIndex {
    /// The atomic reference counted, sharable index.
    index: Arc<Index>,
}

impl ReadIndex for GlobalIndex {
    fn get_id(&self, tpe: BlobType, id: &BlobId) -> Option<IndexEntry> {
        self.index.get_id(tpe, id)
    }

    fn get_ids<'a>(
        &'a self,
        tpe: BlobType,
        id: &'a BlobId,
    ) -> impl Iterator<Item = IndexEntry> + 'a {
        self.index.get_ids(tpe, id)
    }

    fn total_size(&self, tpe: BlobType) -> u64 {
        self.index.total_size(tpe)
    }

    fn has(&self, tpe: BlobType, id: &BlobId) -> bool {
        self.index.has(tpe, id)
    }
}

impl GlobalIndex {
    /// Create a new [`GlobalIndex`] from an [`Index`]
    ///
    /// # Type Parameters
    ///
    /// * `BE` - The backend type
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `index` - The index to use
    pub fn new_from_index(index: Index) -> Self {
        Self {
            index: Arc::new(index),
        }
    }

    /// Create a new [`GlobalIndex`] from an [`IndexCollector`]
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `p` - The progress tracker
    /// * `collector` - The [`IndexCollector`] to use
    ///
    /// # Errors
    ///
    /// * If the index could not be read
    fn new_from_collector(
        be: &impl DecryptReadBackend,
        p: &Progress,
        mut collector: IndexCollector,
    ) -> RusticResult<Self> {
        p.set_title("reading index...");
        for index in be.stream_all::<IndexFile>(p)? {
            collector.extend(index?.1.all_packs());
        }

        p.finish();

        Ok(Self::new_from_index(collector.into_index()))
    }

    /// Create a new [`GlobalIndex`]
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `p` - The progress tracker
    pub fn new(be: &impl DecryptReadBackend, p: &Progress) -> RusticResult<Self> {
        Self::new_from_collector(be, p, IndexCollector::new(IndexType::Full))
    }

    /// Create a new [`GlobalIndex`] with only full trees
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to read from
    /// * `p` - The progress tracker
    ///
    /// # Errors
    ///
    /// * If the index could not be read
    pub fn only_full_trees(be: &impl DecryptReadBackend, p: &Progress) -> RusticResult<Self> {
        Self::new_from_collector(be, p, IndexCollector::new(IndexType::DataIds))
    }

    /// Convert the `Arc<Index>` to an Index
    pub fn into_index(self) -> Index {
        match Arc::try_unwrap(self.index) {
            Ok(index) => index,
            Err(arc) => {
                // Seems index is still in use; this could be due to some threads using it which didn't yet completely shut down.
                // sleep a bit to let threads using the index shut down, after this index should be available to unwrap
                sleep(Duration::from_millis(100));
                Arc::try_unwrap(arc).expect("index still in use")
            }
        }
    }

    pub(crate) fn drop_data(self) -> Self {
        Self {
            index: Arc::new(self.into_index().drop_data()),
        }
    }
}

impl ReadGlobalIndex for GlobalIndex {}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anyhow::Result;

    use super::*;
    use crate::{
        backend::{MockBackend, decrypt::DecryptBackend},
        crypto::{CryptoKey, aespoly1305::Key, hasher::hash},
        id::Id,
    };

    /// An index entry for `plaintext`, stored encrypted as the whole of a pack.
    fn entry_for(plaintext: &[u8]) -> Result<(DecryptBackend<Key>, IndexEntry)> {
        let key = Key::new();
        let stored = Bytes::from(key.encrypt_data(plaintext)?);
        let location = BlobLocation {
            offset: 0,
            length: u32::try_from(stored.len())?,
            uncompressed_length: None,
        };
        let mut back = MockBackend::new();
        let _ = back
            .expect_read_partial()
            .returning(move |_, _, _, _, _| Ok(stored.clone()));
        let entry = IndexEntry {
            blob_type: BlobType::Tree,
            pack: PackId::from(Id::default()),
            location,
        };
        Ok((DecryptBackend::new(Arc::new(back), key), entry))
    }

    #[test]
    fn read_data_accepts_a_blob_whose_content_is_its_id() -> Result<()> {
        let (be, entry) = entry_for(b"tree")?;
        let data = entry.read_data(&be, &BlobId::from(hash(b"tree")))?;
        assert_eq!(&data[..], b"tree");
        Ok(())
    }

    #[test]
    fn read_data_refuses_a_blob_whose_content_is_another_id() -> Result<()> {
        let (be, entry) = entry_for(b"another tree")?;
        let err = entry
            .read_data(&be, &BlobId::from(hash(b"tree")))
            .unwrap_err();
        assert!(err.is_code("C004"), "{err}");
        Ok(())
    }
}
