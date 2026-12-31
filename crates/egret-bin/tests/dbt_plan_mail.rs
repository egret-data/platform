//! A10 T6: the mail for mentions, assignments and review requests. A fake transport records
//! what would be sent; the policy is a fake that answers per person. Tests move timestamps with
//! SQL.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_automation::deliver::email::{EmailError, EmailMessage};
use egret_automation::deliver::smtp_config::{SmtpConfig, SmtpConfigRepo};
use egret_bin::dbt_notify::StepTransport;
use egret_bin::dbt_plan_mail::{
    message, PlanMailer, PruneClock, Round, PRUNE_EVERY, SEND_LIMIT, TURN_BUDGET,
};
use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_dbt::planning::notice_mail;
use egret_dbt::planning::notices::{self, Target};
use egret_metastore::Db;
use futures_util::FutureExt as _;
use tokio::sync::Semaphore;
use uuid::Uuid;

const CANARY: &str = "CANARY_7f3a";

#[test]
fn the_mail_says_who_and_which_and_has_no_room_for_a_title_or_a_text() {
    let (subject, body) = message("mentioned", "Linh", "EG-9", "Acme", "https://e/x");
    assert_eq!(subject, "Linh mentioned you in EG-9");
    assert_eq!(
        body,
        "Linh mentioned you in EG-9 in the workspace \"Acme\".\n\n\
         Open it in Egret: https://e/x\n\n\
         You get at most one mail like this per issue or pull request every 10 minutes.\n"
    );
    let subject = message("assigned", "Linh", "EG-9", "Acme", "l").0;
    assert_eq!(subject, "Linh assigned you to EG-9");
    let subject = message("review_requested", "Linh", "a/b#7", "Acme", "l").0;
    assert_eq!(subject, "Linh asked you to review a/b#7");
    let nasty = "Q\r\nBcc: evil@example.com\u{202E}\u{200B}";
    let (subject, body) = message("mentioned", nasty, "EG-9", nasty, "l");
    assert!(
        !subject.contains('\n') && !subject.contains('\r'),
        "{subject:?}"
    );
    assert!(!body.contains('\u{202E}') && !body.contains('\u{200B}'));
    assert_eq!(body.lines().count(), 5, "{body:?}");
    let subject = message("mentioned", " \n", "EG-9", "", "l").0;
    assert_eq!(subject, "Former user mentioned you in EG-9");
    let subject = message("mentioned", "Linh", nasty, "Acme", "l").0;
    assert!(
        !subject.contains(['\r', '\n', '\u{202E}', '\u{200B}']),
        "{subject:?}"
    );
}

#[derive(Default)]
struct Mailbox {
    sent: Mutex<Vec<(Vec<String>, String, String)>>,
    attempts: AtomicUsize,
}

#[derive(Clone)]
struct Fake {
    mailbox: Arc<Mailbox>,
    fail: Arc<Mutex<bool>>,
    /// The process dies after the mail left.
    dies: Arc<Mutex<bool>>,
    /// A send waits here for a permit.
    gate: Arc<Mutex<Option<Arc<Semaphore>>>>,
    /// The mail server of this host is broken: `true`, it never answers; `false`, it refuses
    /// at once.
    broken_host: Arc<Mutex<Option<(&'static str, bool)>>>,
    /// Every send takes this long.
    slow: Arc<Mutex<Duration>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            mailbox: Arc::new(Mailbox::default()),
            fail: Arc::default(),
            dies: Arc::default(),
            gate: Arc::default(),
            broken_host: Arc::default(),
            slow: Arc::default(),
        }
    }
    fn sent(&self) -> Vec<(Vec<String>, String, String)> {
        self.mailbox.sent.lock().unwrap().clone()
    }
    fn hold(&self) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }
    /// Waits until `n` sends have started.
    async fn started(&self, n: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.mailbox.attempts.load(Ordering::SeqCst) < n {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a send started");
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
        unreachable!("plan mail sends no webhook")
    }

    async fn send_email(
        &self,
        config: &SmtpConfig,
        _password: Option<String>,
        msg: &EmailMessage<'_>,
    ) -> Result<(), EmailError> {
        self.mailbox.attempts.fetch_add(1, Ordering::SeqCst);
        let slow = *self.slow.lock().unwrap();
        if !slow.is_zero() {
            tokio::time::sleep(slow).await;
        }
        let broken = *self.broken_host.lock().unwrap();
        if let Some((_, hangs)) = broken.filter(|(host, _)| *host == config.host) {
            if hangs {
                std::future::pending::<()>().await;
            }
            return Err(EmailError::Transport("refused".into()));
        }
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("the gate stays open").forget();
        }
        if *self.fail.lock().unwrap() {
            return Err(EmailError::Transport(format!("down {CANARY}")));
        }
        self.mailbox.sent.lock().unwrap().push((
            msg.to.to_vec(),
            msg.subject.to_string(),
            msg.body.clone(),
        ));
        if *self.dies.lock().unwrap() {
            panic!("the process dies after the mail left");
        }
        Ok(())
    }
}

