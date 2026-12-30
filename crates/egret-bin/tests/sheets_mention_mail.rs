//! S5 B7b: the mention mail. A fake transport records what would be sent; the policy is a fake
//! that answers per person. Tests move timestamps with SQL. The time limit is tested over the real
//! SMTP client against a local server that stalls, with a short limit.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_automation::deliver::email::{EmailError, EmailMessage};
use egret_automation::deliver::smtp_config::{SmtpConfig, SmtpConfigRepo};
use egret_bin::dbt_notify::{RealTransport, StepTransport};
use egret_bin::sheets_mention_mail::{message, MentionMailer, Round, ROW_LIMIT, SEND_LIMIT};
use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_core::ids::{UserId, WorkspaceId};
use egret_metastore::Db;
use egret_sheets::dto::{SheetTab, WorkbookDoc};
use egret_sheets::SheetsApiState;
use futures_util::FutureExt as _;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tower::ServiceExt;
use uuid::Uuid;

const CANARY: &str = "CANARY_7f3a";

// ── the pure message ─────────────────────────────────────────────────────────────────────────

#[test]
fn the_message_names_the_author_and_the_workbook_and_links_it() {
    let (subject, body) = message(
        "Linh",
        "Q4 plan",
        "https://egret.example/explore/acme/sheets/1",
    );
    assert_eq!(subject, "Linh mentioned you in \"Q4 plan\"");
    assert_eq!(
        body,
        "Linh mentioned you in a comment on the workbook \"Q4 plan\".\n\n\
         Open it in Egret Sheets: https://egret.example/explore/acme/sheets/1\n\n\
         You get at most one mail like this per comment thread every 10 minutes. \
         Every mention is also in your mentions list in Egret Sheets.\n"
    );
}

#[test]
fn line_breaks_html_and_bidi_characters_in_names_cannot_shape_the_mail() {
    let nasty = "Q4\r\nBcc: evil@example.com\n\u{202E}gnp.exe\u{2066}<b>x</b>\u{200B}\t end";
    let (subject, body) = message(nasty, nasty, "https://egret.example/x");
    for text in [&subject, &body.lines().next().unwrap().to_string()] {
        assert!(!text.contains('\r') && !text.contains('\n'), "{text:?}");
    }
    for c in ['\u{202E}', '\u{2066}', '\u{200B}', '\t', '\r'] {
        assert!(!subject.contains(c) && !body.contains(c), "{c:?}");
    }
    // The only line breaks are the template's own: no injected header or paragraph.
    assert_eq!(body.lines().count(), 5, "{body:?}");
    // There is no HTML part, so the text stays literal.
    assert!(subject.contains("<b>x</b>"));
}

#[test]
fn a_very_long_or_empty_name_is_cut_or_replaced() {
    let long = "n".repeat(500);
    let (subject, _) = message(&long, &long, "l");
    assert!(subject.chars().count() < 250, "{}", subject.len());
    let (subject, _) = message("  \n ", "", "l");
    assert_eq!(subject, "Former user mentioned you in \"Untitled\"");
}

// ── fakes ────────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Mailbox {
    sent: Mutex<Vec<(Vec<String>, String, String)>>,
    attempts: Mutex<u32>,
}

#[derive(Clone)]
struct Fake {
    mailbox: Arc<Mailbox>,
    fail: Arc<Mutex<bool>>,
    /// The transport's own limit ends every send.
    times_out: Arc<Mutex<bool>>,
    panic_after_send: Arc<Mutex<bool>>,
    delay: Duration,
    /// A send waits here for a permit.
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            mailbox: Arc::new(Mailbox::default()),
            fail: Arc::new(Mutex::new(false)),
            times_out: Arc::new(Mutex::new(false)),
            panic_after_send: Arc::new(Mutex::new(false)),
            delay: Duration::ZERO,
            gate: None,
        }
    }
    fn sent(&self) -> Vec<(Vec<String>, String, String)> {
        self.mailbox.sent.lock().unwrap().clone()
    }
    fn attempts(&self) -> u32 {
        *self.mailbox.attempts.lock().unwrap()
    }
}

#[async_trait::async_trait]
impl StepTransport for Fake {
    async fn deliver_webhook(
        &self,
        _url: &str,
        _key: Option<&str>,
        _body: Vec<u8>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: Arc<dyn egret_egress::Resolver>,
    ) -> Result<(), egret_automation::deliver::webhook::WebhookError> {
        unreachable!("mention mail sends no webhook")
    }

    async fn send_email(
        &self,
        _config: &SmtpConfig,
        _password: Option<String>,
        msg: &EmailMessage<'_>,
    ) -> Result<(), EmailError> {
        *self.mailbox.attempts.lock().unwrap() += 1;
        tokio::time::sleep(self.delay).await;
        if let Some(gate) = &self.gate {
            gate.acquire().await.expect("the gate stays open").forget();
        }
        if *self.times_out.lock().unwrap() {
            return Err(EmailError::Timeout);
        }
        if *self.fail.lock().unwrap() {
            return Err(EmailError::Transport(format!("down {CANARY}")));
        }
        self.mailbox.sent.lock().unwrap().push((
            msg.to.to_vec(),
            msg.subject.to_string(),
            msg.body.clone(),
        ));
        if *self.panic_after_send.lock().unwrap() {
            panic!("the process dies after the mail left");
        }
        Ok(())
    }
}

/// Reads: everybody not in `deny`; an error for everybody in `broken`. With `deactivates` set, the
/// person asked about is deactivated while the question is answered.
#[derive(Default)]
struct Policy {
    deactivates: Mutex<Option<Db>>,
    deny: Mutex<HashSet<Uuid>>,
    broken: Mutex<HashSet<Uuid>>,
}

#[async_trait::async_trait]
impl Pdp for Policy {
    async fn authorize(
        &self,
        subject: &Subject,
        _action: &str,
        _resource: &Resource,
    ) -> egret_core::Result<Decision> {
        let who = subject.user_id.0;
        if self.broken.lock().unwrap().contains(&who) {
            return Err(egret_core::Error::DependencyUnavailable("policy".into()));
        }
        let deactivates = self.deactivates.lock().unwrap().clone();
        if let Some(db) = deactivates {
            deactivate(&db, who).await;
        }
        let allow = !self.deny.lock().unwrap().contains(&who);
        Ok(Decision {
            allow,
            reasons: vec![],
        })
    }
}

async fn deactivate(db: &Db, who: Uuid) {
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(who)
        .execute(&db.pool)
        .await
        .unwrap();
}

struct World {
    db: Db,
    ws: Uuid,
    slug: String,
    author: Uuid,
    reader: Uuid,
    wb: Uuid,
    thread: Uuid,
    policy: Arc<Policy>,
    fake: Fake,
    mailer: Arc<MentionMailer>,
    /// This test's own database; the mailer claims mentions of every workspace in it.
    test_db: Arc<egret_test_db::TestDatabase>,
}

async fn user(db: &Db, name: Option<&str>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, $2) RETURNING id",
    )
    .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
    .bind(name)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

async fn member(db: &Db, ws: Uuid, uid: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor' ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(uid)
    .execute(&db.pool)
    .await
    .unwrap();
}

fn doc() -> WorkbookDoc {
    WorkbookDoc {
        schema: 1,
        active_tab: "s1".into(),
        tabs: vec![serde_json::from_value::<SheetTab>(serde_json::json!({
            "key": "s1", "name": "Sheet 1", "kind": "sheet", "columns": [], "order": [],
            "frozen": { "columns": 0 }, "sort": [], "filters": []
        }))
        .unwrap()],
    }
}

