//! The reconciler against a real database, with the outside world faked.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use common::{Fixture, Row};
use egret_airflow::probe::Lease;
use egret_airflow::reconcile::{Alert, Claimed, Clock, Pass, Reconciler, Removal, Steps, Verdict};
use egret_airflow::{AirflowReason, AirflowStore};
use egret_config::AirflowConfig;
use uuid::Uuid;

const CREATE: [&str; 10] = [
    "namespace",
    "keys",
    "database",
    "config",
    "walls",
    "migrate",
    "api_server",
    "api_checks",
    "components",
    "health",
];

#[derive(Clone, Copy)]
enum Do {
    Answer(Verdict),
    Gone,
    Fail,
    /// Never returns: the replica is killed here, or the step is long.
    Hang,
}

#[derive(Default)]
struct Fake {
    script: Mutex<HashMap<&'static str, Do>>,
    calls: Mutex<Vec<String>>,
    /// Run when the step is called, to change the world under the pass.
    during: Mutex<HashMap<&'static str, &'static str>>,
    db: Mutex<Option<sqlx::PgPool>>,
    entered: tokio::sync::Notify,
}

impl Fake {
    fn set(&self, step: &'static str, what: Do) {
        self.script.lock().unwrap().insert(step, what);
    }
    fn clear(&self) {
        self.script.lock().unwrap().clear();
        self.during.lock().unwrap().clear();
        self.calls.lock().unwrap().clear();
    }
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
    async fn run(&self, step: &'static str, i: &Claimed) -> anyhow::Result<Do> {
        self.calls.lock().unwrap().push(step.to_string());
        let during = self.during.lock().unwrap().remove(step);
        if let Some(sql) = during {
            let pool = self.db.lock().unwrap().clone().expect("pool");
            sqlx::query(sql).bind(i.id).execute(&pool).await?;
        }
        let what = self.script.lock().unwrap().get(step).copied();
        match what.unwrap_or(Do::Answer(Verdict::Done)) {
            Do::Fail => anyhow::bail!("LEAK 10.0.0.1 refused"),
            Do::Hang => {
                self.entered.notify_one();
                std::future::pending().await
            }
            what => Ok(what),
        }
    }
    async fn verdict(&self, step: &'static str, i: &Claimed) -> anyhow::Result<Verdict> {
        match self.run(step, i).await? {
            Do::Answer(v) => Ok(v),
            _ => Ok(Verdict::Done),
        }
    }
}

macro_rules! fake_steps {
    ($($name:ident),*) => {
        #[async_trait::async_trait]
        impl Steps for Fake {
            $(async fn $name(&self, i: &Claimed, _: &dyn Lease) -> anyhow::Result<Verdict> {
                self.verdict(stringify!($name), i).await
            })*
            async fn migrate(&self, i: &Claimed, rerun: bool, _: &dyn Lease)
                -> anyhow::Result<Verdict> {
                let v = self.verdict("migrate", i).await;
                if rerun {
                    self.calls.lock().unwrap().push("rerun".into());
                }
                v
            }
            async fn halt(&self, i: &Claimed, _: &dyn Lease) -> anyhow::Result<()> {
                self.run("halt", i).await.map(|_| ())
            }
            async fn delete(&self, i: &Claimed, _: &dyn Lease) -> anyhow::Result<Removal> {
                Ok(match self.run("delete", i).await? {
                    Do::Gone => Removal::NamespaceGone,
                    Do::Answer(Verdict::Pending) => Removal::Pending,
                    _ => Removal::Done,
                })
            }
            async fn alert(&self, _: &Claimed, alert: Alert) -> anyhow::Result<()> {
                self.calls.lock().unwrap().push(format!("alert {alert:?}"));
                Ok(())
            }
        }
    };
}
fake_steps!(
    namespace, keys, database, config, walls, api_server, api_checks, components, health, stop
);

struct FakeClock(Mutex<DateTime<Utc>>);

