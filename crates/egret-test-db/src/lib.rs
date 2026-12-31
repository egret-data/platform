//! One private, already-migrated database per test process, for every crate.
//!
//! Test binaries in this workspace open the single `DATABASE_URL` database and never
//! clean it. Measured 2026-08-25 in `egret-dataapi`, after a few hours of ordinary use it
//! held **6,771 roles** — and `CedarPdp::build` compiles **one Cedar template per role**,
//! so every fixture paid for all of them. The same 27-test binary took **82.25 s** against
//! that database and **7.87 s** against a fresh one, and the gap widened every time anyone
//! ran the suite. `pdp_hot_reload` failed outright past roughly ten thousand rows.
//!
//! Isolation is affordable because the template is migrated once and then cloned: a clone
//! costs **~150 ms**. It also makes running test binaries in parallel safe, which sharing
//! one database never was.
//!
//! # Using it
//!
//! Add it as a dev-dependency and replace the `DATABASE_URL` read in the crate's `connect`
//! helper:
//!
//! ```ignore
//! // before
//! let url = std::env::var("DATABASE_URL").ok()?;
//! // after
//! let url = egret_test_db::url().await?;
//! ```
//!
//! # A skip is not a pass
//!
//! `url()` used to return `None` when `DATABASE_URL` was unset, and every caller turned
//! that into an early `return` — so **a DB-gated test that skipped reported `ok` while
//! asserting nothing**, and the only way to tell it apart from a real pass was the
//! duration. Measured on `cargo test -p egret-dataapi`, same commit, same machine: with a
//! database, `373 passed` in **282.69 s**; without one, the identical `373 passed` in
//! **11.31 s**, of which 315 tests executed no assertion at all.
//!
//! So `url()` now **panics** instead, and skipping requires [`ALLOW_SKIP_VAR`]
//! (`EGRET_ALLOW_DB_SKIP=1`) — which puts the skip in the invocation rather than leaving
//! it to be inferred from the wall clock. That claim only holds if the variable cannot
//! arrive from somewhere nobody looks, so an opt-out set by a `.env` file is **refused**
//! rather than honoured; see [`ALLOW_SKIP_VAR`]. See `docs/en/testing/db-gated-tests.md`.
//!
//! # Why it is a crate and not a `#[path]` module
//!
//! It began as `crates/egret-dataapi/tests/test_db/mod.rs`, textually included into each of
//! that crate's test binaries. A `tests/` directory is reachable only from its own crate,
//! so seventeen other crates could not use it; and textual inclusion meant several *copies*
//! of the module inside one binary, each with its own `static`s. As a crate it is compiled
//! once and linked once, which is what removes that whole class of problem — see
//! [`process_db_name`] for the part of the old workaround that is still worth keeping.

pub mod cpu;
pub mod statements;

use egret_metastore::{Db, MIGRATOR};
use sha2::{Digest, Sha256};
use sqlx::migrate::MigrationType;

/// The database this test process owns, cloned from a shared migrated template.
///
/// # Why a private database per process rather than one shared `egret_test`
///
/// Every test in this workspace used to write into one database that nothing ever
/// cleaned. Measured 2026-08-25 after a few hours of use it held **6,771 roles**, and
/// `CedarPdp::build` compiles **one Cedar template per role** — so every `fixture()` call
/// paid for all of them. The same 27-test binary took **82.25s** against that database
/// and **7.87s** against a fresh one. The suite was getting slower every time anyone ran
/// it, forever, and `pdp_hot_reload` failed outright past roughly ten thousand rows.
///
/// A clone is cheap because the template is already migrated. Re-measured 2026-08-26 on
/// the extraction: applying the 129 migrations to an empty database takes **~7 s**
/// in-process, and a `CREATE DATABASE ... TEMPLATE` clone of the result takes
/// **~200 ms** — so the whole-suite cost of isolation is one migration run plus 150 ms
/// per test binary. (An earlier revision of this doc said 97 s for the migrations; that
/// figure did not survive re-measurement and has been corrected rather than repeated.)
///
/// # How a new migration reaches the template
///
/// The template is migrated once per process, before the clone. `db.migrate()` is
/// idempotent, so a migration added since the template was built is applied to it and
/// every later clone carries it — but only ever *within one migration set*, because the
/// template's NAME is a digest of that set (see [`template_db_name`]). A branch that adds,
/// removes or edits a migration therefore asks for a template of its own and builds it from
/// empty, rather than meeting one some other branch migrated.
static TEST_DB: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();

/// The prefix every template this crate creates carries.
///
/// Chosen so that [`CLONE_PATTERN`] cannot match it: `egret_t_` and `egret_test_` differ at
/// the eighth character (`_` against `e`), and a regex `_` is literal. That is the same
/// distinction `a_clone_name_is_the_prefix_and_exactly_32_hex_digits` records for
/// `egret_test` itself, and `postgres_matches_a_clone_and_never_the_shared_database` asks
/// Postgres about a freshly generated template name rather than taking it on reading — which
/// is the one claim here that is NOT a matter of reading the two strings.
///
/// # Templates accumulate, and that is a known condition with a manual remedy
///
/// A name per migration set means a template per migration set: a machine that follows
/// `main` acquires one every few days, 12 MB each measured 2026-10-01. An automatic sweep for
/// them was written and then **removed on the controller's ruling** — a mechanism that
/// DELETES databases and whose drop had never been observed to fire is the one place an
/// unfalsifiable green is not acceptable, and its whole policy was an unmeasured TTL. The
/// remedy is a listing and a judgement, in `docs/en/testing/db-gated-tests.md`:
///
/// ```text
/// psql postgres://egret:egret@localhost:5432/postgres \
///   -c "select datname, pg_size_pretty(pg_database_size(datname)) \
///       from pg_database where datname like 'egret_test_tmpl%'"
/// ```
const TEMPLATE_PREFIX: &str = "egret_test_tmpl_";

/// This process's template database: [`TEMPLATE_PREFIX`] and a digest of the migration set.
///
/// # Why not one fixed name
///
/// This was `const TEMPLATE_DB: &str = "egret_test_template"` — **one** name shared by every
/// worktree on every branch, so whichever branch migrated it last decided the schema that
/// every other branch's tests then ran against. Measured twice on 2026-10-01 on one machine:
/// a tree at migration `0159` met a template another checkout had taken to `0160` and 84
/// tests failed with one identical `VersionMissing(160)`; then, with `main` at `0162`,
/// `egret-policy`'s `tag_resolution` suite went 6/6 green and `egret-perm-compile` hit
/// `VersionMissing(163)` **mid-run**, because a third worktree advanced the template while
/// the measurement was in flight.
///
/// Nothing in that message says "your branch and your neighbour's disagree". It reads like a
/// missing migration — a product defect — and on this programme ten such failures were
/// labelled environmental and the label was repeated across three tasks. Naming the template
/// after the schema it holds makes the wrong template *unreachable* rather than unlikely,
/// which is the only form of this fix that does not depend on everyone remembering.
///
/// Computed once per process: the digest is over 162 migrations today and the answer cannot
/// change while the binary runs.
fn template_db() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let set: Vec<(i64, u8, &[u8])> = MIGRATOR
            .migrations
            .iter()
            .map(|m| (m.version, kind_bits(m.migration_type), &*m.checksum))
            .collect();
        template_db_name(&set)
    })
}

/// A migration's TYPE, as the two facts that decide whether it reaches the schema.
///
/// # Why bits from the predicates and not the enum's discriminant
///
/// `MigrationType` is three variants today and is not `#[non_exhaustive]`, so `as u8` would
/// work and would also be the wrong thing to write: a future sqlx that inserts a variant, or
/// reorders them, renumbers every template on every machine, and a future sqlx that adds a
/// variant with the same number as one of these silently merges two kinds. `is_reversible`
/// and `is_down_migration` are the behaviour `Migrator::run` actually branches on, and they
/// separate all three of today's variants: `Simple` → 0, `ReversibleUp` → 1,
/// `ReversibleDown` → 3. `migration_kinds_are_distinguishable` asks the real enum.
fn kind_bits(t: MigrationType) -> u8 {
    u8::from(t.is_reversible()) | (u8::from(t.is_down_migration()) << 1)
}

