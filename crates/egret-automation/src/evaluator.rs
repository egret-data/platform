//! Running an alert's query and deciding whether it fires.
//!
//! # Whose permissions the query runs with
//!
//! This is the security decision of the whole subsystem (§5.2). A schedule runs
//! with nobody logged in, and the obvious implementation runs it as a service
//! account — which turns every alert into a privilege-escalation primitive:
//! write SQL against a table you cannot read, receive its rows by email.
//!
//! So the query runs as the schedule's **owner**, and authorization is settled
//! by the engine at RUN time, not remembered from save time:
//!
//! - The identity handed to the connector is the owner's — their engine
//!   username, and for a delegated engine a token minted for *them*.
//! - If the owner has lost access, the engine refuses and the run is recorded
//!   as `error`. It does not fall back to a service identity, and it does not
//!   quietly keep delivering data the owner may no longer see.
//! - If no token can be minted for the owner (deactivated, no refresh token),
//!   that is an error too. A missing owner credential must never degrade into
//!   "run it as whoever the process is".
//!
//! Identity resolution is deliberately its own function, and execution is
//! behind a trait, so both are assertable without an engine — a fake runner can
//! be asked which identity it was handed.

use egret_analytics_api::engine_token::EngineTokenMinter;
use egret_auth::users::UserRepo;
use egret_core::{TabularResult, UserId};
use egret_metastore::Db;
use egret_query::{DatabaseRepo, Delegation, DelegationError};
use uuid::Uuid;

use crate::validator::{should_fire, ValidatorError};
use egret_automation_api::ValidatorType;

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("schedule has no owner to run as")]
    NoOwner,
    #[error("could not obtain engine credentials for the owner: {0}")]
    OwnerCredentials(String),
    #[error("query failed: {0}")]
    Query(String),
    #[error("alert query must return a number or NULL in its first column, got {0}")]
    NotANumber(String),
    #[error("{0}")]
    Validator(#[from] ValidatorError),
    #[error("schedule is not runnable: {0}")]
    NotRunnable(&'static str),
    /// A `dataapi_alert`'s owner lost `data_api_endpoint:read` on the
    /// endpoint it watches (or, unscoped, on the workspace) after the
    /// schedule was saved (Task 4, Z2). The `dataapi_alert` analogue of an
    /// engine alert's owner losing table access — recorded as `error`, never
    /// silently kept running, and never falls back to a service identity.
    #[error("owner can no longer read the watched Data API endpoint")]
    EndpointAccessRevoked,
    /// KI-389: the owner is Blocked (an explicit deny grant) on a dataset this schedule reads
    /// through its chart or dashboard. Recorded as `error`; nothing is queried, rendered or sent.
    #[error("owner is Blocked on a dataset this schedule reads; nothing was run or sent")]
    DatasetBlocked,
    /// KI-394 (S4): the schedule targets a chart, dashboard or dataset in the trash. Recorded as
    /// `error`; nothing is queried, rendered or sent.
    #[error("schedule targets an item in the trash; restore it first")]
    TargetTrashed,
    /// A `dbt_alert`'s owner lost `dbt:read` or `dbt:run:read` after the alert was saved (P4.5).
    /// Recorded as `error`, and nothing is measured or sent.
    #[error("owner can no longer read this project")]
    DbtAccessRevoked,
    /// The renderer (`egret-renderer`) refused or could not be reached. Its
    /// own message rides through verbatim — it is already redacted of the
    /// render token (`renderer/server.js`'s `safeLocation`) before it ever
    /// leaves that process.
    #[error("render failed: {0}")]
    Render(String),
}

/// The engine identity a run executes under. Never constructed from the caller
/// or the process — only from an owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIdentity {
    pub session_user: Option<String>,
    pub bearer_token: Option<String>,
}

