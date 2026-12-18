//! Setting up the threads `rustic_core` starts.
//!
//! An application can set up the threads of a rayon pool with
//! `ThreadPoolBuilder::start_handler`, and will be able to set up every
//! thread `std` starts once `std::thread::add_spawn_hook` is stable. Until
//! then, [`set_thread_setup_hook`] offers the same for the threads
//! `rustic_core` starts itself: the hook runs on the thread that starts
//! them, and the [`ThreadSetup`] it returns runs on each of them before
//! its work.
//!
//! This reaches:
//! - every thread started with `std::thread::spawn` or a `std::thread`
//!   scope (packers, pack writers, tree loaders, a backup's size scan,
//!   warm-up progress readers), as its first work;
//! - the thread pools `rustic_core` builds (restore, warm-up), through
//!   their `start_handler`;
//! - every thread `pariter` starts in a pipeline, through
//!   [`SetUpIteratorExt`]: a readahead thread before it pulls its first
//!   item, a parallel worker before it handles its first.
//!
//! `clippy.toml` disallows the other ways `std`, rayon and `pariter` start
//! threads in this crate. The rayon pool a command runs in is the caller's
//! to configure. `rustic_backend`'s threads are not set up: the runtimes
//! its backends share across commands, and the thread serving an rclone
//! backend.

use std::{
    sync::{Arc, PoisonError, RwLock},
    thread::{JoinHandle, Scope, ScopedJoinHandle},
};

use pariter::{IteratorExt, ParallelMap, Readahead};
#[allow(clippy::disallowed_types)]
use rayon::ThreadPoolBuilder;

/// What runs first on a thread `rustic_core` starts.
pub type ThreadSetup = Arc<dyn Fn() + Send + Sync>;

/// The hook [`set_thread_setup_hook`] sets.
type Hook = Arc<dyn Fn() -> Option<ThreadSetup> + Send + Sync>;

/// The hook, if one is set.
static HOOK: RwLock<Option<Hook>> = RwLock::new(None);

/// Sets the hook that sets up the threads `rustic_core` starts, replacing
/// the one set before.
///
/// `rustic_core` calls `hook` on the thread that is about to start threads
/// for a command, and runs the [`ThreadSetup`] it returns first on each of
/// them; `None` starts them as without a hook. Threads started before the
/// hook is set keep running as they were. To remove a hook, set one that
/// returns `None`.
///
/// A setup that panics panics the thread it runs on, as its work would,
/// except on a thread of a pool `rustic_core` builds, where rayon would
/// abort the process: there the panic is caught and the thread runs without
/// the setup.
///
/// # Example
///
/// Carry a thread-local value from the thread that runs a command to the
/// threads `rustic_core` starts for it:
///
/// ```
/// use std::{cell::Cell, sync::Arc};
///
/// thread_local! { static TAG: Cell<Option<u32>> = const { Cell::new(None) }; }
///
/// rustic_core::set_thread_setup_hook(|| {
///     let tag = TAG.get()?;
///     Some(Arc::new(move || TAG.set(Some(tag))))
/// });
/// ```
pub fn set_thread_setup_hook(hook: impl Fn() -> Option<ThreadSetup> + Send + Sync + 'static) {
    let replaced = HOOK
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(Arc::new(hook));
    // dropped outside the lock, so that what the old hook holds may set one
    drop(replaced);
}

/// The setup for threads started from this thread: what the hook returns
/// here, or none without a hook.
pub(crate) fn thread_setup() -> Option<ThreadSetup> {
    // called outside the lock, so that a hook may set another
    let hook = HOOK.read().unwrap_or_else(PoisonError::into_inner).clone();
    hook.and_then(|hook| hook())
}

/// Runs `setup`, if any.
fn run(setup: Option<&ThreadSetup>) {
    if let Some(setup) = setup {
        setup();
    }
}

/// `std::thread::spawn`, running `setup` first on the new thread.
pub(crate) fn spawn<F, T>(setup: Option<ThreadSetup>, f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    #[allow(clippy::disallowed_methods)]
    std::thread::spawn(move || {
        run(setup.as_ref());
        f()
    })
}

/// `Scope::spawn`, running `setup` first on the new thread.
pub(crate) fn spawn_scoped<'scope, F, T>(
    scope: &'scope Scope<'scope, '_>,
    setup: Option<ThreadSetup>,
    f: F,
) -> ScopedJoinHandle<'scope, T>
where
    F: FnOnce() -> T + Send + 'scope,
    T: Send + 'scope,
{
    #[allow(clippy::disallowed_methods)]
    scope.spawn(move || {
        run(setup.as_ref());
        f()
    })
}

/// A thread pool builder whose threads run `setup` first.
///
/// rayon aborts the process when a start handler panics, so a panicking
/// setup is caught here, and the thread runs without it.
#[allow(clippy::disallowed_types)]
pub(crate) fn pool_builder(setup: Option<ThreadSetup>) -> ThreadPoolBuilder {
    let builder = ThreadPoolBuilder::new();
    match setup {
        Some(setup) => builder.start_handler(move |_| {
            // the panic hook has reported it already
            _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| setup()));
        }),
        None => builder,
    }
}

/// Runs `setup` before the first item it pulls from `inner`: on the
/// thread that first calls `next`.
pub(crate) struct SetUpFirst<I> {
    inner: I,
    setup: Option<ThreadSetup>,
}

impl<I: std::fmt::Debug> std::fmt::Debug for SetUpFirst<I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetUpFirst")
            .field("inner", &self.inner)
            .field("setup_pending", &self.setup.is_some())
            .finish()
    }
}

