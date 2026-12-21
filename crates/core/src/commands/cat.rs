use std::path::Path;

use bytes::Bytes;

use crate::{
    backend::{FileType, FindInBackend, ReadBackend, decrypt::DecryptReadBackend},
    blob::{BlobId, BlobType, tree::Tree},
    error::{ErrorKind, RusticError, RusticResult},
    index::ReadIndex,
    repofile::{PackId, SnapshotFile},
    repository::{IndexedFull, IndexedTree, Open, Repository},
};

/// Prints the contents of a file.
///
/// # Type Parameters
///
/// * `P` - The progress bar type.
/// * `S` - The state the repository is in.
///
/// # Arguments
///
/// * `repo` - The repository to read from.
/// * `tpe` - The type of the file.
/// * `id` - The id of the file.
///
/// # Errors
///
/// * If the string is not a valid hexadecimal string
/// * If no id could be found.
/// * If the id is not unique.
///
/// # Returns
///
/// The data read.
pub(crate) fn cat_file<S: Open>(
    repo: &Repository<S>,
    tpe: FileType,
    id: &str,
) -> RusticResult<Bytes> {
    let id = repo.dbe().find_id(tpe, id)?;
    let data = repo.dbe().read_encrypted_full(tpe, &id)?;
    Ok(data)
}

/// Returns the contents of a file as stored, without decryption: a key file (stored as plain
/// JSON) or a pack file (raw bytes), like `restic cat key` and `restic cat pack`.
///
/// # Errors
///
/// * If the id is invalid, not found or not unique, or the file cannot be read.
pub(crate) fn cat_file_raw<S: Open>(
    repo: &Repository<S>,
    tpe: FileType,
    id: &str,
) -> RusticResult<Bytes> {
    let id = repo.dbe().find_id(tpe, id)?;
    if tpe == FileType::Pack {
        // The cold backend holds both data and tree packs.
        repo.warm_up_wait(std::iter::once(PackId::from(id)))?;
        return repo.be_cold.read_full(tpe, &id);
    }
    repo.dbe().read_full(tpe, &id)
}

/// Returns the decrypted contents of a blob of either type, like `restic cat blob`: data
/// blobs are looked up first, then tree blobs.
///
/// # Errors
///
/// * If the id is invalid or no blob with this id is in the index.
pub(crate) fn cat_blob_any<S: IndexedFull>(repo: &Repository<S>, id: &str) -> RusticResult<Bytes> {
    let id: BlobId = id.parse()?;
    let entry = [BlobType::Data, BlobType::Tree]
        .into_iter()
        .find_map(|tpe| repo.index().get_id(tpe, &id))
        .ok_or_else(|| {
            RusticError::new(ErrorKind::InvalidInput, "Blob `{id}` is not in the index.")
                .attach_context("id", id.to_string())
        })?;
    entry.read_data(repo.dbe())
}
// TODO: Add documentation!
///
/// # Type Parameters
///
/// * `P` - The progress bar type.
/// * `S` - The type of the indexed tree.
///
/// # Arguments
///
/// * `repo` - The repository to read from.
/// * `tpe` - The type of the file.
/// * `id` - The id of the file.
///
/// # Errors
///
/// * If the string is not a valid hexadecimal string
pub(crate) fn cat_blob<S: IndexedFull>(
    repo: &Repository<S>,
    tpe: BlobType,
    id: &str,
) -> RusticResult<Bytes> {
    let id = id.parse()?;
    let data = repo.index().blob_from_backend(repo.dbe(), tpe, &id)?;

    Ok(data)
}

/// Prints the contents of a tree.
///
/// # Type Parameters
///
/// * `P` - The progress bar type.
/// * `S` - The type of the indexed tree.
///
/// # Arguments
///
/// * `repo` - The repository to read from.
/// * `snap` - The snapshot to read from.
/// * `sn_filter` - The filter to apply to the snapshot.
///
/// # Errors
///
/// * If the path is not a directory.
///
/// # Returns
///
/// The data read.
pub(crate) fn cat_tree<S: IndexedTree>(
    repo: &Repository<S>,
    snap: &str,
    sn_filter: impl FnMut(&SnapshotFile) -> bool + Send + Sync,
) -> RusticResult<Bytes> {
    let (id, path) = snap.split_once(':').unwrap_or((snap, ""));
    let snap = SnapshotFile::from_str(
        repo.dbe(),
        id,
        sn_filter,
        &repo.progress_counter("getting snapshot..."),
    )?;
    let node = Tree::node_from_path(repo.dbe(), repo.index(), snap.tree, Path::new(path))?;
    let id = node.subtree.ok_or_else(|| {
        RusticError::new(
            ErrorKind::InvalidInput,
            "Path `{path}` in Node subtree is not a directory. Please provide a directory path.",
        )
        .attach_context("path", path.to_string())
    })?;
    let data = repo
        .index()
        .blob_from_backend(repo.dbe(), BlobType::Tree, &BlobId::from(*id))?;
    Ok(data)
}
