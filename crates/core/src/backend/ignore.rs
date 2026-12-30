pub mod mapper;
pub use mapper::LocalSourceSaveOptions;

use std::{
    ffi::OsString,
    fs::{File, Metadata, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

use bytesize::ByteSize;
use derive_setters::Setters;
use ignore::{Walk, WalkBuilder};
use log::warn;
use serde_with::{DisplayFromStr, serde_as};

#[cfg(not(windows))]
use std::num::TryFromIntError;

use crate::{
    Excludes,
    backend::{ReadSource, ReadSourceEntry, ReadSourceOpen},
    error::{ErrorKind, RusticError, RusticResult},
};

/// [`IgnoreErrorKind`] describes the errors that can be returned by a Ignore action in Backends
#[derive(thiserror::Error, Debug, displaydoc::Display)]
pub enum IgnoreErrorKind {
    #[cfg(all(not(windows), not(target_os = "openbsd")))]
    /// Error getting xattrs for `{path:?}`: `{source:?}`
    ErrorXattr {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Error reading link target for `{path:?}`: `{source:?}`
    ErrorLink {
        path: PathBuf,
        source: std::io::Error,
    },
    #[cfg(not(windows))]
    /// Error converting ctime `{ctime}` and `ctime_nsec` `{ctime_nsec}` to Utc Timestamp: `{source:?}`
    CtimeConversionToTimestampFailed {
        ctime: i64,
        ctime_nsec: i64,
        source: TryFromIntError,
    },
    /// Error acquiring metadata for `{name}`: `{source:?}`
    AcquiringMetadataFailed { name: String, source: ignore::Error },
    /// time error
    JiffError(#[from] jiff::Error),
}

pub(crate) type IgnoreResult<T> = Result<T, IgnoreErrorKind>;

/// A [`LocalSource`] is a source from local paths which is used to be read from (i.e. to backup it).
#[derive(Debug)]
pub struct LocalSource {
    /// The walk builder.
    builder: WalkBuilder,
    /// Literal markers that exclude the directory itself.
    exclude_if_present: Vec<String>,
    /// Signed markers that exclude directory contents.
    exclude_tags: Vec<ExcludeTag>,
    /// Extended attributes that exclude an entry.
    exclude_if_xattr: Vec<OsString>,
    /// The save options to use.
    save_opts: LocalSourceSaveOptions,
}

#[serde_as]
#[cfg_attr(feature = "clap", derive(clap::Parser))]
#[cfg_attr(feature = "merge", derive(conflate::Merge))]
#[derive(serde::Deserialize, serde::Serialize, Default, Clone, Debug, Setters)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
#[setters(into)]
#[non_exhaustive]
#[allow(clippy::struct_excessive_bools)]
/// [`LocalSourceFilterOptions`] allow to filter a local source by various criteria.
pub struct LocalSourceFilterOptions {
    /// Ignore files based on .gitignore files
    #[cfg_attr(feature = "clap", clap(long))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::bool::overwrite_false))]
    pub git_ignore: bool,

    /// Do not require a git repository to apply git-ignore rule
    #[cfg_attr(feature = "clap", clap(long))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::bool::overwrite_false))]
    pub no_require_git: bool,

    /// Treat the provided filename like a .gitignore file (can be specified multiple times)
    #[cfg_attr(
        feature = "clap",
        clap(long = "custom-ignorefile", value_name = "FILE")
    )]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::vec::overwrite_empty))]
    pub custom_ignorefiles: Vec<String>,

    /// Exclude contents of directories containing this filename (can be specified multiple times)
    #[cfg_attr(feature = "clap", clap(long, value_name = "FILE"))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::vec::overwrite_empty))]
    pub exclude_if_present: Vec<String>,

    /// Exclude directory contents when a regular file named exactly FILE starts with HEADER.
    /// Keep the directory and its marker. Can be specified multiple times.
    #[cfg_attr(feature = "clap", clap(long, value_name = "FILE=HEADER"))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::vec::overwrite_empty))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude_if_present_with_header: Vec<String>,

    /// Exclude contents of cache directories marked by a valid `CACHEDIR.TAG` file
    /// (see <https://bford.info/cachedir/>). Same as
    /// `--exclude-if-present-with-header "CACHEDIR.TAG=Signature: 8a477f597d28d172789f06886806bc55"`.
    #[cfg_attr(feature = "clap", clap(long))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::bool::overwrite_false))]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exclude_caches: bool,

    /// Exclude files/directories having the given extended attribute set (can be specified multiple times)
    #[cfg_attr(feature = "clap", clap(long, value_name = "XATTR"))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::vec::overwrite_empty))]
    pub exclude_if_xattr: Vec<String>,

    /// Exclude other file systems, don't cross filesystem boundaries and subvolumes
    #[cfg_attr(feature = "clap", clap(long, short = 'x'))]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::bool::overwrite_false))]
    pub one_file_system: bool,

    /// Maximum size of files to be backed up. Larger files will be excluded.
    #[cfg_attr(feature = "clap", clap(long, value_name = "SIZE"))]
    #[serde_as(as = "Option<DisplayFromStr>")]
    #[cfg_attr(feature = "merge", merge(strategy = conflate::option::overwrite_none))]
    pub exclude_larger_than: Option<ByteSize>,
}