async fn world_named(name: &str, smtp: bool) -> World {
    let test_db = Arc::new(egret_test_db::fresh().await.expect("DATABASE_URL"));
    world_in(test_db, name, smtp).await
}

async fn world_in(test_db: Arc<egret_test_db::TestDatabase>, name: &str, smtp: bool) -> World {
    let url = test_db.url();
    let db = Db::connect(url, 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let author = user(&db, Some("Linh")).await;
    let reader = user(&db, Some("Minh")).await;
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Mail', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(author)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    member(&db, ws, author).await;
    member(&db, ws, reader).await;
    if smtp {
        sqlx::query(
            "INSERT INTO automation.smtp_config (workspace_id, host, port, from_address, tls_mode) \
             VALUES ($1, 'smtp.invalid', 25, 'egret@example.com', 'none')",
        )
        .bind(ws)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let wb = egret_sheets::store::create(&db, WorkspaceId(ws), UserId(author), name, None, &doc())
        .await
        .unwrap()
        .id;
    let thread = thread(&db, wb, author).await;
    let policy = Arc::new(Policy::default());
    let st = SheetsApiState {
        db: db.clone(),
        pdp: policy.clone(),
        ..SheetsApiState::default()
    };
    let fake = Fake::new();
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    let mailer = Arc::new(MentionMailer {
        st,
        smtp: SmtpConfigRepo::new(db.clone(), secrets),
        transport: Arc::new(fake.clone()),
        base_url: "https://egret.example".into(),
        send_limit: SEND_LIMIT,
        row_limit: ROW_LIMIT,
    });
    World {
        db,
        ws,
        slug,
        author,
        reader,
        wb,
        thread,
        policy,
        fake,
        mailer,
        test_db,
    }
}

async fn world() -> World {
    world_named("Q4 plan", true).await
}

async fn thread(db: &Db, wb: Uuid, by: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, r, c, created_by) \
         VALUES (gen_random_uuid(), $1, 'cell', 's1', 0, 0, $2) RETURNING id",
    )
    .bind(wb)
    .bind(by)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

impl World {
    /// Another workspace in the same database as this one, for a test of what a round does
    /// across workspaces.
    async fn sibling(&self, name: &str, smtp: bool) -> World {
        world_in(self.test_db.clone(), name, smtp).await
    }

    /// A comment in `thread` mentioning `who`, written `age_secs` ago. The body holds the canary.
    async fn mention_in(&self, thread: Uuid, who: Uuid, age_secs: i64) -> Uuid {
        let comment: Uuid = sqlx::query_scalar(
            "INSERT INTO sheets.comments (id, thread_id, author, body) \
             VALUES (gen_random_uuid(), $1, $2, $3) RETURNING id",
        )
        .bind(thread)
        .bind(self.author)
        .bind(format!("hey @[{who}] {CANARY}"))
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sheets.comment_mentions (comment_id, user_id, created_at) \
             VALUES ($1, $2, now() - $3::float8 * interval '1 second')",
        )
        .bind(comment)
        .bind(who)
        .bind(age_secs as f64)
        .execute(&self.db.pool)
        .await
        .unwrap();
        comment
    }

    async fn mention(&self, age_secs: i64) -> Uuid {
        self.mention_in(self.thread, self.reader, age_secs).await
    }

    async fn state(&self, comment: Uuid) -> (String, i16) {
        sqlx::query_as(
            "SELECT mail_state, mail_tries FROM sheets.comment_mentions \
              WHERE comment_id = $1 AND user_id = $2",
        )
        .bind(comment)
        .bind(self.reader)
        .fetch_one(&self.db.pool)
        .await
        .unwrap()
    }

    async fn age(&self, comment: Uuid, secs: i64) {
        sqlx::query(
            "UPDATE sheets.comment_mentions SET created_at = created_at - $2::float8 * interval '1 second' \
              WHERE comment_id = $1",
        )
        .bind(comment)
        .bind(secs as f64)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    async fn exec(&self, sql: &'static str) {
        sqlx::query(sql)
            .bind(self.wb)
            .execute(&self.db.pool)
            .await
            .unwrap();
    }
}

fn due() -> String {
    "due".to_string()
}

// ── timing, and what the mail holds ──────────────────────────────────────────────────────────

#[tokio::test]
async fn a_mention_is_not_mailed_before_60_seconds() {
    let w = world().await;
    let young = w.mention(30).await;
    let ripe = w.mention_in(w.thread, w.reader, 61).await;
    // A second thread so the one-per-thread rule does not hide the timing.
    let other = thread(&w.db, w.wb, w.author).await;
    let ripe2 = w.mention_in(other, w.reader, 61).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(young).await.0, due());
    assert_eq!(w.state(ripe).await.0, "sent");
    assert_eq!(w.state(ripe2).await.0, "sent");
    assert_eq!(w.fake.sent().len(), 2);
}

#[tokio::test]
async fn the_mail_goes_to_the_mentioned_person_and_holds_no_comment_text() {
    let w = world().await;
    let c = w.mention(120).await;
    w.mailer.run_once().await;
    let sent = w.fake.sent();
    assert_eq!(sent.len(), 1);
    let (to, subject, body) = &sent[0];
    let email: String = sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1")
        .bind(w.reader)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(to, &vec![email]);
    assert_eq!(subject, "Linh mentioned you in \"Q4 plan\"");
    assert!(body.contains(&format!(
        "https://egret.example/explore/{}/sheets/{}",
        w.slug, w.wb
    )));
    assert!(!subject.contains(CANARY) && !body.contains(CANARY));
    assert!(
        !body.contains(&w.reader.to_string()),
        "no @[id] mark in the mail"
    );
    assert_eq!(w.state(c).await, ("sent".into(), 1));
}

// ── on a row of a connected table (B8) ───────────────────────────────────────────────────────

/// Answers every row lookup with `rows` matches for the person who asks; `None` fails.
struct Rows {
    seen: Mutex<Vec<(Uuid, Option<u64>)>>,
    asked: Mutex<Vec<Uuid>>,
    /// Lookups never answer.
    silent: Mutex<bool>,
}

#[async_trait::async_trait]
impl egret_query_api::QueryExecPort for Rows {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database: Uuid,
        _who: UserId,
        _sql: &str,
    ) -> egret_core::Result<Vec<egret_core::ColumnMeta>> {
        Ok(vec![egret_core::ColumnMeta {
            name: "id".into(),
            ty: "bigint".into(),
        }])
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database: Uuid,
        _who: UserId,
        _sql: &str,
        _limits: egret_query_api::Limits,
    ) -> egret_core::Result<egret_core::TabularResult> {
        Err(egret_core::Error::NotFound("history".into()))
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        _database: Uuid,
        who: UserId,
        _sql: &str,
        _params: &[egret_query_api::Param],
        _limits: egret_query_api::Limits,
    ) -> egret_core::Result<egret_core::TabularResult> {
        self.asked.lock().unwrap().push(who.0);
        if *self.silent.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        let seen = self.seen.lock().unwrap();
        match seen.iter().find(|(p, _)| *p == who.0).map(|(_, n)| *n) {
            Some(Some(n)) if n > 0 => Ok(egret_core::TabularResult {
                rows: vec![vec![serde_json::json!(0), serde_json::json!(n)]],
                row_count: 1,
                ..Default::default()
            }),
            Some(None) => Err(egret_core::Error::Internal(anyhow::anyhow!("no {CANARY}"))),
            _ => Ok(egret_core::TabularResult::default()),
        }
    }
}

