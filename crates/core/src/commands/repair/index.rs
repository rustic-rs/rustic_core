//! `repair` index subcommand
use derive_setters::Setters;
use log::{debug, info, warn};

use std::collections::HashMap;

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
    let mut checker = PackChecker::new(repo)?;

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
    /// Packs kept as marked entries (to-delete or to-recover) whose pack file is still there.
    /// A later live entry for the same pack keeps the live entry instead (#697).
    marked_packs: HashMap<PackId, u32>,
    packs_to_read: Vec<(PackId, Option<u32>, u32)>,
}

impl PackChecker {
    fn new<S: Open>(repo: &Repository<S>) -> RusticResult<Self> {
        let be = repo.dbe();
        let p = repo.progress_spinner("listing packs...");
        let packs: HashMap<_, _> = be
            .list_with_size(FileType::Pack)?
            .into_iter()
            .map(|(id, size)| (PackId::from(id), size))
            .collect();
        p.finish();

        Ok(Self {
            packs,
            marked_packs: HashMap::new(),
            packs_to_read: Vec::new(),
        })
    }

    fn check_pack(&mut self, indexfile: IndexFile, read_all: bool) -> (IndexFile, bool) {
        let mut new_index = IndexFile::default();
        let mut changed = false;
        for p in indexfile.all_packs() {
            let index_size = p.pack_size();
            let id = p.id;
            let marked = p.has_mark();
            // #697: a marked entry which was seen first must not hide a live entry for the
            // same pack in another index file, so a live entry can reuse the pack from there.
            let size = self.packs.remove(&id).or_else(|| {
                if marked {
                    None
                } else {
                    self.marked_packs.remove(&id)
                }
            });
            match size {
                None => {
                    // this pack either does not exist or was already indexed in another index file => remove from index!
                    debug!("removing non-existing pack {id} from index");
                    changed = true;
                }
                Some(size) => {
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
                        if marked {
                            _ = self.marked_packs.insert(id, size);
                        }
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
    let mut checker = PackChecker::new(repo)?;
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
    use super::PackChecker;
    use crate::repofile::{IndexFile, IndexPack, packfile::PackId};
    use std::collections::HashMap;

    fn pack(byte: u8, size: u32) -> IndexPack {
        IndexPack {
            id: format!("{byte:02x}").repeat(32).parse::<PackId>().unwrap(),
            size: Some(size),
            ..Default::default()
        }
    }

    fn checker(packs: Vec<(PackId, u32)>) -> PackChecker {
        PackChecker {
            packs: packs.into_iter().collect(),
            marked_packs: HashMap::new(),
            packs_to_read: Vec::new(),
        }
    }

    #[test]
    fn live_entry_wins_over_marked_entry_from_earlier_index_file() {
        let p = pack(1, 100);
        let id = p.id;
        let mut c = checker(vec![(id, 100)]);
        let marked = IndexFile {
            packs_to_delete: vec![p.clone()],
            ..Default::default()
        };
        let (marked_index, changed) = c.check_pack(marked, false);
        assert_eq!(marked_index.packs_to_delete.len(), 1);
        assert!(!changed);

        let live = IndexFile {
            packs: vec![p],
            ..Default::default()
        };
        let (live_index, changed) = c.check_pack(live, false);
        assert_eq!(live_index.packs.len(), 1);
        assert_eq!(live_index.packs[0].id, id);
        assert!(!changed);
        assert!(c.packs_to_read.is_empty());
    }

    #[test]
    fn live_entry_wins_over_marked_entry_from_later_index_file() {
        let p = pack(2, 100);
        let id = p.id;
        let mut c = checker(vec![(id, 100)]);
        let live = IndexFile {
            packs: vec![p.clone()],
            ..Default::default()
        };
        let (live_index, changed) = c.check_pack(live, false);
        assert_eq!(live_index.packs.len(), 1);
        assert!(!changed);

        let marked = IndexFile {
            packs_to_delete: vec![p],
            ..Default::default()
        };
        let (marked_index, changed) = c.check_pack(marked, false);
        assert!(marked_index.is_empty());
        assert!(changed);
        assert!(c.packs_to_read.is_empty());
    }

    #[test]
    fn marked_entry_is_kept_when_no_live_entry_exists() {
        let p = pack(3, 100);
        let id = p.id;
        let mut c = checker(vec![(id, 100)]);
        let marked = IndexFile {
            packs_to_delete: vec![p],
            ..Default::default()
        };
        let (marked_index, changed) = c.check_pack(marked, false);
        assert_eq!(marked_index.packs_to_delete.len(), 1);
        assert!(!changed);
        assert!(c.into_pack_to_read().is_empty());
    }
}