/// A regular file with a signature marking directory contents for exclusion.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExcludeTag {
    /// Name of the tag file
    filename: OsString,
    /// Header the tag file must start with
    header: Vec<u8>,
}

impl ExcludeTag {
    /// Parse a single file name and nonempty header separated by the first `=`.
    fn parse(s: &str) -> RusticResult<Self> {
        if let Some((filename, header)) = s.split_once('=')
            && !header.is_empty()
            && !filename.contains(['/', '\\', ':', '\0'])
            && matches!(
                Path::new(filename).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Ok(Self {
                filename: filename.into(),
                header: header.as_bytes().to_vec(),
            });
        }

        Err(RusticError::new(
            ErrorKind::InvalidInput,
            "Invalid signed exclusion marker. Use FILE=HEADER with a single file name and a nonempty header.",
        ))
    }

    fn cachedir() -> Self {
        Self {
            filename: OsString::from("CACHEDIR.TAG"),
            header: cachedir::HEADER.to_vec(),
        }
    }

    /// Returns true if `dir` contains a regular marker with the expected header.
    fn is_present_in(&self, dir: &Path) -> bool {
        let path = dir.join(&self.filename);
        match path.symlink_metadata() {
            Ok(metadata) if !is_regular_marker(&metadata) => return false,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
            Err(err) => {
                warn!(
                    "could not access tag file {}, not excluding: {err}",
                    path.display()
                );
                return false;
            }
        }
        match self.matches_header(&path) {
            // A case-insensitive lookup or a short-name alias may resolve to an
            // entry whose name the walker would not recognize as the marker.
            Ok(true) => dir.read_dir().is_ok_and(|mut entries| {
                entries.any(|entry| entry.is_ok_and(|entry| entry.file_name() == self.filename))
            }),
            Ok(false) => {
                warn!(
                    "tag file {} does not start with the expected header, not excluding",
                    path.display()
                );
                false
            }
            Err(err) => {
                warn!(
                    "could not read header of tag file {}, not excluding: {err}",
                    path.display()
                );
                false
            }
        }
    }

    fn matches_header(&self, path: &Path) -> std::io::Result<bool> {
        let mut options = OpenOptions::new();
        _ = options.read(true);

        // The entry can change between the metadata check and open.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;

            use nix::fcntl::OFlag;

            _ = options.custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;

            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            _ = options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }

        let mut file = options.open(path)?;
        if !is_regular_marker(&file.metadata()?) {
            return Ok(false);
        }
        let mut buf = vec![0; self.header.len()];
        file.read_exact(&mut buf)?;
        Ok(buf == self.header)
    }
}

fn is_regular_marker(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file()
}

