use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::Arc,
};

use bytes::Bytes;
use crossbeam_channel::{Receiver, bounded};
use log::warn;
use rayon::{prelude::*, spawn};
use zstd::stream::{copy_encode, decode_all, encode_all};

pub use zstd::compression_level_range;

use crate::{
    BytesList, Progress,
    backend::{FileType, ReadBackend, WriteBackend},
    blob::BlobLocation,
    crypto::{CryptoKey, hasher::hash},
    error::{ErrorKind, RusticError, RusticResult},
    id::Id,
    repofile::{RepoFile, RepoId},
};

/// The maximum compression level allowed by zstd
#[must_use]
pub fn max_compression_level() -> i32 {
    *compression_level_range().end()
}

/// A backend that can decrypt data.
/// This is a trait that is implemented by all backends that can decrypt data.
/// It is implemented for all backends that implement `DecryptWriteBackend` and `DecryptReadBackend`.
/// This trait is used by the `Repository` to decrypt data.
pub trait DecryptFullBackend: DecryptWriteBackend + DecryptReadBackend {}

impl<T: DecryptWriteBackend + DecryptReadBackend> DecryptFullBackend for T {}

type StreamResult<Id, F> = RusticResult<Receiver<RusticResult<(Id, F)>>>;

/// Checks that a repository file's stored bytes hash to the id it was read under.
///
/// Every repository file except `config` is named by the SHA-256 hash of its stored bytes. Its MAC
/// only proves the repository's key wrote it, so another valid file of the same repository stored
/// under this name, by a storage or sync fault, would otherwise be read as the requested one.
///
/// # Errors
///
/// * If the hash of `data` is not `id`, as a verification error with code `C004`.
pub(crate) fn verify_file_id(tpe: FileType, id: &Id, data: &[u8]) -> RusticResult<()> {
    if tpe == FileType::Config {
        return Ok(());
    }
    let computed = hash(data);
    if computed == *id {
        return Ok(());
    }
    Err(RusticError::new(
        ErrorKind::Verification,
        "Verification failed: the content of {tpe}:{id} does not match its id (computed hash: {computed}). The file may be corrupted or misplaced. Please check the backend and run `rustic check`.",
    )
    .attach_context("tpe", tpe.to_string())
    .attach_context("id", id.to_string())
    .attach_context("computed", computed.to_string())
    .attach_error_code("C004"))
}

pub(crate) mod constants {
    /// How often a read of every listed file starts over when files were replaced meanwhile.
    pub(crate) const MAX_LISTING_ATTEMPTS: usize = 3;
}

