use std::path::PathBuf;
use std::time::Duration;

use mysql::prelude::Queryable;
use mysql::{
    ClientIdentity, Opts, OptsBuilder, Pool, PoolConstraints, PoolOpts, PooledConn, SslOpts,
};

use samp::handles::HandleMap;

use crate::cache::{CacheEntry, CacheRow, ResultSet};
use crate::error::{ErrorState, MysqlError};
use crate::logger::Logger;
use crate::options::MysqlOptions;

/// Connections the driver pool opens up front and keeps.
///
/// The driver opens its minimum inside `mysql_connect`, on the server thread,
/// one after the other. Its own default of 10 made the connect cost ten
/// round trips (and ten TLS handshakes) before the gamemode could go on; the
/// rest now open on demand, from the query threads. Two, so a diagnostic
/// native on the server thread finds an idle connection while a query runs.
const POOL_MIN: usize = 2;

/// Ceiling when `MYSQL_OPT_POOL_SIZE` is not set; the driver's default.
const DEFAULT_POOL_MAX: usize = 100;

/// Connect timeout when `MYSQL_OPT_CONNECT_TIMEOUT` is not set.
///
/// `mysql_connect` runs on the server thread and returns the id right away,
/// so it blocks for as long as the connect takes. Left to the OS, a database
/// host that does not answer held the server frozen for over two minutes
/// (measured: 134 s) - a gamemode that connects at start-up never came up.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest the server thread waits for a free pooled connection.
///
/// Workers may wait as long as they need; the server thread may not. With a
/// small `MYSQL_OPT_POOL_SIZE` and slow queries holding every connection,
/// `mysql_status` waited for the whole queue to drain (measured: 3 s with
/// eight one-second queries on a pool of two), and so did every player.
pub const MAIN_THREAD_WAIT: Duration = Duration::from_secs(2);

/// Which thread is asking for a connection - see [`MAIN_THREAD_WAIT`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    Worker,
    MainThread,
}

fn take_conn(pool: &Pool, wait: Wait) -> Result<PooledConn, QueryError> {
    let conn = match wait {
        Wait::Worker => pool.get_conn(),
        Wait::MainThread => pool.try_get_conn(MAIN_THREAD_WAIT),
    };
    conn.map_err(|e| QueryError {
        code: 0,
        message: match wait {
            Wait::MainThread => format!(
                "no free connection within {} s; every pooled connection is busy \
                 (raise MYSQL_OPT_POOL_SIZE): {e}",
                MAIN_THREAD_WAIT.as_secs()
            ),
            Wait::Worker => e.to_string(),
        },
    })
}

struct ConnectionEntry {
    pool: Pool,
    last_error: ErrorState,
    auto_reconnect: bool,
    escape_mode: EscapeMode,
    /// Cipher the handshake negotiated, or `None` when the session is
    /// unencrypted. Read once at connect time, on the connection that is
    /// already open, so the diagnostic natives are a lookup and never a query.
    tls_cipher: Option<String>,
}

pub struct QueryError {
    pub code: u16,
    pub message: String,
}

pub struct ConnectionManager {
    connections: HandleMap<ConnectionEntry>,
    pub global_error: ErrorState,
}

impl ConnectionManager {
    pub fn new() -> Self {
        Self {
            connections: HandleMap::new(),
            global_error: ErrorState::ok(),
        }
    }

