//! Building a value once, for every caller that waits for it.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use tracing::Instrument;

use crate::error::Result;

/// A value built on first use, such as a singleton service or a driver created from config.
///
/// The build runs as a task of its own, which every caller awaits. A caller that stops waiting
/// doesn't cancel it for the others, and a build nobody awaits still finishes and lets go of
/// what it holds, such as the application its context keeps. A build that fails leaves the value
/// unbuilt, so the next caller builds again. A build its runtime cancelled fails the callers
/// that await it, and the next caller after them builds again.
pub(crate) struct Lazy<T>(Arc<Mutex<State<T>>>);

enum State<T> {
    Idle,
    Building(Shared<BoxFuture<'static, Result<T>>>),
    Built(T),
}

impl<T: Clone + Send + Sync + 'static> Lazy<T> {
    pub(crate) fn get(&self) -> Option<T> {
        match &*lock(&self.0) {
            State::Built(value) => Some(value.clone()),
            State::Idle | State::Building(_) => None,
        }
    }

    /// The value, built by the future `build` returns if no caller has started a build yet.
    /// `build` runs under a lock, so it only creates the future.
    pub(crate) async fn get_or_try_init<F>(&self, build: impl FnOnce() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let building = {
            let mut state = lock(&self.0);

            match &*state {
                State::Built(value) => return Ok(value.clone()),
                State::Building(building) => building.clone(),
                State::Idle => {
                    let task = tokio::spawn(publish(Arc::downgrade(&self.0), build()).in_current_span());
                    let lazy = Arc::downgrade(&self.0);
                    let building = async move {
                        task.await.unwrap_or_else(|cancelled| {
                            set(&lazy, State::Idle);
                            Err(cancelled.into())
                        })
                    }
                    .boxed()
                    .shared();
                    *state = State::Building(building.clone());

                    building
                }
            }
        };

        building.await
    }
}

impl<T> Clone for Lazy<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Default for Lazy<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State::Idle)))
    }
}

async fn publish<T: Clone>(lazy: Weak<Mutex<State<T>>>, build: impl Future<Output = Result<T>>) -> Result<T> {
    let built = build.await;
    set(
        &lazy,
        match &built {
            Ok(value) => State::Built(value.clone()),
            Err(_) => State::Idle,
        },
    );

    built
}

fn set<T>(lazy: &Weak<Mutex<State<T>>>, state: State<T>) {
    if let Some(lazy) = lazy.upgrade() {
        *lock(&lazy) = state;
    }
}

fn lock<T>(state: &Mutex<State<T>>) -> MutexGuard<'_, State<T>> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}