impl FakeClock {
    fn advance(&self, seconds: i64) {
        *self.0.lock().unwrap() += chrono::Duration::seconds(seconds);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

struct World {
    f: Fixture,
    fake: Arc<Fake>,
    clock: Arc<FakeClock>,
    r: Reconciler,
}

#[derive(Debug, sqlx::FromRow)]
struct State {
    phase: String,
    reason: Option<String>,
    generation: i64,
    observed_generation: i64,
    tries: i32,
    next_at: DateTime<Utc>,
    lease_token: Option<Uuid>,
}

impl World {
    async fn new() -> Self {
        let config = AirflowConfig {
            enabled: true,
            namespaces: vec!["one".into()],
            ..Default::default()
        };
        let f = Fixture::with(config).await;
        let fake = Arc::new(Fake::default());
        *fake.db.lock().unwrap() = Some(f.db.pool.clone());
        // Ahead of the database's clock, so that what a request marks due is due.
        let clock = Arc::new(FakeClock(Mutex::new(
            Utc::now() + chrono::Duration::seconds(5),
        )));
        let r = Reconciler::new(AirflowStore::new(f.db.clone()), fake.clone(), clock.clone())
            .renew_every(Duration::from_millis(20));
        Self { f, fake, clock, r }
    }

    async fn instance(&self) -> Uuid {
        self.f.instance(self.f.ws.0, Row::default()).await
    }

    async fn state(&self, id: Uuid) -> State {
        sqlx::query_as(
            "SELECT phase, reason, generation, observed_generation, tries, next_at, lease_token \
             FROM airflow.instances WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&self.f.db.pool)
        .await
        .unwrap()
    }

    async fn pass(&self, id: Uuid) -> Pass {
        self.r.pass(Some(id)).await.unwrap()
    }

    /// The seconds from the clock's now to the next pass.
    async fn wait(&self, id: Uuid) -> i64 {
        (self.state(id).await.next_at - self.clock.now() + chrono::Duration::milliseconds(500))
            .num_seconds()
    }

    async fn running(&self) -> Uuid {
        let id = self.instance().await;
        self.pass(id).await;
        assert_eq!(self.state(id).await.phase, "running");
        self.fake.clear();
        self.clock.advance(61);
        id
    }

    async fn events(&self, id: Uuid) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT phase, reason FROM airflow.instance_events WHERE instance_id = $1 ORDER BY id",
        )
        .bind(id)
        .fetch_all(&self.f.db.pool)
        .await
        .unwrap()
    }

    /// A request as the API makes it, by a platform administrator.
    async fn ask(&self, id: Uuid, method: &str, path: &str) {
        let token = self.f.platform_user("platform_admin").await;
        let uri = format!("/api/control-plane/airflow/instances/{id}{path}");
        let (status, body) = self.f.call(Some(&token), method, &uri).await;
        assert!(status.is_success(), "{status} {body}");
    }
}

#[tokio::test]
async fn a_new_instance_goes_through_the_phases_in_order() {
    let w = World::new().await;
    let id = w.instance().await;
    assert_eq!(w.pass(id).await, Pass::Done(id));
    assert_eq!(w.fake.calls(), CREATE);
    let phases: Vec<_> = w.events(id).await.into_iter().map(|e| e.0).collect();
    assert_eq!(
        phases,
        ["checking", "installing", "migrating", "starting", "running"]
    );
    let s = w.state(id).await;
    assert_eq!((s.observed_generation, s.lease_token), (s.generation, None));
    assert_eq!(w.wait(id).await, 60);
    assert_eq!(w.pass(id).await, Pass::Idle);
    w.clock.advance(61);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["health"]);
}

