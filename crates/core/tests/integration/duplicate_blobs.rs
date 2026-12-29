//! A blob two clients wrote at once is in two packs. Where the copy the index picks fails to
//! read, every read takes the other copy, as restic's `LoadBlob` tries every location of a
//! blob.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;
use rustic_backend::LocalBackend;
use rustic_core::{
    BackupOptions, ConfigOptions, Credentials, FileType, Id, IndexedFullStatus, KeyOptions,
    LocalDestination, LsOptions, OpenStatus, PathList, ReadBackend, Repository, RepositoryBackends,
    RepositoryOptions, RestoreOptions, WriteBackend,
    repofile::{BlobType, IndexFile, IndexPack, MasterKey, SnapshotFile},
};
use tempfile::{TempDir, tempdir};

/// `len` bytes no compressor shrinks, the same for the same seed.
fn noise(mut seed: u64, len: usize) -> Vec<u8> {
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed.to_le_bytes()[0]
        })
        .collect()
}

/// A repository in which two clients that loaded the index before either backed up wrote the
/// same folder, so each of its blobs is in two packs.
struct Duplicated {
    be: Arc<LocalBackend>,
    _repo: TempDir,
    backends: RepositoryBackends,
    key: MasterKey,
    snapshot: SnapshotFile,
    source: TempDir,
}

impl Duplicated {
    fn new() -> Result<Self> {
        let repo = tempdir()?;
        let be = Arc::new(LocalBackend::new(repo.path().to_string_lossy(), [])?);
        let backends = RepositoryBackends::new(be.clone(), None);
        let key = MasterKey::new();
        let _ = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?.init(
            &Credentials::Masterkey(key.clone()),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?;
        let source = tempdir()?;
        fs::create_dir(source.path().join("sub"))?;
        fs::write(source.path().join("sub/file.bin"), noise(1, 65_536))?;
        let mut dup = Self {
            be,
            _repo: repo,
            backends,
            key,
            snapshot: SnapshotFile::default(),
            source,
        };
        let paths = PathList::from_iter(Some(dup.source.path().to_path_buf()));
        let (client_1, client_2) = (dup.open()?.to_indexed_ids()?, dup.open()?.to_indexed_ids()?);
        dup.snapshot =
            client_1.backup(&BackupOptions::default(), &paths, SnapshotFile::default())?;
        let _ = client_2.backup(&BackupOptions::default(), &paths, SnapshotFile::default())?;
        Ok(dup)
    }

    fn open(&self) -> Result<Repository<OpenStatus>> {
        Ok(
            Repository::new(&RepositoryOptions::default().no_cache(true), &self.backends)?
                .open(&Credentials::Masterkey(self.key.clone()))?,
        )
    }

    fn file(&self) -> PathBuf {
        self.source.path().join("sub/file.bin")
    }

    /// The packs holding blob `id` of type `tpe`, as the index files list them.
    fn packs_of(&self, tpe: BlobType, id: &Id) -> Result<BTreeSet<Id>> {
        let mut packs = BTreeSet::new();
        for file in self.open()?.stream_files::<IndexFile>()? {
            let packs_in: Vec<IndexPack> = file?.1.packs;
            packs.extend(
                packs_in
                    .iter()
                    .filter(|p| p.blob_type() == tpe && p.blobs.iter().any(|b| *b.id == *id))
                    .map(|p| *p.id),
            );
        }
        Ok(packs)
    }

    /// Flips every byte of a pack, keeping its size.
    fn damage(&self, pack: &Id) -> Result<()> {
        let bytes: Vec<u8> = self
            .be
            .read_full(FileType::Pack, pack)?
            .iter()
            .map(|b| !b)
            .collect();
        self.be.remove(FileType::Pack, pack, false)?;
        self.be
            .write_bytes(FileType::Pack, pack, false, bytes.into())?;
        Ok(())
    }

    /// The file's one data blob, the pack the index picks for it and the other pack holding it.
    fn data_copies(&self, repo: &Repository<IndexedFullStatus>) -> Result<(Id, Id, Id)> {
        let file = repo.node_from_path(self.snapshot.tree, &self.file())?;
        let blob = file.content.as_ref().unwrap()[0];
        let picked = *repo.get_index_entry(&blob)?.pack;
        let packs = self.packs_of(BlobType::Data, &blob)?;
        assert_eq!(packs.len(), 2, "both clients wrote the data blob");
        let other = *packs.iter().find(|p| **p != picked).unwrap();
        Ok((*blob, picked, other))
    }

    fn restore(&self, repo: &Repository<IndexedFullStatus>, target: &Path) -> Result<Vec<u8>> {
        let node = repo.node_from_snapshot_path(&self.snapshot.id.to_string(), |_| true)?;
        let ls = repo.ls(&node, &LsOptions::default())?;
        let dest = LocalDestination::new(target.to_str().unwrap(), true, false)?;
        let opts = RestoreOptions::default();
        let plan = repo.prepare_restore(&opts, ls.clone(), &dest, false)?;
        repo.restore(plan, &opts, ls, &dest)?;
        Ok(fs::read(
            target
                .join(self.source.path().strip_prefix("/")?)
                .join("sub/file.bin"),
        )?)
    }
}

#[test]
fn a_restore_reads_a_blob_from_its_intact_copy_when_the_picked_one_is_damaged() -> Result<()> {
    let dup = Duplicated::new()?;
    let repo = dup.open()?.to_indexed()?;
    let (_, picked, _) = dup.data_copies(&repo)?;
    dup.damage(&picked)?;

    let target = tempdir()?;
    assert_eq!(dup.restore(&repo, target.path())?, noise(1, 65_536));
    Ok(())
}

#[test]
fn a_restore_reads_a_blob_from_its_other_copy_when_the_picked_pack_is_missing() -> Result<()> {
    let dup = Duplicated::new()?;
    let repo = dup.open()?.to_indexed()?;
    let (_, picked, _) = dup.data_copies(&repo)?;
    dup.be.remove(FileType::Pack, &picked, false)?;

    let target = tempdir()?;
    assert_eq!(dup.restore(&repo, target.path())?, noise(1, 65_536));
    Ok(())
}

#[test]
fn a_blob_read_and_a_dump_read_the_intact_copy_when_the_picked_one_is_damaged() -> Result<()> {
    let dup = Duplicated::new()?;
    let repo = dup.open()?.to_indexed()?;
    let (blob, picked, _) = dup.data_copies(&repo)?;
    dup.damage(&picked)?;

    let read = repo.cat_blob(BlobType::Data, &blob.to_hex())?;
    assert_eq!(read.to_vec(), noise(1, 65_536));
    let file = repo.node_from_path(dup.snapshot.tree, &dup.file())?;
    let mut dumped = Vec::new();
    repo.dump(&file, &mut dumped)?;
    assert_eq!(dumped, noise(1, 65_536));
    Ok(())
}

#[test]
fn a_tree_reads_from_its_intact_copy_when_the_picked_one_is_damaged() -> Result<()> {
    let dup = Duplicated::new()?;
    let repo = dup.open()?.to_indexed()?;
    let root = *dup.snapshot.tree;
    let picked = *repo.get_index_entry(&dup.snapshot.tree)?.pack;
    assert_eq!(
        dup.packs_of(BlobType::Tree, &root)?.len(),
        2,
        "both clients wrote the tree"
    );
    dup.damage(&picked)?;

    let file = repo.node_from_path(dup.snapshot.tree, &dup.file())?;
    assert_eq!(file.meta.size, 65_536);
    Ok(())
}
