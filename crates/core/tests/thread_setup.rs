//! The hook `set_thread_setup_hook` sets up the threads `rustic_core` starts.
//!
//! Its own test binary, since the hook is process-wide. The hook carries a
//! thread-local tag from the thread that runs a command to the threads
//! started for it, and a recording backend notes the tag on every call.

use std::{
    cell::Cell,
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    thread::{self, ThreadId},
};

use anyhow::Result;
use bytes::Bytes;
use tempfile::tempdir;

use rustic_core::{
    BackupOptions, BytesList, CheckOptions, ConfigOptions, Credentials, Excludes, FileType, Id,
    KeyOptions, LocalDestination, LocalSource, LocalSourceFilterOptions, LocalSourceSaveOptions,
    LsOptions, Progress, ProgressBars, ProgressType, ReadBackend, ReadSource, ReadSourceEntry,
    ReadSourceOpen, Repository, RepositoryBackends, RepositoryOptions, RestoreOptions,
    RusticProgress, RusticResult, ThreadSetup, WriteBackend,
    repofile::{MasterKey, SnapshotFile},
    set_thread_setup_hook,
};
use rustic_testing::backend::in_memory_backend::InMemoryBackend;

thread_local! { static TAG: Cell<Option<u32>> = const { Cell::new(None) }; }

/// The threads the setup ran on.
static SET_UP: Mutex<Vec<ThreadId>> = Mutex::new(Vec::new());

/// Names the threads of rayon's global pool, which the caller sets up
/// through rayon, so that the calls they make are told apart.
const GLOBAL_POOL: &str = "global rayon pool";

// builds the application's own pool, which `clippy.toml` keeps rustic_core
// from building
#[allow(clippy::disallowed_types)]
fn install_hook() {
    _ = rayon::ThreadPoolBuilder::new()
        .thread_name(|_| GLOBAL_POOL.to_string())
        .build_global();
    set_thread_setup_hook(|| {
        let tag = TAG.get()?;
        let setup: ThreadSetup = Arc::new(move || {
            SET_UP.lock().unwrap().push(thread::current().id());
            TAG.set(Some(tag));
        });
        Some(setup)
    });
}

/// An in-memory backend noting, for each read and write, its thread and
/// that thread's tag.
#[derive(Debug)]
struct Recording {
    inner: InMemoryBackend,
    calls: Mutex<Vec<(ThreadId, Option<u32>)>>,
}

impl Recording {
    fn note(&self) {
        note(&self.calls);
    }
}

impl ReadBackend for Recording {
    fn location(&self) -> String {
        self.inner.location()
    }

    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        self.inner.list_with_size(tpe)
    }

    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        self.note();
        self.inner.read_full(tpe, id)
    }

    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        self.note();
        self.inner.read_partial(tpe, id, cacheable, offset, length)
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        self.inner.warmup_path(tpe, id)
    }
}

impl WriteBackend for Recording {
    fn create(&self) -> RusticResult<()> {
        self.inner.create()
    }

    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        self.note();
        self.inner.write_bytes(tpe, id, cacheable, content)
    }

    fn remove(&self, tpe: FileType, id: &Id, cacheable: bool) -> RusticResult<()> {
        self.inner.remove(tpe, id, cacheable)
    }
}

/// The thread and its tag, for each backend call or source read.
type Calls = Arc<Mutex<Vec<(ThreadId, Option<u32>)>>>;

fn note(calls: &Mutex<Vec<(ThreadId, Option<u32>)>>) {
    let thread = thread::current();
    if thread.name() != Some(GLOBAL_POOL) {
        calls.lock().unwrap().push((thread.id(), TAG.get()));
    }
}

/// A local source noting each file open and read.
struct Noting {
    inner: LocalSource,
    calls: Calls,
}

struct NotingOpen<O> {
    inner: O,
    calls: Calls,
}

struct NotingReader<R> {
    inner: R,
    calls: Calls,
}

impl ReadSource for Noting {
    type Open = NotingOpen<<LocalSource as ReadSource>::Open>;
    type Iter = Box<dyn Iterator<Item = RusticResult<ReadSourceEntry<Self::Open>>> + Send>;

    fn size(&self) -> RusticResult<Option<u64>> {
        note(&self.calls);
        self.inner.size()
    }

    fn entries(&self) -> Self::Iter {
        let calls = self.calls.clone();
        Box::new(self.inner.entries().map(move |entry| {
            // each step of the walk, on the thread that drives it
            note(&calls);
            entry.map(|entry| ReadSourceEntry {
                path: entry.path,
                node: entry.node,
                open: entry.open.map(|inner| NotingOpen {
                    inner,
                    calls: calls.clone(),
                }),
            })
        }))
    }
}

impl<O: ReadSourceOpen> ReadSourceOpen for NotingOpen<O> {
    type Reader = NotingReader<O::Reader>;

    fn open(self) -> RusticResult<Self::Reader> {
        note(&self.calls);
        Ok(NotingReader {
            inner: self.inner.open()?,
            calls: self.calls,
        })
    }
}

impl<R: Read> Read for NotingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        note(&self.calls);
        self.inner.read(buf)
    }
}

/// A progress that is shown, so that a backup scans its source's size.
#[derive(Debug)]
struct Shown;

