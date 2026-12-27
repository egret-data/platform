//! S5 B8 live: comments on rows of a table whose row filter differs per person, against the demo
//! engine of `deploy/demo/sheets-e2e/seed-s3.sh` (Trino with Ranger), through the production Trino
//! connector: its TLS pin, impersonation and parameter binding. Only the metastore is a test one.
//!
//! Ignored by default. After `seed-s3.sh`, with the engine's address, its connection options and
//! delegator password (`lib.sh` reads both) and the users' minted names:
//!
//! `EGRET_LIVE_ENGINE=172.21.0.14:8443 EGRET_LIVE_OPTIONS='{…}' EGRET_LIVE_PASSWORD=… \
//!  EGRET_LIVE_EAST=s3_east EGRET_LIVE_WEST=s3_west cargo test -p egret-sheets \
//!  --test live_s5_rows -- --ignored --nocapture`

mod common;
mod s5_common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{fixture_with, Fixture};
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query::execution::connector::{Connector, ConnectorFactory, DefaultConnectorFactory};
use egret_query::DatabaseRepo;
use egret_query_api::{Limits, Param, QueryExecPort};
use s5_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

/// The production connector as the asking person; what `EngineState` does for an impersonating
/// connection, without its sealed secret.
struct Live {
    db: egret_metastore::Db,
    databases: DatabaseRepo,
    password: String,
}

impl Live {
    async fn connect(&self, database: Uuid, who: UserId) -> Result<Box<dyn Connector>, Error> {
        let username: String = sqlx::query_scalar("SELECT username::text FROM users WHERE id = $1")
            .bind(who.0)
            .fetch_one(&self.db.pool)
            .await
            .map_err(|e| Error::Internal(e.into()))?;
        self.connect_as(database, username).await
    }

    async fn connect_as(&self, database: Uuid, name: String) -> Result<Box<dyn Connector>, Error> {
        let db = self.databases.get(database).await.expect("database");
        let password = Some(self.password.clone());
        DefaultConnectorFactory
            .build(&db, password, Some(name), None)
            .await
            .map_err(failed)
    }
}

fn failed(e: egret_query::EngineError) -> Error {
    let text = e.to_string();
    if text.contains("Access Denied") {
        return Error::Forbidden;
    }
    eprintln!("engine: {text}");
    Error::Internal(anyhow::anyhow!(text))
}

#[async_trait::async_trait]
impl QueryExecPort for Live {
    async fn describe_as(
        &self,
        _ws: Uuid,
        database: Uuid,
        who: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        let c = self.connect(database, who).await?;
        c.describe(sql, Duration::from_secs(30))
            .await
            .map_err(failed)
    }

    /// Metadata only. The seed's `admin` stands in for the service identity.
    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        database: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        timeout: Duration,
    ) -> Result<Option<i64>, Error> {
        let sql = egret_query_api::iceberg_snapshot_sql(catalog, schema, table);
        let limits = egret_query::execution::model::Limits {
            max_rows: 1,
            timeout,
        };
        let c = self.connect_as(database, "admin".into()).await?;
        let r = c.execute(&sql, &limits, Default::default()).await;
        let cell = r.map_err(failed)?.rows.first().map(|r| r[0].clone());
        Ok(cell.and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())))
    }

    async fn execute_as(
        &self,
        ws: Uuid,
        database: Uuid,
        who: UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.execute_as_with_params(ws, database, who, sql, &[], limits)
            .await
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        database: Uuid,
        who: UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, Error> {
        let c = self.connect(database, who).await?;
        let limits = egret_query::execution::model::Limits {
            max_rows: limits.max_rows,
            timeout: limits.timeout,
        };
        c.execute_with_params(sql, params, &limits, Default::default())
            .await
            .map_err(failed)
    }
}

/// The pinned certificate names 127.0.0.1, so the engine is reached through a local port.
async fn forward(to: String) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut a, _)) = listener.accept().await {
            let to = to.clone();
            tokio::spawn(async move {
                if let Ok(mut b) = tokio::net::TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                }
            });
        }
    });
    port
}

