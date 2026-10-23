//! The `redis` driver: jobs in Redis, through the application's Redis connections.
//!
//! Each queue keeps its jobs under keys that share the queue's name as a hash tag, so a cluster
//! keeps them on one node:
//!
//! | Key | Type | Holds |
//! | --- | --- | --- |
//! | `queues:{name}` | List | The available jobs, in the order they became available |
//! | `queues:{name}:delayed` | Sorted set | The jobs waiting out a delay, scored by when they're due |
//! | `queues:{name}:reserved` | Sorted set | The reserved jobs, scored by when their reservations lapse |
//! | `queues:{name}:payloads` | Hash | Each job's payload |
//! | `queues:{name}:attempts` | Hash | How many times each job has been reserved |
//! | `queues:{name}:notify` | List | A token for each available job, which waiting workers block on |
//!
//! Each push gives the job a fresh UUID v7, which identifies it in every key. A reservation
//! is the job's entry in the reserved set together with its attempt count, which every
//! reservation increments, so a worker whose reservation another worker took over sees a
//! different count. A released or due job goes to the end of the list, but a lapsed reservation
//! is taken over where it is, so its worker keeps it until another worker takes it. Lua scripts
//! move jobs between the keys, so every step is atomic. Times are Unix timestamps in
//! milliseconds, on the application's clock.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use super::{Driver, LEASE, QueueSizes, ReservedJob};
use crate::config::queue::RedisQueue;
use crate::error::{Error, Result};
use crate::redis::client::Script;
use crate::redis::client::aio::MultiplexedConnection;
use crate::redis::{Commands, Connection, RedisManager};

/// How many jobs one bulk script stores at most, so a large bulk doesn't hold up Redis.
const BULK_JOBS: usize = 1000;

/// How much longer than `block_for` a worker waits for Redis to answer `BLPOP`, before it gives
/// up on the connection.
const BLOCK_SLACK: Duration = Duration::from_secs(5);

/// The keys every script receives, in this order:
///
/// `available`, `delayed`, `reserved`, `payloads`, `attempts` and `notify`.
const KEYS: &str = r"
local available, delayed, reserved = KEYS[1], KEYS[2], KEYS[3]
local payloads, attempts, notify = KEYS[4], KEYS[5], KEYS[6]
";

/// Stores payload `ARGV[2]` as job `ARGV[1]`, available now or, with `ARGV[3]`, at that time.
static PUSH: LazyLock<Script> = LazyLock::new(|| {
    script(
        r"
        local id = ARGV[1]
        redis.call('hset', payloads, id, ARGV[2])
        if ARGV[3] then
            redis.call('zadd', delayed, ARGV[3], id)
        else
            redis.call('rpush', available, id)
            redis.call('rpush', notify, 1)
        end
        ",
    )
});

/// Stores jobs available now, given as `ARGV` pairs of the job's ID and its payload.
static BULK: LazyLock<Script> = LazyLock::new(|| {
    script(
        r"
        for i = 1, #ARGV, 2 do
            redis.call('hset', payloads, ARGV[i], ARGV[i + 1])
            redis.call('rpush', available, ARGV[i])
            redis.call('rpush', notify, 1)
        end
        ",
    )
});

/// Counts the jobs pending, delayed and reserved at `ARGV[1]`, and returns them with the payload
/// of the job at the front of the queue. Due delayed jobs and lapsed reservations count as pending.
static SIZES: LazyLock<Script> = LazyLock::new(|| {
    script(
        r"
        local due = redis.call('zcount', delayed, '-inf', ARGV[1])
        local lapsed = redis.call('zcount', reserved, '-inf', ARGV[1])
        local first = redis.call('lindex', available, 0)
        return {
            redis.call('llen', available) + due + lapsed,
            redis.call('zcard', delayed) - due,
            redis.call('zcard', reserved) - lapsed,
            first and redis.call('hget', payloads, first) or false,
        }
        ",
    )
});

