use std::collections::BTreeMap;

use anyhow::Result;
use insta::{Settings, assert_ron_snapshot};
use rstest::rstest;
use tempfile::tempdir;

use rustic_core::{CheckOptions, LsOptions, RepairSnapshotsOptions, RusticResult};

use crate::{insta_node_redaction, repo_from_fixture};

#[rstest]
// #[case("repo-data-missing.tar.gz")]
#[case("repo-index-missing-blob.tar.gz")]
fn test_repair_snapshots(#[case] repo_file: &str, insta_node_redaction: Settings) -> Result<()> {
    // unpack repo
    let dir = tempdir()?;
    let repo = repo_from_fixture(&dir, repo_file)?;

    let check_opts = CheckOptions::default().read_data(true);
    assert!(repo.check(check_opts)?.is_ok().is_err());

    let snapshots = repo.get_all_snapshots()?;
    let repo = repo.to_indexed()?;

    let opts = RepairSnapshotsOptions::default()
        .delete(true)
        .suffix(".repaired");
    repo.repair_snapshots(&opts, snapshots, false)?;

    // reread index
    let repo = repo.to_indexed()?;

    // check should now return no critical error anymore
    assert!(repo.check(check_opts)?.is_ok().is_ok());

    let node = repo.node_from_snapshot_path("latest:home/thinkpad/data", |_sn| true)?;
    let entries: BTreeMap<_, _> = repo
        .ls(&node, &LsOptions::default())?
        .collect::<RusticResult<_>>()?;

    insta_node_redaction.bind(|| {
        assert_ron_snapshot!("repair-snapshots", &entries);
    });

    Ok(())
}

/// A backend that refuses writes of one file type while told to.
#[derive(Debug)]
struct Hooked {
    inner: std::sync::Arc<dyn rustic_core::WriteBackend>,
    refuse_writes: std::sync::Mutex<Option<rustic_core::FileType>>,
}

impl Hooked {
    fn new(inner: std::sync::Arc<dyn rustic_core::WriteBackend>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            inner,
            refuse_writes: std::sync::Mutex::new(None),
        })
    }

    fn refuse_writes_of(&self, tpe: Option<rustic_core::FileType>) {
        *self.refuse_writes.lock().unwrap() = tpe;
    }
}

impl rustic_core::ReadBackend for Hooked {
    fn location(&self) -> String {
        self.inner.location()
    }

    fn list_with_size(
        &self,
        tpe: rustic_core::FileType,
    ) -> RusticResult<Vec<(rustic_core::Id, u32)>> {
        self.inner.list_with_size(tpe)
    }

    fn read_full(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
    ) -> RusticResult<bytes::Bytes> {
        self.inner.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<bytes::Bytes> {
        self.inner.read_partial(tpe, id, cacheable, offset, length)
    }

    fn warmup_path(&self, tpe: rustic_core::FileType, id: &rustic_core::Id) -> String {
        self.inner.warmup_path(tpe, id)
    }
}

impl rustic_core::WriteBackend for Hooked {
    fn create(&self) -> RusticResult<()> {
        self.inner.create()
    }

    fn write_bytes(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
        content: rustic_core::BytesList,
    ) -> RusticResult<()> {
        if *self.refuse_writes.lock().unwrap() == Some(tpe) {
            return Err(rustic_core::RusticError::new(
                rustic_core::ErrorKind::Backend,
                "write refused",
            ));
        }
        self.inner.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(
        &self,
        tpe: rustic_core::FileType,
        id: &rustic_core::Id,
        cacheable: bool,
    ) -> RusticResult<()> {
        self.inner.remove(tpe, id, cacheable)
    }
}

/// A snapshot repair whose tree pack write is refused leaves no saved copy whose trees are in
/// no index.
#[test]
fn repair_snapshots_saves_no_copy_whose_trees_are_unindexed() -> Result<()> {
    use std::{collections::BTreeSet, sync::Arc};

    use rustic_backend::LocalBackend;
    use rustic_core::{Credentials, FileType, Repository, RepositoryBackends, RepositoryOptions};

    let dir = tempdir()?;
    // unpack the fixture through the shared helper, then open it hooked
    _ = repo_from_fixture(&dir, "repo-index-missing-blob.tar.gz")?;
    let local = LocalBackend::new(dir.path().join("repo").to_str().unwrap(), None)?;
    let hooked = Hooked::new(Arc::new(local));
    let open = |be: Arc<dyn rustic_core::WriteBackend>| {
        Repository::new(
            &RepositoryOptions::default().no_cache(true),
            &RepositoryBackends::new(be, None),
        )?
        .open(&Credentials::password("geheim"))
    };
    let repo = open(hooked.clone())?;
    let before: BTreeSet<_> = repo
        .get_all_snapshots()?
        .into_iter()
        .map(|s| s.id)
        .collect();

    // the pack holding the repaired trees cannot be written
    hooked.refuse_writes_of(Some(FileType::Pack));
    let snapshots = repo.get_all_snapshots()?;
    let repo = repo.to_indexed()?;
    let result = repo.repair_snapshots(&RepairSnapshotsOptions::default(), snapshots, false);
    hooked.refuse_writes_of(None);
    assert!(result.is_err(), "the refused write is returned");

    let repo = open(hooked.inner.clone())?.to_indexed()?;
    for snap in repo.get_all_snapshots()? {
        let root = repo.node_from_snapshot_and_path(&snap, "")?;
        let listing: RusticResult<Vec<_>> = repo
            .ls(&root, &LsOptions::default())
            .and_then(Iterator::collect);
        assert!(
            listing.is_ok(),
            "snapshot {} ({}) has a tree in no index: {}",
            snap.id,
            if before.contains(&snap.id) {
                "an original"
            } else {
                "a copy the failed repair saved"
            },
            listing.err().unwrap().display_log()
        );
    }
    Ok(())
}
