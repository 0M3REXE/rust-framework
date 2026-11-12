use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::{Claim, Entry, EntryStatus, Filter, Kind, NewRun, Outcome, RunRecord, Store};
use crate::Result;
use crate::workflow::{RunId, Status};

/// Keeps runs in the application's memory, for tests and local experiments.
#[derive(Default)]
pub(crate) struct MemoryStore {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Run IDs are ordered by time, so the map lists runs oldest first.
    runs: BTreeMap<RunId, Kept>,
    /// The runs that wait for each token, with the value once one arrives.
    waits: HashMap<String, Vec<(RunId, Option<String>)>>,
    /// The values that arrived before any run waited for their token, and when.
    early: HashMap<String, (String, Timestamp)>,
}

struct Kept {
    run: RunRecord,
    entries: Vec<Entry>,
    leased_until: Option<Instant>,
}

impl Kept {
    fn is_leased(&self) -> bool {
        self.leased_until.is_some_and(|until| until > Instant::now())
    }
}

impl State {
    fn running(&mut self, id: RunId) -> Option<&mut Kept> {
        self.runs.get_mut(&id).filter(|kept| kept.run.status == Status::Running)
    }

    fn stop_waiting(&mut self, id: RunId) {
        self.waits.retain(|_, runs| {
            runs.retain(|(run, _)| *run != id);
            !runs.is_empty()
        });
    }
}

impl MemoryStore {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for MemoryStore {
    async fn create(&self, run: NewRun) -> Result<()> {
        let kept = Kept {
            run: RunRecord::new(run),
            entries: Vec::new(),
            leased_until: None,
        };
        self.state().runs.insert(kept.run.id, kept);

        Ok(())
    }

    async fn claim(&self, id: RunId, lease: Duration) -> Result<Claim> {
        let mut state = self.state();
        let Some(kept) = state.runs.get_mut(&id).filter(|kept| !kept.run.status.has_ended()) else {
            return Ok(Claim::Ended);
        };
        if kept.is_leased() {
            return Ok(Claim::Held);
        }

        kept.run.status = Status::Running;
        kept.leased_until = Some(Instant::now() + lease);

        Ok(Claim::Claimed(Box::new(kept.run.clone()), kept.entries.clone()))
    }

    async fn record(&self, id: RunId, entry: Entry) -> Result<bool> {
        let mut state = self.state();
        let Some(kept) = state.running(id) else {
            return Ok(false);
        };

        let recorded = kept
            .entries
            .iter_mut()
            .find(|recorded| recorded.kind == entry.kind && recorded.name == entry.name);
        let taken = (entry.kind == Kind::Wait && entry.status == EntryStatus::Completed).then(|| entry.name.clone());
        match recorded {
            Some(recorded) => *recorded = entry,
            None => kept.entries.push(entry),
        }
        if let Some(token) = taken
            && let Some(runs) = state.waits.get_mut(&token)
        {
            runs.retain(|(run, _)| *run != id);
            if runs.is_empty() {
                state.waits.remove(&token);
            }
        }

        Ok(true)
    }

    async fn wait(&self, id: RunId, token: &str) -> Result<Option<String>> {
        let mut state = self.state();
        let waiting = state
            .waits
            .get(token)
            .and_then(|runs| runs.iter().find(|(run, _)| *run == id));
        if let Some((_, value)) = waiting {
            return Ok(value.clone());
        }

        let value = state.early.remove(token).map(|(value, _)| value);
        state
            .waits
            .entry(token.to_owned())
            .or_default()
            .push((id, value.clone()));

        Ok(value)
    }

    async fn resume(&self, token: &str, value: String) -> Result<Vec<RunId>> {
        let mut state = self.state();
        let resumed: Vec<RunId> = state
            .waits
            .get_mut(token)
            .into_iter()
            .flatten()
            .filter(|(_, held)| held.is_none())
            .map(|(run, held)| {
                *held = Some(value.clone());
                *run
            })
            .collect();
        if resumed.is_empty() {
            state.early.insert(token.to_owned(), (value, Timestamp::now()));
        }

        Ok(resumed)
    }