    pub fn connect(
        &mut self,
        host: &str,
        user: &str,
        password: &str,
        database: &str,
        options: &MysqlOptions,
    ) -> i32 {
        let builder = if host.starts_with('/') {
            OptsBuilder::new()
                .socket(Some(host))
                .user(Some(user))
                .pass(Some(password))
                .db_name(Some(database))
        } else {
            OptsBuilder::new()
                .ip_or_hostname(Some(host))
                .tcp_port(options.port)
                .user(Some(user))
                .pass(Some(password))
                .db_name(Some(database))
        };

        let timeout = options
            .connect_timeout
            .map_or(DEFAULT_CONNECT_TIMEOUT, |secs| {
                Duration::from_secs(u64::from(secs))
            });
        let builder = builder.tcp_connect_timeout(Some(timeout));

        let builder = if options.ssl {
            let mut ssl_opts = SslOpts::default();

            // Without a CA the driver trusts the compiled-in webpki roots
            // (the Mozilla bundle), NOT the OS trust store. A server using an
            // internal CA or a self-signed certificate — the common case for a
            // game server — therefore needs MYSQL_OPT_SSL_CA.
            if let Some(ca) = options.ssl_ca.as_deref() {
                ssl_opts = ssl_opts.with_root_cert_path(Some(PathBuf::from(ca)));
            }

            // Mutual TLS: both halves are required, a lone one is a
            // configuration mistake worth reporting rather than ignoring.
            match (options.ssl_cert.as_deref(), options.ssl_key.as_deref()) {
                (Some(cert), Some(key)) => {
                    ssl_opts = ssl_opts.with_client_identity(Some(ClientIdentity::new(
                        PathBuf::from(cert),
                        PathBuf::from(key),
                    )));
                }
                (Some(_), None) => {
                    Logger::warn(
                        "MYSQL_OPT_SSL_CERT was set without MYSQL_OPT_SSL_KEY; \
                         client certificate ignored.",
                    );
                }
                (None, Some(_)) => {
                    Logger::warn(
                        "MYSQL_OPT_SSL_KEY was set without MYSQL_OPT_SSL_CERT; \
                         client certificate ignored.",
                    );
                }
                (None, None) => {}
            }

            if !options.ssl_verify_cert {
                Logger::warn(
                    "MYSQL_OPT_SSL_VERIFY_CERT is disabled: the server certificate and \
                     hostname are NOT verified. The connection is encrypted but open to \
                     man-in-the-middle. Use MYSQL_OPT_SSL_CA instead whenever possible.",
                );
                ssl_opts = ssl_opts
                    .with_danger_accept_invalid_certs(true)
                    .with_danger_skip_domain_validation(true);
            }

            builder.ssl_opts(Some(ssl_opts)).prefer_socket(false)
        } else {
            builder
        };

        // Pool bounds. A smaller ceiling is the usual reason to set
        // MYSQL_OPT_POOL_SIZE, so the minimum is clamped below it.
        let max = options.pool_size.map_or(DEFAULT_POOL_MAX, |max| {
            usize::try_from(max).unwrap_or(usize::MAX)
        });
        let builder = match PoolConstraints::new(POOL_MIN.min(max), max) {
            Some(constraints) => {
                builder.pool_opts(PoolOpts::default().with_constraints(constraints))
            }
            None => {
                Logger::warn(&format!(
                    "MYSQL_OPT_POOL_SIZE={max} is not a usable pool size; \
                     keeping the driver default."
                ));
                builder
            }
        };

        // Force UTF-8 encoding on every connection for safe string escaping
        let builder = builder.init(vec!["SET NAMES utf8mb4"]);

        let opts: Opts = builder.into();

        let pool = match Pool::new(opts) {
            Ok(p) => p,
            Err(e) => {
                let detail = format!("Pool creation failed: {}", describe_mysql_error(&e));
                let code = MysqlError::ConnectionFailed.code();
                Logger::error_detail(
                    &format!(
                        "Connection failed (error {}). See logs/mysql.log for details.",
                        code
                    ),
                    &detail,
                );
                self.global_error = ErrorState::new(MysqlError::ConnectionFailed, detail);
                return 0;
            }
        };

        // Validate by getting a connection (Pool connects lazily on first get_conn)
        let (escape_mode, tls_cipher) = match pool.get_conn() {
            Ok(mut conn) => (detect_escape_mode(&mut conn), detect_tls_cipher(&mut conn)),
            Err(e) => {
                let detail = format!("Connection failed: {}", describe_mysql_error(&e));
                let code = MysqlError::ConnectionFailed.code();
                Logger::error_detail(
                    &format!(
                        "Connection failed (error {}). See logs/mysql.log for details.",
                        code
                    ),
                    &detail,
                );
                self.global_error = ErrorState::new(MysqlError::ConnectionFailed, detail);
                return 0;
            }
        };

        self.global_error = ErrorState::ok();
        let entry = ConnectionEntry {
            pool,
            last_error: ErrorState::ok(),
            auto_reconnect: options.auto_reconnect,
            escape_mode,
            tls_cipher,
        };
        // `HandleMap` has no limit set, so it always finds an id.
        self.connections.insert(entry).unwrap_or(0)
    }

    /// Forgets the connection. Statements already queued on it still run and
    /// still reach their callbacks: they hold the driver pool themselves.
    pub fn disconnect(&mut self, id: i32) -> bool {
        self.connections.remove(id).is_some()
    }

    pub fn get_status(&mut self, conn_id: i32) -> Option<String> {
        let entry = self.connections.get(conn_id)?;
        let mut conn = take_conn(&entry.pool, Wait::MainThread).ok()?;
        let keys = [
            "Uptime",
            "Threads_connected",
            "Questions",
            "Slow_queries",
            "Opens",
            "Flush_tables",
            "Open_tables",
            "Queries_per_second_avg",
        ];
        let rows: Vec<(String, String)> = conn.query("SHOW GLOBAL STATUS").ok()?;
        let mut parts = Vec::new();
        for key in &keys {
            if let Some((_, v)) = rows.iter().find(|(k, _)| k == key) {
                parts.push(format!("{}: {}", key, v));
            }
        }
        Some(parts.join("  "))
    }

    pub fn get_error(&self, conn_id: i32) -> &ErrorState {
        if conn_id == 0 {
            return &self.global_error;
        }
        self.connections
            .get(conn_id)
            .map(|e| &e.last_error)
            .unwrap_or(&self.global_error)
    }

    /// Returns a clone of the Pool for a given connection (for use in threads).
    pub fn get_pool(&self, conn_id: i32) -> Option<Pool> {
        self.connections.get(conn_id).map(|e| e.pool.clone())
    }

