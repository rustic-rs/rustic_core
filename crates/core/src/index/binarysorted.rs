use rayon::prelude::*;

use crate::{
    blob::{BlobId, BlobLocation, BlobType, BlobTypeMap, Initialize},
    index::{IndexEntry, ReadIndex},
    repofile::{
        indexfile::{IndexBlob, IndexPack},
        packfile::PackId,
    },
};

/// A sorted entry in the index. This has a size of 48 bytes (32 bytes for the id, 4 bytes for the pack index and 12 bytes for the location)
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SortedEntry {
    /// The ID of the entry.
    id: BlobId,
    /// The index of the pack containing the entry.
    pack_idx: u32,
    /// The location of the entry in the pack.
    location: BlobLocation,
}

/// `IndexType` determines which information is stored in the index.
#[derive(Debug, Clone, Copy)]
pub enum IndexType {
    /// Index everything.
    Full,
    /// Index only Ids for data blobs (+ full information for tree blobs)
    DataIds,
    /// Index only trees.
    OnlyTrees,
}

// TODO: add documentation!
#[derive(Debug, Default)]
pub(crate) enum EntriesVariants {
    #[default]
    None,
    Ids(Vec<BlobId>),
    FullEntries(Vec<SortedEntry>),
}

impl EntriesVariants {
    fn reserve(&mut self, additional: usize) {
        match self {
            Self::None => {}
            Self::Ids(ids) => ids.reserve(additional),
            Self::FullEntries(entries) => entries.reserve(additional),
        }
    }

    fn push(&mut self, entry: SortedEntry) {
        match self {
            Self::None => {}
            Self::Ids(ids) => ids.push(entry.id),
            Self::FullEntries(entries) => entries.push(entry),
        }
    }

    fn sort_by_id(&mut self) {
        match self {
            Self::None => {}
            Self::Ids(ids) => ids.par_sort_unstable(),
            Self::FullEntries(entries) => entries.par_sort_unstable_by_key(|e| e.id),
        }
    }

    fn find(&self, id: &BlobId) -> Option<&SortedEntry> {
        let Self::FullEntries(entries) = self else {
            return None;
        };
        entries
            .binary_search_by_key(id, |e| e.id)
            .ok()
            .map(|index| &entries[index])
    }

    /// Every entry of `id`, which sit side by side as the entries are sorted by id.
    fn find_all(&self, id: &BlobId) -> &[SortedEntry] {
        let Self::FullEntries(entries) = self else {
            return &[];
        };
        let start = entries.partition_point(|e| e.id < *id);
        let count = entries[start..].iter().take_while(|e| e.id == *id).count();
        &entries[start..start + count]
    }