/// Everybody may do everything, except the people in `deny`; asking about somebody in `broken`
/// fails.
#[derive(Default)]
struct Policy {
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
        let allow = !self.deny.lock().unwrap().contains(&who);
        Ok(Decision {
            allow,
            reasons: vec![],
        })
    }
}

struct World {
    db: Db,
    ws: Uuid,
    slug: String,
    author: Uuid,
    reader: Uuid,
    issue: Uuid,
    policy: Arc<Policy>,
    fake: Fake,
    mailer: Arc<PlanMailer>,
    _test_db: egret_test_db::TestDatabase,
}

async fn user(db: &Db, name: &str) -> (Uuid, String) {
    let email = format!("u_{}@egret.local", Uuid::new_v4().simple());
    let id = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, $2) RETURNING id",
    )
    .bind(&email)
    .bind(name)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    (id, email)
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

async fn world() -> World {
    let test_db = egret_test_db::fresh().await.expect("DATABASE_URL");
    let db = Db::connect(test_db.url(), 8).await.expect("connect");
    db.migrate().await.expect("migrate");
    let author = user(&db, "Linh").await.0;
    let reader = user(&db, "Minh").await.0;
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Acme', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(author)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    member(&db, ws, author).await;
    member(&db, ws, reader).await;
    sqlx::query(
        "INSERT INTO workspace_features (workspace_id, feature, enabled) VALUES ($1, 'dbt', true)",
    )
    .bind(ws)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO automation.smtp_config (workspace_id, host, port, from_address, tls_mode) \
         VALUES ($1, 'smtp.invalid', 25, 'egret@example.com', 'none')",
    )
    .bind(ws)
    .execute(&db.pool)
    .await
    .unwrap();
    let issue: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title, description, created_by) \
         VALUES ($1, 9, $2, $2, $3) RETURNING id",
    )
    .bind(ws)
    .bind(CANARY)
    .bind(author)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let policy = Arc::new(Policy::default());
    let fake = Fake::new();
    let secrets = egret_secrets::SecretStore::new(db.clone(), None);
    let mailer = Arc::new(PlanMailer {
        db: db.clone(),
        pdp: policy.clone(),
        smtp: SmtpConfigRepo::new(db.clone(), secrets),
        transport: Arc::new(fake.clone()),
        base_url: "https://egret.example/".into(),
        send_limit: SEND_LIMIT,
        turn_budget: TURN_BUDGET,
        pruned_at: PruneClock::default(),
    });
    World {
        db,
        ws,
        slug,
        author,
        reader,
        issue,
        policy,
        fake,
        mailer,
        _test_db: test_db,
    }
}

impl World {
    async fn exec(&self, sql: &'static str) {
        sqlx::query(sql).execute(&self.db.pool).await.unwrap();
    }