    async fn renew(&self, id: RunId, lease: Duration) -> Result<bool> {
        let mut state = self.state();
        let Some(kept) = state.running(id) else {
            return Ok(false);
        };
        kept.leased_until = Some(Instant::now() + lease);

        Ok(true)
    }

    async fn release(&self, id: RunId, outcome: Outcome, now: Timestamp) -> Result<bool> {
        let mut state = self.state();
        let Some(kept) = state.running(id) else {
            return Ok(false);
        };
        kept.run.end(outcome, now);
        kept.leased_until = None;
        if kept.run.status.has_ended() {
            state.stop_waiting(id);
        }

        Ok(true)
    }

    async fn find(&self, id: RunId) -> Result<Option<RunRecord>> {
        Ok(self.state().runs.get(&id).map(|kept| kept.run.clone()))
    }

    async fn entries(&self, id: RunId) -> Result<Vec<Entry>> {
        Ok(self
            .state()
            .runs
            .get(&id)
            .map(|kept| kept.entries.clone())
            .unwrap_or_default())
    }

    async fn list(&self, filter: Filter) -> Result<Vec<RunRecord>> {
        Ok(self
            .state()
            .runs
            .values()
            .rev()
            .map(|kept| &kept.run)
            .filter(|run| filter.status.is_none_or(|status| run.status == status))
            .filter(|run| {
                filter
                    .workflow
                    .as_ref()
                    .is_none_or(|workflow| run.workflow == *workflow)
            })
            .take(filter.limit)
            .cloned()
            .collect())
    }

    async fn cancel(&self, id: RunId, now: Timestamp) -> Result<bool> {
        let mut state = self.state();
        let Some(kept) = state.runs.get_mut(&id).filter(|kept| !kept.run.status.has_ended()) else {
            return Ok(false);
        };
        kept.run.status = Status::Cancelled;
        kept.run.wake_at = None;
        kept.run.finished_at = Some(now);
        kept.leased_until = None;
        state.stop_waiting(id);

        Ok(true)
    }

    async fn retry(&self, id: RunId, now: Timestamp) -> Result<bool> {
        let mut state = self.state();
        let Some(kept) = state.runs.get_mut(&id).filter(|kept| kept.run.status == Status::Failed) else {
            return Ok(false);
        };
        kept.run.status = Status::Pending;
        kept.run.error = None;
        kept.run.wake_at = Some(now);
        kept.run.finished_at = None;
        kept.entries.retain(|entry| entry.status != EntryStatus::Failed);

        Ok(true)
    }

    async fn overdue(&self, now: Timestamp) -> Result<Vec<RunRecord>> {
        let state = self.state();
        let resumed: Vec<RunId> = state
            .waits
            .values()
            .flatten()
            .filter(|(_, value)| value.is_some())
            .map(|(run, _)| *run)
            .collect();

        Ok(state
            .runs
            .values()
            .filter(|kept| match kept.run.status {
                Status::Pending => kept.run.wake_at.is_some_and(|wake_at| wake_at <= now),
                Status::Waiting => {
                    kept.run.wake_at.is_some_and(|wake_at| wake_at <= now) || resumed.contains(&kept.run.id)
                }
                Status::Running => !kept.is_leased(),
                Status::Completed | Status::Failed | Status::Cancelled => false,
            })
            .map(|kept| kept.run.clone())
            .collect())
    }

    async fn prune(&self, before: Timestamp) -> Result<u64> {
        let mut state = self.state();
        let finished: Vec<RunId> = state
            .runs
            .values()
            .filter(|kept| kept.run.status.has_ended())
            .filter(|kept| kept.run.finished_at.is_some_and(|finished_at| finished_at < before))
            .map(|kept| kept.run.id)
            .collect();
        for id in &finished {
            state.runs.remove(id);
            state.stop_waiting(*id);
        }

        Ok(finished.len() as u64)
    }

    async fn prune_resumes(&self, before: Timestamp) -> Result<u64> {
        let mut state = self.state();
        let kept = state.early.len();
        state.early.retain(|_, (_, kept_at)| *kept_at >= before);

        Ok((kept - state.early.len()) as u64)
    }
}
