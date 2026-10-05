//! The server's shutdown, as responses that never finish on their own see
//! it.

use tokio::sync::watch;

/// Whether the server has begun to stop. Responses that never finish on
/// their own, such as event streams, end when it begins, rather than holding
/// up a deploy for the whole grace period.
#[derive(Debug)]
pub(crate) struct Shutdown(watch::Sender<bool>);

impl Shutdown {
    pub(crate) fn new() -> Self {
        Self(watch::Sender::new(false))
    }

    /// Begin to stop.
    pub(crate) fn begin(&self) {
        self.0.send_replace(true);
    }

    /// Resolves once the server begins to stop, or the application is gone.
    pub(crate) fn begun(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut stopping = self.0.subscribe();
        async move {
            let _ = stopping.wait_for(|stopping| *stopping).await;
        }
    }
}
