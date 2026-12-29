# Changelog

All notable changes to this project are documented in this file.

Format inspired by [Keep a Changelog](https://keepachangelog.com/). Versioning follows [Semantic Versioning](https://semver.org/). Older entries live under [`changelog/`](changelog/).

## [1.5.0] — 2026/12/29

The query pipeline moves onto rust-samp's worker pools, callbacks and handle maps. No native was added, removed or renamed, but `mysql_query` now really runs in order, and several calls that could freeze the server now have a limit. Read **Changed** before upgrading: a few behaviours a gamemode may rely on are different.

### Changed

- **`mysql_query` runs in submission order.** Each connection has one serial queue: a statement starts only after the previous one on that connection has finished, and the callbacks arrive in the same order. Until now only the callbacks were ordered — every query got its own thread and its own pool connection, so a `CREATE TABLE` followed by an `INSERT` raced. The same queue serves `mysql_query_file`, `mysql_stmt_execute`, transactions and the ORM. Order is per connection; `mysql_pquery` and `mysql_stmt_pexecute` stay unordered.
- **A fixed set of threads instead of one per query.** The ordered queues share 8 threads and `mysql_pquery` uses 32, all started with the plugin with a 256 KiB stack. A burst of queries can no longer exhaust the address space of the 32-bit server. Each connection holds at most 16 384 waiting statements; past that the native returns `false` and `OnQueryError` fires with `errorid` 0.
- **The callback runs in the script that made the call**, not in the first script that has a public with that name. A filterscript's query now answers the filterscript. A result whose script was unloaded first (`gmx`, `unloadfs`) is dropped instead of reaching the script loaded in its place, and an error raised inside a callback is logged with the callback's name.
- **`mysql_connect` waits 10 seconds at most by default.** Without `MYSQL_OPT_CONNECT_TIMEOUT` it used to wait for the operating system: measured at 134 seconds with the database host down, during which the server was frozen. It also opens 2 connections up front instead of the driver's 10; the rest of the pool opens on demand from the query threads.
- **A native on the server thread waits at most 2 seconds for a free connection.** With a small `MYSQL_OPT_POOL_SIZE` and slow queries holding every connection, `mysql_status` and similar calls waited for the whole queue to drain.
- **A `dest` buffer that is too small truncates instead of failing.** `mysql_error`, `mysql_status`, `mysql_get_charset`, `mysql_tls_cipher`, `cache_get_value*`, `cache_get_field_name` and `cache_get_query_string` cut the text on a character boundary and return `true`. `mysql_escape_string` keeps refusing: an escaped value cut short can end in a lone backslash.
- **The ORM binds only global or `static` variables.** A local is refused with `false` and a log line; before, it was accepted and the query later wrote into stack memory that belonged to something else. Every read and write checks the address against the script again.
- **rust-samp 3.6.0 → 3.7.0** (rust-samp-sdk 3.7.1, rust-samp-codegen 1.7.0), from crates.io, which provides the worker lanes, the per-script callbacks and the handle maps above.

### Added

- **Slow natives are logged.** A native that keeps the server thread for more than 500 ms is logged with its name and duration.
- **Repeated refusals are throttled.** A refused submission or an invalid callback format is logged at most once per second, followed by how many were suppressed in between.

### Fixed

- **Handle ids that wrapped around could overwrite a live handle.** Connections, statements, transactions, ORM instances, option sets and saved caches now live in handle maps that skip ids still in use, and what an unloaded script left behind is released.
- **`mysql_format` with `max_len` 0** is refused with a clear message instead of an opaque failure.
- **`cache_get_row_count` and `cache_get_field_count` document their `-1`** for "no active result" in the include.
- **The migration guide listed `mysql_query_file` and `mysql_connect_file` as removed**; both exist. The docs, the include, the examples and `CONTRIBUTING.md` now describe the ordering, timeouts, truncation and ORM rules above.

### Security

- **`serde_json` 1.0.154 → 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659)**, and the yanked `serde` 1.0.229 and `pin-project-lite` 0.2.17 left the lockfile. (`d613f27`)

`cargo audit` reports no known vulnerabilities. The informational RUSTSEC-2025-0134 warning (`rustls-pemfile` unmaintained) is unchanged from 1.4.1.

### Dependencies

