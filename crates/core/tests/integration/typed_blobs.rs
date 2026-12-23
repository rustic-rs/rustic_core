//! A data blob and a tree blob with one id are two blobs.
//!
//! An empty directory's tree serializes to the 13 bytes `{"nodes":[]}\n`, and a file holding
//! exactly those bytes is one data chunk with the same id. Backup and prune must keep both, as
//! restic does by keying every blob by its type and id.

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
    BackupOptions, CheckOptions, ConfigOptions, Credentials, IndexedFull, KeyOptions, LimitOption,
    LocalDestination, LsOptions, PathList, PruneOptions, Repository, RepositoryBackends,
    RepositoryOptions, RestoreOptions,
    repofile::{MasterKey, SnapshotFile, Tree},
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;

/// A fresh repository on an in-memory backend, with the given config applied.
fn repository(
    config: &ConfigOptions,
) -> Result<(Arc<InMemoryBackend>, Repository<rustic_core::OpenStatus>)> {
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let repo = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?.init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        config,
    )?;
    Ok((be, repo))
}

/// Pack sizes of one byte: every blob is its own pack, saved the moment it is added.
fn one_blob_per_pack() -> ConfigOptions {
    ConfigOptions::default()
        .set_treepack_size(ByteSize::b(1))
        .set_treepack_growfactor(0_u32)
        .set_datapack_size(ByteSize::b(1))
        .set_datapack_growfactor(0_u32)
}

/// The bytes `rustic_core` serializes for an empty directory's tree.
fn empty_tree_bytes() -> Vec<u8> {
    let (bytes, _) = Tree::default().serialize().unwrap();
    assert_eq!(bytes, b"{\"nodes\":[]}\n");
    bytes
}

/// `count` files of 64 KiB, each different, so that archiving them takes a while.
fn write_filler(dir: &Path, count: u32) -> Result<()> {
    for i in 0..count {
        let bytes: Vec<u8> = (0..64 * 1024_u32)
            .map(|n| (n.wrapping_mul(31).wrapping_add(i * 7919) % 251) as u8)
            .collect();
        fs::write(dir.join(format!("m_{i:04}")), bytes)?;
    }
    Ok(())
}

/// Runs check with `read_data` and fails with its findings when it finds an error.
fn assert_check_finds_nothing<S: rustic_core::Open>(repo: &Repository<S>) -> Result<()> {
    let results = repo.check(CheckOptions::default().read_data(true))?;
    assert!(results.is_ok().is_ok(), "check found: {:#?}", results.0);
    Ok(())
}

/// `count` directories, each holding one small file of its own, so that each gives a tree of
/// its own: they push the trees before them through the tree packer's pipeline.
fn write_filler_dirs(dir: &Path, count: u32) -> Result<()> {
    for i in 0..count {
        let sub = dir.join(format!("m_{i:04}"));
        fs::create_dir(&sub)?;
        fs::write(sub.join("f"), format!("filler {i}\n"))?;
    }
    Ok(())
}