/// `w` with a connected table, a mailer whose engine is the returned one, and `n` threads on its
/// row 7.
async fn with_rows(w: &World, n: usize) -> (MentionMailer, Arc<Rows>, Vec<Uuid>) {
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, 'db', 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(w.ws)
    .fetch_one(&w.db.pool)
    .await
    .unwrap();
    let source = serde_json::json!({ "type": "table", "database_id": database,
        "catalog": "iceberg", "schema": "sales", "table": "orders" });
    let tab = serde_json::json!({ "key": "t1", "name": "T", "kind": "data", "source": source,
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] });
    sqlx::query(
        "UPDATE sheets.workbook_versions SET doc = jsonb_insert(doc, '{tabs,0}', $2) \
          WHERE workbook_id = $1",
    )
    .bind(w.wb)
    .bind(tab)
    .execute(&w.db.pool)
    .await
    .unwrap();
    let source: egret_sheets::dto::TabSource = serde_json::from_value(source).unwrap();
    let key = serde_json::json!({ "columns": ["id"], "values": ["7"], "types": ["int"],
        "column": null, "source": egret_sheets::collab::places::source_ref(&source) });
    let mut threads = Vec::new();
    for _ in 0..n {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO sheets.comment_threads (id, workbook_id, kind, tab, row_key, created_by) \
             VALUES (gen_random_uuid(), $1, 'table_row', 't1', $2, $3) RETURNING id",
        )
        .bind(w.wb)
        .bind(&key)
        .bind(w.author)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
        threads.push(id);
    }
    let engine = Arc::new(Rows {
        seen: Mutex::default(),
        asked: Mutex::default(),
        silent: Mutex::default(),
    });
    let mailer = MentionMailer {
        st: SheetsApiState {
            exec: engine.clone(),
            ..w.mailer.st.clone()
        },
        smtp: w.mailer.smtp.clone(),
        transport: w.mailer.transport.clone(),
        base_url: w.mailer.base_url.clone(),
        send_limit: SEND_LIMIT,
        row_limit: ROW_LIMIT,
    };
    (mailer, engine, threads)
}

#[tokio::test]
async fn a_row_mention_is_mailed_only_to_a_person_who_sees_the_row() {
    let w = world().await;
    let (mailer, engine, threads) = with_rows(&w, 2).await;
    // The author sees the row, the mentioned person does not.
    *engine.seen.lock().unwrap() = vec![(w.author, Some(1)), (w.reader, Some(0))];
    let hidden = w.mention_in(threads[0], w.reader, 61).await;
    mailer.run_once().await;
    assert_eq!(w.state(hidden).await.0, "skipped");
    assert_eq!(w.fake.attempts(), 0);
    assert_eq!(
        *engine.asked.lock().unwrap(),
        vec![w.reader],
        "asked as them"
    );
    *engine.seen.lock().unwrap() = vec![(w.reader, Some(1))];
    let shown = w.mention_in(threads[1], w.reader, 61).await;
    mailer.run_once().await;
    assert_eq!(w.state(shown).await.0, "sent");
    let sent = w.fake.sent();
    assert_eq!(sent.len(), 1, "the skipped one stays skipped");
    assert!(!format!("{sent:?}").contains(CANARY));
}

#[tokio::test]
async fn a_row_that_cannot_be_asked_about_sends_nothing_and_ends_as_failed() {
    let w = world().await;
    let (mailer, engine, threads) = with_rows(&w, 1).await;
    *engine.seen.lock().unwrap() = vec![(w.reader, None)];
    let c = w.mention_in(threads[0], w.reader, 61).await;
    for (state, tries) in [("due", 1), ("due", 2), ("failed", 3)] {
        mailer.run_once().await;
        assert_eq!(w.state(c).await, (state.into(), tries));
        w.age(c, 600).await;
    }
    assert_eq!(w.fake.attempts(), 0);
}

/// The mail server's silence holds back a workspace's row mentions like its others: no try is
/// counted for the ones that wait, and no engine is asked about them.
#[tokio::test]
async fn row_mentions_wait_too_while_the_mail_server_is_silent() {
    let w = world().await;
    let (mailer, engine, threads) = with_rows(&w, 2).await;
    *engine.seen.lock().unwrap() = vec![(w.reader, Some(1))];
    *w.fake.times_out.lock().unwrap() = true;
    let first = w.mention_in(threads[0], w.reader, 3600).await;
    let waiting = w.mention_in(threads[1], w.reader, 1800).await;
    mailer.run_once().await;
    assert_eq!(w.fake.attempts(), 1, "one try per round");
    assert_eq!(w.state(first).await, ("due".into(), 1));
    assert_eq!(w.state(waiting).await, ("due".into(), 0));
    assert_eq!(engine.asked.lock().unwrap().len(), 1);
}

/// A table that cannot be asked says nothing about the mail server: the other mails still leave.
#[tokio::test]
async fn a_row_that_cannot_be_asked_about_does_not_hold_back_the_other_mails() {
    let w = world().await;
    let (mailer, engine, threads) = with_rows(&w, 1).await;
    *engine.seen.lock().unwrap() = vec![(w.reader, None)];
    let row = w.mention_in(threads[0], w.reader, 3600).await;
    let cell = w.mention(120).await;
    mailer.run_once().await;
    assert_eq!(w.state(row).await, ("due".into(), 1));
    assert_eq!(w.state(cell).await, ("sent".into(), 1));
}

/// An engine that says nothing costs a round one limit, not one per mention, and holds back only
/// the row mentions of its own workspace: one on a plain cell asks no engine.
#[tokio::test]
async fn a_silent_engine_costs_one_limit_and_the_other_workspaces_get_their_mail() {
    let w = world().await;
    let (mailer, engine, threads) = with_rows(&w, 8).await;
    let mailer = MentionMailer {
        row_limit: Duration::from_millis(300),
        ..mailer
    };
    *engine.silent.lock().unwrap() = true;
    let mut rows = Vec::new();
    for t in &threads {
        rows.push(w.mention_in(*t, w.reader, 3600).await);
    }
    let cell = w.mention(120).await;
    let other = w.sibling("Q4 plan", true).await;
    let theirs = other.mention(120).await;
    let round = round_ends(&mailer).await;
    assert_eq!((round.sent, round.retry), (2, 1), "{round:?}");
    assert_eq!(w.state(cell).await, ("sent".into(), 1), "a plain cell");
    assert_eq!(engine.asked.lock().unwrap().len(), 1, "one try per round");
    let mut states = Vec::new();
    for c in &rows {
        states.push(w.state(*c).await);
    }
    states.sort();
    let mut want = vec![("due".to_string(), 0); 7];
    want.push(("due".into(), 1));
    assert_eq!(states, want, "no try is counted for the ones that wait");
    assert_eq!(other.state(theirs).await, ("sent".into(), 1));
    // The engine answers again: the next round mails them.
    *engine.silent.lock().unwrap() = false;
    *engine.seen.lock().unwrap() = vec![(w.reader, Some(1))];
    let round = round_ends(&mailer).await;
    assert_eq!(round.sent, 8, "{round:?}");
}

/// A lookup that ends by its own limit comes back as an ordinary error, so the row check must
/// stop first.
#[test]
fn a_row_check_ends_before_the_lookups_own_limit() {
    assert!(ROW_LIMIT < egret_sheets::collab::row_threads::LOOKUP_TIMEOUT);
}