/// Execution seam, so the evaluator (and, via the same trait, the render
/// payload builder — see `render::payload`) can be tested without an engine.
///
/// `limit` is the caller's row cap, not a fixed constant of this trait: an
/// alert only ever reads the first cell of the first row (`evaluate` passes
/// `Some(1)`), while a rendered chart card needs its full saved `row_limit`.
/// Baking `1` into the runner itself — as this used to do — would silently
/// truncate every rendered report to one row per card.
#[async_trait::async_trait]
pub trait QueryRunner: Send + Sync {
    async fn run(
        &self,
        database_id: Uuid,
        sql: &str,
        identity: &RunIdentity,
        limit: Option<usize>,
    ) -> Result<TabularResult, String>;
}

/// The production runner: the same `run_query` path the interactive endpoints
/// use, so a scheduled query, a hand-run one, and a rendered report card all
/// go through identical code.
pub struct EngineRunner {
    pub databases: DatabaseRepo,
    pub factory: std::sync::Arc<dyn egret_query::execution::connector::ConnectorFactory>,
    pub limits: egret_query::execution::model::Limits,
}

/// The text a `QueryRunner` failure carries. `EngineError::Engine` is the engine's own
/// SQL rejection: keep its inner message so [`runtime_formula_error_message`] can classify
/// it the same way `egret_bi` does (the `"engine: "` Display prefix would hide it).
fn engine_error_text(e: egret_query::execution::EngineError) -> String {
    match e {
        egret_query::execution::EngineError::Engine(msg)
        | egret_query::execution::EngineError::EngineCode { message: msg, .. } => msg,
        other => other.to_string(),
    }
}

/// Route a `QueryRunner` failure through `egret_bi`'s shared runtime formula-error mapping
/// so a saved formula the engine rejects reads the same in automation as on a chart,
/// dashboard card or Preview run. Other engine failures keep their own message.
pub fn runtime_formula_error_message(message: String) -> String {
    match egret_bi::runtime_formula_error(egret_bi::BiError::Engine(message)) {
        egret_bi::BiError::Coded { body, .. } => body["error"]
            .as_str()
            .unwrap_or("formula rejected by the engine")
            .to_string(),
        egret_bi::BiError::Engine(msg) => msg,
        other => other.to_string(),
    }
}

