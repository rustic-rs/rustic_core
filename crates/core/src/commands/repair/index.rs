//! `repair` index subcommand
use derive_setters::Setters;
use log::{debug, info, warn};

use std::collections::{HashMap, hash_map::Entry};

use crate::{
    backend::{
        FileType, ReadBackend, WriteBackend,
        decrypt::{DecryptReadBackend, DecryptWriteBackend},
    },
    error::{ErrorKind, RusticError, RusticResult},
    index::{GlobalIndex, binarysorted::IndexCollector, indexer::Indexer},
    repofile::{
        IndexFile, IndexPack, PackHeader, PackHeaderRef, indexfile::IndexMarkType, packfile::PackId,
    },
    repository::{Open, Repository},
};

#[cfg_attr(feature = "clap", derive(clap::Parser))]
#[derive(Default, Debug, Clone, Copy, Setters)]
#[setters(into)]
#[non_exhaustive]
/// Options for the `repair index` command
pub struct RepairIndexOptions {
    /// Read all data packs, i.e. completely re-create the index
    #[cfg_attr(feature = "clap", clap(long))]
    pub read_all: bool,
}

/// Runs the `repair index` command
///
/// # Type Parameters
///
/// * `P` - The progress bar type
/// * `S` - The state the repository is in
///
/// # Arguments
///
/// * `repo` - The repository to repair
/// * `dry_run` - Whether to actually modify the repository or just print what would be done
pub(crate) fn repair_index<S: Open>(
    repo: &Repository<S>,
    opts: RepairIndexOptions,
    dry_run: bool,
) -> RusticResult<()> {
    if repo.config().append_only == Some(true) {
        return Err(RusticError::new(
            ErrorKind::AppendOnly,
            "Repairing the index is not allowed in append-only repositories. Please disable append-only mode first, if you know what you are doing. Aborting.",
        ));
    }

    let be = repo.dbe();
    let mut checker = PackChecker::new(repo)?;

    let p = repo.progress_counter("reading index...");
    for index in be.stream_all::<IndexFile>(&p)? {
        let (index_id, index) = index?;
        let (new_index, changed) = checker.check_index(index, opts.read_all);
        match (changed, dry_run) {
            (true, true) => info!("would have modified index file {index_id}"),
            (true, false) => {
                if !new_index.is_empty() {
                    _ = be.save_file(&new_index)?;
                }
                be.remove(FileType::Index, &index_id, true)?;
            }
            (false, _) => {} // nothing to do
        }
    }
    checker.finalize();
    p.finish();

    repo.warm_up_wait(checker.packs_to_read())?;

    let indexer = Indexer::new(be.clone()).into_shared();
    let p = repo.progress_counter("reading pack headers");
    p.set_length(checker.len());
    for (id, mark, info) in checker.into_pack_checker_infos() {
        debug!("reading pack {id}...");
        match PackHeader::from_file(be, id, info.size_hint, info.size) {
            Err(err) => {
                warn!(
                    "error reading pack {id} (-> removing from index): {}",
                    err.display_log()
                );
            }
            Ok(header) => {
                let pack = IndexPack {
                    blobs: header.into_blobs(),
                    id,
                    mark,
                    ..Default::default()
                };
                if !dry_run {
                    // write pack file to index - without the delete mark
                    indexer.write().unwrap().add(pack)?;
                }
            }
        }
        p.inc(1);
    }
    indexer.write().unwrap().finalize()?;
    p.finish();

    Ok(())
}

struct PackCheckerInfo {
    to_read: bool,
    size: u32,
    size_hint: Option<u32>,
}

struct PackChecker {
    packs: HashMap<(PackId, Option<IndexMarkType>), PackCheckerInfo>,
}

impl PackChecker {
    fn new<S: Open>(repo: &Repository<S>) -> RusticResult<Self> {
        let be = repo.dbe();
        let p = repo.progress_spinner("listing packs...");
        let checker = Self::from_iter(be.list_with_size(FileType::Pack)?);
        p.finish();
        Ok(checker)
    }

    fn from_iter<I, ID>(iter: I) -> Self
    where
        I: IntoIterator<Item = (ID, u32)>,
        ID: Into<PackId>,
    {
        Self {
            packs: iter
                .into_iter()
                .map(|(id, size)| {
                    (
                        (id.into(), None),
                        PackCheckerInfo {
                            to_read: true,
                            size,
                            size_hint: None,
                        },
                    )
                })
                .collect(),
        }
    }

    fn check_index(&mut self, indexfile: IndexFile, read_all: bool) -> (IndexFile, bool) {
        let mut new_index = IndexFile::default();
        let mut changed = false;
        for p in indexfile.all_packs() {
            let index_size = p.pack_size();
            let id = p.id;
            if self.packs.contains_key(&(id, Some(p.mark))) {
                // we already
                changed = true;
                continue;
            }
            match self.packs.entry((id, None)) {
                Entry::Vacant(_) => {
                    // this pack either does not exist => remove from index!
                    debug!("removing non-existing pack {id} from index");
                    changed = true;
                }
                Entry::Occupied(mut entry) => {
                    let size = entry.get().size;
                    entry.get_mut().to_read = false; // don't read this pack as unknown in index

                    // pack exists; check size or read_all flag
                    if index_size != size {
                        info!(
                            "pack {id}: size computed by index: {index_size}, actual size: {size}, will re-read header"
                        );
                    }

                    if index_size != size || read_all {
                        // pack exists, but sizes do not match or we want to read all pack files
                        let size_hint = Some(PackHeaderRef::from_index_pack(&p).size());
                        let info = PackCheckerInfo {
                            to_read: true,
                            size,
                            size_hint,
                        };
                        _ = self.packs.insert((id, Some(p.mark)), info);
                        changed = true;
                    } else {
                        new_index.add(p);
                    }
                }
            }
        }
        (new_index, changed)
    }