pub trait DecryptReadBackend: ReadBackend + Clone + 'static {
    /// Decrypts the given data.
    ///
    /// # Arguments
    ///
    /// * `data` - The data to decrypt.
    ///
    /// # Errors
    ///
    /// * If the data could not be decrypted.
    fn decrypt(&self, data: &[u8]) -> RusticResult<Vec<u8>>;

    /// Reads the given file.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the file could not be read.
    fn read_encrypted_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes>;

    /// Reads the given file from partial data.
    ///
    /// # Arguments
    ///
    /// * `data` - The partial data to decrypt.
    /// * `uncompressed_length` - The length of the uncompressed data.
    ///
    /// # Errors
    ///
    /// * If the data could not be decoded.
    /// * If the length of the uncompressed data does not match the given length.
    fn read_encrypted_from_partial(
        &self,
        data: &[u8],
        uncompressed_length: Option<NonZeroU32>,
    ) -> RusticResult<Bytes> {
        let mut data = self.decrypt(data)?;
        if let Some(length) = uncompressed_length {
            data = decode_all(&*data).map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Internal,
                    "Failed to decode zstd compressed data. The data may be corrupted.",
                    err,
                )
            })?;

            if data.len() != length.get() as usize {
                return Err(RusticError::new(
                    ErrorKind::Internal,
                    "Length of uncompressed data `{actual_length}` does not match the given length `{expected_length}`.",
                )
                .attach_context("expected_length", length.get().to_string())
                .attach_context("actual_length", data.len().to_string())
                .ask_report());
            }
        }
        Ok(data.into())
    }

    /// Reads the given file with the given offset and length.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    /// * `cacheable` - Whether the file should be cached.
    /// * `offset` - The offset to read from.
    /// * `length` - The length to read.
    /// * `uncompressed_length` - The length of the uncompressed data.
    ///
    /// # Errors
    ///
    /// * If the file could not be read.
    fn read_encrypted_partial(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        location: BlobLocation,
    ) -> RusticResult<Bytes> {
        self.read_encrypted_from_partial(
            &self.read_partial(tpe, id, cacheable, location.offset, location.length)?,
            location.uncompressed_length,
        )
        .map_err(|err| {
            RusticError::with_source(
                ErrorKind::Cryptography,
                "error processing {tpe}:{id} at {location}",
                err,
            )
            .attach_context("tpe", tpe.to_string())
            .attach_context("id", id.to_string())
            .attach_context("location", format!("{location:?}"))
        })
    }

    /// Gets the given file.
    ///
    /// # Arguments
    ///
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the file could not be read.
    fn get_file<F: RepoFile>(&self, id: &F::Id) -> RusticResult<F> {
        let data = if F::ENCRYPTED {
            self.read_encrypted_full(F::TYPE, id)?
        } else {
            self.read_full(F::TYPE, id)?
        };
        let deserialized = serde_json::from_slice(&data).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Failed to deserialize file from JSON.",
                err,
            )
        })?;

        Ok(deserialized)
    }

    /// Streams all files.
    ///
    /// Note: The result comes in arbitrary order!
    ///
    /// # Arguments
    ///
    /// * `p` - The progress bar.
    ///
    /// # Errors
    ///
    /// If the files could not be read.
    fn stream_all<F: RepoFile>(&self, p: &Progress) -> StreamResult<F::Id, F> {
        let list = self.list(F::TYPE)?;
        let list: Vec<_> = list.into_iter().map(F::Id::from).collect();
        self.stream_list(list, p)
    }

    /// Streams a list of files.
    ///
    /// Note: The result comes in arbitrary order!
    ///
    /// # Arguments
    ///
    /// * `list` - The list of files to stream.
    /// * `p` - The progress bar.
    ///
    /// # Errors
    ///
    /// If the files could not be read.
    fn stream_list<F: RepoFile>(&self, list: Vec<F::Id>, p: &Progress) -> StreamResult<F::Id, F> {
        self.stream_read(list, p, |id, file: RusticResult<F>| {
            file.map(|file| (id, file))
        })
    }

    /// Reads a list of files and streams what `item` makes of each file's id and read.
    ///
    /// Note: The result comes in arbitrary order!
    ///
    /// # Arguments
    ///
    /// * `list` - The list of files to read.
    /// * `p` - The progress bar.
    /// * `item` - What makes the streamed item of an id and its read.
    ///
    /// # Errors
    ///
    /// If the reads could not be started.
    fn stream_read<F: RepoFile, R: Send + 'static>(
        &self,
        list: Vec<F::Id>,
        p: &Progress,
        item: fn(F::Id, RusticResult<F>) -> R,
    ) -> RusticResult<Receiver<R>> {
        p.set_length(list.len());
        // we use a zero-capacity channel; the loading is typically the bottleneck, not the processing.
        let (tx, rx) = bounded(0);
        let be = self.clone();
        let p = p.clone();

        spawn(move || {
            _ = list.into_par_iter().try_for_each(|id| {
                let file = be.get_file::<F>(&id);
                p.inc(1);
                tx.send(item(id, file)).ok() // abort as soon as possible if sending fails, i.e. if the receiver is dropped
            });
        });
        Ok(rx)
    }

    /// Lists the files of a type after a listed file failed to read, or returns `None` if the
    /// listing cannot tell a removed file from a repository that is not there.
    ///
    /// A missing folder lists as empty, so a repository whose volume was unmounted or whose
    /// folder is gone from its server lists as one without files. Its config is then missing
    /// too, which no client removes.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files to list.
    fn list_after_failure(&self, tpe: FileType) -> Option<Vec<Id>> {
        let list = || -> RusticResult<_> {
            let files = self.list(tpe)?;
            // after the files, so it speaks for the repository they were listed in
            Ok((files, !self.list(FileType::Config)?.is_empty()))
        };
        match list() {
            Ok((files, true)) => Some(files),
            Ok((_, false)) => {
                warn!("the repository's config is gone, so the repository is not there");
                None
            }
            Err(err) => {
                warn!(
                    "listing the {tpe} files after a failed read fails: {}",
                    err.display_log()
                );
                None
            }
        }
    }

    /// Reads the files of `list` and hands each to `add`, passing over the files another client
    /// removed since they were listed.
    ///
    /// The first file that fails to read and is still listed ends the read, so a backend that
    /// does not answer is not asked for every other file.
    ///
    /// # Arguments
    ///
    /// * `list` - The list of files to read.
    /// * `p` - The progress bar.
    /// * `add` - What takes each file read.
    ///
    /// # Errors
    ///
    /// * If a file could not be read and is still listed, or the repository is not there.
    /// * If `add` fails.
    ///
    /// # Returns
    ///
    /// The first error of a file that was removed, or `None` if every file was read.
    fn read_present<F: RepoFile>(
        &self,
        list: Vec<F::Id>,
        p: &Progress,
        mut add: impl FnMut(F::Id, F) -> RusticResult<()>,
    ) -> RusticResult<Option<Box<RusticError>>> {
        let mut removed = None;
        let mut listed: Option<BTreeSet<Id>> = None;
        for (id, file) in self.stream_read(list, p, |id, file: RusticResult<F>| (id, file))? {
            match file {
                Ok(file) => add(id, file)?,
                Err(err) => {
                    // the listing taken after an earlier failure may already lack this file
                    if listed.as_ref().is_none_or(|listed| listed.contains(&*id)) {
                        match self.list_after_failure(F::TYPE) {
                            Some(now) if !now.contains(&*id) => {
                                listed = Some(now.into_iter().collect());
                            }
                            _ => return Err(err),
                        }
                    }
                    removed = removed.or(Some(err));
                }
            }
        }
        Ok(removed)
    }

    /// Reads every file of a type but those `known`, and lists again when another client
    /// removed a listed file before it was read.
    ///
    /// A snapshot file removed meanwhile was forgotten, or was rewritten: a client that changes
    /// a snapshot saves the new file and then removes the old one. The new file may be missing
    /// from the first listing, so leaving out the removed one would lose the snapshot. The files
    /// already read are kept, and only those new in the second listing are read.
    ///
    /// Note: The files come in arbitrary order!
    ///
    /// # Arguments
    ///
    /// * `p` - The progress bar.
    /// * `known` - Whether a file need not be read.
    ///
    /// # Errors
    ///
    /// * If the files could not be listed.
    /// * If a listed file could not be read, the repository is not there, or files were removed
    ///   in each of [`constants::MAX_LISTING_ATTEMPTS`] attempts.
    ///
    /// # Returns
    ///
    /// The last listing, and the files of it that were read.
    #[allow(clippy::type_complexity)]
    fn read_all_but<F: RepoFile>(
        &self,
        p: &Progress,
        known: impl Fn(&Id) -> bool,
    ) -> RusticResult<(Vec<Id>, Vec<(F::Id, F)>)> {
        let mut files = BTreeMap::new();
        let mut list = self.list(F::TYPE)?;
        let mut attempt = 1;
        loop {
            let missing = list
                .iter()
                .filter(|id| !known(id) && !files.contains_key(*id))
                .map(|id| F::Id::from(*id))
                .collect();
            let removed = self.read_present::<F>(missing, p, |id, file| {
                _ = files.insert(*id, (id, file));
                Ok(())
            })?;
            let Some(err) = removed else {
                let files = list.iter().filter_map(|id| files.remove(id)).collect();
                return Ok((list, files));
            };
            if attempt == constants::MAX_LISTING_ATTEMPTS {
                return Err(err);
            }
            warn!(
                "{} files were removed while they were read, listing them again: {}",
                F::TYPE,
                err.display_log()
            );
            let Some(now) = self.list_after_failure(F::TYPE) else {
                return Err(err);
            };
            list = now;
            attempt += 1;
        }
    }

    /// Reads every file of one listing of a file type, as `stream_all` does, into a state that
    /// `init` starts and `add` extends with each file.
    ///
    /// Another client replaces files while they are read: prune and repair index write new
    /// index files and then remove those they replace. A listed file that fails to read and is
    /// no longer listed afterwards was replaced, so the files read are no longer one consistent
    /// set: the read starts over from a new listing and a new state, at most
    /// [`constants::MAX_LISTING_ATTEMPTS`] times. Any other failure is returned.
    ///
    /// # Arguments
    ///
    /// * `p` - The progress bar.
    /// * `init` - What starts the state of a read.
    /// * `add` - What adds a file to the state.
    ///
    /// # Errors
    ///
    /// * If the files could not be listed.
    /// * If a file that is still listed could not be read, the repository is not there, or files
    ///   kept being replaced.
    /// * If `add` fails.
    fn read_all_listed<F: RepoFile, T>(
        &self,
        p: &Progress,
        mut init: impl FnMut() -> T,
        mut add: impl FnMut(&mut T, F::Id, F) -> RusticResult<()>,
    ) -> RusticResult<T> {
        let mut list = self.list(F::TYPE)?;
        let mut attempt = 1;
        loop {
            let mut state = init();
            let ids = list.iter().map(|id| F::Id::from(*id)).collect();
            let Some(err) = self.read_present::<F>(ids, p, |id, file| add(&mut state, id, file))?
            else {
                return Ok(state);
            };
            if attempt == constants::MAX_LISTING_ATTEMPTS {
                return Err(err);
            }
            warn!(
                "{} files were replaced while they were read, reading them again: {}",
                F::TYPE,
                err.display_log()
            );
            let Some(now) = self.list_after_failure(F::TYPE) else {
                return Err(err);
            };
            list = now;
            attempt += 1;
        }
    }
}