/// Restores the whole latest snapshot into `dir`.
fn restore_latest<S: IndexedFull>(repo: &Repository<S>, dir: &Path) -> Result<()> {
    let node = repo.node_from_snapshot_path("latest", |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    let dest = LocalDestination::new(dir.to_str().unwrap(), true, false)?;
    let opts = RestoreOptions::default();
    let plan = repo.prepare_restore(&opts, ls.clone(), &dest, false)?;
    repo.restore(plan, &opts, ls, &dest)?;
    Ok(())
}

/// Backs up `src` once into a repository with one blob per pack, then requires that check finds
/// nothing missing and that a restore gives back the empty directory and the file's bytes.
fn backup_and_verify(src: &Path, file: &str, dir: &str) -> Result<()> {
    backup_and_verify_bytes(&one_blob_per_pack(), src, file, &empty_tree_bytes(), dir)
}

fn backup_and_verify_bytes(
    config: &ConfigOptions,
    src: &Path,
    file: &str,
    bytes: &[u8],
    dir: &str,
) -> Result<()> {
    let (_be, repo) = repository(config)?;
    let repo = repo.to_indexed_ids()?;
    let opts = BackupOptions::default().as_path(PathBuf::from("test"));
    let _ = repo.backup(
        &opts,
        &PathList::from_iter(Some(src.to_path_buf())),
        SnapshotFile::default(),
    )?;

    let repo = repo.drop_index();
    assert_check_finds_nothing(&repo)?;

    let repo = repo.to_indexed()?;
    let out = tempdir()?;
    restore_latest(&repo, out.path())?;
    assert_eq!(fs::read(out.path().join("test").join(file))?, bytes);
    assert!(out.path().join("test").join(dir).is_dir());
    Ok(())
}

/// The empty directory's tree is kept although the file's data blob, with the same id, is
/// indexed before the tree reaches the tree packer's last check.
///
/// Order: the file is `a` and the directory `z`; 200 files of 64 KiB lie between, and every
/// pack holds one blob and is saved the moment the blob is added. (The tree packer hands a tree
/// on late, so the same race happens in the other walk order too; see the default-size test.)
#[test]
fn backup_keeps_an_empty_tree_beside_a_file_with_its_bytes() -> Result<()> {
    let src = tempdir()?;
    fs::write(src.path().join("a"), empty_tree_bytes())?;
    write_filler(src.path(), 200)?;
    fs::create_dir(src.path().join("z"))?;
    backup_and_verify(src.path(), "a", "z")
}

/// The other order: the empty directory `a`'s tree is packed and indexed first, and the file
/// `z`'s data blob, whose id is the same, is still written rather than taken as indexed.
///
/// Order: 300 directories with a file each lie between `a` and `z`; their trees push the empty
/// tree through the tree packer's pipeline, and with one blob per pack it is written and
/// indexed while the walk is still in the filler, long before `z` is read.
#[test]
fn backup_keeps_a_file_with_the_bytes_of_an_empty_tree() -> Result<()> {
    let src = tempdir()?;
    fs::create_dir(src.path().join("a"))?;
    write_filler_dirs(src.path(), 300)?;
    fs::write(src.path().join("z"), empty_tree_bytes())?;
    backup_and_verify(src.path(), "z", "a")
}

/// The control: the same layout with a file of other bytes backs up whole, so the two tests
/// above fail only by the shared id.
#[test]
fn control_without_a_shared_id_backs_up_whole() -> Result<()> {
    let src = tempdir()?;
    fs::write(src.path().join("a"), b"{\"nodes\":[ ]}\n")?;
    write_filler(src.path(), 200)?;
    fs::create_dir(src.path().join("z"))?;
    backup_and_verify_bytes(
        &one_blob_per_pack(),
        src.path(),
        "a",
        b"{\"nodes\":[ ]}\n",
        "z",
    )
}

/// With the default pack sizes and nothing else in the source, in either order: the tree packer
/// hands its blobs on only when it is finalized, after the data packer was finalized and its
/// pack indexed, and the empty directory's tree must still be written.
#[rstest]
#[case::file_first("a", "z")]
#[case::dir_first("z", "a")]
fn backup_with_default_pack_sizes_keeps_both(#[case] file: &str, #[case] dir: &str) -> Result<()> {
    let src = tempdir()?;
    fs::write(src.path().join(file), empty_tree_bytes())?;
    fs::create_dir(src.path().join(dir))?;
    backup_and_verify_bytes(
        &ConfigOptions::default(),
        src.path(),
        file,
        &empty_tree_bytes(),
        dir,
    )
}

/// Two backups write the two blobs with one id cleanly (each backup's own indexer sees only one
/// of them): an empty directory, then a file with the empty tree's bytes. A prune that repacks
/// everything it may must keep both, whichever of the two packs it visits first: a pack holding
/// one of them is neither repacked without it nor removed.
#[test]
fn prune_keeps_a_data_and_a_tree_blob_of_one_id() -> Result<()> {
    let (_be, repo) = repository(&ConfigOptions::default())?;
    let src = tempdir()?;
    let dir_src = src.path().join("dir");
    fs::create_dir_all(dir_src.join("empty"))?;
    let file_src = src.path().join("file");
    fs::create_dir_all(&file_src)?;
    fs::write(file_src.join("f"), empty_tree_bytes())?;

    let opts = BackupOptions::default();
    let repo = repo.to_indexed_ids()?;
    let _ = repo.backup(
        &opts,
        &PathList::from_iter(Some(dir_src)),
        SnapshotFile::default(),
    )?;
    let repo = repo.to_indexed_ids()?;
    let _ = repo.backup(
        &opts,
        &PathList::from_iter(Some(file_src)),
        SnapshotFile::default(),
    )?;
    let repo = repo.drop_index();
    // before the prune the repository is whole
    assert_check_finds_nothing(&repo)?;

    let prune_opts = PruneOptions::default()
        .max_unused(LimitOption::Percentage(0))
        .instant_delete(true);
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;

    assert_check_finds_nothing(&repo)?;
    Ok(())
}
