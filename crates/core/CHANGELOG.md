# Changelog

All notable changes to this project will be documented in this file.

## [0.15.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.15.0...rustic_core-v0.15.1) - 2026-12-30

### Added

- Use features for opendal services ([#768](https://github.com/rustic-rs/rustic_core/pull/768))

### Fixed

- *(tree)* name the non-directory component in path errors ([#765](https://github.com/rustic-rs/rustic_core/pull/765))

## [0.15.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.14.0...rustic_core-v0.15.0) - 2026-12-27

### Added

- *(check)* add an option to read the packs no snapshot uses ([#742](https://github.com/rustic-rs/rustic_core/pull/742))
- make prune more resistant in combination with pre-0.14 prunes ([#664](https://github.com/rustic-rs/rustic_core/pull/664))

### Fixed

- *(check)* [**breaking**] use and read the marked packs as every other read does ([#736](https://github.com/rustic-rs/rustic_core/pull/736))
- *(repair)* list the index files before the packs ([#729](https://github.com/rustic-rs/rustic_core/pull/729))
- *(prune)* leave packs awaiting deletion out of max_unused ([#721](https://github.com/rustic-rs/rustic_core/pull/721))
- *(prune)* read the snapshots before the index ([#734](https://github.com/rustic-rs/rustic_core/pull/734))
- *(cache)* retry replacing a cached file on Windows ([#749](https://github.com/rustic-rs/rustic_core/pull/749))
- *(repair)* save a repaired snapshot after its trees are indexed ([#738](https://github.com/rustic-rs/rustic_core/pull/738))
- store a file's size as read, and restore a size-0 file's content ([#743](https://github.com/rustic-rs/rustic_core/pull/743))
- *(key)* try other key files when the first matching key can't decrypt the config ([#750](https://github.com/rustic-rs/rustic_core/pull/750))
- *(backup)* write a parent's tree again when the index lacks it ([#731](https://github.com/rustic-rs/rustic_core/pull/731))
- *(repair)* write the new index before removing the old one ([#719](https://github.com/rustic-rs/rustic_core/pull/719))
- *(restore)* set the remaining xattrs when one cannot be set ([#713](https://github.com/rustic-rs/rustic_core/pull/713))
- re-export ExtendedAttribute ([#753](https://github.com/rustic-rs/rustic_core/pull/753))
- *(blob)* [**breaking**] refuse a blob whose content is not its id ([#717](https://github.com/rustic-rs/rustic_core/pull/717))
- keep all pack states in `repair index` and to_indexed_checked ([#708](https://github.com/rustic-rs/rustic_core/pull/708))
- *(repair)* save corrected file sizes in repair snapshots ([#732](https://github.com/rustic-rs/rustic_core/pull/732))
- fail a range read that is not as long as asked ([#746](https://github.com/rustic-rs/rustic_core/pull/746))
- *(cache)* give every write of a cached file its own temporary file ([#649](https://github.com/rustic-rs/rustic_core/pull/649))
- [**breaking**] key a blob by its type and id in backup and prune ([#730](https://github.com/rustic-rs/rustic_core/pull/730))
- *(backend)* refuse a repository file whose content is not its id ([#715](https://github.com/rustic-rs/rustic_core/pull/715))
- *(forget)* bucket weekly rules by the ISO year and week ([#722](https://github.com/rustic-rs/rustic_core/pull/722))
- *(ignore)* name a listed entry's type when its metadata fails ([#691](https://github.com/rustic-rs/rustic_core/pull/691))
- *(vfs)* preserve snapshot timestamps ([#693](https://github.com/rustic-rs/rustic_core/pull/693))
- *(restore)* write zero blobs to a file that existed before ([#704](https://github.com/rustic-rs/rustic_core/pull/704))
- OR the char-device go mode flags instead of ANDing them ([#701](https://github.com/rustic-rs/rustic_core/pull/701))
- Add warm-up to copy command ([#696](https://github.com/rustic-rs/rustic_core/pull/696))
- *(index)* read blobs from packs marked for deletion when no live pack holds them ([#673](https://github.com/rustic-rs/rustic_core/pull/673))
- better error handling for Progress set_length ([#686](https://github.com/rustic-rs/rustic_core/pull/686))
- *(prune)* don't rewrite index files that the indexer wrote full ([#687](https://github.com/rustic-rs/rustic_core/pull/687))
- *(prune)* write the delete marks for unindexed packs when no index file is rewritten ([#669](https://github.com/rustic-rs/rustic_core/pull/669))
- *(restore)* return errors from restoring file contents instead of panicking ([#603](https://github.com/rustic-rs/rustic_core/pull/603))
- *(packer)* join the pack writer threads before finalize returns and on drop ([#672](https://github.com/rustic-rs/rustic_core/pull/672))
- relativize additional-pack warning ([#680](https://github.com/rustic-rs/rustic_core/pull/680))
- *(restore)* don't set permissions through a symlink that stands in for another node ([#650](https://github.com/rustic-rs/rustic_core/pull/650))

### Other

- update dependencies ([#759](https://github.com/rustic-rs/rustic_core/pull/759))
- [**breaking**] fix clippy lints and remove deprecated methods ([#751](https://github.com/rustic-rs/rustic_core/pull/751))
- [**breaking**] update MSRV ([#748](https://github.com/rustic-rs/rustic_core/pull/748))
- *(ignore)* skip the removed-entry test on Windows ([#747](https://github.com/rustic-rs/rustic_core/pull/747))
- Add unit-test for pack mark ordering ([#709](https://github.com/rustic-rs/rustic_core/pull/709))
- update zstd ([#707](https://github.com/rustic-rs/rustic_core/pull/707))
- update aes256ctr_poly1305aes ([#703](https://github.com/rustic-rs/rustic_core/pull/703))
- update opendal and jiff and others ([#695](https://github.com/rustic-rs/rustic_core/pull/695))

## [0.14.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.13.0...rustic_core-v0.14.0) - 2026-11-17

### Added

- count unreadable source files during backup ([#561](https://github.com/rustic-rs/rustic_core/pull/561))
- impl Serialize/Deserialize and Merge for ConfigOptions ([#559](https://github.com/rustic-rs/rustic_core/pull/559))

### Fixed

- *(chunker)* [**breaking**] prefill the whole rolling hash window ([#638](https://github.com/rustic-rs/rustic_core/pull/638))
- *(chunker)* keep chunks within bounds for a small min size ([#637](https://github.com/rustic-rs/rustic_core/pull/637))
- *(prune)* [**breaking**] Fix bug with concurrent prune runs and recovered packs ([#639](https://github.com/rustic-rs/rustic_core/pull/639))
- set is_hot from the repository in init_with_config ([#602](https://github.com/rustic-rs/rustic_core/pull/602))
- *(restore)* replace an entry that sits where a hardlink belongs ([#634](https://github.com/rustic-rs/rustic_core/pull/634))
- *(backup)* compare inodes unless ignore_inode is set ([#632](https://github.com/rustic-rs/rustic_core/pull/632))
- *(forget)* count minutes within the same hour for keep-minutely ([#633](https://github.com/rustic-rs/rustic_core/pull/633))
- *(prune)* safely handle directory nodes without subtree in find_used_blobs ([#587](https://github.com/rustic-rs/rustic_core/pull/587))
- *(restore)* prevent path traversal in LocalDestination ([#590](https://github.com/rustic-rs/rustic_core/pull/590))
- join tree loader threads before releasing the index ([#607](https://github.com/rustic-rs/rustic_core/pull/607))
- reject key files with invalid or excessive scrypt parameters ([#592](https://github.com/rustic-rs/rustic_core/pull/592))
- *(packer)* validate blob offsets and bounds in BlobCopier ([#591](https://github.com/rustic-rs/rustic_core/pull/591))
- don't overflow in BlobLocations::can_coalesce ([#589](https://github.com/rustic-rs/rustic_core/pull/589))
- *(tree)* safely handle directory nodes without subtree in NodeStreamer and merge_nodes ([#588](https://github.com/rustic-rs/rustic_core/pull/588))
- *(repair)* safely handle file nodes with missing content in repair snapshots ([#586](https://github.com/rustic-rs/rustic_core/pull/586))
- don't underflow in BlobLocation::data_length ([#585](https://github.com/rustic-rs/rustic_core/pull/585))
- [**breaking**] Fix clippy lints and security issues ([#629](https://github.com/rustic-rs/rustic_core/pull/629))
- [**breaking**] Don't merge subpaths ([#563](https://github.com/rustic-rs/rustic_core/pull/563))
- stop tree workers after receiver closes ([#546](https://github.com/rustic-rs/rustic_core/pull/546))
- include path in canonicalization errors ([#548](https://github.com/rustic-rs/rustic_core/pull/548))
- iOS build ([#553](https://github.com/rustic-rs/rustic_core/pull/553))
- protect cache backend with locks ([#544](https://github.com/rustic-rs/rustic_core/pull/544))

### Other

- update dependencies ([#653](https://github.com/rustic-rs/rustic_core/pull/653))
- fix cargo-careful on main ([#648](https://github.com/rustic-rs/rustic_core/pull/648))
- don't hash all-zero chunks ([#611](https://github.com/rustic-rs/rustic_core/pull/611))
- compare the Debug form of the path in the sanitize error ([#630](https://github.com/rustic-rs/rustic_core/pull/630))
- tidy up type parameters ([#580](https://github.com/rustic-rs/rustic_core/pull/580))
- update core README credential API ([#549](https://github.com/rustic-rs/rustic_core/pull/549))

## [0.13.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.12.0...rustic_core-v0.13.0) - 2026-08-16

### Added

- stdio protocol between warmup program and rustic ([#1782](https://github.com/rustic-rs/rustic_core/pull/1782)) ([#524](https://github.com/rustic-rs/rustic_core/pull/524))
- implement some exclude options for opendal source ([#535](https://github.com/rustic-rs/rustic_core/pull/535))
- Add sparse file support for restore ([#530](https://github.com/rustic-rs/rustic_core/pull/530))
- [**breaking**] refactor packer and optimize memory allocations ([#533](https://github.com/rustic-rs/rustic_core/pull/533))

### Fixed

- read full packs from cold backend in hot/cold case ([#542](https://github.com/rustic-rs/rustic_core/pull/542))
- use no parent for stdin source ([#536](https://github.com/rustic-rs/rustic_core/pull/536))

### Other

- *(deps)* dependency updates ([#541](https://github.com/rustic-rs/rustic_core/pull/541))
- *(deps)* bump opendal to 0.58.1 ([#539](https://github.com/rustic-rs/rustic_core/pull/539))
- reduce memory usage for index ([#537](https://github.com/rustic-rs/rustic_core/pull/537))

## [0.12.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.11.0...rustic_core-v0.12.0) - 2026-06-01

### Added

- make backup generic over a ReadSource; add openDAL ReadSource ([#518](https://github.com/rustic-rs/rustic_core/pull/518))
- [**breaking**] scope destination scan to snapshot-relevant paths for restore ([#493](https://github.com/rustic-rs/rustic_core/pull/493))

### Fixed

- Build for 32-bit Android ([#517](https://github.com/rustic-rs/rustic_core/pull/517))
- read index entries in `dump` before processing ([#513](https://github.com/rustic-rs/rustic_core/pull/513))
- re-export jiff ([#512](https://github.com/rustic-rs/rustic_core/pull/512))
- typo in comments ([#511](https://github.com/rustic-rs/rustic_core/pull/511))
- local BE - don't leave broken files when writing fails ([#499](https://github.com/rustic-rs/rustic_core/pull/499))
- fix clipp lints ([#500](https://github.com/rustic-rs/rustic_core/pull/500))

### Other

- update dependencies ([#519](https://github.com/rustic-rs/rustic_core/pull/519))
- Use Smallvec ([#514](https://github.com/rustic-rs/rustic_core/pull/514))
- parallelize blob fetch in dump command ([#501](https://github.com/rustic-rs/rustic_core/pull/501))
- update opendal, reqwest and others ([#507](https://github.com/rustic-rs/rustic_core/pull/507))

## [0.11.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.10.1...rustic_core-v0.11.0) - 2026-04-05

### Added

- Optimize hardlink creation in restore ([#495](https://github.com/rustic-rs/rustic_core/pull/495))
- add exclude-if-xattr option ([#491](https://github.com/rustic-rs/rustic_core/pull/491))

### Fixed

- make `ignore`'s `.git_exclude()` mirror `.git_ignore()` ([#494](https://github.com/rustic-rs/rustic_core/pull/494))

### Other

- update dependencies ([#496](https://github.com/rustic-rs/rustic_core/pull/496))
- preserve hardlinks on restore ([#492](https://github.com/rustic-rs/rustic_core/pull/492))
- use general tree modifier in `repair snapshots` ([#463](https://github.com/rustic-rs/rustic_core/pull/463))
- [**breaking**] Optimize file streaming ([#489](https://github.com/rustic-rs/rustic_core/pull/489))
- [**breaking**] use Cow to avoid OsString allocations ([#487](https://github.com/rustic-rs/rustic_core/pull/487))

## [0.10.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.10.0...rustic_core-v0.10.1) - 2026-03-04

### Added

- Add methods for repairing hot/cold repositories ([#255](https://github.com/rustic-rs/rustic_core/pull/255))

### Fixed

- use rclone url as-is for rclone command ([#485](https://github.com/rustic-rs/rustic_core/pull/485))
- Add information about to_delete to check errors ([#484](https://github.com/rustic-rs/rustic_core/pull/484))
- race condition in warmup tests ([#481](https://github.com/rustic-rs/rustic_core/pull/481))
- only call warm-up/wait if #ids > 0 ([#483](https://github.com/rustic-rs/rustic_core/pull/483))
- show type/id for crypto errors ([#482](https://github.com/rustic-rs/rustic_core/pull/482))
- ignore non-id files when listing ([#479](https://github.com/rustic-rs/rustic_core/pull/479))
- sort blobs before repacking ([#478](https://github.com/rustic-rs/rustic_core/pull/478))
- tag options in rewrite don't conflict with each other ([#476](https://github.com/rustic-rs/rustic_core/pull/476))

### Other

- update dependencies ([#486](https://github.com/rustic-rs/rustic_core/pull/486))

## [0.10.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.9.0...rustic_core-v0.10.0) - 2026-02-09

### Added

- [**breaking**] Add support for batch warmup ([#438](https://github.com/rustic-rs/rustic_core/pull/438))
- [**breaking**] Add masterkey as credential option ([#468](https://github.com/rustic-rs/rustic_core/pull/468))
- improve copy algorithm ([#464](https://github.com/rustic-rs/rustic_core/pull/464))
- [**breaking**] More rewrite features ([#465](https://github.com/rustic-rs/rustic_core/pull/465))
- [**breaking**] Add rewrite command ([#462](https://github.com/rustic-rs/rustic_core/pull/462))
- [**breaking**] extend LocalSourceSaveOptions ([#461](https://github.com/rustic-rs/rustic_core/pull/461))
- [**breaking**] improve restore algorithm ([#453](https://github.com/rustic-rs/rustic_core/pull/453))
- [**breaking**] change ignore-devid to with-devid ([#460](https://github.com/rustic-rs/rustic_core/pull/460))
- Use Timestamp in index ([#458](https://github.com/rustic-rs/rustic_core/pull/458))
- Optimize prune rewrite ([#448](https://github.com/rustic-rs/rustic_core/pull/448))
- [**breaking**] Add support for multiple parents ([#427](https://github.com/rustic-rs/rustic_core/pull/427))

### Fixed

- fix clippy lints ([#473](https://github.com/rustic-rs/rustic_core/pull/473))
- Use jiff everywhere ([#467](https://github.com/rustic-rs/rustic_core/pull/467))
- fix rewrite file count ([#466](https://github.com/rustic-rs/rustic_core/pull/466))
- Return error if too few snapshots for latest~N ([#459](https://github.com/rustic-rs/rustic_core/pull/459))
- Use early-delete-index only if instant-delete is selected ([#457](https://github.com/rustic-rs/rustic_core/pull/457))
- fix clap runtime errors for parent options ([#456](https://github.com/rustic-rs/rustic_core/pull/456))
- Use parents instead of parent; allow latest ([#455](https://github.com/rustic-rs/rustic_core/pull/455))
- improve error handling for missing UID/GID name ([#454](https://github.com/rustic-rs/rustic_core/pull/454))
- fix clippy lints ([#449](https://github.com/rustic-rs/rustic_core/pull/449))

### Other

- update dependencies ([#475](https://github.com/rustic-rs/rustic_core/pull/475))
- [**breaking**] Refactor snapshot grouping ([#474](https://github.com/rustic-rs/rustic_core/pull/474))
- [**breaking**] Simplify Repository status ([#472](https://github.com/rustic-rs/rustic_core/pull/472))
- [**breaking**] Simplify Progress ([#469](https://github.com/rustic-rs/rustic_core/pull/469))
- update MSRV to 1.88.0 ([#471](https://github.com/rustic-rs/rustic_core/pull/471))
- FreeBSD build ([#440](https://github.com/rustic-rs/rustic_core/pull/440))
- refactor! use jiff instead of chrono ([#452](https://github.com/rustic-rs/rustic_core/pull/452))

## [0.9.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.8.0...rustic_core-v0.9.0) - 2025-11-08

### Added

- *(core)* repository APIs to identify snapshots using latest~N ([#426](https://github.com/rustic-rs/rustic_core/pull/426))

### Fixed

- Also log check findings ([#434](https://github.com/rustic-rs/rustic_core/pull/434))
- Handle windows path prefixes and relative paths correctly ([#432](https://github.com/rustic-rs/rustic_core/pull/432))
- Fix typos using the typos tool ([#433](https://github.com/rustic-rs/rustic_core/pull/433))
- *(commands)* [**breaking**] return error if check fails ([#224](https://github.com/rustic-rs/rustic_core/pull/224))

### Other

- update dependencies ([#437](https://github.com/rustic-rs/rustic_core/pull/437))
- clippy lints ([#431](https://github.com/rustic-rs/rustic_core/pull/431))

## [0.8.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.7.3...rustic_core-v0.8.0) - 2025-09-12

### Added

- Add fixed size chunking and allow fine-tune of rabin chunking (#422)
- Add env argument to the run function of command input (#420)
- Show processed file when chunker gives an error (#421)
- snapshots can be identified with latest~N (N >= 0) (#416)
- expose Tree::serialize method
- *(repository)* add progress_bars method
- *(repository)* Add find_ids and stream_files_list (#411)
- *(commands)* Add delete_unchanged option to forget (#386)
- *(commands)* [**breaking**] rename backup skip_identical_parent to skip_if_unchanged (#387)
- *(warmup)* [**breaking**] Add warmup wait command (#379)

### Fixed

- Make example for time format even more explicit (#425)
- Add example for time format (#424)
- fix clippy lints ([#423](https://github.com/rustic-rs/rustic_core/pull/423))
- [**breaking**] Allow to unset append-only mode (#414)
- improve handling of u32 conversions (#412)
- *(repository)* use KeyId in delete_key() (#410)
- Fix repair index (#406)
- Allow to request identical snapshot multiple times (#408)
- fix clippy lints ([#407](https://github.com/rustic-rs/rustic_core/pull/407))
- fix clippy lints
- [**breaking**] Don't panic when reading empty files (#381)

### Other

- update dependencies ([#428](https://github.com/rustic-rs/rustic_core/pull/428))
- Add SnapshotFile::from_strs() to search for multiple snapshots ([#419](https://github.com/rustic-rs/rustic_core/pull/419))
- *(repository)* [**breaking**] Add more control over used keys (#383)
- update to 2024 edition and fix clippy lints (#399)
- update dependencies and fix clippy lints / remove opendal::ftp support (#405)

## [0.7.3](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.7.2...rustic_core-v0.7.3) - 2024-12-06

### Fixed

- *(chunker)* Don't underflow with wrong size_hint ([#378](https://github.com/rustic-rs/rustic_core/pull/378))

## [0.7.2](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.7.1...rustic_core-v0.7.2) - 2024-11-30

### Added

- Add a "minutely" timeline ([#374](https://github.com/rustic-rs/rustic_core/pull/374))

### Fixed

- clippy lints

## [0.7.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.7.0...rustic_core-v0.7.1) - 2024-11-27

### Other

- *(deps)* update dependencies
- update README badges for rustic_core and rustic_backend to include MSRV

## [0.7.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.6.1...rustic_core-v0.7.0) - 2024-11-24

### Other

- remove webdav feature ([#366](https://github.com/rustic-rs/rustic_core/pull/366))
- Revert "feat(async): add `async_compatible` methods to identify backend compatibility ([#355](https://github.com/rustic-rs/rustic_core/pull/355))"

## [0.6.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.6.0...rustic_core-v0.6.1) - 2024-11-19

### Added

- make FilePolicy usable in cli and config

### Fixed

- *(error)* add missing context to error in cache backend

## [0.6.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.5...rustic_core-v0.6.0) - 2024-11-18

### Added

- *(async)* add `async_compatible` methods to identify backend compatibility ([#355](https://github.com/rustic-rs/rustic_core/pull/355))

### Fixed

- prevent overwriting hot repository on init ([#353](https://github.com/rustic-rs/rustic_core/pull/353))

### Other

- *(error)* enhance error logging and output formatting ([#361](https://github.com/rustic-rs/rustic_core/pull/361))
- *(deps)* remove Derivative and replace with Default impl due to RUSTSEC-2024-0388 ([#359](https://github.com/rustic-rs/rustic_core/pull/359))
- *(error)* improve error messages and file handling ([#334](https://github.com/rustic-rs/rustic_core/pull/334))
- *(deps)* lock file maintenance rust dependencies ([#345](https://github.com/rustic-rs/rustic_core/pull/345))
- *(deps)* remove cdc and switch to rustic_cdc ([#348](https://github.com/rustic-rs/rustic_core/pull/348))
- *(deps)* [**breaking**] upgrade to new conflate version ([#300](https://github.com/rustic-rs/rustic_core/pull/300))
- *(errors)* [**breaking**] Improve error handling, display and clean up codebase ([#321](https://github.com/rustic-rs/rustic_core/pull/321))

## [0.5.5](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.4...rustic_core-v0.5.5) - 2024-10-25

### Fixed

- *(errors)* forwarding Display impl should work again ([#342](https://github.com/rustic-rs/rustic_core/pull/342))

## [0.5.4](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.3...rustic_core-v0.5.4) - 2024-10-24

### Added

- *(commands)* Add convenient names for read-data-subset n/m ([#328](https://github.com/rustic-rs/rustic_core/pull/328))

### Fixed

- OpenFile::read_at no longer errors on invalid offset or length ([#331](https://github.com/rustic-rs/rustic_core/pull/331))

### Other

- *(deps)* update actions ([#338](https://github.com/rustic-rs/rustic_core/pull/338))

## [0.5.3](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.2...rustic_core-v0.5.3) - 2024-10-10

### Other

- Revert "refactor(errors): improve message and add logging when sending tree from backend panics" ([#325](https://github.com/rustic-rs/rustic_core/pull/325))

## [0.5.2](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.1...rustic_core-v0.5.2) - 2024-10-09

### Fixed

- *(errors)* use correct error variant for data encryption ([#323](https://github.com/rustic-rs/rustic_core/pull/323))
- *(errors)* handle out of bounds access in PathList display ([#313](https://github.com/rustic-rs/rustic_core/pull/313))
- *(errors)* better error message for hot/cold repo in check ([#297](https://github.com/rustic-rs/rustic_core/pull/297))

### Other

- *(commands)* decouple logic from option structs for check, prune, repair, key, and restore ([#317](https://github.com/rustic-rs/rustic_core/pull/317))
- *(errors)* improve message and add logging when sending tree from backend panics ([#314](https://github.com/rustic-rs/rustic_core/pull/314))

## [0.5.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.5.0...rustic_core-v0.5.1) - 2024-10-03

### Fixed

- fix check without --read-data ([#299](https://github.com/rustic-rs/rustic_core/pull/299))
- *(docs)* left over from migration to `conflate` crate ([#296](https://github.com/rustic-rs/rustic_core/pull/296))

## [0.5.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.4.0...rustic_core-v0.5.0) - 2024-10-02

### Added

- Add read-data-subset to CheckOptions; allow to check given trees ([#262](https://github.com/rustic-rs/rustic_core/pull/262))
- Add Repository method to update snapshot collections ([#260](https://github.com/rustic-rs/rustic_core/pull/260))

### Fixed

- Add #[non_exhaustive] to pub structs which may be extended in future ([#293](https://github.com/rustic-rs/rustic_core/pull/293))
- Don't query the default cache directory when a custom one is set ([#285](https://github.com/rustic-rs/rustic_core/pull/285))

### Other

- *(deps)* update dependencies ([#292](https://github.com/rustic-rs/rustic_core/pull/292))
- *(deps)* use conflate instead of merge crate ([#284](https://github.com/rustic-rs/rustic_core/pull/284))

## [0.4.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.3.1...rustic_core-v0.4.0) - 2024-09-23

### Added

- make IndexPack::pack_size() public
- Add Repository::drop_index and ::drop_data_from_index ([#166](https://github.com/rustic-rs/rustic_core/pull/166))
- *(commands)* Add option stdin_command to be used in CLI and config file ([#266](https://github.com/rustic-rs/rustic_core/pull/266))
- [**breaking**] Use CommandInput for commands ([#269](https://github.com/rustic-rs/rustic_core/pull/269))
- Add CommandInput ([#252](https://github.com/rustic-rs/rustic_core/pull/252))

### Fixed

- de/serialize tags as DisplayFromStr ([#270](https://github.com/rustic-rs/rustic_core/pull/270))
- [**breaking**] use plural names for options ([#267](https://github.com/rustic-rs/rustic_core/pull/267))
- fix clippy lint
- *(test)* shorten snapshot names for windows environment
- [**breaking**] improve password-command error reporting ([#265](https://github.com/rustic-rs/rustic_core/pull/265))
- properly finish progress bar in Repository::get_snapshot_group ([#263](https://github.com/rustic-rs/rustic_core/pull/263))

### Other

- remove readme versions in usage section for easier release due to release PR ([#271](https://github.com/rustic-rs/rustic_core/pull/271))
- [**breaking**] Use different Id types ([#256](https://github.com/rustic-rs/rustic_core/pull/256))
- Use serde_with::skip_serializing_none instead of manual mapping ([#251](https://github.com/rustic-rs/rustic_core/pull/251))

## [0.3.1](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.3.0...rustic_core-v0.3.1) - 2024-09-06

### Added

- Add autocompletion hints  ([#257](https://github.com/rustic-rs/rustic_core/pull/257))

### Fixed

- don't give invalid password error for other keyfile errors ([#247](https://github.com/rustic-rs/rustic_core/pull/247))
- adjust tests to new Rust version ([#259](https://github.com/rustic-rs/rustic_core/pull/259))
- fix FromStr for SnapshotGroupCriterion ([#254](https://github.com/rustic-rs/rustic_core/pull/254))
- make more Indexed traits public ([#253](https://github.com/rustic-rs/rustic_core/pull/253))
- fix StringList::contains_all ([#246](https://github.com/rustic-rs/rustic_core/pull/246))
- *(build)* unbreak building on OpenBSD ([#245](https://github.com/rustic-rs/rustic_core/pull/245))

## [0.3.0](https://github.com/rustic-rs/rustic_core/compare/rustic_core-v0.2.0...rustic_core-v0.3.0) - 2024-08-18

### Added

- *(forget)* [**breaking**] Make keep-* Options and add keep-none ([#238](https://github.com/rustic-rs/rustic_core/pull/238))
- add search methods to Repository ([#212](https://github.com/rustic-rs/rustic_core/pull/212))
- [**breaking**] Allow specifying many options in config profile without array ([#211](https://github.com/rustic-rs/rustic_core/pull/211))
- [**breaking**] move clippy lints to cargo manifest and fix upcoming issues all over the workspace ([#176](https://github.com/rustic-rs/rustic_core/pull/176))
- Add extra check before writing data ([#154](https://github.com/rustic-rs/rustic_core/pull/154))
- Allow missing fields in snapshot summary
- Hide plain text password from help text ([#170](https://github.com/rustic-rs/rustic_core/pull/170))
- Add Repository::to_indexed_checked and ::to_index_ids_checked() ([#168](https://github.com/rustic-rs/rustic_core/pull/168))
- *(prune)* Add more debug info to stats ([#162](https://github.com/rustic-rs/rustic_core/pull/162))
- Add append-only repository mode ([#164](https://github.com/rustic-rs/rustic_core/pull/164))

### Fixed

- parse commands given by arg or env using shell_words ([#240](https://github.com/rustic-rs/rustic_core/pull/240))
- Allow non-value/null xattr ([#235](https://github.com/rustic-rs/rustic_core/pull/235))
- ensure Rust 1.76.0 compiles
- backup file even if failed listing extended attributes ([#233](https://github.com/rustic-rs/rustic_core/pull/233))
- Export types so the Repository type can be fully specified ([#229](https://github.com/rustic-rs/rustic_core/pull/229))
- Always sort StringList ([#226](https://github.com/rustic-rs/rustic_core/pull/226))
- *(commands)* Properly finish progress bars
- *(commands)* [**breaking**] Fix edge case for repair index ([#219](https://github.com/rustic-rs/rustic_core/pull/219))
- clippy lints ([#220](https://github.com/rustic-rs/rustic_core/pull/220))
- *(errors)* Show filenames in error message coming from ignore source ([#215](https://github.com/rustic-rs/rustic_core/pull/215))
- *(paths)* Handle paths starting with "." correctly ([#213](https://github.com/rustic-rs/rustic_core/pull/213))
- Add warning about unsorted files and sort where necessary ([#205](https://github.com/rustic-rs/rustic_core/pull/205))
- *(deps)* update rust crate thiserror to 1.0.58 ([#192](https://github.com/rustic-rs/rustic_core/pull/192))
- *(deps)* update rust crate anyhow to 1.0.81 ([#191](https://github.com/rustic-rs/rustic_core/pull/191))
- *(deps)* update rust crate serde_with to 3.7.0 ([#189](https://github.com/rustic-rs/rustic_core/pull/189))
- *(rclone)* Use semver for version checking ([#188](https://github.com/rustic-rs/rustic_core/pull/188))
- *(deps)* update rust crate strum to 0.26.2 ([#187](https://github.com/rustic-rs/rustic_core/pull/187))
- *(deps)* update rust crate clap to 4.5.2 ([#183](https://github.com/rustic-rs/rustic_core/pull/183))
- Set correct content for symlink with parent snapshot ([#174](https://github.com/rustic-rs/rustic_core/pull/174))
- update dependency nix ([#169](https://github.com/rustic-rs/rustic_core/pull/169))
- *(memory)* Limit memory usage for restore when having large pack files ([#165](https://github.com/rustic-rs/rustic_core/pull/165))
- *(prune)* Correct number of repacks ([#167](https://github.com/rustic-rs/rustic_core/pull/167))
- updated msrv and fix clippy lints ([#160](https://github.com/rustic-rs/rustic_core/pull/160))

### Other

- dependency updates
- Ensure that MSRV 1.76 works
- *(deps)* more version updates ([#237](https://github.com/rustic-rs/rustic_core/pull/237))
- Update MSRV to 1.76.0
- *(deps)* Several version updates ([#234](https://github.com/rustic-rs/rustic_core/pull/234))
- fix clippy lints ([#236](https://github.com/rustic-rs/rustic_core/pull/236))
- Update MSRV (needed by opendal)
- update sha2 dependency
- add integration tests for `prune` and `ls` ([#221](https://github.com/rustic-rs/rustic_core/pull/221))
- *(error)* Add error sources ([#217](https://github.com/rustic-rs/rustic_core/pull/217))
- add more warnings
- make SnapshotFile::cmp_group public ([#210](https://github.com/rustic-rs/rustic_core/pull/210))
- Update MSRV to 1.73.0
- fix clippy lints
- add backup integration tests using snapshots ([#175](https://github.com/rustic-rs/rustic_core/pull/175))
- replace dep bitmask-enum by enumset ([#173](https://github.com/rustic-rs/rustic_core/pull/173))
- *(deps)* update dependencies ([#180](https://github.com/rustic-rs/rustic_core/pull/180))
- use release-plz action, remove public api fixtures incl. test and related ci and other release related ci
- Add unit tests for extra verification ([#172](https://github.com/rustic-rs/rustic_core/pull/172))
- rustic_config v0.1.0
- add rustic_testing to workspace crates

## [rustic_core-v0.2.0] - 2024-02-01

### Bug Fixes

- Update rust crate itertools to 0.12.0
  ([#57](https://github.com/rustic-rs/rustic_core/issues/57))
- Update rust crate enum-map to 2.7.2
  ([#60](https://github.com/rustic-rs/rustic_core/issues/60))
- Update rust crate enum-map-derive to 0.16.0
  ([#62](https://github.com/rustic-rs/rustic_core/issues/62))
- Update serde monorepo to 1.0.193
  ([#66](https://github.com/rustic-rs/rustic_core/issues/66))
- Update rust crate url to 2.5.0
  ([#67](https://github.com/rustic-rs/rustic_core/issues/67))
- Update rust crate enum-map-derive to 0.17.0
  ([#69](https://github.com/rustic-rs/rustic_core/issues/69))
- Update rust crate enum-map to 2.7.3
  ([#68](https://github.com/rustic-rs/rustic_core/issues/68))
- Update rust crate binrw to 0.13.2
  ([#71](https://github.com/rustic-rs/rustic_core/issues/71))
- Remove unmaintained `actions-rs` ci actions
- Update rust crate cachedir to 0.3.1
  ([#84](https://github.com/rustic-rs/rustic_core/issues/84))
- Update rust crate clap to 4.4.11
  ([#81](https://github.com/rustic-rs/rustic_core/issues/81))
- Update rust crate filetime to 0.2.23
  ([#87](https://github.com/rustic-rs/rustic_core/issues/87))
- Update rust crate serde-aux to 4.3.1
  ([#91](https://github.com/rustic-rs/rustic_core/issues/91))
- Update rust crate crossbeam-channel to 0.5.9
  ([#93](https://github.com/rustic-rs/rustic_core/issues/93))
- Update rust crate thiserror to 1.0.51
  ([#95](https://github.com/rustic-rs/rustic_core/issues/95))
- Update rust crate reqwest to 0.11.23
  ([#99](https://github.com/rustic-rs/rustic_core/issues/99))
- Update rust crate crossbeam-channel to 0.5.10
  ([#107](https://github.com/rustic-rs/rustic_core/issues/107))
- Update rust crate thiserror to 1.0.52
  ([#108](https://github.com/rustic-rs/rustic_core/issues/108))
- Don't produce error when initializing a new hot/cold repository
  ([#112](https://github.com/rustic-rs/rustic_core/issues/112))
- Add missing Serialize derive on KeepOptions
- Repair index: Don't set "to-delete" flag for newly read pack files
  ([#113](https://github.com/rustic-rs/rustic_core/issues/113))
- Update rust crate clap to 4.4.12
  ([#114](https://github.com/rustic-rs/rustic_core/issues/114))
- Update rust crate serde_json to 1.0.110
  ([#115](https://github.com/rustic-rs/rustic_core/issues/115))
- Update rust crate thiserror to 1.0.56
  ([#116](https://github.com/rustic-rs/rustic_core/issues/116))
- Update serde monorepo to 1.0.194
  ([#117](https://github.com/rustic-rs/rustic_core/issues/117))
- Update rust crate cached to 0.47.0
  ([#119](https://github.com/rustic-rs/rustic_core/issues/119))
- Update rust crate serde_json to 1.0.111
  ([#120](https://github.com/rustic-rs/rustic_core/issues/120))
- Update rust crate clap to 4.4.13
  ([#121](https://github.com/rustic-rs/rustic_core/issues/121))
- Update rust crate ignore to 0.4.22
  ([#123](https://github.com/rustic-rs/rustic_core/issues/123))
- Update serde monorepo to 1.0.195
  ([#124](https://github.com/rustic-rs/rustic_core/issues/124))
- Update rust crate serde-aux to 4.4.0
  ([#132](https://github.com/rustic-rs/rustic_core/issues/132))
- Update rust crate clap to 4.4.18
  ([#130](https://github.com/rustic-rs/rustic_core/issues/130))
- Update rust crate rayon to 1.8.1
  ([#131](https://github.com/rustic-rs/rustic_core/issues/131))
- Update rust crate opendal to 0.44.2
  ([#133](https://github.com/rustic-rs/rustic_core/issues/133))
- Update rust crate serde_with to 3.5.0
  ([#134](https://github.com/rustic-rs/rustic_core/issues/134))
- Don't abort on negative elapsed time in packer/indexer
  ([#138](https://github.com/rustic-rs/rustic_core/issues/138))
- Clippy missing backticks for item

### Documentation

- Fix c&p for SftpBackend
- Update examples and other minor things
- Update Changelog
- Update intra doc links
- Add features and fix intra-doc links

### Features

- Add `--custom-ignorefile` command line flag
  ([#74](https://github.com/rustic-rs/rustic_core/issues/74))
- Add options rclone-command, use-password, rest-url to rclone backend
  ([#139](https://github.com/rustic-rs/rustic_core/issues/139))
- Add vfs and webdav fs
  ([#106](https://github.com/rustic-rs/rustic_core/issues/106))

### Generated

- Updated Public API fixtures for linux
- Updated Public API fixtures for macos
- Updated Public API fixtures for windows

### Miscellaneous Tasks

- Run actions that need secrets.GITHUB_TOKEN only on rustic-rs org
- Set MSRV to 1.70.0
- Update dtolnay/rust-toolchain
- Update taiki-e/install-action
- Update rustsec/audit-check
- Activate automerge for github action digest update
- Release
- Add rustic_backend to release-pr workflow
- Update dependencies
- Fix directory for public api fixtures for core

### Backend

- Add sftp backend ([#126](https://github.com/rustic-rs/rustic_core/issues/126))

### Backup

- Add option to omit identical backups
  ([#56](https://github.com/rustic-rs/rustic_core/issues/56))
- Run size scanning parallel to backup; add no-scan option
  ([#97](https://github.com/rustic-rs/rustic_core/issues/97))

### Cache

- Don't write warnings if cache files don't exist
  ([#100](https://github.com/rustic-rs/rustic_core/issues/100))

### Copy

- Add better progress
  ([#94](https://github.com/rustic-rs/rustic_core/issues/94))
- Double-check for duplicate blobs
  ([#148](https://github.com/rustic-rs/rustic_core/issues/148))

### Prune

- Add option early_delete_index
  ([#63](https://github.com/rustic-rs/rustic_core/issues/63))
- Change default of max-repack to 10%
  ([#64](https://github.com/rustic-rs/rustic_core/issues/64))

## [rustic_core-v0.1.2] - 2023-11-13

### Bug Fixes

- Allow clippy::needless_raw_string_hashes,
- Update rust crate aho-corasick to 1.1.1
  ([#23](https://github.com/rustic-rs/rustic_core/issues/23))
- Update rust crate rayon to 1.8.0
  ([#24](https://github.com/rustic-rs/rustic_core/issues/24))
- Update rust crate binrw to 0.13.0
  ([#25](https://github.com/rustic-rs/rustic_core/issues/25))
- Update rust crate aho-corasick to 1.1.2
  ([#36](https://github.com/rustic-rs/rustic_core/issues/36))
- Update rust crate clap to 4.4.7
  ([#37](https://github.com/rustic-rs/rustic_core/issues/37))
- Update rust crate reqwest to 0.11.22
  ([#38](https://github.com/rustic-rs/rustic_core/issues/38))
- Update rust crate serde_json to 1.0.108
  ([#39](https://github.com/rustic-rs/rustic_core/issues/39))
- Update rust crate thiserror to 1.0.50
  ([#40](https://github.com/rustic-rs/rustic_core/issues/40))
- Update rust crate enum-map to 2.7.0
  ([#43](https://github.com/rustic-rs/rustic_core/issues/43))
- Update serde monorepo to 1.0.190
  ([#41](https://github.com/rustic-rs/rustic_core/issues/41))
- Update rust crate cached to 0.46.0
  ([#42](https://github.com/rustic-rs/rustic_core/issues/42))
- Update rust crate serde_with to 3.4.0
  ([#44](https://github.com/rustic-rs/rustic_core/issues/44))
- Update rust crate zstd to 0.13.0
  ([#45](https://github.com/rustic-rs/rustic_core/issues/45))
- Update rust crate binrw to 0.13.1
  ([#46](https://github.com/rustic-rs/rustic_core/issues/46))
- Update rust crate cached to 0.46.1
  ([#47](https://github.com/rustic-rs/rustic_core/issues/47))
- Update rust crate enum-map to 2.7.1
  ([#49](https://github.com/rustic-rs/rustic_core/issues/49))
- Update serde monorepo to 1.0.192
  ([#50](https://github.com/rustic-rs/rustic_core/issues/50))
- Update rust crate enum-map-derive to 0.15.0
  ([#51](https://github.com/rustic-rs/rustic_core/issues/51))
- Update rust crate clap to 4.4.8
  ([#52](https://github.com/rustic-rs/rustic_core/issues/52))
- Update rust crate aes256ctr_poly1305aes to 0.2.0
  ([#54](https://github.com/rustic-rs/rustic_core/issues/54))
- Temporarily allow unused import for `cached` proc macro to fix lint warning
  when not on *nix systems

### Documentation

- Fix version in readme as well
- Change contributing headline
- Remove outdated information from lib.rs and Readme about features

### Miscellaneous Tasks

- Initial commit :rocket:
- Add lockfile and reset version
- Add documentation link
- Add public api check to releases
- Add cross ci check
- Fix mistakenly commented out ubuntu test and comment out mac-os
- Add workflow to update public api fixtures
- Rename workflow
- Update target_os in public api check
- Push changes to pr branch
- Push fixtures when test fails (means new fixtures have been generated)
- Remove cargo lock
- Remove lockfile maintenance from renovate
- Generate link to definition
- Update actions hashes
- Push fixtures without ifs
- Run public-api check also on macos
- Update msrv
- Add os to commit for fixtures
- Remove category due to limit == 5 on crates.io
- Remove binary postfix leftover
- Fix some typos ([#20](https://github.com/rustic-rs/rustic_core/issues/20))
- Fix postprocessing repository url in cliff.toml
- Update cross ci
- Rename cross ci
- Add careful tests
- Add msrv check
- Add feature powerset check
- Rename step
- Add powerset beta check
- Use matrix for toolchain
- Make more use of toolchains
- Add miri test
- Add miri setup step to keep output clean
- Warn on miri isolation error
- Set `-Zmiri-disable-isolation`
- Don't run Miri for now due to: <https://github.com/rust-lang/miri/issues/3066>
- Patch sha2 for miri
- Remove wrong sed flag
- Fix sed call
- Add x86_64-pc-windows-gnu to cross-ci
- Add -- --nocapture to testharness for extensive output for miri
- Don't let miri matrix fail fast
- Split long-running careful tests and CI
- Use results for workflows to check for outcome more easily
- Remove doubling workflows from renovate PR und Push
- Compile dependencies with optimizations in dev mode
- Update dprint plugins
- Update changelog
- Prepare release

### Release

- Rustic_core v0.1.1 ([#2](https://github.com/rustic-rs/rustic_core/issues/2))

### Restore

- Add caching for user/group names
  ([#33](https://github.com/rustic-rs/rustic_core/issues/33))

## [rustic_core-v0.1.1] - 2023-09-18

### Bug Fixes

- Correct glob-matching for relative paths
  ([#783](https://github.com/rustic-rs/rustic/issues/783))

### Documentation

- Update Readme layout, move docs to separate repository, add rustic_core
  Readme.md ([#820](https://github.com/rustic-rs/rustic/issues/820))
- Add rustic_core logo
- Set subtitle for rustic_core readme
- Fix item links in documentation for rustic_core
- Pass "--document-private-items" to rustdoc via metadata in manifest

### Features

- Option to disable requiring git repository for git-ignore rules
- Wait for password-command to exit
- Add `--json` option to `forget` command
  ([#806](https://github.com/rustic-rs/rustic/issues/806))

### Miscellaneous Tasks

- Lint markdown with dprint, run initial dprint fmt
  ([#830](https://github.com/rustic-rs/rustic/issues/830))
- Lint has been removed
- Add cliff.toml and generate rustic_core changelog
- Add documentation field to rustic_core manifest
- Relink to new image location

### Refactor

- Replace `nom` with `shellwords` to split strings
  ([#752](https://github.com/rustic-rs/rustic/issues/752))
- Add metadata to crate manifests
  ([#822](https://github.com/rustic-rs/rustic/issues/822))

### Build

- Bump public-api from 0.29.1 to 0.31.2
  ([#695](https://github.com/rustic-rs/rustic/issues/695))
- Bump public-api from 0.31.2 to 0.31.3
  ([#796](https://github.com/rustic-rs/rustic/issues/796))
- Bump rustdoc-json from 0.8.6 to 0.8.7
  ([#794](https://github.com/rustic-rs/rustic/issues/794))

### Prune

- Add example using rustic_core
- Don't abort if time is unset for pack-to-delete

### Repoinfo

- Add options --json, --only-files, --only-index

### Rest/rclone

- Make # of retries customizable and use sensible default

### Restore

- Download multiple contiguous blobs in one request

### Rustic_core

- Add NoProgress and NoProgressBars (e.g. for examples)

## [0.1.0] - 2023-08-11

- Initial refactoring out of rustic_core from rustic-rs

<!-- generated by git-cliff -->