    fn contains(&self, id: &BlobId) -> bool {
        match self {
            Self::FullEntries(entries) => entries.binary_search_by_key(id, |e| e.id).is_ok(),
            Self::Ids(ids) => ids.binary_search(id).is_ok(),
            Self::None => false,
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct TypeIndexCollector {
    packs: Vec<(PackId, u32)>,
    entries: EntriesVariants,
    marked_packs: Vec<(PackId, u32)>,
    marked_entries: EntriesVariants,
    total_size: u64,
}

#[derive(Default, Debug)]
pub struct IndexCollector(BlobTypeMap<TypeIndexCollector>);

#[derive(Debug)]
pub struct PackIndexIterator {
    packs: Vec<PackId>,
    entries: EntriesVariants,
    tpe: BlobType,
    pack_idx: u32,
    idx: usize,
}

#[derive(Debug)]
pub(crate) struct TypeIndex {
    packs: Vec<PackId>,
    entries: EntriesVariants,
    marked_packs: Vec<PackId>,
    marked_entries: EntriesVariants,
    total_size: u64,
}

impl TypeIndex {
    fn packs_and_entries_into_pack_iter(
        packs: Vec<PackId>,
        mut entries: EntriesVariants,
        tpe: BlobType,
    ) -> PackIndexIterator {
        // sort entries by pack
        if let EntriesVariants::FullEntries(entries) = &mut entries {
            entries.par_sort_unstable_by(|e1, e2| e1.pack_idx.cmp(&e2.pack_idx));
        }
        PackIndexIterator {
            packs,
            entries,
            tpe,
            idx: 0,
            pack_idx: 0,
        }
    }

    // turn this TypeIndex into an iterator yielding IndexPacks.
    fn into_pack_iter(self, tpe: BlobType) -> impl Iterator<Item = IndexPack> {
        Self::packs_and_entries_into_pack_iter(self.packs, self.entries, tpe).chain(
            Self::packs_and_entries_into_pack_iter(self.marked_packs, self.marked_entries, tpe),
        )
    }
}

#[derive(Debug)]
pub struct Index(BlobTypeMap<TypeIndex>);

impl Index {
    /// drop all index entries related to data blobs
    pub(crate) fn drop_data(self) -> Self {
        Self(self.0.map(|blob_type, i| {
            if blob_type == BlobType::Data {
                TypeIndex {
                    packs: Vec::new(),
                    entries: EntriesVariants::None,
                    marked_packs: Vec::new(),
                    marked_entries: EntriesVariants::None,
                    total_size: 0,
                }
            } else {
                i
            }
        }))
    }

    // Turns Collector into an iterator yielding PackIndex
    pub fn into_pack_iter(self) -> impl Iterator<Item = IndexPack> {
        self.0
            .into_iter()
            .flat_map(|(tpe, tc)| tc.into_pack_iter(tpe))
    }
}

impl IndexCollector {
    #[must_use]
    pub fn new(tpe: IndexType) -> Self {
        let empty_entries = |blob_type| match (blob_type, tpe) {
            (BlobType::Tree, _) | (BlobType::Data, IndexType::Full) => {
                EntriesVariants::FullEntries(Vec::new())
            }
            (BlobType::Data, IndexType::DataIds) => EntriesVariants::Ids(Vec::new()),
            (BlobType::Data, IndexType::OnlyTrees) => EntriesVariants::None,
        };

        Self(BlobTypeMap::init(|blob_type| TypeIndexCollector {
            entries: empty_entries(blob_type),
            marked_entries: empty_entries(blob_type),
            ..Default::default()
        }))
    }

    #[must_use]
    pub fn tree_packs(&self) -> &Vec<(PackId, u32)> {
        &self.0[BlobType::Tree].packs
    }

    // Turns Collector into an index by sorting the entries by ID.
    #[must_use]
    pub fn into_index(self) -> Index {
        Index(self.0.map(|_, mut tc| {
            tc.entries.sort_by_id();
            tc.marked_entries.sort_by_id();

            TypeIndex {
                packs: tc.packs.into_iter().map(|(id, _)| id).collect(),
                entries: tc.entries,
                marked_packs: tc.marked_packs.into_iter().map(|(id, _)| id).collect(),
                marked_entries: tc.marked_entries,
                total_size: tc.total_size,
            }
        }))
    }
}

impl Extend<IndexPack> for IndexCollector {
    fn extend<T>(&mut self, iter: T)
    where
        T: IntoIterator<Item = IndexPack>,
    {
        for p in iter {
            let size = p.pack_size();
            let tc = &mut self.0[p.blob_type()];
            tc.total_size += u64::from(size);

            let (packs, entries) = if p.has_mark() {
                (&mut tc.marked_packs, &mut tc.marked_entries)
            } else {
                (&mut tc.packs, &mut tc.entries)
            };

            let pack_idx = u32::try_from(packs.len()).expect("pack count doesn't fit into u32");
            packs.push((p.id, size));

            entries.reserve(p.blobs.len());
            for blob in &p.blobs {
                entries.push(SortedEntry {
                    id: blob.id,
                    pack_idx,
                    location: blob.location,
                });
            }
        }
    }
}

impl Iterator for PackIndexIterator {
    type Item = IndexPack;

    fn next(&mut self) -> Option<Self::Item> {
        let pack_count = u32::try_from(self.packs.len()).expect("pack count should fit into u32");
        if self.pack_idx >= pack_count {
            return None;
        }

        let mut pack = IndexPack {
            id: self.packs[self.pack_idx as usize],
            ..Default::default()
        };

        if let EntriesVariants::FullEntries(entries) = &self.entries {
            while self.idx < entries.len() && entries[self.idx].pack_idx == self.pack_idx {
                let entry = &entries[self.idx];
                pack.blobs.push(IndexBlob {
                    id: entry.id,
                    tpe: self.tpe,
                    location: entry.location,
                });
                self.idx += 1;
            }
        }
        self.pack_idx += 1;

        Some(pack)
    }
}

impl ReadIndex for Index {
    fn get_id(&self, blob_type: BlobType, id: &BlobId) -> Option<IndexEntry> {
        let tc = &self.0[blob_type];
        let entry_in = |packs: &[PackId], entries: &EntriesVariants| {
            entries.find(id).map(|entry| IndexEntry {
                blob_type,
                pack: packs[entry.pack_idx as usize],
                location: entry.location,
            })
        };

        entry_in(&tc.packs, &tc.entries).or_else(|| entry_in(&tc.marked_packs, &tc.marked_entries))
    }

    fn get_ids<'a>(
        &'a self,
        blob_type: BlobType,
        id: &'a BlobId,
    ) -> impl Iterator<Item = IndexEntry> + 'a {
        let tc = &self.0[blob_type];
        let entries_in = move |packs: &'a [PackId], entries: &'a EntriesVariants| {
            entries.find_all(id).iter().map(move |entry| IndexEntry {
                blob_type,
                pack: packs[entry.pack_idx as usize],
                location: entry.location,
            })
        };

        entries_in(&tc.packs, &tc.entries).chain(entries_in(&tc.marked_packs, &tc.marked_entries))
    }

    fn total_size(&self, blob_type: BlobType) -> u64 {
        self.0[blob_type].total_size
    }

    fn has(&self, blob_type: BlobType, id: &BlobId) -> bool {
        self.0[blob_type].entries.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;
    use crate::{RusticResult, repofile::indexfile::IndexFile};

    const JSON_INDEX: &str = r#"
{"packs":[{"id":"217f145b63fbc10267f5a686186689ea3389bed0d6a54b50ffc84d71f99eb7fa",
           "blobs":[{"id":"a3e048f1073299310981d8f5447861df0eca26a706645b5e2fa355c31c2205ed",
                     "type":"data",
                     "offset":0,
                     "length":2869,
                     "uncompressed_length":9987},
                    {"id":"458c0b9b656a6593b7ba85ecdbfe85d6cb32af70c2e9c5fd1871cf3dccc39044",
                     "type":"data",
                     "offset":2869,
                     "length":2316,
                     "uncompressed_length":7370},
                    {"id":"fac5e908151e565267570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef",
                     "type":"data",
                     "offset":5185,
                     "length":2095,
                     "uncompressed_length":6411}
                   ]},
          {"id":"3b25ec6d16401c31099c259311562160b1b5efbcf70bd69d0463104d3b8148fc",
           "blobs":[{"id":"620b2cef43d4c7aab3d7c911a3c0e872d2e0e70f170201002b8af8fb98c59da5",
                     "type":"data",
                     "offset":6324,
                     "length":1413,
                     "uncompressed_length":3752},
                    {"id":"ee67585c7c53324e74537ab7aa44f889c0767c1b67e7e336fae6204aef2d4c73",
                     "type":"data",
                     "offset":7737,
                     "length":7686,
                     "uncompressed_length":29928},
                    {"id":"8aaa5f7f6c7b4a5ea5c70a744bf40002c54542e5a573c13d41ac9c8b17f426c1",
                     "type":"data",
                     "offset":15423,
                     "length":1419,
                     "uncompressed_length":3905},
                   {"id":"f2ca1bb6c7e907d06dafe4687e579fce76b37e4e93b7605022da52e6ccc26fd2",
                    "type":"data",
                    "offset":16842,
                    "length":46,
                    "uncompressed_length":5}
                  ]},
         {"id":"8431a27d38dd7d192dc37abd43a85d6dc4298de72fc8f583c5d7cdd09fa47274",
          "blobs":[{"id":"3b25ec6d16401c31099c259311562160b1b5efbcf70bd69d0463104d3b8148fc",
                    "type":"tree",
                    "offset":0,
                    "length":794,
                    "uncompressed_length":3030},
                   {"id":"2ef8decbd2a17d9bfb1b35cfbdcd368175ea86d05dd93a4751fdacbe5213e611",
                    "type":"tree",
                    "offset":794,
                    "length":592,
                    "uncompressed_length":1912}
                  ]}
        ]}"#;

    fn index(it: IndexType) -> Index {
        let index: IndexFile = serde_json::from_str(JSON_INDEX).unwrap();
        let mut collector = IndexCollector::new(it);
        collector.extend(index.packs);
        collector.into_index()
    }

    #[test]
    fn blobs_of_marked_packs_are_found_but_not_reused() -> RusticResult<()> {
        let mut index_file: IndexFile = serde_json::from_str(JSON_INDEX).unwrap();
        index_file.packs_to_delete = index_file.packs.split_off(1);
        let mut collector = IndexCollector::new(IndexType::Full);
        collector.extend(index_file.all_packs());
        let index = collector.into_index();

        let live_pack: PackId =
            "217f145b63fbc10267f5a686186689ea3389bed0d6a54b50ffc84d71f99eb7fa".parse()?;
        let live_blob =
            "fac5e908151e565267570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef".parse()?;
        assert!(index.has(BlobType::Data, &live_blob));
        assert_eq!(
            index.get_id(BlobType::Data, &live_blob).map(|e| e.pack),
            Some(live_pack)
        );

        let marked_blob =
            "620b2cef43d4c7aab3d7c911a3c0e872d2e0e70f170201002b8af8fb98c59da5".parse()?;
        assert!(!index.has(BlobType::Data, &marked_blob));
        assert_eq!(
            index.get_id(BlobType::Data, &marked_blob).map(|e| e.pack),
            Some("3b25ec6d16401c31099c259311562160b1b5efbcf70bd69d0463104d3b8148fc".parse()?)
        );

        let iterated: Vec<_> = index.into_pack_iter().map(|p| p.id).collect();
        let packs: [PackId; _] = [
            "8431a27d38dd7d192dc37abd43a85d6dc4298de72fc8f583c5d7cdd09fa47274".parse()?,
            "217f145b63fbc10267f5a686186689ea3389bed0d6a54b50ffc84d71f99eb7fa".parse()?,
            "3b25ec6d16401c31099c259311562160b1b5efbcf70bd69d0463104d3b8148fc".parse()?,
        ];
        assert_eq!(iterated, packs);
        Ok(())
    }

    #[test]
    fn all_index_types() -> RusticResult<()> {
        for it in [IndexType::OnlyTrees, IndexType::DataIds, IndexType::Full] {
            let index = index(it);

            let id = "0000000000000000000000000000000000000000000000000000000000000000".parse()?;
            assert!(!index.has(BlobType::Data, &id));
            assert!(index.get_id(BlobType::Data, &id).is_none());
            assert!(!index.has(BlobType::Tree, &id));
            assert!(index.get_id(BlobType::Tree, &id).is_none());

            let id = "aac5e908151e5652b7570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef".parse()?;
            assert!(!index.has(BlobType::Data, &id));
            assert!(index.get_id(BlobType::Data, &id).is_none());
            assert!(!index.has(BlobType::Tree, &id));
            assert!(index.get_id(BlobType::Tree, &id).is_none());

            let id = "2ef8decbd2a17d9bfb1b35cfbdcd368175ea86d05dd93a4751fdacbe5213e611".parse()?;
            assert!(!index.has(BlobType::Data, &id));
            assert!(index.get_id(BlobType::Data, &id).is_none());
            assert!(index.has(BlobType::Tree, &id));
            assert_eq!(
                index.get_id(BlobType::Tree, &id),
                Some(IndexEntry {
                    blob_type: BlobType::Tree,
                    pack: "8431a27d38dd7d192dc37abd43a85d6dc4298de72fc8f583c5d7cdd09fa47274"
                        .parse()?,
                    location: BlobLocation {
                        offset: 794,
                        length: 592,
                        uncompressed_length: Some(NonZeroU32::new(1912).unwrap()),
                    }
                }),
            );
        }
        Ok(())
    }

    #[test]
    fn only_trees() -> RusticResult<()> {
        let index = index(IndexType::OnlyTrees);

        let id = "fac5e908151e565267570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef".parse()?;
        assert!(!index.has(BlobType::Data, &id));
        assert!(index.get_id(BlobType::Data, &id).is_none());
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());

        let id = "620b2cef43d4c7aab3d7c911a3c0e872d2e0e70f170201002b8af8fb98c59da5".parse()?;
        assert!(!index.has(BlobType::Data, &id));
        assert!(index.get_id(BlobType::Data, &id).is_none());
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());
        Ok(())
    }

