//! G6 T5 live: Extract and Explode through the real routes and the production Trino port, on a
//! small table made in the demo Trino's `memory` catalog and dropped at the end.
//!
//! Ignored by default:
//!
//! `EGRET_TEST_TRINO_HOST=172.21.0.6 EGRET_TEST_TRINO_PORT=8080 cargo test -p egret-sheets \
//!  --test g6_extract_live -- --ignored`
//!
//! `memory` keeps no snapshots and is not governed, so the refresh point, row filters and masks
//! of a real engine are not covered here.

mod g6_common;
mod live_common;

use std::sync::Arc;

use g6_common::*;
use live_common::{engine, trino, trino_at};
use serde_json::{json, Value};

struct Table(String);

impl Drop for Table {
    fn drop(&mut self) {
        trino(&format!("DROP TABLE IF EXISTS memory.default.{}", self.0));
    }
}

#[tokio::test]
#[ignore = "needs the demo Trino"]
async fn a_real_engines_rows_become_cells() {
    let table = Table(format!("g6_{}", uuid::Uuid::new_v4().simple()));
    trino(&format!(
        "CREATE TABLE memory.default.{} AS SELECT * FROM (VALUES \
           (1, DECIMAL '12345678901234567890', '=1+1', DATE '2024-01-02', \
            TIMESTAMP '2024-01-02 12:00:00.000000', true, 0.1e0), \
           (2, DECIMAL '7', 'Đà Nẵng', DATE '1899-12-31', NULL, false, nan()), \
           (3, NULL, '', NULL, TIMESTAMP '2024-02-29 23:59:59.999999', NULL, 1e300), \
           (4, DECIMAL '9', 'left out', NULL, NULL, NULL, NULL)) \
         AS t (n, wide, label, day, at, ok, x)",
        table.0
    ));
    let mut f = fixture().await;
    let (host, port) = trino_at();
    sqlx::query(
        "UPDATE query.databases SET host = $2, port = $3, options = $4, delegated = false \
          WHERE id = $1",
    )
    .bind(f.database)
    .bind(&host)
    .bind(i32::from(port))
    .bind(json!({ "user": "egret", "http_scheme": "http", "impersonate": true }))
    .execute(&f.db.pool)
    .await
    .unwrap();
    f.st.exec = Arc::new(engine(&f.db));
    f.app = egret_sheets::sheets_app(f.st.clone());

    let mut t = f.table("orders", "Orders");
    t["source"] = json!({ "type": "table", "database_id": f.database, "catalog": "memory",
                          "schema": "default", "table": table.0 });
    t["calculated"] = json!([{ "id": "c_1", "name": "Twice", "formula": "=[n]*2" },
                             { "id": "c_2", "name": "Div", "formula": "=1/([n]-2)" }]);
    t["filters"] = json!([{ "column": "n", "op": "lt", "values": ["4"] }]);
    t["sort"] = json!([{ "column": "n", "dir": "desc" }]);
    // Below the four rows the explode writes at A1.
    let c = f.case(vec![t]).await.at(20, 5);
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    assert_eq!((&p["rows"], &p["columns"]), (&json!(3), &json!(9)));
    let done = f.extract_in(&c, &session, &f.a_tok).await.ok();
    assert_eq!(done["extract"]["long_numbers"], 1);
    let cells = f.cells(c.wb, "s1").await;
    let v = |r: u64, col: u64| {
        let x = cells.iter().find(|x| x["r"] == 20 + r && x["c"] == 5 + col);
        x.map_or(Value::Null, |x| x["v"]["v"].clone())
    };
    let shown = |r: u64, col: u64| {
        let x = cells.iter().find(|x| x["r"] == 20 + r && x["c"] == 5 + col);
        x.map_or(Value::Null, |x| x["f"].clone())
    };
    // Sorted 3, 2, 1; row 4 is filtered out.
    assert_eq!(
        [v(1, 0), v(2, 0), v(3, 0), v(4, 0)],
        [json!("3"), json!("2"), json!("1"), Value::Null]
    );
    assert_eq!(v(3, 1), "12345678901234567890");
    assert_eq!(
        (v(3, 2), v(2, 2), v(1, 2)),
        (json!("=1+1"), json!("Đà Nẵng"), Value::Null)
    );
    assert_eq!(
        (shown(3, 3), v(2, 3)),
        (json!("2024-01-02"), json!("1899-12-31"))
    );
    assert_eq!(shown(3, 4), "2024-01-02 12:00:00");
    assert_eq!(
        (v(3, 5), v(2, 5), v(1, 5)),
        (json!(true), json!(false), Value::Null)
    );
    assert_eq!((v(3, 6), v(2, 6)), (json!("0.1"), json!("#NUM!")));
    assert_eq!(
        [v(1, 7), v(2, 7), v(3, 7)],
        [json!("6"), json!("4"), json!("2")]
    );
    assert_eq!((v(1, 8), v(2, 8)), (json!("1"), json!("#DIV/0!")));

    let before = f.state(c.wb).await.1;
    let r = f.extract(&c.clone().explode(), &f.a_tok).await.ok();
    assert!(f.state(c.wb).await.1["tabs"][0].get("objects").is_none());
    f.ops(c.wb, "s1", &f.a_tok, r["inverse"].clone()).await.ok();
    assert_eq!(f.state(c.wb).await.1, before);
}