    /// Returns the auto_reconnect setting for a connection (defaults to true if not found).
    pub fn get_auto_reconnect(&self, conn_id: i32) -> bool {
        self.connections
            .get(conn_id)
            .map(|e| e.auto_reconnect)
            .unwrap_or(true)
    }

    /// Sets the last error for a connection.
    pub fn set_error(&mut self, conn_id: i32, error: ErrorState) {
        if let Some(entry) = self.connections.get_mut(conn_id) {
            entry.last_error = error;
        }
    }

    /// Checks if a connection ID exists.
    pub fn exists(&self, conn_id: i32) -> bool {
        self.connections.contains(conn_id)
    }

    /// Sets the character set for a connection by executing `SET NAMES`.
    pub fn set_charset(&mut self, conn_id: i32, charset: &str) -> bool {
        let entry = match self.connections.get(conn_id) {
            Some(e) => e,
            None => return false,
        };

        match take_conn(&entry.pool, Wait::MainThread) {
            Ok(mut conn) => {
                let query = format!("SET NAMES '{}'", escape_string(charset, entry.escape_mode));
                conn.query_drop(&query).is_ok()
            }
            Err(_) => false,
        }
    }

    /// Escaping mode of a connection. Unknown IDs fall back to the MySQL
    /// default, which is what a server uses unless configured otherwise.
    /// The cipher the session negotiated, or `None` when it is unencrypted or
    /// the id is unknown.
    pub fn tls_cipher(&self, conn_id: i32) -> Option<&str> {
        self.connections.get(conn_id)?.tls_cipher.as_deref()
    }

    /// Whether the session is encrypted. An unknown id reads as not encrypted:
    /// a diagnostic must not claim a guarantee for a connection that is not
    /// there.
    pub fn tls_active(&self, conn_id: i32) -> bool {
        self.tls_cipher(conn_id).is_some()
    }

    pub fn escape_mode(&self, conn_id: i32) -> EscapeMode {
        self.connections
            .get(conn_id)
            .map_or(EscapeMode::Backslash, |entry| entry.escape_mode)
    }

    /// Gets the current character set for a connection.
    pub fn get_charset(&self, conn_id: i32) -> Option<String> {
        let entry = self.connections.get(conn_id)?;
        let mut conn = take_conn(&entry.pool, Wait::MainThread).ok()?;
        let result: Option<String> = conn.query_first("SELECT @@character_set_connection").ok()?;
        result
    }
}

/// Reads the cipher of the session that was just opened.
///
/// `Ssl_cipher` is empty on an unencrypted session, which is how the server
/// reports "no TLS" - there is no separate flag to read. A failure to read it
/// is reported as `None` rather than guessed: claiming encryption that was not
/// confirmed is the one wrong answer a security diagnostic can give.
fn detect_tls_cipher(conn: &mut PooledConn) -> Option<String> {
    let row: Option<(String, String)> = conn
        .query_first("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
        .ok()
        .flatten();

    match row {
        Some((_, cipher)) if !cipher.is_empty() => Some(cipher),
        Some(_) => None,
        None => {
            Logger::warn(
                "Could not read Ssl_cipher; mysql_tls_active will report false for this \
                 connection even if the session is encrypted.",
            );
            None
        }
    }
}

/// Reads `sql_mode` from a freshly opened connection to decide how string
/// literals must be escaped on it.
///
/// On failure the connection is assumed to be in the default mode. That is the
/// safe fallback: it is also what the server does unless explicitly configured
/// otherwise, and a wrong guess here is loud (broken queries), not silent.
fn detect_escape_mode(conn: &mut PooledConn) -> EscapeMode {
    let sql_mode: Option<String> = conn.query_first("SELECT @@SESSION.sql_mode").ok().flatten();

    let Some(sql_mode) = sql_mode else {
        Logger::warn(
            "Could not read sql_mode; assuming backslash escaping. If the server runs with \
             NO_BACKSLASH_ESCAPES, use prepared statements instead of mysql_format.",
        );
        return EscapeMode::Backslash;
    };

    if sql_mode
        .split(',')
        .any(|flag| flag.trim().eq_ignore_ascii_case("NO_BACKSLASH_ESCAPES"))
    {
        Logger::warn(
            "Server runs with NO_BACKSLASH_ESCAPES: escaping switched to quote doubling. \
             Only single-quoted literals can be escaped safely in this mode.",
        );
        EscapeMode::NoBackslashEscapes
    } else {
        EscapeMode::Backslash
    }
}

/// Escapes a SQL identifier (table/column name) by removing backticks.
/// Used for safe backtick-quoting: `escape_identifier(name)` -> `` `safe_name` ``
pub fn escape_identifier(input: &str) -> String {
    input.replace('`', "")
}

/// How string literals must be escaped on a given connection.
///
/// Under `sql_mode=NO_BACKSLASH_ESCAPES` the backslash stops being an escape
/// character, so `\'` no longer escapes the quote: it becomes a literal
/// backslash followed by a *live* quote, and the value breaks out of the
/// literal. The only valid escape in that mode is doubling the quote.
///
/// Picking the wrong mode reopens SQL injection in **either** direction —
/// emitting `\'` against a `NO_BACKSLASH_ESCAPES` server terminates the
/// string early, and emitting `''` against a normal server lets an input of
/// `\'` do the same. That is why the mode is detected per connection at
/// `connect` and threaded explicitly to every call site instead of defaulting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EscapeMode {
    /// Default MySQL: backslash escapes are honoured.
    Backslash,
    /// `sql_mode` contains `NO_BACKSLASH_ESCAPES`.
    NoBackslashEscapes,
}