    /// The reader is mentioned in the text `source` of the issue, two minutes ago.
    async fn mention(&self, source: Uuid) {
        let mut tx = self.db.pool.begin().await.unwrap();
        let target = Target::Issue(self.issue);
        notices::mention(
            &mut tx,
            self.ws,
            target,
            source,
            self.author,
            &[self.reader],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '2 minutes'")
            .await;
    }

    async fn assign(&self) {
        let mut tx = self.db.pool.begin().await.unwrap();
        notices::assigned(&mut tx, self.ws, self.issue, self.author, &[self.reader])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '2 minutes'")
            .await;
    }

    async fn remove(&self, source: Uuid) {
        let mut tx = self.db.pool.begin().await.unwrap();
        notices::unmention(&mut tx, source, &[self.reader])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// `(mail_state, mail_tries, claimed)` of every notice, by state.
    async fn notices(&self) -> Vec<(String, i32, bool)> {
        sqlx::query_as(
            "SELECT mail_state, mail_tries, mail_claim IS NOT NULL FROM dbt.plan_notices \
             ORDER BY mail_state, mail_tries",
        )
        .fetch_all(&self.db.pool)
        .await
        .unwrap()
    }

    async fn one(&self) -> (String, i32, bool) {
        let mut all = self.notices().await;
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    /// The time passes for claims, retries and the window.
    async fn later(&self) {
        self.exec(
            "UPDATE dbt.plan_notices SET mail_retry_at = now() - interval '1 second', \
                    mail_claimed_at = CASE WHEN mail_claim IS NULL THEN NULL \
                                           ELSE now() - interval '6 minutes' END",
        )
        .await;
        self.exec("UPDATE dbt.plan_notice_mails SET sent_at = now() - interval '11 minutes'")
            .await;
    }
}

fn sent(n: u64) -> Round {
    Round {
        sent: n,
        ..Round::default()
    }
}

#[tokio::test]
async fn a_due_notice_is_mailed_once_with_the_key_and_a_link_and_nothing_of_the_text() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    w.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '30 seconds'")
        .await;
    assert_eq!(w.mailer.run_once().await, Round::default(), "held a minute");
    w.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '2 minutes'")
        .await;
    assert_eq!(w.mailer.run_once().await, sent(1));
    assert_eq!(w.mailer.run_once().await, Round::default());
    let mail = w.fake.sent();
    assert_eq!(mail.len(), 1);
    let (_, subject, body) = &mail[0];
    assert_eq!(subject, "Linh mentioned you in EG-9");
    let link = format!("https://egret.example/pipelines/{}/issues/EG-9", w.slug);
    assert!(body.contains(&link), "{body}");
    assert!(!subject.contains(CANARY) && !body.contains(CANARY));
    assert_eq!(w.one().await, ("sent".into(), 1, false));
}

#[tokio::test]
async fn whoever_has_read_lost_access_or_left_is_not_mailed() {
    for (case, change) in [
        "UPDATE dbt.plan_notices SET read_at = now()",
        "UPDATE users SET status = 'disabled' WHERE name = 'Minh'",
        "UPDATE workspace_features SET enabled = false",
        "UPDATE dbt.plan_issues SET deleted_at = now()",
        "DELETE FROM automation.smtp_config",
        "DELETE FROM access_grants WHERE principal_id IN (SELECT id FROM users WHERE name = 'Minh')",
        "policy",
    ]
    .into_iter()
    .enumerate()
    {
        let w = world().await;
        w.mention(Uuid::new_v4()).await;
        if change == "policy" {
            w.policy.deny.lock().unwrap().insert(w.reader);
        } else {
            w.exec(change).await;
        }
        let round = w.mailer.run_once().await;
        assert_eq!(round.skipped, 1, "case {case}: {round:?}");
        assert!(w.fake.sent().is_empty(), "case {case}");
        assert_eq!(w.one().await, ("skipped".into(), 0, false), "case {case}");
    }
}

#[tokio::test]
async fn an_access_check_that_fails_keeps_the_notice_due_without_a_try() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    w.policy.broken.lock().unwrap().insert(w.reader);
    assert_eq!(w.mailer.run_once().await.deferred, 1);
    assert_eq!(w.one().await, ("due".into(), 0, false));
    w.policy.broken.lock().unwrap().clear();
    w.later().await;
    assert_eq!(w.mailer.run_once().await, sent(1));
}

#[tokio::test]
async fn three_failed_sends_give_up_and_do_not_use_the_window() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    *w.fake.fail.lock().unwrap() = true;
    for tries in 1..=3 {
        assert_eq!(w.mailer.run_once().await.failed, 1, "try {tries}");
        assert_eq!(w.mailer.run_once().await, Round::default(), "waits");
        let state = if tries == 3 { "failed" } else { "due" };
        assert_eq!(w.one().await, (state.into(), tries, false));
        w.exec("UPDATE dbt.plan_notices SET mail_retry_at = now() - interval '1 second'")
            .await;
    }
    *w.fake.fail.lock().unwrap() = false;
    // Another notice of the same person and issue goes at once.
    w.assign().await;
    assert_eq!(w.mailer.run_once().await, sent(1));
}

