//! Threaded query execution.
//!
//! Two kinds of submission, each on a [`samp::worker::Pool`]:
//!
//! - **Ordered** (`mysql_query`, `mysql_stmt_execute`, `mysql_query_file`,
//!   transactions, the ORM): each connection has a pool of its own with one
//!   thread, so its statements run one after the other in submission order
//!   and their callbacks follow the same order. A `CREATE TABLE` followed by
//!   an `INSERT` into it works, as it does with R41's `mysql_tquery`.
//! - **Parallel** (`mysql_pquery`, `mysql_stmt_pexecute`): one shared pool,
//!   statements run side by side and callbacks fire as each one finishes.
//!
//! A finished statement comes back to the main thread through the pool, which
//! pushes its cache, calls the callback in the script that queued it, and pops
//! the cache once the callback returns.

use mysql::Pool as DbPool;
use samp::callback::Callback;
use std::time::Duration;

use samp::throttle::Throttle;
use samp::worker::{Lanes, Pool, SubmitError};

use crate::cache::CacheEntry;
use crate::connection::{
    QueryError, Wait, attempt_prepared, attempt_query, attempt_script, attempt_transaction,
};
use crate::error::{ErrorState, MysqlError};
use crate::logger::Logger;
use crate::plugin::MysqlPlugin;
use crate::transaction::TxStep;

/// Stack given to a query thread.
///
/// A worker opens a connection, runs one statement and builds a cache - it
/// does not recurse - so 256 KiB is generous. The server is a 32-bit process
/// where every reserved stack eats address space; the default 8 MiB per
/// thread was what killed it under a burst when every query had a thread.
pub const WORKER_STACK_BYTES: usize = 256 * 1024;

/// Statements a connection holds waiting for its thread. Beyond this the
/// submission is refused - the native returns `false` and `OnQueryError`
/// fires - instead of the queue growing without bound.
pub const ORDERED_QUEUE_LIMIT: usize = 16_384;

/// Threads running parallel queries, shared by every connection. Queries are
/// I/O-bound, so this is a ceiling on concurrent statements rather than on
/// CPU; the driver's connection pool (`MYSQL_OPT_POOL_SIZE`) still bounds what
/// one connection opens.
const PARALLEL_THREADS: usize = 32;
const PARALLEL_QUEUE_LIMIT: usize = 16_384;

/// One unit of work for a query thread.
pub enum Job {
    Query {
        sql: String,
        auto_reconnect: bool,
    },
    Prepared {
        sql: String,
        params: Vec<mysql::Value>,
        auto_reconnect: bool,
    },
    Script(Vec<String>),
    Transaction(Vec<TxStep>),
}

impl Job {
    fn run(self, pool: &DbPool) -> (String, Result<CacheEntry, QueryError>) {
        match self {
            Self::Query {
                sql,
                auto_reconnect,
            } => {
                let result = attempt_query(pool, &sql, auto_reconnect, Wait::Worker);
                (sql, result)
            }
            Self::Prepared {
                sql,
                params,
                auto_reconnect,
            } => {
                let result = attempt_prepared(pool, &sql, params, auto_reconnect);
                (sql, result)
            }
            Self::Script(statements) => {
                let result = attempt_script(pool, &statements, Wait::Worker);
                (statements.into_iter().next().unwrap_or_default(), result)
            }
            Self::Transaction(steps) => (
                String::from("TRANSACTION"),
                attempt_transaction(pool, &steps),
            ),
        }
    }

    /// What `OnQueryError` reports as the query when the job never ran.
    fn label(&self) -> String {
        match self {
            Self::Query { sql, .. } | Self::Prepared { sql, .. } => sql.clone(),
            Self::Script(statements) => statements.first().cloned().unwrap_or_default(),
            Self::Transaction(_) => String::from("TRANSACTION"),
        }
    }
}

/// Threads serving the ordered lanes. Each connection runs one statement at
/// a time whatever this is; it bounds how many connections make progress at
/// once without a thread per connection.
const ORDERED_THREADS: usize = 8;

/// Where a statement runs.
pub enum Worker {
    /// As soon as a parallel thread is free.
    Parallel(Pool),
    /// After every earlier statement of the connection.
    Ordered(Lanes<i32>, i32),
}

impl Worker {
    fn submit<R, W, F>(&self, work: W, reply: F) -> Result<(), SubmitError>
    where
        R: Send + 'static,
        W: FnOnce() -> R + Send + 'static,
        F: FnOnce(R) + Send + 'static,
    {
        match self {
            Self::Parallel(pool) => pool.submit(work, reply),
            Self::Ordered(lanes, conn_id) => lanes.submit(*conn_id, work, reply),
        }
    }
}

/// The query threads: one serial lane per connection for ordered statements,
/// one pool for parallel ones.
pub struct QueryManager {
    ordered: Option<Lanes<i32>>,
    parallel: Option<Pool>,
}

impl QueryManager {
    pub fn new() -> Self {
        let parallel = Pool::builder("mysql-parallel")
            .threads(PARALLEL_THREADS)
            .stack_size(WORKER_STACK_BYTES)
            .queue_limit(PARALLEL_QUEUE_LIMIT)
            .build();
        let parallel = match parallel {
            Ok(pool) => Some(pool),
            Err(e) => {
                Logger::error_detail(
                    "Parallel queries are unavailable: the process is out of threads. \
                     See logs/mysql.log for details.",
                    &format!("could not start the parallel query pool: {e}"),
                );
                None
            }
        };
        let ordered = Pool::builder("mysql-ordered")
            .threads(ORDERED_THREADS)
            .stack_size(WORKER_STACK_BYTES)
            .build();
        let ordered = match ordered {
            Ok(pool) => Some(Lanes::with_lane_limit(pool, ORDERED_QUEUE_LIMIT)),
            Err(e) => {
                Logger::error_detail(
                    "Queries are unavailable: the process is out of threads. \
                     See logs/mysql.log for details.",
                    &format!("could not start the ordered query pool: {e}"),
                );
                None
            }
        };
        Self { ordered, parallel }
    }