impl LocalSource {
    /// Create a local source from [`LocalSourceSaveOptions`], [`LocalSourceFilterOptions`] and backup path(s).
    ///
    /// # Arguments
    ///
    /// * `save_opts` - The [`LocalSourceSaveOptions`] to use.
    /// * `filter_opts` - The [`LocalSourceFilterOptions`] to use.
    /// * `backup_paths` - The backup path(s) to use.
    ///
    /// # Returns
    ///
    /// The created local source.
    ///
    /// # Errors
    ///
    /// * If a glob pattern could not be added to the override builder.
    /// * If a glob file could not be read.
    /// * If a signed exclusion marker is not a single file name with a nonempty header.
    #[allow(clippy::too_many_lines)]
    pub fn new(
        save_opts: LocalSourceSaveOptions,
        excludes: &Excludes,
        filter_opts: &LocalSourceFilterOptions,
        backup_paths: &[impl AsRef<Path>],
    ) -> RusticResult<Self> {
        let mut walk_builder = WalkBuilder::new(&backup_paths[0]);

        for path in &backup_paths[1..] {
            _ = walk_builder.add(path);
        }

        let overrides = excludes.as_override()?;

        for file in &filter_opts.custom_ignorefiles {
            _ = walk_builder.add_custom_ignore_filename(file);
        }

        _ = walk_builder
            .follow_links(false)
            .hidden(false)
            .ignore(false)
            .git_ignore(filter_opts.git_ignore)
            .git_exclude(filter_opts.git_ignore)
            .require_git(!filter_opts.no_require_git)
            .sort_by_file_path(Path::cmp)
            .same_file_system(filter_opts.one_file_system)
            .max_filesize(filter_opts.exclude_larger_than.map(|s| s.as_u64()))
            .overrides(overrides);

        let mut exclude_tags: Vec<ExcludeTag> = filter_opts
            .exclude_if_present_with_header
            .iter()
            .map(|s| ExcludeTag::parse(s))
            .collect::<RusticResult<_>>()?;
        if filter_opts.exclude_caches {
            exclude_tags.push(ExcludeTag::cachedir());
        }
        let exclude_if_xattr: Vec<OsString> = filter_opts
            .exclude_if_xattr
            .iter()
            .map(OsString::from)
            .collect();

        if !exclude_if_xattr.is_empty() {
            #[cfg(any(windows, target_os = "openbsd"))]
            warn!("exclude-if-xattr is not supported on this platform");
            #[cfg(not(any(windows, target_os = "openbsd")))]
            if !xattr::SUPPORTED_PLATFORM {
                warn!("exclude-if-xattr is not supported on this platform");
            }
        }

        Ok(Self {
            builder: walk_builder,
            exclude_if_present: filter_opts.exclude_if_present.clone(),
            exclude_tags,
            exclude_if_xattr,
            save_opts,
        })
    }

    fn walk(&self) -> Walk {
        if self.exclude_if_present.is_empty()
            && self.exclude_tags.is_empty()
            && self.exclude_if_xattr.is_empty()
        {
            return self.builder.build();
        }

        let exclude_if_present = self.exclude_if_present.clone();
        let exclude_tags = self.exclude_tags.clone();
        #[cfg(not(any(windows, target_os = "openbsd")))]
        let exclude_if_xattr = self.exclude_if_xattr.clone();

        // The sequential walker is depth first. Cache decisions only for ancestors of
        // the current entry and never share them between size and archive walks.
        let parent_tags: Mutex<Vec<(PathBuf, Vec<bool>)>> = Mutex::default();
        self.builder
            .clone()
            .filter_entry(move |entry| {
                if entry.file_type().is_some_and(|ty| ty.is_dir())
                    && exclude_if_present
                        .iter()
                        .any(|file| entry.path().join(file).exists())
                {
                    return false;
                }

                if !exclude_tags.is_empty()
                    && entry.depth() > 0
                    && let Some(parent) = entry.path().parent()
                {
                    let mut cache = parent_tags
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    cache.resize_with(entry.depth(), Default::default);
                    let (cached_path, present) = &mut cache[entry.depth() - 1];
                    if cached_path != parent || present.is_empty() {
                        parent.clone_into(cached_path);
                        present.clear();
                        present.extend(exclude_tags.iter().map(|tag| tag.is_present_in(parent)));
                    }
                    let excluded = exclude_tags.iter().zip(present).any(|(tag, present)| {
                        *present && entry.file_name() != tag.filename.as_os_str()
                    });
                    drop(cache);
                    if excluded {
                        return false;
                    }
                }

                #[cfg(not(any(windows, target_os = "openbsd")))]
                if xattr::SUPPORTED_PLATFORM && !exclude_if_xattr.is_empty() {
                    match xattr::list(entry.path()) {
                        Ok(mut attrs) => {
                            if attrs.any(|attr| exclude_if_xattr.contains(&attr)) {
                                return false;
                            }
                        }
                        Err(err) => {
                            warn!(
                                "Error reading xattrs for {}, not excluding: {err}",
                                entry.path().display()
                            );
                        }
                    }
                }

                true
            })
            .build()
    }
}