/// The template name for a migration set, from the `(version, kind, checksum)` triples
/// `sqlx` already holds for every migration — see [`kind_bits`] for the middle one.
///
/// # Not `max(version)`
///
/// The obvious key is the highest version, and it is wrong: two branches can share a head
/// and differ in the middle. Cherry-pick `0162` onto a tree that never took `0158` and `max`
/// reads `162` on both sides while the schemas differ by a table — so the digest covers
/// every version, not the last one. The checksums are in it for the neighbouring reason: an
/// edited migration keeps its version, and `sqlx` compares checksums and refuses. Asking for
/// a different database is a better outcome than a refusal, and a far better one than
/// silently re-running an edited migration, which is how two developers end up with
/// different schemas under one name.
///
/// # And not `(version, checksum)` either — the review round 2 gap
///
/// `(version, checksum)` is still not enough, because **the type is not in either of them**.
/// Rename `migrations/0162_data_apps_permissions.sql` to `…_permissions.down.sql` without
/// changing a byte: `sqlx` reads the type from the suffix and trims the suffix off
/// `description`, so both trees yield the one entry `(162, Sha384(the same bytes))` and
/// would have named the same template. But `Migrator::run` SKIPS
/// `migration_type.is_down_migration()`, so the renamed tree's template never receives 162 —
/// a branch on it would clone the other's schema. That is this task's own bug re-entered
/// through a different door, so the type is folded in.
///
/// Unreachable today: `migrations/` holds no `.up.sql` or `.down.sql` at all. Fixed anyway,
/// on the controller's ruling, because "unreachable today" is a claim about REACH, and reach
/// claims have been wrong five times on this programme while the behaviour claim beside them
/// was right. One line in the digest does not age; a bound written in a comment does.
///
/// # What is deliberately NOT in it
///
/// `no_tx` and `description` are the other two fields on `sqlx`'s `Migration`.
/// `no_tx` is derived from a `-- no-transaction` line **inside the file**, so it is already
/// inside the checksum. `description` is derived from the FILENAME, so renaming
/// `0162_data_apps_permissions.sql` to `0162_app_perms.sql` changes it while changing no
/// schema at all — folding that in would rebuild every developer's template for a rename.
///
/// Sorted first, so the name is a function of the SET rather than of the order the macro
/// happened to list it in. Each entry is **length-framed**. The frame is the correct
/// contract for this signature — it is what makes the encoding injective over arbitrary
/// `&[u8]` — and it is right for that reason rather than for a live bug:
/// `a_name_cannot_be_reached_by_moving_bytes_between_migrations` constructs a pair that
/// collides without it, and that pair is **not reachable from sqlx**, whose checksums are
/// always 48 bytes (`Sha384` of the file). The framing earns its place as a property of the
/// function, not as a fix to an observed defect.
///
/// # Panics
///
/// On an empty set. An empty digest is a perfectly *stable* name for "no migrations at
/// all": every process would agree on it, the template would be created and left empty, and
/// every DB-gated test in the workspace would then fail on a missing relation while the
/// naming looked like it was working. A broken instrument must not be able to return a
/// usable-looking answer, so this fails at the point of detection instead.
fn template_db_name(migrations: &[(i64, u8, &[u8])]) -> String {
    assert!(
        !migrations.is_empty(),
        "the embedded migration set is EMPTY, so there is nothing to name a test template \
         after, and a digest of nothing is a perfectly stable name for the wrong database. \
         `egret_metastore::MIGRATOR` is built by `sqlx::migrate!` at COMPILE time from \
         `migrations/`, so an empty set means that directory was unreadable or empty when \
         this binary was built. Rebuild — `crates/egret-metastore/build.rs` exists to force \
         it — and see `every_migration_on_disk_is_embedded` in that crate."
    );

    let mut set: Vec<(i64, u8, &[u8])> = migrations.to_vec();
    set.sort_unstable();

    let mut h = Sha256::new();
    for (version, kind, checksum) in &set {
        h.update(version.to_be_bytes());
        // One fixed-width byte, so it needs no frame of its own.
        h.update([*kind]);
        h.update((checksum.len() as u64).to_be_bytes());
        h.update(checksum);
    }

    // 16 bytes of the digest, not 32: a Postgres identifier is truncated past 63 bytes, and
    // 2^-64 birthday odds across the few dozen migration sets one machine ever holds is not
    // the risk this file is about.
    format!("{TEMPLATE_PREFIX}{}", hex::encode(&h.finalize()[..16]))
}

/// Everything below reconnects to `postgres` rather than reusing the caller's pool:
/// `CREATE DATABASE ... TEMPLATE x` is refused while anything is connected to `x`.
fn admin_url_of(url: &str) -> Option<String> {
    url.rsplit_once('/')
        .map(|(base, _)| format!("{base}/postgres"))
}

async fn admin_conn(url: &str) -> Option<sqlx::PgConnection> {
    use sqlx::Connection;
    sqlx::PgConnection::connect(&admin_url_of(url)?).await.ok()
}

