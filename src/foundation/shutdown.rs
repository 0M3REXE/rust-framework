//! The server's shutdown, as responses that never finish on their own see
//! it.

use tokio::sync::watch;

/// How far the server is in stopping. Responses that never finish on their
/// own, such as event streams, end when it begins, rather than holding up a
/// deploy for the whole grace period; requests still running when the grace
/// period is over are cut off.
#[derive(Debug)]
pub(crate) struct Shutdown(watch::Sender<Stage>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Running,
    Stopping,
    CutOff,
}

impl Shutdown {
    pub(crate) fn new() -> Self {
        Self(watch::Sender::new(Stage::Running))
    }

    /// Begin to stop.
    pub(crate) fn begin(&self) {
        self.0.send_if_modified(|stage| advance(stage, Stage::Stopping));
    }

    /// Cut off the requests still running.
    pub(crate) fn cut_off(&self) {
        self.0.send_if_modified(|stage| advance(stage, Stage::CutOff));
    }

    /// Resolves once the server begins to stop, or the application is gone.
    pub(crate) fn begun(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut stage = self.0.subscribe();
        async move {
            let _ = stage.wait_for(|stage| *stage >= Stage::Stopping).await;
        }
    }

    /// Resolves once requests still running are cut off. Unlike
    /// [`Shutdown::begun`], it never resolves once the application is gone,
    /// since a request may outlive the application it was sent to.
    pub(crate) fn cutting_off(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut stage = self.0.subscribe();
        async move {
            if stage.wait_for(|stage| *stage == Stage::CutOff).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

fn advance(stage: &mut Stage, to: Stage) -> bool {
    let advanced = *stage < to;
    if advanced {
        *stage = to;
    }
    advanced
}
