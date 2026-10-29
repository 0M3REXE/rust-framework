use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;

use super::store::{ErasedStore, LockStore, Store, UnusableValue};
use crate::error::{Error, Result};

/// How long a store that failed is skipped before an operation tries it again.
const COOLDOWN: Duration = Duration::from_secs(10);

pub(super) struct FailoverStore {
    name: String,
    stores: Vec<(String, Arc<dyn ErasedStore>)>,
    /// The stores that failed, and when an operation may try each again.
    failing: Mutex<HashMap<String, SystemTime>>,
}

impl FailoverStore {
    pub(super) fn new(name: &str, stores: Vec<(String, Arc<dyn ErasedStore>)>) -> Self {
        Self {
            name: name.to_owned(),
            stores,
            failing: Mutex::default(),
        }
    }

    async fn attempt<'a, T>(
        &'a self,
        operation: impl Fn(&'a dyn ErasedStore) -> BoxFuture<'a, Result<T>>,
    ) -> Result<T> {
        let mut last_error = None;
        let last = self.stores.len() - 1;

        for (index, (name, store)) in self.stores.iter().enumerate() {
            // The last store is always tried, so an operation has an answer even during a full outage...
            if index < last && self.is_cooling_down(name) {
                continue;
            }

            match operation(store.as_ref()).await {
                Ok(value) => {
                    self.recovered(name);
                    return Ok(value);
                }
                Err(error) if error.is::<UnusableValue>() => {
                    self.recovered(name);
                    return Err(error);
                }
                Err(error) => {
                    self.started_failing(name, &error);
                    last_error = Some(error);
                }
            }
        }

        Err(last_error.expect("the last store is always tried"))
    }

    /// The first store, which holds every lock.
    ///
    /// Locks don't fail over. A lock taken in a later store during an outage would let a second
    /// owner take the same lock in the first store once it recovers.
    fn lock_store(&self) -> &dyn ErasedStore {
        self.stores[0].1.as_ref()
    }

    /// Whether a store failed less than [`COOLDOWN`] ago. Once the cooldown passes, the first
    /// operation to ask tries the store again, and the others skip it for another cooldown...
    fn is_cooling_down(&self, store: &str) -> bool {
        let now = crate::clock::system_now();
        let mut failing = self.failing();
        let Some(retry_at) = failing.get_mut(store) else {
            return false;
        };
        if now < *retry_at {
            return true;
        }

        *retry_at = now + COOLDOWN;
        false
    }

    fn started_failing(&self, failed_store: &str, error: &Error) {
        let retry_at = crate::clock::system_now() + COOLDOWN;
        let started_failing = self.failing().insert(failed_store.to_owned(), retry_at).is_none();
        if !started_failing {
            return;
        }

        tracing::warn!(
            target: "laravel::cache",
            store = %self.name,
            failed_store,
            %error,
            "The cache failed over to its next store",
        );
    }

    fn recovered(&self, store: &str) {
        self.failing().remove(store);
    }

    fn failing(&self) -> MutexGuard<'_, HashMap<String, SystemTime>> {
        self.failing.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for FailoverStore {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        self.attempt(|store| store.get(key)).await
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> Result<()> {
        self.attempt(|store| store.put(key, value.clone(), ttl)).await
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> Result<bool> {
        self.attempt(|store| store.add(key, value.clone(), ttl)).await
    }

    async fn increment(&self, key: &str, by: i64) -> Result<Option<i64>> {
        self.attempt(|store| store.increment(key, by)).await
    }

    async fn forget(&self, key: &str) -> Result<bool> {
        self.attempt(|store| store.forget(key)).await
    }

    async fn flush(&self) -> Result<()> {
        self.attempt(|store| store.flush()).await
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> Result<i64> {
        self.attempt(|store| store.increment_or_add(key, by, ttl)).await
    }

    async fn compare_and_swap(&self, key: &str, current: Option<&str>, new: String, ttl: Duration) -> Result<bool> {
        self.attempt(|store| store.compare_and_swap(key, current, new.clone(), ttl))
            .await
    }

    async fn touch(&self, key: &str, ttl: Duration) -> Result<bool> {
        self.attempt(|store| store.touch(key, ttl)).await
    }

    async fn many(&self, keys: &[String]) -> Result<Vec<Option<String>>> {
        self.attempt(|store| store.many(keys)).await
    }

    async fn put_many(&self, values: Vec<(String, String)>, ttl: Duration) -> Result<()> {
        self.attempt(|store| store.put_many(values.clone(), ttl)).await
    }

    async fn prune(&self) -> Result<()> {
        self.attempt(|store| store.prune()).await
    }

    fn locks(&self) -> Option<&impl LockStore> {
        Some(self)
    }
}

impl LockStore for FailoverStore {
    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> Result<bool> {
        self.lock_store().acquire_lock(name, owner, ttl).await
    }

    async fn release_lock(&self, name: &str, owner: &str) -> Result<bool> {
        self.lock_store().release_lock(name, owner).await
    }

    async fn force_release_lock(&self, name: &str) -> Result<()> {
        self.lock_store().force_release_lock(name).await
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> Result<bool> {
        self.lock_store().refresh_lock(name, owner, ttl).await
    }

    async fn lock_owner(&self, name: &str) -> Result<Option<String>> {
        self.lock_store().lock_owner(name).await
    }
}