#[async_trait::async_trait]
impl QueryRunner for EngineRunner {
    async fn run(
        &self,
        database_id: Uuid,
        sql: &str,
        identity: &RunIdentity,
        limit: Option<usize>,
    ) -> Result<TabularResult, String> {
        egret_query::execution::run_query(
            &self.databases,
            &*self.factory,
            database_id,
            sql,
            limit,
            identity.session_user.clone(),
            identity.bearer_token.clone(),
            &self.limits,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .map_err(engine_error_text)
    }
}

/// Build the engine identity for `owner`.
///
/// A delegated engine gets the choice SQL Lab makes
/// ([`egret_query::delegation_identity`]): a token minted for the owner, or in
/// impersonate mode the owner's engine username. A non-delegated one gets the
/// username too. Either way the identity is the owner's — there is no branch here
/// that yields a service identity, which is the point.
///
/// Nothing on the way to the engine needs a sign-in from the owner, so an owner who
/// has been disabled or removed from the workspace is refused here
/// ([`ensure_owner_may_run`]), on every kind of connection.
///
/// `workspace_id` is the caller's own schedule/render workspace, and it is
/// the ONLY thing standing between this function and the `database_id`
/// disclosure: `query.databases` carries no other cross-tenant guard below
/// this point — `crates/egret-query/src/execution/job.rs`'s `run_query` opens
/// the connection's secret by id alone, resolving the credential from
/// whatever `workspace_id` the row itself names (proven live: corrupting
/// workspace 2's vault entry flipped an unscoped run from `success` to
/// `Access denied for user 'ws2svc'`). `get_in_workspace` — the same guard
/// `port_impl.rs`'s `connect_as` already applies for the interactive port —
/// refuses BEFORE any connection is opened, so a foreign or nonexistent
/// `database_id` never reaches `open_secret` at all. This is the ONLY call
/// site of `databases.get`/`open_secret` reachable from `egret-automation`
/// (both `AutomationRunner`'s alert/report paths and `render::payload`'s
/// `run_card` call this before ever calling `QueryRunner::run` with the same
/// `database_id`), so gating here closes the batch path the same way
/// `connect_as` already closes the interactive one.
pub async fn owner_identity(
    db: &Db,
    owner: Uuid,
    workspace_id: Uuid,
    database_id: Uuid,
    databases: &DatabaseRepo,
    users: &UserRepo,
    minter: &dyn EngineTokenMinter,
) -> Result<RunIdentity, EvalError> {
    let database = databases
        .get_in_workspace(workspace_id, database_id)
        .await
        .map_err(|e| EvalError::Query(e.to_string()))?;
    ensure_owner_may_run(db, workspace_id, owner).await?;
    let refused = |e: DelegationError| {
        EvalError::OwnerCredentials(match e {
            DelegationError::Token(e) => e.to_string(),
            DelegationError::Username(e) => e.to_string(),
        })
    };
    let identity = egret_query::delegation_identity(&database, UserId(owner), users, minter)
        .await
        .map_err(refused)?;
    let (username, bearer_token) = match identity {
        // What SQL Lab and BI send on such a connection.
        Delegation::NotDelegated => (
            users
                .find_by_id(UserId(owner))
                .await
                .map_err(|e| EvalError::OwnerCredentials(e.to_string()))?
                .ok_or(EvalError::NoOwner)?
                .email,
            None,
        ),
        Delegation::Impersonate { username } => (username, None),
        Delegation::Token {
            username,
            access_token,
        } => (username, Some(access_token)),
    };
    Ok(RunIdentity {
        session_user: Some(username),
        bearer_token,
    })
}

/// Refuse an owner who is disabled or deleted, or who holds no role in the workspace (a
/// platform admin needs none). The schedule has nobody to run as until the owner is back
/// or changed, and the run log says so in those words.
pub(crate) async fn ensure_owner_may_run(
    db: &Db,
    workspace_id: Uuid,
    owner: Uuid,
) -> Result<(), EvalError> {
    use egret_workspace::context::ContextError;
    match egret_workspace::context::for_user(db, workspace_id, owner).await {
        Ok(_) => Ok(()),
        Err(ContextError::Inactive | ContextError::NotMember) => Err(EvalError::NoOwner),
        Err(e @ ContextError::Lookup(_)) => Err(EvalError::OwnerCredentials(e.to_string())),
    }
}

/// What a completed evaluation decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    pub fired: bool,
    pub value: Option<f64>,
    /// The triggering row, for the notification body.
    pub rows: serde_json::Value,
    /// The query's own column names, carried so an attached CSV can be headed
    /// with what the user actually selected. Without them the header falls back
    /// to `column_1`, which is worse than useless in a 3am email: it makes the
    /// reader map positions by hand against SQL they cannot see.
    pub columns: Vec<String>,
}

/// Run `sql` as `identity` and apply the validator.
pub async fn evaluate(
    runner: &dyn QueryRunner,
    database_id: Uuid,
    sql: &str,
    validator: ValidatorType,
    validator_config: &serde_json::Value,
    identity: &RunIdentity,
) -> Result<Evaluation, EvalError> {
    // An alert only ever reads the first cell of the first row (§5.2's
    // `first_cell`), so it asks the runner for exactly one.
    let result = runner
        .run(database_id, sql, identity, Some(1))
        .await
        .map_err(|e| EvalError::Query(runtime_formula_error_message(e)))?;

    let value = first_cell(&result)?;
    let fired = should_fire(validator, validator_config, value)?;
    let rows = serde_json::to_value(&result.rows).unwrap_or(serde_json::Value::Null);
    let columns = result.columns.iter().map(|c| c.name.clone()).collect();
    Ok(Evaluation {
        fired,
        value,
        rows,
        columns,
    })
}

