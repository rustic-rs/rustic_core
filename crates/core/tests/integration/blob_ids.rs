//! A blob read from a place that holds another valid blob of the same repository.
//!
//! Each blob is named by the hash of its plaintext, and its MAC only proves the repository's key
//! wrote it, so a read has to compare the two (rustic-rs/rustic_core#676).

use std::{collections::BTreeSet, fs, sync::Arc};

use anyhow::Result;
use rustic_core::{
    BackupOptions, ConfigOptions, Credentials, FileType, Id, KeyOptions, LimitOption,
    LocalDestination, LsOptions, OpenStatus, PathList, PruneOptions, ReadBackend, Repository,
    RepositoryBackends, RepositoryOptions, RestoreOptions, WriteBackend,
    repofile::{MasterKey, SnapshotFile},
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;
use tempfile::{TempDir, tempdir};

/// `len` bytes no compressor shrinks, the same for the same seed.
fn noise(mut seed: u64, len: usize) -> Vec<u8> {
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed.to_le_bytes()[0]
        })
        .collect()
}

fn packs(be: &InMemoryBackend) -> Result<BTreeSet<Id>> {
    Ok(be.list(FileType::Pack)?.into_iter().collect())
}

/// The largest of the packs a backup added, which holds its data blob.
fn data_pack(be: &InMemoryBackend, before: &BTreeSet<Id>) -> Result<Id> {
    let after = packs(be)?;
    let mut added: Vec<_> = after
        .difference(before)
        .map(|id| Ok((be.read_full(FileType::Pack, id)?.len(), *id)))
        .collect::<Result<_>>()?;
    added.sort();
    Ok(added.last().expect("the backup added a pack").1)
}

/// Two snapshots of one 64 KiB file each, whose data packs, of one size, hold each other's bytes.
struct Swapped {
    be: Arc<InMemoryBackend>,
    backends: RepositoryBackends,
    key: MasterKey,
    first: SnapshotFile,
    data_packs: [Id; 2],
    _source: TempDir,
}

fn swapped() -> Result<Swapped> {
    let source = tempdir()?;
    for (dir, seed) in [("a", 1), ("b", 2)] {
        fs::create_dir(source.path().join(dir))?;
        fs::write(
            source.path().join(dir).join("file.bin"),
            noise(seed, 65_536),
        )?;
    }
    let be = Arc::new(InMemoryBackend::new());
    let backends = RepositoryBackends::new(be.clone(), None);
    let key = MasterKey::new();
    let repo = Repository::new(&RepositoryOptions::default().no_cache(true), &backends)?
        .init(
            &Credentials::Masterkey(key.clone()),
            &KeyOptions::default(),
            &ConfigOptions::default(),
        )?
        .to_indexed_ids()?;
    let opts = BackupOptions::default();

    let before = packs(&be)?;
    let first = repo.backup(
        &opts,
        &PathList::from_iter(Some(source.path().join("a"))),
        SnapshotFile::default(),
    )?;
    let pack_a = data_pack(&be, &before)?;
    let repo = repo.to_indexed_ids()?;
    let before = packs(&be)?;
    let _ = repo.backup(
        &opts,
        &PathList::from_iter(Some(source.path().join("b"))),
        SnapshotFile::default(),
    )?;
    let pack_b = data_pack(&be, &before)?;

    let (bytes_a, bytes_b) = (
        be.read_full(FileType::Pack, &pack_a)?,
        be.read_full(FileType::Pack, &pack_b)?,
    );
    assert_eq!(
        bytes_a.len(),
        bytes_b.len(),
        "the data packs differ in size"
    );
    be.remove(FileType::Pack, &pack_a, false)?;
    be.remove(FileType::Pack, &pack_b, false)?;
    be.write_bytes(FileType::Pack, &pack_a, false, bytes_b.into())?;
    be.write_bytes(FileType::Pack, &pack_b, false, bytes_a.into())?;

    Ok(Swapped {
        be,
        backends,
        key,
        first,
        data_packs: [pack_a, pack_b],
        _source: source,
    })
}

fn open(swapped: &Swapped) -> Result<Repository<OpenStatus>> {
    Ok(Repository::new(
        &RepositoryOptions::default().no_cache(true),
        &swapped.backends,
    )?
    .open(&Credentials::Masterkey(swapped.key.clone()))?)
}

#[test]
fn restore_refuses_a_data_blob_whose_content_is_not_its_id() -> Result<()> {
    let swapped = swapped()?;
    let repo = open(&swapped)?.to_indexed()?;
    let node = repo.node_from_snapshot_path(&swapped.first.id.to_string(), |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    let target = tempdir()?;
    let dest = LocalDestination::new(target.path().to_str().unwrap(), true, false)?;
    let opts = RestoreOptions::default();
    let plan = repo.prepare_restore(&opts, ls.clone(), &dest, false)?;

    let err = repo.restore(plan, &opts, ls, &dest).unwrap_err();

    assert!(err.is_code("C004"), "{err}");
    Ok(())
}

#[test]
fn prune_refuses_to_repack_a_blob_whose_content_is_not_its_id() -> Result<()> {
    let swapped = swapped()?;
    let repo = open(&swapped)?;
    let opts = PruneOptions::default()
        .repack_all(true)
        .max_repack(LimitOption::Unlimited)
        .instant_delete(true);
    let plan = repo.prune_plan(&opts)?;

    let err = repo.prune(&opts, plan).unwrap_err();

    assert!(err.is_code("C004"), "{err}");
    let left = packs(&swapped.be)?;
    assert!(swapped.data_packs.iter().all(|id| left.contains(id)));
    Ok(())
}
