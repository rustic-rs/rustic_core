use std::{collections::BTreeSet, sync::Arc};
use std::{fs, path::PathBuf};

use anyhow::Result;
use bytesize::ByteSize;
use jiff::Span;
use rstest::rstest;

use rustic_core::repofile::MasterKey;
use rustic_core::{
    BackupOptions, CheckOptions, ConfigOptions, Credentials, FileType, Id, KeyOptions, LimitOption,
    PathList, PruneOptions, ReadBackend, RepairIndexOptions, Repository, RepositoryBackends,
    RepositoryOptions, WriteBackend,
    repofile::{Chunker, SnapshotFile},
};
use rustic_core::{LocalDestination, LsOptions, RestoreOptions};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;
use tempfile::tempdir;

use super::{RepoOpen, TestSource, set_up_repo, tar_gz_testdata};

#[rstest]
fn test_prune(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
    #[values(
        ConfigOptions::default(),
        ConfigOptions::default()
        .set_chunker(Chunker::FixedSize)
        .set_chunk_size(ByteSize::b(100))
    )]
    opts: ConfigOptions,
    #[values(true, false)] instant_delete: bool,
    #[values(
        LimitOption::Percentage(0),
        LimitOption::Percentage(50),
        LimitOption::Unlimited
    )]
    max_unused: LimitOption,
    #[values(true, false)] fast_repack: bool,
) -> Result<()> {
    // Fixtures
    let (source, mut repo) = (tar_gz_testdata?, set_up_repo?.to_indexed_ids()?);
    _ = repo.apply_config(&opts)?;

    let opts = BackupOptions::default();

    // first backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9")));
    let snapshot1 = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // re-read index
    let repo = repo.to_indexed_ids()?;
    // second backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // re-read index
    let repo = repo.to_indexed_ids()?;
    // third backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/3")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // remove first snapshot
    let repo = repo.drop_index();
    repo.delete_snapshots(&[snapshot1.id])?;

    // get prune plan
    let prune_opts = PruneOptions::default()
        .instant_delete(instant_delete)
        .max_unused(max_unused)
        .fast_repack(fast_repack);
    let plan = repo.prune_plan(&prune_opts)?;
    // TODO: Snapshot-test the plan (currently doesn't impl Serialize)
    // assert_ron_snapshot!("prune", plan);
    repo.prune(&prune_opts, plan)?;

    // run check
    let check_opts = CheckOptions::default().read_data(true);
    repo.check(check_opts)?.is_ok()?;

    if !instant_delete {
        // re-run if we only marked pack files. All marks should stay, as they are not old enough.
        let plan = repo.prune_plan(&prune_opts)?;
        repo.prune(&prune_opts, plan)?;
        repo.check(check_opts)?.is_ok()?;
        // re-run again with keep-delete = 0. Now all marked packs should be removed
        let prune_opts = prune_opts.keep_marked(Span::default());
        let plan = repo.prune_plan(&prune_opts)?;
        repo.prune(&prune_opts, plan)?;
        repo.check(check_opts)?.is_ok()?;
    }

    Ok(())
}

fn ids_of(be: &InMemoryBackend, tpe: FileType) -> Result<BTreeSet<Id>> {
    Ok(be.list(tpe)?.into_iter().collect())
}

#[rstest]
fn cat_blob_reads_tree_in_pack_marked_for_deletion(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
) -> Result<()> {
    let source = tar_gz_testdata?;
    let repo = set_up_repo?.to_indexed_ids()?;
    let snapshot = repo.backup(
        &BackupOptions::default(),
        &source.path_list(),
        SnapshotFile::default(),
    )?;
    let id = snapshot.tree.to_hex();
    let repo = repo.to_indexed()?;
    let tree = repo.cat_blob_any(id.as_str())?;

    let repo = repo.drop_index();
    repo.delete_snapshots(&[snapshot.id])?;
    let opts = PruneOptions::default().instant_delete(false);
    repo.prune(&opts, repo.prune_plan(&opts)?)?;

    let repo = repo.to_indexed()?;
    assert_eq!(repo.cat_blob_any(id.as_str())?, tree);
    Ok(())
}

