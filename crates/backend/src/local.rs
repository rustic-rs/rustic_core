use std::{
    fmt::Debug,
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
};

use aho_corasick::AhoCorasick;
use bytes::Bytes;
use log::{debug, error, trace, warn};
use walkdir::WalkDir;

use rustic_core::{
    ALL_FILE_TYPES, BytesList, CommandInput, ErrorKind, FileType, Id, ReadBackend, RusticError,
    RusticResult, WriteBackend,
};

/// One entry of a folder's listing: `None` where it is not there, as a
/// missing folder or a file removed since the folder was read, and the
/// error otherwise, so a listing that could not be read whole fails rather
/// than coming back short (rustic-rs/rustic_core#682).
fn listed<T>(entry: Result<T, walkdir::Error>, tpe: FileType) -> Option<RusticResult<T>> {
    match entry {
        Ok(entry) => Some(Ok(entry)),
        Err(err)
            if err
                .io_error()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
        {
            None
        }
        Err(err) => Some(Err(RusticError::with_source(
            ErrorKind::Backend,
            "Listing `{type}` failed.",
            err,
        )
        .attach_context("type", tpe.to_string()))),
    }
}

/// Renames `from` to `to`, replacing it.
#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

/// Renames `from` to `to`, replacing it, and retries while another writer holds `to`.
#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::time::Duration;

    use backon::{BlockingRetryable, ExponentialBuilder};

    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;

    (|| fs::rename(from, to))
        .retry(
            ExponentialBuilder::default()
                .with_min_delay(Duration::from_millis(1))
                .with_max_times(8),
        )
        .when(|err| {
            matches!(
                err.raw_os_error(),
                Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
            )
        })
        .call()
}

/// A local backend.
#[derive(Clone, Debug)]
pub struct LocalBackend {
    /// The base path of the backend.
    path: PathBuf,
    /// The command to call after a file was created.
    post_create_command: Option<String>,
    /// The command to call after a file was deleted.
    post_delete_command: Option<String>,
}

impl LocalBackend {
    /// Create a new [`LocalBackend`]
    ///
    /// # Arguments
    ///
    /// * `path` - The base path of the backend
    /// * `options` - Additional options for the backend
    ///
    /// # Errors
    ///
    /// * If the directory could not be created.
    ///
    /// # Options
    ///
    /// * `post-create-command` - The command to call after a file was created.
    /// * `post-delete-command` - The command to call after a file was deleted.
    pub fn new(
        path: impl AsRef<str>,
        options: impl IntoIterator<Item = (String, String)>,
    ) -> RusticResult<Self> {
        let path = path.as_ref().into();
        let mut post_create_command = None;
        let mut post_delete_command = None;
        for (option, value) in options {
            match option.as_str() {
                "post-create-command" => {
                    post_create_command = Some(value);
                }
                "post-delete-command" => {
                    post_delete_command = Some(value);
                }
                opt => {
                    warn!("Option {opt} is not supported! Ignoring it.");
                }
            }
        }

        Ok(Self {
            path,
            post_create_command,
            post_delete_command,
        })
    }

    /// Base path of the given file type and id.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Returns
    ///
    /// The base path of the file.
    fn base_path(&self, tpe: FileType, id: &Id) -> PathBuf {
        let hex_id = id.to_hex();
        match tpe {
            FileType::Config => self.path.clone(),
            FileType::Pack => self.path.join("data").join(&hex_id[0..2]),
            _ => self.path.join(tpe.dirname()),
        }
    }

    fn filename(tpe: FileType, id: &Id) -> String {
        match tpe {
            FileType::Config => "config".to_string(),
            _ => id.to_hex().to_string(),
        }
    }

    /// Path to the given file type and id.
    ///
    /// If the file type is `FileType::Pack`, the id will be used to determine the subdirectory.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Returns
    ///
    /// The path to the file.
    fn path(&self, tpe: FileType, id: &Id) -> PathBuf {
        self.base_path(tpe, id).join(Self::filename(tpe, id))
    }