#[tokio::test]
async fn killed_between_any_two_steps_another_replica_takes_over() {
    let w = World::new().await;
    for (n, step) in CREATE.iter().enumerate() {
        w.f.exec(
            "UPDATE airflow.instances SET phase = 'deleted' WHERE id <> $1",
            Uuid::nil(),
        )
        .await;
        let id = w.instance().await;
        w.fake.clear();
        w.fake.set(step, Do::Hang);
        let r = w.r.clone();
        let first = tokio::spawn(async move { r.pass(Some(id)).await });
        w.fake.entered.notified().await;
        first.abort();
        let _ = first.await;
        assert_eq!(w.fake.calls(), CREATE[..=n]);
        w.fake.clear();
        assert_eq!(w.pass(id).await, Pass::Idle, "{step}: the lease holds");
        w.clock.advance(61);
        assert_eq!(w.pass(id).await, Pass::Done(id), "{step}");
        assert_eq!(w.state(id).await.phase, "running", "{step}");
        assert_eq!(w.fake.calls(), CREATE, "{step}");
    }
}

#[tokio::test]
async fn a_lease_taken_during_a_long_step_ends_the_pass_without_a_write() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.set("walls", Do::Hang);
    let r = w.r.clone();
    let first = tokio::spawn(async move { r.pass(Some(id)).await });
    w.fake.entered.notified().await;
    w.f.exec(
        "UPDATE airflow.instances SET lease_token = gen_random_uuid() WHERE id = $1",
        id,
    )
    .await;
    let before = w.state(id).await;
    let done = tokio::time::timeout(Duration::from_secs(10), first).await;
    assert_eq!(done.unwrap().unwrap().unwrap(), Pass::Lost(id));
    let after = w.state(id).await;
    assert_eq!(
        (after.phase, after.next_at, after.lease_token),
        (before.phase, before.next_at, before.lease_token)
    );
}

#[tokio::test]
async fn the_lease_is_renewed_while_a_step_runs() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.set("walls", Do::Hang);
    let r = w.r.clone();
    let first = tokio::spawn(async move { r.pass(Some(id)).await });
    w.fake.entered.notified().await;
    for _ in 0..3 {
        w.clock.advance(50);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(w.pass(id).await, Pass::Idle);
    }
    first.abort();
}

#[tokio::test]
async fn a_lost_lease_is_noticed_before_the_next_step() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.during.lock().unwrap().insert(
        "keys",
        "UPDATE airflow.instances SET lease_token = gen_random_uuid() WHERE id = $1",
    );
    assert_eq!(w.pass(id).await, Pass::Lost(id));
    assert_eq!(w.fake.calls(), ["namespace", "keys"]);
}

#[tokio::test]
async fn a_new_generation_ends_the_pass_and_the_next_one_follows_the_request() {
    for (request, step, end) in [("stop", "stop", "stopped"), ("delete", "delete", "deleted")] {
        let w = World::new().await;
        let id = w.instance().await;
        w.fake.during.lock().unwrap().insert(
            "database",
            if request == "stop" {
                "UPDATE airflow.instances SET desired = 'stopped', next_at = now(), \
                 generation = generation + 1 WHERE id = $1"
            } else {
                "UPDATE airflow.instances SET desired = 'deleted', next_at = now(), \
                 generation = generation + 1 WHERE id = $1"
            },
        );
        assert_eq!(w.pass(id).await, Pass::Lost(id));
        assert_eq!(w.fake.calls(), ["namespace", "keys", "database"]);
        let s = w.state(id).await;
        assert_eq!((s.phase.as_str(), s.lease_token), ("installing", None));
        assert_eq!(w.pass(id).await, Pass::Done(id));
        assert_eq!(w.fake.calls(), [step]);
        let s = w.state(id).await;
        assert_eq!(
            (s.phase.as_str(), s.observed_generation),
            (end, s.generation)
        );
    }
}