#[tokio::test]
async fn two_notices_of_one_person_and_issue_send_one_mail() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    w.assign().await;
    let round = w.mailer.run_once().await;
    assert_eq!((round.sent, round.skipped), (1, 1), "{round:?}");
    assert_eq!(w.fake.sent().len(), 1);
}

#[tokio::test]
async fn two_mailers_on_one_due_notice_send_once() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    let (a, b) = tokio::join!(w.mailer.run_once(), w.mailer.run_once());
    assert_eq!(a.sent + b.sent, 1, "{a:?} {b:?}");
    assert_eq!(w.fake.sent().len(), 1);
}

#[tokio::test]
async fn another_notice_of_the_pair_waits_while_one_is_being_sent() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    let gate = w.fake.hold();
    let first = tokio::spawn({
        let mailer = w.mailer.clone();
        async move { mailer.run_once().await }
    });
    w.fake.started(1).await;
    w.assign().await;
    let second = w.mailer.run_once().await;
    assert_eq!((second.sent, second.deferred), (0, 1), "{second:?}");
    assert!(w.notices().await.iter().all(|n| n.0 == "due"));
    gate.add_permits(1);
    assert_eq!(first.await.unwrap(), sent(1));
    assert_eq!(w.mailer.run_once().await.skipped, 1);
    assert_eq!(w.fake.sent().len(), 1);
}

#[tokio::test]
async fn taking_a_mention_out_does_not_wait_for_a_hanging_send() {
    let w = world().await;
    let source = Uuid::new_v4();
    w.mention(source).await;
    let gate = w.fake.hold();
    let round = tokio::spawn({
        let mailer = w.mailer.clone();
        async move { mailer.run_once().await }
    });
    w.fake.started(1).await;
    tokio::time::timeout(Duration::from_secs(5), w.remove(source))
        .await
        .expect("no lock is held while the mail is sent");
    assert!(w.notices().await.is_empty());
    gate.add_permits(1);
    assert_eq!(round.await.unwrap(), sent(1));
    assert!(w.notices().await.is_empty());
    // The mail left, so it fills the window.
    w.assign().await;
    assert_eq!(w.mailer.run_once().await.skipped, 1);
}

/// The removal of the mention and the claim, at the same time, many times over: neither
/// deadlocks, and a removed notice never comes back.
#[tokio::test]
async fn an_edit_that_removes_a_mention_runs_beside_the_claim() {
    let w = world().await;
    for _ in 0..25 {
        w.exec("DELETE FROM dbt.plan_notice_mails").await;
        let source = Uuid::new_v4();
        w.mention(source).await;
        let both = async { tokio::join!(w.mailer.run_once(), w.remove(source)) };
        let (round, ()) = tokio::time::timeout(Duration::from_secs(10), both)
            .await
            .expect("no deadlock");
        assert!(round.sent <= 1 && round.failed == 0, "{round:?}");
        assert!(w.notices().await.is_empty());
    }
}

#[tokio::test]
async fn a_crash_after_sending_is_mailed_again_once_the_claim_is_old() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    *w.fake.dies.lock().unwrap() = true;
    let died = std::panic::AssertUnwindSafe(w.mailer.run_once())
        .catch_unwind()
        .await;
    assert!(died.is_err());
    assert_eq!(w.one().await, ("due".into(), 0, true));
    // The fake's lock was poisoned by the panic; a fresh flag.
    w.fake.dies.clear_poison();
    *w.fake.dies.lock().unwrap() = false;
    assert_eq!(w.mailer.run_once().await, Round::default(), "still claimed");
    w.later().await;
    assert_eq!(w.mailer.run_once().await, sent(1));
    assert_eq!(w.fake.sent().len(), 2);
    assert_eq!(w.one().await, ("sent".into(), 1, false));
}