    /// Call the given command.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `filename` - The path to the file.
    /// * `command` - The command to call.
    ///
    /// # Errors
    ///
    /// * If the patterns could not be compiled.
    /// * If the command could not be parsed.
    /// * If the command could not be executed.
    /// * If the command was not successful.
    ///
    /// # Notes
    ///
    /// The following placeholders are supported:
    /// * `%file` - The path to the file.
    /// * `%type` - The type of the file.
    /// * `%id` - The id of the file.
    fn call_command(tpe: FileType, id: &Id, filename: &Path, command: &str) -> RusticResult<()> {
        let id = id.to_hex();

        let patterns = &["%file", "%type", "%id"];

        let ac = AhoCorasick::new(patterns).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Experienced an error building AhoCorasick automaton for command replacement.",
                err,
            )
            .ask_report()
        })?;

        let replace_with = &[filename.to_str().unwrap(), tpe.dirname(), id.as_str()];

        let actual_command = ac.replace_all(command, replace_with);

        debug!("calling {actual_command}...");

        let command: CommandInput = actual_command.parse().map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Failed to parse command input: `{command}` is not a valid command.",
                err,
            )
            .attach_context("command", actual_command)
            .attach_context("replacement", replace_with.join(", "))
            .ask_report()
        })?;

        let status = Command::new(command.command())
            .args(command.args())
            .status()
            .map_err(|err| {
                RusticError::with_source(
                    ErrorKind::ExternalCommand,
                    "Failed to execute `{command}`. Please check the command and try again.",
                    err,
                )
                .attach_context("command", command.to_string())
            })?;

        if !status.success() {
            return Err(RusticError::new(
                ErrorKind::ExternalCommand,
                "Command was not successful: `{command}` failed with status `{status}`.",
            )
            .attach_context("command", command.to_string())
            .attach_context("file_name", replace_with[0])
            .attach_context("file_type", replace_with[1])
            .attach_context("id", replace_with[2])
            .attach_context("status", status.to_string()));
        }
        Ok(())
    }
}

impl LocalBackend {
    /// The name of a temporary file to write the file `id` of type `tpe` into: one of its
    /// own, as restic's `os.CreateTemp(dir, name+"-tmp-")` makes, so two writers of one
    /// name, such as two clients writing one config, never write into one file.
    fn temporary_filename(tpe: FileType, id: &Id) -> String {
        format!(
            "{}-tmp-{:016x}",
            Self::filename(tpe, id),
            rand::random::<u64>()
        )
    }

    /// Sync the folder `path`, so a file renamed into it survives a power loss, as
    /// restic's `fsyncDir` does.
    ///
    /// A file system that cannot sync a folder answers `ENOTSUP`, `ENOENT`, `EINVAL`
    /// or, on macOS's exFAT, `ENOTTY`; those are no error. Windows cannot open a folder
    /// as a file, so there this does nothing.
    ///
    /// # Errors
    ///
    /// * If the folder cannot be opened or synced for any other reason.
    fn sync_folder(path: &Path) -> RusticResult<()> {
        #[cfg(unix)]
        {
            // errno values every Unix shares, and `ENOTSUP`, which differs
            const ENOENT: i32 = 2;
            const EINVAL: i32 = 22;
            const ENOTTY: i32 = 25;
            #[cfg(any(target_os = "linux", target_os = "android"))]
            const ENOTSUP: i32 = 95;
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            const ENOTSUP: i32 = 45;

            let synced = File::open(path).and_then(|folder| folder.sync_all());
            match synced {
                Err(err)
                    if matches!(err.raw_os_error(), Some(ENOTSUP | ENOENT | EINVAL | ENOTTY)) =>
                {
                    Ok(())
                }
                Err(err) => Err(RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to sync the folder `{path}`. Please check the folder and try again.",
                    err,
                )
                .attach_context("path", path.display().to_string())),
                Ok(()) => Ok(()),
            }
        }
        #[cfg(not(unix))]
        {
            _ = path;
            Ok(())
        }
    }
}