#[tokio::test]
async fn stop_and_delete_work_from_every_phase() {
    let w = World::new().await;
    for phase in [
        "waiting",
        "checking",
        "installing",
        "migrating",
        "starting",
        "running",
        "degraded",
        "stopping",
        "stopped",
        "blocked",
    ] {
        for (desired, step, end) in [
            ("stopped", "stop", "stopped"),
            ("deleted", "delete", "deleted"),
        ] {
            let reason = (phase == "blocked").then_some("quota");
            let row = Row {
                phase,
                reason,
                ..Row::default()
            };
            w.f.exec(
                "UPDATE airflow.instances SET desired = 'deleted', phase = 'deleted' \
                 WHERE id <> $1",
                Uuid::nil(),
            )
            .await;
            let id = w.f.instance(w.f.ws.0, row).await;
            sqlx::query("UPDATE airflow.instances SET desired = $2, generation = 2 WHERE id = $1")
                .bind(id)
                .bind(desired)
                .execute(&w.f.db.pool)
                .await
                .unwrap();
            w.fake.clear();
            // An instance already stopped has nothing left to stop.
            let expected: &[&str] = if phase == "stopped" && desired == "stopped" {
                &[]
            } else {
                &[step]
            };
            w.fake.set(step, Do::Answer(Verdict::Pending));
            w.pass(id).await;
            assert_eq!(w.fake.calls(), expected, "{phase} {desired}");
            if !expected.is_empty() {
                assert_eq!(w.wait(id).await, 10, "{phase} {desired}");
                w.fake.clear();
                w.clock.advance(11);
                w.pass(id).await;
            }
            let s = w.state(id).await;
            assert_eq!(
                (s.phase.as_str(), s.reason, s.observed_generation),
                (end, None, 2),
                "{phase} {desired}"
            );
        }
    }
}

#[tokio::test]
async fn an_error_is_tried_again_after_10s_30s_2min_and_then_every_5min() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.set("config", Do::Fail);
    for (n, seconds) in [10, 30, 120, 300, 300].into_iter().enumerate() {
        assert_eq!(w.pass(id).await, Pass::Done(id));
        assert_eq!(w.wait(id).await, seconds);
        assert_eq!(w.state(id).await.tries, n as i32 + 1);
        w.clock.advance(seconds - 1);
        assert_eq!(w.pass(id).await, Pass::Idle);
        w.clock.advance(2);
    }
    assert_eq!(w.state(id).await.phase, "installing");
    w.fake.clear();
    w.pass(id).await;
    assert_eq!(w.state(id).await.tries, 0);
}

#[tokio::test]
async fn a_failed_migration_runs_again_only_when_a_person_asks() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.set(
        "migrate",
        Do::Answer(Verdict::Failed(AirflowReason::Migration)),
    );
    w.pass(id).await;
    let s = w.state(id).await;
    assert_eq!(
        (s.phase.as_str(), s.reason.as_deref()),
        ("blocked", Some("migration"))
    );
    w.fake.clear();
    for _ in 0..3 {
        w.clock.advance(301);
        w.pass(id).await;
    }
    assert_eq!(w.fake.calls(), Vec::<String>::new());
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    w.pass(id).await;
    assert!(w.fake.calls().contains(&"rerun".to_string()));
    let s = w.state(id).await;
    assert_eq!((s.phase.as_str(), s.reason), ("running", None));
}

#[tokio::test]
async fn a_failed_check_before_the_first_start_is_tried_again_every_5_minutes() {
    let w = World::new().await;
    let id = w.instance().await;
    let failed = Verdict::Failed(AirflowReason::NetworkPolicy);
    w.fake.set("walls", Do::Answer(failed));
    w.pass(id).await;
    assert_eq!(w.state(id).await.reason.as_deref(), Some("network_policy"));
    assert_eq!(w.wait(id).await, 300);
    assert!(!w.fake.calls().iter().any(|c| c == "halt" || c == "migrate"));
    w.fake.clear();
    w.clock.advance(301);
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "running");
    let last = w.events(id).await;
    assert!(last.contains(&("blocked".into(), Some("network_policy".into()))));
    assert_eq!(last.last(), Some(&("running".into(), None)));
}