pub trait DecryptWriteBackend: WriteBackend + Clone + 'static {
    /// The type of the key.
    type Key: CryptoKey;

    /// Gets the key.
    fn key(&self) -> &Self::Key;

    /// Writes the given data to the backend and returns the id of the data.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `data` - The data to write.
    ///
    /// # Errors
    ///
    /// * If the data could not be written.
    ///
    /// # Returns
    ///
    /// The hash of the written data.
    fn hash_write_full(&self, tpe: FileType, data: &[u8]) -> RusticResult<Id>;

    /// Process some blob data.
    /// This compresses and encrypts the data as requested
    ///
    /// # Returns
    ///
    /// The processed data, the original data length and when compression is used, the uncomressed length
    fn process_data(&self, data: &[u8]) -> RusticResult<(Vec<u8>, u32, Option<NonZeroU32>)>;

    /// Writes the given data to the backend without compression and returns the id of the data.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `data` - The data to write.
    ///
    /// # Errors
    ///
    /// * If the data could not be written.
    ///
    /// # Returns
    ///
    /// The hash of the written data.
    fn hash_write_full_uncompressed(&self, tpe: FileType, data: &[u8]) -> RusticResult<Id> {
        let data = self.key().encrypt_data(data)?;
        let id = hash(&data);
        self.write_bytes(tpe, &id, false, data.into())?;
        Ok(id)
    }
    /// Saves the given file.
    ///
    /// # Arguments
    ///
    /// * `file` - The file to save.
    ///
    /// # Errors
    ///
    /// * If the file could not be serialized to json.
    ///
    /// # Returns
    ///
    /// The id of the file.
    fn save_file<F: RepoFile>(&self, file: &F) -> RusticResult<Id> {
        let data = serde_json::to_vec(file).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Failed to serialize file to JSON.",
                err,
            )
            .ask_report()
        })?;

        if F::ENCRYPTED {
            self.hash_write_full(F::TYPE, &data)
        } else {
            let id = hash(&data);

            self.write_bytes(F::TYPE, &id, false, data.into())?;
            Ok(id)
        }
    }

    /// Saves the given file uncompressed.
    ///
    /// # Arguments
    ///
    /// * `file` - The file to save.
    ///
    /// # Errors
    ///
    /// * If the file could not be serialized to json.
    ///
    /// # Returns
    ///
    /// The id of the file.
    fn save_file_uncompressed<F: RepoFile>(&self, file: &F) -> RusticResult<Id> {
        let data = serde_json::to_vec(file).map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Failed to serialize file to JSON.",
                err,
            )
            .ask_report()
        })?;

        self.hash_write_full_uncompressed(F::TYPE, &data)
    }

    /// Saves the given list of files.
    ///
    /// # Arguments
    ///
    /// * `list` - The list of files to save.
    /// * `p` - The progress bar.
    ///
    /// # Errors
    ///
    /// * If the file could not be serialized to json.
    fn save_list<'a, F: RepoFile, I: ExactSizeIterator<Item = &'a F> + Send>(
        &self,
        list: I,
        p: Progress,
    ) -> RusticResult<()> {
        p.set_length(list.len());
        list.par_bridge().try_for_each(|file| -> RusticResult<_> {
            _ = self.save_file(file)?;
            p.inc(1);
            Ok(())
        })?;
        p.finish();
        Ok(())
    }

    /// Deletes the given list of files.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the files.
    /// * `cacheable` - Whether the files should be cached.
    /// * `list` - The list of files to delete.
    /// * `p` - The progress bar.
    fn delete_list<'a, ID: RepoId, I: ExactSizeIterator<Item = &'a ID> + Send>(
        &self,
        cacheable: bool,
        list: I,
        p: Progress,
    ) -> RusticResult<()> {
        p.set_length(list.len());
        list.par_bridge().try_for_each(|id| -> RusticResult<_> {
            self.remove(ID::TYPE, id, cacheable)?;
            p.inc(1);
            Ok(())
        })?;

        p.finish();
        Ok(())
    }

    /// Sets the compression level to use for zstd.
    ///
    /// # Arguments
    ///
    /// * `zstd` - The compression level to use for zstd. TODO: What happens if this is None? What are defaults?
    fn set_zstd(&mut self, zstd: Option<i32>);
    fn set_extra_verify(&mut self, extra_check: bool);
}