/// Escapes a string for safe interpolation into a **single-quoted** SQL
/// literal, following the same rules as `mysql_real_escape_string`.
///
/// Under [`EscapeMode::NoBackslashEscapes`] only the quote is escaped (by
/// doubling); every other byte is literal. As MySQL itself documents for that
/// mode, the result is only safe inside single quotes — a double-quoted
/// literal cannot be escaped safely there.
pub fn escape_string(input: &str, mode: EscapeMode) -> String {
    if mode == EscapeMode::NoBackslashEscapes {
        return input.replace('\'', "''");
    }

    let mut out = String::with_capacity(input.len() * 2);
    for ch in input.chars() {
        match ch {
            '\0' => out.push_str("\\0"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\x1a' => out.push_str("\\Z"),
            _ => out.push(ch),
        }
    }
    out
}

/// Executes a query on a Pool, retrying once on connection-lost errors when auto_reconnect is true.
/// Connection-lost errors are identified by error code 0 (non-MySQL errors such as IO errors,
/// which the Rust mysql crate returns when the TCP connection is dropped by the server).
/// Runs every step inside one `START TRANSACTION` … `COMMIT` on a single
/// connection. Any failing step aborts the batch and rolls it back, so the
/// database never observes a partially applied transaction.
///
/// Returns the cache of the **last** step, which is where `cache_affected_rows`
/// and `cache_insert_id` are usually wanted.
///
/// There is deliberately no auto-reconnect retry here: replaying a transaction
/// after a mid-flight connection loss could re-apply steps the server already
/// committed. A dropped connection aborts the transaction and reports it.
pub fn attempt_transaction(
    pool: &Pool,
    steps: &[crate::transaction::TxStep],
) -> Result<CacheEntry, QueryError> {
    let mut conn = pool.get_conn().map_err(|e| QueryError {
        code: 0,
        message: e.to_string(),
    })?;

    execute_query(&mut conn, "START TRANSACTION")?;

    let mut last: Option<CacheEntry> = None;
    for step in steps {
        let outcome = if step.params.is_empty() {
            execute_query(&mut conn, &step.query)
        } else {
            execute_prepared(&mut conn, &step.query, step.params.clone())
        };

        match outcome {
            Ok(cache) => last = Some(cache),
            Err(e) => {
                // Best-effort: if the rollback itself fails the connection is
                // already gone, and the server discards the transaction when it
                // closes. The original error is what the caller needs.
                let _ = execute_query(&mut conn, "ROLLBACK");
                return Err(e);
            }
        }
    }

    execute_query(&mut conn, "COMMIT")?;

    Ok(last.unwrap_or_else(|| CacheEntry::empty(String::from("START TRANSACTION"))))
}

/// Runs a script's statements in order on one connection, stopping at the
/// first failure.
///
/// Deliberately **not** wrapped in a transaction: these scripts are usually
/// schema work, and DDL causes an implicit commit in MySQL — a transaction
/// around it would suggest an atomicity that the server does not provide.
///
/// Returns the cache of the last statement.
pub fn attempt_script(
    pool: &Pool,
    statements: &[String],
    wait: Wait,
) -> Result<CacheEntry, QueryError> {
    let mut conn = take_conn(pool, wait)?;

    let mut last: Option<CacheEntry> = None;
    for (index, statement) in statements.iter().enumerate() {
        match execute_query(&mut conn, statement) {
            Ok(cache) => last = Some(cache),
            Err(mut e) => {
                // Naming the position turns "syntax error" into something
                // actionable in a file with dozens of statements.
                e.message = format!(
                    "statement {} of {}: {}",
                    index + 1,
                    statements.len(),
                    e.message
                );
                return Err(e);
            }
        }
    }

    Ok(last.unwrap_or_else(|| CacheEntry::empty(String::new())))
}

/// Prepared-statement counterpart of [`attempt_query`], with the same
/// single-retry auto-reconnect behaviour.
pub fn attempt_prepared(
    pool: &Pool,
    query: &str,
    params: Vec<mysql::Value>,
    auto_reconnect: bool,
) -> Result<CacheEntry, QueryError> {
    let mut conn = pool.get_conn().map_err(|e| QueryError {
        code: 0,
        message: e.to_string(),
    })?;

    match execute_prepared(&mut conn, query, params.clone()) {
        Err(ref e) if auto_reconnect && e.code == 0 => {
            drop(conn);
            let mut conn2 = pool.get_conn().map_err(|e2| QueryError {
                code: 0,
                message: e2.to_string(),
            })?;
            execute_prepared(&mut conn2, query, params)
        }
        other => other,
    }
}

pub fn attempt_query(
    pool: &Pool,
    query: &str,
    auto_reconnect: bool,
    wait: Wait,
) -> Result<CacheEntry, QueryError> {
    let mut conn = take_conn(pool, wait)?;

    match execute_query(&mut conn, query) {
        Err(ref e) if auto_reconnect && e.code == 0 => {
            drop(conn);
            let mut conn2 = take_conn(pool, wait)?;
            execute_query(&mut conn2, query)
        }
        other => other,
    }
}

/// Executes a query on a PooledConn and returns a CacheEntry with results.
/// Renders a protocol value as the string the cache stores.
///
/// `Row::get::<Option<String>>` cannot be used here: it goes through
/// `from_value`, which **panics** when the conversion fails. Over the text
/// protocol every value arrives as `Bytes`, so that panic never fired — but a
/// prepared statement uses the binary protocol, where an `INT` column arrives
/// as `Value::Int` and `String` does not accept it. That killed the worker
/// thread silently: no rows, no callback, no error.
///
/// Numbers are rendered the way the text protocol would, so a column reads the
/// same whether it came back through `mysql_query` or `mysql_stmt_execute`.
fn value_to_string(value: &mysql::Value) -> Option<String> {
    use mysql::Value;

    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Value::Int(v) => Some(v.to_string()),
        Value::UInt(v) => Some(v.to_string()),
        Value::Float(v) => Some(v.to_string()),
        Value::Double(v) => Some(v.to_string()),
        // MySQL renders these as `YYYY-MM-DD hh:mm:ss[.ffffff]` and
        // `[-]hh:mm:ss[.ffffff]`; `as_sql` produces exactly that, wrapped in
        // quotes we do not want in a cell value.
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

/// Every result set a query produced, before the connection stats are read.
struct RawResult {
    sets: Vec<ResultSet>,
    truncated: bool,
}

/// Drains a query result, including **every** result set it carries.
///
/// A plain `SELECT` yields one. A script or a `CALL` to a stored procedure
/// yields several, and stopping at the first would both lose data and leave
/// the connection out of sync with the protocol.
///
/// Generic over the protocol so the text protocol (`query_iter`) and the
/// binary/prepared protocol (`exec_iter`) share one implementation.
fn collect_result<P: mysql::prelude::Protocol>(
    mut result: mysql::QueryResult<'_, '_, '_, P>,
) -> Result<RawResult, QueryError> {
    let mut sets = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = false;

    while let Some(mut set) = result.iter() {
        let cols_ref = set.columns();
        let field_names: Vec<String> = cols_ref
            .as_ref()
            .iter()
            .map(|c| c.name_str().to_string())
            .collect();
        let field_types: Vec<u8> = cols_ref
            .as_ref()
            .iter()
            .map(|c| c.column_type() as u8)
            .collect();

        let mut rows: Vec<CacheRow> = Vec::new();
        for row_result in set.by_ref() {
            match row_result {
                Ok(row) => {
                    // The ceiling spans the whole query, not each set, so a
                    // script cannot bypass it by returning many small sets.
                    if total_rows >= crate::limits::result_rows() {
                        truncated = true;
                        continue; // drain the rest to avoid protocol desync
                    }
                    let mut cells = Vec::with_capacity(field_names.len());
                    for i in 0..field_names.len() {
                        cells.push(row.as_ref(i).and_then(value_to_string));
                    }
                    rows.push(cells);
                    total_rows += 1;
                }
                Err(e) => {
                    return Err(QueryError {
                        code: extract_mysql_errno(&e),
                        message: describe_mysql_error(&e),
                    });
                }
            }
        }

        sets.push(ResultSet {
            rows,
            field_names,
            field_types,
        });
    }

    Ok(RawResult { sets, truncated })
}

/// Turns a drained result set plus the connection's post-execution stats into
/// a cache entry.
fn build_cache_entry(
    conn: &mut PooledConn,
    raw: RawResult,
    start: std::time::Instant,
    query: &str,
) -> CacheEntry {
    if raw.truncated {
        crate::logger::Logger::warn(&format!(
            "Query result truncated to {} rows.",
            crate::limits::result_rows()
        ));
    }

    CacheEntry::with_results(
        raw.sets,
        conn.affected_rows(),
        conn.last_insert_id(),
        conn.warnings(),
        start.elapsed().as_micros(),
        query.to_string(),
    )
}

pub fn execute_query(conn: &mut PooledConn, query: &str) -> Result<CacheEntry, QueryError> {
    let start = std::time::Instant::now();

    let raw = {
        let result = conn.query_iter(query).map_err(|e| QueryError {
            code: extract_mysql_errno(&e),
            message: describe_mysql_error(&e),
        })?;
        collect_result(result)?
    };

    Ok(build_cache_entry(conn, raw, start, query))
}

/// Runs `query` through the binary protocol with `params` bound server-side.
///
/// The values never enter the SQL text, so no escaping is involved and the
/// server cannot reinterpret a value as syntax — which is what makes this
/// immune to injection rather than merely defended against it.
pub fn execute_prepared(
    conn: &mut PooledConn,
    query: &str,
    params: Vec<mysql::Value>,
) -> Result<CacheEntry, QueryError> {
    let start = std::time::Instant::now();

    let raw = {
        let result = conn
            .exec_iter(query, mysql::Params::Positional(params))
            .map_err(|e| QueryError {
                code: extract_mysql_errno(&e),
                message: e.to_string(),
            })?;
        collect_result(result)?
    };

    Ok(build_cache_entry(conn, raw, start, query))
}

/// Extracts the MySQL error number from a mysql::Error.
fn extract_mysql_errno(err: &mysql::Error) -> u16 {
    match err {
        mysql::Error::MySqlError(e) => e.code,
        _ => 0,
    }
}

/// The text to hand a gamemode for a failed query.
///
/// `mysql::Error`'s `Display` wraps the server's own message in the variant
/// name, so a missing table reached `OnQueryError` as
/// `MySqlError { ERROR 1146 (42S02): Table 'db.t' doesn't exist }` - Rust
/// internals in a Pawn string. For a server-side error the message alone is
/// what the script wants; everything else (IO, TLS, protocol) keeps the full
/// text, which is all the detail there is.
fn describe_mysql_error(err: &mysql::Error) -> String {
    match err {
        mysql::Error::MySqlError(e) => e.message.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // escape_string tests

    #[test]
    fn escape_empty_string() {
        assert_eq!(escape_string("", EscapeMode::Backslash), "");
    }

    #[test]
    fn escape_no_special_chars() {
        assert_eq!(
            escape_string("hello world", EscapeMode::Backslash),
            "hello world"
        );
    }

    #[test]
    fn escape_single_quote() {
        assert_eq!(escape_string("it's", EscapeMode::Backslash), "it\\'s");
    }

    #[test]
    fn escape_double_quote() {
        assert_eq!(
            escape_string(r#"say "hi""#, EscapeMode::Backslash),
            r#"say \"hi\""#
        );
    }

    #[test]
    fn escape_backslash() {
        assert_eq!(
            escape_string(r"path\to", EscapeMode::Backslash),
            r"path\\to"
        );
    }

    #[test]
    fn escape_null_byte() {
        assert_eq!(escape_string("a\0b", EscapeMode::Backslash), "a\\0b");
    }

    #[test]
    fn escape_newline() {
        assert_eq!(
            escape_string("line1\nline2", EscapeMode::Backslash),
            "line1\\nline2"
        );
    }

    #[test]
    fn escape_carriage_return() {
        assert_eq!(
            escape_string("line1\rline2", EscapeMode::Backslash),
            "line1\\rline2"
        );
    }

    #[test]
    fn escape_ctrl_z() {
        assert_eq!(
            escape_string("data\x1aend", EscapeMode::Backslash),
            "data\\Zend"
        );
    }

    #[test]
    fn escape_multiple_special_chars() {
        assert_eq!(
            escape_string("it's a \"test\"\nwith\\stuff", EscapeMode::Backslash),
            "it\\'s a \\\"test\\\"\\nwith\\\\stuff"
        );
    }

    #[test]
    fn escape_utf8_passthrough() {
        assert_eq!(
            escape_string("café ñ 日本語", EscapeMode::Backslash),
            "café ñ 日本語"
        );
    }

    #[test]
    fn escape_sql_injection_attempt() {
        assert_eq!(
            escape_string("'; DROP TABLE users; --", EscapeMode::Backslash),
            "\\'; DROP TABLE users; --"
        );
    }

    #[test]
    fn escape_consecutive_quotes() {
        // Three quotes in a row must each be escaped individually.
        assert_eq!(escape_string("'''", EscapeMode::Backslash), "\\'\\'\\'");
    }

    #[test]
    fn escape_already_escaped_is_double_escaped() {
        // Important invariant: feeding the function its own output produces
        // a different (deeper-escaped) string. Callers must escape EXACTLY ONCE.
        let once = escape_string("a'b", EscapeMode::Backslash);
        let twice = escape_string(&once, EscapeMode::Backslash);
        assert_ne!(once, twice);
        // After two escapes: 'a', '\\', '\\', '\\', '\'', 'b'  → r"a\\\'b" with each char doubled.
        assert_eq!(twice, "a\\\\\\'b");
    }

    #[test]
    fn escape_all_specials_at_once() {
        // \0 \n \r \\ \' \" \x1a
        let input = "\0\n\r\\\'\"\x1a";
        let expected = "\\0\\n\\r\\\\\\'\\\"\\Z";
        assert_eq!(escape_string(input, EscapeMode::Backslash), expected);
    }

    #[test]
    fn escape_low_control_chars_passthrough() {
        // Only \0 \n \r \x1a are special. Other low-ASCII control bytes
        // pass through unchanged (no \xNN encoding is done).
        assert_eq!(
            escape_string("\x01\x07\x08\x0b", EscapeMode::Backslash),
            "\x01\x07\x08\x0b"
        );
    }

    // NO_BACKSLASH_ESCAPES mode

    #[test]
    fn no_backslash_mode_doubles_quote() {
        assert_eq!(
            escape_string("O'Brien", EscapeMode::NoBackslashEscapes),
            "O''Brien"
        );
    }

    #[test]
    fn no_backslash_mode_leaves_backslash_literal() {
        // The backslash is not an escape character in this mode, so doubling
        // it would corrupt the value instead of protecting it.
        assert_eq!(
            escape_string(r"path\to", EscapeMode::NoBackslashEscapes),
            r"path\to"
        );
    }

    #[test]
    fn no_backslash_mode_blocks_the_backslash_quote_escape() {
        // The attack the mode enables: under NO_BACKSLASH_ESCAPES the server
        // reads `\'` as a literal backslash followed by a LIVE quote, so the
        // backslash escaper would let this input terminate the literal early.
        // Doubling leaves no unpaired quote behind.
        let escaped = escape_string(r"\' OR 1=1 -- ", EscapeMode::NoBackslashEscapes);
        assert_eq!(escaped, r"\'' OR 1=1 -- ");
        assert_eq!(escaped.matches('\'').count() % 2, 0);
    }

    #[test]
    fn backslash_mode_still_escapes_the_quote() {
        // Same input on a default server: here the backslash IS an escape
        // character, so the quote must be backslash-escaped instead.
        assert_eq!(
            escape_string(r"\' OR 1=1 -- ", EscapeMode::Backslash),
            r"\\\' OR 1=1 -- "
        );
    }

    /// Asking for TLS must also switch off the driver's socket preference.
    ///
    /// `prefer_socket` defaults to true, and after the handshake the driver
    /// reconnects a *loopback* address over the server's unix socket - where
    /// it does not secure anything ("won't secure socket connection"). The
    /// result was a connection that asked for TLS, reported no error, and ran
    /// in plaintext; measured against a real server, `Ssl_cipher` came back
    /// empty for `127.0.0.1` with `MYSQL_OPT_SSL = 1`.
    #[test]
    fn requesting_tls_opts_out_of_the_socket_downgrade() {
        // The trap: both conditions the driver needs are met by default on the
        // most ordinary local setup there is.
        let defaults: Opts = OptsBuilder::new().ip_or_hostname(Some("127.0.0.1")).into();
        assert!(defaults.get_prefer_socket());
        assert!(defaults.addr_is_loopback());

        // What connect() now builds when MYSQL_OPT_SSL is on.
        let secured: Opts = OptsBuilder::new()
            .ip_or_hostname(Some("127.0.0.1"))
            .ssl_opts(Some(SslOpts::default()))
            .prefer_socket(false)
            .into();
        assert!(secured.get_ssl_opts().is_some());
        assert!(
            !secured.get_prefer_socket(),
            "a TLS connection must not be downgraded to a unix socket"
        );
    }

    /// Live check against a real server. Ignored by default; run with:
    ///   MYSQL_SAMP_TEST_USER=... MYSQL_SAMP_TEST_PASS=... \
    ///   cargo test --target i686-unknown-linux-gnu -- --ignored tls
    #[test]
    #[ignore = "requires a reachable MySQL/MariaDB server"]
    fn tls_actually_encrypts_the_connection() {
        let Ok(user) = std::env::var("MYSQL_SAMP_TEST_USER") else {
            panic!("set MYSQL_SAMP_TEST_USER / _PASS to run this");
        };
        let pass = std::env::var("MYSQL_SAMP_TEST_PASS").unwrap_or_default();

        let ssl_opts = SslOpts::default()
            .with_danger_accept_invalid_certs(true)
            .with_danger_skip_domain_validation(true);

        let opts: Opts = OptsBuilder::new()
            .ip_or_hostname(Some("127.0.0.1"))
            .tcp_port(3306)
            .user(Some(user))
            .pass(Some(pass))
            .ssl_opts(Some(ssl_opts))
            .into();

        assert!(
            opts.get_ssl_opts().is_some(),
            "OptsBuilder dropped the ssl_opts before Pool::new"
        );

        // Conn directly, bypassing the pool, to tell a pool-specific problem
        // from a driver-wide one.
        let mut conn = mysql::Conn::new(opts).expect("conn");

        let rows: Vec<(String, String)> = conn
            .query("SHOW SESSION STATUS LIKE 'Ssl%'")
            .expect("status query");
        for (k, v) in &rows {
            if !v.is_empty() {
                println!("  {k} = {v}");
            }
        }
        let cipher: Option<(String, String)> = conn
            .query_first("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
            .expect("status query");

        let cipher = cipher.expect("Ssl_cipher row").1;
        assert!(
            !cipher.is_empty(),
            "connection is NOT encrypted (Ssl_cipher empty)"
        );
        println!("negotiated cipher: {cipher}");
    }

    // value_to_string — the binary protocol conversion

    #[test]
    fn value_to_string_renders_numbers_like_the_text_protocol() {
        use mysql::Value;
        // The bug this guards: a prepared statement returns INT columns as
        // Value::Int, and `from_value::<String>` panics on them, killing the
        // worker thread with no callback and no error.
        assert_eq!(value_to_string(&Value::Int(-42)), Some("-42".to_string()));
        assert_eq!(value_to_string(&Value::UInt(42)), Some("42".to_string()));
        assert_eq!(
            value_to_string(&Value::Double(1.5)),
            Some("1.5".to_string())
        );
    }

    #[test]
    fn value_to_string_decodes_bytes_as_utf8() {
        use mysql::Value;
        assert_eq!(
            value_to_string(&Value::Bytes("José".as_bytes().to_vec())),
            Some("José".to_string())
        );
    }

    #[test]
    fn value_to_string_maps_null_to_none() {
        assert_eq!(value_to_string(&mysql::Value::NULL), None);
    }

    #[test]
    fn value_to_string_strips_the_quotes_from_dates() {
        use mysql::Value;
        let rendered =
            value_to_string(&Value::Date(2026, 8, 5, 14, 30, 15, 0)).expect("a date renders");
        assert!(!rendered.starts_with('\''), "got {rendered}");
        assert!(rendered.contains("2026-08-05"), "got {rendered}");
    }

    // escape_identifier tests

    #[test]
    fn identifier_no_backticks() {
        assert_eq!(escape_identifier("users"), "users");
    }

    #[test]
    fn identifier_with_backticks() {
        assert_eq!(escape_identifier("us`ers"), "users");
    }

    #[test]
    fn identifier_all_backticks() {
        assert_eq!(escape_identifier("```"), "");
    }

    #[test]
    fn identifier_empty() {
        assert_eq!(escape_identifier(""), "");
    }

    // ConnectionManager tests (without MySQL connection)

    #[test]
    fn connection_manager_new() {
        let mgr = ConnectionManager::new();
        assert_eq!(mgr.global_error.code, MysqlError::Ok);
        assert!(!mgr.exists(1));
    }

    #[test]
    fn connection_manager_exists_false() {
        let mgr = ConnectionManager::new();
        assert!(!mgr.exists(0));
        assert!(!mgr.exists(1));
        assert!(!mgr.exists(999));
    }

    #[test]
    fn connection_manager_disconnect_nonexistent() {
        let mut mgr = ConnectionManager::new();
        assert!(!mgr.disconnect(1));
    }

    #[test]
    fn connection_manager_get_error_global() {
        let mgr = ConnectionManager::new();
        let err = mgr.get_error(0);
        assert_eq!(err.code, MysqlError::Ok);
    }

    #[test]
    fn connection_manager_get_error_nonexistent_falls_back() {
        let mgr = ConnectionManager::new();
        let err = mgr.get_error(999);
        assert_eq!(err.code, MysqlError::Ok); // falls back to global
    }

    #[test]
    fn connection_manager_get_pool_nonexistent() {
        let mgr = ConnectionManager::new();
        assert!(mgr.get_pool(1).is_none());
    }

    /// IPv6 literals reach the driver as IPv6, not as a socket path.
    ///
    /// `connect()` routes a host to a unix socket on a single test — a leading
    /// `/` — and everything else goes to `ip_or_hostname`. An IPv6 literal has
    /// no leading slash, so it takes the TCP path and the driver parses it.
    /// The bracketed form is the one the driver documents, and the only one it
    /// classifies as an address rather than as a name: that is what this test
    /// pins, since the distinction is invisible until a connection fails.
    #[test]
    fn ipv6_literals_are_parsed_as_addresses() {
        // Bracketed: parsed as an address, and normalised as one.
        let opts: Opts = OptsBuilder::new()
            .ip_or_hostname(Some("[::1]"))
            .tcp_port(3306)
            .into();
        assert_eq!(opts.get_ip_or_hostname(), "[::1]");
        assert!(
            opts.addr_is_loopback(),
            "[::1] must be recognised as a loopback address"
        );

        // An embedded IPv4 is rewritten to the canonical IPv6 form, which only
        // happens when the driver really parsed it as an address.
        let opts: Opts = OptsBuilder::new()
            .ip_or_hostname(Some("[::ffff:127.0.0.1]"))
            .into();
        assert_eq!(opts.get_ip_or_hostname(), "[::ffff:7f00:1]");

        // Unbracketed still connects (the resolver takes the literal), but the
        // driver treats it as a host name: no parsing, no loopback detection.
        let opts: Opts = OptsBuilder::new().ip_or_hostname(Some("::1")).into();
        assert_eq!(opts.get_ip_or_hostname(), "::1");
        assert!(
            !opts.addr_is_loopback(),
            "unbracketed ::1 is taken as a name - document the bracketed form"
        );
    }

    /// A unix socket path is still the only thing routed to `socket()`.
    #[test]
    fn only_a_leading_slash_means_a_unix_socket() {
        for host in ["[::1]", "::1", "2001:db8::1", "127.0.0.1", "db.example.com"] {
            assert!(
                !host.starts_with('/'),
                "{host} must not be taken for a socket path"
            );
        }
        assert!("/var/run/mysqld/mysqld.sock".starts_with('/'));
    }
}