#[tokio::test]
async fn a_late_settle_by_the_old_owner_changes_nothing() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    let id = notice_mail::due(&w.db, w.ws, 10).await.unwrap()[0];
    let pdp: Arc<dyn Pdp> = w.policy.clone();
    let notice_mail::Look::Send(letter) = notice_mail::inspect(&w.db, &pdp, id).await else {
        panic!("sendable");
    };
    let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
    let claim = notice_mail::claim(&w.db, id, old, &letter).await.unwrap();
    assert_eq!(claim, notice_mail::Claim::Mine);
    w.later().await;
    let claim = notice_mail::claim(&w.db, id, new, &letter).await.unwrap();
    assert_eq!(claim, notice_mail::Claim::Mine);
    for sent in [false, true] {
        let mine = notice_mail::settle(&w.db, id, old, &letter, sent)
            .await
            .unwrap();
        assert!(!mine);
        assert_eq!(w.one().await, ("due".into(), 0, true));
    }
    let mails: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.plan_notice_mails")
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
    assert_eq!(mails, 0);
}

#[tokio::test]
async fn retention_removes_old_notices() {
    let w = world().await;
    w.mention(Uuid::new_v4()).await;
    w.exec("UPDATE dbt.plan_notices SET read_at = now() - interval '91 days'")
        .await;
    assert_eq!(w.mailer.run_once().await.pruned, 1);
    w.assign().await;
    w.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '181 days'")
        .await;
    assert_eq!(w.mailer.run_once().await.pruned, 0, "once an hour");
    let another = w.mailer_with_limit(SEND_LIMIT);
    assert_eq!(another.run_once().await.pruned, 1);
}

#[test]
fn a_replica_prunes_at_most_once_an_hour() {
    let clock = PruneClock::default();
    let start = std::time::Instant::now();
    assert!(clock.due(start));
    assert!(!clock.due(start + PRUNE_EVERY - Duration::from_secs(1)));
    assert!(clock.due(start + PRUNE_EVERY));
    assert!(!clock.due(start + PRUNE_EVERY + Duration::from_secs(60)));
    assert_eq!(PRUNE_EVERY, Duration::from_secs(3600));
}

#[tokio::test]
async fn a_slow_server_gets_one_turn_budget_a_round_and_the_rest_stays_due() {
    let w = world().await;
    // Ten issues, so the window of one mail per issue holds none back.
    for n in 0..10 {
        let issue: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.plan_issues (workspace_id, number, title, description, created_by) \
             VALUES ($1, $2, 't', 'd', $3) RETURNING id",
        )
        .bind(w.ws)
        .bind(100 + n)
        .bind(w.author)
        .fetch_one(&w.db.pool)
        .await
        .unwrap();
        let mut tx = w.db.pool.begin().await.unwrap();
        let (target, source) = (Target::Issue(issue), Uuid::new_v4());
        notices::mention(&mut tx, w.ws, target, source, w.author, &[w.reader])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    w.exec("UPDATE dbt.plan_notices SET created_at = now() - interval '2 minutes'")
        .await;
    *w.fake.slow.lock().unwrap() = Duration::from_millis(200);
    let mut mailer = w.mailer_with_limit(SEND_LIMIT);
    mailer.turn_budget = Duration::from_millis(500);
    let first = mailer.run_once().await.sent;
    assert!((1..=3).contains(&first), "{first}");
    let waiting = w.notices().await.iter().filter(|n| n.0 == "due").count();
    assert_eq!(waiting as u64, 10 - first);
    let second = mailer.run_once().await.sent;
    assert!(second >= 1, "the rest goes in later rounds");
    assert_eq!(TURN_BUDGET, Duration::from_secs(60));
}

