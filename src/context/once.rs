use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};
use std::panic::{AssertUnwindSafe, Location};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared, WeakShared};

use super::Context;

/// Compute a value once per [context](Context).
/// Later calls from the same place get a clone of the first call's result.
/// A request is one context, and so is each
/// [`Application::scope`](crate::Application::scope).
///
/// ```no_run
/// # #[derive(Clone)] pub struct Plan;
/// # pub struct Billing;
/// # impl Billing { async fn plan(&self) -> Option<Plan> { None } }
/// /// The team's plan, fetched at most once per request.
/// pub async fn plan() -> laravel::Result<Option<Plan>> {
///     laravel::once(|| async { Ok(laravel::resolve::<Billing>().await?.plan().await) }).await
/// }
/// ```
///
/// Calls that run at the same time, such as Inertia props resolving
/// concurrently, share one computation. A call that stops waiting, such as
/// one that times out, leaves the computation running for the others. Once
/// every call has stopped waiting, the computation is dropped, and the next
/// call starts it again.
/// Return an `Arc` to avoid cloning large values.
///
/// The computation must be `Send` and own what it uses, since whichever
/// call is waiting for it drives it.
///
/// The closure can't capture variables, because captured variables
/// wouldn't be part of what identifies the result. The closure reads the
/// context through helpers like [`resolve`](crate::resolve). Pass anything
/// else as the key of [`once_for`]. A closure that captures variables fails
/// to build.
///
/// A value can't depend on itself. Computing it again from inside its own
/// closure waits forever.
///
/// # Panics
///
/// Panics outside of the application, such as in a task spawned without its
/// [`Context`], where there's nothing to remember the value for.
#[track_caller]
pub fn once<F, Fut, T>(compute: F) -> impl Future<Output = T>
where
    F: FnOnce() -> Fut + 'static,
    Fut: Future<Output = T> + Send + 'static,
    T: Clone + Send + Sync + 'static,
{
    const { assert_captures_nothing::<F>() };

    let caller = Location::caller();
    async move {
        let context = Context::expect_for("laravel::once()", caller);
        memoize(&context, TypeId::of::<F>(), hash(&()), compute).await
    }
}

/// Compute a value once per [context](Context) and key. Later calls from the same
/// place with an equal key get a clone of the first call's result.
///
/// ```no_run
/// # #[derive(Clone)] pub struct User;
/// # pub struct Users;
/// # impl Users { async fn find(&self, id: u64) -> Option<User> { None } }
/// pub async fn find_user(id: u64) -> laravel::Result<Option<User>> {
///     laravel::once_for(id, |id| async move { Ok(laravel::resolve::<Users>().await?.find(id).await) }).await
/// }
/// ```
///
/// The key is everything the value depends on besides the context. As
/// with [`once`], the closure can't capture variables:
///
/// ```compile_fail
/// # #[derive(Clone)] pub struct User;
/// # pub struct Users;
/// # impl Users { async fn find(&self, id: u64) -> Option<User> { None } }
/// pub async fn find_user(id: u64) -> laravel::Result<Option<User>> {
///     // Doesn't build: every `id` would get the first one's user...
///     laravel::once(move || async move { Ok(laravel::resolve::<Users>().await?.find(id).await) }).await
/// }
/// # fn main() { let _ = find_user(1); }
/// ```
///
/// # Panics
///
/// Panics outside of the application, as [`once`] does.
#[track_caller]
pub fn once_for<K, F, Fut, T>(key: K, compute: F) -> impl Future<Output = T>
where
    K: Hash,
    F: FnOnce(K) -> Fut + 'static,
    Fut: Future<Output = T> + Send + 'static,
    T: Clone + Send + Sync + 'static,
{
    const { assert_captures_nothing::<F>() };

    let caller = Location::caller();
    async move {
        let context = Context::expect_for("laravel::once_for()", caller);
        memoize(&context, TypeId::of::<F>(), hash(&key), || compute(key)).await
    }
}

const fn assert_captures_nothing<F>() {
    assert!(
        size_of::<F>() == 0,
        "the closure given to `laravel::once` or `laravel::once_for` captures variables, which would be \
         ignored when looking up its result: pass them as `once_for`'s key"
    );
}

async fn memoize<Fut, T>(context: &Context, site: TypeId, key: u128, compute: impl FnOnce() -> Fut) -> T
where
    Fut: Future<Output = T> + Send + 'static,
    T: Clone + Send + Sync + 'static,
{
    let computation = match context.memos().lookup((site, key), || {
        AssertUnwindSafe(compute())
            .catch_unwind()
            .map(|computed| computed.map_err(|panic| panic_message(&*panic)))
            .boxed()
            .shared()
    }) {
        Lookup::Done(value) => return T::clone(&value),
        Lookup::Computing(computation) => computation,
    };

    let computed = computation.clone().await;
    // Remember the value, or forget a computation that panicked so the next call computes it again...
    context
        .memos()
        .settle((site, key), &computation, computed.as_ref().ok().cloned());

    computed.unwrap_or_else(|message| std::panic::resume_unwind(Box::new(message.to_string())))
}

type Computation<T> = Shared<BoxFuture<'static, Result<T, Arc<str>>>>;