#[tokio::test]
async fn a_failed_check_on_a_running_instance_halts_it_until_try_again() {
    let w = World::new().await;
    let id = w.running().await;
    let failed = Verdict::Failed(AirflowReason::NetworkPolicy);
    w.fake.set("health", Do::Answer(failed));
    w.pass(id).await;
    assert_eq!(
        w.fake.calls(),
        ["health", "halt", "alert Halted(NetworkPolicy)"]
    );
    assert_eq!(w.state(id).await.phase, "blocked");
    // Later passes only hold it down.
    w.clock.advance(301);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["halt"]);
    // A change of a mapping is not "Try again".
    w.f.exec(
        "UPDATE airflow.instances SET generation = generation + 1, next_at = now() WHERE id = $1",
        id,
    )
    .await;
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["halt"]);
    // Try again, and it fails again: still only a person starts it.
    w.fake.set("walls", Do::Answer(failed));
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    w.pass(id).await;
    w.fake.clear();
    w.clock.advance(301);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["halt"]);
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "running");
}

#[tokio::test]
async fn a_check_of_a_running_instance_keeps_it_running() {
    let w = World::new().await;
    let id = w.running().await;
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    let before = w.events(id).await.len();
    w.pass(id).await;
    assert_eq!(w.fake.calls(), CREATE);
    assert_eq!(w.events(id).await.len(), before);
    let s = w.state(id).await;
    assert_eq!(
        (s.phase.as_str(), s.observed_generation),
        ("running", s.generation)
    );
}

#[tokio::test]
async fn not_checked_lets_none_start_and_stops_none_and_alerts_after_24_hours() {
    let w = World::new().await;
    let id = w.instance().await;
    w.fake.set("walls", Do::Answer(Verdict::NotChecked));
    w.pass(id).await;
    assert_eq!(w.wait(id).await, 300);
    let s = w.state(id).await;
    assert_eq!((s.phase.as_str(), s.reason), ("installing", None));
    assert!(!w.fake.calls().contains(&"migrate".to_string()));
    w.clock.advance(23 * 3600);
    w.pass(id).await;
    assert!(!w.fake.calls().iter().any(|c| c.starts_with("alert")));
    w.clock.advance(3600);
    w.pass(id).await;
    assert!(w.fake.calls().contains(&"alert NotChecked".to_string()));
    w.clock.advance(301);
    w.pass(id).await;
    assert!(!w.fake.calls().iter().any(|c| c.starts_with("alert")));

    w.fake.clear();
    w.clock.advance(301);
    w.pass(id).await;
    w.fake.clear();
    w.fake.set("health", Do::Answer(Verdict::NotChecked));
    w.clock.advance(61);
    w.pass(id).await;
    w.clock.advance(24 * 3600);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["health", "health", "alert NotChecked"]);
    assert_eq!(w.state(id).await.phase, "running");
}

#[tokio::test]
async fn a_check_that_could_not_run_on_a_running_instance_is_tried_again_every_5_minutes() {
    let w = World::new().await;
    let id = w.running().await;
    w.fake.set("walls", Do::Answer(Verdict::NotChecked));
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), CREATE);
    for round in 0..3 {
        // Its health is looked at every minute meanwhile.
        for _ in 0..4 {
            assert_eq!(w.wait(id).await, 60, "{round}");
            w.clock.advance(60);
            w.pass(id).await;
            assert_eq!(w.fake.calls(), ["health"], "{round}");
        }
        w.clock.advance(60);
        w.pass(id).await;
        assert_eq!(w.fake.calls(), CREATE, "{round}");
        assert_eq!(w.state(id).await.phase, "running");
    }
    let s = w.state(id).await;
    assert_eq!(s.observed_generation, s.generation);

    // 15 minutes are over. The alert comes after 24 hours, and once.
    w.clock.advance(23 * 3600);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), CREATE);
    w.clock.advance(3600);
    w.pass(id).await;
    let calls = w.fake.calls();
    assert_eq!(calls.iter().filter(|c| *c == "alert NotChecked").count(), 1);
    w.clock.advance(60);
    w.pass(id).await;
    w.clock.advance(300);
    w.pass(id).await;
    let calls = w.fake.calls();
    assert!(calls.contains(&"walls".to_string()));
    assert!(!calls.iter().any(|c| c.starts_with("alert")), "{calls:?}");

    // An error in between does not end the tries.
    w.fake.set("config", Do::Fail);
    w.clock.advance(300);
    w.pass(id).await;
    w.fake.clear();
    w.clock.advance(11);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), CREATE);
    // The walls passed: only health again, and a later gap counts its own 24 hours.
    w.clock.advance(301);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), ["health"]);
    w.fake.set("walls", Do::Answer(Verdict::NotChecked));
    w.ask(id, "POST", "/check").await;
    w.clock.advance(1);
    w.pass(id).await;
    assert_eq!(w.fake.calls(), CREATE);
    assert_eq!(w.events(id).await.last().unwrap().0, "running");

    // Found open at a later try, it is halted.
    let failed = Verdict::Failed(AirflowReason::NetworkPolicy);
    w.fake.set("walls", Do::Answer(failed));
    w.clock.advance(300);
    w.pass(id).await;
    assert!(w.fake.calls().contains(&"halt".to_string()));
    assert_eq!(w.state(id).await.phase, "blocked");
}