    fn finalize(&mut self) {
        // only keep packs which must be read
        self.packs.retain(|_, info| info.to_read);
    }

    fn packs_to_read(&self) -> impl ExactSizeIterator<Item = PackId> + Clone {
        self.packs.keys().map(|key| key.0)
    }

    fn len(&self) -> usize {
        self.packs.len()
    }

    fn into_pack_checker_infos(
        self,
    ) -> impl Iterator<Item = (PackId, IndexMarkType, PackCheckerInfo)> {
        self.packs
            .into_iter()
            .map(|(key, val)| (key.0, key.1.unwrap_or(IndexMarkType::Recover), val))
    }
}

pub(crate) fn index_checked_from_collector<S: Open>(
    repo: &Repository<S>,
    mut collector: IndexCollector,
) -> RusticResult<GlobalIndex> {
    let mut checker = PackChecker::new(repo)?;
    let be = repo.dbe();

    let p = repo.progress_counter("reading index...");
    for index in be.stream_all::<IndexFile>(&p)? {
        collector.extend(checker.check_index(index?.1, false).0.all_packs());
    }
    checker.finalize();
    p.finish();

    repo.warm_up_wait(checker.packs_to_read())?;

    let p = repo.progress_counter("reading pack headers");

    p.set_length(checker.len());

    let index_packs: Vec<_> = checker
        .into_pack_checker_infos()
        .map(|(id, mark, info)| {
            debug!("reading pack {id}...");
            let pack = IndexPack {
                id,
                mark,
                blobs: PackHeader::from_file(be, id, info.size_hint, info.size)?.into_blobs(),
                ..Default::default()
            };
            p.inc(1);
            Ok(pack)
        })
        .collect::<RusticResult<_>>()?;
    p.finish();

    collector.extend(index_packs);
    Ok(GlobalIndex::new_from_index(collector.into_index()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repofile::indexfile::IndexMarkType;

    fn pack(id: &str, mark: IndexMarkType) -> IndexPack {
        IndexPack {
            id: id.parse().unwrap(),
            size: Some(10),
            mark,
            ..Default::default()
        }
    }

    #[test]
    fn check_pack_keeps_all_marks_when_pack_size_matches() {
        let packs = [
            pack(
                "0000000000000000000000000000000000000000000000000000000000000001",
                IndexMarkType::None,
            ),
            pack(
                "0000000000000000000000000000000000000000000000000000000000000002",
                IndexMarkType::Delete,
            ),
            pack(
                "0000000000000000000000000000000000000000000000000000000000000003",
                IndexMarkType::Recover,
            ),
        ];
        let mut checker = PackChecker::from_iter(packs.iter().map(|pack| (pack.id, 10)));
        let mut index_file = IndexFile::default();
        for pack in packs.iter().cloned() {
            index_file.add(pack);
        }

        let (repaired, changed) = checker.check_index(index_file, false);

        assert!(!changed);
        let marks: HashMap<_, _> = repaired
            .all_packs()
            .map(|pack| (pack.id, pack.mark))
            .collect();
        assert_eq!(marks.len(), packs.len());
        for pack in packs {
            assert_eq!(marks.get(&pack.id), Some(&pack.mark));
        }
        checker.finalize();
        assert_eq!(checker.len(), 0);
    }

    #[test]
    fn check_pack_preserves_marks_when_rebuilding_mismatched_packs() {
        let packs = [
            pack(
                "0000000000000000000000000000000000000000000000000000000000000001",
                IndexMarkType::None,
            ),
            pack(
                "0000000000000000000000000000000000000000000000000000000000000002",
                IndexMarkType::Delete,
            ),
            pack(
                "0000000000000000000000000000000000000000000000000000000000000003",
                IndexMarkType::Recover,
            ),
        ];
        let mut checker = PackChecker::from_iter(packs.iter().map(|pack| (pack.id, 11)));
        let mut index_file = IndexFile::default();
        for pack in packs.iter().cloned() {
            index_file.add(pack);
        }

        let (repaired, changed) = checker.check_index(index_file, false);

        assert!(changed);
        assert!(repaired.is_empty());
        checker.finalize();
        let rebuilt: HashMap<_, _> = checker
            .into_pack_checker_infos()
            .map(|(id, mark, info)| (id, (mark, info.size, info.size_hint)))
            .collect();
        assert_eq!(rebuilt.len(), packs.len());
        for pack in packs {
            let (mark, size, size_hint) = rebuilt.get(&pack.id).unwrap();
            assert_eq!(*mark, pack.mark);
            assert_eq!(*size, 11);
            assert!(size_hint.is_some());
        }
    }

    #[test]
    fn check_pack_marks_unindexed_packs_for_recovery() {
        let unindexed = pack(
            "0000000000000000000000000000000000000000000000000000000000000001",
            IndexMarkType::Recover,
        );
        let mut checker = PackChecker::from_iter([(unindexed.id, 10)]);

        let (repaired, changed) = checker.check_index(IndexFile::default(), false);

        assert!(!changed);
        assert!(repaired.is_empty());
        checker.finalize();
        let rebuilt: Vec<_> = checker
            .into_pack_checker_infos()
            .map(|(id, mark, info)| (id, mark, info.size, info.size_hint))
            .collect();
        assert_eq!(
            rebuilt,
            vec![(unindexed.id, IndexMarkType::Recover, 10, None)]
        );
    }
}