/// A backend that can decrypt data.
///
/// # Type Parameters
///
/// * `C` - The type of the key to decrypt the backend with.
#[derive(Debug, Clone)]
pub struct DecryptBackend<C: CryptoKey> {
    /// The backend to decrypt.
    be: Arc<dyn WriteBackend>,
    /// The key to decrypt the backend with.
    key: C,
    /// The compression level to use for zstd.
    zstd: Option<i32>,
    /// Whether to do an extra verification by decompressing and decrypting the data
    extra_verify: bool,
}

impl<C: CryptoKey> DecryptBackend<C> {
    /// Creates a new decrypt backend.
    ///
    /// # Type Parameters
    ///
    /// * `C` - The type of the key to decrypt the backend with.
    ///
    /// # Arguments
    ///
    /// * `be` - The backend to decrypt.
    /// * `key` - The key to decrypt the backend with.
    ///
    /// # Returns
    ///
    /// The new decrypt backend.
    pub fn new(be: Arc<dyn WriteBackend>, key: C) -> Self {
        Self {
            be,
            key,
            // zstd and extra_verify are directly set, where needed.
            zstd: None,
            extra_verify: false,
        }
    }

    /// Decrypt and potentially decompress an already read repository file
    fn decrypt_file(&self, data: &[u8]) -> RusticResult<Vec<u8>> {
        let decrypted = self.decrypt(data)?;
        Ok(match decrypted.first() {
            Some(b'{' | b'[') => decrypted, // not compressed
            Some(2) => decode_all(&decrypted[1..]).map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Internal,
                    "Failed to decode zstd compressed data. The data may be corrupted.",
                    err,
                )
            })?, // 2 indicates compressed data following
            _ => {
                return Err(RusticError::new(
                    ErrorKind::Unsupported,
                    "Decryption not supported. The data is not in a supported format.",
                ))?;
            }
        })
    }

    /// encrypt and potentially compress a repository file
    fn encrypt_file(&self, data: &[u8]) -> RusticResult<Vec<u8>> {
        let data_encrypted = match self.zstd {
            Some(level) => {
                let mut out = vec![2_u8];
                copy_encode(data, &mut out, level).map_err(|err| {
                    RusticError::with_source(
                        ErrorKind::Internal,
                        "Compressing and appending data failed. The data may be corrupted.",
                        err,
                    )
                    .attach_context("compression_level", level.to_string())
                })?;

                self.key().encrypt_data(&out)?
            }
            None => self.key().encrypt_data(data)?,
        };
        Ok(data_encrypted)
    }

    fn very_file(&self, data_encrypted: &[u8], data: &[u8]) -> RusticResult<()> {
        if self.extra_verify {
            let check_data = self.decrypt_file(data_encrypted)?;
            if data != check_data {
                return Err(
                    RusticError::new(
                        ErrorKind::Verification,
                        "Verification failed: After decrypting and decompressing the data changed! The data may be corrupted.\nPlease check the backend for corruption and try again. You can also try to run `rustic check --read-data` to check for corruption. This may take a long time.",
                    ).attach_error_code("C003")
                );
            }
        }
        Ok(())
    }

    /// encrypt and potentially compress some data
    fn encrypt_data(&self, data: &[u8]) -> RusticResult<(Vec<u8>, u32, Option<NonZeroU32>)> {
        let data_len: u32 = data.len().try_into().map_err(|err| {
            RusticError::with_source(
                ErrorKind::Internal,
                "Failed to convert data length `{length}` to u32.",
                err,
            )
            .attach_context("length", data.len().to_string())
            .ask_report()
        })?;

        let (data_encrypted, uncompressed_length) = match self.zstd {
            None => (self.key.encrypt_data(data)?, None),
            // compress if requested
            Some(level) => (
                self.key
                    .encrypt_data(&encode_all(data, level).map_err(|err| {
                        RusticError::with_source(
                            ErrorKind::Internal,
                            "Failed to encode zstd compressed data. The data may be corrupted.",
                            err,
                        )
                        .attach_context("compression_level", level.to_string())
                    })?)?,
                NonZeroU32::new(data_len),
            ),
        };
        Ok((data_encrypted, data_len, uncompressed_length))
    }

    fn very_data(
        &self,
        data_encrypted: &[u8],
        uncompressed_length: Option<NonZeroU32>,
        data: &[u8],
    ) -> RusticResult<()> {
        if self.extra_verify {
            let data_check =
                self.read_encrypted_from_partial(data_encrypted, uncompressed_length)?;

            if data != data_check {
                return Err(
                    RusticError::new(
                        ErrorKind::Verification,
                        "Verification failed: After decrypting and decompressing the data changed! The data may be corrupted.\nPlease check the backend for corruption and try again. You can also try to run `rustic check --read-data` to check for corruption. This may take a long time.",
                    ).attach_error_code("C003")
                );
            }
        }

        Ok(())
    }
}