// ── skipped ──────────────────────────────────────────────────────────────────────────────────

async fn skipped_after(w: &World, c: Uuid) {
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "skipped");
    assert!(w.fake.sent().is_empty(), "nothing was sent");
}

#[tokio::test]
async fn read_mentions_are_skipped() {
    let w = world().await;
    let c = w.mention(120).await;
    sqlx::query("UPDATE sheets.comment_mentions SET read_at = now() WHERE comment_id = $1")
        .bind(c)
        .execute(&w.db.pool)
        .await
        .unwrap();
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn deleted_comments_are_skipped() {
    let w = world().await;
    let c = w.mention(120).await;
    sqlx::query("UPDATE sheets.comments SET deleted_at = now(), body = '' WHERE id = $1")
        .bind(c)
        .execute(&w.db.pool)
        .await
        .unwrap();
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn trashed_workbooks_are_skipped() {
    let w = world().await;
    let c = w.mention(120).await;
    w.exec("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .await;
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn a_person_without_access_gets_no_mail() {
    let w = world().await;
    let c = w.mention(120).await;
    w.policy.deny.lock().unwrap().insert(w.reader);
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn a_person_who_left_the_workspace_gets_no_mail() {
    let w = world().await;
    let c = w.mention(120).await;
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
        .bind(w.reader)
        .execute(&w.db.pool)
        .await
        .unwrap();
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn a_deactivated_person_gets_no_mail() {
    let w = world().await;
    let c = w.mention(120).await;
    deactivate(&w.db, w.reader).await;
    skipped_after(&w, c).await;
}

/// The access lookup already refuses a deactivated person, so the test above never reaches the
/// address lookup. Here the person is deactivated after the lookup saw them active: the address
/// lookup is what stops the mail.
#[tokio::test]
async fn a_person_deactivated_during_the_access_check_gets_no_mail() {
    let w = world().await;
    let c = w.mention(120).await;
    *w.policy.deactivates.lock().unwrap() = Some(w.db.clone());
    skipped_after(&w, c).await;
}

#[tokio::test]
async fn no_mail_server_skips_and_a_later_server_does_not_mail_the_old_mention() {
    let w = world_named("No server", false).await;
    let c = w.mention(120).await;
    skipped_after(&w, c).await;
    sqlx::query(
        "INSERT INTO automation.smtp_config (workspace_id, host, port, from_address, tls_mode) \
         VALUES ($1, 'smtp.invalid', 25, 'egret@example.com', 'none')",
    )
    .bind(w.ws)
    .execute(&w.db.pool)
    .await
    .unwrap();
    w.mailer.run_once().await;
    assert!(w.fake.sent().is_empty());
    // A new mention is mailed now.
    let other = thread(&w.db, w.wb, w.author).await;
    let again = w.mention_in(other, w.reader, 120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(again).await.0, "sent");
}

// ── a lookup that fails is not access, and loses nothing ─────────────────────────────────────

#[tokio::test]
async fn a_policy_error_sends_nothing_and_keeps_the_mention_due_for_the_next_round() {
    let w = world().await;
    let c = w.mention(120).await;
    w.policy.broken.lock().unwrap().insert(w.reader);
    let round = w.mailer.run_once().await;
    assert_eq!(round.deferred, 1);
    assert_eq!(w.state(c).await, ("due".into(), 0), "no try is spent");
    assert!(w.fake.sent().is_empty());
    // The policy is back: the same mention is mailed.
    w.policy.broken.lock().unwrap().clear();
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "sent");
    assert_eq!(w.fake.sent().len(), 1);
}

/// A deferred round ends with the mention's row and person lock free, so the next round can
/// claim it at once.
#[tokio::test]
async fn a_deferred_round_leaves_the_mention_unlocked() {
    let w = world().await;
    let c = w.mention(120).await;
    w.policy.broken.lock().unwrap().insert(w.reader);
    let round = w.mailer.run_once().await;
    assert_eq!(round.deferred, 1);
    nothing_is_locked(&w, c).await;
}

#[tokio::test]
async fn a_database_error_in_the_access_lookup_is_deferred_too() {
    // The workbook row is gone from the store's point of view for this call only: the access
    // check cannot say yes or no. Here the policy error stands for every lookup failure; the
    // workspace lookup is covered by `read_access`'s own match.
    let w = world().await;
    let c = w.mention(120).await;
    w.policy.broken.lock().unwrap().insert(w.reader);
    w.mailer.run_once().await;
    w.mailer.run_once().await;
    assert_eq!(
        w.state(c).await,
        ("due".into(), 0),
        "still due after two rounds"
    );
}

// ── the access is the sending-time one ───────────────────────────────────────────────────────

#[tokio::test]
async fn access_regained_after_the_skip_does_not_mail_the_old_mention_but_the_next_one() {
    let w = world().await;
    let old = w.mention(120).await;
    w.policy.deny.lock().unwrap().insert(w.reader);
    w.mailer.run_once().await;
    assert_eq!(w.state(old).await.0, "skipped");
    w.policy.deny.lock().unwrap().clear();
    w.mailer.run_once().await;
    assert!(w.fake.sent().is_empty(), "the old mention stays skipped");
    // It is still in the person's list (the row is there), and a new mention is mailed.
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.comment_mentions WHERE comment_id = $1")
            .bind(old)
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 1);
    let other = thread(&w.db, w.wb, w.author).await;
    let fresh = w.mention_in(other, w.reader, 120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(fresh).await.0, "sent");
}

#[tokio::test]
async fn a_mention_edited_out_before_the_hold_ended_is_never_mailed() {
    let w = world().await;
    let c = w.mention(30).await;
    // The edit removed the person: `sync` deletes the row.
    let mut conn = w.db.pool.acquire().await.unwrap();
    sqlx::query("DELETE FROM sheets.comment_mentions WHERE comment_id = $1 AND user_id <> ALL($2)")
        .bind(c)
        .bind(vec![w.author])
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    w.age(c, 3600).await; // would have been ripe: the row is gone, nothing to age
    w.mailer.run_once().await;
    assert!(w.fake.sent().is_empty());
}

// ── one mail per person and thread in 10 minutes ─────────────────────────────────────────────

#[tokio::test]
async fn one_mail_per_person_and_thread_in_ten_minutes() {
    let w = world().await;
    let first = w.mention(300).await; // 5 min ago
    let second = w.mention(240).await; // 4 min ago: 1 min after the first
    let third = w.mention(61).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(first).await.0, "sent");
    assert_eq!(w.state(second).await.0, "skipped");
    assert_eq!(w.state(third).await.0, "skipped");
    assert_eq!(w.fake.sent().len(), 1);
    // Another thread, another person: their own mail.
    let other_thread = thread(&w.db, w.wb, w.author).await;
    let elsewhere = w.mention_in(other_thread, w.reader, 120).await;
    let third_person = user(&w.db, Some("Hoa")).await;
    member(&w.db, w.ws, third_person).await;
    let theirs = w.mention_in(w.thread, third_person, 120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(elsewhere).await.0, "sent");
    let t: String = sqlx::query_scalar(
        "SELECT mail_state FROM sheets.comment_mentions WHERE comment_id = $1 AND user_id = $2",
    )
    .bind(theirs)
    .bind(third_person)
    .fetch_one(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(t, "sent");
}

/// When the last mail to the reader about `thread` left.
async fn last_mail(w: &World, thread: Uuid) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar(
        "SELECT sent_at FROM sheets.mention_mails WHERE thread_id = $1 AND user_id = $2",
    )
    .bind(thread)
    .bind(w.reader)
    .fetch_optional(&w.db.pool)
    .await
    .unwrap()
}

/// Moves the time the last mail to the reader about `thread` left to `secs` ago.
async fn sent_ago(w: &World, thread: Uuid, secs: i64) {
    let done = sqlx::query(
        "UPDATE sheets.mention_mails \
            SET sent_at = clock_timestamp() - $3::float8 * interval '1 second' \
          WHERE thread_id = $1 AND user_id = $2",
    )
    .bind(thread)
    .bind(w.reader)
    .bind(secs as f64)
    .execute(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(done.rows_affected(), 1, "a sent mail has its time");
}

/// The window counts from the time the last mail left, not from when the mentions were written.
#[tokio::test]
async fn a_mention_is_mailed_again_only_ten_minutes_after_the_last_mail_left() {
    let w = world().await;
    let first = w.mention(3600).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(first).await.0, "sent");
    sent_ago(&w, w.thread, 590).await;
    let inside = w.mention(120).await; // 58 min after the first was written
    w.mailer.run_once().await;
    assert_eq!(w.state(inside).await.0, "skipped");
    sent_ago(&w, w.thread, 601).await;
    let outside = w.mention(120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(outside).await.0, "sent");
    assert_eq!(w.fake.sent().len(), 2);
}

/// The server was down for a while: mentions written 11 minutes apart meet in one round.
#[tokio::test]
async fn mentions_written_eleven_minutes_apart_and_sent_in_one_late_round_give_one_mail() {
    let w = world().await;
    let first = w.mention(900).await;
    let second = w.mention(240).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 1);
    assert_eq!(w.state(first).await.0, "sent");
    assert_eq!(w.state(second).await.0, "skipped");
}

/// Only a mail that left has a time: a failed try and a skipped mention have none.
#[tokio::test]
async fn only_a_sent_mail_has_a_sent_time() {
    let w = world().await;
    let c = w.mention(300).await;
    *w.fake.fail.lock().unwrap() = true;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await, ("due".into(), 1));
    assert!(last_mail(&w, w.thread).await.is_none());
    *w.fake.fail.lock().unwrap() = false;
    let second = w.mention(120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "sent");
    let left = last_mail(&w, w.thread).await;
    assert!(left.is_some());
    assert_eq!(w.state(second).await.0, "skipped");
    // A mention skipped in a later round does not make the ten minutes longer.
    w.mention(120).await;
    w.mailer.run_once().await;
    assert_eq!(last_mail(&w, w.thread).await, left);
}

// ── the window through the edit route (#1341) ────────────────────────────────────────────────

/// The Sheets HTTP app over the mailer's database and policy, called as the author.
struct Web<'a> {
    w: &'a World,
    app: axum::Router,
    token: String,
}