impl ReadBackend for LocalBackend {
    /// Returns the location of the backend.
    ///
    /// This is `local:<path>`.
    fn location(&self) -> String {
        let mut location = "local:".to_string();
        location.push_str(&self.path.to_string_lossy());
        location
    }

    /// Lists all files of the given type.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    ///
    /// # Notes
    ///
    /// If the file type is `FileType::Config`, this will return a list with a single default id.
    fn list(&self, tpe: FileType) -> RusticResult<Vec<Id>> {
        trace!("listing tpe: {tpe:?}");
        if tpe == FileType::Config {
            return Ok(if self.path.join("config").exists() {
                vec![Id::default()]
            } else {
                Vec::new()
            });
        }

        WalkDir::new(self.path.join(tpe.dirname()))
            .into_iter()
            .filter_map(|r| {
                let entry = match listed(r, tpe)? {
                    Ok(entry) => entry,
                    Err(err) => return Some(Err(err)),
                };
                if !entry.file_type().is_file() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy();
                Id::parse_some(&name, tpe).map(Ok)
            })
            .collect()
    }

    /// Lists all files with their size of the given type.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    ///
    /// # Errors
    ///
    /// * If the folder could not be listed, or the metadata of a file could
    ///   not be queried, unless it is not there.
    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        fn length<E: Debug>(
            meta: Result<Metadata, E>,
            file_name: &str,
            tpe: FileType,
        ) -> Option<u32> {
            let metadata = meta.inspect_err(|err| {
                error!(
                    "Failed to query metadata of the file {file_name} while listing {tpe}: {err:?}"
                );
            }).ok()?;

            let length = metadata.len();
            length.try_into().inspect_err(|err| {
                error!("Failed to convert file length {length} of {file_name} to u32 while listing {tpe}: {err:?}");
            }).ok()
        }

        trace!("listing tpe: {tpe:?}");
        let path = self.path.join(tpe.dirname());

        if tpe == FileType::Config {
            if path.exists() {
                return Ok(vec![(Id::default(), {
                    length(path.metadata(), "config", tpe).unwrap_or_default()
                })]);
            }
            return Ok(Vec::new());
        }

        WalkDir::new(path)
            .into_iter()
            .filter_map(|r| {
                let entry = match listed(r, tpe)? {
                    Ok(entry) => entry,
                    Err(err) => return Some(Err(err)),
                };
                if !entry.file_type().is_file() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy();
                let id = Id::parse_some(&name, tpe)?;
                // A file removed since the folder was read is not listed.
                let metadata = match listed(entry.metadata(), tpe)? {
                    Ok(metadata) => metadata,
                    Err(err) => return Some(Err(err)),
                };
                let length = length(Ok::<_, walkdir::Error>(metadata), &name, tpe)?;
                Some(Ok((id, length)))
            })
            .collect()
    }

    /// Reads full data of the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the file could not be read.
    /// * If the file could not be found.
    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        trace!("reading tpe: {tpe:?}, id: {id}");
        Ok(fs::read(self.path(tpe, id))
            .map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Backend,
                    "Failed to read the contents of the file. Please check the file and try again.",
                    err,
                )
                .attach_context("path", self.path(tpe, id).to_string_lossy())
            })?
            .into())
    }

    /// Reads partial data of the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    /// * `offset` - The offset to read from.
    /// * `length` - The length to read.
    ///
    /// # Errors
    ///
    /// * If the file could not be opened.
    /// * If the file could not be sought to the given position.
    /// * If the length of the file could not be converted to u32.
    /// * If the exact length of the file could not be read.
    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        trace!("reading tpe: {tpe:?}, id: {id}, offset: {offset}, length: {length}");
        let filename = self.path(tpe, id);
        let mut file = File::open(filename.clone()).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Backend,
                "Failed to open the file `{path}`. Please check the file and try again.",
                err,
            )
            .attach_context("path", filename.to_string_lossy())
        })?;
        _ = file.seek(SeekFrom::Start(offset.into())).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Backend,
                "Failed to seek to the position `{offset}` in the file `{path}`. Please check the file and try again.",
                err,
            )
            .attach_context("path", self.path(tpe, id).to_string_lossy())
            .attach_context("offset", offset.to_string())
        })?;

        let mut vec = vec![
            0;
            length.try_into().map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Backend,
                    "Failed to convert length `{length}` to u64.",
                    err,
                )
                .attach_context("length", length.to_string())
                .ask_report()
            })?
        ];

        file.read_exact(&mut vec).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Backend,
                "Failed to read the exact length `{length}` of the file `{path}`. Please check the file and try again.",
                err,
            )
            .attach_context("path", self.path(tpe, id).to_string_lossy())
            .attach_context("length", length.to_string())
        })?;

        Ok(vec.into())
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        // For local backends, we can provide the filesystem path as the warmup path
        // though warmup is not typically needed for local storage
        self.path(tpe, id).to_string_lossy().to_string()
    }
}