    #[test]
    fn full_trees() -> RusticResult<()> {
        let index = index(IndexType::DataIds);

        let id = "fac5e908151e565267570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef".parse()?;
        assert!(index.has(BlobType::Data, &id));
        assert!(index.get_id(BlobType::Data, &id).is_none());
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());

        let id = "620b2cef43d4c7aab3d7c911a3c0e872d2e0e70f170201002b8af8fb98c59da5".parse()?;
        assert!(index.has(BlobType::Data, &id));
        assert!(index.get_id(BlobType::Data, &id).is_none());
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());
        Ok(())
    }

    #[test]
    fn full() -> RusticResult<()> {
        let index = index(IndexType::Full);

        let id = "fac5e908151e565267570108127b96e6bae22bcdda1d3d867f63ed1555fc8aef".parse()?;
        assert!(index.has(BlobType::Data, &id));
        assert_eq!(
            index.get_id(BlobType::Data, &id),
            Some(IndexEntry {
                blob_type: BlobType::Data,
                pack: "217f145b63fbc10267f5a686186689ea3389bed0d6a54b50ffc84d71f99eb7fa".parse()?,
                location: BlobLocation {
                    offset: 5185,
                    length: 2095,
                    uncompressed_length: Some(NonZeroU32::new(6411).unwrap()),
                }
            }),
        );
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());

        let id = "620b2cef43d4c7aab3d7c911a3c0e872d2e0e70f170201002b8af8fb98c59da5".parse()?;
        assert!(index.has(BlobType::Data, &id));
        assert_eq!(
            index.get_id(BlobType::Data, &id),
            Some(IndexEntry {
                blob_type: BlobType::Data,
                pack: "3b25ec6d16401c31099c259311562160b1b5efbcf70bd69d0463104d3b8148fc".parse()?,
                location: BlobLocation {
                    offset: 6324,
                    length: 1413,
                    uncompressed_length: Some(NonZeroU32::new(3752).unwrap()),
                }
            }),
        );
        assert!(!index.has(BlobType::Tree, &id));
        assert!(index.get_id(BlobType::Tree, &id).is_none());
        Ok(())
    }
}
