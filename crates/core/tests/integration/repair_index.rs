use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use bytes::Bytes;
use tempfile::tempdir;

use rustic_core::{
    BackupOptions, BytesList, CheckOptions, ConfigOptions, Credentials, ErrorKind, FileType, Id,
    KeyOptions, OpenStatus, PathList, ReadBackend, RepairIndexOptions, Repository,
    RepositoryBackends, RepositoryOptions, RusticError, RusticResult, WriteBackend,
    repofile::{IndexFile, MasterKey, SnapshotFile},
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;

/// An in-memory backend that refuses to write index files while told to.
#[derive(Debug)]
struct RefusingIndexWrites {
    inner: InMemoryBackend,
    refuse: AtomicBool,
}

impl ReadBackend for RefusingIndexWrites {
    fn location(&self) -> String {
        self.inner.location()
    }

    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        self.inner.list_with_size(tpe)
    }

    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        self.inner.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        self.inner.read_partial(tpe, id, cacheable, offset, length)
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        self.inner.warmup_path(tpe, id)
    }
}

impl WriteBackend for RefusingIndexWrites {
    fn create(&self) -> RusticResult<()> {
        self.inner.create()
    }

    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        if tpe == FileType::Index && self.refuse.load(Ordering::Relaxed) {
            return Err(RusticError::new(ErrorKind::Backend, "index write refused"));
        }
        self.inner.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(&self, tpe: FileType, id: &Id, cacheable: bool) -> RusticResult<()> {
        self.inner.remove(tpe, id, cacheable)
    }
}

/// A repository of two backups, and so of two index files.
fn repository_with_two_index_files() -> Result<(Arc<RefusingIndexWrites>, Repository<OpenStatus>)> {
    let be = Arc::new(RefusingIndexWrites {
        inner: InMemoryBackend::new(),
        refuse: AtomicBool::new(false),
    });
    let repo = Repository::new(
        &RepositoryOptions::default(),
        &RepositoryBackends::new(be.clone(), None),
    )?
    .init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    let source = tempdir()?;
    let mut repo = repo;
    for name in ["a", "b"] {
        let path = source.path().join(name);
        std::fs::write(&path, name)?;
        let indexed = repo.to_indexed_ids()?;
        _ = indexed.backup(
            &BackupOptions::default(),
            &PathList::from_iter(Some(path)),
            SnapshotFile::default(),
        )?;
        repo = indexed.drop_index();
    }
    assert_eq!(be.list_with_size(FileType::Index)?.len(), 2);
    Ok((be, repo))
}

fn index_ids(be: &RefusingIndexWrites) -> Result<Vec<Id>> {
    let mut ids: Vec<_> = be
        .list_with_size(FileType::Index)?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

#[test]
fn test_repair_index_read_all_keeps_the_index_when_writes_fail() -> Result<()> {
    let (be, repo) = repository_with_two_index_files()?;
    let before = index_ids(&be)?;

    be.refuse.store(true, Ordering::Relaxed);
    let result = repo.repair_index(&RepairIndexOptions::default().read_all(true), false);

    assert!(result.is_err(), "the refused write is returned");
    assert_eq!(index_ids(&be)?, before, "no index file is removed");
    repo.check(CheckOptions::default().read_data(true))?
        .is_ok()?;
    Ok(())
}

#[test]
fn test_repair_index_read_all_replaces_the_index() -> Result<()> {
    let (be, repo) = repository_with_two_index_files()?;
    let before = index_ids(&be)?;

    repo.repair_index(&RepairIndexOptions::default().read_all(true), false)?;

    let after = index_ids(&be)?;
    assert_eq!(after.len(), 1, "one new index file holds every pack");
    assert!(!before.contains(&after[0]), "both old ones are removed");
    repo.check(CheckOptions::default().read_data(true))?
        .is_ok()?;
    Ok(())
}

/// A pack cut shorter than its header, down to less than the header's length field, is removed
/// from the index rather than read past its start.
#[test]
fn test_repair_index_removes_a_pack_shorter_than_its_header() -> Result<()> {
    for size in [0, 3, 4, 20] {
        let (be, repo) = repository_with_two_index_files()?;
        let (id, full) = be.list_with_size(FileType::Pack)?[0];
        let start = be.read_partial(FileType::Pack, &id, false, 0, size)?;
        assert!(size < full);
        be.remove(FileType::Pack, &id, false)?;
        be.write_bytes(FileType::Pack, &id, false, start.into())?;

        repo.repair_index(&RepairIndexOptions::default(), false)?;

        let mut packs = Vec::new();
        for file in repo.stream_files::<IndexFile>()? {
            packs.extend(file?.1.packs.iter().map(|pack| *pack.id));
        }
        assert_eq!(packs.len(), 3, "size {size}");
        assert!(!packs.contains(&id), "size {size}");
    }
    Ok(())
}