#[rstest]
fn test_prune_marks_unindexed_packs_beside_a_single_small_index(
    tar_gz_testdata: Result<TestSource>,
) -> Result<()> {
    let source = tar_gz_testdata?;
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let repo = Repository::new(&RepositoryOptions::default(), &backends)?
        .init(
            &Credentials::Masterkey(MasterKey::new()),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?
        .to_indexed_ids()?;
    let opts = BackupOptions::default();

    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;
    let packs_of_first_backup = ids_of(&be, FileType::Pack)?;
    let index_of_first_backup = ids_of(&be, FileType::Index)?;

    let repo = repo.to_indexed_ids()?;
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/3")));
    let second = repo.backup(&opts, &paths, SnapshotFile::default())?;
    let repo = repo.drop_index();

    repo.delete_snapshots(&[second.id])?;
    for id in ids_of(&be, FileType::Index)?.difference(&index_of_first_backup) {
        be.remove(FileType::Index, id, false)?;
    }
    assert_ne!(ids_of(&be, FileType::Pack)?, packs_of_first_backup);

    let prune_opts = PruneOptions::default();
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;

    let prune_opts = prune_opts.keep_marked(Span::default());
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;

    assert_eq!(ids_of(&be, FileType::Pack)?, packs_of_first_backup);
    repo.check(CheckOptions::default().read_data(true))?
        .is_ok()?;
    Ok(())
}

#[rstest]
fn test_prune_parallel_to_backup(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
    #[values(
        LimitOption::Percentage(0),
        LimitOption::Percentage(50),
        LimitOption::Unlimited
    )]
    max_unused: LimitOption,
) -> Result<()> {
    // Fixtures
    let (source, repo) = (tar_gz_testdata?, set_up_repo?.to_indexed_ids()?);

    let opts = BackupOptions::default();
    let check_opts = CheckOptions::default().read_data(true);
    let prune_opts = PruneOptions::default().max_unused(max_unused);

    // first backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9")));
    let snapshot1 = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // re-read index
    let repo = repo.to_indexed_ids()?;
    // second backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // remove first snapshot
    repo.delete_snapshots(&[snapshot1.id])?;

    // get prune plan
    let plan = repo.prune_plan(&prune_opts)?;

    // run third backup in "parallel" to the prune
    let repo = repo.to_indexed_ids()?;
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/3")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;
    let repo = repo.drop_index();

    // now execute the plan
    repo.prune(&prune_opts, plan)?;
    // Check fails as the needed blob is marked for deletion here. TODO: Make check respect marked packs and print only a warning
    // repo.check(check_opts)?.is_ok()?;

    // run prune again -> should keep the marks
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;
    // Check fails as the needed blob is still marked
    // repo.check(check_opts)?.is_ok()?;

    // re-run again with keep-delete = 0. Now packs should be recovered.
    let prune_opts = prune_opts.keep_marked(Span::default());
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;
    repo.check(check_opts)?.is_ok()?;
    Ok(())
}

#[rstest]
fn test_prune_parallel(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
) -> Result<()> {
    // Fixtures
    let (source, repo) = (tar_gz_testdata?, set_up_repo?.to_indexed_ids()?);

    let opts = BackupOptions::default();
    let check_opts = CheckOptions::default().read_data(true);
    let prune_opts = PruneOptions::default();

    // first backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9")));
    let snapshot1 = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // re-read index
    let repo = repo.to_indexed_ids()?;
    // second backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // remove first snapshot
    repo.delete_snapshots(&[snapshot1.id])?;

    // get prune plan
    let plan = repo.prune_plan(&prune_opts)?;
    // get second prune plan
    let plan2 = repo.prune_plan(&prune_opts)?;

    // now execute the plan
    repo.prune(&prune_opts, plan)?;
    // execute second plan - note that this may error
    let _ = repo.prune(&prune_opts, plan2);
    // repo should be still ok
    repo.check(check_opts)?.is_ok()?;
    Ok(())
}

#[rstest]
fn test_prune_parallel_and_backup(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
) -> Result<()> {
    // Fixtures
    let (source, repo) = (tar_gz_testdata?, set_up_repo?.to_indexed_ids()?);

    let opts = BackupOptions::default();
    let check_opts = CheckOptions::default().read_data(true);
    let prune_opts = PruneOptions::default().keep_marked(Span::default());

    // first backup
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let snapshot1 = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // remove snapshot
    repo.delete_snapshots(&[snapshot1.id])?;

    // get prune plan - will mark data to delete
    let plan = repo.prune_plan(&prune_opts)?;

    // second backup - will reuse the data in the repo
    let repo = repo.to_indexed_ids()?;
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let snapshot2 = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // now execute the first plan - data should be marked to delete
    repo.prune(&prune_opts, plan)?;

    // get a second prune plan - this should see the still-used data and recover the data
    let plan2 = repo.prune_plan(&prune_opts)?;

    // remove second snapshot
    repo.delete_snapshots(&[snapshot2.id])?;

    // get a third prune plan and directly execute it - this will remove the marked data
    let plan3 = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan3)?;

    // execute second plan - note that this can fail
    let _ = repo.prune(&prune_opts, plan2);

    // third backup with same data
    let repo = repo.to_indexed_ids()?;
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/2")));
    let _ = repo.backup(&opts, &paths, SnapshotFile::default())?;

    // repair index to fix potential errors from index state due to parallel prunes
    repo.repair_index(&RepairIndexOptions::default(), false)?;

    // repo should be still ok
    dbg!(repo.check(check_opts))?.is_ok()?;
    Ok(())
}

/// Write `count` small files with unique content: each becomes its own data blob,
/// so the backup gives many blobs in few packs.
fn write_unique_files(dir: &std::path::Path, tag: &str, count: usize) -> Result<()> {
    fs::create_dir_all(dir)?;
    for i in 0..count {
        fs::write(dir.join(format!("{i:05}")), format!("{tag} {i}\n"))?;
    }
    Ok(())
}