impl<C: CryptoKey> DecryptWriteBackend for DecryptBackend<C> {
    /// The type of the key.
    type Key = C;

    /// Gets the key.
    fn key(&self) -> &Self::Key {
        &self.key
    }

    /// Writes the given data to the backend and returns the id of the data.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `data` - The data to write.
    ///
    /// # Errors
    ///
    /// * If the data could not be encoded.
    ///
    /// # Returns
    ///
    /// The id of the data.
    fn hash_write_full(&self, tpe: FileType, data: &[u8]) -> RusticResult<Id> {
        let data_encrypted = self.encrypt_file(data)?;

        self.very_file(&data_encrypted, data)?;

        let id = hash(&data_encrypted);

        self.write_bytes(tpe, &id, false, data_encrypted.into())?;
        Ok(id)
    }

    fn process_data(&self, data: &[u8]) -> RusticResult<(Vec<u8>, u32, Option<NonZeroU32>)> {
        let (data_encrypted, data_len, uncompressed_length) = self.encrypt_data(data)?;

        self.very_data(&data_encrypted, uncompressed_length, data)?;

        Ok((data_encrypted, data_len, uncompressed_length))
    }

    /// Sets the compression level to use for zstd.
    ///
    /// # Arguments
    ///
    /// * `zstd` - The compression level to use for zstd.
    fn set_zstd(&mut self, zstd: Option<i32>) {
        self.zstd = zstd;
    }