impl World {
    /// Workspace A (`self`) has 60 due notices; a second workspace B, with its own server, has
    /// one that is younger than all of them.
    async fn sixty_here_and_one_elsewhere(&self) {
        for _ in 0..60 {
            self.mention(Uuid::new_v4()).await;
        }
        let (reader, _) = user(&self.db, "Bao").await;
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Beta', $2, 'active') RETURNING id",
        )
        .bind(format!("ws-{}", Uuid::new_v4().simple()))
        .bind(self.author)
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        member(&self.db, ws, reader).await;
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) \
             VALUES ($1, 'dbt', true)",
        )
        .bind(ws)
        .execute(&self.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO automation.smtp_config (workspace_id, host, port, from_address, tls_mode) \
             VALUES ($1, 'b.invalid', 25, 'egret@example.com', 'none')",
        )
        .bind(ws)
        .execute(&self.db.pool)
        .await
        .unwrap();
        let issue: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.plan_issues (workspace_id, number, title, description, created_by) \
             VALUES ($1, 1, 't', 'd', $2) RETURNING id",
        )
        .bind(ws)
        .bind(self.author)
        .fetch_one(&self.db.pool)
        .await
        .unwrap();
        let mut tx = self.db.pool.begin().await.unwrap();
        let (target, source) = (Target::Issue(issue), Uuid::new_v4());
        notices::mention(&mut tx, ws, target, source, self.author, &[reader])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        sqlx::query(
            "UPDATE dbt.plan_notices SET created_at = now() - interval '90 seconds' \
              WHERE workspace_id = $1",
        )
        .bind(ws)
        .execute(&self.db.pool)
        .await
        .unwrap();
    }

    fn mailer_with_limit(&self, send_limit: Duration) -> PlanMailer {
        PlanMailer {
            db: self.db.clone(),
            pdp: self.policy.clone(),
            smtp: SmtpConfigRepo::new(
                self.db.clone(),
                egret_secrets::SecretStore::new(self.db.clone(), None),
            ),
            transport: Arc::new(self.fake.clone()),
            base_url: "https://egret.example/".into(),
            send_limit,
            turn_budget: TURN_BUDGET,
            pruned_at: PruneClock::default(),
        }
    }
}

#[tokio::test]
async fn a_silent_server_ends_only_its_own_workspaces_turn() {
    let w = world().await;
    w.sixty_here_and_one_elsewhere().await;
    *w.fake.broken_host.lock().unwrap() = Some(("smtp.invalid", true));
    let mailer = w.mailer_with_limit(Duration::from_millis(500));
    let round = mailer.run_once().await;
    assert_eq!((round.sent, round.failed), (1, 1), "{round:?}");
    assert!(w.fake.sent()[0].1.ends_with("in EG-1"));
    assert_eq!(w.fake.mailbox.attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn another_workspace_is_mailed_while_a_send_hangs() {
    let w = world().await;
    w.sixty_here_and_one_elsewhere().await;
    *w.fake.broken_host.lock().unwrap() = Some(("smtp.invalid", true));
    let round = tokio::spawn({
        let mailer = w.mailer.clone();
        async move { mailer.run_once().await }
    });
    tokio::time::timeout(Duration::from_secs(20), async {
        while w.fake.sent().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the other workspace's mail leaves");
    assert!(!round.is_finished());
    round.abort();
}

#[tokio::test]
async fn a_server_that_refuses_at_once_holds_up_no_other_workspace() {
    let w = world().await;
    w.sixty_here_and_one_elsewhere().await;
    *w.fake.broken_host.lock().unwrap() = Some(("smtp.invalid", false));
    let round = w.mailer.run_once().await;
    assert_eq!((round.sent, round.failed), (1, 50), "{round:?}");
}

#[tokio::test]
async fn the_mail_never_shows_an_address_or_a_blank_as_the_senders_name() {
    for (change, name) in [
        (
            "UPDATE users SET name = 'boss@example.com' WHERE name = 'Linh'",
            "Unnamed user",
        ),
        (
            "UPDATE users SET name = '  ' WHERE name = 'Linh'",
            "Unnamed user",
        ),
        ("deleted", "Former user"),
    ] {
        let mut w = world().await;
        if change == "deleted" {
            w.author = user(&w.db, "Gone").await.0;
        }
        w.mention(Uuid::new_v4()).await;
        if change == "deleted" {
            w.exec("DELETE FROM users WHERE name = 'Gone'").await;
        } else {
            w.exec(change).await;
        }
        assert_eq!(w.mailer.run_once().await, sent(1), "{change}");
        let (_, subject, body) = w.fake.sent().remove(0);
        assert_eq!(subject, format!("{name} mentioned you in EG-9"), "{change}");
        assert!(body.starts_with(&subject), "{body}");
        assert!(!body.contains("boss@"), "{body}");
    }
}