    /// Statements accepted and not yet delivered, ordered and parallel.
    pub fn pending(&self) -> usize {
        self.ordered.as_ref().map_or(0, Lanes::pending_total)
            + self.parallel.as_ref().map_or(0, Pool::pending)
    }

    /// Stops `conn_id`'s lane taking statements; the queued ones still run.
    pub fn close_connection(&self, conn_id: i32) {
        if let Some(lanes) = &self.ordered {
            lanes.close(&conn_id);
        }
    }

    fn ordered(&self, conn_id: i32) -> Option<Worker> {
        self.ordered
            .clone()
            .map(|lanes| Worker::Ordered(lanes, conn_id))
    }

    fn parallel(&self) -> Option<Worker> {
        self.parallel.clone().map(Worker::Parallel)
    }
}

/// Queues `job` on `worker`, to run against `db` and deliver to `callback`.
///
/// A refused submission - the queue is full, or the pool is gone - is reported
/// right away: the error state is set, `OnQueryError` fires on the next drain,
/// and `false` goes back to the native.
pub fn submit(
    plugin: &mut MysqlPlugin,
    worker: Option<Worker>,
    db: DbPool,
    job: Job,
    callback: Callback,
    conn_id: i32,
) -> bool {
    let label = job.label();
    let name = callback.name().to_string();
    let Some(worker) = worker else {
        refuse(
            plugin,
            label,
            name,
            conn_id,
            "no worker thread is available",
        );
        return false;
    };
    let queued = worker.submit(
        move || job.run(&db),
        move |(query, outcome)| deliver(conn_id, &query, outcome, &callback),
    );
    match queued {
        Ok(()) => true,
        Err(SubmitError::Full) => {
            refuse(plugin, label, name, conn_id, "the query queue is full");
            false
        }
        Err(SubmitError::Closed) => {
            refuse(plugin, label, name, conn_id, "the connection is closing");
            false
        }
    }
}

fn refuse(plugin: &mut MysqlPlugin, query: String, callback: String, conn_id: i32, why: &str) {
    let message = format!("Query not queued: {why}.");
    static REPORTED: Throttle = Throttle::new(Duration::from_secs(1));
    if let Some(suppressed) = REPORTED.check() {
        // Refusals come in bursts - a queue fills because a script submits
        // faster than the database answers - and one line each turned a burst
        // of 3000 into 3000 console lines. `OnQueryError` still fires for
        // every one.
        let tail = crate::callback::suppressed_tail(suppressed);
        Logger::error_detail(
            &format!("Query not queued on connection {conn_id}: {why}{tail}."),
            &format!("{message}{tail}"),
        );
    }
    plugin.connections.set_error(
        conn_id,
        ErrorState::new(MysqlError::QueryFailed, message.clone()),
    );
    // Not from inside the native: the script is in the middle of the call that
    // was refused, and the public may well queue another query.
    samp::mainthread::post(move || {
        crate::callback::fire_on_query_error(0, &message, &callback, &query, conn_id);
    });
}

/// Back on the main thread with a finished statement.
fn deliver(
    conn_id: i32,
    query: &str,
    outcome: Result<CacheEntry, QueryError>,
    callback: &Callback,
) {
    match outcome {
        Err(error) => {
            Logger::error_detail(
                &format!(
                    "Query failed on connection {conn_id} (error {}). \
                     See logs/mysql.log for details.",
                    error.code
                ),
                &format!("Query error: {}", error.message),
            );
            samp::plugin::with_instance::<MysqlPlugin, _>(|plugin| {
                plugin.connections.set_error(
                    conn_id,
                    ErrorState::new(MysqlError::QueryFailed, error.message.clone()),
                );
            });
            crate::callback::fire_on_query_error(
                i32::from(error.code),
                &error.message,
                callback.name(),
                query,
                conn_id,
            );
        }
        Ok(cache) => {
            if callback.is_empty() {
                return;
            }
            // The callback reads its rows through `cache_*` natives, which take
            // the plugin themselves: it is only borrowed around the call.
            // Pushed, called, popped - or none of it: a callback without its
            // cache would read another one's rows, and a pop without a push
            // would take that other callback's cache away.
            let pushed = samp::plugin::with_instance::<MysqlPlugin, _>(|plugin| {
                plugin.cache.push_active(cache);
            });
            if pushed.is_none() {
                Logger::error("A query callback was skipped: the plugin was busy.");
                return;
            }
            crate::callback::invoke(callback);
            samp::plugin::with_instance::<MysqlPlugin, _>(|plugin| {
                plugin.cache.pop_active();
            });
        }
    }
}

impl MysqlPlugin {
    /// Queues `job` behind every earlier ordered statement of `conn_id`.
    pub fn queue_ordered(
        &mut self,
        conn_id: i32,
        db: DbPool,
        job: Job,
        callback: Callback,
    ) -> bool {
        let worker = self.queries.ordered(conn_id);
        submit(self, worker, db, job, callback, conn_id)
    }

    /// Queues `job` to run as soon as a parallel thread is free.
    pub fn queue_parallel(
        &mut self,
        conn_id: i32,
        db: DbPool,
        job: Job,
        callback: Callback,
    ) -> bool {
        let worker = self.queries.parallel();
        submit(self, worker, db, job, callback, conn_id)
    }
}