async fn ensure_template(url: &str) -> Option<()> {
    let template = template_db();
    let mut admin = admin_conn(url).await?;
    // Two test binaries may start at the same instant. The lock makes the
    // create-then-migrate pair atomic across processes; without it the second one
    // meets a half-migrated template and fails in a way that reads like a schema bug.
    sqlx::query("SELECT pg_advisory_lock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok()?;

    let exists: (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(template)
            .fetch_one(&mut admin)
            .await
            .ok()?;
    if !exists.0 {
        // `AssertSqlSafe` because the only interpolation is `template`, which is
        // `TEMPLATE_PREFIX` plus 32 hex digits from `template_db_name` and so cannot carry
        // an identifier break. `CREATE DATABASE` cannot take a bind parameter for its name.
        let stmt = format!(r#"CREATE DATABASE "{template}""#);
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&mut admin)
            .await
            .ok()?;
    }

    // Migrate the template itself, then drop the connection so it can be cloned.
    let tmpl_url = url
        .rsplit_once('/')
        .map(|(b, _)| format!("{b}/{template}"))?;
    let tmpl = Db::connect(&tmpl_url, 1).await.expect("connect template");
    if let Err(e) = tmpl.migrate().await {
        panic!(
            "migrating the test template `{template}` failed: {e}\n\n\
             The template is named after a digest of the migration set it holds, so this is \
             NOT the shared-template collision that used to produce `VersionMissing` and \
             `VersionMismatch` here — a different migration set asks for a different name. \
             Look instead for two migrations sharing a version in this tree, a migration \
             that is not valid SQL, or a database created by hand under this name."
        );
    }
    drop(tmpl);

    sqlx::query("SELECT pg_advisory_unlock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok()?;
    Some(())
}

/// The pattern that decides what this module is allowed to drop, in one place.
///
/// A REGEX, not `LIKE`. `_` is a single-character wildcard in `LIKE`, so the obvious
/// pattern `egret_t_%` also matches `egret_test` — and an earlier cleanup helper in this
/// repo dropped the shared database it was written to protect, then reported a 2.01 s
/// suite as a triumph *because* the database was gone. The anchored pattern below can
/// only match a name this module generates: the prefix, then exactly 32 hex characters.
const CLONE_PATTERN: &str = "^egret_t_[0-9a-f]{32}$";

/// Drop clones left behind by processes that were killed before their own cleanup ran.
/// Without this the accumulation problem simply moves from rows to databases.
///
/// # It runs under the lock, and it takes the caller's connection to say so
///
/// "No row in `pg_stat_activity`" is only evidence of abandonment while nothing can be
/// BETWEEN creating a clone and connecting to it. Process A used to create its database
/// and connect a moment later; process B starting inside that window saw A's brand-new
/// database with no sessions on it, dropped it, and A then failed on a missing relation —
/// which reads exactly like a schema bug and sends the reader to the migrations.
///
/// So this takes the admin connection that holds `pg_advisory_lock(8_25_2026)` rather
/// than opening its own: there is no way to call it outside the lock, and the window it
/// used to race with is inside the same critical section (see [`process_db_url`]).
///
/// # This is the backstop, not the cleanup
///
/// It only runs when a *later* process starts, so on its own it leaves the last run's
/// clones on disk until the next run — measured, one 12 MB database sitting idle for days.
/// [`register_exit_drop`] is what makes the common case leave nothing behind; this stays
/// for the case an exit hook cannot cover, a process killed with `SIGKILL` or aborted.
async fn drop_abandoned_clones(admin: &mut sqlx::PgConnection) {
    let stale: Vec<(String,)> = sqlx::query_as(
        "SELECT datname FROM pg_database d \
         WHERE datname ~ $1 \
           AND NOT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.datid = d.oid)",
    )
    .bind(CLONE_PATTERN)
    .fetch_all(&mut *admin)
    .await
    .unwrap_or_default();
    for (name,) in stale {
        // `name` came from `pg_database` one query ago and matched `CLONE_PATTERN`, so
        // it is a name Postgres itself produced — not caller input.
        let stmt = format!(r#"DROP DATABASE IF EXISTS "{name}""#);
        let _ = sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&mut *admin)
            .await;
    }
}

/// This process's database name: `egret_t_` and the process id as 32 hex digits.
///
/// **Derived rather than random**, which the crate extraction did not make pointless.
/// It buys two things. The create below can then be written to tolerate the database
/// already existing, so nothing has to distinguish "I made it" from "it was there"; and
/// [`register_exit_drop`] can name the database to drop without reading any shared state
/// that the exiting process may already have torn down.
///
/// It also removed an `unsafe { std::env::set_var }`, which was how the pre-crate version
/// shared the answer between its several textual copies — under a multi-threaded tokio
/// runtime, beside a `sqlx` and a `dotenvy` that read the environment on other threads,
/// which is precisely the data race that `unsafe` marks.
///
/// A live process cannot collide with another live one, because a pid identifies exactly
/// one running process. A DEAD process's database with the same pid is swept first — it
/// has no sessions — and the sweep runs under the lock immediately before the create.
///
/// 32 hex digits because [`CLONE_PATTERN`] requires exactly that many, which is what keeps
/// the sweep unable to match `egret_test` itself.
fn process_db_name() -> String {
    format!("egret_t_{:032x}", std::process::id())
}

/// A connection to the clone, held open for the life of the process.
///
/// It is not for querying — every test opens its own pool. It exists so this process's
/// database always has a row in `pg_stat_activity`, which is what
/// [`drop_abandoned_clones`] reads to tell a live clone from an abandoned one. Between
/// test cases a pool can legitimately hold zero connections, and without this a sweep in
/// another process would drop a database that is very much in use.
static SENTINEL: tokio::sync::OnceCell<Option<sqlx::PgConnection>> =
    tokio::sync::OnceCell::const_new();

/// Drop this process's clone as the process exits.
///
/// # Why an exit hook at all — the sweep was never cleanup
///
/// [`drop_abandoned_clones`] runs at the *start* of a test process, so the last clone of
/// any run survives until somebody runs the suite again. Measured 2026-08-26 on a machine
/// with no suite running: `SELECT count(*) FROM pg_database WHERE datname ~
/// '^egret_t_[0-9a-f]{32}$'` returned 1, a 12 MB database whose owning pid had been dead
/// for days. The sweep query itself was correct — running it by hand selected exactly that
/// database — it simply had no occasion to run. With test binaries running in parallel the
/// residue is one per process alive at the end of the run, not one overall.
///
/// # Why `atexit`, and why it hands the work to a thread
///
/// Nothing in a test binary owns this database in a scope that ends: `main` belongs to
/// libtest, and Rust does not run destructors for `static`s. `libc::atexit` is the hook
/// both of a test binary's exit paths go through — returning from `main`, and the
/// `std::process::exit` libtest calls when a test fails.
///
/// The handler itself can do almost nothing, though. By the time `atexit` callbacks run,
/// the exiting thread's thread-local storage has already been torn down, and the first
/// version of this — which built a `current_thread` runtime right there — printed
///
/// ```text
/// thread 'main' panicked: use of std::thread::current() is not possible after the
/// thread's local data has been destroyed
/// ```
///
/// into the test output and dropped nothing. So the runtime lives on a worker thread
/// spawned while the process is healthy, whose TLS is still intact; the handler only takes
/// a mutex, signals a condvar, and waits. Mutex and condvar touch no thread-local state.
///
/// It is deliberately incapable of failing the test run: the handler gives up after ten
/// seconds and every error is ignored. A cleanup that can turn a green suite red is worse
/// than a leaked database.
fn register_exit_drop(admin_url: String, name: String) {
    use std::sync::{Condvar, Mutex};

    // `'static` because the `atexit` callback takes no argument and outlives every frame.
    struct Reaper {
        /// `false` until the exit handler asks for the drop, then `true` again when the
        /// worker has finished — the handler waits for the second transition.
        state: Mutex<(bool, bool)>,
        cv: Condvar,
    }
    static REAPER: std::sync::OnceLock<&'static Reaper> = std::sync::OnceLock::new();

    let reaper: &'static Reaper = Box::leak(Box::new(Reaper {
        state: Mutex::new((false, false)),
        cv: Condvar::new(),
    }));
    if REAPER.set(reaper).is_err() {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("egret-test-db-reaper".into())
        .spawn(move || {
            let mut guard = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
            while !guard.0 {
                guard = reaper.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            drop(guard);

            // A fresh current-thread runtime. The runtimes the tests built are gone, and
            // so is the one the `SENTINEL` connection was made on — its socket is still
            // open, which is why the drop below has to be `WITH (FORCE)`.
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(async {
                    let work = async {
                        use sqlx::Connection;
                        let mut admin = sqlx::PgConnection::connect(&admin_url).await.ok()?;
                        // `name` is `egret_t_` plus hex from `process_db_name`; it cannot
                        // carry an identifier break, and `DROP DATABASE` has no bind form
                        // for a name.
                        let stmt = format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#);
                        sqlx::query(sqlx::AssertSqlSafe(stmt))
                            .execute(&mut admin)
                            .await
                            .ok()
                    };
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(8), work).await;
                });
            }

            let mut guard = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.1 = true;
            reaper.cv.notify_all();
        })
        .is_ok();

    if !spawned {
        return;
    }

    extern "C" fn drop_clone_at_exit() {
        // An escape hatch for the developer who wants to open the database and look at it.
        if std::env::var_os("EGRET_TEST_DB_KEEP").is_some() {
            return;
        }
        let Some(reaper) = REAPER.get() else {
            return;
        };
        let Ok(mut guard) = reaper.state.lock() else {
            return;
        };
        guard.0 = true;
        reaper.cv.notify_all();
        while !guard.1 {
            let Ok((g, timeout)) = reaper
                .cv
                .wait_timeout(guard, std::time::Duration::from_secs(10))
            else {
                return;
            };
            guard = g;
            if timeout.timed_out() {
                return;
            }
        }
    }

    // SAFETY: registering a callback. The callback below only takes a mutex and waits on
    // a condvar, neither of which reads the thread-local state `atexit` has already torn
    // down; the actual work happens on the thread spawned above.
    unsafe {
        libc::atexit(drop_clone_at_exit);
    }
}