impl WriteBackend for LocalBackend {
    /// Create a repository on the backend.
    ///
    /// # Errors
    ///
    /// * If the directory could not be created.
    fn create(&self) -> RusticResult<()> {
        trace!("creating repo at {}", self.path.display());
        fs::create_dir_all(&self.path).map_err(|err| {
            RusticError::with_source(
                ErrorKind::InputOutput,
                "Failed to create the directory `{path}`. Please check the path and try again.",
                err,
            )
            .attach_context("path", self.path.display().to_string())
        })?;

        for tpe in ALL_FILE_TYPES {
            let path = self.path.join(tpe.dirname());
            fs::create_dir_all(path.clone()).map_err(|err| {
                RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to create the directory `{path}`. Please check the path and try again.",
                    err,
                )
                .attach_context("path", path.display().to_string())
            })?;
        }

        for i in 0u8..=255 {
            let path = self.path.join("data").join(hex::encode([i]));
            fs::create_dir_all(path.clone()).map_err(|err| {
                RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to create the directory `{path}`. Please check the path and try again.",
                    err,
                )
                .attach_context("path", path.display().to_string())
            })?;
        }
        Ok(())
    }

    /// Write the given bytes to the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    /// * `buf` - The bytes to write.
    ///
    /// # Errors
    ///
    /// * If the file could not be opened.
    /// * If the length of the bytes could not be converted to u64.
    /// * If the length of the file could not be set.
    /// * If the bytes could not be written to the file.
    /// * If the OS Metadata could not be synced to disk.
    /// * If the file does not have a parent directory.
    /// * If the parent directory could not be created.
    /// * If the file cannot be opened, due to missing permissions.
    /// * If the file cannot be written to, due to lack of space on the disk.
    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        fn write_local_file(
            filename: &Path,
            mut reader: impl Read,
            length: u64,
        ) -> RusticResult<()> {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(filename)
                .map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::InputOutput,
                        "Failed to open the file `{path}`. Please check the file and try again.",
                        err,
                    )
                    .attach_context("path", filename.to_string_lossy())
                })?;

            file.set_len(length)
                .map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::InputOutput,
                        "Failed to set the length of the file `{path}`. Please check the file and try again.",
                        err,
                    )
                    .attach_context("path", filename.to_string_lossy())
            })?;

            _ = std::io::copy(&mut reader, &mut file).map_err(|err| {
                RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to write to the buffer: `{path}`. Please check the file and try again.",
                    err,
                )
                .attach_context("path", filename.to_string_lossy())
            })?;
            file.sync_all().map_err(|err| {
                RusticError::with_source(
                    ErrorKind::InputOutput,
                    "Failed to sync OS Metadata to disk: `{path}`. Please check the file and try again.",
                    err,
                )
                .attach_context("path", filename.to_string_lossy())
            })?;
            Ok(())
        }

        trace!("writing tpe: {tpe:?}, id: {id}");
        let filename = self.path(tpe, id);
        let replaces_existing_config =
            tpe == FileType::Config && self.post_delete_command.is_some() && filename.exists();

        let parent = self.base_path(tpe, id);

        // create parent directory if it does not exist
        fs::create_dir_all(&parent)
            .map_err(|err| {
            RusticError::with_source(
                ErrorKind::InputOutput,
                "Failed to create directories `{path}`. Does the directory already exist? Please check the file and try again.",
                err,
            )
            .attach_context("path", parent.display().to_string())
            .ask_report()
        })?;

        // Write to temporary file
        let filename_tmp = parent.join(Self::temporary_filename(tpe, id));
        let size = content.size();
        let reader = content.reader();
        match write_local_file(
            &filename_tmp,
            reader,
            size.try_into().expect("size too large for u64"), // should not happen
        ) {
            Ok(file) => file,
            Err(err) => {
                // Clean-up in case of error
                _ = fs::remove_file(&filename_tmp);
                return Err(err);
            }
        }
        // rename temporary file to real file
        replace_file(&filename_tmp, &filename).map_err(|err| {
            // Clean-up in case of error
            _ = fs::remove_file(&filename_tmp);
            RusticError::with_source(
                ErrorKind::InputOutput,
                "Failed to move `{path_tmp}` to `{path}`",
                err,
            )
            .attach_context("path_tmp", filename_tmp.display().to_string())
            .attach_context("path", filename.display().to_string())
            .ask_report()
        })?;
        // the rename is durable only once the folder holding the file is synced
        Self::sync_folder(&parent)?;

        // Replacing the config bypasses `remove`, so invoke its hook explicitly.
        if replaces_existing_config
            && let Some(command) = &self.post_delete_command
            && let Err(err) = Self::call_command(tpe, id, &filename, command)
        {
            warn!("post-delete: {}", err.display_log());
        }

        if let Some(command) = &self.post_create_command
            && let Err(err) = Self::call_command(tpe, id, &filename, command)
        {
            warn!("post-create: {}", err.display_log());
        }
        Ok(())
    }

    /// Remove the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file is cacheable.
    ///
    /// # Errors
    ///
    /// * If the file could not be removed.
    fn remove(&self, tpe: FileType, id: &Id, _cacheable: bool) -> RusticResult<()> {
        trace!("removing tpe: {tpe:?}, id: {id}");
        let filename = self.path(tpe, id);
        fs::remove_file(&filename).map_err(|err|
            RusticError::with_source(
                ErrorKind::Backend,
                "Failed to remove the file `{path}`. Was the file already removed or is it in use? Please check the file and remove it manually.",
                err
            )
            .attach_context("path", filename.to_string_lossy())
        )?;
        if let Some(command) = &self.post_delete_command
            && let Err(err) = Self::call_command(tpe, id, &filename, command)
        {
            warn!("post-delete: {}", err.display_log());
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        env, fs, process,
        time::{SystemTime, UNIX_EPOCH},
    };

    use bytes::Bytes;
    use rustic_core::{FileType, Id, WriteBackend};

    use super::LocalBackend;

    #[test]
    fn replacing_config_runs_delete_hook_before_create_hook() {
        let repo = env::temp_dir().join(format!(
            "rustic-local-backend-test-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&repo).unwrap();
        let marker = repo.join("hooks-ran");
        let options = [
            (
                "post-create-command".to_string(),
                format!("sh -c 'printf create >> {}'", marker.display()),
            ),
            (
                "post-delete-command".to_string(),
                format!("sh -c 'printf delete >> {}'", marker.display()),
            ),
        ];
        let backend = LocalBackend::new(repo.to_string_lossy(), options).unwrap();
        backend.create().unwrap();

        backend
            .write_bytes(
                FileType::Config,
                &Id::default(),
                false,
                Bytes::from_static(b"first").into(),
            )
            .unwrap();
        backend
            .write_bytes(
                FileType::Config,
                &Id::default(),
                false,
                Bytes::from_static(b"second").into(),
            )
            .unwrap();

        let hooks_ran = fs::read_to_string(marker).unwrap();
        fs::remove_dir_all(repo).unwrap();
        assert_eq!(hooks_ran, "createdeletecreate");
    }

    #[test]
    fn a_folder_that_cannot_be_listed_fails_the_listing() {
        use rustic_core::ReadBackend;
        use std::os::unix::fs::PermissionsExt;
        let repo =
            env::temp_dir().join(format!("rustic-local-backend-unlistable-{}", process::id()));
        let _ = fs::remove_dir_all(&repo);
        let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
        backend.create().unwrap();
        backend
            .write_bytes(
                FileType::Snapshot,
                &Id::random(),
                false,
                Bytes::from_static(b"one").into(),
            )
            .unwrap();
        let snapshots = repo.join("snapshots");
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o000)).unwrap();
        let listed = backend.list(FileType::Snapshot);
        let sized = backend.list_with_size(FileType::Snapshot);
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&snapshots).unwrap();
        let missing = (
            backend.list(FileType::Snapshot).unwrap(),
            backend.list_with_size(FileType::Snapshot).unwrap(),
        );
        fs::remove_dir_all(&repo).unwrap();

        assert!(listed.is_err(), "got {listed:?}");
        assert!(sized.is_err(), "got {sized:?}");
        assert!(
            missing.0.is_empty() && missing.1.is_empty(),
            "a missing folder lists nothing"
        );
    }

    /// A fresh repository folder under the temporary folder, canonical, so it reads as the
    /// operating system names it (`/private/var/…` on macOS).
    fn fresh_repo(name: &str) -> std::path::PathBuf {
        let repo = env::temp_dir().join(format!(
            "rustic-local-backend-{name}-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&repo).unwrap();
        fs::canonicalize(repo).unwrap()
    }

    /// The interposer `the_folder_is_synced_after_a_write` runs the write under: it
    /// appends the path of each `fcntl(F_FULLFSYNC)` and `fsync` to `$RUSTIC_SYNC_LOG`.
    #[cfg(target_os = "macos")]
    const SYNC_TRACER: &str = r#"
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/param.h>
#include <unistd.h>
static void record(int fd, const char *how) {
    const char *log = getenv("RUSTIC_SYNC_LOG");
    if (!log) return;
    char path[MAXPATHLEN];
    if (fcntl(fd, F_GETPATH, path) == -1) strcpy(path, "?");
    FILE *f = fopen(log, "a");
    if (f) { fprintf(f, "%s %s\n", how, path); fclose(f); }
}
static int traced_fcntl(int fd, int cmd, ...) {
    va_list ap; va_start(ap, cmd); void *arg = va_arg(ap, void *); va_end(ap);
    if (cmd == F_FULLFSYNC) record(fd, "F_FULLFSYNC");
    return fcntl(fd, cmd, arg);
}
static int traced_fsync(int fd) { record(fd, "fsync"); return fsync(fd); }
__attribute__((used)) static struct { const void *new; const void *old; } interposers[]
    __attribute__((section("__DATA,__interpose"))) = {
    { (const void *)traced_fcntl, (const void *)fcntl },
    { (const void *)traced_fsync, (const void *)fsync },
};
"#;

    /// Writes one snapshot file into `$RUSTIC_SYNC_REPO`; run by
    /// `the_folder_is_synced_after_a_write` under the tracer, never alone.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "run by the_folder_is_synced_after_a_write"]
    fn traced_write() {
        let repo = env::var("RUSTIC_SYNC_REPO").unwrap();
        let backend = LocalBackend::new(&repo, []).unwrap();
        backend
            .write_bytes(
                FileType::Snapshot,
                &Id::default(),
                false,
                Bytes::from_static(b"snapshot").into(),
            )
            .unwrap();
    }

    // A power loss cannot be staged, so the test traces the syncs a write makes: after
    // the rename, the folder holding the file is synced, as restic's `fsyncDir` does.
    // The tracer interposes through `DYLD_INSERT_LIBRARIES`, so the test runs on macOS
    // only, and needs `cc`.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_folder_is_synced_after_a_write() {
        let repo = fresh_repo("folder-sync");
        LocalBackend::new(repo.to_string_lossy(), [])
            .unwrap()
            .create()
            .unwrap();
        let source = repo.join("tracer.c");
        let tracer = repo.join("tracer.dylib");
        let log = repo.join("syncs.log");
        fs::write(&source, SYNC_TRACER).unwrap();
        let compiled = process::Command::new("cc")
            .args(["-dynamiclib", "-o"])
            .arg(&tracer)
            .arg(&source)
            .status()
            .unwrap();
        assert!(compiled.success());
        let ran = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "local::tests::traced_write",
                "--ignored",
                "--nocapture",
            ])
            .env("DYLD_INSERT_LIBRARIES", &tracer)
            .env("RUSTIC_SYNC_LOG", &log)
            .env("RUSTIC_SYNC_REPO", &repo)
            .output()
            .unwrap();
        let syncs = fs::read_to_string(&log).unwrap_or_default();
        fs::remove_dir_all(&repo).unwrap();

        assert!(ran.status.success(), "{ran:?}");
        let folder = repo.join("snapshots");
        let file_prefix = folder.join(format!("{}-tmp-", &*Id::default().to_hex()));
        assert!(
            syncs
                .lines()
                .any(|line| line.contains(&*file_prefix.to_string_lossy())),
            "the tracer saw no sync of the written file, so it traced nothing: {syncs:?}"
        );
        assert!(
            syncs
                .lines()
                .any(|line| line.ends_with(&*folder.to_string_lossy())),
            "no sync of {} after the rename; syncs seen: {syncs:?}",
            folder.display()
        );
    }

    // A folder that is gone answers `ENOENT`, which a file system that cannot sync a
    // folder may answer too, so it is no error.
    #[test]
    fn syncing_a_missing_folder_is_no_error() {
        let repo = fresh_repo("sync-missing");
        fs::remove_dir(&repo).unwrap();
        LocalBackend::sync_folder(&repo).unwrap();
    }
}