    /// Sets `extra_check`, i.e. whether to do an extra check after compressing/encrypting
    ///
    /// # Arguments
    ///
    /// * `extra_echeck` - The compression level to use for zstd.
    fn set_extra_verify(&mut self, extra_verify: bool) {
        self.extra_verify = extra_verify;
    }
}

impl<C: CryptoKey> DecryptReadBackend for DecryptBackend<C> {
    /// Decrypts the given data.
    ///
    /// # Arguments
    ///
    /// * `data` - The data to decrypt.
    ///
    /// # Returns
    ///
    /// A vector containing the decrypted data.
    fn decrypt(&self, data: &[u8]) -> RusticResult<Vec<u8>> {
        self.key.decrypt_data(data)
    }

    /// Reads encrypted data from the backend.
    ///
    /// # Arguments
    ///
    /// * `tpe` - The type of the file.
    /// * `id` - The id of the file.
    ///
    /// # Errors
    ///
    /// * If the backend does not support decryption.
    /// * If the data could not be decoded.
    fn read_encrypted_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        let data = self.read_full(tpe, id)?;
        verify_file_id(tpe, id, &data)?;
        self.decrypt_file(&data)
            .map_err(|err| {
                RusticError::with_source(
                    ErrorKind::Cryptography,
                    "error processing {tpe}:{id}",
                    err,
                )
                .attach_context("tpe", tpe.to_string())
                .attach_context("id", id.to_string())
            })
            .map(Into::into)
    }
}