/// The first column of the first row (§5.2), as a number.
///
/// A non-numeric, non-null cell is an ERROR rather than "no value": an alert
/// whose query returns a string has been written wrongly, and reporting that as
/// "condition not met" would hide the mistake for as long as the alert exists.
fn first_cell(result: &TabularResult) -> Result<Option<f64>, EvalError> {
    let Some(row) = result.rows.first() else {
        return Ok(None); // no rows: nothing observed
    };
    let Some(cell) = row.first() else {
        return Ok(None);
    };
    match cell {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(n) => Ok(n.as_f64()),
        serde_json::Value::Bool(b) => Ok(Some(if *b { 1.0 } else { 0.0 })),
        // Engines return numerics as strings often enough (decimals, bigints)
        // that refusing a numeric string would break ordinary alerts.
        serde_json::Value::String(s) => s
            .parse::<f64>()
            .map(Some)
            .map_err(|_| EvalError::NotANumber(format!("{s:?}"))),
        other => Err(EvalError::NotANumber(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_core::tabular::ColumnMeta;
    use std::sync::Mutex;

    fn result_of(cells: Vec<serde_json::Value>) -> TabularResult {
        TabularResult {
            columns: vec![ColumnMeta {
                name: "v".into(),
                ty: "bigint".into(),
            }],
            row_count: cells.len() as u64,
            rows: cells.into_iter().map(|c| vec![c]).collect(),
            bytes_scanned: None,
            truncated: false,
        }
    }

    /// Records the identity it was handed, so "ran as the owner" is checkable.
    struct SpyRunner {
        seen: Mutex<Option<RunIdentity>>,
        answer: Result<TabularResult, String>,
    }

    impl SpyRunner {
        fn returning(cells: Vec<serde_json::Value>) -> Self {
            Self {
                seen: Mutex::new(None),
                answer: Ok(result_of(cells)),
            }
        }
        fn refusing(msg: &str) -> Self {
            Self {
                seen: Mutex::new(None),
                answer: Err(msg.to_string()),
            }
        }
    }

    #[async_trait::async_trait]
    impl QueryRunner for SpyRunner {
        async fn run(
            &self,
            _db: Uuid,
            _sql: &str,
            identity: &RunIdentity,
            _limit: Option<usize>,
        ) -> Result<TabularResult, String> {
            *self.seen.lock().unwrap() = Some(identity.clone());
            self.answer.clone()
        }
    }

    fn owner_id() -> RunIdentity {
        RunIdentity {
            session_user: Some("alice".into()),
            bearer_token: Some("owner-token".into()),
        }
    }

    #[tokio::test]
    async fn the_query_is_executed_with_the_identity_it_was_given() {
        // The evaluator must pass the owner's identity through untouched — a
        // dropped token would silently downgrade the run to whatever the engine
        // does for an anonymous connection.
        let runner = SpyRunner::returning(vec![serde_json::json!(7)]);
        evaluate(
            &runner,
            Uuid::new_v4(),
            "SELECT count(*) FROM orders",
            ValidatorType::NotNull,
            &serde_json::json!({}),
            &owner_id(),
        )
        .await
        .unwrap();
        assert_eq!(
            runner.seen.lock().unwrap().clone(),
            Some(owner_id()),
            "the engine must see the owner's identity, unmodified"
        );
    }

    #[tokio::test]
    async fn an_owner_denied_by_the_engine_is_an_error_not_a_silent_pass() {
        // THE privilege-escalation guard. The owner lost access; the engine
        // refuses. The run must fail loudly rather than return rows, and
        // nothing may retry it under another identity.
        let runner = SpyRunner::refusing("Access Denied: Cannot select from table orders");
        let err = evaluate(
            &runner,
            Uuid::new_v4(),
            "SELECT count(*) FROM orders",
            ValidatorType::NotNull,
            &serde_json::json!({}),
            &owner_id(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&err, EvalError::Query(m) if m.contains("Access Denied")),
            "expected the engine's refusal to surface: {err:?}"
        );
    }

    #[tokio::test]
    async fn a_firing_evaluation_carries_the_value_and_the_row() {
        let runner = SpyRunner::returning(vec![serde_json::json!(42)]);
        let out = evaluate(
            &runner,
            Uuid::new_v4(),
            "q",
            ValidatorType::NotNull,
            &serde_json::json!({}),
            &owner_id(),
        )
        .await
        .unwrap();
        assert!(out.fired);
        assert_eq!(out.value, Some(42.0));
        assert_eq!(out.rows[0][0], 42, "the triggering row rides along");
    }

    #[tokio::test]
    async fn the_evaluation_carries_the_querys_column_names() {
        // They end up as the CSV header in the alert email. Dropping them
        // leaves a reader mapping `column_1` against SQL they cannot see.
        let runner = SpyRunner::returning(vec![serde_json::json!(7)]);
        let out = evaluate(
            &runner,
            Uuid::new_v4(),
            "q",
            ValidatorType::NotNull,
            &serde_json::json!({}),
            &owner_id(),
        )
        .await
        .unwrap();
        assert_eq!(out.columns, vec!["v".to_string()]);
    }

    #[tokio::test]
    async fn an_empty_result_does_not_fire() {
        let runner = SpyRunner::returning(vec![]);
        let out = evaluate(
            &runner,
            Uuid::new_v4(),
            "q",
            ValidatorType::NotNull,
            &serde_json::json!({}),
            &owner_id(),
        )
        .await
        .unwrap();
        assert!(!out.fired, "no rows is not a trigger");
        assert_eq!(out.value, None);
    }

    #[test]
    fn the_first_cell_reads_the_shapes_engines_actually_return() {
        assert_eq!(first_cell(&result_of(vec![])).unwrap(), None);
        assert_eq!(
            first_cell(&result_of(vec![serde_json::Value::Null])).unwrap(),
            None
        );
        assert_eq!(
            first_cell(&result_of(vec![serde_json::json!(3)])).unwrap(),
            Some(3.0)
        );
        assert_eq!(
            first_cell(&result_of(vec![serde_json::json!(2.5)])).unwrap(),
            Some(2.5)
        );
        // Decimals and bigints commonly arrive as strings.
        assert_eq!(
            first_cell(&result_of(vec![serde_json::json!("12.75")])).unwrap(),
            Some(12.75)
        );
        assert_eq!(
            first_cell(&result_of(vec![serde_json::json!(true)])).unwrap(),
            Some(1.0)
        );
        assert_eq!(
            first_cell(&result_of(vec![serde_json::json!(false)])).unwrap(),
            Some(0.0)
        );
    }

    #[test]
    fn a_non_numeric_cell_is_an_error_rather_than_a_quiet_no_fire() {
        // An alert selecting a name instead of a count is a mistake. Reporting
        // it as "condition not met" would hide that for the life of the alert.
        assert!(matches!(
            first_cell(&result_of(vec![serde_json::json!("pending")])),
            Err(EvalError::NotANumber(_))
        ));
        assert!(matches!(
            first_cell(&result_of(vec![serde_json::json!({"a": 1})])),
            Err(EvalError::NotANumber(_))
        ));
    }

    // ── owner_identity: where the security property is actually decided ─────

    /// Records which user a token was minted for, and can refuse.
    struct SpyMinter {
        minted_for: Mutex<Vec<Uuid>>,
        refuse: bool,
    }

    #[async_trait::async_trait]
    impl EngineTokenMinter for SpyMinter {
        async fn mint(
            &self,
            user_id: Uuid,
        ) -> Result<
            egret_analytics_api::engine_token::EngineToken,
            egret_analytics_api::engine_token::BrokerError,
        > {
            self.minted_for.lock().unwrap().push(user_id);
            if self.refuse {
                return Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken);
            }
            Ok(egret_analytics_api::engine_token::EngineToken {
                access_token: format!("token-for-{user_id}"),
                expires_at: chrono::Utc::now() + chrono::Duration::minutes(5),
            })
        }
    }

    async fn seed_db_and_users(
        db: &egret_metastore::Db,
        delegated: bool,
    ) -> (Uuid, Uuid, Uuid, Uuid) {
        let mk_user = |email: String| async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO users (email, provider) VALUES ($1,'local') RETURNING id",
            )
            .bind(email)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        };
        let owner = mk_user(format!("owner_{}@t.local", Uuid::new_v4().simple())).await;
        let other = mk_user(format!("other_{}@t.local", Uuid::new_v4().simple())).await;
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t',$2) RETURNING id",
        )
        .bind(format!("w-{}", Uuid::new_v4().simple()))
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let database: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (name, engine, host, port, workspace_id, delegated) \
             VALUES ($1,'trino','localhost',8080,$2,$3) RETURNING id",
        )
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .bind(ws)
        .bind(delegated)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        egret_workspace::members::MemberRepo::new(db.clone())
            .add(
                egret_core::WorkspaceId(ws),
                "user",
                owner,
                "ws_viewer",
                UserId(other),
            )
            .await
            .unwrap();
        (owner, other, ws, database)
    }

    fn repos(db: &egret_metastore::Db) -> (DatabaseRepo, UserRepo) {
        let secrets = egret_secrets::SecretStore::new(db.clone(), None);
        let ws_secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets.clone());
        (
            DatabaseRepo::new(db.clone(), secrets, ws_secrets),
            UserRepo::new(db.clone()),
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_token_is_minted_for_the_owner_and_nobody_else(pool: sqlx::PgPool) {
        // THE assertion of §5.2. A schedule runs with nobody logged in, so the
        // only thing standing between "alert" and "read any table by email" is
        // that this token belongs to the owner. `other` exists precisely so the
        // assertion cannot pass by there being only one user to choose.
        let db = egret_metastore::Db { pool };
        let (owner, other, ws, database) = seed_db_and_users(&db, true).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: false,
        };

        let identity = owner_identity(&db, owner, ws, database, &databases, &users, &minter)
            .await
            .unwrap();

        assert_eq!(
            *minter.minted_for.lock().unwrap(),
            vec![owner],
            "the engine token must be minted for the OWNER"
        );
        assert_ne!(owner, other);
        assert_eq!(
            identity.bearer_token.as_deref(),
            Some(format!("token-for-{owner}").as_str())
        );
        assert!(
            identity.session_user.is_some(),
            "the engine principal must be named too"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_owner_with_no_mintable_token_fails_instead_of_falling_back(pool: sqlx::PgPool) {
        // A deactivated owner, or one whose refresh token is gone. The only
        // safe answer is to stop: running anyway — unauthenticated, or as the
        // service — is the escalation this whole design exists to prevent, and
        // it would look like an alert that simply kept working.
        let db = egret_metastore::Db { pool };
        let (owner, _other, ws, database) = seed_db_and_users(&db, true).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true,
        };

        let err = owner_identity(&db, owner, ws, database, &databases, &users, &minter)
            .await
            .unwrap_err();
        assert!(
            matches!(err, EvalError::OwnerCredentials(_)),
            "must refuse, not degrade: {err:?}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_non_delegated_engine_is_given_the_owners_email_as_sql_lab_does(pool: sqlx::PgPool) {
        // No token to mint, but the identity must still be the owner's rather
        // than a shared connection user.
        let db = egret_metastore::Db { pool };
        let (owner, _other, ws, database) = seed_db_and_users(&db, false).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true, // would fail if it were called at all
        };

        let identity = owner_identity(&db, owner, ws, database, &databases, &users, &minter)
            .await
            .unwrap();
        assert!(
            minter.minted_for.lock().unwrap().is_empty(),
            "a non-delegated engine must not mint"
        );
        let email: String = sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1")
            .bind(owner)
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(identity.session_user, Some(email));
        assert_eq!(identity.bearer_token, None);
    }

    // ── an impersonating connection: no token, so the owner is checked here ──

    /// An impersonating connection whose workspace `owner` belongs to.
    async fn seed_impersonating(db: &egret_metastore::Db) -> (Uuid, Uuid, Uuid) {
        let (owner, _other, ws, database) = seed_db_and_users(db, true).await;
        sqlx::query("UPDATE query.databases SET options = '{\"impersonate\": true}' WHERE id = $1")
            .bind(database)
            .execute(&db.pool)
            .await
            .unwrap();
        (owner, ws, database)
    }

    /// What `owner_identity` answers, with a minter that would refuse if it were asked.
    async fn impersonating_identity(
        db: &egret_metastore::Db,
        owner: Uuid,
        ws: Uuid,
        database: Uuid,
    ) -> (Result<RunIdentity, EvalError>, usize) {
        let (databases, users) = repos(db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true,
        };
        let identity = owner_identity(db, owner, ws, database, &databases, &users, &minter).await;
        let minted = minter.minted_for.lock().unwrap().len();
        (identity, minted)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_impersonating_engine_runs_under_the_owners_name_with_no_token(pool: sqlx::PgPool) {
        let db = egret_metastore::Db { pool };
        let (owner, ws, database) = seed_impersonating(&db).await;

        let (identity, minted) = impersonating_identity(&db, owner, ws, database).await;
        let identity = identity.unwrap();

        let username = UserRepo::new(db.clone())
            .ensure_username(UserId(owner))
            .await
            .unwrap();
        assert_eq!(identity.session_user, Some(username));
        assert_eq!(identity.bearer_token, None);
        assert_eq!(minted, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_disabled_owner_is_not_impersonated(pool: sqlx::PgPool) {
        let db = egret_metastore::Db { pool };
        let (owner, ws, database) = seed_impersonating(&db).await;
        sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
            .bind(owner)
            .execute(&db.pool)
            .await
            .unwrap();

        let (identity, _) = impersonating_identity(&db, owner, ws, database).await;
        assert!(matches!(identity, Err(EvalError::NoOwner)), "{identity:?}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_owner_removed_from_the_workspace_is_not_impersonated(pool: sqlx::PgPool) {
        let db = egret_metastore::Db { pool };
        let (owner, ws, database) = seed_impersonating(&db).await;
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'",
        )
        .bind(owner)
        .execute(&db.pool)
        .await
        .unwrap();

        let (identity, _) = impersonating_identity(&db, owner, ws, database).await;
        assert!(matches!(identity, Err(EvalError::NoOwner)), "{identity:?}");
    }

    // ── who may still run at all ────────────────────────────────────────────

    /// Make `owner` what `change` says, then ask for an identity on a connection of each kind.
    async fn refused_on_every_kind_of_connection(pool: sqlx::PgPool, change: &'static str) {
        let db = egret_metastore::Db { pool };
        for (delegated, options) in [
            (false, "{}"),
            (false, "{\"impersonate\": true}"),
            (true, "{}"),
            (true, "{\"impersonate\": true}"),
        ] {
            let (owner, _other, ws, database) = seed_db_and_users(&db, delegated).await;
            sqlx::query("UPDATE query.databases SET options = $2::jsonb WHERE id = $1")
                .bind(database)
                .bind(options)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(change)
                .bind(owner)
                .execute(&db.pool)
                .await
                .unwrap();
            let (databases, users) = repos(&db);
            let minter = SpyMinter {
                minted_for: Mutex::new(vec![]),
                refuse: false,
            };
            let identity =
                owner_identity(&db, owner, ws, database, &databases, &users, &minter).await;
            assert!(
                matches!(identity, Err(EvalError::NoOwner)),
                "delegated={delegated} options={options}: {identity:?}"
            );
            assert!(minter.minted_for.lock().unwrap().is_empty());
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_disabled_owner_runs_nothing(pool: sqlx::PgPool) {
        refused_on_every_kind_of_connection(
            pool,
            "UPDATE users SET status = 'disabled' WHERE id = $1",
        )
        .await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_owner_removed_from_the_workspace_runs_nothing(pool: sqlx::PgPool) {
        refused_on_every_kind_of_connection(
            pool,
            "DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'",
        )
        .await;
    }

    // ── the database_id sibling: F1 (round 4) — the run-time half ───────────

    #[sqlx::test(migrations = "../../migrations")]
    async fn owner_identity_refuses_a_database_id_from_another_workspace(pool: sqlx::PgPool) {
        // §4's F1: `database_id` carried NO workspace check anywhere below the
        // route — `evaluator::owner_identity` and
        // `crates/egret-query/src/execution/job.rs`'s `run_query` both called
        // `databases.get`/`open_secret` by id alone, so a schedule in
        // workspace 1 could open workspace 2's connection, and (proven live
        // against the dev StarRocks by corrupting workspace 2's own vault
        // entry) workspace 2's own vaulted credential. `owner_identity` is
        // the ONE place both automation call paths (the alert evaluator and
        // `build_chart_report`/`run_card`) pass `database_id` through before
        // ever reaching a `QueryRunner`, so gating it here — with the SAME
        // `get_in_workspace` guard `port_impl.rs`'s `connect_as` already uses
        // for the interactive port — closes the run-time half for every
        // automation caller, including a row written before the write-side
        // fix (or by anything that bypassed the route) that still names a
        // foreign `database_id` today.
        let db = egret_metastore::Db { pool };
        let (owner, _other, ws1, _db1) = seed_db_and_users(&db, false).await;
        let (_owner2, _other2, _ws2, foreign_database) = seed_db_and_users(&db, false).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true, // would fail if it were reached at all
        };

        let err = owner_identity(
            &db,
            owner,
            ws1,
            foreign_database,
            &databases,
            &users,
            &minter,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&err, EvalError::Query(m) if m.contains("not found")),
            "a foreign database_id must be refused before any connection opens: {err:?}"
        );
        assert!(
            minter.minted_for.lock().unwrap().is_empty(),
            "refused before the minter (and therefore before the engine) is ever reached"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn owner_identity_refuses_a_database_id_that_exists_nowhere(pool: sqlx::PgPool) {
        // Foreign and nonexistent must be indistinguishable — the same rule
        // `validate_targets_in_workspace` follows for chart/dashboard/target,
        // so this endpoint cannot become an existence oracle either.
        let db = egret_metastore::Db { pool };
        let (owner, _other, ws1, _db1) = seed_db_and_users(&db, false).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true,
        };

        let err = owner_identity(&db, owner, ws1, Uuid::new_v4(), &databases, &users, &minter)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EvalError::Query(m) if m.contains("not found")),
            "{err:?}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn owner_identity_still_runs_a_same_workspace_database_id(pool: sqlx::PgPool) {
        // Negative control: the scoping check must not also refuse the
        // legitimate case.
        let db = egret_metastore::Db { pool };
        let (owner, _other, ws, database) = seed_db_and_users(&db, false).await;
        let (databases, users) = repos(&db);
        let minter = SpyMinter {
            minted_for: Mutex::new(vec![]),
            refuse: true,
        };

        let identity = owner_identity(&db, owner, ws, database, &databases, &users, &minter)
            .await
            .unwrap();
        assert!(identity.session_user.is_some());
    }

    #[tokio::test]
    async fn a_broken_validator_config_surfaces_rather_than_not_firing() {
        let runner = SpyRunner::returning(vec![serde_json::json!(5)]);
        let err = evaluate(
            &runner,
            Uuid::new_v4(),
            "q",
            ValidatorType::Operator,
            &serde_json::json!({"op": ">"}), // no threshold
            &owner_id(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, EvalError::Validator(_)), "{err:?}");
    }

    #[test]
    fn runtime_formula_error_message_matches_the_bi_runtime_sentence_and_keeps_other_faults() {
        let mapped =
            runtime_formula_error_message("line 1:15: Column 'newcol' cannot be resolved".into());
        assert!(mapped.contains("newcol"), "{mapped}");
        assert!(
            mapped.contains("calculated column \"newcol\" is invalid"),
            "{mapped}"
        );
        assert!(
            mapped.contains("the engine rejected the formula"),
            "{mapped}"
        );
        assert!(!mapped.contains("engine:"), "{mapped}");
        // A non-SQL engine fault is not mislabelled as a formula error.
        assert_eq!(runtime_formula_error_message("http 503".into()), "http 503");
    }

    #[test]
    fn engine_error_text_keeps_the_engine_reason_without_the_display_prefix() {
        use egret_query::execution::EngineError;
        // The bare reason is what `runtime_formula_error_message` classifies;
        // the "engine: " Display prefix would hide it.
        assert_eq!(
            engine_error_text(EngineError::Engine(
                "line 1:15: Column 'newcol' cannot be resolved".into()
            )),
            "line 1:15: Column 'newcol' cannot be resolved"
        );
        // Every other variant keeps the existing Display wording.
        assert_eq!(
            engine_error_text(EngineError::NotFound("orders".into())),
            "not found: orders"
        );
        assert_eq!(
            engine_error_text(EngineError::BadRequest("bad sql".into())),
            "bad request: bad sql"
        );
        assert_eq!(engine_error_text(EngineError::Timeout), "timeout");
    }
}
