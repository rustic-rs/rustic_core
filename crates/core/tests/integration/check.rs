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