#[cfg(test)]
mod concurrent_write_tests {
    use std::{env, fs};

    use bytes::Bytes;
    use rustic_core::{FileType, Id, WriteBackend};

    use super::LocalBackend;

    // Two writers of one file name at once, from two clients of one folder, each write
    // their own temporary file, so the file is one writer's whole.
    #[test]
    #[allow(clippy::naive_bytecount, clippy::needless_collect)] // both spawn before either joins
    fn two_writers_of_one_file_each_write_their_own() {
        use std::sync::{Arc, Barrier};
        use std::thread;
        const SIZE: usize = 32 << 20;
        let repo = env::temp_dir().join(format!(
            "rustic-local-backend-two-writers-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir(&repo).unwrap();
        LocalBackend::new(repo.to_string_lossy(), [])
            .unwrap()
            .create()
            .unwrap();
        let mut failures = Vec::new();
        for round in 0..10 {
            let barrier = Arc::new(Barrier::new(2));
            let writers: Vec<_> = b"AB"
                .iter()
                .map(|&byte| {
                    // each client has its own backend, as two machines do
                    let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
                    let barrier = Arc::clone(&barrier);
                    thread::spawn(move || {
                        let content = Bytes::from(vec![byte; SIZE]).into();
                        _ = barrier.wait();
                        backend
                            .write_bytes(FileType::Config, &Id::default(), false, content)
                            .map_err(|err| err.to_string())
                    })
                })
                .collect();
            let results: Vec<_> = writers.into_iter().map(|w| w.join().unwrap()).collect();
            let written = fs::read(repo.join("config")).unwrap();
            let a = written.iter().filter(|&&b| b == b'A').count();
            let b = written.iter().filter(|&&b| b == b'B').count();
            let whole = written.len() == SIZE && (a == SIZE || b == SIZE);
            if !whole || results.iter().any(Result::is_err) {
                failures.push(format!(
                    "round {round}: {a} bytes of A and {b} of B in {} bytes, results {results:?}",
                    written.len()
                ));
                break;
            }
        }
        let left: Vec<_> = fs::read_dir(&repo)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().contains("-tmp-"))
            .collect();
        fs::remove_dir_all(&repo).unwrap();
        assert!(failures.is_empty(), "{failures:#?}");
        assert!(left.is_empty(), "temporary files left: {left:?}");
    }
}
