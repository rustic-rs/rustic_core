//! `repair snapshots` subcommand
use derive_setters::Setters;
use log::{info, warn};

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use crate::{
    backend::{decrypt::DecryptWriteBackend, node::NodeType},
    blob::tree::modify::{
        ModifierAction, ModifierChange, NodeAction, TreeAction, TreeModifier, Visitor,
    },
    blob::tree::{Tree, TreeId},
    error::{ErrorKind, RusticError, RusticResult},
    index::ReadGlobalIndex,
    repofile::{Node, SnapshotFile, StringList, snapshotfile::SnapshotId},
    repository::{IndexedFull, Repository},
};

#[cfg_attr(feature = "clap", derive(clap::Parser))]
#[derive(Debug, Setters)]
#[setters(into)]
#[non_exhaustive]
/// Options for the `repair snapshots` command
pub struct RepairSnapshotsOptions {
    /// Also remove defect snapshots
    ///
    /// # Warning
    ///
    /// * This can result in data loss!
    #[cfg_attr(feature = "clap", clap(long))]
    pub delete: bool,

    /// Append this suffix to repaired directory or file name
    #[cfg_attr(
        feature = "clap",
        clap(long, value_name = "SUFFIX", default_value = ".repaired")
    )]
    pub suffix: String,

    /// Tag list to set on repaired snapshots (can be specified multiple times)
    #[cfg_attr(
        feature = "clap",
        clap(long, value_name = "TAG[,TAG,..]", default_value = "repaired")
    )]
    pub tag: Vec<StringList>,
}

impl Default for RepairSnapshotsOptions {
    fn default() -> Self {
        Self {
            delete: true,
            suffix: ".repaired".to_string(),
            tag: vec![StringList(BTreeSet::from(["repaired".to_string()]))],
        }
    }
}

pub(crate) struct RepairState<'a, I: ReadGlobalIndex> {
    opts: &'a RepairSnapshotsOptions,
    index: &'a I,
    changed: BTreeMap<TreeId, TreeId>,
    unchanged: BTreeSet<TreeId>,
    delete: Vec<SnapshotId>,
}

impl<'a, I: ReadGlobalIndex> RepairState<'a, I> {
    fn new(opts: &'a RepairSnapshotsOptions, index: &'a I) -> Self {
        Self {
            opts,
            index,
            changed: BTreeMap::new(),
            unchanged: BTreeSet::new(),
            delete: Vec::new(),
        }
    }
}

impl<I: ReadGlobalIndex> Visitor for RepairState<'_, I> {
    fn pre_process(&self, _path: &PathBuf, id: TreeId) -> ModifierAction {
        if self.unchanged.contains(&id) {
            ModifierAction::Change(ModifierChange::Unchanged)
        } else if let Some(r) = self.changed.get(&id) {
            ModifierAction::Change(ModifierChange::Changed(*r))
        } else {
            ModifierAction::Process(id)
        }
    }
    fn pre_process_tree(&mut self, tree: RusticResult<Tree>) -> RusticResult<TreeAction> {
        Ok(tree.map_or_else(
            |err| {
                warn!("{}", err.display_log()); // TODO: id in error message
                TreeAction::ProcessChangedTree(Tree::new())
            },
            TreeAction::ProcessUnchangedTree,
        ))
    }

    fn process_node(&mut self, _path: &PathBuf, mut node: Node, _id: TreeId) -> NodeAction {
        match node.node_type {
            NodeType::File => {
                let mut file_changed = false;
                let mut new_content = Vec::new();
                let mut new_size = 0;
                if let Some(content) = node.content.take() {
                    for blob in content {
                        self.index.get_data(&blob).map_or_else(
                            || {
                                file_changed = true;
                            },
                            |ie| {
                                new_content.push(blob);
                                new_size += u64::from(ie.data_length());
                            },
                        );
                    }
                } else {
                    file_changed = true;
                }
                if file_changed {
                    warn!("file {}: contents are missing", node.name);
                    node.name += &self.opts.suffix;
                } else if new_size != node.meta.size {
                    info!("file {}: corrected file size", node.name);
                    file_changed = true;
                }
                node.content = Some(new_content);
                node.meta.size = new_size;
                NodeAction::Node(node, file_changed)
            }
            NodeType::Dir => {
                if let Some(subtree) = node.subtree {
                    NodeAction::VisitTree(subtree, node, false)
                } else {
                    NodeAction::CreateTree(node)
                }
            }
            _ => NodeAction::Node(node, false), // Other types: no check needed
        }
    }
    fn post_process(&mut self, _path: PathBuf, id: TreeId, new_id: Option<TreeId>, _tree: &Tree) {
        if let Some(new_id) = new_id {
            _ = self.changed.insert(id, new_id);
        } else {
            _ = self.unchanged.insert(id);
        }
    }
}