#[tokio::test]
async fn a_start_during_a_round_that_holds_the_instance_is_not_overwritten() {
    let w = World::new().await;
    let id = w.running().await;
    let failed = Verdict::Failed(AirflowReason::NetworkPolicy);
    w.fake.set("health", Do::Answer(failed));
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "blocked");
    w.fake.clear();
    w.clock.advance(301);
    w.fake.set("halt", Do::Hang);
    let r = w.r.clone();
    let round = tokio::spawn(async move { r.pass(Some(id)).await });
    w.fake.entered.notified().await;
    w.ask(id, "POST", "/start").await;
    let ended = tokio::time::timeout(Duration::from_secs(10), round).await;
    let ended = ended.expect("the round goes on as if nothing was asked");
    assert_eq!(ended.unwrap().unwrap(), Pass::Lost(id));
    w.fake.clear();
    w.clock.advance(1);
    assert_eq!(w.pass(id).await, Pass::Done(id));
    assert_eq!(w.fake.calls(), CREATE);
    assert_eq!(w.state(id).await.phase, "running");
}

#[tokio::test]
async fn a_component_not_ready_for_2_minutes_is_degraded() {
    let w = World::new().await;
    let id = w.running().await;
    w.fake.set("health", Do::Answer(Verdict::Pending));
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "running");
    w.clock.advance(119);
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "running");
    w.clock.advance(61);
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "degraded");
    w.fake.clear();
    w.clock.advance(61);
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "running");
}

#[tokio::test]
async fn a_delete_waits_for_a_person_when_the_namespace_is_gone() {
    let w = World::new().await;
    let id = w.running().await;
    w.f.exec(
        "UPDATE airflow.instances SET desired = 'deleted', next_at = now() WHERE id = $1",
        id,
    )
    .await;
    w.fake.set("delete", Do::Gone);
    for _ in 0..2 {
        w.clock.advance(301);
        w.pass(id).await;
    }
    let s = w.state(id).await;
    assert_eq!(
        (s.phase.as_str(), s.reason.as_deref()),
        ("blocked", Some("namespace"))
    );
    let blocked = w.events(id).await.into_iter().filter(|e| e.0 != "running");
    assert_eq!(blocked.filter(|e| e.0 == "deleting").count(), 1);
    let gone: bool =
        sqlx::query_scalar("SELECT namespace_gone FROM airflow.instances WHERE id = $1")
            .bind(id)
            .fetch_one(&w.f.db.pool)
            .await
            .unwrap();
    assert!(gone);
    w.f.exec(
        "UPDATE airflow.instances SET cluster_already_removed = true, next_at = now() \
         WHERE id = $1",
        id,
    )
    .await;
    w.fake.clear();
    w.pass(id).await;
    assert_eq!(w.state(id).await.phase, "deleted");
}