impl RusticProgress for Shown {
    fn is_hidden(&self) -> bool {
        false
    }
    fn set_length(&self, _len: u64) {}
    fn set_title(&self, _title: &str) {}
    fn inc(&self, _inc: u64) {}
    fn finish(&self) {}
}

impl ProgressBars for Shown {
    fn progress(&self, _progress_type: ProgressType, _prefix: &str) -> Progress {
        Progress::new(Self)
    }
}

/// Backs up eight files of 2 MiB each twice, the second time against the
/// first as its parent, then restores and dumps them, on the calling thread,
/// and returns the backend's calls and the source's opens and reads.
fn back_up_restore_and_dump() -> Result<Vec<(ThreadId, Option<u32>)>> {
    let backend = Arc::new(Recording {
        inner: InMemoryBackend::new(),
        calls: Mutex::new(Vec::new()),
    });
    let backends = RepositoryBackends::new(backend.clone(), None);
    // without a cache, so that every tree is read from the backend
    let options = RepositoryOptions::default().no_cache(true);
    let key = MasterKey::new();
    let credentials = Credentials::Masterkey(key);
    drop(Repository::new(&options, &backends)?.init(
        &credentials,
        &KeyOptions::default(),
        &ConfigOptions::default(),
    )?);
    // opened for each command, so that none finds trees in memory
    let open = || -> Result<_> {
        Ok(Repository::new_with_progress(&options, &backends, Shown)?.open(&credentials)?)
    };

    let source = tempdir()?;
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for file in 0..8 {
        let mut content = Vec::with_capacity(2 << 20);
        while content.len() < 2 << 20 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            content.extend_from_slice(&state.to_le_bytes());
        }
        // half of them in a folder, whose tree the second backup reads from
        // its parent on a started thread
        let folder = source.path().join(if file < 4 { "" } else { "folder" });
        fs::create_dir_all(&folder)?;
        fs::File::create(folder.join(format!("{file}")))?.write_all(&content)?;
    }

    let reads: Calls = Arc::default();
    let paths = [source.path().to_path_buf()];
    for _ in 0..2 {
        let noting = Noting {
            inner: LocalSource::new(
                LocalSourceSaveOptions::default(),
                &Excludes::default(),
                &LocalSourceFilterOptions::default(),
                &paths,
            )?,
            calls: reads.clone(),
        };
        // the second backup takes the first as its parent and reads its trees
        let _snapshot = open()?.to_indexed_ids()?.archive(
            &BackupOptions::default(),
            &noting,
            SnapshotFile::default(),
            &paths,
        )?;
    }
    // a check walks every snapshot's trees on its tree loaders
    _ = open()?.check(CheckOptions::default())?;
    let restored = |root: &Path, file: &str| {
        root.join(source.path().strip_prefix("/").unwrap())
            .join(file)
    };

    let repo = open()?.to_indexed()?;
    let node = repo.node_from_snapshot_path("latest", |_| true)?;
    let ls = repo.ls(&node, &LsOptions::default())?;
    let target = tempdir()?;
    let dest = LocalDestination::new(target.path().to_str().unwrap(), true, false)?;
    let plan = repo.prepare_restore(&RestoreOptions::default(), ls.clone(), &dest, false)?;
    repo.restore(plan, &RestoreOptions::default(), ls, &dest)?;
    assert_eq!(
        fs::read(restored(target.path(), "0"))?,
        fs::read(source.path().join("0"))?
    );

    let file = repo.node_from_snapshot_path(
        &format!("latest:{}", source.path().join("1").display()),
        |_| true,
    )?;
    let mut dumped = Vec::new();
    repo.dump(&file, &mut dumped)?;
    assert_eq!(dumped, fs::read(source.path().join("1"))?);

    let mut calls = backend.calls.lock().unwrap().clone();
    calls.extend(reads.lock().unwrap().iter().copied());
    Ok(calls)
}

#[test]
fn threads_started_for_a_command_run_the_setup_its_thread_returns() -> Result<()> {
    install_hook();
    TAG.set(Some(7));
    let me = thread::current().id();

    let calls = back_up_restore_and_dump()?;

    let elsewhere: Vec<_> = calls.iter().filter(|(thread, _)| *thread != me).collect();
    assert!(
        !elsewhere.is_empty(),
        "no backend call left the calling thread"
    );
    assert!(
        elsewhere.iter().all(|(_, tag)| *tag == Some(7)),
        "a call on a started thread ran without the setup: {elsewhere:?}"
    );
    let set_up: HashSet<_> = SET_UP.lock().unwrap().iter().copied().collect();
    assert!(!set_up.contains(&me), "the calling thread ran the setup");
    assert_eq!(TAG.get(), Some(7));
    Ok(())
}

#[test]
fn without_a_setup_threads_start_as_they_did() -> Result<()> {
    install_hook();
    // no tag on this thread, so the hook returns none

    let me = thread::current().id();

    let calls = back_up_restore_and_dump()?;

    assert!(
        calls.iter().any(|(thread, _)| *thread != me),
        "no backend call left the calling thread"
    );
    assert!(calls.iter().all(|(_, tag)| tag.is_none()));
    Ok(())
}