impl<C: CryptoKey> ReadBackend for DecryptBackend<C> {
    fn location(&self) -> String {
        self.be.location()
    }

    fn list(&self, tpe: FileType) -> RusticResult<Vec<Id>> {
        self.be.list(tpe)
    }

    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        self.be.list_with_size(tpe)
    }

    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        self.be.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        let data = self.be.read_partial(tpe, id, cacheable, offset, length)?;
        // An HTTP server answers a range reaching past the end of a file with the bytes it has.
        // What reads a blob or a header slices by the length asked for, so any other is an error.
        if data.len() != length as usize {
            return Err(RusticError::new(
                ErrorKind::Backend,
                "Failed to read the exact length `{length}` of the {tpe} file `{id}` at offset {offset}, got {actual} bytes. The file may be truncated.",
            )
            .attach_context("length", length.to_string())
            .attach_context("tpe", tpe.to_string())
            .attach_context("id", id.to_string())
            .attach_context("offset", offset.to_string())
            .attach_context("actual", data.len().to_string()));
        }
        Ok(data)
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        // Delegate to the underlying backend
        self.be.warmup_path(tpe, id)
    }

    fn needs_warm_up(&self) -> bool {
        // Delegate to the underlying backend
        self.be.needs_warm_up()
    }
}

impl<C: CryptoKey> WriteBackend for DecryptBackend<C> {
    fn create(&self) -> RusticResult<()> {
        self.be.create()
    }

    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        self.be.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(&self, tpe: FileType, id: &Id, cacheable: bool) -> RusticResult<()> {
        self.be.remove(tpe, id, cacheable)
    }
}

#[cfg(test)]
mod tests {
    use crate::{backend::MockBackend, crypto::aespoly1305::Key};
    use anyhow::Result;

    use super::*;