/// Makes the delayed jobs that are due at `ARGV[1]` available, then reserves a job until
/// `ARGV[2]`: one whose reservation lapsed, or else the first available one. Returns the job's
/// ID, attempts and payload, or nothing.
static RESERVE: LazyLock<Script> = LazyLock::new(|| {
    script(
        r"
        local due = redis.call('zrangebyscore', delayed, '-inf', ARGV[1])
        if #due > 0 then
            redis.call('zremrangebyrank', delayed, 0, #due - 1)
            for _, id in ipairs(due) do
                redis.call('rpush', available, id)
                redis.call('rpush', notify, 1)
            end
        end

        local id = redis.call('zrangebyscore', reserved, '-inf', ARGV[1], 'limit', 0, 1)[1]
        if not id then
            id = redis.call('lpop', available)
            if not id then
                return false
            end
            redis.call('lpop', notify)
        end

        redis.call('zadd', reserved, ARGV[2], id)
        return {id, redis.call('hincrby', attempts, id, 1), redis.call('hget', payloads, id)}
        ",
    )
});

/// Whether job `ARGV[1]` is still reserved with `ARGV[2]` attempts, so the reservation is the caller's.
const OWNED: &str = r"
if redis.call('hget', attempts, ARGV[1]) ~= ARGV[2] or not redis.call('zscore', reserved, ARGV[1]) then
    return 0
end
";

/// Extends the caller's reservation until `ARGV[3]`.
static RENEW: LazyLock<Script> = LazyLock::new(|| {
    owned_script(
        r"
        redis.call('zadd', reserved, ARGV[3], ARGV[1])
        return 1
        ",
    )
});

/// Removes the caller's job.
static DELETE: LazyLock<Script> = LazyLock::new(|| {
    owned_script(
        r"
        redis.call('zrem', reserved, ARGV[1])
        redis.call('hdel', payloads, ARGV[1])
        redis.call('hdel', attempts, ARGV[1])
        return 1
        ",
    )
});

/// Puts the caller's job back at the end of its queue, now or, with `ARGV[3]`, at that time.
static RELEASE: LazyLock<Script> = LazyLock::new(|| {
    owned_script(
        r"
        redis.call('zrem', reserved, ARGV[1])
        if ARGV[3] then
            redis.call('zadd', delayed, ARGV[3], ARGV[1])
        else
            redis.call('rpush', available, ARGV[1])
            redis.call('rpush', notify, 1)
        end
        return 1
        ",
    )
});

/// Deletes every job, returning how many there were.
static CLEAR: LazyLock<Script> = LazyLock::new(|| {
    script(
        r"
        local count = redis.call('llen', available) + redis.call('zcard', delayed) + redis.call('zcard', reserved)
        redis.call('del', available, delayed, reserved, payloads, attempts, notify)
        return count
        ",
    )
});

fn script(body: &str) -> Script {
    Script::new(&format!("{KEYS}{body}"))
}

fn owned_script(body: &str) -> Script {
    Script::new(&format!("{KEYS}{OWNED}{body}"))
}

/// A connection's queues in Redis: the `redis` driver.
pub(crate) struct RedisDriver {
    redis: Arc<RedisManager>,
    connection: String,
    block_for: Option<Duration>,
    /// The dedicated connection for `BLPOP`. A wait takes it out and puts it back once Redis
    /// answers, so a wait that's dropped closes its connection instead of leaving it blocked.
    blocking: Mutex<Option<MultiplexedConnection>>,
}

impl RedisDriver {
    pub(crate) fn new(redis: Arc<RedisManager>, config: &RedisQueue) -> Self {
        Self {
            redis,
            connection: config.connection.clone(),
            block_for: config.block_for.filter(|block_for| !block_for.is_zero()),
            blocking: Mutex::new(None),
        }
    }

    /// The Redis connection, looked up for each operation so a replaced definition applies.
    fn connection(&self) -> Result<Connection> {
        self.redis.connection(&self.connection)
    }

    /// Reserve a job from the first of `queues` that has one available.
    async fn take(&self, connection: &Connection, queues: &[String]) -> Result<Option<RedisJob>> {
        for queue in queues {
            let now = unix_millis();
            let reserved: Option<(String, u32, String)> = RESERVE
                .key(&keys(queue))
                .arg(now)
                .arg(now.saturating_add(millis(LEASE)))
                .invoke_async(&mut connection.clone())
                .await?;

            if let Some((id, attempts, payload)) = reserved {
                return Ok(Some(RedisJob {
                    connection: connection.clone(),
                    queue: queue.clone(),
                    id,
                    attempts,
                    payload,
                }));
            }
        }

        Ok(None)
    }

    /// Wait up to `block_for` for a job to be pushed to any of `queues`, and return the notify
    /// key whose token the wait took, if one was.
    async fn wait(&self, queues: &[String], block_for: Duration) -> Result<Option<String>> {
        let taken = self.blocking.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mut blocking = match taken {
            Some(blocking) => blocking,
            None => self.connection()?.dedicated().await?,
        };
        let notify: Vec<String> = queues.iter().map(|queue| key(queue, ":notify")).collect();

        let notified: Option<[String; 2]> =
            tokio::time::timeout(block_for + BLOCK_SLACK, blocking.blpop(notify, block_for.as_secs_f64()))
                .await
                .map_err(|_| {
                    Error::msg(
                        500,
                        format!("Redis connection `{}` didn't answer BLPOP in time", self.connection),
                    )
                })??;
        *self.blocking.lock().unwrap_or_else(PoisonError::into_inner) = Some(blocking);

        Ok(notified.map(|[notify, _]| notify))
    }
}

impl Driver for RedisDriver {
    type Job = RedisJob;

    async fn push(&self, queue: &str, payload: String, delay: Duration) -> Result<()> {
        let mut push = PUSH.key(&keys(queue));
        push.arg(crate::str::uuid7().to_string()).arg(payload);
        if !delay.is_zero() {
            push.arg(unix_millis().saturating_add(millis(delay)));
        }
        let () = push.invoke_async(&mut self.connection()?).await?;

        Ok(())
    }

    /// Reserve a job straight away, or else wait up to `block_for` for one to be pushed and try once more.
    ///
    /// A reserve that's dropped loses no job: a dropped wait has reserved nothing, and a job a
    /// dropped script reserved is reserved by no worker, so it's available again once its
    /// reservation lapses.
    async fn reserve(&self, queues: &[String]) -> Result<Option<RedisJob>> {
        let connection = self.connection()?;
        if let Some(job) = self.take(&connection, queues).await? {
            return Ok(Some(job));
        }

        let Some(block_for) = self.block_for else {
            return Ok(None);
        };
        let Some(notify) = self.wait(queues, block_for).await? else {
            return Ok(None);
        };

        // Reserving takes a token for the job it takes, so the wait's token goes back...
        let () = crate::redis::client::cmd("RPUSH")
            .arg(notify)
            .arg(1)
            .query_async(&mut connection.clone())
            .await?;
        self.take(&connection, queues).await
    }

    async fn clear(&self, queue: &str) -> Result<u64> {
        Ok(CLEAR.key(&keys(queue)).invoke_async(&mut self.connection()?).await?)
    }

    /// Store the jobs with one script for every thousand, so each thousand is stored atomically.
    async fn bulk(&self, queue: &str, payloads: Vec<String>) -> Result<()> {
        let mut connection = self.connection()?;
        let keys = keys(queue);
        for chunk in payloads.chunks(BULK_JOBS) {
            let mut bulk = BULK.key(&keys);
            for payload in chunk {
                bulk.arg(crate::str::uuid7().to_string()).arg(payload);
            }
            let () = bulk.invoke_async(&mut connection).await?;
        }

        Ok(())
    }

    async fn sizes(&self, queue: &str) -> Result<Option<QueueSizes>> {
        let (pending, delayed, reserved, first): (u64, u64, u64, Option<String>) = SIZES
            .key(&keys(queue))
            .arg(unix_millis())
            .invoke_async(&mut self.connection()?)
            .await?;

        Ok(Some(QueueSizes {
            pending,
            delayed,
            reserved,
            oldest_pending: first.as_deref().and_then(dispatched_at),
            approximate: false,
        }))
    }
}

/// When a payload's job was dispatched, read from the payload.
fn dispatched_at(payload: &str) -> Option<jiff::Timestamp> {
    #[derive(serde::Deserialize)]
    struct Dispatched {
        dispatched_at: i64,
    }

    let dispatched: Dispatched = serde_json::from_str(payload).ok()?;
    jiff::Timestamp::from_second(dispatched.dispatched_at).ok()
}

pub(crate) struct RedisJob {
    connection: Connection,
    queue: String,
    /// The UUID its push gave the job.
    id: String,
    attempts: u32,
    payload: String,
}

impl RedisJob {
    /// Run a script that acts on this reservation, with `extra` after the job's ID and
    /// attempts, and say whether the reservation was still this worker's.
    async fn run_owned(&self, script: &Script, extra: Option<u64>) -> Result<bool> {
        let mut invocation = script.key(&keys(&self.queue));
        invocation.arg(&self.id).arg(self.attempts).arg(extra);
        let owned: bool = invocation.invoke_async(&mut self.connection.clone()).await?;

        Ok(owned)
    }
}

impl ReservedJob for RedisJob {
    fn queue(&self) -> &str {
        &self.queue
    }

    fn payload(&self) -> &str {
        &self.payload
    }

    fn attempts(&self) -> u32 {
        self.attempts
    }

    async fn renew(&self) -> Result<bool> {
        self.run_owned(&RENEW, Some(unix_millis().saturating_add(millis(LEASE))))
            .await
    }

    async fn delete(&self) -> Result<bool> {
        self.run_owned(&DELETE, None).await
    }

    async fn release(&self, delay: Duration) -> Result<bool> {
        let available_at = (!delay.is_zero()).then(|| unix_millis().saturating_add(millis(delay)));

        self.run_owned(&RELEASE, available_at).await
    }
}

/// A queue's keys, in the order the scripts take them.
fn keys(queue: &str) -> [String; 6] {
    ["", ":delayed", ":reserved", ":payloads", ":attempts", ":notify"].map(|suffix| key(queue, suffix))
}

fn key(queue: &str, suffix: &str) -> String {
    format!("queues:{{{queue}}}{suffix}")
}

/// Now, on the application's clock, as a Unix timestamp in milliseconds.
fn unix_millis() -> u64 {
    millis(
        crate::clock::system_now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

/// A duration in whole milliseconds, with a partial millisecond rounding up so a job is never available early.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}