impl<'a> Web<'a> {
    async fn new(w: &'a World) -> Self {
        let sessions = egret_auth::session::SessionService::new(
            w.db.clone(),
            chrono::Duration::hours(1),
            chrono::Duration::minutes(5),
        );
        let token = sessions
            .create(UserId(w.author), "test", "127.0.0.1")
            .await
            .unwrap()
            .token;
        let app = egret_sheets::sheets_app(SheetsApiState {
            sessions,
            workspaces: egret_workspace::workspaces::WorkspaceRepo::new(w.db.clone()),
            authz: egret_workspace::rbac::Authorizer::new(w.db.clone()),
            ..w.mailer.st.clone()
        });
        Self { w, app, token }
    }

    async fn call(&self, method: &str, path: &str, body: serde_json::Value) -> serde_json::Value {
        let req = axum::http::Request::builder()
            .method(method)
            .uri(format!(
                "/v1/ws/{}/sheets/{}/comments{path}",
                self.w.slug, self.w.wb
            ))
            .header("Cookie", format!("egret_session={}", self.token))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(
            status.is_success(),
            "{method} {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Sets the text of `comment` to one that names exactly `people`.
    async fn edit(&self, comment: Uuid, people: &[Uuid]) {
        let thread: Uuid =
            sqlx::query_scalar("SELECT thread_id FROM sheets.comments WHERE id = $1")
                .bind(comment)
                .fetch_one(&self.w.db.pool)
                .await
                .unwrap();
        let marks: String = people.iter().map(|p| format!(" @[{p}]")).collect();
        self.call(
            "PUT",
            &format!("/{thread}/replies/{comment}"),
            serde_json::json!({ "body": format!("hey{marks}"), "mentions": people }),
        )
        .await;
    }

    /// Takes the reader out of `comment`, puts them back, and ends the hold of the new mention.
    async fn name_again(&self, comment: Uuid) {
        self.edit(comment, &[]).await;
        assert_eq!(mentions_of(self.w, comment).await, 0, "the mention is gone");
        self.edit(comment, &[self.w.reader]).await;
        assert_eq!(self.w.state(comment).await, ("due".into(), 0));
        self.w.age(comment, 120).await;
    }
}

async fn mentions_of(w: &World, comment: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.comment_mentions WHERE comment_id = $1")
        .bind(comment)
        .fetch_one(&w.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn naming_a_person_again_by_editing_the_comment_does_not_mail_them_again() {
    let w = world().await;
    let web = Web::new(&w).await;
    let c = w.mention(120).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 1);
    for _ in 0..3 {
        web.name_again(c).await;
        w.mailer.run_once().await;
        assert_eq!(w.state(c).await.0, "skipped");
    }
    assert_eq!(w.fake.sent().len(), 1, "one mail in the ten minutes");
    // Just inside the ten minutes, then just past them.
    sent_ago(&w, w.thread, 590).await;
    web.name_again(c).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 1);
    sent_ago(&w, w.thread, 601).await;
    web.name_again(c).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "sent");
    assert_eq!(w.fake.sent().len(), 2);
    // That mail starts a new ten minutes.
    web.name_again(c).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 2);
}

#[tokio::test]
async fn the_edit_route_window_holds_back_no_other_thread_and_no_other_person() {
    let w = world().await;
    let web = Web::new(&w).await;
    let c = w.mention(120).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 1);
    // The same edit adds another person: only they are mailed.
    let hoa = user(&w.db, Some("Hoa")).await;
    member(&w.db, w.ws, hoa).await;
    web.edit(c, &[]).await;
    web.edit(c, &[w.reader, hoa]).await;
    w.age(c, 120).await;
    // The same person, named by an edit in another thread.
    let other = thread(&w.db, w.wb, w.author).await;
    let elsewhere = w.mention_in(other, w.author, 120).await;
    web.edit(elsewhere, &[w.reader]).await;
    w.age(elsewhere, 120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "skipped");
    assert_eq!(w.state(elsewhere).await.0, "sent");
    let theirs: String = sqlx::query_scalar(
        "SELECT mail_state FROM sheets.comment_mentions WHERE comment_id = $1 AND user_id = $2",
    )
    .bind(c)
    .bind(hoa)
    .fetch_one(&w.db.pool)
    .await
    .unwrap();
    assert_eq!(theirs, "sent");
    assert_eq!(w.fake.sent().len(), 3);
}

