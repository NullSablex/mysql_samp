# Queries

Every query in mysql_samp is **non-blocking by default**: the statement runs on a worker thread and the result reaches your script on a later tick, so the server does not freeze waiting for the database.

Two things do block, and both are deliberate and named:

- [`mysql_connect`](connection.md#mysql_connect) waits for the handshake, which is why it belongs in `OnGameModeInit` and not in a player callback.
- A call that is given [`MYSQL_SYNC`](#mysql_sync-making-one-call-block-on-purpose) in place of a callback name blocks on purpose, for the cases where waiting is worth more than the tick — schema at start-up, a migration, a one-off command.

Nothing blocks unless you wrote one of those two, and the second one says so at the call site.

**The callback is optional.** Non-blocking does not mean "you have to write a callback for everything" — every native on this page takes `callback` with a default of `""`, and passing nothing means fire-and-forget:

```pawn
// One line, no callback, no forward, no public. The server keeps running.
mysql_query(g_mysql, "UPDATE players SET last_login = NOW() WHERE id = 1");
```

That covers most of what a script does with a database: `UPDATE`, `INSERT`, `DELETE`. You only need a callback when you want to **read** the result back, because a value that arrives later has nowhere else to arrive. A failure still reaches [`OnQueryError`](errors.md) either way, so a discarded result is not a silent one.

The two exceptions are [`mysql_hash_password` and `mysql_verify_password`](security.md#password-storage): their callback is required, since the hash or the match result exists only there. Called with an empty callback they log a warning and return `false`.

## mysql_query — FIFO-ordered

```pawn
native bool:mysql_query(connId, const query[], const callback[] = "", const format[] = "", {Float,_}:...);
```

| Parameter | Type | Description |
|---|---|---|
| `connId` | int | Connection id returned by `mysql_connect` |
| `query` | string | Raw SQL statement (already escaped — use `mysql_format` to build it safely) |
| `callback` | string | Pawn public to invoke when the result is ready. Empty (`""`) means fire-and-forget |
| `format` | string | One char per variadic parameter (`d`/`i` = int, `f` = float, `s` = string) |
| `...` | variadic | Values forwarded to the callback in the order they appear |

**Returns:** `true` if the query was queued, `false` if `connId` is unknown or the submission was refused — the connection's queue is full (16 384 waiting statements) or the process could not start the query threads. A refused submission fires `OnQueryError` with `errorid` `0`, so a FIFO chain never waits on a callback that is not coming.

**Ordering guarantee.** Statements sent with `mysql_query` to the same connection **run in submission order**, one at a time, and their callbacks arrive in the same order. Each connection has its own serial queue; the queues share a pool of 8 worker threads, so a slow statement on one connection never holds back another connection. A statement that depends on the one before it is safe:

```pawn
// Fine: the INSERT runs only after the CREATE has finished.
mysql_query(g_mysql, "CREATE TABLE x (id INT)");
mysql_query(g_mysql, "INSERT INTO x (id) VALUES (1)");
```

The same queue serves [`mysql_query_file`](#running-a-sql-file), [`mysql_stmt_execute`](#prepared-statements), [transactions](#transactions) and the [ORM](orm.md), so mixing them on one connection keeps the order. Order is per connection: two connection ids are two independent queues. `mysql_pquery` skips the queue entirely.

Each connection holds at most 16 384 statements waiting; past that the submission is refused (`false` plus `OnQueryError` with `errorid` `0`) instead of the queue growing without bound.

**Which script gets the callback.** The callback runs in the script that made the call — a filterscript's query answers the filterscript, even when the gamemode has a public with the same name. If that script is unloaded first (a `gmx`, an `unloadfs`), the result is dropped: it never reaches the script loaded in its place. An error raised inside the callback is written to the log with the callback's name.

When the work is more than a sequence, these still fit better:

| What you need | Use |
|---|---|
| Schema setup, migrations, any `.sql` script | [`mysql_query_file`](#running-a-sql-file) — one call, statements in order, on one connection |
| Writes that must succeed or fail together | [`mysql_transaction_*`](#transactions) — one connection, in order, all-or-nothing |
| A read whose result decides the next statement | The callback of the read |

```pawn
mysql_query(g_mysql, "SELECT * FROM players WHERE level > 5", "OnHighLevelPlayers");

forward OnHighLevelPlayers();
public OnHighLevelPlayers()
{
    new rows = cache_get_row_count();
    printf("high-level players: %d", rows);
}
```

### Passing parameters to the callback

The `format` string declares the types; the variadics carry the actual values. The callback sees the parameters in left-to-right order.

```pawn
mysql_format(g_mysql, query, sizeof(query),
    "SELECT * FROM players WHERE id = %d", target_id);
mysql_query(g_mysql, query, "OnPlayerLoaded", "d", playerid);

forward OnPlayerLoaded(playerid);
public OnPlayerLoaded(playerid)
{
    if (cache_get_row_count() > 0)
    {
        new name[MAX_PLAYER_NAME];
        cache_get_value_name(0, "name", name);
        printf("player %d: %s", playerid, name);
    }
}
```

Callback format characters:

| Char | Pawn type | Notes |
|---|---|---|
| `d`, `i` | int | Both aliases work |
| `f` | float | |
| `s` | string | Pushed as an AMX string allocation |

Any other character logs a warning at submission time and is skipped.

### Fire and forget

Omit the callback to discard the result:

```pawn
mysql_query(g_mysql, "UPDATE players SET last_login = NOW() WHERE id = 1");
```

A failure still fires `OnQueryError`.

## MYSQL_SYNC — making one call block, on purpose

There is no synchronous native, and there will not be one: a native named
`mysql_query_sync` is copied around a gamemode until something blocks inside
`OnPlayerUpdate`. What exists instead is a value you write **where the callback
name goes**, which turns that one call — and only that one — into a blocking
call:

```pawn
mysql_query(g_mysql, "SELECT COUNT(*) AS n FROM accounts", MYSQL_SYNC);
new total = cache_get_value_name_int(0, "n");
```

The call returns when the database answers, and the result is the current cache
on the very next line. No forward, no public, and the value is available in the
same scope that asked for it.

### When it is worth it

Only when nobody is online to feel it, and the alternative is worse:

- **Schema and migrations at start-up.** The strongest case, because the
  next line of the gamemode needs the tables, and a threaded call only
  guarantees them inside its callback:

  ```pawn
  public OnGameModeInit()
  {
      g_mysql = mysql_connect(...);
      mysql_query_file(g_mysql, "schema.sql", MYSQL_SYNC);
      // From here on the tables exist. No callback chain, no race.
      return 1;
  }
  ```

- **A one-off console or admin command** where reading the answer inline keeps
  the code honest and the freeze is a few milliseconds.

### When it is wrong

**Never in anything that runs per player or per tick.** `OnPlayerConnect`,
`OnPlayerText`, a timer: the whole server stops for as long as the database
takes. On a local database that is a few milliseconds; on a remote one, or one
under load, it is the difference between a server and a slideshow. A query that
takes 2 s costs every player 2 s — measured, not estimated.

### The rules

- **It is refused inside a callback.** There, the current cache already belongs
  to the callback, and a blocking result would either shadow it or be
  unreadable — both surprises. The call is not run, `false` comes back and the
  reason is logged. Run it before the callback, or use a threaded call.
- **The result lives for the current frame.** It is freed on the next server
  tick, the same way a threaded result is freed when its callback returns.
  Read it on the lines right after the call — which is the whole point — and
  use `cache_save()` if it has to last longer. Nothing to free by hand: the
  plugin does not ask you to remember a `cache_delete`, and this does not
  become the exception.
- **One at a time within the frame.** A second blocking call replaces the
  first, and `cache_unset_active()` drops it early.
- **Errors behave the same as threaded ones.** `false` comes back,
  `mysql_errno` is set and `OnQueryError` fires, with `MYSQL_SYNC` as the
  callback name so the handler can tell where it came from.
- **Supported on `mysql_query`, `mysql_pquery` and `mysql_query_file`.** On
  `mysql_pquery` it behaves exactly like `mysql_query`, since a blocking call
  has nothing to run in parallel with. Everywhere else — prepared statements,
  transactions, the ORM, password hashing — it is refused with a message
  naming what to use instead, so it can never be mistaken for a callback that
  silently never fires.

## mysql_pquery — parallel, no ordering

```pawn
native bool:mysql_pquery(connId, const query[], const callback[] = "", const format[] = "", {Float,_}:...);
```

Same signature as `mysql_query`, same callback semantics, but **no ordering guarantee**. Callbacks fire as soon as each query finishes; the dispatcher places parallel results behind ordered ones in the same tick.

Use `mysql_pquery` when the gamemode does not care which callback runs first.

```pawn
mysql_pquery(g_mysql, "UPDATE stats SET kills = kills + 1 WHERE id = 1");
mysql_pquery(g_mysql, "INSERT INTO logs (action) VALUES ('kill')");
mysql_pquery(g_mysql, "SELECT * FROM rewards WHERE id = 1", "OnRewards");
```

## Choosing between mysql_query and mysql_pquery

| Concern | `mysql_query` | `mysql_pquery` |
|---|---|---|
| Threading | Serial queue per connection over 8 shared threads | Pool of 32 shared threads |
| Callback order | Submission order (per connection) | First done, first dispatched |
| Execution order | **Ordered** — one statement at a time per connection | **Not ordered** — concurrent |
| Typical use | Statements that depend on each other; reads whose callbacks must arrive in order | Independent UPDATE/INSERT and reads |
| Cost | A slow statement delays the later ones on the same connection | None |

Neither native creates a thread per query: both reuse a fixed set of threads started with the plugin, each with a 256 KiB stack, so a burst of queries cannot exhaust the 32-bit server's address space.

## mysql_tick — backwards compatibility

```pawn
native bool:mysql_tick();
```

Drains the threaded-query queue manually. **You do not need to call this.** Since rust-samp v3.0.0, the unified `on_tick` hook is driven by `ProcessTick` on SA-MP and by an `ITimersComponent` 5 ms timer on Open Multiplayer native mode; the plugin processes pending results automatically. `mysql_tick` is kept only so old gamemodes that called it explicitly still compile and behave.

## mysql_format

```pawn
native mysql_format(connId, dest[], max_len, const format[], {Float,_}:...);
```

`printf`-style query builder with **automatic SQL escaping** on `%s` / `%e`. Returns the byte length of the rendered string (after truncation, if any). The `connId` parameter is currently unused but kept for API compatibility — pass the connection you intend to run the query on.

| Specifier | Type | Behavior |
|---|---|---|
| `%d`, `%i` | int | Decimal integer |
| `%f` | float | 4 decimal places (`{:.4}`) |
| `%s`, `%e` | string | SQL-escaped (safe to drop into a quoted string literal) |
| `%r` | string | Raw, **not** escaped — only for trusted constants |
| `%%` | literal | Single `%` |

Any other `%x` is left as-is in the output and a single warning is logged for the whole call.

### Truncation

If the rendered string is longer than `max_len - 1` (the `-1` reserves a slot for the AMX NUL terminator), the plugin truncates at the nearest UTF-8 char boundary, logs a warning and still returns the length actually written. Old behavior aborted the native; the new behavior is deterministic and survives oversized inputs gracefully.

### Example

```pawn
new query[256];
new name[24] = "O'Brien";

mysql_format(g_mysql, query, sizeof(query),
    "SELECT * FROM players WHERE name = '%s'", name);
// Result: SELECT * FROM players WHERE name = 'O\'Brien'

mysql_query(g_mysql, query, "OnPlayerFound");
```

Combining types:

```pawn
new query[256];
mysql_format(g_mysql, query, sizeof(query),
    "INSERT INTO scores (player_id, score, name) VALUES (%d, %f, '%s')",
    playerid, 99.5, "Player1");
```

> **Rule of thumb.** Use `%s` for every string that originated outside your code. Use `%r` only for compile-time constants such as table names. Never pass user input through `%r`.

## mysql_escape_string

```pawn
native bool:mysql_escape_string(const src[], dest[], max_len = sizeof(dest), connId = 0);
```

Returns `true` on success, `false` if `dest` is too small for the escaped text — `dest` is then left untouched. Unlike the other natives that write into a buffer, this one never truncates: an escaped value cut short can end in a lone backslash, which would escape the closing quote of the query.

`connId` selects the escaping rules, which depend on the server's `sql_mode`. **Pass the real connection.** The parameter is optional purely so older code keeps compiling; the default assumes standard MySQL rules, which are wrong — and unsafe — on a server running `NO_BACKSLASH_ESCAPES`. See [Security](security.md#escape-rules).

Under the default `sql_mode`, the characters escaped are `\0`, `\n`, `\r`, `\\`, `'`, `"`, `\x1a` (Ctrl-Z). Every other byte (including `\t`, control bytes, and multi-byte UTF-8) passes through unchanged.

```pawn
new escaped[128];
new input[]  = "It's a \"test\"";
mysql_escape_string(input, escaped);
// escaped = "It\'s a \"test\""
```

**Never call `mysql_escape_string` on a string and then pass the result through `%s`** — `%s` escapes again and you end up with `\\'` instead of `\'`.

## Prepared statements

The safe alternative to escaping. Values are bound server-side over the binary protocol, so they never enter the SQL text — there is nothing to escape and nothing to get wrong. Use these for anything carrying player input.

```pawn
native mysql_stmt_new(connId, const query[]);
native bool:mysql_stmt_bind_int(stmtId, value);
native bool:mysql_stmt_bind_float(stmtId, Float:value);
native bool:mysql_stmt_bind_str(stmtId, const value[]);
native bool:mysql_stmt_bind_null(stmtId);
native bool:mysql_stmt_reset(stmtId);
native bool:mysql_stmt_execute(stmtId, const callback[] = "", const format[] = "", {Float,_}:...);
native bool:mysql_stmt_pexecute(stmtId, const callback[] = "", const format[] = "", {Float,_}:...);
native bool:mysql_stmt_close(stmtId);
```

```pawn
new stmt = mysql_stmt_new(g_mysql, "SELECT id FROM players WHERE name = ? AND score > ?");
mysql_stmt_bind_str(stmt, playerName);
mysql_stmt_bind_int(stmt, 100);
mysql_stmt_execute(stmt, "OnPlayersFound", "d", playerid);
mysql_stmt_close(stmt);
```

`mysql_stmt_execute` is non-blocking and FIFO-ordered, exactly like `mysql_query`, and the result reaches the callback through the same cache stack. `mysql_stmt_pexecute` is the parallel counterpart, matching `mysql_pquery`: no ordering guarantee, dispatched as soon as it completes. Choose between them on the same grounds as [`mysql_query` vs `mysql_pquery`](#choosing-between-mysql_query-and-mysql_pquery).

Notes:

- **Bind order matters** — values are positional, matching the `?` placeholders left to right.
- **Counts must match.** If the number of bound values differs from the number of placeholders, `mysql_stmt_execute` returns `false` and logs both numbers instead of sending a broken query.
- **`mysql_stmt_reset` keeps the statement, drops the values** — useful for bulk inserts.
- **A `?` stands for a value, never an identifier.** `SELECT * FROM ?` is not valid SQL. Build identifiers from a whitelist you control.
- **Values stay out of the logs.** Only the template with its placeholders reaches `logs/mysql.log` and `cache_get_query_string()`.
- Placeholders are counted outside of quoted strings and comments, so a literal `?` inside `'...'` or `/* ... */` is not mistaken for one.

## Transactions

Runs a group of statements atomically: `START TRANSACTION`, every step, `COMMIT`. Any failing step rolls the whole batch back and fires `OnQueryError`.

```pawn
native mysql_transaction_new(connId);
native bool:mysql_transaction_add(txId, const query[]);
native bool:mysql_transaction_add_stmt(txId, stmtId);
native bool:mysql_transaction_execute(txId, const callback[] = "", const format[] = "", {Float,_}:...);
native bool:mysql_transaction_destroy(txId);
```

```pawn
new tx = mysql_transaction_new(g_mysql);
mysql_transaction_add(tx, "UPDATE accounts SET balance = balance - 100 WHERE id = 1");
mysql_transaction_add(tx, "UPDATE accounts SET balance = balance + 100 WHERE id = 2");
mysql_transaction_execute(tx, "OnTransferDone", "d", playerid);
```

Notes:

- **There is no interactive begin/commit.** Holding a pooled connection between server ticks would leak it whenever a gamemode never reached the commit — an early `return`, a runtime error, a disconnect. Collecting the steps first avoids that entirely.
- **`mysql_transaction_execute` consumes the handle.** The ID is invalid afterwards, so a batch cannot run twice by accident.
- **The callback receives the cache of the last step**, which is where `cache_affected_rows` and `cache_insert_id` are usually wanted.
- **Use `mysql_transaction_add_stmt` for player input** — it copies a prepared statement together with its bound values.
- **No auto-reconnect retry.** Replaying a transaction after a mid-flight connection loss could re-apply steps the server already committed, so a dropped connection aborts and reports instead.
- Build a batch and change your mind? Call `mysql_transaction_destroy`.

## Running a .sql file

```pawn
native bool:mysql_query_file(connId, const path[], const callback[] = "", const format[] = "", {Float,_}:...);
```

Reads a file and runs its statements in order on one connection, non-blocking like every other query here. Useful for schema setup and migrations.

The path is resolved against the **server's working directory** — the folder holding `samp03svr` or `omp-server` — not against `scriptfiles/`. A path that does not resolve reaches `OnQueryError` with the name it tried, and `errorid` `0`, since nothing was sent to the server.

```pawn
mysql_query_file(g_mysql, "scripts/schema.sql", "OnSchemaReady");
```

The script is split on `;` **outside** string literals and comments, so a semicolon inside `'...'`, `"..."`, a backtick identifier, `-- …`, `# …` or `/* … */` does not break a statement in two. Comment-only fragments and a trailing semicolon are dropped rather than sent as empty statements.

Notes:

- **It is not a transaction.** These files are usually schema work, and DDL commits implicitly in MySQL, so wrapping them would imply an atomicity the server does not provide. If a statement fails, execution stops there and **everything before it stays applied**.
- **The error names the position** — `statement 7 of 23: …` — which matters in a file with dozens of statements.
- **The callback receives the cache of the last statement**, and `cache_get_result_count()` reports how many result sets the script produced.
- **The path is a file your gamemode opens.** Treat it as such: do not build it from player input.
- The plugin logs how many statements it is about to run, at `INFO`.

## Inspecting the queue

```pawn
native mysql_unprocessed_queries();
```

Returns `in_flight + pending_ordered.len()` — queries currently spawned on a worker thread plus queries whose results arrived but whose callbacks are blocked behind an earlier sequence.

```pawn
printf("pending queries: %d", mysql_unprocessed_queries());
```

Useful for graceful shutdown loops: keep ticking until `mysql_unprocessed_queries() == 0`.

## Result limits

| Limit | Value | Behavior on overflow |
|---|---|---|
| Rows per result | 100 000 | Drained but discarded; a warning is logged once per oversized query |
| Saved caches | 1 024 | `cache_save()` returns `0` and logs a warning |
| ORM string buffer | 4 096 chars | `orm_addvar_string` returns `false` |
