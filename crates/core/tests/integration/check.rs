use anyhow::Result;
use insta::assert_debug_snapshot;
use rstest::rstest;
use tempfile::tempdir;

use rustic_core::CheckOptions;

use crate::repo_from_fixture;

#[rstest]
#[case("repo-data-missing.tar.gz")]
#[case("repo-duplicates.tar.gz")]
// #[case("repo-index-missing-blob.tar.gz")] TODO: Activate when paths are identical for unix/windows
#[case("repo-index-missing.tar.gz")]
#[case("repo-mixed.tar.gz")]
#[case("repo-obsolete-index.tar.gz")]
#[case("repo-unreferenced-data.tar.gz")]
#[case("repo-unused-data-missing.tar.gz")]
fn test_check(#[case] repo_file: &str) -> Result<()> {
    // unpack repo
    let dir = tempdir()?;
    let repo = repo_from_fixture(&dir, repo_file)?;

    let opts = CheckOptions::default().read_data(true);
    let check_results = repo.check(opts)?;
    assert_debug_snapshot!(repo_file, check_results);

    Ok(())
}

/// A backend that answers a range reaching past the end of a file with the bytes it has, as an
/// HTTP server does.
#[derive(Debug)]
struct Clipping(rustic_testing::backend::in_memory_backend::InMemoryBackend);

impl rustic_core::ReadBackend for Clipping {
    fn location(&self) -> String {
        self.0.location()
    }

    fn list_with_size(
        &self,
        tpe: rustic_core::FileType,
    ) -> rustic_core::RusticResult<Vec<(rustic_core::Id, u32)>> {
        self.0.list_with_size(tpe)
    }

    fn read_full(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
    ) -> rustic_core::RusticResult<bytes::Bytes> {
        self.0.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        _cacheable: bool,
        offset: u32,
        length: u32,
    ) -> rustic_core::RusticResult<bytes::Bytes> {
        let file = self.0.read_full(tpe, id)?;
        let start = file.len().min(offset as usize);
        let end = file.len().min(offset as usize + length as usize);
        Ok(file.slice(start..end))
    }

    fn warmup_path(&self, tpe: rustic_core::FileType, id: &rustic_core::Id) -> String {
        self.0.warmup_path(tpe, id)
    }
}

impl rustic_core::WriteBackend for Clipping {
    fn create(&self) -> rustic_core::RusticResult<()> {
        self.0.create()
    }

    fn write_bytes(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
        content: rustic_core::BytesList,
    ) -> rustic_core::RusticResult<()> {
        self.0.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
    ) -> rustic_core::RusticResult<()> {
        self.0.remove(tpe, id, cacheable)
    }
}