async fn process_db_url() -> Option<String> {
    let url = std::env::var("DATABASE_URL").ok()?;
    ensure_template(&url).await?;

    let mut admin = admin_conn(&url).await?;
    // ONE critical section over sweep-create-connect. Every step below is a step another
    // process's sweep must not be able to interleave with: it decides what is abandoned
    // from `pg_stat_activity`, and this process has no session on its database until the
    // sentinel connects. `ensure_template` takes and releases the same lock above; the
    // two are sequential, and advisory locks are re-entrant per session anyway.
    sqlx::query("SELECT pg_advisory_lock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok()?;
    drop_abandoned_clones(&mut admin).await;

    let name = process_db_name();
    // `name` is `egret_t_` plus hex; the template is `TEMPLATE_PREFIX` plus hex. Neither can
    // carry an identifier break, and `CREATE DATABASE` has no bind form for either position.
    //
    // A failure here is not fatal on its own: the name is derived, so a caller that
    // reaches this a second time finds the database already created. The connect below
    // is what decides whether this process has a usable database.
    let stmt = format!(
        r#"CREATE DATABASE "{name}" TEMPLATE "{template}""#,
        template = template_db()
    );
    let _ = sqlx::query(sqlx::AssertSqlSafe(stmt))
        .execute(&mut admin)
        .await;

    let cloned = url
        .rsplit_once('/')
        .map(|(base, _)| format!("{base}/{name}"))?;
    let held = {
        use sqlx::Connection;
        sqlx::PgConnection::connect(&cloned).await.ok()
    };
    let connected = held.is_some();
    SENTINEL.get_or_init(|| async { held }).await;

    // Registered only once the clone is known to exist and to be reachable, so the
    // handler can never name a database this process did not create.
    if connected {
        if let Some(admin_url) = admin_url_of(&url) {
            register_exit_drop(admin_url, name);
        }
    }

    sqlx::query("SELECT pg_advisory_unlock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok();
    connected.then_some(cloned)
}

/// Fail loudly when `#[sqlx::test]` would silently fall back to the dev database.
///
/// `#[sqlx::test]` does not use anything in this crate — it creates its own scratch
/// database per test, which is a stronger isolation than a clone per process, so those
/// tests were deliberately left alone. It does, however, resolve `DATABASE_URL`
/// **through dotenvy, unconditionally**. An unexported variable therefore does not make
/// those tests skip: it makes them read `.env`, and this repo's `.env` (like its
/// `.env.example`) points `DATABASE_URL` at the **dev** database. The scratch databases
/// land on the dev server and a `_sqlx_test` bookkeeping schema is created inside the dev
/// database itself — which is how this was found: 2026-08-26, `SELECT nspname FROM
/// pg_namespace WHERE nspname LIKE '\_sqlx%'` returned a row in `egret`, not only in
/// `egret_test`.
///
/// The check is narrow on purpose. It complains only about the *silent* case — no
/// exported variable, but a `.env` at or above the working directory that supplies one.
/// With no `.env` there is nothing to fall back to and sqlx fails on its own with a clear
/// message, so this stays quiet rather than duplicating it.
///
/// # Panics
///
/// When `DATABASE_URL` is unset and a `.env` would supply one.
pub fn assert_database_url_is_exported() {
    if std::env::var_os("DATABASE_URL").is_some() {
        return;
    }
    let dotenv = dotenv_file_setting("DATABASE_URL");
    assert!(
        dotenv.is_none(),
        "DATABASE_URL is not exported, and {} sets it. `#[sqlx::test]` reads it through \
         dotenvy, so this run would create its scratch databases against the DEV database \
         instead of skipping. Export it first:\n  \
         export DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test",
        dotenv
            .as_deref()
            .unwrap_or(std::path::Path::new(""))
            .display()
    );
}

/// The nearest `.env` at or above the working directory that assigns `var`, if any.
///
/// Reads the *file*, deliberately, rather than the process environment — because the two
/// mechanisms this crate has to defend against both work by putting a `.env` value into the
/// environment where nobody typed it: `just`'s `set dotenv-load := true` does it for every
/// recipe, and `dotenvy::dotenv()` (which `#[sqlx::test]` calls unconditionally) does it for
/// every variable in the file, not only `DATABASE_URL`. By the time such a value is visible
/// in `std::env` it is indistinguishable from one the operator typed. The file is the only
/// place the difference still exists.
fn dotenv_file_setting(var: &str) -> Option<std::path::PathBuf> {
    dotenv_file_setting_from(&std::env::current_dir().ok()?, var)
}

/// [`dotenv_file_setting`] with the starting directory passed in, so the ancestor walk is
/// testable against a temporary tree instead of the process' one global working directory.
fn dotenv_file_setting_from(start: &std::path::Path, var: &str) -> Option<std::path::PathBuf> {
    let prefix = format!("{var}=");
    start.ancestors().map(|d| d.join(".env")).find(|p| {
        std::fs::read_to_string(p)
            .is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with(&prefix)))
    })
}

/// The variable that turns "I have no database" from a silent pass into a deliberate act.
///
/// Set it to anything (`EGRET_ALLOW_DB_SKIP=1`) and [`url`] goes back to returning `None`,
/// so every DB-gated suite self-skips exactly as it used to. Leave it unset and a run with
/// no usable database **panics** — which is the whole point: a suite that asserted nothing
/// must not be readable as evidence that it passed.
///
/// # It may not come from a `.env` file
///
/// The whole claim this variable makes is that **the skip appears in the invocation that
/// produced the green**. A `.env` breaks that claim in one untracked line: `justfile` has
/// `set dotenv-load := true`, so `.env` enters the environment of *every* recipe, and
/// `#[sqlx::test]`'s `dotenvy::dotenv()` loads the whole file into the process environment
/// besides. Either route makes `just check` report a full green having asserted nothing,
/// and the skip's `eprintln!` is swallowed by libtest because the test *passes* — so
/// nothing at all is visible.
///
/// So an opt-out attributable to a `.env` is **refused**, by [`opt_out_verdict`], which
/// reads the file rather than the environment. That is a stronger guarantee than
/// scrubbing the variable in each recipe: it cannot be forgotten when someone adds the
/// next recipe, and it holds for a bare `cargo test` too. What it cannot see is a variable
/// exported in a shell profile, which no in-process check can tell from a typed one — the
/// `env -u` in `justfile`'s test recipes covers that half, and
/// `tests/every_test_recipe_refuses_the_skip.rs` keeps it from being dropped.
pub const ALLOW_SKIP_VAR: &str = "EGRET_ALLOW_DB_SKIP";

/// Whether the opt-out counts, given the two facts that decide it.
///
/// A pure function over `(the variable is in the environment, a .env assigns it)` for the
/// same reason [`skip_verdict`] is one: flipping the real variable in a test is `unsafe`
/// and racy beside the `sqlx`/`dotenvy` environment reads on other threads.
///
/// `Ok(true)` means "skip, the operator asked for it"; `Ok(false)` means "nobody asked";
/// `Err` carries the message the caller panics with. Refusal is deliberately conservative:
/// once the file sets it, an opt-out the operator *also* typed is indistinguishable from
/// one they did not, so both are refused and the remedy is to delete the line.
fn opt_out_verdict(in_env: bool, dotenv: Option<&std::path::Path>) -> Result<bool, String> {
    if !in_env {
        return Ok(false);
    }
    let Some(path) = dotenv else {
        return Ok(true);
    };
    Err(format!(
        "{ALLOW_SKIP_VAR} is set by {}, so this run cannot show that anyone ASKED to skip \
         the DB-gated suites.\n\
         \n\
         That file enters the environment of every `just` recipe (`set dotenv-load := \
         true`) and of every `#[sqlx::test]` binary (`dotenvy::dotenv()` loads the whole \
         file, not only DATABASE_URL) — so one untracked line there makes `just check` \
         report a full green having asserted nothing at all, and the skip message is \
         swallowed by libtest because the test PASSES.\n\
         \n\
         Delete the {ALLOW_SKIP_VAR} line from that file. Put it in the command instead, \
         where the green and the reason for it are read together:\n\
         \x20     env -u DATABASE_URL {ALLOW_SKIP_VAR}=1 cargo test --workspace",
        path.display()
    ))
}

/// # Panics
///
/// When a `.env` at or above the working directory assigns [`ALLOW_SKIP_VAR`]. This is the
/// only path in the crate that consults the variable, so there is no arrangement in which
/// the opt-out is honoured without this check having run.
fn allow_skip() -> bool {
    let in_env = std::env::var_os(ALLOW_SKIP_VAR).is_some();
    match opt_out_verdict(in_env, dotenv_file_setting(ALLOW_SKIP_VAR).as_deref()) {
        Ok(v) => v,
        Err(msg) => panic!("{msg}"),
    }
}

