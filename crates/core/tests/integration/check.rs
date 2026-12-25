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

/// A backend that answers a range reaching past the end of a file with the bytes it has, as an
/// HTTP server does.
#[derive(Debug)]
struct Clipping(rustic_testing::backend::in_memory_backend::InMemoryBackend);

impl rustic_core::ReadBackend for Clipping {
    fn location(&self) -> String {
        self.0.location()
    }

    fn list_with_size(
        &self,
        tpe: rustic_core::FileType,
    ) -> rustic_core::RusticResult<Vec<(rustic_core::Id, u32)>> {
        self.0.list_with_size(tpe)
    }

    fn read_full(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
    ) -> rustic_core::RusticResult<bytes::Bytes> {
        self.0.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        _cacheable: bool,
        offset: u32,
        length: u32,
    ) -> rustic_core::RusticResult<bytes::Bytes> {
        let file = self.0.read_full(tpe, id)?;
        let start = file.len().min(offset as usize);
        let end = file.len().min(offset as usize + length as usize);
        Ok(file.slice(start..end))
    }

    fn warmup_path(&self, tpe: rustic_core::FileType, id: &rustic_core::Id) -> String {
        self.0.warmup_path(tpe, id)
    }
}

impl rustic_core::WriteBackend for Clipping {
    fn create(&self) -> rustic_core::RusticResult<()> {
        self.0.create()
    }

    fn write_bytes(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
        content: rustic_core::BytesList,
    ) -> rustic_core::RusticResult<()> {
        self.0.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
    ) -> rustic_core::RusticResult<()> {
        self.0.remove(tpe, id, cacheable)
    }
}

/// Read data reports a truncated pack a server answers short, and a restore of its file fails:
/// neither slices past the bytes it got.
#[test]
fn test_a_truncated_pack_a_server_answers_short_is_an_error() -> Result<()> {
    use rustic_core::{
        BackupOptions, ConfigOptions, Credentials, FileType, KeyOptions, LocalDestination,
        LsOptions, PathList, ReadBackend, Repository, RepositoryBackends, RepositoryOptions,
        RestoreOptions, WriteBackend,
        repofile::{BlobType, IndexFile, MasterKey, SnapshotFile},
    };
    use rustic_testing::backend::in_memory_backend::InMemoryBackend;

    let be = std::sync::Arc::new(Clipping(InMemoryBackend::new()));
    let backends = RepositoryBackends::new(be.clone(), None);
    let key = Credentials::Masterkey(MasterKey::new());
    let opts = RepositoryOptions::default().no_cache(true);
    let _ = Repository::new(&opts, &backends)?.init(
        &key,
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?;
    let source = tempdir()?;
    std::fs::write(source.path().join("file.txt"), b"content")?;
    let snapshot = Repository::new(&opts, &backends)?
        .open(&key)?
        .to_indexed_ids()?
        .backup(
            &BackupOptions::default(),
            &PathList::from_iter(Some(source.path().to_path_buf())),
            SnapshotFile::default(),
        )?;
    let repo = Repository::new(&opts, &backends)?.open(&key)?;
    let mut packs = Vec::new();
    for file in repo.stream_files::<IndexFile>()? {
        packs.extend(file?.1.packs);
    }
    let pack = packs
        .iter()
        .find(|p| p.blob_type() == BlobType::Data)
        .expect("a data pack");
    // cut within the pack's one blob
    let bytes = be.read_full(FileType::Pack, &pack.id)?;
    be.remove(FileType::Pack, &pack.id, false)?;
    be.write_bytes(FileType::Pack, &pack.id, false, bytes.slice(..10).into())?;

    let results = repo.check(CheckOptions::default().read_data(true))?;

    let reported = format!("{results:?}");
    assert!(
        reported.contains(&format!("ErrorReadingPack {{ id: {:?}", pack.id)),
        "the read of the truncated pack is not reported: {reported}"
    );

    let repo = repo.to_indexed()?;
    let node = repo.node_from_snapshot_path(&snapshot.id.to_string(), |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    let target = tempdir()?;
    let dest = LocalDestination::new(target.path().to_str().unwrap(), true, false)?;
    let opts = RestoreOptions::default();
    let plan = repo.prepare_restore(&opts, ls.clone(), &dest, false)?;
    assert!(
        repo.restore(plan, &opts, ls, &dest).is_err(),
        "a restore from a truncated pack succeeds"
    );
    Ok(())
}