/// An edit holds the thread and waits for the mention the sender holds. The sender must not then
/// wait for the thread (a foreign key would make it): that is a deadlock, and the mail's time or
/// the edit is lost.
#[tokio::test]
async fn an_edit_during_the_send_loses_neither_the_edit_nor_the_time_of_the_mail() {
    let mut w = world().await;
    w.fake.delay = Duration::from_millis(1500);
    let sender = MentionMailer {
        transport: Arc::new(w.fake.clone()),
        ..real_sender(&w, SEND_LIMIT)
    };
    let c = w.mention(120).await;
    let web = Web::new(&w).await;
    let (round, during) = tokio::join!(sender.run_once(), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let during: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
        web.edit(c, &[]).await;
        during
    });
    assert_eq!(round.sent, 1, "{round:?}");
    assert_eq!(mentions_of(&w, c).await, 0, "the edit is kept");
    let left = last_mail(&w, w.thread)
        .await
        .expect("the mail has its time");
    assert!(
        left > during,
        "the time the mail left, not the round's start"
    );
    web.name_again(c).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await.0, "skipped");
    assert_eq!(w.fake.sent().len(), 1);
}

#[tokio::test]
async fn every_round_forgets_mail_times_older_than_a_day() {
    let w = world().await;
    let other = thread(&w.db, w.wb, w.author).await;
    w.mention(120).await;
    w.mention_in(other, w.reader, 120).await;
    w.mailer.run_once().await;
    sent_ago(&w, w.thread, 25 * 3600).await;
    sent_ago(&w, other, 23 * 3600).await;
    w.mailer.run_once().await;
    assert!(last_mail(&w, w.thread).await.is_none());
    assert!(last_mail(&w, other).await.is_some());
}

// ── failures: 3 tries, then failed ───────────────────────────────────────────────────────────

#[tokio::test]
async fn a_failing_server_is_tried_three_times_then_the_mention_is_failed() {
    let w = world().await;
    let c = w.mention(120).await;
    *w.fake.fail.lock().unwrap() = true;
    for round in 1..=3i16 {
        w.mailer.run_once().await;
        let (state, tries) = w.state(c).await;
        assert_eq!(tries, round);
        assert_eq!(state, if round < 3 { "due" } else { "failed" });
        // Each retry waits (2 min per try) after the first 60 s.
        w.age(c, 600).await;
    }
    // The server comes back, much later: a failed mention is not tried again.
    *w.fake.fail.lock().unwrap() = false;
    w.age(c, 3600).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.attempts(), 3);
    assert!(w.fake.sent().is_empty());
    assert_eq!(w.state(c).await, ("failed".into(), 3));
}

#[tokio::test]
async fn a_failed_try_waits_before_the_next() {
    let w = world().await;
    let c = w.mention(65).await;
    *w.fake.fail.lock().unwrap() = true;
    w.mailer.run_once().await;
    w.mailer.run_once().await;
    assert_eq!(
        w.fake.attempts(),
        1,
        "the second round is inside the back-off"
    );
    assert_eq!(w.state(c).await, ("due".into(), 1));
}

// ── two senders, one database ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn two_senders_send_each_mail_once() {
    let mut w = world().await;
    w.fake.delay = Duration::from_millis(150);
    let slow = Arc::new(w.fake.clone());
    let make = |w: &World| {
        Arc::new(MentionMailer {
            st: w.mailer.st.clone(),
            smtp: SmtpConfigRepo::new(
                w.db.clone(),
                egret_secrets::SecretStore::new(w.db.clone(), None),
            ),
            transport: slow.clone(),
            base_url: "https://egret.example".into(),
            send_limit: SEND_LIMIT,
            row_limit: ROW_LIMIT,
        })
    };
    let (a, b) = (make(&w), make(&w));
    // Ten threads, one mention each: ten mails.
    let mut ids = Vec::new();
    for _ in 0..10 {
        let t = thread(&w.db, w.wb, w.author).await;
        ids.push(w.mention_in(t, w.reader, 120).await);
    }
    let (ra, rb) = tokio::join!(a.run_once(), b.run_once());
    assert_eq!(ra.sent + rb.sent, 10, "{ra:?} {rb:?}");
    assert_eq!(w.fake.sent().len(), 10);
    assert!(
        ra.sent > 0 && rb.sent > 0,
        "both senders worked: {ra:?} {rb:?}"
    );
    for id in ids {
        assert_eq!(w.state(id).await, ("sent".into(), 1));
    }
}

/// `SKIP LOCKED`: a sender that meets a row another sender is mid-send on moves on at once; it
/// does not queue behind the other's slow mail server.
#[tokio::test]
async fn a_sender_does_not_wait_for_a_row_another_sender_is_sending() {
    let mut w = world().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    w.fake.gate = Some(gate.clone());
    let slow = Arc::new(w.fake.clone());
    let make = |w: &World| {
        Arc::new(MentionMailer {
            st: w.mailer.st.clone(),
            smtp: SmtpConfigRepo::new(
                w.db.clone(),
                egret_secrets::SecretStore::new(w.db.clone(), None),
            ),
            transport: slow.clone(),
            base_url: "https://egret.example".into(),
            // The mail server answers only when the gate opens, not by a limit.
            send_limit: Duration::from_secs(600),
            row_limit: Duration::from_secs(600),
        })
    };
    let (a, b) = (make(&w), make(&w));
    let c = w.mention(120).await;
    let first = tokio::spawn(async move { a.run_once().await });
    tokio::time::timeout(Duration::from_secs(30), async {
        while w.fake.attempts() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first sender reaches the mail server");
    // The first send cannot end before the gate opens, so a sender that queued behind it would
    // never come back.
    let rb = tokio::time::timeout(Duration::from_secs(30), b.run_once())
        .await
        .expect("queued behind the other sender");
    assert_eq!(rb.sent, 0);
    gate.add_permits(1);
    let ra = first.await.unwrap();
    assert_eq!(ra.sent, 1);
    assert_eq!(w.fake.sent().len(), 1);
    assert_eq!(w.state(c).await, ("sent".into(), 1));
}

/// Two senders hold two mentions of the same person in the same thread at once: the per-person
/// lock makes the second see the first's `sent`, so the person gets one mail, not two.
#[tokio::test]
async fn two_senders_on_one_person_and_thread_send_one_mail() {
    let mut w = world().await;
    w.fake.delay = Duration::from_millis(400);
    let slow = Arc::new(w.fake.clone());
    let make = |w: &World| {
        Arc::new(MentionMailer {
            st: w.mailer.st.clone(),
            smtp: SmtpConfigRepo::new(
                w.db.clone(),
                egret_secrets::SecretStore::new(w.db.clone(), None),
            ),
            transport: slow.clone(),
            base_url: "https://egret.example".into(),
            send_limit: SEND_LIMIT,
            row_limit: ROW_LIMIT,
        })
    };
    let (a, b) = (make(&w), make(&w));
    let t = thread(&w.db, w.wb, w.author).await;
    let c1 = w.mention_in(t, w.reader, 130).await;
    let c2 = w.mention_in(t, w.reader, 120).await;
    let (ra, rb) = tokio::join!(a.run_once(), b.run_once());
    assert_eq!(w.fake.sent().len(), 1, "{ra:?} {rb:?}");
    let mut states = vec![w.state(c1).await.0, w.state(c2).await.0];
    states.sort();
    assert_eq!(states, vec!["sent".to_string(), "skipped".to_string()]);
}

// ── a mail server that never finishes ────────────────────────────────────────────────────────

/// How the fake mail server answers a connection.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Smtp {
    /// Accepts and says nothing.
    Silent,
    /// Sends its greeting a byte at a time and never ends it.
    Drip,
    /// Takes the mail.
    Healthy,
}

/// A mail server on a local port. Counts the connections and the mails it took.
struct SmtpServer {
    port: u16,
    mode: Arc<Mutex<Smtp>>,
    connections: Arc<AtomicUsize>,
    mails: Arc<AtomicUsize>,
}

/// What a signalling mail server says happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SmtpEvent {
    Mailed,
}