#[derive(Debug)]
/// Describes an open file from the local backend.
pub struct OpenFile(PathBuf);

impl ReadSourceOpen for OpenFile {
    type Reader = File;

    /// Open the file from the local backend.
    ///
    /// # Returns
    ///
    /// The read handle to the file from the local backend.
    ///
    /// # Errors
    ///
    /// * If the file could not be opened.
    fn open(self) -> RusticResult<Self::Reader> {
        let path = self.0;
        File::open(&path).map_err(|err| {
            RusticError::with_source(
                ErrorKind::InputOutput,
                "Failed to open file at `{path}`. Please make sure the file exists and is accessible.",
                err,
            )
            .attach_context("path", path.display().to_string())
        })
    }
}

impl ReadSource for LocalSource {
    type Open = OpenFile;
    type Iter = LocalSourceWalker;

    /// Get the size of the local source.
    ///
    /// # Returns
    ///
    /// The size of the local source or `None` if the size could not be determined.
    ///
    /// # Errors
    ///
    /// * If the size could not be determined.
    fn size(&self) -> RusticResult<Option<u64>> {
        let mut size = 0;
        for entry in self.walk() {
            if let Err(err) = entry.and_then(|e| e.metadata()).map(|m| {
                size += if m.is_dir() { 0 } else { m.len() };
            }) {
                warn!("ignoring error {err}");
            }
        }
        Ok(Some(size))
    }

    /// Iterate over the entries of the local source.
    ///
    /// # Returns
    ///
    /// An iterator over the entries of the local source.
    fn entries(&self) -> Self::Iter {
        LocalSourceWalker {
            walker: self.walk(),
            save_opts: self.save_opts,
        }
    }
}

/// The name of a listed entry's type, as the `file_type` context of an error
/// mapping the entry: `dir`, `file`, `symlink` or `other`.
fn listed_file_type(file_type: std::fs::FileType) -> &'static str {
    if file_type.is_dir() {
        "dir"
    } else if file_type.is_file() {
        "file"
    } else if file_type.is_symlink() {
        "symlink"
    } else {
        "other"
    }
}

fn ignore_error_path(err: &ignore::Error) -> Option<String> {
    match err {
        ignore::Error::WithPath { path, .. } => Some(path.display().to_string()),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            ignore_error_path(err)
        }
        ignore::Error::Loop { child, .. } => Some(child.display().to_string()),
        _ => None,
    }
}

// Walk doesn't implement Debug
#[allow(missing_debug_implementations)]
pub struct LocalSourceWalker {
    /// The walk iterator.
    walker: Walk,
    /// The save options to use.
    save_opts: LocalSourceSaveOptions,
}

impl Iterator for LocalSourceWalker {
    type Item = RusticResult<ReadSourceEntry<OpenFile>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.walker.next() {
            // ignore root dir, i.e. an entry with depth 0 of type dir
            Some(Ok(entry)) if entry.depth() == 0 && entry.file_type().unwrap().is_dir() => {
                self.walker.next()
            }
            item => item,
        }
        .map(|e| {
            let entry = e.map_err(|err| {
                let path = ignore_error_path(&err);
                let rustic_err = if path.is_some() {
                    RusticError::with_source(
                        ErrorKind::InputOutput,
                        "Failed to read source path `{path}`.",
                        err,
                    )
                } else {
                    RusticError::with_source(
                        ErrorKind::InputOutput,
                        "Failed to read source path.",
                        err,
                    )
                };
                match path {
                    Some(path) => rustic_err.attach_context("path", path),
                    None => rustic_err,
                }
            })?;
            let path = entry.path().display().to_string();
            // The type its parent's listing gave, which outlives an entry
            // removed before its metadata was read.
            let file_type = entry.file_type();
            self.save_opts.map_entry(entry).map_err(|err| {
                let mut err = RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to map directory entry `{path}` to a backup source entry.",
                    err,
                )
                .attach_context("path", path);
                if let Some(file_type) = file_type {
                    err = err.attach_context("file_type", listed_file_type(file_type));
                }
                err
            })
        })
    }
}