/// A remembered value, or the computation of one. The memos hold a computation only weakly:
/// the callers waiting for it own it. A caller that stops waiting leaves it to the others,
/// and once none is left it's dropped, rather than kept alive by a context it may hold.
enum Memo<T> {
    Computing(WeakShared<BoxFuture<'static, Result<T, Arc<str>>>>),
    Done(Arc<T>),
}

enum Lookup<T> {
    Computing(Computation<T>),
    Done(Arc<T>),
}

type MemoKey = (TypeId, u128);

#[derive(Default)]
pub struct Memos(Mutex<HashMap<MemoKey, Arc<dyn Any + Send + Sync>>>);

impl Memos {
    fn lookup<T: Send + Sync + 'static>(&self, key: MemoKey, start: impl FnOnce() -> Computation<T>) -> Lookup<T> {
        if let Some(found) = self.find(key) {
            return found;
        }

        // Start the computation outside the lock, since the closure is application code...
        let started = start();
        let memo = Memo::Computing(
            started
                .downgrade()
                .unwrap_or_else(|| unreachable!("a computation that hasn't been polled is pending")),
        );
        let (found, unused) = {
            let mut memos = self.lock();
            match memos.get(&key).and_then(current) {
                Some(found) => (found, Some(started)),
                None => {
                    memos.insert(key, Arc::new(memo));
                    (Lookup::Computing(started), None)
                }
            }
        };
        drop(unused);

        found
    }

    fn find<T: Send + Sync + 'static>(&self, key: MemoKey) -> Option<Lookup<T>> {
        self.lock().get(&key).and_then(current)
    }

    fn settle<T: Send + Sync + 'static>(&self, key: MemoKey, computation: &Computation<T>, value: Option<T>) {
        let mut value = value.map(Arc::new);
        let replaced = {
            let mut memos = self.lock();
            let is_current = matches!(
                memos.get(&key).and_then(current::<T>),
                Some(Lookup::Computing(found)) if found.ptr_eq(computation)
            );

            match value.take() {
                Some(value) if is_current => memos.insert(key, Arc::new(Memo::Done(value))),
                None if is_current => memos.remove(&key),
                unused => {
                    value = unused;
                    None
                }
            }
        };

        // Drop values after the lock, since dropping them runs application code...
        drop((replaced, value));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<MemoKey, Arc<dyn Any + Send + Sync>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The memo's value, or its computation while a caller still waits for it.
fn current<T: Send + Sync + 'static>(memo: &Arc<dyn Any + Send + Sync>) -> Option<Lookup<T>> {
    match memo.downcast_ref::<Memo<T>>() {
        Some(Memo::Done(value)) => Some(Lookup::Done(Arc::clone(value))),
        Some(Memo::Computing(computation)) => computation.upgrade().map(Lookup::Computing),
        None => unreachable!("a closure type always returns the same type"),
    }
}

fn panic_message(panic: &(dyn Any + Send)) -> Arc<str> {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("it panicked")
        .into()
}

/// A 128-bit hash identifies each key, as in topcoat's `#[memoize]`. The
/// memos store the hash rather than the key, so keys needn't be `'static`,
/// `Eq` or `Clone`. The seeds are random, so request input can't be
/// crafted to collide.
fn hash(key: &impl Hash) -> u128 {
    static SEEDS: LazyLock<(RandomState, RandomState)> = LazyLock::new(|| (RandomState::new(), RandomState::new()));

    (u128::from(SEEDS.0.hash_one(key)) << 64) | u128::from(SEEDS.1.hash_one(key))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::context::Shared;

    fn context() -> Context {
        Context::new(Shared::empty(), None)
    }

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    async fn counted(id: u64) -> u64 {
        once_for(id, |id| async move {
            CALLS.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            id * 10
        })
        .await
    }

    #[tokio::test]
    async fn memoizes_by_place_and_key() {
        let (results, again) = context()
            .scope(async {
                let results = futures_util::future::join_all([counted(1), counted(1), counted(2)]).await;
                (results, counted(1).await)
            })
            .await;

        assert_eq!(results, [10, 10, 20]);
        assert_eq!(again, 10);
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn places_are_memoized_separately() {
        let (first, second) = context()
            .scope(async { (once(|| async { 1 }).await, once(|| async { 2 }).await) })
            .await;

        assert_eq!((first, second), (1, 2));
    }

    #[tokio::test]
    async fn contexts_are_memoized_separately() {
        static REQUESTS: AtomicUsize = AtomicUsize::new(0);

        async fn request_number() -> usize {
            once(|| async { REQUESTS.fetch_add(1, Ordering::SeqCst) }).await
        }

        let first = context().scope(request_number()).await;
        let second = context().scope(request_number()).await;

        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn a_computation_that_panics_is_computed_again() {
        static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

        async fn flaky() -> usize {
            once(|| async {
                let attempt = ATTEMPTS.fetch_add(1, Ordering::SeqCst);
                assert!(attempt > 0, "the first attempt failed");
                attempt
            })
            .await
        }

        let (panicked, retried) = context()
            .scope(async {
                let panicked = AssertUnwindSafe(flaky()).catch_unwind().await;
                (panicked, flaky().await)
            })
            .await;

        let message = panicked.unwrap_err();
        assert_eq!(
            message.downcast_ref::<String>().map(String::as_str),
            Some("the first attempt failed")
        );
        assert_eq!(retried, 1);
    }

    #[tokio::test]
    #[should_panic(expected = "`laravel::once()` can only be used inside the application")]
    async fn outside_of_a_context_it_panics() {
        once(|| async { 1 }).await;
    }

    #[tokio::test]
    #[should_panic(expected = "`laravel::task::spawn` (called at src/context/once.rs:")]
    async fn the_panic_names_where_it_was_called() {
        once_for(1, |id| async move { id }).await;
    }
}