/// What a run with no usable database should do.
///
/// A pure function over the two facts that decide it, so the matrix is unit-testable
/// without touching the process environment — `std::env::set_var` is `unsafe` and racy
/// beside the `sqlx`/`dotenvy` reads happening on other threads (see [`process_db_name`]'s
/// note), so a test that flipped the real variable would be a worse test than no test.
///
/// `Ok(())` means "skip quietly, the operator asked for it". `Err` carries the message the
/// caller panics with.
fn skip_verdict(has_database_url: bool, allow_skip: bool) -> Result<(), String> {
    if allow_skip {
        return Ok(());
    }
    let cause = if has_database_url {
        "DATABASE_URL is set, but this process could not obtain a test database from it \
         (Postgres unreachable, or the template could not be migrated)"
    } else {
        "DATABASE_URL is not set, so there is no database to run against"
    };
    Err(format!(
        "{cause}.\n\
         \n\
         This used to make the suite SKIP — and a skipped DB-gated test reports `ok` while \
         asserting nothing, so the only way to tell a real pass from an empty one was to \
         squint at the duration. It now fails instead. Pick one:\n\
         \n\
         \x20 1. Run against a database (what CI does):\n\
         \x20      just up\n\
         \x20      export DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test\n\
         \n\
         \x20 2. Deliberately skip every DB-gated suite, visibly, in the invocation:\n\
         \x20      {ALLOW_SKIP_VAR}=1 cargo test --workspace\n\
         \n\
         Never point DATABASE_URL at the dev database `egret`: `#[sqlx::test]` resolves it \
         through dotenvy and will create its scratch schemas inside it."
    ))
}

/// The URL this process should use.
///
/// # This is where a green suite stops being able to lie
///
/// It used to return `None` whenever `DATABASE_URL` was unset, and every DB-gated suite in
/// the workspace turned that `None` into an early `return` — a test that asserted nothing
/// and reported `ok`. Twenty-three integration binaries in `egret-dataapi` alone behave
/// that way, and an audit of that feature had to caveat nearly every finding with "the
/// suite reports `ok` but may have asserted nothing".
///
/// So the default is now to **panic**, and skipping requires [`ALLOW_SKIP_VAR`] — which
/// puts the skip in the command line that produced the green, rather than leaving it
/// inferable only from the wall clock. CI already provides Postgres
/// (`.github/workflows/ci.yml` runs a `postgres:16` service and sets `DATABASE_URL` at the
/// workflow's top-level `env:`, which every job inherits), so this does not change what CI
/// does; it changes what a laptop with no database does.
///
/// The same panic covers `DATABASE_URL` set but unusable. That case skipped silently too,
/// and it is strictly worse: it is the shape a CI run takes when the database service
/// failed to come up, and it went green.
///
/// Cheap to call repeatedly: the clone is created once per process and every later call
/// returns the same string.
///
/// # Panics
///
/// When no test database can be obtained and [`ALLOW_SKIP_VAR`] is unset.
pub async fn url() -> Option<String> {
    // Checked before the `OnceCell` so the unset case costs nothing and cannot be memoised
    // into a `None` that a later, better-configured call would inherit.
    if std::env::var_os("DATABASE_URL").is_none() {
        if let Err(msg) = skip_verdict(false, allow_skip()) {
            panic!("{msg}");
        }
        return None;
    }
    match TEST_DB
        .get_or_init(|| async { process_db_url().await })
        .await
        .clone()
    {
        Some(u) => Some(u),
        None => {
            if let Err(msg) = skip_verdict(true, allow_skip()) {
                panic!("{msg}");
            }
            None
        }
    }
}

/// A private, already-migrated database for one test, cloned from the template.
///
/// [`url`] gives one database per process: under `cargo test` all tests of a binary share it.
/// A test whose work reaches rows another test in the same binary would also reach asks for
/// one of these instead; it is dropped when the guard is dropped.
pub struct TestDatabase {
    url: String,
    name: String,
    admin_url: String,
    /// Kept open while the guard lives so the stale-clone sweep cannot drop it.
    _sentinel: sqlx::PgConnection,
}

impl TestDatabase {
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        let admin_url = self.admin_url.clone();
        let name = self.name.clone();
        let _ = std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(async {
                    use sqlx::Connection;
                    if let Ok(mut admin) = sqlx::PgConnection::connect(&admin_url).await {
                        let stmt = format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#);
                        let _ = sqlx::query(sqlx::AssertSqlSafe(stmt))
                            .execute(&mut admin)
                            .await;
                    }
                });
            }
        })
        .join();
    }
}

