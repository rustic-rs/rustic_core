use std::{fs, path::Path};

use anyhow::Result;
use tempfile::tempdir;

use rustic_core::{BackupOptions, PathList, repofile::SnapshotFile};

use super::set_up_repo;

#[test]
fn path_through_a_file_names_the_file() -> Result<()> {
    let dir = tempdir()?;
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("real/sub"))?;
    fs::write(src.join("real/sub/file"), b"hi")?;
    fs::write(src.join("plain"), b"x")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("real", src.join("link"))?;

    let repo = set_up_repo()?.to_indexed_ids()?;
    let snap = repo.backup(
        &BackupOptions::default().as_path(std::path::PathBuf::from("src")),
        &PathList::from_string(src.to_str().unwrap())?,
        SnapshotFile::default(),
    )?;
    let repo = repo.to_indexed()?;

    let node = repo.node_from_path(snap.tree, Path::new("src/real/sub"))?;
    assert!(node.is_dir());

    let err = repo
        .node_from_path(snap.tree, Path::new("src/plain/x"))
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Node `plain` is not a directory."), "{msg}");
    assert!(!msg.contains("We believe this is a bug"), "{msg}");

    #[cfg(unix)]
    {
        let err = repo
            .node_from_path(snap.tree, Path::new("src/link/sub"))
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Node `link` is not a directory."), "{msg}");
        assert!(!msg.contains("We believe this is a bug"), "{msg}");
    }
    Ok(())
}

#[test]
fn path_missing_in_snapshot_names_the_component() -> Result<()> {
    let dir = tempdir()?;
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("real/sub"))?;
    fs::write(src.join("real/sub/file"), b"hi")?;

    let repo = set_up_repo()?.to_indexed_ids()?;
    let snap = repo.backup(
        &BackupOptions::default().as_path(std::path::PathBuf::from("src")),
        &PathList::from_string(src.to_str().unwrap())?,
        SnapshotFile::default(),
    )?;
    let repo = repo.to_indexed()?;

    // missing at the top level, as the last component and in the middle of the path
    for path in ["missing", "src/real/missing", "src/missing/sub"] {
        let err = repo.node_from_path(snap.tree, Path::new(path)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Node `missing` not found in tree."), "{msg}");
        assert!(!msg.contains("We believe this is a bug"), "{msg}");
    }
    Ok(())
}
