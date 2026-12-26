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
}

/// Decides what an error met while walking a repository folder means for a listing.
///
/// `NotFound` means the folder or file is not there: a folder that does not exist is an empty
/// listing (restic's local backend does the same), and a file that was removed while the
/// listing ran (for example by a parallel `prune`) is left out.
/// Any other error means the listing is incomplete and is returned: callers such as `prune`
/// treat the listed files as the full set, so a silently shortened list is not safe.
fn listing_error(tpe: FileType, err: walkdir::Error) -> Option<Box<RusticError>> {
    if err
        .io_error()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    {
        return None;
    }
    Some(
        RusticError::with_source(
            ErrorKind::Backend,
            "Listing `{type}` failed: the folder could not be read completely.",
            err,
        )
        .attach_context("type", tpe.to_string()),
    )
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
    /// # Errors
    ///
    /// * If the folder exists but could not be listed completely.
    /// * If the metadata of the config file could not be read.
    ///
    /// # Notes
    ///
    /// If the file type is `FileType::Config`, this will return a list with a single default id.
    fn list(&self, tpe: FileType) -> RusticResult<Vec<Id>> {
        trace!("listing tpe: {tpe:?}");
        if tpe == FileType::Config {
            return match self.path.join("config").metadata() {
                Ok(_) => Ok(vec![Id::default()]),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(err) => Err(RusticError::with_source(
                    ErrorKind::Backend,
                    "Getting Metadata of type `{type}` failed in the backend. Please check if `{type}` exists.",
                    err,
                )
                .attach_context("type", tpe.to_string())),
            };
        }

        let mut ids = Vec::new();
        for r in WalkDir::new(self.path.join(tpe.dirname())) {
            let entry = match r {
                Ok(entry) => entry,
                Err(err) => match listing_error(tpe, err) {
                    Some(err) => return Err(err),
                    None => continue,
                },
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if let Some(id) = Id::parse_some(&name, tpe) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// Lists all files with their size of the given type.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    ///
    /// # Errors
    ///
    /// * If the folder exists but could not be listed completely.
    /// * If the metadata of a listed file could not be queried.
    ///
    /// # Notes
    ///
    /// A file that no longer exists when its metadata is queried is left out.
    /// A file whose length does not fit in u32 is logged and left out.
    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        let (entries, errors) = self.list_with_size_and_errors(tpe);
        errors.into_iter().next().map_or(Ok(entries), Err)
    }

    /// Lists all files with their size of the given type, and the errors met while listing.
    ///
    /// The listing goes on after an error, so the files of the readable folders are returned
    /// together with one error for each folder or file that could not be read.
    /// Files are left out for the same reasons as in `list_with_size`.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    fn list_with_size_and_errors(&self, tpe: FileType) -> (Vec<(Id, u32)>, Vec<Box<RusticError>>) {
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
            return match path.metadata() {
                Ok(meta) => (
                    vec![(
                        Id::default(),
                        length(Ok::<_, std::io::Error>(meta), "config", tpe).unwrap_or_default(),
                    )],
                    Vec::new(),
                ),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
                Err(err) => (
                    Vec::new(),
                    vec![
                        RusticError::with_source(
                            ErrorKind::Backend,
                            "Getting Metadata of type `{type}` failed in the backend. Please check if `{type}` exists.",
                            err,
                        )
                        .attach_context("type", tpe.to_string()),
                    ],
                ),
            };
        }

        let mut entries = Vec::new();
        let mut errors = Vec::new();
        for r in WalkDir::new(path) {
            let entry = match r {
                Ok(entry) => entry,
                Err(err) => {
                    errors.extend(listing_error(tpe, err));
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            let Some(id) = Id::parse_some(&name, tpe) else {
                continue;
            };
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(err) => {
                    // no error if the file was removed after the folder was read
                    errors.extend(listing_error(tpe, err));
                    continue;
                }
            };
            if let Some(length) = length(Ok::<_, walkdir::Error>(metadata), &name, tpe) {
                entries.push((id, length));
            }
        }

        (entries, errors)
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
    use rustic_core::{FileType, Id, ReadBackend, WriteBackend};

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

    fn temp_repo(name: &str) -> std::path::PathBuf {
        env::temp_dir().join(format!(
            "rustic-local-backend-{name}-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn listing_an_unreadable_folder_is_an_error() {
        use std::os::unix::fs::PermissionsExt;

        let repo = temp_repo("unreadable");
        let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
        backend.create().unwrap();
        backend
            .write_bytes(
                FileType::Snapshot,
                &Id::random(),
                false,
                Bytes::from_static(b"snapshot").into(),
            )
            .unwrap();
        assert_eq!(backend.list(FileType::Snapshot).unwrap().len(), 1);

        let snapshots = repo.join("snapshots");
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o000)).unwrap();
        // A process that can read the folder anyway (root) cannot test this.
        let still_readable = fs::read_dir(&snapshots).is_ok();
        let list = backend.list(FileType::Snapshot);
        let list_with_size = backend.list_with_size(FileType::Snapshot);
        let (listed, errors) = backend.list_with_size_and_errors(FileType::Snapshot);
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&repo).unwrap();
        if still_readable {
            return;
        }

        assert!(list.is_err(), "got {list:?}");
        assert!(list_with_size.is_err(), "got {list_with_size:?}");
        assert_eq!(listed, Vec::<(Id, u32)>::new());
        assert_eq!(errors.len(), 1, "got {errors:?}");
    }

    #[test]
    fn listing_with_errors_returns_the_readable_files() {
        use std::os::unix::fs::PermissionsExt;

        let repo = temp_repo("partly-unreadable");
        let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
        backend.create().unwrap();
        // three packs in three `data/` sub-folders; two of them are made unreadable, so a
        // listing that stops at its first error is caught whatever the order of the folders
        let mut ids: Vec<Id> = Vec::new();
        while ids.len() < 3 {
            let id = Id::random();
            if ids
                .iter()
                .all(|other| other.to_hex().as_str()[..2] != id.to_hex().as_str()[..2])
            {
                ids.push(id);
            }
        }
        for id in &ids {
            backend
                .write_bytes(
                    FileType::Pack,
                    id,
                    false,
                    Bytes::from_static(b"pack").into(),
                )
                .unwrap();
        }

        let folders: Vec<_> = ids[1..]
            .iter()
            .map(|id| repo.join("data").join(&id.to_hex().as_str()[..2]))
            .collect();
        for folder in &folders {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
        }
        // A process that can read the folders anyway (root) cannot test this.
        let still_readable = fs::read_dir(&folders[0]).is_ok();
        let list_with_size = backend.list_with_size(FileType::Pack);
        let (listed, errors) = backend.list_with_size_and_errors(FileType::Pack);
        for folder in &folders {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(&repo).unwrap();
        if still_readable {
            return;
        }

        assert!(list_with_size.is_err(), "got {list_with_size:?}");
        assert_eq!(listed, vec![(ids[0], 4)]);
        assert_eq!(errors.len(), 2, "got {errors:?}");
    }

    #[test]
    fn config_whose_metadata_cannot_be_read_is_an_error() {
        let repo = temp_repo("config-loop");
        let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
        backend.create().unwrap();
        // a link to itself: its metadata cannot be read (too many levels of links)
        std::os::unix::fs::symlink("config", repo.join("config")).unwrap();

        let list = backend.list(FileType::Config);
        let list_with_size = backend.list_with_size(FileType::Config);
        let (listed, errors) = backend.list_with_size_and_errors(FileType::Config);
        fs::remove_dir_all(&repo).unwrap();

        assert!(list.is_err(), "got {list:?}");
        assert!(list_with_size.is_err(), "got {list_with_size:?}");
        assert_eq!(listed, Vec::<(Id, u32)>::new());
        assert_eq!(errors.len(), 1, "got {errors:?}");
    }

    #[test]
    fn listing_a_missing_folder_is_empty() {
        let repo = temp_repo("missing");
        let backend = LocalBackend::new(repo.to_string_lossy(), []).unwrap();
        backend.create().unwrap();
        fs::remove_dir(repo.join("snapshots")).unwrap();

        let list = backend.list(FileType::Snapshot);
        let list_with_size = backend.list_with_size(FileType::Snapshot);
        fs::remove_dir_all(&repo).unwrap();

        assert_eq!(list.unwrap(), Vec::<Id>::new());
        assert_eq!(list_with_size.unwrap(), Vec::<(Id, u32)>::new());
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
    #[allow(clippy::naive_bytecount, clippy::needless_collect)]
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
