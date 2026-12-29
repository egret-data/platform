//! How long a viewer's cached model is used: past its time a write builds it again, whether or
//! not the model has read anything from a source yet.
mod common;
mod g4_common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_sheets::sheet::cache::DEFAULT_LIFT_TTL;
use g4_common::{table, T};
use serde_json::{json, Value};

/// The PDP of the fixture, without `query:run` for anyone once `off` is set.
struct NoRuns {
    inner: Arc<dyn Pdp>,
    off: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Pdp for NoRuns {
    async fn authorize(
        &self,
        s: &Subject,
        action: &str,
        r: &Resource,
    ) -> egret_core::Result<Decision> {
        if action == "query:run" && self.off.load(Ordering::SeqCst) {
            return Ok(Decision {
                allow: false,
                reasons: vec![],
            });
        }
        self.inner.authorize(s, action, r).await
    }
}

/// A workbook with a SQL table `Orders`, on which the editor has a cached model that read
/// nothing yet; the flag takes `query:run` away.
async fn edited() -> (T, Arc<AtomicBool>) {
    let off = Arc::new(AtomicBool::new(false));
    let flag = off.clone();
    let t = T::with(vec![], vec![], move |st| {
        let inner = st.pdp.clone();
        st.pdp = Arc::new(NoRuns { inner, off: flag });
    })
    .await;
    t.sees(t.f.editor, &[("x", 4321)]);
    let source = json!({ "type": "sql", "database_id": t.f.database,
                         "sql": "SELECT * FROM sales.orders" });
    let add = json!([{ "op": "object_update", "object": table("t1", "Orders", 0, 0, source) }]);
    t.ops(&t.f.owner_tok, "data", None, add).await.ok();
    write(&t, 5, "hello").await;
    assert_eq!(lifts(&t), 0, "the first write reads nothing");
    (t, off)
}

async fn write(t: &T, r: u32, input: &str) -> Value {
    let ops = json!([{ "op": "set", "r": r, "c": 0, "input": input }]);
    t.ops(&t.f.editor_tok, "s1", None, ops).await.ok()
}

fn lifts(t: &T) -> usize {
    let log = t.e.log.lock().unwrap();
    let own = log.iter().filter(|(who, _)| *who == t.f.editor);
    own.filter(|(_, sql)| sql.contains("__one")).count()
}

#[tokio::test]
async fn a_write_past_the_time_of_a_model_that_read_nothing_checks_access_again() {
    let (t, off) = edited().await;
    off.store(true, Ordering::SeqCst);
    t.pass(DEFAULT_LIFT_TTL);
    let w = write(&t, 0, "=SUM(Orders[amount])").await;
    assert_eq!(lifts(&t), 0, "{w}");
    assert!(!w.to_string().contains("4321"), "{w}");
}

/// Writes in between put the model back under a new rev; its age stays that of the first.
#[tokio::test]
async fn writes_in_between_do_not_make_a_model_younger() {
    let (t, off) = edited().await;
    off.store(true, Ordering::SeqCst);
    for r in 6..9 {
        t.pass(DEFAULT_LIFT_TTL / 3);
        write(&t, r, "again").await;
    }
    let w = write(&t, 0, "=SUM(Orders[amount])").await;
    assert_eq!(lifts(&t), 0, "{w}");
    assert!(!w.to_string().contains("4321"), "{w}");
}

#[tokio::test]
async fn an_editor_who_may_still_run_it_gets_the_number_past_the_time() {
    let (t, _off) = edited().await;
    t.pass(Duration::from_secs(600));
    let w = write(&t, 0, "=SUM(Orders[amount])").await;
    assert_eq!(lifts(&t), 1, "{w}");
    assert!(w.to_string().contains("4321"), "{w}");
}