impl<I: Iterator> Iterator for SetUpFirst<I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<I::Item> {
        run(self.setup.take().as_ref());
        self.inner.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

/// `pariter`'s scoped stages, each thread of which runs a setup before its
/// work. `clippy.toml` disallows calling `pariter` directly, so that no
/// stage starts threads without it.
pub(crate) trait SetUpIteratorExt: Iterator + Sized {
    /// `readahead_scoped`, whose thread runs `setup` before anything else:
    /// the first thing it does is pull from this iterator, which runs every
    /// stage before it up to the previous thread boundary.
    fn readahead_set_up<'env, 'scope>(
        self,
        scope: &'scope Scope<'scope, 'env>,
        setup: Option<&ThreadSetup>,
    ) -> Readahead<SetUpFirst<Self>>
    where
        Self: Send + 'env,
        Self::Item: Send + 'env,
    {
        let iter = SetUpFirst {
            inner: self,
            setup: setup.cloned(),
        };
        #[allow(clippy::disallowed_methods)]
        iter.readahead_scoped(scope)
    }

    /// `parallel_map_scoped`, each worker of which runs `setup` before its
    /// first item; until then it only waits for one. The thread that pulls
    /// from the returned iterator runs the stages before it.
    fn parallel_map_set_up<'env, 'scope, F, O>(
        self,
        scope: &'scope Scope<'scope, 'env>,
        setup: Option<&ThreadSetup>,
        f: F,
    ) -> ParallelMap<Self, O>
    where
        F: FnMut(Self::Item) -> O + Clone + Send + 'env,
        Self::Item: Send + 'env,
        O: Send + 'env,
    {
        let mut setup = setup.cloned();
        let mut f = f;
        #[allow(clippy::disallowed_methods)]
        self.parallel_map_scoped(scope, move |item| {
            // each worker calls a copy of its own, so this runs once on each
            run(setup.take().as_ref());
            f(item)
        })
    }
}

impl<I: Iterator> SetUpIteratorExt for I {}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread::{self, ThreadId},
    };

    use super::*;

    thread_local! { static TAG: Cell<Option<u32>> = const { Cell::new(None) }; }

    fn tagging(tag: u32) -> ThreadSetup {
        Arc::new(move || TAG.set(Some(tag)))
    }

    #[test]
    fn each_parallel_worker_runs_the_setup_once_before_its_first_item() {
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let setup: ThreadSetup = Arc::new(move || {
            _ = counted.fetch_add(1, Ordering::SeqCst);
            TAG.set(Some(7));
        });
        let workers = Mutex::new(Vec::<ThreadId>::new());

        let seen: Vec<Option<u32>> = thread::scope(|s| {
            (0..200)
                .parallel_map_set_up(s, Some(&setup), |_| {
                    workers.lock().unwrap().push(thread::current().id());
                    TAG.get()
                })
                .collect()
        });

        assert!(seen.iter().all(|tag| *tag == Some(7)));
        let mut workers = workers.into_inner().unwrap();
        workers.sort_unstable_by_key(|id| format!("{id:?}"));
        workers.dedup();
        assert_eq!(runs.load(Ordering::SeqCst), workers.len());
        assert_eq!(TAG.get(), None, "the calling thread is not set up");
    }

    #[test]
    fn a_readahead_thread_runs_the_setup_before_it_pulls_its_first_item() {
        // the source notes the tag of the thread pulling from it, which is
        // the readahead thread, before any stage of ours runs on it
        let pulled_on = Mutex::new(Vec::new());
        let seen: Vec<Option<u32>> = thread::scope(|s| {
            (0..16)
                .map(|_| {
                    pulled_on.lock().unwrap().push(TAG.get());
                    TAG.get()
                })
                .readahead_set_up(s, Some(&tagging(5)))
                .collect()
        });
        assert!(seen.iter().all(|tag| *tag == Some(5)));
        assert!(
            pulled_on
                .into_inner()
                .unwrap()
                .iter()
                .all(|tag| *tag == Some(5))
        );
        assert_eq!(TAG.get(), None, "the calling thread is not set up");
    }

    #[test]
    fn spawned_threads_and_pools_run_the_setup_first() {
        assert_eq!(
            spawn(Some(tagging(1)), || TAG.get()).join().unwrap(),
            Some(1)
        );
        let scoped = thread::scope(|s| {
            spawn_scoped(s, Some(tagging(2)), || TAG.get())
                .join()
                .unwrap()
        });
        assert_eq!(scoped, Some(2));
        let pool = pool_builder(Some(tagging(3)))
            .num_threads(2)
            .build()
            .unwrap();
        assert_eq!(pool.install(|| TAG.get()), Some(3));
        assert_eq!(TAG.get(), None, "the calling thread is not set up");
    }

    #[test]
    fn a_setup_that_panics_on_a_pool_thread_leaves_the_pool_working() {
        let panicking: ThreadSetup = Arc::new(|| panic!("setup fails"));
        let pool = pool_builder(Some(panicking))
            .num_threads(2)
            .build()
            .unwrap();
        assert_eq!(pool.install(|| 1 + 1), 2);
        let sum: u32 = pool.install(|| {
            use rayon::prelude::*;
            (0..100_u32).into_par_iter().sum()
        });
        assert_eq!(sum, 4950);
    }

    #[test]
    fn without_a_setup_threads_start_as_they_would() {
        assert_eq!(spawn(None, || TAG.get()).join().unwrap(), None);
        let pool = pool_builder(None).num_threads(1).build().unwrap();
        assert_eq!(pool.install(|| TAG.get()), None);
        let seen: Vec<_> = thread::scope(|s| {
            (0..8)
                .parallel_map_set_up(s, None, |_| TAG.get())
                .readahead_set_up(s, None)
                .collect()
        });
        assert!(seen.iter().all(Option::is_none));
    }
}
