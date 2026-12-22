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

/// A snapshot whose trees fail to load does not end the check of every other snapshot, nor its
/// data read: restic reports the tree error and still reads the packs.
#[test]
fn test_check_goes_on_after_a_tree_that_fails_to_load() -> Result<()> {
    use std::{collections::BTreeSet, fs, sync::Arc};

    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, FileType, Id, KeyOptions, PathList, ReadBackend,
        Repository, RepositoryBackends, RepositoryOptions, WriteBackend,
        repofile::{BlobType, IndexFile, IndexPack, MasterKey, SnapshotFile},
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
    let index_packs = || -> Result<Vec<IndexPack>> {
        let mut packs = Vec::new();
        for file in open()?.stream_files::<IndexFile>()? {
            packs.extend(file?.1.packs);
        }
        Ok(packs)
    };
    // backs up a folder with `sub/file.txt` holding `content`, and returns its new pack of `tpe`
    let backup = |content: &[u8], tpe: BlobType| -> Result<IndexPack> {
        let before: BTreeSet<Id> = be.list(FileType::Pack)?.into_iter().collect();
        let source = tempdir()?;
        fs::create_dir(source.path().join("sub"))?;
        fs::write(source.path().join("sub/file.txt"), content)?;
        let _ = open()?.to_indexed_ids()?.backup(
            &BackupOptions::default(),
            &PathList::from_iter(Some(source.path().to_path_buf())),
            SnapshotFile::default(),
        )?;
        let mut added: Vec<_> = index_packs()?
            .into_iter()
            .filter(|p| !before.contains(&p.id) && p.blob_type() == tpe)
            .collect();
        assert_eq!(added.len(), 1);
        Ok(added.remove(0))
    };
    // flips the first byte of every blob of a pack
    let damage = |pack: &IndexPack| -> Result<()> {
        let mut bytes = be.read_full(FileType::Pack, &pack.id)?.to_vec();
        for blob in &pack.blobs {
            bytes[blob.location.offset as usize] ^= 0xff;
        }
        be.remove(FileType::Pack, &pack.id, false)?;
        be.write_bytes(FileType::Pack, &pack.id, false, bytes.into())?;
        Ok(())
    };

    let tree_pack_a = backup(b"a", BlobType::Tree)?;
    let data_pack_b = backup(b"b", BlobType::Data)?;
    damage(&tree_pack_a)?;
    damage(&data_pack_b)?;

    let results = open()?.check(CheckOptions::default().read_data(true))?;

    let reported = format!("{results:?}");
    assert!(reported.contains("ErrorCheckingTrees"), "{reported}");
    assert!(
        reported.contains(&data_pack_b.id.to_hex().to_string()),
        "the damaged data pack of the healthy snapshot is not reported: {reported}"
    );
    Ok(())
}
