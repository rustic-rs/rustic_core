//! `repair` index subcommand
use derive_setters::Setters;
use log::{debug, info, warn};

use std::collections::{HashMap, HashSet};

use crate::{
    backend::{
        FileType, ReadBackend, WriteBackend,
        decrypt::{DecryptReadBackend, DecryptWriteBackend},
    },
    error::{ErrorKind, RusticError, RusticResult},
    index::{GlobalIndex, binarysorted::IndexCollector, indexer::Indexer},
    repofile::{IndexFile, IndexPack, PackHeader, PackHeaderRef, packfile::PackId},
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
    let mut checker = PackChecker::new(repo, true)?;

    let p = repo.progress_counter("reading index...");
    for index in be.stream_all::<IndexFile>(&p)? {
        let (index_id, index) = index?;
        let (new_index, changed) = checker.check_pack(index, opts.read_all);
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
    p.finish();

    let pack_read_header = checker.into_pack_to_read();
    repo.warm_up_wait(pack_read_header.iter().map(|(id, _, _)| *id))?;

    let indexer = Indexer::new(be.clone()).into_shared();
    let p = repo.progress_counter("reading pack headers");

    p.set_length(pack_read_header.len());
    for (id, size_hint, packsize) in pack_read_header {
        debug!("reading pack {id}...");
        match PackHeader::from_file(be, id, size_hint, packsize) {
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

struct PackChecker {
    packs: HashMap<PackId, u32>,
    /// whether all packs could be listed
    listing_complete: bool,
    /// listed packs which were already found in an index file (only kept if the listing is incomplete)
    seen: HashSet<PackId>,
    packs_to_read: Vec<(PackId, Option<u32>, u32)>,
}

impl PackChecker {
    /// Creates a new `PackChecker` from the listed packs.
    ///
    /// If `lenient` is set, a listing error is logged as a warning, and packs which are not
    /// listed are kept in the index. Otherwise, a listing error is returned.
    fn new<S: Open>(repo: &Repository<S>, lenient: bool) -> RusticResult<Self> {
        let be = repo.dbe();
        let p = repo.progress_spinner("listing packs...");
        let (list, errors) = if lenient {
            be.list_with_size_and_errors(FileType::Pack)
        } else {
            (be.list_with_size(FileType::Pack)?, Vec::new())
        };
        for err in &errors {
            warn!(
                "error listing packs (-> keeping packs which are not listed in the index): {}",
                err.display_log()
            );
        }
        let packs: HashMap<_, _> = list
            .into_iter()
            .map(|(id, size)| (PackId::from(id), size))
            .collect();
        p.finish();

        Ok(Self {
            packs,
            listing_complete: errors.is_empty(),
            seen: HashSet::new(),
            packs_to_read: Vec::new(),
        })
    }

    fn check_pack(&mut self, indexfile: IndexFile, read_all: bool) -> (IndexFile, bool) {
        let mut new_index = IndexFile::default();
        let mut changed = false;
        for p in indexfile.all_packs() {
            let index_size = p.pack_size();
            let id = p.id;
            match self.packs.remove(&id) {
                None if !self.listing_complete && !self.seen.contains(&id) => {
                    // the pack may exist in a part of the repository which could not be listed => keep it
                    new_index.add(p);
                }
                None => {
                    // this pack either does not exist or was already indexed in another index file => remove from index!
                    debug!("removing non-existing pack {id} from index");
                    changed = true;
                }
                Some(size) => {
                    if !self.listing_complete {
                        _ = self.seen.insert(id);
                    }
                    if index_size != size {
                        info!(
                            "pack {id}: size computed by index: {index_size}, actual size: {size}, will re-read header"
                        );
                    }

                    if index_size != size || read_all {
                        // pack exists, but sizes do not match or we want to read all pack files
                        self.packs_to_read.push((
                            id,
                            Some(PackHeaderRef::from_index_pack(&p).size()),
                            size,
                        ));
                        changed = true;
                    } else {
                        new_index.add(p);
                    }
                }
            }
        }
        (new_index, changed)
    }

    fn into_pack_to_read(mut self) -> Vec<(PackId, Option<u32>, u32)> {
        // add packs which are listed but not contained in the index
        self.packs_to_read
            .extend(self.packs.into_iter().map(|(id, size)| (id, None, size)));
        self.packs_to_read
    }
}

pub(crate) fn index_checked_from_collector<S: Open>(
    repo: &Repository<S>,
    mut collector: IndexCollector,
) -> RusticResult<GlobalIndex> {
    let mut checker = PackChecker::new(repo, false)?;
    let be = repo.dbe();

    let p = repo.progress_counter("reading index...");
    for index in be.stream_all::<IndexFile>(&p)? {
        collector.extend(checker.check_pack(index?.1, false).0.packs);
    }
    p.finish();

    let pack_read_header = checker.into_pack_to_read();
    repo.warm_up_wait(pack_read_header.iter().map(|(id, _, _)| *id))?;

    let p = repo.progress_counter("reading pack headers");

    p.set_length(pack_read_header.len());

    let index_packs: Vec<_> = pack_read_header
        .into_iter()
        .map(|(id, size_hint, packsize)| {
            debug!("reading pack {id}...");
            let pack = IndexPack {
                id,
                blobs: PackHeader::from_file(be, id, size_hint, packsize)?.into_blobs(),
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
    use crate::id::Id;

    fn checker(listing_complete: bool) -> PackChecker {
        PackChecker {
            packs: HashMap::new(),
            listing_complete,
            seen: HashSet::new(),
            packs_to_read: Vec::new(),
        }
    }

    fn index_with_one_pack() -> IndexFile {
        let mut index = IndexFile::default();
        index.add(IndexPack {
            id: PackId::from(Id::random()),
            ..Default::default()
        });
        index
    }

    #[test]
    fn unlisted_pack_is_removed_if_listing_is_complete() {
        let (new_index, changed) = checker(true).check_pack(index_with_one_pack(), false);
        assert!(changed);
        assert!(new_index.is_empty());
    }

    #[test]
    fn unlisted_pack_is_kept_if_listing_is_incomplete() {
        let (new_index, changed) = checker(false).check_pack(index_with_one_pack(), false);
        assert!(!changed);
        assert_eq!(new_index.len(), 1);
    }

    #[test]
    fn listed_pack_is_removed_from_a_second_index_file_if_listing_is_incomplete() {
        let index = index_with_one_pack();
        let mut checker = checker(false);
        let pack = &index.packs[0];
        _ = checker.packs.insert(pack.id, pack.pack_size());

        let (first, _) = checker.check_pack(index.clone(), false);
        let (second, changed) = checker.check_pack(index, false);
        assert_eq!(first.len(), 1);
        assert!(changed);
        assert!(second.is_empty());
    }
}