    fn init() -> (DecryptBackend<Key>, &'static [u8]) {
        let be = Arc::new(MockBackend::new());
        let key = Key::new();
        let mut be = DecryptBackend::new(be, key);
        be.set_zstd(Some(0));
        let data = b"{test}"; // Note we use braces as this should be detected as valid json
        (be, data)
    }

    #[test]
    fn verify_encrypt_file_ok() -> Result<()> {
        let (mut be, data) = init();
        be.set_extra_verify(true);
        let data_encrypted = be.encrypt_file(data)?;
        be.very_file(&data_encrypted, data)?;
        Ok(())
    }

    #[test]
    fn verify_encrypt_file_no_test() -> Result<()> {
        let (be, data) = init();
        let mut data_encrypted = be.encrypt_file(data)?;
        // modify some data
        data_encrypted[5] = !data_encrypted[5];
        // won't be detected
        be.very_file(&data_encrypted, data)?;
        Ok(())
    }

    #[test]
    fn verify_encrypt_file_nok() -> Result<()> {
        let (mut be, data) = init();
        be.set_extra_verify(true);
        let mut data_encrypted = be.encrypt_file(data)?;
        // modify some data
        data_encrypted[5] = !data_encrypted[5];
        // will be detected
        assert!(be.very_file(&data_encrypted, data).is_err());
        Ok(())
    }

    #[test]
    fn verify_encrypt_data_ok() -> Result<()> {
        let (mut be, data) = init();
        be.set_extra_verify(true);
        let (data_encrypted, _, ul) = be.encrypt_data(data)?;
        be.very_data(&data_encrypted, ul, data)?;
        Ok(())
    }

    #[test]
    fn verify_encrypt_data_no_test() -> Result<()> {
        let (be, data) = init();
        let (mut data_encrypted, _, ul) = be.encrypt_data(data)?;
        // modify some data
        data_encrypted[0] = !data_encrypted[0];
        // won't be detected
        be.very_data(&data_encrypted, ul, data)?;
        Ok(())
    }

    #[test]
    fn verify_encrypt_data_nok() -> Result<()> {
        let (mut be, data) = init();
        be.set_extra_verify(true);
        let (mut data_encrypted, _, ul) = be.encrypt_data(data)?;
        // modify some data
        data_encrypted[5] = !data_encrypted[5];
        // will be detected
        assert!(be.very_data(&data_encrypted, ul, data).is_err());
        Ok(())
    }

    /// A backend that serves `stored` for every file it is asked for.
    fn serving(stored: &Bytes, key: Key) -> DecryptBackend<Key> {
        let stored = stored.clone();
        let mut back = MockBackend::new();
        let _ = back
            .expect_read_full()
            .returning(move |_, _| Ok(stored.clone()));
        DecryptBackend::new(Arc::new(back), key)
    }

    #[test]
    fn read_encrypted_full_accepts_a_file_under_its_own_id() -> Result<()> {
        let key = Key::new();
        let stored = Bytes::from(key.encrypt_data(b"{\"a\":1}")?);
        let be = serving(&stored, key);
        let data = be.read_encrypted_full(FileType::Snapshot, &hash(&stored))?;
        assert_eq!(&data[..], b"{\"a\":1}");
        Ok(())
    }

    #[test]
    fn read_encrypted_full_refuses_a_file_under_another_id() -> Result<()> {
        let key = Key::new();
        let stored = Bytes::from(key.encrypt_data(b"{\"a\":1}")?);
        let be = serving(&stored, key);
        let other = hash(b"another file");
        for tpe in [FileType::Snapshot, FileType::Index] {
            let err = be.read_encrypted_full(tpe, &other).unwrap_err();
            assert!(err.is_code("C004"), "{err}");
        }
        Ok(())
    }

    #[test]
    fn read_encrypted_full_reads_the_config_under_its_fixed_id() -> Result<()> {
        let key = Key::new();
        let stored = Bytes::from(key.encrypt_data(b"{\"a\":1}")?);
        let be = serving(&stored, key);
        let data = be.read_encrypted_full(FileType::Config, &Id::default())?;
        assert_eq!(&data[..], b"{\"a\":1}");
        Ok(())
    }
}
