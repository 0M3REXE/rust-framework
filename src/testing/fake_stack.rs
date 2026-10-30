use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// One application's active fakes for a subsystem, most recent last. Each `fake()` pushes a
/// recording, and the subsystem records into the most recent one until its guard drops.
pub(crate) struct FakeStack<R>(Mutex<Vec<Arc<R>>>);

impl<R> FakeStack<R> {
    /// Push a fresh recording and return the guard that removes it again.
    pub(crate) fn push(self: &Arc<Self>) -> FakeGuard<R>
    where
        R: Default,
    {
        let recording = Arc::new(R::default());
        self.lock().push(Arc::clone(&recording));

        FakeGuard {
            stack: Arc::clone(self),
            recording,
        }
    }

    /// The most recent recording, cloned out so callers record without holding the stack lock.
    pub(crate) fn active(&self) -> Option<Arc<R>> {
        self.lock().last().cloned()
    }

    /// Every active recording, oldest first.
    pub(crate) fn recordings(&self) -> Vec<Arc<R>> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Arc<R>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<R> Default for FakeStack<R> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<R> fmt::Debug for FakeStack<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeStack").field("active", &self.lock().len()).finish()
    }
}

/// A recording on a [`FakeStack`]. Dropping it removes the recording, wherever it sits, so guards
/// dropped out of order never restore a finished fake.
pub(crate) struct FakeGuard<R> {
    stack: Arc<FakeStack<R>>,
    recording: Arc<R>,
}

impl<R> Deref for FakeGuard<R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.recording
    }
}

impl<R> Drop for FakeGuard<R> {
    fn drop(&mut self) {
        self.stack
            .lock()
            .retain(|recording| !Arc::ptr_eq(recording, &self.recording));
    }
}