/// Clone the migration template into a database of this test's own. The name is one the
/// abandoned-clone sweep may drop, and a sentinel session keeps it visible while the guard lives.
pub async fn fresh() -> Option<TestDatabase> {
    let url = url().await?;
    let admin_url = admin_url_of(&url)?;
    let template = template_db();
    let name = format!("egret_t_{}", uuid::Uuid::new_v4().simple());
    let mut admin = admin_conn(&url).await?;
    sqlx::query("SELECT pg_advisory_lock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok()?;
    let stmt = format!(r#"CREATE DATABASE "{name}" TEMPLATE "{template}""#);
    let made = sqlx::query(sqlx::AssertSqlSafe(stmt))
        .execute(&mut admin)
        .await
        .is_ok();
    let db_url = made.then(|| {
        url.rsplit_once('/')
            .map(|(base, _)| format!("{base}/{name}"))
    });
    let sentinel = match db_url.as_ref().and_then(|u| u.as_deref()) {
        Some(u) => {
            use sqlx::Connection;
            sqlx::PgConnection::connect(u).await.ok()
        }
        None => None,
    };
    sqlx::query("SELECT pg_advisory_unlock(8_25_2026)")
        .execute(&mut admin)
        .await
        .ok();
    let (url, sentinel) = (db_url??, sentinel?);
    Some(TestDatabase {
        url,
        name,
        admin_url,
        _sentinel: sentinel,
    })
}

/// A delete of one `analytics.folders` row, held uncommitted on a connection of its own:
/// the state a request meets when the folder is deleted while it runs.
pub struct FolderBeingDeleted {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    pid: i32,
}

impl FolderBeingDeleted {
    pub async fn start(pool: &sqlx::PgPool, folder: uuid::Uuid) -> Self {
        let mut tx = pool.begin().await.expect("begin");
        let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .expect("pid");
        sqlx::query("DELETE FROM analytics.folders WHERE id = $1")
            .bind(folder)
            .execute(&mut *tx)
            .await
            .expect("delete folder");
        Self { tx, pid }
    }

    /// Commit once Postgres says somebody waits for this delete. Join it with the
    /// request under test. A request that never waits is committed after ten seconds,
    /// and the test's assertion on its answer decides.
    pub async fn commit_when_awaited(self, pool: &sqlx::PgPool) {
        for _ in 0..1000 {
            let awaited: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(self.pid)
            .fetch_one(pool)
            .await
            .expect("pg_stat_activity");
            if awaited {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        self.tx.commit().await.expect("commit");
    }
}

/// A real `catalog.warehouses` row, with the workspace and storage connection it
/// needs, and its id. `PUT …/resource-tags` refuses a warehouse id that names no
/// warehouse, so a fixture that attaches a classification needs one.
pub async fn seed_warehouse(pool: &sqlx::PgPool) -> uuid::Uuid {
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query_scalar(
        "WITH ws AS (INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id), \
              sc AS (INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
                     VALUES ($1, 'us-east-1', 'egret-test', 'AKIATEST') RETURNING id) \
         INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         SELECT $1, ws.id, sc.id FROM ws, sc RETURNING id",
    )
    .bind(format!("test-wh-{suffix}"))
    .fetch_one(pool)
    .await
    .expect("seed a warehouse")
}

#[cfg(test)]
mod tests {
    use super::{
        dotenv_file_setting_from, kind_bits, opt_out_verdict, process_db_name, skip_verdict,
        template_db, template_db_name, MigrationType, ALLOW_SKIP_VAR, CLONE_PATTERN,
        TEMPLATE_PREFIX,
    };
    use std::path::{Path, PathBuf};

    /// `kind_bits(MigrationType::Simple)` — the kind every migration in `migrations/` carries
    /// today. A literal because `kind_bits` is not a `const fn` (`is_reversible` is not), and
    /// `migration_kinds_are_distinguishable` asserts the two agree, so the literal cannot
    /// drift from the function it stands for.
    const SIMPLE: u8 = 0;

    /// A unique scratch directory, without a `tempfile` dependency this crate does not
    /// otherwise need. Removed by the caller; a leak here is a directory, not a database.
    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("egret_test_db_{tag}_{nanos}"));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    /// The bypass this whole variable exists to prevent, stated as a matrix.
    ///
    /// The mutation that fails it is making `opt_out_verdict` ignore its `dotenv`
    /// argument — i.e. honouring an opt-out that a `.env` file supplied, which is the
    /// one-line silent bypass through the exact mechanism the panic just closed.
    #[test]
    fn an_opt_out_a_dotenv_file_could_have_supplied_is_refused() {
        assert_eq!(
            opt_out_verdict(false, None),
            Ok(false),
            "unset and no file: nobody asked to skip"
        );
        assert_eq!(
            opt_out_verdict(false, Some(Path::new("/repo/.env"))),
            Ok(false),
            "a file that sets it changes nothing while the variable is not in the \
             environment — refusing here would fail runs that are not skipping at all"
        );
        assert_eq!(
            opt_out_verdict(true, None),
            Ok(true),
            "typed on the command line, with no file that could have supplied it: this is \
             the supported way to skip and it must keep working"
        );
        let refused = opt_out_verdict(true, Some(Path::new("/repo/.env")))
            .expect_err("a .env-supplied opt-out must be refused, not honoured");
        assert!(
            refused.contains("/repo/.env"),
            "must name the file to delete the line from: {refused}"
        );
        assert!(
            refused.contains(ALLOW_SKIP_VAR),
            "must name the variable: {refused}"
        );
        assert!(
            refused.contains("cargo test"),
            "must show the invocation that is still allowed, or the refusal is a wall: \
             {refused}"
        );
    }

    /// `just`'s `set dotenv-load` and `dotenvy` both search upwards, so the check has to
    /// as well: an agent working in `.claude/worktrees/<id>` is several levels below the
    /// `.env` that would supply the value.
    #[test]
    fn the_dotenv_search_walks_up_from_the_working_directory() {
        let root = scratch("dotenv_walk");
        let deep = root.join("a/b/c");
        std::fs::create_dir_all(&deep).expect("create nested dirs");

        assert_eq!(
            dotenv_file_setting_from(&deep, ALLOW_SKIP_VAR),
            None,
            "no .env anywhere above: nothing to attribute the opt-out to"
        );

        let env_file = root.join(".env");
        std::fs::write(&env_file, "DATABASE_URL=postgres://x\nUNRELATED=1\n").expect("write .env");
        assert_eq!(
            dotenv_file_setting_from(&deep, ALLOW_SKIP_VAR),
            None,
            "a .env that does not assign the variable must not be reported — otherwise \
             every developer with a .env loses the opt-out for no reason"
        );

        std::fs::write(
            &env_file,
            format!("DATABASE_URL=postgres://x\n{ALLOW_SKIP_VAR}=1\n"),
        )
        .expect("write .env");
        assert_eq!(
            dotenv_file_setting_from(&deep, ALLOW_SKIP_VAR).as_deref(),
            Some(env_file.as_path()),
            "the ancestor .env that assigns it must be found from three levels down"
        );

        // A name that merely starts with the variable is a different variable.
        std::fs::write(&env_file, format!("{ALLOW_SKIP_VAR}_NOT=1\n")).expect("write .env");
        assert_eq!(
            dotenv_file_setting_from(&deep, ALLOW_SKIP_VAR),
            None,
            "the match is on `NAME=`, not on a prefix of the name"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    /// The matrix that decides whether a database-less run is a pass or a failure.
    ///
    /// Both `false` rows are the ones that matter and neither existed before: a run with
    /// no `DATABASE_URL`, and a run where `DATABASE_URL` is set but yields nothing, both
    /// used to return `None` and let every DB-gated suite report `ok` having asserted
    /// nothing. The mutation that fails this test is making `skip_verdict` return `Ok(())`
    /// unconditionally — i.e. restoring the old behaviour.
    #[test]
    fn only_an_explicit_opt_out_turns_a_missing_database_into_a_skip() {
        assert!(
            skip_verdict(false, true).is_ok(),
            "with the opt-out set, no database must still SKIP — otherwise there is no way \
             to run the workspace suite without Postgres"
        );
        assert!(
            skip_verdict(true, true).is_ok(),
            "the opt-out is one lever and covers the unusable-database case too"
        );
        assert!(
            skip_verdict(false, false).is_err(),
            "no DATABASE_URL and no opt-out must FAIL, not skip"
        );
        assert!(
            skip_verdict(true, false).is_err(),
            "DATABASE_URL set but unusable is the shape a CI run takes when the database \
             service failed to start — it must never be green"
        );
    }

    /// The message is the whole remedy, so it has to carry both ways out.
    ///
    /// Without this the change is a wall: a developer with no Postgres sees a failure and
    /// no path forward, which is exactly the outcome this package was told not to produce.
    #[test]
    fn the_failure_message_names_both_ways_forward() {
        let msg = skip_verdict(false, false).expect_err("must fail without the opt-out");
        assert!(
            msg.contains(ALLOW_SKIP_VAR),
            "must name the opt-out variable: {msg}"
        );
        assert!(
            msg.contains("postgres://egret:egret@localhost:5432/egret_test"),
            "must name the test database, not leave the reader to guess: {msg}"
        );
        // The database that must never be named as the target — pointing tests at it has
        // previously left the dev server unable to boot.
        assert!(
            !msg.contains("localhost:5432/egret\n") && !msg.contains("localhost:5432/egret "),
            "must not suggest the DEV database: {msg}"
        );

        let unusable = skip_verdict(true, false).expect_err("must fail without the opt-out");
        assert_ne!(
            msg, unusable,
            "the two causes must read differently — 'unset' and 'set but unreachable' send \
             the reader to different places"
        );
    }

    /// The invariant that keeps [`super::drop_abandoned_clones`] unable to reach the
    /// shared database: a clone name is the prefix plus **exactly** 32 lowercase hex
    /// digits, and `egret_test` is not of that shape by three orders of magnitude.
    ///
    /// Stated here in Rust as well as in the SQL pattern because the two have to agree,
    /// and only one of them is checked by the compiler.
    #[test]
    fn a_clone_name_is_the_prefix_and_exactly_32_hex_digits() {
        let name = process_db_name();
        let hex = name
            .strip_prefix("egret_t_")
            .expect("clone names start with the prefix the sweep anchors on");
        assert_eq!(hex.len(), 32, "{name}");
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{name} must be lowercase hex — the sweep's character class is [0-9a-f]"
        );

        // And the shape of the bug this replaced. `egret_t_` is not literally a prefix
        // of `egret_test` at all — the eighth character is `e`, not `_`. `LIKE
        // 'egret_t_%'` matched anyway because `_` is a single-character wildcard there,
        // so it consumed that `e`. A regex `_` is literal, which is the whole reason the
        // sweep uses one.
        assert_eq!("egret_test".strip_prefix("egret_t_"), None);
    }

    /// The same claim, asked of Postgres — because it is Postgres' regex engine that
    /// decides, not Rust's reading of the string. Self-skips without `DATABASE_URL` ONLY
    /// under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.
    ///
    /// Deliberately does NOT go through [`super::url`]: it needs no clone, only an
    /// evaluation of the pattern, and cloning here would make the test that guards the
    /// sweep depend on the machinery the sweep protects.
    #[tokio::test]
    async fn postgres_matches_a_clone_and_never_the_shared_database() {
        use sqlx::Connection;
        // Held to the same rule this crate now imposes on everyone else: a run with no
        // database FAILS unless the operator asked for a skip. This test guards the sweep
        // that can drop a database, so "it went green" must never mean "it did not run".
        let url = match std::env::var("DATABASE_URL") {
            Ok(u) => u,
            Err(_) => {
                if let Err(msg) = super::skip_verdict(false, super::allow_skip()) {
                    panic!("{msg}");
                }
                eprintln!("skip: DATABASE_URL unset ({ALLOW_SKIP_VAR} is set)");
                return;
            }
        };
        let mut conn = match sqlx::PgConnection::connect(&url).await {
            Ok(c) => c,
            Err(e) => {
                if let Err(msg) = super::skip_verdict(true, super::allow_skip()) {
                    panic!("{msg}\n\nunderlying connect error: {e}");
                }
                eprintln!("skip: no database ({ALLOW_SKIP_VAR} is set)");
                return;
            }
        };
        let mine = process_db_name();
        let template = template_db();
        let cases: [(&str, bool); 8] = [
            (mine.as_str(), true),
            ("egret_test", false),
            ("egret", false),
            ("egret_test_template", false),
            // The generated template name, asked of the engine rather than read: the clone
            // sweep drops what it matches, so a template it can reach is a suite that dies
            // on a missing relation while another process is cloning from it.
            (template, false),
            // 16 hex digits is not 32.
            ("egret_t_0123456789abcdef", false),
            // Anchored at both ends.
            ("xegret_t_00000000000000000000000000000001", false),
            ("egret_t_00000000000000000000000000000001x", false),
        ];
        for (name, expected) in cases {
            let (matched,): (bool,) = sqlx::query_as("SELECT $1 ~ $2")
                .bind(name)
                .bind(CLONE_PATTERN)
                .fetch_one(&mut conn)
                .await
                .expect("evaluate the pattern");
            assert_eq!(matched, expected, "{name} against {CLONE_PATTERN}");
        }

        // The other direction — a TEMPLATE pattern that must never reach `egret_test`, the
        // dev `egret`, or a clone — was asserted here too, against the automatic template
        // sweep that has since been removed. It is not kept: with no production code owning
        // such a pattern, the test would have to declare the regex itself and then check it,
        // which is an oracle drawn from the same vocabulary as the thing it checks. The
        // claim belongs with whoever writes the next sweep, and the condition it would have
        // guarded is on [`super::TEMPLATE_PREFIX`].
    }

    /// **The collision this whole change exists to make impossible.**
    ///
    /// One hard-coded template name meant whichever branch migrated it last decided the
    /// schema every other branch tested against. Measured twice on 2026-10-01:
    /// `VersionMissing(160)` across 84 tests on a tree at `0159`, then `VersionMissing(163)`
    /// **mid-run** while `main` was at `0162`. So: two migration sets must never name the
    /// same template.
    ///
    /// Every pair below shares its highest version, which is the point — `max(version)` is
    /// the obvious key and it cannot tell any of these apart.
    #[test]
    fn two_migration_sets_that_share_a_head_name_different_templates() {
        let base: &[(i64, u8, &[u8])] = &[
            (1, SIMPLE, b"aaa"),
            (2, SIMPLE, b"bbb"),
            (3, SIMPLE, b"ccc"),
        ];

        // An EDITED migration in the middle: same versions, same count, same head.
        let edited: &[(i64, u8, &[u8])] = &[
            (1, SIMPLE, b"aaa"),
            (2, SIMPLE, b"edited"),
            (3, SIMPLE, b"ccc"),
        ];
        assert_ne!(
            template_db_name(base),
            template_db_name(edited),
            "an edited migration keeps its version, so only its checksum can distinguish \
             the schema it produces"
        );

        // A cherry-pick: the head is present but a migration in the middle never ran.
        let missing: &[(i64, u8, &[u8])] = &[(1, SIMPLE, b"aaa"), (3, SIMPLE, b"ccc")];
        assert_ne!(
            template_db_name(base),
            template_db_name(missing),
            "two branches can share a head and differ in the middle — this is the pair \
             `max(version)` reads as identical"
        );

        // And the ordinary case, a migration added on top.
        let ahead: &[(i64, u8, &[u8])] = &[
            (1, SIMPLE, b"aaa"),
            (2, SIMPLE, b"bbb"),
            (3, SIMPLE, b"ccc"),
            (4, SIMPLE, b"ddd"),
        ];
        assert_ne!(
            template_db_name(base),
            template_db_name(ahead),
            "the `VersionMissing` case: a longer set must not reuse a shorter one's template"
        );
    }

    /// A name must not be reachable by moving bytes between neighbouring migrations.
    ///
    /// The pair below collides under an unframed digest — `version || kind || checksum`,
    /// concatenated. Length-framing is what separates them, and this is the test that dies
    /// if the frame is removed; `assert_ne!` on two arbitrary sets would not.
    ///
    /// # ⚠ The fixture was one byte short and the test could not fail (fixed 2026-10-10,
    /// whole-branch review finding H-B)
    ///
    /// The absorbed checksum used to be `2i64.to_be_bytes()` — eight bytes, the second
    /// entry's VERSION and nothing else. The second entry is `version || kind`, nine bytes,
    /// so the two pre-images were 17 and 18 bytes long: they did not collide even unframed,
    /// and the review measured exactly that — delete
    /// `h.update((checksum.len() as u64).to_be_bytes())` from [`template_db_name`] and this
    /// test still PASSED (12 passed / 1 failed; the only death was
    /// `the_same_migration_set_always_names_the_same_template`, on its hard-coded literal
    /// digest, which dies on any digest change at all and so distinguishes nothing). The
    /// doc claimed to be "the test that dies if the frame is removed" while being the test
    /// that could not.
    ///
    /// The checksum is nine bytes now — the second entry's version followed by its KIND
    /// byte — so the unframed pre-images are byte-identical. The `assert_eq!` below pins
    /// that premise explicitly rather than leaving it to arithmetic in a comment: if a later
    /// edit makes the pair stop colliding unframed, that assertion fails and says so,
    /// instead of this test going quietly green while guarding nothing.
    ///
    /// # ⚠ Narrowed by review round 2: this pair is NOT reachable from sqlx
    ///
    /// An earlier version of this comment called it "an actual collision", which was wider
    /// than the measurement. `sqlx` sets every checksum to `Sha384` of the file bytes, so a
    /// production checksum is **always 48 bytes** and a one-byte or empty one cannot occur.
    /// The frame is still right, as the correct contract for a function whose signature
    /// accepts an arbitrary `&[u8]` — injectivity is a property worth holding whether or not
    /// today's only caller happens to stay inside the safe region. It is not a fix to an
    /// observed defect, and this comment no longer implies it was.
    #[test]
    fn a_name_cannot_be_reached_by_moving_bytes_between_migrations() {
        // Nine bytes: `(2, SIMPLE)` as the digest would feed it WITHOUT a frame — the
        // version's eight big-endian bytes, then the one kind byte. Built rather than
        // written as a literal so it cannot drift from the encoding it is absorbing.
        let mut absorbed = [0u8; 9];
        absorbed[..8].copy_from_slice(&2i64.to_be_bytes());
        absorbed[8] = SIMPLE;

        let absorbing: &[(i64, u8, &[u8])] = &[(1, SIMPLE, &absorbed)];
        let two_empty: &[(i64, u8, &[u8])] = &[(1, SIMPLE, b""), (2, SIMPLE, b"")];

        // The premise, asserted instead of asserted-about: with no length frame both sets
        // feed the hasher exactly the same bytes. This is the half that makes the
        // `assert_ne!` below able to fail — see the ⚠ note above.
        fn unframed(migrations: &[(i64, u8, &[u8])]) -> Vec<u8> {
            let mut set = migrations.to_vec();
            set.sort_unstable();
            let mut out = Vec::new();
            for (version, kind, checksum) in &set {
                out.extend_from_slice(&version.to_be_bytes());
                out.push(*kind);
                out.extend_from_slice(checksum);
            }
            out
        }
        assert_eq!(
            unframed(absorbing),
            unframed(two_empty),
            "this fixture only tests the frame while the two sets are INDISTINGUISHABLE \
             without it; if these pre-images differ, the `assert_ne!` below passes for a \
             reason that has nothing to do with framing"
        );

        assert_ne!(
            template_db_name(absorbing),
            template_db_name(two_empty),
            "without a length frame these two digest identical bytes, so one migration set \
             would silently clone the other's template"
        );
    }

    /// The other half of Step 2: the same set must name the same template, every time and
    /// from any order.
    ///
    /// Without this, "never a wrong template" could be satisfied by a name that changes on
    /// every call — which is not isolation, it is re-running 162 migrations per test binary,
    /// the ~7 s this crate exists to pay once.
    #[test]
    fn the_same_migration_set_always_names_the_same_template() {
        let forward: &[(i64, u8, &[u8])] = &[
            (1, SIMPLE, b"aaa"),
            (2, SIMPLE, b"bbb"),
            (3, SIMPLE, b"ccc"),
        ];
        assert_eq!(
            template_db_name(forward),
            template_db_name(forward),
            "the name must not depend on when it was asked for"
        );

        let shuffled: &[(i64, u8, &[u8])] = &[
            (3, SIMPLE, b"ccc"),
            (1, SIMPLE, b"aaa"),
            (2, SIMPLE, b"bbb"),
        ];
        assert_eq!(
            template_db_name(forward),
            template_db_name(shuffled),
            "the name is a function of the SET, not of the order the migrator lists it in"
        );

        // And it is stable across processes, which is the property no in-process assertion
        // can reach: pinned as a literal so a change to the digest's input framing has to be
        // a deliberate edit here rather than a silent full rebuild for everybody.
        assert_eq!(
            template_db_name(forward),
            "egret_test_tmpl_68247d1687949e664065c5a317091b52",
            "the digest changed shape; every developer rebuilds their template, which is \
             fine once and a bug if it happens by accident"
        );
    }

    /// **The gap review round 2 found: `(version, checksum)` does not carry the TYPE.**
    ///
    /// Rename `migrations/0162_data_apps_permissions.sql` to `…_permissions.down.sql` and
    /// change not one byte. `sqlx` reads the type from the suffix and trims the suffix off
    /// `description`, so both trees produce the single entry `(162, Sha384(the same bytes))`.
    /// Before the type was folded in, both named the SAME template — while `Migrator::run`
    /// skips `is_down_migration()`, so the renamed tree's template never receives 162 and a
    /// branch on it clones the other's schema. That is this crate's own bug, re-entered.
    ///
    /// Unreachable today — `migrations/` holds no `.up.sql` or `.down.sql` — and asserted
    /// anyway, because a bound on reach is not a bound on behaviour.
    #[test]
    fn a_renamed_migration_of_a_different_type_names_a_different_template() {
        let checksum: &[u8] = b"identical file bytes";
        let simple: &[(i64, u8, &[u8])] = &[(162, kind_bits(MigrationType::Simple), checksum)];
        let down: &[(i64, u8, &[u8])] =
            &[(162, kind_bits(MigrationType::ReversibleDown), checksum)];
        let up: &[(i64, u8, &[u8])] = &[(162, kind_bits(MigrationType::ReversibleUp), checksum)];

        assert_ne!(
            template_db_name(simple),
            template_db_name(down),
            "same version, byte-identical file, and only a `.down.sql` suffix between them — \
             `Migrator::run` applies one and skips the other, so they are two schemas"
        );
        assert_ne!(
            template_db_name(simple),
            template_db_name(up),
            "a `.up.sql` is applied like a `Simple` one TODAY, but the pair is not the same \
             migration set, and treating them as one is a bound on sqlx's behaviour rather \
             than on this function's"
        );
        assert_ne!(
            template_db_name(up),
            template_db_name(down),
            "the up and down halves of one reversible migration are the two schemas this \
             whole fold exists to separate"
        );
    }

    /// The instrument behind that fold, asked of the real enum.
    ///
    /// `kind_bits` is derived from `is_reversible`/`is_down_migration` rather than from the
    /// discriminant, so it cannot be read off the source — it has to be measured. The
    /// mutation this kills is making `kind_bits` return a constant, which silently restores
    /// the `(version, checksum)` behaviour while the fold still LOOKS present in the digest.
    #[test]
    fn migration_kinds_are_distinguishable() {
        let simple = kind_bits(MigrationType::Simple);
        let up = kind_bits(MigrationType::ReversibleUp);
        let down = kind_bits(MigrationType::ReversibleDown);
        assert_ne!(simple, up, "Simple vs ReversibleUp");
        assert_ne!(simple, down, "Simple vs ReversibleDown");
        assert_ne!(
            up, down,
            "ReversibleUp vs ReversibleDown — the one that decides whether \
             `Migrator::run` applies the migration at all"
        );
        // Said as values too, so a future sqlx that changes what the predicates answer
        // fails here rather than quietly renaming every template on every machine.
        assert_eq!((simple, up, down), (0, 1, 3));
        assert_eq!(
            SIMPLE, simple,
            "the fixtures' `SIMPLE` literal stands for this function's answer, and a literal \
             that no longer does is a fixture asserting the wrong migration set"
        );
    }

    /// A digest of nothing is a perfectly stable name for the wrong database.
    ///
    /// `a-zero-is-unfalsifiable-alone`: if the migration list came back empty, the obvious
    /// implementation would hash zero bytes, every process would agree on the answer, an
    /// EMPTY template would be created, and every DB-gated test in the workspace would fail
    /// on a missing relation — with the naming looking like it worked. It panics instead.
    #[test]
    #[should_panic(expected = "migration set is EMPTY")]
    fn an_empty_migration_set_cannot_name_a_template() {
        let _ = template_db_name(&[]);
    }

    /// The instrument check, against the real migrator rather than fixtures.
    ///
    /// Equality with the directory, not a floor: `egret-metastore`'s own
    /// `every_migration_on_disk_is_embedded` records that `len() >= 7` stayed green while the
    /// binary carried 130 migrations and the directory held 131. The digest here is only as
    /// good as its input, so the input is checked where it is consumed as well.
    #[test]
    fn the_embedded_migration_set_is_the_directory_and_names_this_template() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
        let on_disk = std::fs::read_dir(&dir)
            .expect("migrations/ is readable from the crate dir")
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".sql"))
            })
            .count();
        assert!(
            on_disk > 0,
            "read no migrations from {dir:?}; this test's own instrument is broken, and a \
             zero here would otherwise agree with an empty embedded set"
        );
        assert_eq!(
            super::MIGRATOR.migrations.len(),
            on_disk,
            "the digest is taken over the EMBEDDED set, so a set that is not the directory \
             names a template whose schema is not this branch's"
        );

        let name = template_db();
        let hex = name
            .strip_prefix(TEMPLATE_PREFIX)
            .unwrap_or_else(|| panic!("{name} must start with {TEMPLATE_PREFIX}"));
        assert_eq!(hex.len(), 32, "{name}");
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{name} must be lowercase hex — a `LIKE 'egret_test_tmpl%'` listing is how these \
             are found by hand, and mixed case makes that listing lie"
        );
        assert!(
            name.len() <= 63,
            "Postgres truncates an identifier past 63 bytes, and two truncated template \
             names can collide where the full ones do not: {name} is {} bytes",
            name.len()
        );
        assert_eq!(
            name,
            template_db(),
            "memoised once per process: the clone and the migration must name one database"
        );
        assert_eq!(
            name.strip_prefix("egret_t_"),
            None,
            "the clone sweep anchors on `egret_t_` and DROPS what it matches, so a template \
             must not be of that shape: {name}"
        );
    }
}