fn tab(key: &str, source: Value) -> Value {
    json!({ "key": key, "name": key, "kind": "data", "source": source, "columns": [], "order": [],
            "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

async fn comment(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    object: &str,
    key: Value,
) -> (StatusCode, Value) {
    let rev = revs(f, wb).await.0;
    let anchor = json!({ "kind": "table_row", "object": object, "session": "", "key": key,
                         "column": null });
    let body = json!({ "rev": rev, "body": "live", "mentions": [], "anchor": anchor });
    f.call("POST", &format!("/{wb}/comments"), tok, Some(body))
        .await
}

async fn rows(f: &Fixture, wb: Uuid, tok: &str, object: &str) -> Vec<(String, Value)> {
    let (s, v) = f.open(wb, object, tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let session = v["session"].as_str().unwrap_or("");
    let path = format!("/{wb}/comments/rows?object={object}&session={session}");
    let (s, v) = f.call("GET", &path, tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let threads = v["threads"].as_array().unwrap();
    assert_eq!(v["open_count"], threads.len());
    let one = |t: &Value| (t["id"].as_str().unwrap().into(), t["anchor"]["row"].clone());
    threads.iter().map(one).collect()
}

fn ids(rows: &[(String, Value)]) -> Vec<&str> {
    rows.iter().map(|(id, _)| id.as_str()).collect()
}

#[tokio::test]
#[ignore = "needs the demo engine of seed-s3.sh"]
async fn row_comments_follow_the_engines_row_filter() {
    let port = forward(env("EGRET_LIVE_ENGINE")).await;
    let f = fixture_with(|st| {
        let secrets = || egret_secrets::SecretStore::new(st.db.clone(), None);
        st.exec = Arc::new(Live {
            db: st.db.clone(),
            databases: DatabaseRepo::new(
                st.db.clone(),
                secrets(),
                egret_secrets::WorkspaceSecretStore::new(st.db.clone(), secrets()),
            ),
            password: env("EGRET_LIVE_PASSWORD"),
        });
    })
    .await;
    let options: Value = serde_json::from_str(&env("EGRET_LIVE_OPTIONS")).unwrap();
    sqlx::query(
        "UPDATE query.databases SET host = '127.0.0.1', port = $2, options = $3, delegated = true \
          WHERE id = $1",
    )
    .bind(f.database)
    .bind(i32::from(port))
    .bind(options)
    .execute(&f.db.pool)
    .await
    .unwrap();
    // The rule exempts `admin`; everybody else sees their regions.
    let (admin, east, west) = (&f.owner_tok, &f.viewer_tok, &f.editor_tok);
    let names = [
        (f.owner, "admin".to_string()),
        (f.viewer, env("EGRET_LIVE_EAST")),
        (f.editor, env("EGRET_LIVE_WEST")),
    ];
    for (id, name) in names {
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(&f.db.pool)
            .await
            .unwrap();
    }
    let orders = json!({ "type": "table", "database_id": f.database, "catalog": "demo_warehouse",
                         "schema": "sheets_e2e_s3", "table": "s3_orders" });
    let typed = json!({ "type": "sql", "database_id": f.database, "sql":
        "SELECT * FROM (VALUES (CAST('00000000-0000-0000-0000-00000000000a' AS uuid), \
             DATE '2026-01-02', CAST('O''Brien \"x\"; --' AS varchar(40)), CAST(5 AS integer)), \
           (CAST('00000000-0000-0000-0000-00000000000b' AS uuid), DATE '2026-01-03', 'two', -6)) \
         AS v(u, d, n, i)" });
    let doc =
        json!({ "schema": 1, "active_tab": "t1", "tabs": [tab("t1", orders), tab("t2", typed)] });
    let (s, v) = f
        .call(
            "POST",
            "",
            admin,
            Some(json!({ "name": "live", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
    let key = |object: &str| format!("/{wb}/tables/{object}/row-key");

    // Choosing the key: the uniqueness check runs on the engine.
    let (s, v) = f
        .call(
            "PUT",
            &key("t1"),
            admin,
            Some(json!({ "columns": ["region"] })),
        )
        .await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::CONFLICT, &json!("row_key_not_unique")),
        "{v}"
    );
    let (s, v) = f
        .call("PUT", &key("t1"), admin, Some(json!({ "columns": ["id"] })))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // Row 1 is east, row 2 west (`id % 9`).
    let (s, on_east) = comment(&f, wb, admin, "t1", json!(["1"])).await;
    assert_eq!(s, StatusCode::CREATED, "{on_east}");
    let (s, on_west) = comment(&f, wb, admin, "t1", json!(["2"])).await;
    assert_eq!(s, StatusCode::CREATED, "{on_west}");
    let (e, w) = (
        on_east["id"].as_str().unwrap(),
        on_west["id"].as_str().unwrap(),
    );
    assert_eq!(rows(&f, wb, admin, "t1").await.len(), 2);
    assert_eq!(ids(&rows(&f, wb, east, "t1").await), vec![e]);
    assert_eq!(ids(&rows(&f, wb, west, "t1").await), vec![w]);
    for (tok, mine, other) in [(east, e, w), (west, w, e)] {
        let (s, v) = f
            .call("GET", &format!("/{wb}/comments/{mine}"), tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let hidden = f
            .call("GET", &format!("/{wb}/comments/{other}"), tok, None)
            .await;
        let path = format!("/{wb}/comments/{}", Uuid::new_v4());
        let unknown = f.call("GET", &path, tok, None).await;
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);
        assert_eq!(hidden, unknown);
    }
    let (s, v) = comment(&f, wb, west, "t1", json!(["1"])).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::NOT_FOUND, &json!("row_not_found")),
        "{v}"
    );

    // Who is offered on row 1.
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/mention-candidates"),
            admin,
            Some(json!({ "thread": e })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let said = v.to_string();
    assert!(said.contains(&f.viewer.to_string()), "{said}");
    assert!(!said.contains(&f.editor.to_string()), "{said}");

    // The place in a sorted window is the engine's own order for this person.
    let (cur, etag) = get_wb(&f, wb, admin).await;
    let mut doc = cur["doc"].clone();
    doc["tabs"][0]["sort"] = json!([{ "column": "id", "dir": "desc" }]);
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            admin,
            &[("if-match", &etag)],
            Some(json!({ "name": "live", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // 1,800 rows, `id` 1..1800: id 1 is the last one of east + north (400 + 400 rows).
    assert_eq!(
        rows(&f, wb, east, "t1").await,
        vec![(e.to_string(), json!(799))]
    );

    // Every key type binds.
    for (columns, values) in [
        (
            json!(["u"]),
            json!(["00000000-0000-0000-0000-00000000000a"]),
        ),
        (
            json!(["d", "n"]),
            json!(["2026-01-02", "O'Brien \"x\"; --"]),
        ),
        (json!(["i"]), json!(["-6"])),
    ] {
        let (s, v) = f
            .call(
                "PUT",
                &key("t2"),
                admin,
                Some(json!({ "columns": columns })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let (s, v) = comment(&f, wb, admin, "t2", values).await;
        assert_eq!(s, StatusCode::CREATED, "{columns}: {v}");
    }
    assert_eq!(rows(&f, wb, admin, "t2").await.len(), 3);

    // Time by id: hidden against unknown, in turns.
    let (mut hidden, mut unknown) = (Vec::new(), Vec::new());
    for _ in 0..15 {
        for (id, times) in [
            (w.to_string(), &mut hidden),
            (Uuid::new_v4().to_string(), &mut unknown),
        ] {
            let t = Instant::now();
            let (s, _) = f
                .call("GET", &format!("/{wb}/comments/{id}"), east, None)
                .await;
            assert_eq!(s, StatusCode::NOT_FOUND);
            times.push(t.elapsed().as_millis());
        }
    }
    hidden.sort();
    unknown.sort();
    println!("ms by id, 15 each: hidden {hidden:?} unknown {unknown:?}");
    let (h, u) = (hidden[7] as f64, unknown[7] as f64);
    assert!((h - u).abs() <= 0.5 * h.max(u), "medians {h} and {u}");
}