/// Runs the `repair snapshots` command
///
/// # Type Parameters
///
/// * `P` - The progress bar type
/// * `S` - The type of the indexed tree.
///
/// # Arguments
///
/// * `repo` - The repository to repair
/// * `opts` - The repair options to use
/// * `snapshots` - The snapshots to repair
/// * `dry_run` - Whether to actually modify the repository or just print what would be done
pub(crate) fn repair_snapshots<S: IndexedFull>(
    repo: &Repository<S>,
    opts: &RepairSnapshotsOptions,
    snapshots: Vec<SnapshotFile>,
    dry_run: bool,
) -> RusticResult<()> {
    let be = repo.dbe();
    let config_file = repo.config();

    if opts.delete && config_file.append_only == Some(true) {
        return Err(RusticError::new(
            ErrorKind::AppendOnly,
            "Removing snapshots is not allowed in append-only repositories. Please disable append-only mode first, if you know what you are doing. Aborting.",
        ));
    }

    let mut state = RepairState::new(opts, repo.index());
    let modifier = TreeModifier::new(be, repo.index(), config_file, dry_run)?;
    // The repaired snapshots are saved once the packs and the index holding their new trees
    // are written, as rewrite and restic do: a copy saved before would name trees in no index
    // until then, or for good after a failed write or a stop.
    let mut repaired = Vec::new();

    for mut snap in snapshots {
        let snap_id = snap.id;
        info!("processing snapshot {snap_id}");
        // match repair_tree(
        //     repo.dbe(),
        //     opts,
        //     repo.index(),
        //    &packer,
        //     Some(snap.tree),
        //     &mut state,
        //     dry_run,
        // )? {
        //     (Changed::None, _) => {
        match modifier.modify_tree(PathBuf::new(), snap.tree, &mut state)? {
            ModifierChange::Unchanged => {
                info!("snapshot {snap_id} is ok.");
            }
            ModifierChange::Removed => {
                warn!("snapshot {snap_id}: root tree is damaged -> marking for deletion!");
                state.delete.push(snap_id);
            }
            ModifierChange::Changed(id) => {
                // change snapshot tree
                if snap.original.is_none() {
                    snap.original = Some(snap.id);
                }
                _ = snap.set_tags(opts.tag.clone());
                snap.tree = id;
                if dry_run {
                    info!("would have modified snapshot {snap_id}.");
                } else {
                    repaired.push(snap);
                }
                state.delete.push(snap_id);
            }
        }
    }
    modifier.finalize()?;

    for snap in repaired {
        let new_id = be.save_file(&snap)?;
        info!("saved modified snapshot {} as {new_id}.", snap.id);
    }

    if opts.delete {
        if dry_run {
            info!("would have removed {} snapshots.", state.delete.len());
        } else {
            be.delete_list(
                true,
                state.delete.iter(),
                repo.progress_counter("remove defect snapshots"),
            )?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blob::{BlobType, DataId},
        index::{
            GlobalIndex,
            binarysorted::{IndexCollector, IndexType},
        },
        repofile::indexfile::IndexPack,
    };

    #[test]
    fn test_process_node_file_without_content_does_not_panic() {
        let opts = RepairSnapshotsOptions::default();
        let index = GlobalIndex::new_from_index(IndexCollector::new(IndexType::Full).into_index());
        let mut state = RepairState::new(&opts, &index);

        let node = Node {
            name: "corrupt_file".to_string(),
            node_type: NodeType::File,
            content: None,
            ..Default::default()
        };

        let action = state.process_node(&PathBuf::new(), node, TreeId::default());
        match action {
            NodeAction::Node(repaired_node, changed) => {
                assert!(changed);
                assert_eq!(repaired_node.name, "corrupt_file.repaired");
                assert_eq!(repaired_node.content, Some(Vec::new()));
                assert_eq!(repaired_node.meta.size, 0);
            }
            _ => panic!("expected NodeAction::Node"),
        }
    }

    #[test]
    fn test_process_node_corrects_file_size() {
        let blob = DataId::default();
        let mut pack = IndexPack::default();
        // an uncompressed blob with 10 bytes of data and 32 bytes of encryption overhead
        pack.add(blob.into(), BlobType::Data, 0, 42, None);
        let mut collector = IndexCollector::new(IndexType::Full);
        collector.extend([pack]);

        let opts = RepairSnapshotsOptions::default();
        let index = GlobalIndex::new_from_index(collector.into_index());
        let mut state = RepairState::new(&opts, &index);

        let mut node = Node {
            name: "file".to_string(),
            node_type: NodeType::File,
            content: Some(vec![blob]),
            ..Default::default()
        };
        node.meta.size = 100;

        // The first run corrects the size, the second one has nothing left to do.
        for expect_changed in [true, false] {
            let action = state.process_node(&PathBuf::new(), node, TreeId::default());
            let NodeAction::Node(repaired_node, changed) = action else {
                panic!("expected NodeAction::Node");
            };
            assert_eq!(changed, expect_changed);
            assert_eq!(repaired_node.name, "file");
            assert_eq!(repaired_node.content, Some(vec![blob]));
            assert_eq!(repaired_node.meta.size, 10);
            node = repaired_node;
        }
    }
}