// On Windows a listing carries each entry's metadata, so an entry removed after
// its listing still maps, and there is no error to name its type.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn an_entry_removed_after_its_listing_names_its_listed_type() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"a").unwrap();
        let folder = dir.path().join("b");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("inside"), b"inside").unwrap();
        let source = LocalSource::new(
            LocalSourceSaveOptions::default(),
            &Excludes::default(),
            &LocalSourceFilterOptions::default(),
            &[dir.path()],
        )
        .unwrap();
        let mut errors = Vec::new();
        for entry in source.entries() {
            match entry {
                // The walk sorts, so it lists `b` with `a` and maps it next.
                Ok(entry) if entry.path.ends_with("a") => std::fs::remove_dir_all(&folder).unwrap(),
                Ok(_) => {}
                Err(err) => errors.push(err),
            }
        }
        // The first error is the mapping's; the walk then fails to enter `b`.
        let mapping = errors.first().expect("the removed folder fails to map");
        assert_eq!(
            mapping.context_value("file_type"),
            Some("dir"),
            "{errors:?}"
        );
    }
}

#[cfg(test)]
mod exclude_tag_tests {
    use super::*;

    fn names(src: &LocalSource, root: &Path) -> Vec<String> {
        let mut v: Vec<String> = src
            .entries()
            .map(|e| {
                e.unwrap()
                    .path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        v.sort();
        v
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        for d in ["cache", "badcache", "marked", "plain"] {
            std::fs::create_dir(p.join(d)).unwrap();
            std::fs::write(p.join(d).join("data"), b"x").unwrap();
        }
        std::fs::write(
            p.join("cache/CACHEDIR.TAG"),
            b"Signature: 8a477f597d28d172789f06886806bc55\n# comment",
        )
        .unwrap();
        std::fs::write(p.join("badcache/CACHEDIR.TAG"), b"nope").unwrap();
        std::fs::write(p.join("marked/.nobackup"), b"").unwrap();
        dir
    }

    fn source(dir: &Path, opts: &LocalSourceFilterOptions) -> LocalSource {
        LocalSource::new(
            LocalSourceSaveOptions::default(),
            &Excludes::default(),
            opts,
            &[dir],
        )
        .unwrap()
    }

    #[test]
    fn parse_file_and_header() {
        assert_eq!(
            ExcludeTag::parse("a.tag=Sig: x=y").unwrap(),
            ExcludeTag {
                filename: "a.tag".into(),
                header: b"Sig: x=y".to_vec()
            }
        );
    }

    #[test]
    fn reject_invalid_signed_markers() {
        for bad in [
            "",
            "=Sig",
            "tag",
            "tag=",
            "/etc/passwd=Sig",
            "..=Sig",
            "./x=Sig",
            "sub/tag=Sig",
            r"sub\tag=Sig",
            r"C:\x=Sig",
            "tag\0=Sig",
        ] {
            assert!(ExcludeTag::parse(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn exclude_caches_keeps_dir_and_tag_like_restic() {
        let dir = tree();
        let opts = LocalSourceFilterOptions {
            exclude_caches: true,
            ..Default::default()
        };
        assert_eq!(
            names(&source(dir.path(), &opts), dir.path()),
            [
                "badcache",
                "badcache/CACHEDIR.TAG",
                "badcache/data",
                "cache",
                "cache/CACHEDIR.TAG",
                "marked",
                "marked/.nobackup",
                "marked/data",
                "plain",
                "plain/data",
            ]
        );
        let cache_dir = dir.path().join("cache");
        assert_eq!(
            names(&source(&cache_dir, &opts), &cache_dir),
            ["CACHEDIR.TAG"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn header_marker_does_not_follow_symlinks() {
        let dir = tree();
        let marker = dir.path().join("badcache/CACHEDIR.TAG");
        std::fs::remove_file(&marker).unwrap();
        std::os::unix::fs::symlink("../cache/CACHEDIR.TAG", &marker).unwrap();

        let opts = LocalSourceFilterOptions {
            exclude_caches: true,
            ..Default::default()
        };
        assert!(
            names(&source(dir.path(), &opts), dir.path()).contains(&"badcache/data".to_string())
        );
        assert!(ExcludeTag::cachedir().matches_header(&marker).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn header_marker_does_not_read_named_pipes() {
        let dir = tree();
        let marker = dir.path().join("badcache/CACHEDIR.TAG");
        std::fs::remove_file(&marker).unwrap();
        nix::unistd::mkfifo(&marker, nix::sys::stat::Mode::S_IRUSR).unwrap();

        let opts = LocalSourceFilterOptions {
            exclude_caches: true,
            ..Default::default()
        };
        assert!(
            names(&source(dir.path(), &opts), dir.path()).contains(&"badcache/data".to_string())
        );
        assert!(!ExcludeTag::cachedir().matches_header(&marker).unwrap());
    }

    #[test]
    fn legacy_marker_drops_the_directory() {
        let dir = tree();
        let opts = LocalSourceFilterOptions {
            exclude_if_present: vec![".nobackup".into()],
            ..Default::default()
        };
        let got = names(&source(dir.path(), &opts), dir.path());
        assert!(!got.iter().any(|name| name.starts_with("marked")));
        assert!(got.contains(&"cache/data".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn legacy_marker_accepts_a_literal_colon_and_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("sub");
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("data"), b"").unwrap();
        std::os::unix::fs::symlink("target", d.join("tag:legacy")).unwrap();
        let opts = LocalSourceFilterOptions {
            exclude_if_present: vec!["tag:legacy".into()],
            ..Default::default()
        };
        let src = source(dir.path(), &opts);
        assert!(names(&src, dir.path()).contains(&"sub/data".to_string()));
        std::fs::write(d.join("target"), b"").unwrap();
        assert_eq!(names(&src, dir.path()), Vec::<String>::new());
    }

    #[test]
    fn signed_marker_requires_a_regular_file_and_fresh_header() {
        let dir = tree();
        let marker = dir.path().join("marked/marker");
        std::fs::create_dir(&marker).unwrap();
        let opts = LocalSourceFilterOptions {
            exclude_if_present_with_header: vec!["marker=abc".into()],
            ..Default::default()
        };
        let src = source(dir.path(), &opts);
        assert!(names(&src, dir.path()).contains(&"marked/data".to_string()));
        std::fs::remove_dir(&marker).unwrap();
        std::fs::write(&marker, b"ab").unwrap();
        assert!(names(&src, dir.path()).contains(&"marked/data".to_string()));

        assert!(src.size().unwrap().is_some());
        std::fs::write(&marker, b"abc suffix").unwrap();
        let got = names(&src, dir.path());
        assert!(got.contains(&"marked/marker".to_string()));
        assert!(!got.contains(&"marked/data".to_string()));
        assert!(got.contains(&"plain/data".to_string()));
    }

    #[test]
    fn signed_marker_requires_the_exact_file_name() {
        let dir = tree();
        std::fs::write(dir.path().join("plain/Marker"), b"abc").unwrap();
        let opts = LocalSourceFilterOptions {
            exclude_if_present_with_header: vec!["marker=abc".into()],
            ..Default::default()
        };
        let got = names(&source(dir.path(), &opts), dir.path());
        assert!(got.contains(&"plain/Marker".to_string()));
        assert!(got.contains(&"plain/data".to_string()));
    }

    #[test]
    fn matching_signed_markers_exclude_each_other_like_restic() {
        let dir = tree();
        std::fs::write(dir.path().join("cache/T2"), b"abc").unwrap();
        let opts = LocalSourceFilterOptions {
            exclude_caches: true,
            exclude_if_present_with_header: vec!["T2=abc".into()],
            ..Default::default()
        };
        assert_eq!(
            names(&source(dir.path(), &opts), dir.path())
                .into_iter()
                .filter(|name| name.starts_with("cache"))
                .collect::<Vec<_>>(),
            ["cache"]
        );
    }

    #[test]
    fn default_config_omits_new_options() {
        let default = toml::to_string(&LocalSourceFilterOptions::default()).unwrap();
        assert!(!default.contains("exclude-caches"));
        assert!(!default.contains("exclude-if-present-with-header"));
        assert!(default.contains("exclude-if-present = []"));

        let opts: LocalSourceFilterOptions =
            toml::from_str("exclude-caches = true\nexclude-if-present-with-header = ['tag=abc']")
                .unwrap();
        assert!(opts.exclude_caches);
        assert_eq!(opts.exclude_if_present_with_header, ["tag=abc"]);
        let rendered = toml::to_string(&opts).unwrap();
        assert!(rendered.contains("exclude-caches = true"));
        assert!(rendered.contains("exclude-if-present-with-header"));
    }
}
