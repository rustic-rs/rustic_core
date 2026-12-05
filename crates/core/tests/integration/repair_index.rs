#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt};

use anyhow::Result;
use tempfile::tempdir;

use rustic_core::RepairIndexOptions;

use crate::repo_from_fixture;

#[test]
fn repair_index_goes_on_but_a_checked_index_fails_if_packs_cannot_be_listed() -> Result<()> {
    let dir = tempdir()?;
    let repo = repo_from_fixture(&dir, "repo-mixed.tar.gz")?;
    let data = dir.path().join("repo").join("data");
    fs::set_permissions(&data, fs::Permissions::from_mode(0o000))?;
    // A process that can read the folder anyway (root) cannot test this.
    let still_readable = fs::read_dir(&data).is_ok();
    let repaired = repo.repair_index(&RepairIndexOptions::default(), true);
    let checked = repo.to_indexed_checked().map(|_| ());
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755))?;
    if still_readable {
        return Ok(());
    }

    // `repair index` lists the packs leniently, a checked index strictly
    assert!(repaired.is_ok(), "got {repaired:?}");
    assert!(checked.is_err(), "got {checked:?}");
    Ok(())
}