#[test]
fn test_prune_does_not_rewrite_full_index_files() -> Result<()> {
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let mut repo = Repository::new(&RepositoryOptions::default(), &backends)?.init(
        &Credentials::Masterkey(MasterKey::new()),
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    let source = tempdir()?;
    let opts = BackupOptions::default();

    // two backups -> two index files, each with more than 10,000 blobs but far fewer than 10,000 packs
    for tag in ["a", "b"] {
        let dir = source.path().join(tag);
        write_unique_files(&dir, tag, 10_500)?;
        let indexed = repo.to_indexed_ids()?;
        let _ = indexed.backup(
            &opts,
            &PathList::from_iter(Some(dir)),
            SnapshotFile::default(),
        )?;
        repo = indexed.drop_index();
    }
    let before = ids_of(&be, FileType::Index)?;
    assert_eq!(before.len(), 2);

    // nothing to delete or repack: prune must not rewrite index files that are not small
    let prune_opts = PruneOptions::default();
    let plan = repo.prune_plan(&prune_opts)?;
    assert_eq!(plan.stats.index_files_rebuild, 0);
    repo.prune(&prune_opts, plan)?;
    assert_eq!(ids_of(&be, FileType::Index)?, before);

    // an unindexed pack beside them: prune still marks it (no index file to rewrite) and a later prune removes it
    let packs_before = ids_of(&be, FileType::Pack)?;
    let dir = source.path().join("x");
    write_unique_files(&dir, "x", 10)?;
    let indexed = repo.to_indexed_ids()?;
    let snap = indexed.backup(
        &opts,
        &PathList::from_iter(Some(dir)),
        SnapshotFile::default(),
    )?;
    repo = indexed.drop_index();
    repo.delete_snapshots(&[snap.id])?;
    for id in ids_of(&be, FileType::Index)?.difference(&before) {
        be.remove(FileType::Index, id, false)?;
    }
    assert_ne!(ids_of(&be, FileType::Pack)?, packs_before);
    let plan = repo.prune_plan(&prune_opts)?;
    repo.prune(&prune_opts, plan)?;
    let delete_now = PruneOptions::default().keep_marked(Span::default());
    let plan = repo.prune_plan(&delete_now)?;
    repo.prune(&delete_now, plan)?;
    assert_eq!(ids_of(&be, FileType::Pack)?, packs_before);
    assert_eq!(ids_of(&be, FileType::Index)?, before);

    // two small index files are still merged into one
    for tag in ["c", "d"] {
        let dir = source.path().join(tag);
        write_unique_files(&dir, tag, 10)?;
        let indexed = repo.to_indexed_ids()?;
        let _ = indexed.backup(
            &opts,
            &PathList::from_iter(Some(dir)),
            SnapshotFile::default(),
        )?;
        repo = indexed.drop_index();
    }
    assert_eq!(ids_of(&be, FileType::Index)?.len(), 4);
    let plan = repo.prune_plan(&prune_opts)?;
    assert_eq!(plan.stats.index_files_rebuild, 2);
    repo.prune(&prune_opts, plan)?;
    let after = ids_of(&be, FileType::Index)?;
    assert_eq!(after.len(), 3);
    assert!(before.is_subset(&after));

    repo.check(CheckOptions::default().read_data(true))?
        .is_ok()?;
    Ok(())
}

#[rstest]
fn test_restore_snapshot_reusing_blobs_of_packs_marked_in_parallel(
    tar_gz_testdata: Result<TestSource>,
    set_up_repo: Result<RepoOpen>,
) -> Result<()> {
    let (source, repo) = (tar_gz_testdata?, set_up_repo?.to_indexed_ids()?);
    let opts = BackupOptions::default();
    let prune_opts = PruneOptions::default().max_unused(LimitOption::Percentage(0));

    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9")));
    let snapshot1 = repo.backup(&opts, &paths, SnapshotFile::default())?;
    repo.delete_snapshots(&[snapshot1.id])?;
    let plan = repo.prune_plan(&prune_opts)?;

    let repo = repo.to_indexed_ids()?;
    let paths = PathList::from_iter(Some(source.0.path().join("0/0/9/3")));
    let opts_with_fixed_path = opts.as_path(PathBuf::from("file"));
    let _ = repo.backup(&opts_with_fixed_path, &paths, SnapshotFile::default())?;
    let repo = repo.drop_index();
    repo.prune(&prune_opts, plan)?;

    let repo = repo.to_indexed()?;
    let node = repo.node_from_snapshot_path("latest:3", |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    assert!(!node.is_dir());
    let restore_dir = tempdir()?;
    let restored = restore_dir.path().join("restored");
    let dest = LocalDestination::new(
        restored.to_str().expect("restore path is valid utf-8"),
        true,
        true,
    )?;
    let restore_opts = RestoreOptions::default();
    let plan = repo.prepare_restore(&restore_opts, ls.clone(), &dest, false)?;
    repo.restore(plan, &restore_opts, ls, &dest)?;

    assert_eq!(
        fs::read(restored)?,
        fs::read(source.0.path().join("0/0/9/3"))?
    );
    Ok(())
}
