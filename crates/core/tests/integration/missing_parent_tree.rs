//! A backup with a parent writes a parent's tree again when the index lacks it.
//!
//! An unchanged directory takes its parent's tree id. When that tree's pack was lost and the
//! index repaired, the tree is in no index; the backup rebuilds the same tree and must write it,
//! as restic does, rather than name a tree the repository does not hold.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;
use bytesize::ByteSize;
use rstest::rstest;
use tempfile::tempdir;

use rustic_core::{
    BackupOptions, CheckOptions, ConfigOptions, Credentials, FileType, KeyOptions, OpenStatus,
    ParentOptions, PathList, RepairIndexOptions, Repository, RepositoryBackends, RepositoryOptions,
    WriteBackend,
    repofile::{MasterKey, SnapshotFile},
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;

/// A fresh repository on an in-memory backend in which every blob is its own pack, saved the
/// moment it is added.
fn repository() -> Result<(Arc<InMemoryBackend>, Repository<OpenStatus>)> {
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let config = ConfigOptions::default()
        .set_treepack_size(ByteSize::b(1))
        .set_treepack_growfactor(0_u32)
        .set_datapack_size(ByteSize::b(1))
        .set_datapack_growfactor(0_u32);
    let repo = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?.init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        &config,
    )?;
    Ok((be, repo))
}

/// Runs check with `read_data` and fails with its findings when it finds an error.
fn assert_check_finds_nothing<S: rustic_core::Open>(repo: &Repository<S>) -> Result<()> {
    let results = repo.check(CheckOptions::default().read_data(true))?;
    assert!(results.is_ok().is_ok(), "check found: {:#?}", results.0);
    Ok(())
}

/// The tree of `sub` sits alone in its pack. That pack is removed and `repair index` drops it;
/// the next backup (parent: the first snapshot) matches `sub` by its metadata, cannot load the
/// tree, reads the files again and rebuilds the same tree id, which it must write. The empty
/// case is an empty directory, whose tree is the same for every empty directory.
#[rstest]
#[case::with_a_file(Some("content of f\n"))]
#[case::empty(None)]
fn backup_writes_a_parent_tree_missing_from_the_index(#[case] content: Option<&str>) -> Result<()> {
    let (be, repo) = repository()?;
    let src = tempdir()?;
    fs::create_dir_all(src.path().join("sub"))?;
    if let Some(content) = content {
        fs::write(src.path().join("sub").join("f"), content)?;
    }
    let paths = PathList::from_iter(Some(src.path().to_path_buf()));
    let opts = BackupOptions::default().as_path(PathBuf::from("test"));

    let repo = repo.to_indexed_ids()?;
    let first = repo.backup(&opts, &paths, SnapshotFile::default())?;
    let repo = repo.to_indexed()?;
    let sub_tree = repo
        .node_from_path(first.tree, Path::new("test/sub"))?
        .subtree
        .unwrap();
    let pack = repo.get_index_entry(&sub_tree)?.pack;
    be.remove(FileType::Pack, &pack, false)?;
    let repo = repo.drop_index();
    repo.repair_index(&RepairIndexOptions::default(), false)?;
    let repo = repo.to_indexed()?;
    assert!(repo.get_index_entry(&sub_tree).is_err());

    let repo = repo.drop_index().to_indexed_ids()?;
    let second = repo.backup(
        &opts.parent_opts(ParentOptions::default().parents(vec![first.id.to_string()])),
        &paths,
        SnapshotFile::default(),
    )?;
    assert_eq!(second.tree, first.tree);
    let repo = repo.to_indexed()?;
    assert!(
        repo.get_index_entry(&sub_tree).is_ok(),
        "the second backup names tree {sub_tree} but did not write it"
    );
    assert_check_finds_nothing(&repo)?;
    Ok(())
}