- Routine updates across the Dependabot cargo groups, among them `rustls` 0.23.49, `rustls-webpki` 0.103.17, `webpki-roots` 1.0.12, `cc` 1.16.0, `thiserror` 2.0.27, `uuid` 1.30.0, `smallvec` 1.16.7, `flate2` 1.1.11, `socket2` 0.6.7 and the TOML parser family. (#85, #88, #91, #93–#95, #100, #102, #111, #114, #118, #119)

### CI / tooling

- **One path-filtered CI entry point.** `ci.yml` maps the diff to the checks it affects (Rust, Pawn encoding, docs, audit, CodeQL) and skips the rest; a final `CI` job is the only required status. Release Drafter left (the release notes come from this file) and Scorecard no longer runs on every push.
- **The Rust toolchain is pinned** in `rust-toolchain.toml`, now at 1.101.0, so a new Rust release cannot break unrelated PRs; Dependabot proposes each bump. (#103, #120)
- **The documentation site moved from MkDocs Material to Zensical** (now 0.1.8). (#96, #99, #104, #109, #113, #116, #121)
- **Issues and PRs are labelled automatically** by type, area and path, from `.github/labels.json`.
- Action pins refreshed. (#86, #89, #90, #92, #98, #101, #107, #112, #115, #117)

## [1.4.1] — 2026/10/23

Dependency-only patch release. There are no Pawn API or behaviour changes; the update closes two TLS certificate-validation advisories published after 1.4.0 and refreshes the dependency and CI pins accumulated since that release.

### Security

- **`rustls-webpki` 0.103.15 → 0.103.16 (RUSTSEC-2026-0382).** Certificate path building could accept a distrusted intermediate when the same certificate was also presented as an end entity. The patched release applies distrust constraints consistently, so a chain through a revoked intermediate is rejected. (#83)
- **`webpki-roots` 1.0.9 → 1.0.10 (RUSTSEC-2026-0381).** The bundled Mozilla root store still permitted trust paths through distrusted emSign intermediate certificates. The refreshed store removes those paths. (#83)

`cargo audit` reports no known vulnerabilities after these updates. The existing informational `rustls-pemfile` maintenance warning remains, as described under Known advisory below.

### Changed

- **`mysql` 28.0.3 → 28.0.4 in the lockfile**, and the manifest's minimum accepted version moves from 28.0.0 to 28.0.4 so a fresh resolution cannot select a driver older than the version shipped here. (#80, #83)
- Routine Rust dependency updates across the two Dependabot cargo groups and the final security refresh: `arc-swap`, `cc`, `crc32fast`, `deranged`, `equivalent`, `find-msvc-tools`, the ICU4X 2.4 family, `libc`, `num_threads`, `rustls`, `rustls-webpki`, `serde_json`, `smallvec`, `syn`, `tinystr`, the TOML parser/editor family, `unicode-ident`, `uuid`, `webpki-roots`, `yoke` and `zerovec`. (#69, #80, #83)
- Documentation dependencies were refreshed by moving `pymdown-extensions` from 12.1 through 12.2 to 12.3. (#68, #79)

### CI / tooling

- **CodeQL 4.38.3 → 4.39.0** for initialization, analysis and SARIF upload, keeping all three workflow stages on the same pinned revision. (#71, #72, #74, #81)
- Refreshed immutable action pins for `Swatinem/rust-cache` 2.9.2, `softprops/action-gh-release` 3.0.3 and `ossf/scorecard-action` 2.4.4; the tags stay the same, but their upstream release SHAs moved. `taiki-e/install-action` advances from 2.87.27 to 2.87.29. (#70, #73, #81, #82)

### Known advisory

One informational warning remains and is unchanged from 1.4.0:

- **RUSTSEC-2025-0134** — `rustls-pemfile` is unmaintained. The maintained `rustls-pki-types` performs the underlying work, while `mysql` still depends on this wrapper. Removing it here would require replacing or forking the driver, or giving up TLS.

## [1.4.0] — 2026/10/11

Built on rust-samp v3.6.0, now from crates.io. Additive on the Pawn side: four natives and one constant are new, nothing was removed or renamed, so 1.3.0 gamemodes compile unchanged. **One behaviour did change** — `OnQueryError` used to hand its arguments over in the wrong order, and now hands them over as the forward declares. Read the first entry under Fixed before upgrading if you handle that forward.

### Added

- **`MYSQL_SYNC` — one call blocks, on purpose.** Everything stays non-blocking by default. Writing `MYSQL_SYNC` where the callback name goes makes *that* call wait for the database and leaves the result readable on the next line, with no forward and no public:

  ```pawn
  mysql_query(g_sql, "SELECT COUNT(*) AS n FROM accounts", MYSQL_SYNC);
  new total = cache_get_value_name_int(0, "n");
  ```

  It is a value and not a native because a native called `mysql_query_sync` gets copied into `OnPlayerUpdate`; a value written at the call site states the intent where the cost is paid. It could not be a new argument either: Pawn refuses any parameter after `{Float,_}:...`, and putting one before the callback would break every existing call.

  The rules that keep it honest: **refused inside a callback**, where "the current cache" already means the callback's own and a blocking result would either shadow it or be unreadable; **freed at the next server tick**, the same guarantee the threaded path gets from its callback returning, so nothing has to be freed by hand; and **refused, out loud, on every native that cannot honour it** — prepared statements, transactions, the ORM and password hashing — because otherwise the value would pass for a callback name that never fires and the call would silently become fire-and-forget. Supported on `mysql_query`, `mysql_pquery` and `mysql_query_file`, which is where schema work at start-up lives.

- **`mysql_tls_active(connId)` and `mysql_tls_cipher(connId, dest[], max_len)`** — what the handshake actually settled on, rather than what `MYSQL_OPT_SSL` asked for. Both read a value captured once when the connection opened, so neither costs a query. An unencrypted session writes an empty cipher and returns `false`: that is the answer, and the return value separates it from an unknown connection id.

- **`mysql_limit_set(limit, value)` and `mysql_limit_get(limit)`** — the three memory caps stop being hardcoded. `MYSQL_LIMIT_SAVED_CACHES` (1024), `MYSQL_LIMIT_RESULT_ROWS` (100000) and `MYSQL_LIMIT_ORM_STRING_LEN` (4096) can be raised by a job that genuinely needs more or lowered on a tight machine. Global rather than per connection, because the memory being protected is the server's. A value must be positive: `0` is refused rather than read as "unlimited", since unlimited is the state these exist to prevent, and lowering a cap keeps what is already held instead of discarding a gamemode's data mid-round.

- **`${NAME}` in the connection file.** `mysql_connect_file` already kept the password out of the gamemode; now the file can name the secret instead of holding it, so a stolen copy is worth nothing on its own:

  ```ini
  password = ${MYSQL_PASSWORD}
  ```

  An unset name expands to nothing and logs which one was missing — sending the literal `${MYSQL_PASSWORD}` would fail as "access denied" and send the operator looking in the wrong place. Only `${...}` is a reference, so a password containing a dollar sign keeps working.

### Fixed

- **A burst of queries could kill the server, and could stall the FIFO queue for good.** Submitting 2000 queries in one tick aborted the process with `memory allocation of 4194304 bytes failed`, and the cause is specific to this architecture: a worker thread per query, with the default 8 MiB stack, inside a **32-bit** server. A few hundred live workers exhaust the address space, and the allocation that fails next takes the process with it.

  Two things were wrong, and both are fixed. Workers now get a **256 KiB stack** — a worker opens a connection, runs one statement and builds a cache, it does not recurse — which moved the ceiling from roughly 1700 workers to past 9000 measured. And a refused thread is no longer a panic: `thread::spawn` panics when the OS says no, which the native wrapper caught and turned into a lost submission — lost *including its sequence number*, so every ordered callback queued behind it would have waited forever. The failure is now an ordinary failed result: the sequence is accounted for, `OnQueryError` fires, and the native returns `false`.

  The submission natives also report that refusal honestly now. `mysql_query`, `mysql_pquery`, `mysql_query_file`, `mysql_stmt_execute`, `mysql_stmt_pexecute`, `mysql_transaction_execute` and the ORM CRUD natives returned `true` whenever the connection id was valid; they return what the submission actually did.

  Measured after the fix: 9000 queries submitted in one tick, 9000 callbacks delivered, submission order intact, nothing left in flight.

- **`OnQueryError` delivered its five arguments in reverse.** The forward is declared `OnQueryError(errorid, error[], callback[], query[], connId)`, and a gamemode received the connection id as `errorid`, the query text as `error`, the error message as `query`, and the MySQL code as `connId`. The cause was in the dispatch: `exec_public!` pushes its arguments in reverse — the AMX stack convention — so the order listed in the call is the order the public receives, and the code listed them backwards as if it had to invert them by hand. Present since 1.0.0. **Anyone handling this forward was reading the wrong fields and should check their handler.** (#56)

- **Requesting TLS on a loopback host ran in plaintext.** `MYSQL_OPT_SSL = 1` against `127.0.0.1` reported success while `Ssl_cipher` came back empty. The driver's `prefer_socket` defaults to true and, after the handshake, moves a *loopback* connection onto the server's unix socket — where it secures nothing. The two conditions met on the most ordinary local setup there is. Asking for TLS now switches that optimisation off; without TLS it stays, which is where it helps. Verified against MariaDB 11.8: `TLS_AES_256_GCM_SHA384` where there used to be an empty string.

- **`rustls` 0.23.43 → 0.23.45 (RUSTSEC-2026-0285).** TLS 1.3 handshake messages were accepted across encryption level boundaries. The transcript stays authenticated, so a network attacker cannot alter or complete a handshake; the practical effect is a peer being able to send in cleartext what should have been encrypted without rustls refusing. (#41)

- **Driver errors reached Pawn with Rust internals attached.** A missing table arrived as `MySqlError { ERROR 1146 (42S02): Table 'db.t' doesn't exist }` — the variant name wrapping the server's own message. Both the query path and the connection path now pass the server's message through on its own. (#56 and this release)

- **`mysql_query_file` failed without telling the caller.** An unreadable file or one with no statements was a log line and a `false` return — which the callback-free form, the one the documentation recommends for schema, never sees. It now also fires `OnQueryError`, with the path in place of the query so the message names the file, and `errorid` `0`, as documented for a failure that never reached the server. (#56)

### Changed

- **rust-samp moves from a git tag to crates.io, and on to `3.6.0`** — whose `mainthread` queue now carries results back from the worker threads. The move to the registry also clears a long-standing oddity: the `v3.5.0` tag declared `version = "3.4.0"` in its own manifest, so the lockfile recorded 3.4.0 pointing at the v3.5.0 tag.

  **The plugin's own result channels are gone.** A finished query, or a finished Argon2id hash, posts a job that hands the result to the plugin; the SDK drains that queue immediately before `on_tick`, so the dispatch still happens in `on_tick` and nothing arrives a tick later than it used to. The ordering stays ours: jobs run in completion order, so the FIFO sequence buffer is still what puts `mysql_query` callbacks back in submission order.

  Handing over and dispatching had to be separate steps, not a matter of taste. `post_with` documents that calling into Pawn from inside the job is not allowed, and the reason applies here exactly: a `public` re-entering one of these natives would take a second `&mut` to the same plugin, since `#[native]` resolves the plugin with `plugin::get` rather than the guarded `plugin::with_instance`. `post_with_amx` splits the two, but hands the script its reply only after the plugin borrow has ended — too late to hold a result cache across the call. Buffering in the job and dispatching in the tick satisfies both.

- **`mysql` 28.0.0 → 28.0.3**, plus a large round of transitive updates. The 28.0.3 bump is the one that matters: it requires `lru` 0.18, which is how **RUSTSEC-2026-0253 stopped applying** — the fix had been merged upstream since 2026/09/21 and no `cargo update` could reach it while the driver still asked for `0.16`. The lockfile now carries `lru` 0.18.5. (#38, #45, #62, #64)
- Routine dependency and action bumps: the `github-actions` group in five rounds, `pymdown-extensions` and `urllib3` in the docs requirements, and the cargo group — `lru`, `sha1`, `num-bigint`, `wasip2`, `windows-sys`, `derive_utils` and `io-enum` among them. (#39, #40, #44–#54, #61–#66)

- **A closing sweep over the lockfile and the workflows**, so the release does not ship pins that were already stale when it was tagged. `cargo update` moved ten transitive crates — `cc`, `generic-array`, `powerfmt`, `serde` and its two companions, `twox-hash`, `uuid` and `zeroize`; seven pinned actions were re-pinned to their current releases (`upload-artifact` v7.0.2, `codeql-action` v4.38.3, `scorecard-action` v2.4.4, `install-action` v2.87.27, `action-gh-release` v3.0.3, `rust-cache` v2.9.2, `release-drafter` v7.10.0), SHA and `# vX.Y.Z` comment together, since a comment that drifts from its SHA is worse than no comment.

- **`argon2` stays on 0.5, deliberately.** 0.6.0 is out and it is a breaking change in exactly the place that must not break quietly: the `std` feature is gone, `SaltString` and `OsRng` moved, `hash_password` changed signature and `PasswordHash` is deprecated. Hashes already written by `mysql_hash_password` have to keep verifying across the bump, and proving that belongs in a pull request of its own rather than riding along with a release.

### CI / tooling

- **Dependabot now tracks transitive crates** (`allow: dependency-type: all`). Almost nothing the plugin ships is in `Cargo.toml` — `rustls` arrives through `mysql`, like most of the lockfile — so the default of watching only the manifest is what let RUSTSEC-2026-0285 sit there until an unrelated pull request went red. A patched version now arrives as an ordinary lockfile bump and goes through `cargo audit` on the way in. A second group exists because a group applies to version updates unless it says `applies-to: security-updates`. (#43)

- **The security audit also runs weekly**, and on that schedule `rustsec/audit-check` opens an issue instead of failing a pull request. An advisory published against a crate already in the lockfile arrives on the RustSec database's clock, not on ours; waiting for someone to open a PR turned that into a red check on whoever happened to be there. (#41, #43)

- **Two tests that pin what used to be invisible.** `tests/inc_natives.rs` compares the `initialize_plugin!` list against the include in both directions, so a native registered but never declared — which builds fine and is simply unreachable from Pawn — fails the build instead. `tests/inc_encoding.rs` keeps the includes pure ASCII. rust-samp 3.5.0 can also emit the authoritative list at runtime with `SAMP_PAWN_INCLUDE=/path.inc`, which is how the comparison was checked by hand: 58 declarations plus 17 commented `raw` ones, matching the 75 the include declared.

- **Community files the repository was missing**: `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, issue templates and a pull request template. `SECURITY.md` was added with a private reporting channel and later corrected — its "supported versions" table listed ranges that matched no actual release, and is now one sentence pointing at the releases page. (#57, #58)

### Documentation

- **The API reference is generated from the includes.** [`api-reference.md`](https://nullsablex.github.io/mysql_samp/api-reference/) was a hand-written set of tables listing every native, its type and a one-line description — the same information the includes already carry beside each declaration, kept in step by hand. It is now produced by `scripts/gen_natives_page.py` on every docs build: natives, the forward, the documented constants and the enumerations with their values, each with its signature, its open.mp alias, its parameters and its return. The page keeps its URL, and the hand-maintained copy is gone. Two comment formats are read: JavaDoc, which the includes here use, and pawndoc (`<summary>`, `<param name="">`, `<returns>`), which a project is likely to meet in includes it pulls in. A `--selftest` covers both against fixtures, and `--check` fails the docs build if an entry has no documentation block.

- **`@example` in a doc block becomes a code block on the page**, and the three natives that accept `MYSQL_SYNC` now carry one, so how to make a call blocking is visible where the native is documented instead of only on the queries page. Native names inside comments are rewritten when the open.mp include is generated, so the same example reads `mysql_query` in one file and `MySQL_Query` in the other.

- **The documentation site carries a database icon** in the header and in the browser tab, in place of the theme's default cloud. The SVG is committed rather than pulled from the theme at build time, so a theme update cannot change it underneath.

- **The includes say more where it counts.** The two prepared-statement natives state that they do not accept `MYSQL_SYNC` rather than leaving it unsaid, and `MYSQL_SAMP_VERSION` carries a doc block explaining that `build.rs` stamps it from `Cargo.toml` and that comparing it at start-up is how a gamemode catches an include left behind by an upgrade. Both reach an editor's hover as well as the page.

- **The callback is optional, and the docs now say so where people read.** Nothing forces a callback on a write: `mysql_query(conn, "UPDATE …")` is one line. That was documented in a subsection at the bottom of one page while the opening sentence and all eleven examples implied the opposite, which is where the complaint that the plugin "makes you write callbacks for everything" came from. (#55)

- **FIFO orders callbacks, not execution.** `mysql_query` dispatches callbacks in submission order, but each statement runs on its own connection, concurrently — a `CREATE TABLE` followed by an `INSERT` races and the insert fails. The comparison table recommended `mysql_query` for exactly that. It now points at `mysql_query_file` and transactions, the two things that actually serialise, and two examples were added for the callback-free and ordering cases. (#55)

- **Things the plugin guarantees that were never written down**: that `mysql_connect` blocks (≈10 ms locally, ≈70 ms with TLS) while every query does not; that TLS fails closed, so a server without encryption fails the connect instead of continuing in the clear; that `mysql_query_file` resolves its path against the server's working directory and not `scriptfiles/`; and that binary columns cannot travel in a Pawn string — a `VECTOR` reads back empty because its bytes start with a zero, so `VEC_ToText()` and `HEX()` are the way through.

- **IPv6 is supported, in brackets.** `[::1]` is parsed and validated as an address; without brackets it is taken as a host name, which usually still connects but validates nothing. (#42)

### Known advisory

One is left, it is informational, and it is not resolvable here:

- **RUSTSEC-2025-0134** — `rustls-pemfile` is unmaintained. The code that actually runs is the maintained `rustls-pki-types`; the flagged crate is a thin wrapper over it. The `mysql` crate still depends on the wrapper, including on its own master, so there is not even an unreleased fix to wait for. Dropping it here would mean giving up TLS or forking the driver.

## [1.3.0] — 2026/09/07

Built on rust-samp v3.5.0. Additive release: no Pawn native was removed or renamed, so 1.2.0 gamemodes compile unchanged.

### Added

- **open.mp naming style** — a second include, `<mysql_samp_omp>`, exposes every native under open.mp's `Prefix_PascalCase` convention: `MySQL_Connect`, `MySQL_Query`, `Cache_GetRowCount`, `ORM_Create`, `MySQL_TransactionExecute`, `MySQL_HashPassword`, and so on. Each name is a Pawn alias (`native MySQL_Connect(...) = mysql_connect;`) to the real snake_case native, so there is **no runtime cost and no change on the plugin side** — the same `.so`/`.dll` serves both. Include `<mysql_samp>` for the original style or `<mysql_samp_omp>` for the styled one — they are alternatives, not layers, so pick one per script. The styled include is self-contained (it carries its own copy of the `MYSQL_OPT_*` enums and the `OnQueryError` forward) and is generated from the base by `build.rs` on every build, so the two can never drift: a native, enum or constant added to the template appears in both automatically. (#34)
- **JavaDoc on every native and on `OnQueryError`.** The include now documents each entry with a `/** */` block (`@param` / `@return`) — the style PawnPro surfaces on hover and autocomplete, and clearer than an XML doc comment. Short and to the point: one line of description, one `@param` per argument, one `@return`. The blocks flow into both includes from the same source. (#36)

### Fixed

- **`rust/cleartext-logging` alerts from CodeQL, closed at the actual sink.** These are false positives — the password never reaches a log in any version — but they were fixed in code rather than dismissed (dismissal is repo state that decays as lines move). It took three passes, because the first two aimed at the wrong place. #33 replaced the free-form failure `String` with a fixed `PasswordFailure` enum; #36 stopped two infrastructure `Logger::error` calls from interpolating the callback name. Four alerts survived both, and reading the SARIF code flow explains why: the reported sink was never a log call at all. It is `info.params` in `process_pending_passwords`. CodeQL's generated model for the `smallvec` crate marks `<alloc::vec::Vec ...>::insert` as a `log-injection` sink, so every `params.insert(0, ..)` fed by a value reached from `self.passwords.poll_results()` — flagged sensitive by the `password` name heuristic, though what flows is an Argon2id PHC hash or a `bool` — raised one alert. Four inserts, four alerts. The callback's first argument is now built once and the parameter vector rebuilt with `push` + `append` instead of `insert(0, ..)`, which is what `insert` at index 0 does internally anyway; behaviour is unchanged. Copilot Autofix has nothing to offer on these: asked for a suggestion it returns `error` / `no suggested fix found`, because the fix it knows how to write is redacting a log call and the flagged expression is a `Vec` insert. (#33, #36, #37)
- **Releases now ship both includes.** `mysql_samp_omp.inc` was added in #34 but the release workflow still staged and uploaded only `mysql_samp.inc`, so the open.mp-styled include existed in the repository and in no release. Both are staged, listed in the release body and attached to the tag. (#37)

### Changed

- **Upgraded to rust-samp v3.5.0** (from v3.4.0). A feature release on the SDK side, all of it additive: AMX opcode numbering and a computed-goto decoder, call-stack walking, ranged `read_cells` / `read_bytes`, `Amx::hlw()`, `AmxDbg::function_address` — debugger tooling extracted from the PawnPro Debugger. Nothing this plugin calls changed signature or behaviour, so the upgrade is a tag bump and a lockfile update; it is here so the plugin tracks the current SDK rather than lagging a release behind. (#37)
- **`build.rs` now declares its real inputs** (`cargo:rerun-if-changed` on the template, the script and the manifest). Editing a generated `.inc`, an example, or a doc no longer re-runs the build script or invalidates the Rust test cache — only a change to the template, `build.rs`, or `Cargo.toml` triggers regeneration. A clean build (releases) still stamps the current `BUILD_*` banner values.
- **Dropped the `proc-macro-error2` dependency** by updating `mysql_common` 0.37.1 → 0.37.3 (lockfile only), which clears a Rust future-incompatibility warning. The crate sat three levels down under `mysql` and never affected the shipped binary. (#20)
- **Example and benchmark files are now pure ASCII.** Em-dashes and an arrow in the `.pwn`, `.sql` and `.ini.example` comments became `-` and `->`, so a Pawn file opened or compiled as latin-1 no longer shows garbage. Comments only; every example still compiles. (#35)

### CI / tooling

- **Encoding guard for the Pawn sources.** The SA-MP and open.mp compilers read `.inc` / `.pwn` files as bytes, not UTF-8, so a stray accented character or typographic dash reaches the server as mojibake instead of failing loudly at compile time — the cleanup in #35 fixed the files, this keeps them fixed. The rules: pure ASCII, no UTF-8 BOM, no stray control bytes (CR, NUL — tab and LF allowed), and the generated `mysql_samp.inc` still matching its template with the current version substituted. They run in two places, with different scopes on purpose. The `Encoding` workflow (`.github/workflows/encoding.yml` → `.github/scripts/check_pawn_encoding.py`, standard library only, `permissions: {}` at the top level with `contents: read` on the single job) covers both includes plus **everything** under `examples/` and `benchmark/` — not only the `.pwn` scripts but `schema.sql`, `setup.sql` and `mysql.ini.example`, which the plugin itself reads through `mysql_query_file` and `mysql_connect_file`; the listing is opt-out (`.md` only), so a new fixture is covered the day it is added. `tests/inc_encoding.rs` covers only the three includes, which are build output of the crate, so that editing an example never hinges on the Rust suite. (#37)
- **Documentation covers both includes.** README, `docs/index.md`, `docs/installation.md`, `docs/api-reference.md`, `examples/README.md` and `CHECKLIST.md` were written when there was a single include. They now state the choice explicitly — `<mysql_samp>` for snake_case, `<mysql_samp_omp>` for `Prefix_PascalCase`, alternatives rather than layers, one per script — and the API reference notes that its snake_case listing describes both. (#37)
- **Dropped the GitHub Pages custom domain.** `docs/CNAME` is gone and `site_url` in `mkdocs.yml` points at `https://nullsablex.github.io/mysql_samp/`, so the published site and its canonical URLs agree. (#37)
- CodeQL moved from the default to the advanced setup, so every commit is scanned. (#30)
- Dependabot updates are grouped into one PR per ecosystem (github-actions, cargo, pip). (#29)
- Routine dependency and action bumps: `mkdocs-material`, `pymdown-extensions`, `taiki-e/install-action`, `github/codeql-action`, `actions/checkout`, `actions/setup-python`, `actions/cache`, `Swatinem/rust-cache`. (#16–#32)

### Known advisories

Both are informational and neither is resolvable here — each is pinned behind the `mysql` crate's version requirements, and Dependabot will pull the fix once upstream loosens them:

- **RUSTSEC-2025-0134** — `rustls-pemfile` is unmaintained. The code that actually runs is the maintained `rustls-pki-types`; the flagged crate is a thin wrapper over it.
- **RUSTSEC-2026-0253** — `lru` is unsound in `LruCache::pop` if a key's `Drop` panics. The driver's cache keys are strings/ints, whose `Drop` never panics, so the trigger is unreachable in practice.

## [1.2.0] — 2026/08/05

Built on top of [rust-samp v3.4.0](https://github.com/NullSablex/rust-samp). No Pawn-visible API was removed or renamed.

### Security

Three issues, all present since the feature they affect was introduced. **Read the first two if you use `MYSQL_OPT_SSL` or interpolate player input into queries.**

- **`MYSQL_OPT_SSL` never encrypted anything.** The `mysql` crate was built with the `default-rust` feature, which — despite the name — enables no TLS backend at all. Without one the crate's `make_secure` is a `panic!` stub, so enabling SSL aborted the connection rather than securing it. v1.1.1 announced these options as wired through "(rustls)"; that was wrong. **If you enabled `MYSQL_OPT_SSL` on an older build, your traffic was never encrypted** — treat those credentials as exposed.

  `rustls-tls-ring` is now enabled and TLS was verified end to end against MariaDB 11.8: the server's completed-handshake counter advances for each connection, and with the default `MYSQL_OPT_SSL_VERIFY_CERT` a self-signed certificate is rejected with `invalid peer certificate: UnknownIssuer` rather than silently falling back.

  Note that TLS is not available over a unix socket — a host starting with `/` has nothing to encrypt. Use a TCP host if you need it.

- **SQL injection under `sql_mode=NO_BACKSLASH_ESCAPES`.** `mysql_escape_string`, `mysql_format` and the ORM escaped `'` as `\'`. Under that mode the backslash is not an escape character, so `\'` is a literal backslash followed by a *live* quote and a crafted value breaks out of the literal. Because the driver always enables `CLIENT_MULTI_STATEMENTS` (the crate forbids disabling it), that escape is enough to append a second statement. The escaping mode is now detected per connection from the server's `sql_mode` and switches to quote doubling, matching `mysql_real_escape_string`. Verified live against MariaDB with `sql_mode=NO_BACKSLASH_ESCAPES`: the plugin logs the mode switch, `mysql_escape_string("O'Brien")` yields `O''Brien`, and an injection payload aimed at that mode stays contained inside the string literal.
- **ORM string values were double-encoded.** `read_string` mapped each AMX byte to a `char`, i.e. decoded the value as Latin-1 and re-encoded it as UTF-8. The two bytes of `é` became the four of `Ã©`, silently corrupting every non-ASCII value written through the ORM. It now decodes as UTF-8, matching the `SET NAMES utf8mb4` the connection already uses. **Rows already written with the old build stay corrupted** and need fixing at the database level.
- **Statement and transaction handles leaked.** Neither manager released anything on script unload or connection close, so a gamemode restart — routine during development — left every handle ever created in memory, growing without bound across restarts. Both are now reclaimed in `on_amx_unload` (like the ORM already was) and on `mysql_close`, which also drops handles that could never execute again.
- **Prepared statements returned nothing for any numeric column.** `Row::get::<Option<String>>` goes through `from_value`, which **panics** on a failed conversion. Over the text protocol every value arrives as bytes, so it never fired — but a prepared statement uses the binary protocol, where an `INT` arrives as `Value::Int` and `String` does not accept it. The worker thread died silently: no rows, no callback, no error, no log line. Any `mysql_stmt_execute` selecting a number was affected, which is most of them. Values are now converted explicitly, rendering numbers the way the text protocol does so a column reads the same either way. Found by running against a real server; no unit test could have caught it.
- **`mysql_format` ignored its `connId`.** The argument was parsed and discarded, so per-connection escaping rules could not be applied even in principle. It is now used.

### Added

- **Prepared statements** — `mysql_stmt_new`, `mysql_stmt_bind_int` / `_float` / `_str` / `_null`, `mysql_stmt_reset`, `mysql_stmt_execute`, `mysql_stmt_close`. Values are bound server-side over the binary protocol instead of being pasted into SQL text, so no escaping is involved and a value can never be reinterpreted as syntax. This is the structural fix for injection — prefer it over `mysql_format` for anything carrying player input. `mysql_stmt_execute` rejects a mismatch between bound values and `?` placeholders, naming both counts.
- **Transactions** — `mysql_transaction_new`, `mysql_transaction_add`, `mysql_transaction_add_stmt`, `mysql_transaction_execute`, `mysql_transaction_destroy`. Steps are collected and then run as one unit on a single connection (`START TRANSACTION` … `COMMIT`); any failing step rolls the batch back. Deliberately batch-based rather than an interactive begin/commit: holding a pooled connection across ticks would leak it whenever a gamemode never reached the commit. `mysql_transaction_execute` consumes the handle so a batch cannot run twice.
- **Argon2id password hashing** — `mysql_hash_password` and `mysql_verify_password`, both non-blocking on a bounded worker pool (`min(cpus, 4)` threads, 512-job queue). The pool is bounded on purpose: Argon2id costs ~19 MiB per concurrent hash, so a thread per request would let a login flood allocate gigabytes. Both natives return `false` when the queue is saturated. Argon2id is deliberately slow and memory-hard, which is exactly why it cannot run on the server thread. Output is a PHC string (`$argon2id$v=19$m=...`, ~100 chars) with its own embedded random salt — store it as-is in a `VARCHAR(255)`, do not add a salt of your own. Verification reads the parameters back from the stored hash, so old hashes keep working when the defaults change.
- **Mutual TLS** — `MYSQL_OPT_SSL_CERT` and `MYSQL_OPT_SSL_KEY`. Supplying only one of the two logs a warning instead of silently ignoring it.
- **`MYSQL_OPT_SSL_VERIFY_CERT`** (default on) — turning it off accepts any certificate and skips the hostname check. Encrypted but trivially machine-in-the-middled; it warns on every connect. `MYSQL_OPT_SSL_CA` is the correct fix for a self-signed server.
- `mysql_escape_string` gained an optional trailing `connId` so it can apply the right escaping rules. Existing calls keep compiling.
- **Not-affiliated disclaimer** in the README and the docs home, making explicit that this is an independent project with no connection to SA-MP, open.mp, or the MySQL plugin by BlueG / maddinat0r that the checklist compares against.
- **OpenSSF Scorecard badge** in the README.
- **`examples/` folder** — 11 self-contained `.pwn` scripts plus a README covering how to compile them and where to drop the binary on each server. Connection, threaded and parallel queries, `mysql_format`, ORM, TLS, `OnQueryError`, and the four new ones for this release: [`08_prepared_statements.pwn`](examples/08_prepared_statements.pwn), [`09_transactions.pwn`](examples/09_transactions.pwn) and [`10_password_hashing.pwn`](examples/10_password_hashing.pwn). [`11_config_and_scripts.pwn`](examples/11_config_and_scripts.pwn) covers `mysql_connect_file`, `mysql_query_file` and multiple result sets, with the companion `mysql.ini.example` and `schema.sql`. `06_ssl.pwn` was rewritten for the TLS options above, including the warning about older builds.
- **`CODEOWNERS`** for review routing.
- **`mysql_stmt_pexecute`** — parallel counterpart of `mysql_stmt_execute`, mirroring `mysql_pquery`. Without it, moving a `mysql_pquery` call to prepared statements silently gave up parallelism.
- **`mysql_connect_file(const path[] = "mysql.ini", options = 0)`** — reads host / user / password / database from a `key = value` file, keeping credentials out of a gamemode source that is usually in version control. Options stay with `mysql_options_new`, so there is one place to look for tuning. Parse errors name the offending *key*, never a value.
- **`mysql_query_file`** — runs a `.sql` file's statements in order on one connection, non-blocking like everything else. Split on `;` outside string literals and comments, so a semicolon inside `'...'` or `/* ... */` does not break a statement in two. Deliberately **not** transactional: DDL commits implicitly in MySQL, so a transaction would imply an atomicity the server does not provide. A failure names which statement failed and stops there.
- **Multi-result sets** — `cache_get_result_count` and `cache_set_result`. A stored-procedure `CALL` or a script produces several result sets; previously only the first was reachable. Every `cache_*` reader reports on the selected set, which stays at index 0 unless changed, so single-set queries behave exactly as before. `cache_save` copies every set, not just the selected one.
- **`MYSQL_OPT_POOL_SIZE`** — caps how many connections the pool may open (the driver defaults to a maximum of 100).
- **Log rotation.** `logs/mysql.log` now rotates into `logs/archive/mysql.log.{N}.gz` once it passes 50 MB, gzipping each archive. Archives are never deleted by the plugin — cleanup stays with the operator, or `MYSQL_SAMP_LOG_ROTATION_KEEP` prunes automatically. Compression reuses the `flate2` the MySQL driver already pulls in, so it costs no new dependency.
- **Environment overrides for the log pipeline.** `MYSQL_SAMP_LOG_LEVEL`, `_DIR`, `_FILE`, `_ROTATION_MB`, `_ROTATION_KEEP`, `_NO_ROTATION`, `_NO_BANNER` and `_COMPRESS` retune logging without rebuilding the plugin. `mysql_log()` still overrides the level at runtime.
- The startup banner is now written to `logs/mysql.log` as well as the console, marking where each restart begins in a rotated log.
- The log file is flushed explicitly on plugin unload, so the tail is not lost if the process exits before the OS syncs the handle.

### Changed

- **Upgraded to rust-samp v3.4.0.** Brings SDK-side hardening that applies to this plugin directly: `Allocator` now rewinds the VM stack as well as the heap on drop, so a partially-pushed callback argument list in `callback.rs` can no longer leave the AMX stack unbalanced; `UnsizedBuffer::into_sized_buffer` clamps requested sizes to the VM data region; and `AmxString::to_bytes` no longer panics on a corrupted length.
- **File logging now uses the SDK's turnkey logger** instead of the hand-rolled writer. The console/file split is preserved — short, sanitized lines on the server console, full detail only in the file — by keeping the two channels separate: the SDK logger owns the file (`also_to_server(false)`), while the console is driven by `samp::plugin::logger()` converted into a standalone sink.
- Levels in `logs/mysql.log` are now written as `WARN` rather than `WARNING`.
- **Corrected the open.mp native-component registration instructions.** Native components are auto-discovered from the `components/` folder — the folder *is* the registration and no `config.json` entry is needed. Only legacy plugins must be declared under `pawn.legacy_plugins`. The old instructions told everyone to add an entry that does nothing. Fixed in the README, `docs/installation.md`, the examples README and the 1.1.0 changelog entry.
- **Release notes are now assembled by the workflow** from the matching `## [X.Y.Z]` section of this file, plus the `New Contributors` / `Full Changelog` appendix from the GitHub API and an artifacts footer. `RELEASE.md` was dropped as a drift hazard, as was the duplicated root `CNAME` (only `docs/CNAME` is deployed). Version literals were stripped from `CHECKLIST.md` and `docs/api-reference.md` so `Cargo.toml` stays the single source of truth.
- **Build: new toolchain requirements, because the TLS backend compiles C.** Until now the Linux build was pure Rust; `ring` changes that.
  - The **Linux i686 target needs 32-bit C support** (`gcc-multilib` / `glibc-devel.i686` / `lib32-glibc`). Both build scripts now check `gcc -m32` up front and name the package, since cc-rs otherwise fails with an opaque missing-header error. `scripts/build-windows.sh` checks this inside WSL as well and points at `--docker` as the alternative.
  - **Cross-compiling the `.dll` from Linux needs `llvm-lib`**, which cargo-xwin does not ship. `scripts/build-linux.sh` locates it under `/usr/lib/llvm-*/bin` automatically.
  - Building **on** Windows needs neither: MSVC's `lib.exe` does the archiving and `ring` ships pre-assembled objects, so NASM is not required.

### Removed

- `chrono` dependency — log timestamps come from the SDK logger.

### Security & governance

Supply-chain hardening of the repository itself. None of this changes the shipped plugin, but it constrains what a compromised dependency or workflow step can do.

- **Every GitHub Action is pinned by commit SHA**, with a trailing `# vX` comment so the intent stays readable. A mutable tag can be repointed at new code by whoever controls the action; a SHA cannot. Two actions take their parameter *from the ref* (`dtolnay/rust-toolchain`, `taiki-e/install-action`), so they are pinned by SHA **and** pass `toolchain:` / `tool:` explicitly — pinning alone would have broken them.
- **`docs/requirements.txt` is now a hash-pinned lockfile**, compiled from the new `docs/requirements.in` with `pip-compile --generate-hashes` and installed with `pip install --require-hashes`. Every MkDocs dependency is verified against a known digest before it runs in CI.
- **`.github/dependabot.yml`** — weekly updates for `github-actions`, `cargo` and the `pip` requirements under `/docs`. Pinning trades automatic updates for reproducibility; this pays that back. Note Dependabot does not bump git dependencies, so the `samp` revision stays a manual step.
- **OpenSSF Scorecard workflow** — analyses the repository's security posture and publishes the result.
- **Least-privilege tokens** — `permissions: {}` at the top of the Scorecard and Release Drafter workflows, with jobs opting into exactly what they need, and `persist-credentials: false` on every checkout so a compromised step cannot reuse the git credentials.

## [1.1.1] — 2026/05/18

### Fixed

- `MYSQL_OPT_SSL` and `MYSQL_OPT_SSL_CA` are now wired through to the connection builder. When `MYSQL_OPT_SSL` is enabled, `mysql_connect` configures `SslOpts::default()` on the pool (rustls). When `MYSQL_OPT_SSL_CA` is also set, its path is passed to `with_root_cert_path`; otherwise the platform trust store is used. Previously both options were accepted but silently ignored, so connections were always plaintext.

## [1.1.0] — 2026/05/18

Built on top of [rust-samp v3.0.0](https://github.com/NullSablex/rust-samp/releases/tag/v3.0.0). The same `.so` / `.dll` now loads on SA-MP and on Open Multiplayer (native component or legacy mode). No Pawn-visible API was removed or renamed.

### Added

- **Universal binary.** A single artifact runs on SA-MP and on Open Multiplayer. Open Multiplayer auto-loads it as a native component when dropped into the `components/` folder (no `config.json` entry needed — the folder itself is the registration), or in legacy mode when dropped into `plugins/` and declared under `pawn.legacy_plugins` in `config.json`.
- `mysql_tick()` — drains the dispatch queue manually. Kept for backwards compatibility only; with rust-samp v3 the unified `on_tick` callback already pumps the queue on both SA-MP (`ProcessTick`) and Open Multiplayer (`ITimersComponent`, 5 ms by default).
- `MYSQL_SAMP_VERSION` constant in `mysql_samp.inc` — string with the plugin version, auto-generated from `CARGO_PKG_VERSION` by `build.rs`.
- `on_component_free` lifecycle hook — emits a single informational log line when any neighbouring Open Multiplayer component is released. Useful when correlating "mysql_samp misbehaved after plugin X was unloaded" reports.
- CI: new `fmt` job (`cargo fmt --all -- --check`), `audit` job (`rustsec/audit-check`) and `coverage` job (`cargo llvm-cov`, LCOV uploaded as a workflow artifact).
- Release workflow: tag-vs-`Cargo.toml` sanity check. A `v1.2.3` release tag whose `Cargo.toml` still declares `1.2.2` fails before any artifact is built.
- Release workflow: the relevant `## [X.Y.Z]` section of `CHANGELOG.md` is now extracted and appended to the GitHub release body automatically — no copy-paste required.

### Changed

- **Tick dispatch is automatic.** `mysql_query` / `mysql_pquery` callbacks no longer require `SetTimer` + `mysql_tick()` in Open Multiplayer. The unified `on_tick` from rust-samp v3 fires on both servers and the plugin processes pending results inside it.
- `mysql_format` now truncates the rendered string at the destination buffer boundary (respecting UTF-8 char boundaries) and logs a warning, instead of aborting the native and returning `0`. The returned value is always the number of bytes written into `dest`.
- `mysql_format` and the callback format string now log a warning when they find an unknown specifier (`%z`, `%q`, …). Previously these were silently passed through or dropped.
- `mysql_options_set_int` rejects out-of-range integers explicitly:
  - `MYSQL_OPT_PORT` requires `0..=65535`. Negative or oversized values return `false` (the old code silently wrapped to `u16`).
  - `MYSQL_OPT_CONNECT_TIMEOUT` requires `>= 0`. Negative values return `false` (the old code silently wrapped to `u32`).
- The `logs/mysql.log` writer reports failures: when the file or the `logs/` directory cannot be written, the plugin emits exactly one console error (`[MySQL] Failed to write logs/mysql.log: <io error>. Further file-write errors will be suppressed.`) and then stops trying, instead of silently dropping every log line.
- Build scripts replaced. `scripts/build.sh` is gone; the project now ships `scripts/build-linux.sh` (Linux + Windows from Linux via `cargo-xwin`) and `scripts/build-windows.sh` (Windows + Linux via WSL or Docker/cross), matching the rust-samp upstream layout.
- Windows target moved from `i686-pc-windows-gnu` to `i686-pc-windows-msvc`. The MSVC toolchain is required so the binary can implement the Open Multiplayer `ComponentEntryPoint` ABI (Itanium on Linux, MSVC on Windows). `cargo-xwin` performs the cross-compile from Linux.
- Release workflow ships **raw artifacts** instead of zips: `mysql_samp.so`, `mysql_samp.dll`, `mysql_samp.inc`. Release notes are auto-generated from `Cargo.toml`, pinning the rust-samp SDK version.
- CI workflows declare per-job permissions (least privilege). `contents: read` at the top level; jobs opt in to `contents: write`, `issues: write` or `pull-requests: write` only when needed.
- Documentation site upgraded to a full MkDocs Material configuration with strict build (`mkdocs build --strict`). Documentation language switched to en-US; doc files renamed to English filenames (`installation.md`, `connection.md`, `errors.md`, `api-reference.md`, `security.md`, `migration.md`, `migration-changes.md`, `migration-examples.md`).
- README rewritten in en-US. Project links and table of contents updated to the new filenames.
- Internal: every cross-width or sign-changing integer conversion uses explicit `TryFrom` / `From` instead of the silent `as` cast. Negative Pawn cell values used as container indices are rejected explicitly instead of wrapping to `usize::MAX`.
- Internal: ORM raw natives (`orm_select` / `orm_update` / `orm_insert` / `orm_delete` / `orm_save`) deduplicated through a shared `run_orm_op` helper and an `OrmOp` enum — about 120 lines of repetition removed, error semantics preserved (same `MYSQL_ERROR_*` codes, same messages).
- Internal: `mysql_format` refactored into pure helpers (`parse_format`, `collect_format_values`, `render_format`, `truncate_to_buffer`) that are testable in isolation.
- Internal: Pawn native return types simplified to bare `T` (`bool`, `i32`, `f32`) where the native cannot fail; the macros from rust-samp v3 accept this without an `AmxResult` wrapper.

### Fixed

- Open Multiplayer log levels: with rust-samp v3 the default routing maps `log::Level` to `samp_sdk::omp::LogLevel` (`Error → Error`, `Warn → Warning`, `Info → Message`, `Debug → Debug`). Prior to v3 every line landed as `Message` regardless of severity.
- Documentation corrected: prior pages referenced a `cache_next_row()` native that does not exist, miscounted the natives (51 vs the actual 55), and omitted `MYSQL_OPT_AUTO_RECONNECT`, `cache_get_field_type`, `cache_is_any_active`, `cache_is_valid`, `cache_warning_count`. All fixed against the source of truth (`include/mysql_samp.inc.in` and `src/lib.rs`).
- `build.rs` no longer caches its `rerun-if-changed` directive on the `.inc.in` template only. The `MYSQL_SAMP_VERSION` literal in `include/mysql_samp.inc` is regenerated on every `cargo build`, so a `Cargo.toml` version bump propagates without `touch build.rs` or `cargo clean`. The write itself is idempotent — no spurious timestamp churn when nothing changed.

### Documentation

- New honest SSL caveat: `MYSQL_OPT_SSL` and `MYSQL_OPT_SSL_CA` are accepted by `mysql_options_set_int` / `mysql_options_set_str`, but the connection builder does not wire them through to the `mysql` crate yet (`TODO` in `src/connection.rs:67`). The connection is always plaintext today. This was true in 1.0.0 as well; only the documentation was honest about it in 1.1.0.
- Documented the universal-binary registration paths (`plugins=` for SA-MP, `components` for Open Multiplayer native, `legacy_plugins` for Open Multiplayer legacy).

### Tests

- Unit tests: 93 → 113 (+20). New coverage for `parse_format`, `render_format`, `truncate_to_buffer` and additional `escape_string` edge cases (consecutive quotes, double-escape invariant, all special characters at once, low-ASCII passthrough).

### Removed

- `samp-only` Cargo feature — never actually used, dropped to reduce surface area.
- `.cargo/config.toml` — was forcing every `cargo` invocation to `i686-unknown-linux-gnu`. The release scripts and CI workflows pass `--target` explicitly, so the override only slowed local `cargo check`/`test`/`clippy` without benefit.

### Dependencies

- `samp` switched from a local path dependency to git (`tag = "v3.0.0"`).
- `log` removed as a direct dependency (re-exported by `samp`).
- GitHub Actions bumped to the current major: `actions/checkout` v4 → v6, `actions/setup-python` v5 → v6, `actions/cache` v4 → v5, `actions/upload-artifact` v4 → v7, `softprops/action-gh-release` v2 → v3, `rustsec/audit-check` v2.0.0 → v2 (floats within the major for patches).

## [1.0.0] — 2026/03/09

First stable release. Added ORM, cache, threaded query pipeline, full safety net.

### Added

#### Options
- `MYSQL_OPT_AUTO_RECONNECT` — turns on the one-shot retry when a query fails because the server dropped the connection (enabled by default).

#### Queries (non-blocking)
- `mysql_query` — threaded query with callback and FIFO ordering (replaces `mysql_tquery` from R41-4).
- `mysql_pquery` — parallel query with no ordering guarantee.
- `mysql_escape_string` — pure SQL escape function.
- `mysql_format` — `printf`-style query builder (`%d`, `%f`, `%s` / `%e` with automatic escape, `%r` raw, `%%` literal).

#### Cache
- `cache_get_row_count` / `cache_get_field_count` — result dimensions.
- `cache_get_field_name` / `cache_get_field_type` — column metadata.
- `cache_get_value_index` / `cache_get_value_index_int` / `cache_get_value_index_float` — value by index.
- `cache_get_value_name` / `cache_get_value_name_int` / `cache_get_value_name_float` — value by name (case-insensitive).
- `cache_is_value_index_null` / `cache_is_value_name_null` — NULL checks.
- `cache_affected_rows` / `cache_insert_id` — write metadata.
- `cache_warning_count` — server warning count.
- `cache_get_query_exec_time` / `cache_get_query_string` — query debugging.
- `cache_save` / `cache_delete` — persist a cache across callbacks.
- `cache_set_active` / `cache_unset_active` — manually activate a saved cache.
- `cache_is_any_active` / `cache_is_valid` — state checks.

#### ORM
- `orm_create` / `orm_destroy` — ORM lifecycle.
- `orm_errno` — last error code for the instance.
- `orm_select` / `orm_update` / `orm_insert` / `orm_delete` — non-blocking CRUD.
- `orm_save` — INSERT or UPDATE depending on the key value.
- `orm_apply_cache` — copy a cache row into the bound Pawn variables.
- `orm_addvar_int` / `orm_addvar_float` / `orm_addvar_string` — bind a Pawn variable to a column.
- `orm_delvar` / `orm_clear_vars` — remove bindings.
- `orm_setkey` — declare the primary-key column.

#### Forward
- `OnQueryError(errorid, error[], callback[], query[], connId)` — fired when a threaded query fails.

#### Utility
- `mysql_error` — fetch the last error message into a buffer.
- `mysql_set_charset` / `mysql_get_charset` — read/write the connection charset.
- `mysql_unprocessed_queries` — count of queries currently in flight + buffered.
- `mysql_log` — runtime log-level switch.

#### Infrastructure
- Connection pool (`mysql::Pool`) shared between worker threads.
- Cache stack (push/pop around callbacks) plus persistent slots.
- `QueryManager` with `mpsc` channel and FIFO reordering.
- Callback dispatcher with variadic-parameter support (int, float, string).
- ORM auto-cleanup when the owning AMX unloads.

#### Tests
- 93 unit tests covering every pure path: `error.rs`, `options.rs`, `cache.rs`, `connection.rs` (`escape_string`/`escape_identifier`/`ConnectionManager`), `query.rs` (FIFO ordering, partial dispatch, parallel, mixed), `orm.rs`.

#### Documentation
- Banner in `include/mysql_samp.inc` with project metadata.
- `docs/options.md`, `docs/benchmark.md`, `docs/mudancas.md`, `docs/exemplos-migracao.md`, `docs/migracao.md`, `docs/api.md`, `docs/queries.md`, `docs/cache.md`, `docs/orm.md`, `docs/erros.md`, `docs/conexao.md`, `docs/seguranca.md`, `docs/instalacao.md`.

### Changed

- `ConnectionEntry` migrated from `mysql::Conn` to `mysql::Pool` (`Send + Sync + Clone`).
- `MysqlPlugin` now implements `on_amx_load`, `on_amx_unload`, and `process_tick`.
- `enable_process_tick()` enabled in the plugin constructor.

### Removed

- `MysqlError::Unknown` variant — never used; remaining variants renumbered (`QueryFailed = 5`, `NoCacheActive = 6`, `InvalidOrm = 7`, `OrmKeyNotSet = 8`).
- `MAX_CONCURRENT_QUERIES` artificial cap of 128 — `mysql::Pool` already applies backpressure; the cap was silently rejecting queries above the ceiling.

### Security

- **CWE-89** — `%s` in `mysql_format` now escapes by default (was raw). New `%r` for raw strings.
- **CWE-89** — SQL identifiers in the ORM are sanitised via `escape_identifier()`.
- **CWE-787** — ORM string writes capped at 4096 bytes.
- **CWE-770** — 1024 saved caches and 100 000 rows per result, both enforced.
- **CWE-252** — every push to the AMX stack is checked.
- **CWE-190** — id counters use `wrapping_add(...).max(1)` in every manager.
- UTF-8 forced via `SET NAMES utf8mb4` on every pool connection — blocks multi-byte escape-bypass attacks.
- Auto reconnect retries dropped connections once before reporting through `OnQueryError`.

## Historical releases

- [v0.x](changelog/v0.x.md) — 0.1.0
