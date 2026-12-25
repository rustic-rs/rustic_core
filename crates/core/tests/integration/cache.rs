//! The local cache of snapshot and index files.

use std::{fs, path::Path, path::PathBuf, sync::Arc};

use anyhow::Result;
use rstest::rstest;
use rustic_core::{
    BackupOptions, CheckOptions, ConfigOptions, Credentials, FileType, KeyOptions, ReadBackend,
    Repository, RepositoryBackends, RepositoryOptions,
    repofile::{MasterKey, SnapshotFile},
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;
use tempfile::tempdir;

use super::{TestSource, tar_gz_testdata};

/// Every file below `dir`.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .expect("list a cache folder")
        .flatten()
        .flat_map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                files_below(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// A cached file whose bytes do not hash to its id is read from the repository again and its
/// cached copy replaced, as restic does, so a damaged cache does not fail every later call
/// (rustic-rs/rustic_core#677).
#[rstest]
fn a_damaged_cached_file_is_read_from_the_repository_again(
    tar_gz_testdata: Result<TestSource>,
) -> Result<()> {
    let source = tar_gz_testdata?;
    let cache = tempdir()?;
    let be = Arc::new(InMemoryBackend::new());
    let repo = Repository::new(
        &RepositoryOptions::default().cache_dir(cache.path().to_path_buf()),
        &RepositoryBackends::new(be.clone(), None),
    )?
    .init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?
    .to_indexed_ids()?;
    let _ = repo.backup(
        &BackupOptions::default(),
        &source.path_list(),
        SnapshotFile::default(),
    )?;
    let repo = repo.drop_index();

    let index = be.list(FileType::Index)?[0];
    let cached = files_below(cache.path())
        .into_iter()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name == index.to_hex().as_str())
        })
        .expect("the index file is cached");
    // the same size, which the cache's own listing does not notice
    let mut bytes = fs::read(&cached)?;
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&cached, bytes)?;

    let repo = repo.to_indexed()?;

    assert_eq!(fs::read(&cached)?, be.read_full(FileType::Index, &index)?);
    assert!(repo.check(CheckOptions::default())?.is_ok().is_ok());
    Ok(())
}

/// A tree blob that fails to read from a damaged cached pack is read from the repository again and
/// the cached pack replaced, as restic's `LoadBlob` forgets a cached pack and reads again, so a
/// damaged cache does not fail every later call that reads the tree.
#[rstest]
fn a_tree_from_a_damaged_cached_pack_is_read_from_the_repository_again(
    tar_gz_testdata: Result<TestSource>,
) -> Result<()> {
    let source = tar_gz_testdata?;
    let cache = tempdir()?;
    let be = Arc::new(InMemoryBackend::new());
    let repo = Repository::new(
        &RepositoryOptions::default().cache_dir(cache.path().to_path_buf()),
        &RepositoryBackends::new(be.clone(), None),
    )?
    .init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?
    .to_indexed_ids()?;
    let snapshot = repo.backup(
        &BackupOptions::default(),
        &source.path_list(),
        SnapshotFile::default(),
    )?;
    let repo = repo.drop_index().to_indexed()?;

    // reading the tree caches its pack
    let _ = repo.get_tree(&snapshot.tree)?;
    let packs = be.list(FileType::Pack)?;
    let cached: Vec<(PathBuf, rustic_core::Id)> = files_below(cache.path())
        .into_iter()
        .filter_map(|path| {
            let id = packs.iter().find(|id| {
                path.file_name()
                    .is_some_and(|name| name == id.to_hex().as_str())
            })?;
            Some((path, *id))
        })
        .collect();
    assert!(!cached.is_empty(), "a tree pack is cached");
    for (path, _) in &cached {
        // the same size, which the cache's own listing does not notice
        let damaged: Vec<u8> = fs::read(path)?.iter().map(|byte| byte ^ 0xff).collect();
        fs::write(path, damaged)?;
    }

    let _ = repo.get_tree(&snapshot.tree)?;

    for (path, id) in &cached {
        assert_eq!(fs::read(path)?, be.read_full(FileType::Pack, id)?);
    }
    Ok(())
}
