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
        let cacheable = self.blob_type.is_cacheable();
        let read = || -> RusticResult<Bytes> {
            let data =
                be.read_encrypted_partial(FileType::Pack, &self.pack, cacheable, self.location)?;
            id.verify(&data)?;
            Ok(data)
        };
        match read() {
            // A blob that arrives damaged from a cached pack may be the cached copy's
            // damage: the copy is dropped and the blob read from the backend once, as
            // restic's `LoadBlob` forgets a cached pack and reads again.
            // A read the backend failed is not repeated, as the cache had no part in it.
            Err(err)
                if cacheable
                    && err.is_damaged_blob()
                    && be.forget_cached(FileType::Pack, &self.pack) =>
            {
                warn!(
                    "reading a blob from cached pack {} failed, reading it from the backend: {}",
                    self.pack,
                    err.display_log()
                );
                read()
            }
            result => result,
        }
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
            |ie| ie.read_data(be, id),
        )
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
        backend::{
            MockBackend,
            cache::{Cache, CachedBackend},
            decrypt::DecryptBackend,
        },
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

    #[test]
    fn a_read_the_backend_failed_is_not_repeated_past_the_cache() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = Cache::new(Id::random().into(), Some(temp.path().to_path_buf()))?;
        let mut back = MockBackend::new();
        let _ = back
            .expect_read_full()
            .times(1)
            .returning(|_, _| Err(RusticError::new(ErrorKind::Backend, "missing")));
        let back = CachedBackend::new_cache(Arc::new(back), cache);
        let be = DecryptBackend::new(Arc::new(back), Key::new());
        let entry = IndexEntry {
            blob_type: BlobType::Tree,
            pack: PackId::from(Id::default()),
            location: BlobLocation {
                offset: 0,
                length: 40,
                uncompressed_length: None,
            },
        };
        let err = entry
            .read_data(&be, &BlobId::from(hash(b"tree")))
            .unwrap_err();
        assert!(err.to_string().contains("missing"), "{err}");
        Ok(())
    }
}