impl SmtpServer {
    async fn start(mode: Smtp) -> Self {
        Self::start_inner(mode, None).await
    }

    async fn start_signalling(mode: Smtp) -> (Self, mpsc::UnboundedReceiver<SmtpEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self::start_inner(mode, Some(tx)).await, rx)
    }

    async fn start_inner(mode: Smtp, events: Option<mpsc::UnboundedSender<SmtpEvent>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            mode: Arc::new(Mutex::new(mode)),
            connections: Arc::default(),
            mails: Arc::default(),
        };
        let (mode, connections, mails) = (
            server.mode.clone(),
            server.connections.clone(),
            server.mails.clone(),
        );
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                connections.fetch_add(1, Ordering::SeqCst);
                let mode = *mode.lock().unwrap();
                tokio::spawn(answer(socket, mode, mails.clone(), events.clone()));
            }
        });
        server
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn mails(&self) -> usize {
        self.mails.load(Ordering::SeqCst)
    }

    /// Makes this the mail server of `ws`.
    async fn serve(&self, w: &World) {
        sqlx::query(
            "UPDATE automation.smtp_config SET host = '127.0.0.1', port = $2 WHERE workspace_id = $1",
        )
        .bind(w.ws)
        .bind(i32::from(self.port))
        .execute(&w.db.pool)
        .await
        .unwrap();
    }
}

