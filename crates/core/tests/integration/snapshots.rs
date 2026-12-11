#![allow(missing_docs)]

use std::path::PathBuf;
use std::str::FromStr;

use crate::tar_gz_testdata;

use super::set_up_repo;
use anyhow::Result;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use rstest::{fixture, rstest};
use rustic_core::repofile::SnapshotFile;
use rustic_core::{
    BackupOptions, BytesList, CheckOptions, ConfigOptions, Credentials, FileType, Grouped,
    IndexedIdsStatus, KeyOptions, Repository, RepositoryBackends, RepositoryOptions,
    SnapshotGroupCriterion, WriteBackend,
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;
use std::sync::Arc;

#[fixture]
#[once]
fn repo_and_snapshots() -> (Repository<IndexedIdsStatus>, Vec<SnapshotFile>) {
    let repo = set_up_repo().unwrap().to_indexed_ids().unwrap();
    let source = tar_gz_testdata().unwrap();

    let snapshot_timestamp = [
        Timestamp::from_second(1_752_483_600)
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC),
        Timestamp::from_second(1_752_483_700)
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC),
        Timestamp::from_second(1_752_483_800)
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC),
    ];
    let mut snapshot_files = Vec::new();

    // we use as_path to not depend on the actual tempdir
    let backup_options = BackupOptions::default().as_path(PathBuf::from_str("test").unwrap());
    for snap_ts in snapshot_timestamp {
        let snapshot_file = repo
            .backup(
                &backup_options,
                &source.path_list(),
                SnapshotFile {
                    time: snap_ts,
                    ..Default::default()
                },
            )
            .unwrap();
        snapshot_files.push(snapshot_file);
    }

    (repo, snapshot_files)
}

#[rstest]
fn test_get_snapshot_group_no_ids(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, snapshots) = repo_and_snapshots;

    let res = Grouped::from_items(repo.get_all_snapshots()?, SnapshotGroupCriterion::default());

    assert_eq!(res.groups.len(), 1);
    assert_eq!(res.groups[0].items.len(), snapshots.len());

    Ok(())
}

#[rstest]
fn test_get_snapshot_wrong_id(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) {
    let (repo, _snapshots) = repo_and_snapshots;

    let res =
        repo.get_snapshots_from_strs(&[String::from("wrong_id_that_is_out_of_format")], |_| true);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(
        err.to_string()
            .contains("No suitable id found for `wrong_id_that_is_out_of_format`.")
    );
}

#[rstest]
fn test_get_snapshot_latest_id(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, snapshots) = repo_and_snapshots;
    let res = repo.get_snapshots_from_strs(&[String::from("latest")], |_| true)?;

    // latest => most recent
    assert_eq!(res, vec![snapshots[2].clone()]);
    Ok(())
}

#[rstest]
fn test_get_snapshot_group_latest_n_id(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, snapshots) = repo_and_snapshots;

    let res = repo.get_snapshots_from_strs(&[String::from("latest~2")], |_| true)?;
    assert_eq!(res[0], snapshots[0]);

    let res = repo.get_snapshots_from_strs(
        &[String::from("latest~2"), String::from("latest~0")],
        |_| true,
    )?;
    assert_eq!(res, vec![snapshots[0].clone(), snapshots[2].clone()]);
    Ok(())
}

#[rstest]
fn test_get_snapshot_from_str_short_id(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, _snapshots) = repo_and_snapshots;

    let snap_original = repo.get_all_snapshots()?[0].clone();

    let id_str = &snap_original.id.to_string();
    let short_id = &id_str[..8];

    let snap_short_id = repo.get_snapshot_from_str(short_id, |_| true)?;

    assert_eq!(snap_short_id, snap_original);
    Ok(())
}

#[rstest]
fn test_get_snapshot_from_str_latest(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, snapshots) = repo_and_snapshots;

    let snap_latest = repo.get_snapshot_from_str("latest", |_| true)?;
    assert_eq!(snap_latest, snapshots[2]);
    let snap_latest_1 = repo.get_snapshot_from_str("latest~1", |_| true)?;
    assert_eq!(snap_latest_1, snapshots[1]);
    Ok(())
}

#[rstest]
fn test_get_snapshots_from_strs_latest(
    repo_and_snapshots: &(Repository<IndexedIdsStatus>, Vec<SnapshotFile>),
) -> Result<()> {
    let (repo, snapshots) = repo_and_snapshots;

    let snap_latest = repo.get_snapshots_from_strs(&["latest", "latest~1"], |_| true)?;
    assert_eq!(snap_latest[0], snapshots[2]);
    assert_eq!(snap_latest[1], snapshots[1]);
    Ok(())
}

fn repo_with_one_unreadable_snapshot()
-> Result<(Repository<IndexedIdsStatus>, SnapshotFile, String)> {
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let repo = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?
        .init(
            &Credentials::password("test"),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?
        .to_indexed_ids()?;
    let source = tar_gz_testdata()?;
    let backup_options = BackupOptions::default().as_path(PathBuf::from_str("test")?);
    let readable = repo.backup(
        &backup_options,
        &source.path_list(),
        SnapshotFile::default(),
    )?;
    let unreadable = repo.backup(
        &backup_options,
        &source.path_list(),
        SnapshotFile::default(),
    )?;
    be.remove(FileType::Snapshot, &unreadable.id, false)?;
    be.write_bytes(
        FileType::Snapshot,
        &unreadable.id,
        false,
        BytesList::from(vec![0; 64]),
    )?;
    Ok((repo, readable, unreadable.id.to_string()))
}

#[test]
fn listing_all_snapshots_skips_an_unreadable_snapshot_file() -> Result<()> {
    let (repo, readable, _) = repo_with_one_unreadable_snapshot()?;

    assert_eq!(repo.get_all_snapshots()?, [readable]);
    Ok(())
}

#[test]
fn requesting_an_unreadable_snapshot_by_id_fails() -> Result<()> {
    let (repo, _, unreadable) = repo_with_one_unreadable_snapshot()?;

    assert!(repo.get_snapshots(&[unreadable]).is_err());
    Ok(())
}

#[test]
fn check_reports_an_unreadable_snapshot_file() -> Result<()> {
    let (repo, _, unreadable) = repo_with_one_unreadable_snapshot()?;

    let results = repo.check(CheckOptions::default())?;

    let findings = format!("{:?}", results.0);
    assert!(
        findings.contains("ErrorReadingFile") && findings.contains(&unreadable),
        "{findings}"
    );
    assert!(results.is_ok().is_err());
    Ok(())
}

#[test]
fn check_with_trees_reports_an_unreadable_snapshot_file() -> Result<()> {
    let (repo, _, unreadable) = repo_with_one_unreadable_snapshot()?;
    let trees = repo
        .get_all_snapshots()?
        .into_iter()
        .map(|snap| snap.tree)
        .collect();

    let results = repo.check_with_trees(CheckOptions::default(), trees)?;

    let findings = format!("{:?}", results.0);
    assert!(
        findings.contains("ErrorReadingFile") && findings.contains(&unreadable),
        "{findings}"
    );
    assert!(results.is_ok().is_err());
    Ok(())
}