/// Read data reports a truncated pack a server answers short, and a restore of its file fails:
/// neither slices past the bytes it got.
#[test]
fn test_a_truncated_pack_a_server_answers_short_is_an_error() -> Result<()> {
    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, FileType, KeyOptions, LocalDestination,
        LsOptions, PathList, ReadBackend, Repository, RepositoryBackends, RepositoryOptions,
        RestoreOptions, WriteBackend,
        repofile::{BlobType, IndexFile, MasterKey, SnapshotFile},
    };
    use rustic_testing::backend::in_memory_backend::InMemoryBackend;

    let be = std::sync::Arc::new(Clipping(InMemoryBackend::new()));
    let backends = RepositoryBackends::new(be.clone(), None);
    let key = Credentials::Masterkey(MasterKey::new());
    let opts = RepositoryOptions::default().no_cache(true);
    let _ = Repository::new(&opts, &backends)?.init(
        &key,
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    let source = tempdir()?;
    std::fs::write(source.path().join("file.txt"), b"content")?;
    let snapshot = Repository::new(&opts, &backends)?
        .open(&key)?
        .to_indexed_ids()?
        .backup(
            &BackupOptions::default(),
            &PathList::from_iter(Some(source.path().to_path_buf())),
            SnapshotFile::default(),
        )?;
    let repo = Repository::new(&opts, &backends)?.open(&key)?;
    let mut packs = Vec::new();
    for file in repo.stream_files::<IndexFile>()? {
        packs.extend(file?.1.packs);
    }
    let pack = packs
        .iter()
        .find(|p| p.blob_type() == BlobType::Data)
        .expect("a data pack");
    // cut within the pack's one blob
    let bytes = be.read_full(FileType::Pack, &pack.id)?;
    be.remove(FileType::Pack, &pack.id, false)?;
    be.write_bytes(FileType::Pack, &pack.id, false, bytes.slice(..10).into())?;

    let results = repo.check(CheckOptions::default().read_data(true))?;

    let reported = format!("{results:?}");
    assert!(
        reported.contains(&format!("ErrorReadingPack {{ id: {:?}", pack.id)),
        "the read of the truncated pack is not reported: {reported}"
    );

    let repo = repo.to_indexed()?;
    let node = repo.node_from_snapshot_path(&snapshot.id.to_string(), |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    let target = tempdir()?;
    let dest = LocalDestination::new(target.path().to_str().unwrap(), true, false)?;
    let opts = RestoreOptions::default();
    let plan = repo.prepare_restore(&opts, ls.clone(), &dest, false)?;
    assert!(
        repo.restore(plan, &opts, ls, &dest).is_err(),
        "a restore from a truncated pack succeeds"
    );
    Ok(())
}

/// An in-memory repository without a cache for the read-data tests: what opens it, backs up
/// a folder into it with a client of its own, and damages its packs.
struct ReadDataRepo {
    be: std::sync::Arc<rustic_testing::backend::in_memory_backend::InMemoryBackend>,
    backends: rustic_core::RepositoryBackends,
    key: rustic_core::repofile::MasterKey,
}

impl ReadDataRepo {
    fn new() -> Result<Self> {
        use rustic_core::{
            ConfigOptions, Credentials, KeyOptions, Repository, RepositoryBackends,
            RepositoryOptions, repofile::MasterKey,
        };
        let be =
            std::sync::Arc::new(rustic_testing::backend::in_memory_backend::InMemoryBackend::new());
        let backends = RepositoryBackends::new(be.clone(), None);
        let key = MasterKey::new();
        let _ = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?.init(
            &Credentials::Masterkey(key.clone()),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?;
        Ok(Self { be, backends, key })
    }

    fn open(&self) -> Result<rustic_core::Repository<rustic_core::OpenStatus>> {
        use rustic_core::{Credentials, Repository, RepositoryOptions};
        Ok(
            Repository::new(&RepositoryOptions::default().no_cache(true), &self.backends)?
                .open(&Credentials::Masterkey(self.key.clone()))?,
        )
    }

    /// Every pack of every index file.
    fn index_packs(&self) -> Result<Vec<rustic_core::repofile::IndexPack>> {
        let mut packs = Vec::new();
        for file in self
            .open()?
            .stream_files::<rustic_core::repofile::IndexFile>()?
        {
            packs.extend(file?.1.packs);
        }
        Ok(packs)
    }

    /// The indexed packs of `tpe` that are not in `before`.
    fn added(
        &self,
        before: &[rustic_core::repofile::IndexPack],
        tpe: rustic_core::repofile::BlobType,
    ) -> Result<Vec<rustic_core::repofile::IndexPack>> {
        Ok(self
            .index_packs()?
            .into_iter()
            .filter(|p| p.blob_type() == tpe && !before.iter().any(|b| b.id == p.id))
            .collect())
    }

    /// Replaces a pack's bytes by what `change` makes of them, keeping its id.
    fn rewrite(
        &self,
        pack: &rustic_core::repofile::IndexPack,
        change: impl FnOnce(&mut Vec<u8>),
    ) -> Result<()> {
        use rustic_core::{FileType, ReadBackend, WriteBackend};
        let mut bytes = self.be.read_full(FileType::Pack, &pack.id)?.to_vec();
        change(&mut bytes);
        self.be.remove(FileType::Pack, &pack.id, false)?;
        self.be
            .write_bytes(FileType::Pack, &pack.id, false, bytes.into())?;
        Ok(())
    }

    /// Flips the first byte of every blob of a pack.
    fn damage_blobs(&self, pack: &rustic_core::repofile::IndexPack) -> Result<()> {
        self.rewrite(pack, |bytes| {
            for blob in &pack.blobs {
                bytes[blob.location.offset as usize] ^= 0xff;
            }
        })
    }
}

/// A folder holding `sub/file.bin` of 64 KiB, the bytes of `seed`.
fn read_data_source(seed: u8) -> Result<tempfile::TempDir> {
    let source = tempdir()?;
    std::fs::create_dir(source.path().join("sub"))?;
    let bytes: Vec<u8> = (0..65_536_u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13).to_le_bytes()[0] ^ seed)
        .collect();
    std::fs::write(source.path().join("sub/file.bin"), bytes)?;
    Ok(source)
}

fn read_data_paths(source: &tempfile::TempDir) -> rustic_core::PathList {
    rustic_core::PathList::from_iter(Some(source.path().to_path_buf()))
}

/// Asked for the unused packs, read data reads a pack no snapshot references: a forgotten, not
/// yet pruned snapshot's data, which a later backup may reuse.
#[test]
fn test_check_reads_a_pack_no_snapshot_references() -> Result<()> {
    use rustic_core::{BackupOptions, repofile::BlobType, repofile::SnapshotFile};
    let repo = ReadDataRepo::new()?;
    let (kept, forgotten) = (read_data_source(1)?, read_data_source(2)?);
    let _ = repo.open()?.to_indexed_ids()?.backup(
        &BackupOptions::default(),
        &read_data_paths(&kept),
        SnapshotFile::default(),
    )?;
    let before = repo.index_packs()?;
    let snapshot = repo.open()?.to_indexed_ids()?.backup(
        &BackupOptions::default(),
        &read_data_paths(&forgotten),
        SnapshotFile::default(),
    )?;
    let data = repo.added(&before, BlobType::Data)?;
    assert_eq!(data.len(), 1);
    repo.open()?.delete_snapshots(&[snapshot.id])?;
    repo.damage_blobs(&data[0])?;

    let opts = CheckOptions::default().read_data(true);
    let id = data[0].id.to_hex().to_string();
    let reported = format!("{:?}", repo.open()?.check(opts)?);
    assert!(
        !reported.contains(&id),
        "a pack no snapshot references is read unasked: {reported}"
    );
    let reported = format!("{:?}", repo.open()?.check(opts.read_data_unused(true))?);
    assert!(
        reported.contains(&id),
        "the damaged unreferenced pack is not reported: {reported}"
    );
    Ok(())
}

/// Asked for the unused packs, read data reads both copies of a blob two clients wrote at once, not only the one the
/// index picks for a read.
#[test]
fn test_check_reads_both_copies_of_a_duplicate_blob() -> Result<()> {
    use rustic_core::{BackupOptions, repofile::BlobType, repofile::SnapshotFile};
    let repo = ReadDataRepo::new()?;
    let source = read_data_source(1)?;
    // both clients load the index before either backs up
    let clients = [
        repo.open()?.to_indexed_ids()?,
        repo.open()?.to_indexed_ids()?,
    ];
    let before = repo.index_packs()?;
    for client in clients {
        let _ = client.backup(
            &BackupOptions::default(),
            &read_data_paths(&source),
            SnapshotFile::default(),
        )?;
    }
    let data = repo.added(&before, BlobType::Data)?;
    assert_eq!(data.len(), 2, "both clients wrote the data blob");
    for pack in &data {
        repo.damage_blobs(pack)?;
    }

    let results = repo.open()?.check(
        CheckOptions::default()
            .read_data(true)
            .read_data_unused(true),
    )?;

    let reported = format!("{results:?}");
    for pack in &data {
        assert!(
            reported.contains(&pack.id.to_hex().to_string()),
            "the damaged copy in {} is not reported: {reported}",
            pack.id
        );
    }
    Ok(())
}

/// Read data reads a pack holding only a snapshot's root tree, which no node names: its blob
/// is intact, so only reading the whole pack finds its damaged header.
#[test]
fn test_check_reads_a_pack_holding_only_a_root_tree() -> Result<()> {
    use rustic_core::{BackupOptions, repofile::BlobType, repofile::SnapshotFile};
    let repo = ReadDataRepo::new()?;
    let source = read_data_source(1)?;
    std::fs::write(source.path().join("top.txt"), b"one")?;
    // the source is the snapshot's root, so a change at its top writes the root tree alone
    let opts = BackupOptions::default().as_path(std::path::PathBuf::from("/"));
    let _ = repo.open()?.to_indexed_ids()?.backup(
        &opts,
        &read_data_paths(&source),
        SnapshotFile::default(),
    )?;
    std::fs::write(source.path().join("top.txt"), b"two")?;
    let before = repo.index_packs()?;
    let second = repo.open()?.to_indexed_ids()?.backup(
        &opts,
        &read_data_paths(&source),
        SnapshotFile::default(),
    )?;
    let trees = repo.added(&before, BlobType::Tree)?;
    assert_eq!(trees.len(), 1);
    let blobs: Vec<_> = trees[0].blobs.iter().map(|b| *b.id).collect();
    assert_eq!(
        blobs,
        vec![*second.tree],
        "the pack holds the root tree alone"
    );
    repo.rewrite(&trees[0], |bytes| {
        let at = bytes.len() - 5;
        bytes[at] ^= 0xff;
    })?;

    let results = repo
        .open()?
        .check(CheckOptions::default().read_data(true))?;

    let reported = format!("{results:?}");
    assert!(
        reported.contains(&trees[0].id.to_hex().to_string()),
        "the root tree's pack with a damaged header is not reported: {reported}"
    );
    Ok(())
}

/// A repository where a client whose index predates another client's prune backed up again,
/// reusing blobs that only the packs the prune marked hold. The backend, the client and the
/// marked packs.
fn backup_reusing_marked_packs() -> Result<(
    std::sync::Arc<rustic_testing::backend::in_memory_backend::InMemoryBackend>,
    rustic_core::Repository<rustic_core::OpenStatus>,
    Vec<rustic_core::repofile::IndexPack>,
)> {
    use std::{fs, sync::Arc};

    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, KeyOptions, PathList, PruneOptions, Repository,
        RepositoryBackends, RepositoryOptions,
        repofile::{IndexFile, MasterKey, SnapshotFile},
    };
    use rustic_testing::backend::in_memory_backend::InMemoryBackend;

    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let key = MasterKey::new();
    let opts = RepositoryOptions::default().no_cache(true);
    let open = || Repository::new(&opts, &backends)?.open(&Credentials::Masterkey(key.clone()));
    let _ = Repository::new(&opts, &backends)?.init(
        &Credentials::Masterkey(key.clone()),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    let source = tempdir()?;
    fs::create_dir(source.path().join("sub"))?;
    fs::write(source.path().join("sub/file.txt"), b"content")?;
    let paths = PathList::from_iter(Some(source.path().to_path_buf()));
    let first = open()?.to_indexed_ids()?.backup(
        &BackupOptions::default(),
        &paths,
        SnapshotFile::default(),
    )?;

    // client 1 loads the index
    let client_1 = open()?.to_indexed_ids()?;

    // client 2 forgets the snapshot and prunes, which marks its packs
    let client_2 = open()?;
    client_2.delete_snapshots(&[first.id])?;
    let prune = PruneOptions::default();
    let plan = client_2.prune_plan(&prune)?;
    client_2.prune(&prune, plan)?;
    let mut marked = Vec::new();
    for file in open()?.stream_files::<IndexFile>()? {
        let (_, file) = file?;
        marked.extend(file.packs_to_delete);
        marked.extend(file.packs_to_recover);
    }
    assert!(!marked.is_empty(), "prune marked the packs");

    // client 1 backs up the same data with one file more, reusing the marked blobs
    fs::write(source.path().join("new.txt"), b"new")?;
    let _ = client_1.backup(&BackupOptions::default(), &paths, SnapshotFile::default())?;
    Ok((be, open()?, marked))
}

/// Blobs that only a marked pack holds are in the index check uses, as in the one every other
/// read uses: check finds nothing wrong.
#[test]
fn test_check_accepts_blobs_that_only_a_marked_pack_holds() -> Result<()> {
    let (_, repo, _) = backup_reusing_marked_packs()?;

    let results = repo.check(CheckOptions::default().read_data(true))?;

    assert!(results.is_ok().is_ok(), "{results:?}");
    Ok(())
}

/// Read data reads a marked pack holding blobs in use.
#[test]
fn test_check_reads_a_marked_pack_holding_blobs_in_use() -> Result<()> {
    use rustic_core::{FileType, ReadBackend, WriteBackend, repofile::BlobType};

    let (be, repo, marked) = backup_reusing_marked_packs()?;
    let data = marked
        .iter()
        .find(|p| p.blob_type() == BlobType::Data)
        .expect("a marked data pack");
    let mut bytes = be.read_full(FileType::Pack, &data.id)?.to_vec();
    for blob in &data.blobs {
        bytes[blob.location.offset as usize] ^= 0xff;
    }
    be.remove(FileType::Pack, &data.id, false)?;
    be.write_bytes(FileType::Pack, &data.id, false, bytes.into())?;

    let results = repo.check(CheckOptions::default().read_data(true))?;

    let reported = format!("{results:?}");
    assert!(
        reported.contains(&data.id.to_hex().to_string()),
        "the damaged marked pack is not reported: {reported}"
    );
    Ok(())
}

/// A prune marks a pack no index names, as a stopped backup leaves it, with an index entry that
/// lists no blobs. No read can use such a pack, so reading the unused packs passes over it: it reports neither
/// the intact pack nor a damaged one, while the kept snapshot's packs are still read.
#[test]
fn test_check_passes_over_a_marked_pack_whose_entry_lists_no_blobs() -> Result<()> {
    use std::collections::BTreeSet;

    use rustic_core::{
        BackupOptions, FileType, Id, PruneOptions, ReadBackend, WriteBackend,
        repofile::{BlobType, IndexFile, SnapshotFile},
    };
    let repo = ReadDataRepo::new()?;
    let (kept, stopped) = (read_data_source(1)?, read_data_source(2)?);
    let _ = repo.open()?.to_indexed_ids()?.backup(
        &BackupOptions::default(),
        &read_data_paths(&kept),
        SnapshotFile::default(),
    )?;
    let kept_packs = repo.index_packs()?;
    let index_before: BTreeSet<Id> = repo.be.list(FileType::Index)?.into_iter().collect();
    let snapshot = repo.open()?.to_indexed_ids()?.backup(
        &BackupOptions::default(),
        &read_data_paths(&stopped),
        SnapshotFile::default(),
    )?;
    let unindexed = repo.added(&kept_packs, BlobType::Data)?;
    assert_eq!(unindexed.len(), 1);
    // without its snapshot and index the second backup is one stopped before it wrote them
    repo.open()?.delete_snapshots(&[snapshot.id])?;
    for id in repo.be.list(FileType::Index)? {
        if !index_before.contains(&id) {
            repo.be.remove(FileType::Index, &id, false)?;
        }
    }
    let client = repo.open()?;
    let prune = PruneOptions::default();
    let plan = client.prune_plan(&prune)?;
    client.prune(&prune, plan)?;
    let mut marked = Vec::new();
    for file in repo.open()?.stream_files::<IndexFile>()? {
        marked.extend(file?.1.packs_to_delete);
    }
    let entry = marked
        .iter()
        .find(|p| p.id == unindexed[0].id)
        .expect("the prune marked the unindexed pack");
    assert!(entry.blobs.is_empty(), "the entry lists no blobs");
    let check = || -> Result<_> {
        Ok(repo.open()?.check(
            CheckOptions::default()
                .read_data(true)
                .read_data_unused(true),
        )?)
    };

    let intact = check()?;
    assert!(intact.0.is_empty(), "the intact pack: {intact:?}");

    // `unindexed` still has the blobs the marked entry lacks
    repo.damage_blobs(&unindexed[0])?;
    let damaged = check()?;
    assert!(damaged.0.is_empty(), "the damaged pack: {damaged:?}");

    let kept_data = kept_packs
        .iter()
        .find(|p| p.blob_type() == BlobType::Data)
        .expect("the kept snapshot's data pack");
    repo.damage_blobs(kept_data)?;
    let reported = format!("{:?}", check()?);
    assert!(
        reported.contains(&kept_data.id.to_hex().to_string()),
        "the kept snapshot's damaged pack is not reported: {reported}"
    );
    Ok(())
}

/// A local repository with one snapshot whose tree pack is cut to one byte, checked with a cold
/// cache or none. The pack's id, what check returned (`None` when it did not return within 60 s)
/// and whether the cache holds a copy of the pack afterwards.
fn check_with_a_truncated_tree_pack(cached: bool) -> Result<(String, Option<String>, bool)> {
    use std::{fs, sync::Arc, sync::mpsc, thread, time::Duration};

    use rustic_backend::LocalBackend;
    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, KeyOptions, PathList, Repository,
        RepositoryBackends, RepositoryOptions,
        repofile::{BlobType, IndexFile, MasterKey, SnapshotFile},
    };

    let dir = tempdir()?;
    let repo_dir = dir.path().join("repo");
    let source = tempdir()?;
    fs::create_dir(source.path().join("sub"))?;
    fs::write(source.path().join("sub/file.txt"), b"content")?;
    let key = MasterKey::new();
    let backends = || -> Result<RepositoryBackends> {
        Ok(RepositoryBackends::new(
            Arc::new(LocalBackend::new(repo_dir.to_str().unwrap(), None)?),
            None,
        ))
    };
    let uncached = RepositoryOptions::default().no_cache(true);
    let _ = Repository::new(&uncached, &backends()?)?
        .init(
            &Credentials::Masterkey(key.clone()),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?
        .to_indexed_ids()?
        .backup(
            &BackupOptions::default(),
            &PathList::from_iter(Some(source.path().to_path_buf())),
            SnapshotFile::default(),
        )?;

    let repo =
        Repository::new(&uncached, &backends()?)?.open(&Credentials::Masterkey(key.clone()))?;
    let mut tree_packs = Vec::new();
    for file in repo.stream_files::<IndexFile>()? {
        for pack in file?.1.packs {
            if pack.blob_type() == BlobType::Tree {
                tree_packs.push(pack.id);
            }
        }
    }
    assert_eq!(tree_packs.len(), 1);
    let hex = tree_packs[0].to_hex().to_string();
    let path = repo_dir.join("data").join(&hex[0..2]).join(&hex);
    fs::write(&path, &fs::read(&path)?[..1])?;

    // a cold cache, so the tree read misses it and reads the whole pack
    let cache = tempdir()?;
    let opts = if cached {
        RepositoryOptions::default().cache_dir(cache.path().to_path_buf())
    } else {
        uncached
    };
    let repo = Repository::new(&opts, &backends()?)?.open(&Credentials::Masterkey(key))?;

    let (tx, rx) = mpsc::channel();
    let _ = thread::spawn(move || {
        let results = repo
            .check(CheckOptions::default())
            .map_or_else(|err| format!("check failed: {err}"), |r| format!("{r:?}"));
        _ = tx.send(results);
    });
    let results = rx.recv_timeout(Duration::from_secs(60)).ok();
    let cached_copy = walkdir(cache.path()).iter().any(|p| p.ends_with(&hex));
    Ok((hex, results, cached_copy))
}

/// Every file below `dir`.
fn walkdir(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walkdir(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// A tree pack shorter than its index entry is reported, and check returns: a tree read through
/// the cache must not panic a tree loader and leave the walk waiting forever. Without a cache the
/// backend's short read is the error.
#[rstest]
#[case::cached(true)]
#[case::uncached(false)]
fn test_check_reports_a_truncated_tree_pack_and_returns(#[case] cached: bool) -> Result<()> {
    let (pack, results, cached_copy) = check_with_a_truncated_tree_pack(cached)?;

    let results = results.expect("check returned within 60 s");
    assert!(results.contains(&pack), "{results}");
    assert!(results.contains("ErrorCheckingTrees"), "{results}");
    assert!(!cached_copy, "the truncated pack was cached");
    Ok(())
}