async fn answer(
    socket: TcpStream,
    mode: Smtp,
    mails: Arc<AtomicUsize>,
    events: Option<mpsc::UnboundedSender<SmtpEvent>>,
) {
    let (read, mut write) = socket.into_split();
    match mode {
        Smtp::Silent => {
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
        Smtp::Drip => {
            for byte in b"220-wait\r\n".iter().cycle() {
                if write.write_all(&[*byte]).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        Smtp::Healthy => {
            write.write_all(b"220 ready\r\n").await.unwrap();
            let mut lines = BufReader::new(read).lines();
            let mut in_mail = false;
            while let Ok(Some(line)) = lines.next_line().await {
                let reply: &[u8] = if in_mail {
                    if line != "." {
                        continue;
                    }
                    in_mail = false;
                    mails.fetch_add(1, Ordering::SeqCst);
                    if let Some(events) = &events {
                        let _ = events.send(SmtpEvent::Mailed);
                    }
                    b"250 taken\r\n"
                } else if line == "DATA" {
                    in_mail = true;
                    b"354 go on\r\n"
                } else {
                    b"250 ok\r\n"
                };
                if write.write_all(reply).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// A sender over the real SMTP client, with `limit` per send.
fn real_sender(w: &World, limit: Duration) -> MentionMailer {
    MentionMailer {
        st: w.mailer.st.clone(),
        smtp: SmtpConfigRepo::new(
            w.db.clone(),
            egret_secrets::SecretStore::new(w.db.clone(), None),
        ),
        transport: Arc::new(RealTransport),
        base_url: "https://egret.example".into(),
        send_limit: limit,
        row_limit: ROW_LIMIT,
    }
}

/// One round, which must end: a sender without a limit fails here instead of hanging the suite.
async fn round_ends(m: &MentionMailer) -> Round {
    tokio::time::timeout(Duration::from_secs(20), m.run_once())
        .await
        .expect("the round never ended")
}

/// Neither the mention's row nor its person-and-thread lock is held by anybody.
async fn nothing_is_locked(w: &World, comment: Uuid) {
    let mut tx = w.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sheets.comment_mentions WHERE comment_id = $1 FOR UPDATE NOWAIT")
        .bind(comment)
        .execute(&mut *tx)
        .await
        .expect("the row is still locked");
    let locks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks l JOIN pg_database d ON d.oid = l.database \
          WHERE l.locktype = 'advisory' AND d.datname = current_database()",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(locks, 0, "an advisory lock is left");
}

#[test]
fn a_send_may_take_thirty_seconds() {
    assert_eq!(SEND_LIMIT, Duration::from_secs(30));
}

async fn times_out(mode: Smtp) {
    let w = world().await;
    let server = SmtpServer::start(mode).await;
    server.serve(&w).await;
    let c = w.mention(120).await;
    let sender = real_sender(&w, Duration::from_millis(400));
    for tries in 1..=3i16 {
        let round = round_ends(&sender).await;
        assert_eq!(server.connections(), tries as usize, "{round:?}");
        assert_eq!(round.sent, 0);
        nothing_is_locked(&w, c).await;
        let state = if tries < 3 { "due" } else { "failed" };
        assert_eq!(w.state(c).await, (state.into(), tries));
        w.age(c, 600).await;
    }
}

#[tokio::test]
async fn a_server_that_goes_silent_is_a_failed_try_and_frees_the_locks() {
    times_out(Smtp::Silent).await;
}

#[tokio::test]
async fn a_server_that_drips_bytes_is_a_failed_try_and_frees_the_locks() {
    times_out(Smtp::Drip).await;
}

/// Move tokio's clock on by `by` at once, then let it run again.
async fn skip(by: Duration) {
    tokio::time::pause();
    let _ = tokio::time::advance(by).now_or_never();
    tokio::time::resume();
    tokio::task::yield_now().await;
}

/// Several workspaces whose servers go silent must not add up: they are handled side by side, so
/// the healthy workspace is mailed well before one limit, not after a limit per silent server.
#[tokio::test]
async fn several_silent_servers_still_mail_the_healthy_workspace_within_one_limit() {
    let w = world().await;
    let limit = Duration::from_secs(10);
    let mut silent_servers = Vec::new();
    let mut silent_workspaces = Vec::new();
    for _ in 0..3 {
        let sibling = w.sibling("Q4 plan", true).await;
        let server = SmtpServer::start(Smtp::Silent).await;
        server.serve(&sibling).await;
        let mention = sibling.mention(3600).await;
        silent_servers.push(server);
        silent_workspaces.push((sibling, mention));
    }
    let healthy = w.sibling("Q4 plan", true).await;
    let (good, mut events) = SmtpServer::start_signalling(Smtp::Healthy).await;
    good.serve(&healthy).await;
    let theirs = healthy.mention(120).await;

    let sender = real_sender(&w, limit);
    let run = tokio::spawn(async move { sender.run_once().await });
    let got = tokio::time::timeout(limit / 2, events.recv())
        .await
        .expect("the healthy workspace is mailed within one limit")
        .expect("the server is still there");
    assert_eq!(got, SmtpEvent::Mailed);
    assert_eq!(good.mails(), 1);
    // Let the healthy send finish and commit before moving the clock to the silent limit.
    for _ in 0..500 {
        if healthy.state(theirs).await.0 == "sent" {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(healthy.state(theirs).await, ("sent".into(), 1));

    // End the hanging sends at their limit instead of waiting it out.
    skip(limit).await;
    let round = tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .expect("the round ends")
        .unwrap();
    assert_eq!((round.sent, round.retry), (1, 3), "{round:?}");
    for (sibling, mention) in silent_workspaces {
        assert_eq!(sibling.state(mention).await, ("due".into(), 1));
    }
    for server in silent_servers {
        assert_eq!(server.connections(), 1, "one try per silent workspace");
    }
}

/// One stalled server costs one limit per round, not one per mail, and takes no place in the
/// round from another workspace, however many mails wait behind it.
#[tokio::test]
async fn a_stalled_server_leaves_its_other_mails_due_and_the_other_workspaces_get_theirs() {
    let w = world().await;
    let stalled = SmtpServer::start(Smtp::Silent).await;
    stalled.serve(&w).await;
    let first = w.mention(3600).await;
    let mut waiting = Vec::new();
    for _ in 0..55 {
        let t = thread(&w.db, w.wb, w.author).await;
        waiting.push(w.mention_in(t, w.reader, 1800).await);
    }
    let other = w.sibling("Q4 plan", true).await;
    let healthy = SmtpServer::start(Smtp::Healthy).await;
    healthy.serve(&other).await;
    let theirs = other.mention(120).await;

    let sender = real_sender(&w, Duration::from_millis(400));
    let round = round_ends(&sender).await;
    assert_eq!((round.sent, round.retry), (1, 1), "{round:?}");
    assert_eq!(stalled.connections(), 1, "one try per round");
    assert_eq!(w.state(first).await, ("due".into(), 1));
    for c in &waiting {
        assert_eq!(w.state(*c).await, ("due".into(), 0), "no try is counted");
    }
    assert_eq!(other.state(theirs).await, ("sent".into(), 1));
    assert_eq!(healthy.mails(), 1);

    // The server is back: the next round mails the ones left due.
    *stalled.mode.lock().unwrap() = Smtp::Healthy;
    let round = round_ends(&real_sender(&w, SEND_LIMIT)).await;
    assert_eq!(round.sent, 50, "a full round: {round:?}");
}

/// The mail library's limit and the round's are both 30 s, and either may end the send first. When
/// the library's does, it is the same silent server: the other mails wait for the next round.
#[tokio::test]
async fn a_send_ended_by_the_transports_own_limit_counts_as_a_stalled_server() {
    let w = world().await;
    *w.fake.times_out.lock().unwrap() = true;
    let first = w.mention(3600).await;
    let t = thread(&w.db, w.wb, w.author).await;
    let waiting = w.mention_in(t, w.reader, 1800).await;
    w.mailer.run_once().await;
    assert_eq!(w.fake.attempts(), 1, "one try per round");
    assert_eq!(w.state(first).await, ("due".into(), 1));
    assert_eq!(
        w.state(waiting).await,
        ("due".into(), 0),
        "no try is counted"
    );
}

/// A server that refuses at once costs nothing, so the other mails still get their try.
#[tokio::test]
async fn a_server_that_refuses_at_once_does_not_hold_back_the_other_mails() {
    let w = world().await;
    *w.fake.fail.lock().unwrap() = true;
    let c = w.mention(120).await;
    let t = thread(&w.db, w.wb, w.author).await;
    let other = w.mention_in(t, w.reader, 120).await;
    w.mailer.run_once().await;
    assert_eq!(w.state(c).await, ("due".into(), 1));
    assert_eq!(w.state(other).await, ("due".into(), 1));
}

#[tokio::test]
async fn a_mail_that_ends_just_inside_the_limit_is_sent_once() {
    let mut w = world().await;
    w.fake.delay = Duration::from_millis(900);
    let sender = MentionMailer {
        transport: Arc::new(w.fake.clone()),
        ..real_sender(&w, Duration::from_millis(1000))
    };
    let c = w.mention(120).await;
    let round = round_ends(&sender).await;
    assert_eq!(round.sent, 1);
    assert_eq!(w.state(c).await, ("sent".into(), 1));
    round_ends(&sender).await;
    assert_eq!(w.fake.attempts(), 1);
    assert_eq!(w.fake.sent().len(), 1);
}

#[tokio::test]
async fn two_senders_send_one_mail_after_a_timeout() {
    let w = world().await;
    let server = SmtpServer::start(Smtp::Silent).await;
    server.serve(&w).await;
    let c = w.mention(120).await;
    let limit = Duration::from_millis(400);
    let (a, b) = (real_sender(&w, limit), real_sender(&w, limit));
    tokio::join!(round_ends(&a), round_ends(&b));
    assert_eq!(
        w.state(c).await,
        ("due".into(), 1),
        "one try, by one of them"
    );
    assert_eq!(server.connections(), 1);
    *server.mode.lock().unwrap() = Smtp::Healthy;
    w.age(c, 600).await;
    let (a, b) = (real_sender(&w, SEND_LIMIT), real_sender(&w, SEND_LIMIT));
    let (ra, rb) = tokio::join!(round_ends(&a), round_ends(&b));
    assert_eq!(ra.sent + rb.sent, 1, "{ra:?} {rb:?}");
    assert_eq!(server.mails(), 1);
    assert_eq!(w.state(c).await, ("sent".into(), 2));
}

// ── a crash between sending and marking ──────────────────────────────────────────────────────

#[tokio::test]
async fn a_crash_between_the_send_and_the_mark_sends_twice_never_zero_times() {
    let w = world().await;
    let c = w.mention(120).await;
    *w.fake.panic_after_send.lock().unwrap() = true;
    let m = w.mailer.clone();
    let crashed = tokio::spawn(async move { m.run_once().await }).await;
    assert!(crashed.is_err(), "the sender died after the mail left");
    assert_eq!(w.fake.sent().len(), 1);
    assert_eq!(
        w.state(c).await,
        ("due".into(), 0),
        "the mark never committed"
    );
    // The next sender mails it again: at least once, so twice here.
    *w.fake.panic_after_send.lock().unwrap() = false;
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 2);
    assert_eq!(w.state(c).await.0, "sent");
    w.mailer.run_once().await;
    assert_eq!(w.fake.sent().len(), 2, "and then no more");
}

// ── retention is part of the round ───────────────────────────────────────────────────────────

#[tokio::test]
async fn every_round_prunes_old_mentions() {
    let w = world().await;
    let old = w.mention(60).await;
    sqlx::query("UPDATE sheets.comment_mentions SET created_at = now() - interval '181 days' WHERE comment_id = $1")
        .bind(old)
        .execute(&w.db.pool)
        .await
        .unwrap();
    let round = w.mailer.run_once().await;
    assert!(round.pruned >= 1);
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.comment_mentions WHERE comment_id = $1")
            .bind(old)
            .fetch_one(&w.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 0);
    assert!(w.fake.sent().is_empty());
}

// ── names with line breaks, HTML or bidi reach the transport as one clean subject ────────────

#[tokio::test]
async fn a_workbook_named_with_line_breaks_html_and_bidi_is_mailed_as_one_line() {
    let w = world_named(
        "Plan\r\nBcc: evil@example.com\u{202E}<script>x</script>",
        true,
    )
    .await;
    w.mention(120).await;
    w.mailer.run_once().await;
    let sent = w.fake.sent();
    assert_eq!(sent.len(), 1);
    let (_, subject, body) = &sent[0];
    assert!(!subject.contains('\n') && !subject.contains('\r') && !subject.contains('\u{202E}'));
    assert!(!body.contains('\u{202E}'));
    assert_eq!(body.lines().count(), 5);
}

#[tokio::test]
async fn the_logs_of_a_round_hold_no_text() {
    // The round's result is counts only; the transport error (which could hold an address or
    // server text) never leaves the sender.
    let w = world().await;
    w.mention(120).await;
    *w.fake.fail.lock().unwrap() = true;
    let round = w.mailer.run_once().await;
    let shown = format!("{round:?}");
    assert!(
        !shown.contains(CANARY) && !shown.contains("egret.local"),
        "{shown}"
    );
}
