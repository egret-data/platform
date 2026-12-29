//! S4 B6: import routes — upload, preview, commit, delete (spec 2026-12-23-r5-sheets-s4-design.md
//! §5.1, §7.1; plan §B6). A real `CedarPdp` over a private test database; uploads kept in the
//! in-memory object store.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use chrono::Utc;
use common::{fixture_fresh_with, fixture_with, sheet_mutation, Fixture};
use egret_sheets::import::store::{sweep_expired, ImportService};
use egret_sheets::import::turns::{ReadTurns, Reader};
use egret_storage::MemStore;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const NFC_NAME: &str = "Nguy\u{1ec5}n V\u{103}n \u{1ea2}";
const NFD_NAME: &str = "Nguye\u{302}\u{303}n Va\u{306}n A\u{309}";
const MIB: usize = 1024 * 1024;

struct T {
    f: Fixture,
    store: MemStore,
    tmp: PathBuf,
    /// Added to the import clock.
    skew: Arc<Mutex<chrono::Duration>>,
    ws: Uuid,
}

fn fx(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/import")
        .join(name);
    std::fs::read(p).expect("fixture")
}

async fn setup() -> T {
    setup_with(|_| {}).await
}

async fn setup_fresh() -> T {
    setup_fresh_with(|_| {}).await
}

async fn setup_with(tune: impl FnOnce(&mut ImportService)) -> T {
    setup_using(false, tune).await
}

async fn setup_fresh_with(tune: impl FnOnce(&mut ImportService)) -> T {
    setup_using(true, tune).await
}

async fn setup_using(fresh: bool, tune: impl FnOnce(&mut ImportService)) -> T {
    let store = MemStore::new();
    let tmp = std::env::temp_dir().join(format!("egret-b6-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let skew = Arc::new(Mutex::new(chrono::Duration::zero()));
    let mut svc = ImportService::new(Arc::new(store.clone()), "test-bucket");
    svc.temp_dir = tmp.clone();
    let s2 = skew.clone();
    svc.clock = Some(Arc::new(move || Utc::now() + *s2.lock().unwrap()));
    tune(&mut svc);
    let f = if fresh {
        fixture_fresh_with(move |st| st.sheets.imports = svc).await
    } else {
        fixture_with(move |st| st.sheets.imports = svc).await
    };
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    T {
        f,
        store,
        tmp,
        skew,
        ws,
    }
}

impl T {
    fn advance(&self, d: chrono::Duration) {
        *self.skew.lock().unwrap() = d;
    }

    fn temp_files(&self) -> Vec<String> {
        std::fs::read_dir(&self.tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        headers: &[(&str, String)],
        body: Body,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.f.slug))
            .header("Cookie", format!("egret_session={tok}"));
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let resp = self
            .f
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let h = resp.headers().clone();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
            .await
            .unwrap();
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, h, v)
    }

    async fn upload_to(
        &self,
        wb: Uuid,
        tok: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> (StatusCode, Value) {
        self.upload_watched(wb, tok, file_name, bytes, |_| {}).await
    }

    /// [`T::upload_to`], calling `on_frame` with the bytes handed over so far each time the
    /// server pulls the next frame of the body.
    async fn upload_watched(
        &self,
        wb: Uuid,
        tok: &str,
        file_name: &str,
        bytes: &[u8],
        mut on_frame: impl FnMut(usize) + Send + 'static,
    ) -> (StatusCode, Value) {
        let boundary = "egretB6boundary7MA4YWxkTrZu0gW";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let len = body.len();
        // In 64 KiB frames, as hyper delivers a real upload.
        let frames: Vec<Result<axum::body::Bytes, std::io::Error>> = body
            .chunks(64 * 1024)
            .map(|c| Ok(axum::body::Bytes::copy_from_slice(c)))
            .collect();
        // Each frame arrives after a pause, as over a socket; an always-ready stream would be
        // read whole into the multipart buffer before the handler sees its first chunk.
        let frames = futures_util::StreamExt::then(
            futures_util::stream::iter(frames.into_iter().enumerate()),
            |(i, f)| async move {
                if i > 0 {
                    tokio::task::yield_now().await;
                }
                f
            },
        );
        let mut sent = 0usize;
        let frames = futures_util::StreamExt::map(frames, move |f| {
            on_frame(sent);
            sent += f.as_ref().map_or(0, |b| b.len());
            f
        });
        let (s, _, v) = self
            .send(
                "POST",
                &format!("/{wb}/imports"),
                tok,
                &[
                    (
                        "content-type",
                        format!("multipart/form-data; boundary={boundary}"),
                    ),
                    ("content-length", len.to_string()),
                ],
                Body::from_stream(frames),
            )
            .await;
        (s, v)
    }

    async fn json(
        &self,
        method: &str,
        path: &str,
        tok: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.f.call(method, path, tok, body).await
    }

    /// A workbook the owner creates, shared with every workspace editor by role.
    async fn workbook(&self) -> Uuid {
        self.f.workbook(&[("t1", "orders")]).await
    }

    async fn uploads(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.import_uploads WHERE workspace_id = $1")
            .bind(self.ws)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap()
    }

    /// Save the workbook's document unchanged with a PUT as `tok` (a save prunes contents).
    async fn resave(&self, wb: Uuid, tok: &str) {
        let (s, h, w) = self
            .send("GET", &format!("/{wb}"), tok, &[], Body::empty())
            .await;
        assert_eq!(s, StatusCode::OK, "{w}");
        let rev = h["etag"].to_str().unwrap().to_string();
        let (s, _, v) = self
            .send(
                "PUT",
                &format!("/{wb}"),
                tok,
                &[
                    ("content-type", "application/json".into()),
                    ("if-match", rev),
                ],
                Body::from(json!({ "doc": w["doc"] }).to_string()),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    /// Whether the workbook stores the content behind `content_ref` (`sha256:<hex>`).
    async fn has_content(&self, wb: Uuid, content_ref: &str) -> bool {
        let hex = content_ref.strip_prefix("sha256:").unwrap();
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sheets.tab_contents \
              WHERE workbook_id = $1 AND encode(hash, 'hex') = $2)",
        )
        .bind(wb)
        .bind(hex)
        .fetch_one(&self.f.db.pool)
        .await
        .unwrap()
    }

    /// Move the import commit of the content behind `content_ref` `minutes` into the past.
    async fn age_content(&self, wb: Uuid, content_ref: &str, minutes: i32) {
        let hex = content_ref.strip_prefix("sha256:").unwrap();
        sqlx::query(
            "UPDATE sheets.tab_contents \
                SET pinned_until = pinned_until - make_interval(mins => $3) \
              WHERE workbook_id = $1 AND encode(hash, 'hex') = $2",
        )
        .bind(wb)
        .bind(hex)
        .bind(minutes)
        .execute(&self.f.db.pool)
        .await
        .unwrap();
    }

    /// Upload `bytes` as `name` and commit it as is; returns the new tab.
    async fn import_tab(&self, wb: Uuid, tok: &str, name: &str, bytes: &[u8]) -> Value {
        let (s, p) = self.upload_to(wb, tok, name, bytes).await;
        assert_eq!(s, StatusCode::CREATED, "{p}");
        let (s, r) = self
            .json(
                "POST",
                &format!("/{wb}/imports/{}/commit", id_of(&p)),
                tok,
                Some(accept(&p, name)),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{r}");
        r["tab"].clone()
    }

    async fn contents(&self, wb: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM sheets.tab_contents WHERE workbook_id = $1")
            .bind(wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap()
    }

    /// Add `tab` to the workbook's document with a PUT as `tok`.
    async fn add_tab(&self, wb: Uuid, tok: &str, tab: &Value) -> (StatusCode, Value) {
        let (s, h, w) = self
            .send("GET", &format!("/{wb}"), tok, &[], Body::empty())
            .await;
        assert_eq!(s, StatusCode::OK, "{w}");
        let mut doc = w["doc"].clone();
        doc["tabs"].as_array_mut().unwrap().push(tab.clone());
        let rev: i64 = h["etag"]
            .to_str()
            .unwrap()
            .trim_matches('"')
            .parse()
            .unwrap();
        let (s, _, v) = self
            .send(
                "PUT",
                &format!("/{wb}"),
                tok,
                &[
                    ("content-type", "application/json".into()),
                    ("if-match", format!("\"{rev}\"")),
                ],
                Body::from(json!({ "doc": doc }).to_string()),
            )
            .await;
        (s, v)
    }
}

/// The commit body that accepts the preview as it is.
fn accept(p: &Value, tab_name: &str) -> Value {
    let columns: Vec<Value> = p["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({ "index": c["index"], "type": c["detected"], "name": c["name"] }))
        .collect();
    json!({ "sheet": p["sheet"], "header": p["header"], "columns": columns,
            "date_order": p["date_order"], "decimal_sep": p["decimal_sep"], "tab_name": tab_name })
}

fn id_of(p: &Value) -> String {
    p["id"].as_str().expect("preview id").to_string()
}

fn cell_at(cells: &Value, r: u64, c: u64) -> Option<&Value> {
    cells
        .as_array()?
        .iter()
        .find(|x| x["r"] == r && x["c"] == c)
        .map(|x| &x["v"])
}

fn csv_rows(n: usize) -> Vec<u8> {
    let mut s = String::from("Region,Amount\n");
    for i in 0..n {
        s.push_str(&format!("R{i},{i}\n"));
    }
    s.into_bytes()
}

async fn role_with(db: &egret_metastore::Db, perms: &[&str]) -> String {
    let name = format!("b6_role_{}", Uuid::new_v4().simple());
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    for p in perms {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(role)
            .bind(p)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    name
}

/// A workspace member holding only `perms`, and their session token.
async fn member_with(t: &T, perms: &[&str]) -> String {
    let db = &t.f.db;
    let role = role_with(db, perms).await;
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r WHERE r.name = $3",
    )
    .bind(t.ws)
    .bind(uid)
    .bind(&role)
    .execute(&db.pool)
    .await
    .unwrap();
    egret_auth::session::SessionService::new(
        db.clone(),
        chrono::Duration::hours(1),
        chrono::Duration::minutes(5),
    )
    .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
    .await
    .unwrap()
    .token
}

// ── Red: the whole path ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn editor_imports_xlsx_preview_commit_save_open_and_audit() {
    let t = setup().await;
    let wb = t.workbook().await;
    let file = fx("import_vi.xlsx");
    let before = Utc::now();
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "import_vi.xlsx", &file)
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["format"], "xlsx");
    assert_eq!(p["bytes"], file.len() as u64);
    let sheets: Vec<&str> = p["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(sheets, ["Secret", "Data", "Leap"]);
    assert_eq!(p["sheets"][0]["hidden"], true);
    assert_eq!(p["sheet"], "Data", "first visible worksheet");
    assert_eq!(p["header"], true);
    let types: Vec<&str> = p["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["detected"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["text", "text", "date", "number", "text", "percent"]);
    assert_eq!(p["columns"][4]["name"], "Code");
    let rows = p["rows"].as_array().unwrap();
    assert_eq!(rows.len() as u64, p["total_rows"].as_u64().unwrap().min(20));
    assert_eq!(rows[0][0], json!({ "t": "s", "v": NFC_NAME }));
    assert_eq!(rows[0][2], json!({ "t": "d", "v": "2024-02-28" }));
    assert_eq!(rows[0][3], json!({ "t": "n", "v": "0.1" }));
    assert_eq!(rows[0][4], json!({ "t": "s", "v": "00123" }));
    assert_eq!(
        rows[1][0],
        json!({ "t": "s", "v": NFD_NAME }),
        "NFD kept byte-exact"
    );
    let expires = chrono::DateTime::parse_from_rfc3339(p["expires_at"].as_str().unwrap()).unwrap();
    let ttl = expires.with_timezone(&Utc) - before;
    assert!(
        ttl > chrono::Duration::minutes(59) && ttl < chrono::Duration::minutes(61),
        "expires in an hour: {ttl}"
    );
    let id = id_of(&p);
    assert_eq!(
        t.store.keys(),
        [format!("s3://test-bucket/sheets-imports/{}/{id}", t.ws)],
        "the upload is kept under sheets-imports/<ws>/<id>"
    );
    assert!(
        t.temp_files().is_empty(),
        "no temp file left: {:?}",
        t.temp_files()
    );

    let (s, r) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{id}/commit"),
            &t.f.editor_tok,
            Some(accept(&p, "Sales")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let tab = &r["tab"];
    assert_eq!(tab["kind"], "sheet");
    assert_eq!(tab["name"], "Sales");
    assert!(
        tab["content"].as_str().unwrap().starts_with("sha256:"),
        "{tab}"
    );
    let key = tab["key"].as_str().unwrap();
    assert!(
        !key.is_empty()
            && key.len() <= 16
            && key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "{key}"
    );
    assert_eq!(r["cols"], 6);
    assert!(r["rows"].as_u64().unwrap() >= 3);
    assert!(r["cells"].as_u64().unwrap() >= 18);
    assert_eq!(t.uploads().await, 0, "the upload row goes with the commit");
    assert!(t.store.keys().is_empty(), "the object goes with the commit");

    let (s, v) = t.add_tab(wb, &t.f.editor_tok, tab).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, o) = t.f.open(wb, key, &t.f.editor_tok).await;
    assert_eq!(s, StatusCode::OK, "{o}");
    let cells = &o["sheet"]["cells"];
    assert_eq!(
        cell_at(cells, 0, 0),
        Some(&json!({ "t": "s", "v": "Name" })),
        "{cells}"
    );
    assert_eq!(
        cell_at(cells, 1, 0),
        Some(&json!({ "t": "s", "v": NFC_NAME }))
    );
    assert_eq!(
        cell_at(cells, 2, 0),
        Some(&json!({ "t": "s", "v": NFD_NAME }))
    );
    assert_eq!(
        cell_at(cells, 1, 4),
        Some(&json!({ "t": "s", "v": "00123" }))
    );
    assert_eq!(cell_at(cells, 1, 3).unwrap()["t"], "n");

    let events = t.f.drain_audit().await;
    let d = sheet_mutation(&events, "sheet.import", wb).expect("sheet.import audited");
    assert_eq!(d["format"], "xlsx");
    assert_eq!(d["bytes"], file.len() as u64);
    assert_eq!(d["rows"], r["rows"]);
    assert_eq!(d["cols"], 6);
    assert_eq!(d["cells"], r["cells"]);
    assert_eq!(d["sheet_count"], 3);
    let all = format!("{events:?}");
    assert!(!all.contains("import_vi"), "no file name in any audit row");
    assert!(!all.contains(NFC_NAME), "no values in any audit row");
}

#[tokio::test]
async fn csv_preview_has_the_first_20_rows_and_the_total() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(50))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["format"], "csv");
    assert_eq!(p["sheets"], json!([]));
    assert_eq!(p["sheet"], Value::Null);
    assert_eq!(p["encoding"], "UTF-8");
    assert_eq!(p["delimiter"], ",");
    assert_eq!(p["rows"].as_array().unwrap().len(), 20);
    assert_eq!(
        p["rows"][0],
        json!([{ "t": "s", "v": "R0" }, { "t": "n", "v": "0" }])
    );
    assert_eq!(p["total_rows"], 50);
    assert_eq!(p["cells"], 102);
}

// ── Red (negative) ──────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn viewer_and_user_without_sheet_write_get_403() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, v) = t
        .upload_to(wb, &t.f.viewer_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "viewer: {v}");
    let reader = member_with(&t, &["sheet:read"]).await;
    let (s, v) = t.upload_to(wb, &reader, "r.csv", &csv_rows(3)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "no sheet:write: {v}");
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
}

#[tokio::test]
async fn another_workspaces_workbook_is_404() {
    let t = setup().await;
    let other = fixture_with(|_| {}).await;
    let theirs = other.workbook(&[("t1", "orders")]).await;
    let (s, v) = t
        .upload_to(theirs, &t.f.editor_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let (s, v) = t
        .upload_to(Uuid::new_v4(), &t.f.editor_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
}

#[tokio::test]
async fn another_users_upload_is_404_on_get_commit_and_delete() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, p) = t.upload_to(wb, &t.f.owner_tok, "r.csv", &csv_rows(3)).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = id_of(&p);
    let path = format!("/{wb}/imports/{id}");
    for tok in [&t.f.editor_tok, &t.f.admin_tok] {
        let (s, v) = t.json("GET", &path, tok, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "GET {v}");
        let (s, v) = t
            .json(
                "POST",
                &format!("{path}/commit"),
                tok,
                Some(accept(&p, "x")),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "commit {v}");
        let (s, v) = t.json("DELETE", &path, tok, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "DELETE {v}");
    }
    assert_eq!(t.uploads().await, 1, "still there for its uploader");
    assert_eq!(t.store.keys().len(), 1);
    let (s, _) = t.json("GET", &path, &t.f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = t.json("DELETE", &path, &t.f.owner_tok, None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
    let (s, _) = t.json("GET", &path, &t.f.owner_tok, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "gone after DELETE");
}

#[tokio::test]
async fn a_101_mb_body_is_413_import_too_large() {
    let t = setup().await;
    let wb = t.workbook().await;
    let mut big = csv_rows(3);
    big.resize(101 * MIB, b'x');
    let (s, v) = t.upload_to(wb, &t.f.editor_tok, "big.csv", &big).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(v["code"], "import_too_large");
    assert_eq!(v["error"], "This file is 101 MB; the limit is 100 MB.");
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
    assert!(t.temp_files().is_empty(), "{:?}", t.temp_files());
}

#[tokio::test]
async fn an_xls_file_is_415() {
    let t = setup().await;
    let wb = t.workbook().await;
    let mut xls = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    xls.resize(4096, 0);
    let (s, v) = t.upload_to(wb, &t.f.editor_tok, "old.xlsx", &xls).await;
    assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{v}");
    assert_eq!(v["code"], "import_format");
    assert_eq!(v["error"], "Save the file as .xlsx or .csv and try again.");
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
    assert!(t.temp_files().is_empty());
}

#[tokio::test]
async fn commit_after_expiry_is_410() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = id_of(&p);
    t.advance(chrono::Duration::minutes(61));
    let (s, v) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{id}/commit"),
            &t.f.editor_tok,
            Some(accept(&p, "x")),
        )
        .await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert_eq!(v["code"], "import_expired");
    let (s, v) = t
        .json("GET", &format!("/{wb}/imports/{id}"), &t.f.editor_tok, None)
        .await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert_eq!(t.contents(wb).await, 0);
}

#[tokio::test]
async fn commit_over_max_cells_is_400_and_stores_nothing() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, v) = t
        .json(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "max_cells": 10 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(20))
        .await;
    assert_eq!(s, StatusCode::CREATED, "preview still shows the file: {p}");
    let sentence =
        "This sheet has 42 filled cells; a workbook holds 10. Import fewer rows or columns.";
    assert!(
        p["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "too_many_cells" && w["message"] == sentence),
        "preview warns in advance: {p}"
    );
    let before = t.contents(wb).await;
    let (s, v) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            &t.f.editor_tok,
            Some(accept(&p, "x")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "import_too_many_cells");
    assert_eq!(v["error"], sentence);
    assert_eq!(t.contents(wb).await, before, "nothing stored");
}

#[tokio::test]
async fn commit_over_max_cells_with_the_workbooks_own_cells_is_400_and_stores_nothing() {
    // The file alone fits (8 ≤ 10) but the workbook already holds 4 sheet cells: 12 > 10.
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, v) = t
        .json(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "max_cells": 10 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "a.csv", &csv_rows(1))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let (s, r) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            &t.f.editor_tok,
            Some(accept(&p, "A")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["cells"], 4);
    let (s, v) = t.add_tab(wb, &t.f.editor_tok, &r["tab"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "b.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert!(
        p["warnings"].as_array().unwrap().is_empty(),
        "the file alone fits: {p}"
    );
    let before = t.contents(wb).await;
    let (s, v) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            &t.f.editor_tok,
            Some(accept(&p, "B")),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "import_too_many_cells");
    assert_eq!(
        v["error"],
        "This sheet has 8 filled cells; a workbook holds 10. Import fewer rows or columns."
    );
    assert_eq!(t.contents(wb).await, before, "nothing stored");
    assert_eq!(t.uploads().await, 1, "the upload stays for another try");
}

/// G7a × S4: committing an import into a workbook whose sheet tab already carries formats,
/// borders and a merge. The cell cap counts only filled cells (a format alone is not one), the
/// new tab has the file's values and no formats, and the formatted tab keeps its values,
/// styles and merge through the PUT that adds the new tab.
#[tokio::test]
async fn commit_into_a_workbook_with_formats_keeps_them_and_counts_only_filled_cells() {
    let t = setup().await;
    let wb = t.workbook().await;
    let tok = &t.f.editor_tok;
    let first = t.import_tab(wb, tok, "a.csv", &csv_rows(1)).await;
    let (s, v) = t.add_tab(wb, tok, &first).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let old = first["key"].as_str().unwrap();
    let (_, h, _) = t
        .send("GET", &format!("/{wb}"), tok, &[], Body::empty())
        .await;
    let ops = json!({ "ops": [
        { "op": "format", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
          "style": { "b": true, "fill": "#FDE68A", "num_fmt": "0.00" } },
        { "op": "borders", "range": { "r0": 0, "c0": 0, "r1": 1, "c1": 1 },
          "preset": "outer", "side": { "style": "thin", "color": "#000000" } },
        // Thirty formatted cells with no input, and a merge over two of them.
        { "op": "format", "range": { "r0": 0, "c0": 3, "r1": 9, "c1": 5 },
          "style": { "fill": "#DBEAFE" } },
        { "op": "merge", "range": { "r0": 0, "c0": 3, "r1": 0, "c1": 4 }, "mode": "all" }
    ] });
    let (s, _, v) = t
        .send(
            "POST",
            &format!("/{wb}/tabs/{old}/cells"),
            tok,
            &[
                ("content-type", "application/json".into()),
                ("if-match", h["etag"].to_str().unwrap().to_string()),
            ],
            Body::from(ops.to_string()),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // 4 filled cells in the workbook + 4 in the file = the cap exactly.
    let (s, v) = t
        .json(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "max_cells": 8 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let (s, p) = t.upload_to(wb, tok, "b.csv", b"City,Total\nHue,7\n").await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let (s, r) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            tok,
            Some(accept(&p, "B")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "formats are not filled cells: {r}");
    assert_eq!(r["cells"], 4);
    let (s, v) = t.add_tab(wb, tok, &r["tab"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let new = r["tab"]["key"].as_str().unwrap();
    let (s, o) = t.f.open(wb, new, tok).await;
    assert_eq!(s, StatusCode::OK, "{o}");
    let sheet = &o["sheet"];
    assert_eq!(
        cell_at(&sheet["cells"], 0, 0),
        Some(&json!({ "t": "s", "v": "City" }))
    );
    assert_eq!(
        cell_at(&sheet["cells"], 1, 0),
        Some(&json!({ "t": "s", "v": "Hue" }))
    );
    assert_eq!(
        cell_at(&sheet["cells"], 1, 1),
        Some(&json!({ "t": "n", "v": "7" }))
    );
    assert_eq!(sheet["merges"], json!([]), "{sheet}");
    // Only the import's own bold header; none of the other tab's formats leak in.
    for st in sheet["styles"].as_array().unwrap() {
        assert!(
            st.get("fill").is_none() && st.get("borders").is_none(),
            "{sheet}"
        );
    }
    for c in sheet["cells"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["r"] != 0)
    {
        assert_eq!(c["s"], 0, "{sheet}");
    }

    let (s, o) = t.f.open(wb, old, tok).await;
    assert_eq!(s, StatusCode::OK, "{o}");
    let sheet = &o["sheet"];
    let cells = &sheet["cells"];
    assert_eq!(
        cell_at(cells, 0, 0),
        Some(&json!({ "t": "s", "v": "Region" }))
    );
    assert_eq!(cell_at(cells, 1, 0), Some(&json!({ "t": "s", "v": "R0" })));
    assert_eq!(cell_at(cells, 1, 1), Some(&json!({ "t": "n", "v": "0" })));
    let b2 = cells
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["r"] == 1 && c["c"] == 1)
        .unwrap();
    assert_eq!(b2["f"], "0.00", "the number format still applies: {b2}");
    let style = sheet["styles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|st| st["id"] == b2["s"])
        .unwrap_or_else(|| panic!("B2's style: {sheet}"));
    assert_eq!(style["b"], true, "{style}");
    assert_eq!(style["fill"], "#fde68a", "{style}");
    assert_eq!(
        style["borders"]["bottom"],
        json!({ "style": "thin", "color": "#000000" }),
        "{style}"
    );
    assert_eq!(
        sheet["merges"],
        json!([{ "r0": 0, "c0": 3, "r1": 0, "c1": 4 }]),
        "{sheet}"
    );
}

#[tokio::test]
async fn import_max_mb_5_refuses_a_6_mb_file() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, v) = t
        .json(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "import_max_mb": 5 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["import_max_mb"], 5);
    let mut six = csv_rows(3);
    six.resize(6 * MIB, b'x');
    let (s, v) = t.upload_to(wb, &t.f.editor_tok, "six.csv", &six).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(v["code"], "import_too_large");
    assert_eq!(v["error"], "This file is 6 MB; the limit is 5 MB.");
    assert!(t.temp_files().is_empty());
    let mut four = csv_rows(3);
    four.resize(4 * MIB, b'\n');
    let (s, v) = t.upload_to(wb, &t.f.editor_tok, "four.csv", &four).await;
    assert_eq!(s, StatusCode::CREATED, "under the limit: {v}");
}

// ── Edge cases ──────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn re_preview_another_xlsx_sheet() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (_, p) = t
        .upload_to(wb, &t.f.editor_tok, "a.xlsx", &fx("import_vi.xlsx"))
        .await;
    let id = id_of(&p);
    let (s, q) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?sheet=Leap"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{q}");
    assert_eq!(q["id"], p["id"]);
    assert_eq!(q["sheet"], "Leap");
    assert_eq!(q["columns"][0]["name"], "Day");
    assert_eq!(
        q["expires_at"], p["expires_at"],
        "a re-preview keeps the expiry"
    );
    let (s, v) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?sheet=Nope"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["code"], "invalid_input");
}

#[tokio::test]
async fn csv_encoding_override() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, p) = t
        .upload_to(wb, &t.f.editor_tok, "vn.csv", &fx("cp1258.csv"))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["encoding"], "windows-1258");
    let id = id_of(&p);
    let (s, q) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?encoding=windows-1252"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{q}");
    assert_eq!(q["encoding"], "windows-1252");
    assert_ne!(
        q["rows"][0][0], p["rows"][0][0],
        "read with the other encoding"
    );
    let (s, q) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?encoding=windows-1258"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{q}");
    assert_eq!(
        q["rows"][0][0],
        json!({ "t": "s", "v": "Nguy\u{ea}\u{303}n" })
    );
    let (s, v) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?encoding=klingon"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, q) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?delimiter=%3B"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{q}");
    assert_eq!(q["delimiter"], ";");

    // The commit reads the file the way it was last previewed.
    let (s, q) = t
        .json(
            "GET",
            &format!("/{wb}/imports/{id}?encoding=windows-1252&delimiter=%2C"),
            &t.f.editor_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{q}");
    let (s, r) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{id}/commit"),
            &t.f.editor_tok,
            Some(accept(&q, "VN")),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, v) = t.add_tab(wb, &t.f.editor_tok, &r["tab"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, o) =
        t.f.open(wb, r["tab"]["key"].as_str().unwrap(), &t.f.editor_tok)
            .await;
    assert_eq!(s, StatusCode::OK, "{o}");
    assert_eq!(
        cell_at(&o["sheet"]["cells"], 1, 0),
        Some(&q["rows"][0][0]),
        "windows-1252, as previewed"
    );
}

#[tokio::test]
async fn commit_with_a_number_column_overridden_to_text() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (_, p) = t
        .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(p["columns"][1]["detected"], "number");
    let mut body = accept(&p, "Typed");
    body["columns"][1]["type"] = json!("text");
    let (s, r) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            &t.f.editor_tok,
            Some(body),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let (s, v) = t.add_tab(wb, &t.f.editor_tok, &r["tab"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, o) =
        t.f.open(wb, r["tab"]["key"].as_str().unwrap(), &t.f.editor_tok)
            .await;
    assert_eq!(s, StatusCode::OK, "{o}");
    assert_eq!(
        cell_at(&o["sheet"]["cells"], 2, 1),
        Some(&json!({ "t": "s", "v": "1" }))
    );
}

#[tokio::test]
async fn tab_name_defaults_to_imported_and_avoids_a_clash() {
    let t = setup().await;
    let wb = t.workbook().await;
    let commit = |name: &'static str| {
        let t = &t;
        async move {
            let (_, p) = t
                .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(2))
                .await;
            let (s, r) = t
                .json(
                    "POST",
                    &format!("/{wb}/imports/{}/commit", id_of(&p)),
                    &t.f.editor_tok,
                    Some(accept(&p, name)),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{r}");
            r
        }
    };
    let r = commit("  ").await;
    assert_eq!(r["tab"]["name"], "Imported");
    let (s, v) = t.add_tab(wb, &t.f.editor_tok, &r["tab"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let r2 = commit("").await;
    assert_eq!(r2["tab"]["name"], "Imported (2)");
    assert_ne!(r2["tab"]["key"], r["tab"]["key"]);
    let r3 = commit("imported").await;
    assert_eq!(
        r3["tab"]["name"], "imported (2)",
        "the clash check ignores case"
    );
}

#[tokio::test]
async fn a_parse_over_the_time_limit_is_503_and_leaves_no_temp_file() {
    let t = setup_with(|svc| {
        svc.parse_timeout = Duration::from_millis(200);
        svc.parse_delay = Some(Duration::from_secs(2));
    })
    .await;
    let wb = t.workbook().await;
    let (s, v) = t
        .upload_to(wb, &t.f.editor_tok, "r.csv", &csv_rows(3))
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["code"], "import_timeout");
    assert!(t.temp_files().is_empty(), "{:?}", t.temp_files());
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
}

/// Reading a file takes memory, so only a few are read at once; past a short wait the answer is
/// "try again", and the upload leaves nothing behind.
#[tokio::test]
async fn too_many_files_read_at_once_is_429_try_again() {
    let t = setup_with(|svc| svc.parse_delay = Some(Duration::from_secs(12))).await;
    let wb = t.workbook().await;
    let file = csv_rows(3);
    let one = |tok| t.upload_to(wb, tok, "r.csv", &file);
    let (a, b, c) = tokio::join!(
        one(&t.f.owner_tok),
        one(&t.f.editor_tok),
        one(&t.f.admin_tok)
    );
    let mut all = [a, b, c];
    all.sort_by_key(|(s, _)| s.as_u16());
    assert_eq!(all[0].0, StatusCode::CREATED, "{}", all[0].1);
    assert_eq!(all[1].0, StatusCode::CREATED, "{}", all[1].1);
    let (s, v) = &all[2];
    assert_eq!(*s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "too_many_imports");
    assert_eq!(
        v["error"],
        "Other files are being imported right now. Try again in a minute."
    );
    assert!(t.temp_files().is_empty(), "{:?}", t.temp_files());
    assert_eq!(t.uploads().await, 2);
}

/// One person's uploads take one place, so a colleague gets through while they keep uploading.
#[tokio::test]
async fn one_person_with_many_uploads_does_not_keep_others_out() {
    let turns = ReadTurns::new(2);
    let given = turns.clone();
    let t = setup_with(move |svc| {
        svc.read_turns = given;
        svc.read_wait = Duration::from_millis(1500);
        svc.parse_delay = Some(Duration::from_secs(3));
    })
    .await;
    let wb = t.workbook().await;
    let file = csv_rows(3);
    let flood = futures_util::future::join_all(
        (0..12).map(|_| t.upload_to(wb, &t.f.editor_tok, "r.csv", &file)),
    );
    let others = async {
        while turns.reading() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        t.upload_to(wb, &t.f.owner_tok, "r.csv", &file).await
    };
    let (flood, (s, v)) = tokio::join!(flood, others);
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let done = flood.iter().filter(|(s, _)| *s == StatusCode::CREATED);
    assert_eq!(done.count(), 1, "one at a time, the rest try again");
    for (s, v) in flood.iter().filter(|(s, _)| *s != StatusCode::CREATED) {
        assert_eq!(*s, StatusCode::TOO_MANY_REQUESTS, "{v}");
        assert_eq!(v["code"], "too_many_imports");
    }
    assert_eq!(turns.reading(), 0);
}

/// A client that goes away, waiting or reading, leaves no turn behind.
#[tokio::test]
async fn a_dropped_upload_gives_its_turn_back() {
    let turns = ReadTurns::new(1);
    let given = turns.clone();
    let t = setup_with(move |svc| {
        svc.read_turns = given;
        svc.parse_delay = Some(Duration::from_secs(1));
    })
    .await;
    let wb = t.workbook().await;
    let file = csv_rows(3);
    let gone = async {
        tokio::join!(
            t.upload_to(wb, &t.f.editor_tok, "r.csv", &file),
            t.upload_to(wb, &t.f.owner_tok, "r.csv", &file)
        )
    };
    let gone = tokio::time::timeout(Duration::from_millis(500), gone).await;
    assert!(gone.is_err(), "both were still going");
    assert_eq!(turns.reading(), 1, "the reading thread still runs");
    let (s, v) = t.upload_to(wb, &t.f.editor_tok, "r.csv", &file).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(turns.reading(), 0);
}

/// A preview and a commit wait for a turn too; refused, the upload is still there to try again.
#[tokio::test]
async fn a_refused_preview_or_commit_can_be_tried_again() {
    let turns = ReadTurns::new(1);
    let given = turns.clone();
    let t = setup_with(move |svc| {
        svc.read_turns = given;
        svc.read_wait = Duration::from_millis(100);
    })
    .await;
    let wb = t.workbook().await;
    let tok = &t.f.editor_tok;
    let (s, p) = t.upload_to(wb, tok, "r.csv", &csv_rows(3)).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let path = format!("/{wb}/imports/{}", id_of(&p));
    let someone = Reader {
        workspace: t.ws,
        user: Uuid::new_v4(),
    };
    let held = turns.take(someone, Duration::ZERO).await.expect("free");
    let (s, h, v) = t.send("GET", &path, tok, &[], Body::empty()).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(h["retry-after"], "30");
    let commit = format!("{path}/commit");
    let (s, v) = t.json("POST", &commit, tok, Some(accept(&p, "New"))).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "too_many_imports");
    assert!(t.temp_files().is_empty(), "{:?}", t.temp_files());
    drop(held);
    let (s, v) = t.json("POST", &commit, tok, Some(accept(&p, "New"))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(turns.reading(), 0, "every turn is given back");
}

/// A read past the time limit goes on until it notices, and still holds its memory: so does its
/// turn.
#[tokio::test]
async fn a_read_that_timed_out_keeps_its_turn_until_it_stops() {
    let turns = ReadTurns::new(1);
    let given = turns.clone();
    let t = setup_with(move |svc| {
        svc.read_turns = given;
        svc.read_wait = Duration::from_millis(100);
        svc.parse_timeout = Duration::from_millis(200);
        svc.parse_delay = Some(Duration::from_secs(2));
    })
    .await;
    let wb = t.workbook().await;
    let tok = &t.f.editor_tok;
    let (_, v) = t.upload_to(wb, tok, "r.csv", &csv_rows(3)).await;
    assert_eq!(v["code"], "import_timeout");
    let (_, v) = t.upload_to(wb, tok, "r.csv", &csv_rows(3)).await;
    assert_eq!(v["code"], "too_many_imports");
    assert_eq!(
        turns.reading(),
        1,
        "the timed-out read still holds its turn"
    );
    let stopped = async {
        while turns.reading() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let back = tokio::time::timeout(Duration::from_secs(10), stopped).await;
    assert!(back.is_ok(), "the turn comes back when the read stops");
}

#[tokio::test]
async fn sweeper_deletes_expired_uploads_objects_and_rows() {
    let t = setup_fresh().await;
    let wb = t.workbook().await;
    let (_, old) = t
        .upload_to(wb, &t.f.editor_tok, "a.csv", &csv_rows(2))
        .await;
    t.advance(chrono::Duration::minutes(30));
    let (_, fresh) = t
        .upload_to(wb, &t.f.editor_tok, "b.csv", &csv_rows(2))
        .await;
    t.advance(chrono::Duration::minutes(61));
    let n = sweep_expired(&t.f.db, &t.f.state.sheets.imports)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(t.uploads().await, 1);
    let keys = t.store.keys();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].ends_with(fresh["id"].as_str().unwrap()), "{keys:?}");
    assert!(!keys[0].ends_with(old["id"].as_str().unwrap()));
}

// ── QA follow-ups ───────────────────────────────────────────────────────────────────────────

/// A workspace editor (`ws_editor` on the workspace) who also holds `ws_editor` on workbook
/// `wb` itself; their user id and session token.
async fn editor_with_object_grant(t: &T, wb: Uuid) -> (Uuid, String) {
    let db = &t.f.db;
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(t.ws)
    .bind(uid)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, scope_id, object_type) \
         SELECT 'user', $2, r.id, 'object', $1, 'sheet' FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(wb)
    .bind(uid)
    .execute(&db.pool)
    .await
    .unwrap();
    let tok = egret_auth::session::SessionService::new(
        db.clone(),
        chrono::Duration::hours(1),
        chrono::Duration::minutes(5),
    )
    .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
    .await
    .unwrap()
    .token;
    (uid, tok)
}

#[tokio::test]
async fn commit_after_sheet_write_is_revoked_is_403_and_stores_nothing() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (uid, tok) = editor_with_object_grant(&t, wb).await;
    let (s, p) = t.upload_to(wb, &tok, "r.csv", &csv_rows(3)).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let before = t.contents(wb).await;

    // sheet:write is revoked in the workspace (editor -> viewer); the grant on the workbook
    // itself stays, so only the workspace-wide check can refuse the commit.
    sqlx::query(
        "UPDATE access_grants SET role_id = (SELECT id FROM roles \
                WHERE scope = 'workspace' AND name = 'ws_viewer') \
          WHERE principal_id = $1 AND scope_type = 'workspace'",
    )
    .bind(uid)
    .execute(&t.f.db.pool)
    .await
    .unwrap();
    let (s, v) = t
        .json(
            "POST",
            &format!("/{wb}/imports/{}/commit", id_of(&p)),
            &tok,
            Some(accept(&p, "x")),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(t.contents(wb).await, before, "nothing stored");
    assert_eq!(
        t.uploads().await,
        1,
        "the upload is left for its owner to drop"
    );
}

#[tokio::test]
async fn the_spool_never_holds_more_than_import_max_mb_and_reading_stops_at_the_cap() {
    let t = setup().await;
    let wb = t.workbook().await;
    let (s, v) = t
        .json(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "import_max_mb": 5 })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let mut six = csv_rows(3);
    six.resize(6 * MIB, b'x');
    let max_spool = Arc::new(Mutex::new(0u64));
    let pulled = Arc::new(Mutex::new(0usize));
    let (m, p, dir) = (max_spool.clone(), pulled.clone(), t.tmp.clone());
    let (s, v) = t
        .upload_watched(wb, &t.f.editor_tok, "six.csv", &six, move |sent| {
            *p.lock().unwrap() = sent;
            for e in std::fs::read_dir(&dir).unwrap() {
                // A spool removed between listing and stat is fine.
                if let Ok(md) = e.unwrap().metadata() {
                    let mut m = m.lock().unwrap();
                    *m = (*m).max(md.len());
                }
            }
        })
        .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{v}");
    assert_eq!(v["code"], "import_too_large");
    assert_eq!(v["error"], "This file is 6 MB; the limit is 5 MB.");
    let max_spool = *max_spool.lock().unwrap();
    assert!(max_spool > 0, "the spool was watched while it filled");
    assert!(
        max_spool <= 5 * MIB as u64,
        "the spool grew to {max_spool} bytes, past the 5 MB cap"
    );
    let pulled = *pulled.lock().unwrap();
    assert!(
        pulled <= 5 * MIB + 128 * 1024,
        "the server read {pulled} bytes of a 6 MB body after the cap was passed"
    );
    assert!(t.temp_files().is_empty(), "{:?}", t.temp_files());
    assert_eq!(t.uploads().await, 0);
    assert!(t.store.keys().is_empty());
}

#[tokio::test]
async fn a_save_between_commit_and_put_keeps_the_fresh_import_content() {
    let t = setup().await;
    let wb = t.workbook().await;
    let tab = t
        .import_tab(wb, &t.f.editor_tok, "a.csv", &csv_rows(4))
        .await;
    let content = tab["content"].as_str().unwrap().to_string();
    assert!(t.has_content(wb, &content).await);

    // Another editor saves first: the content is in no version yet, but it is fresh.
    t.resave(wb, &t.f.owner_tok).await;
    assert!(
        t.has_content(wb, &content).await,
        "a save pruned an import committed moments ago"
    );
    let (s, v) = t.add_tab(wb, &t.f.editor_tok, &tab).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, o) =
        t.f.open(wb, tab["key"].as_str().unwrap(), &t.f.editor_tok)
            .await;
    assert_eq!(s, StatusCode::OK, "{o}");
    assert_eq!(
        cell_at(&o["sheet"]["cells"], 1, 0),
        Some(&json!({ "t": "s", "v": "R0" }))
    );
}

#[tokio::test]
async fn an_import_left_uncommitted_for_over_10_minutes_is_pruned() {
    let t = setup().await;
    let wb = t.workbook().await;
    let tab = t
        .import_tab(wb, &t.f.editor_tok, "a.csv", &csv_rows(5))
        .await;
    let content = tab["content"].as_str().unwrap().to_string();
    t.age_content(wb, &content, 11).await;
    t.resave(wb, &t.f.owner_tok).await;
    assert!(
        !t.has_content(wb, &content).await,
        "an orphan older than 10 minutes stays"
    );
}

#[tokio::test]
async fn re_importing_content_an_old_orphan_already_has_makes_it_fresh_again() {
    let t = setup().await;
    let wb = t.workbook().await;
    let file = csv_rows(6);
    let first = t.import_tab(wb, &t.f.editor_tok, "a.csv", &file).await;
    let content = first["content"].as_str().unwrap().to_string();
    // The first import was never added and is 9 minutes old; the same file is imported
    // again now, so its content must count as fresh from now.
    t.age_content(wb, &content, 9).await;
    let again = t.import_tab(wb, &t.f.editor_tok, "a.csv", &file).await;
    assert_eq!(
        again["content"], first["content"],
        "same file, same content"
    );
    // Two minutes pass: 11 minutes after the first import, 2 after the second.
    sqlx::query(
        "UPDATE sheets.tab_contents SET pinned_until = pinned_until - interval '2 minutes' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&t.f.db.pool)
    .await
    .unwrap();
    t.resave(wb, &t.f.owner_tok).await;
    assert!(t.has_content(wb, &content).await);
}

// ── S5 B2: the edit lease on import commit (S5 spec §4.5, §9.1) ───────────────────────────────

const LEASE: &str = "x-egret-sheet-lease";

impl T {
    /// Commit `p` with extra headers.
    async fn commit_with(
        &self,
        wb: Uuid,
        tok: &str,
        p: &Value,
        headers: &[(&str, String)],
    ) -> (StatusCode, Value) {
        let body = serde_json::to_vec(&accept(p, "Imported")).unwrap();
        let mut h = vec![("content-type", "application/json".to_string())];
        h.extend(headers.iter().cloned());
        let (s, _, v) = self
            .send(
                "POST",
                &format!("/{wb}/imports/{}/commit", id_of(p)),
                tok,
                &h,
                Body::from(body),
            )
            .await;
        (s, v)
    }

    async fn upload_ok(&self, wb: Uuid, tok: &str) -> Value {
        let (s, p) = self.upload_to(wb, tok, "r.csv", &csv_rows(3)).await;
        assert_eq!(s, StatusCode::CREATED, "{p}");
        p
    }

    async fn take_lease(&self, wb: Uuid, tok: &str) -> Uuid {
        let (s, v) = self
            .json(
                "POST",
                &format!("/{wb}/edit/start"),
                tok,
                Some(json!({ "client": Uuid::new_v4() })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "start: {v}");
        Uuid::parse_str(v["lease_id"].as_str().unwrap()).unwrap()
    }

    async fn lease_left(&self, wb: Uuid) -> f64 {
        sqlx::query_scalar(
            "SELECT EXTRACT(EPOCH FROM (expires_at - clock_timestamp()))::float8 \
               FROM sheets.edit_leases WHERE workbook_id = $1",
        )
        .bind(wb)
        .fetch_one(&self.f.db.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn import_commit_follows_the_lease_table_and_a_refusal_stores_nothing() {
    let t = setup().await;
    let wb = t.workbook().await;
    let lease = t.take_lease(wb, &t.f.owner_tok).await;
    let p = t.upload_ok(wb, &t.f.editor_tok).await;
    let before = t.contents(wb).await;

    // Held by someone else, no header.
    let (s, v) = t.commit_with(wb, &t.f.editor_tok, &p, &[]).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_locked", "{v}");
    assert_eq!(v["details"]["state"]["status"], "held", "{v}");
    // A wrong id, and the holder's id sent by someone else.
    for sent in [Uuid::new_v4(), lease] {
        let (s, v) = t
            .commit_with(wb, &t.f.editor_tok, &p, &[(LEASE, sent.to_string())])
            .await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["code"], "edit_lost", "{v}");
        assert!(!v.to_string().contains(&lease.to_string()), "{v}");
    }
    // Malformed.
    let (s, v) = t
        .commit_with(wb, &t.f.editor_tok, &p, &[(LEASE, "nope".into())])
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["details"]["field"], "X-Egret-Sheet-Lease", "{v}");
    assert_eq!(
        t.contents(wb).await,
        before,
        "a refused commit stored content"
    );
    assert_eq!(t.uploads().await, 1, "the upload stays for a later try");

    // The holder commits with its lease: stored, and the lease renewed.
    sqlx::query(
        "UPDATE sheets.edit_leases SET expires_at = clock_timestamp() + interval '5 seconds' \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&t.f.db.pool)
    .await
    .unwrap();
    let mine = t.upload_ok(wb, &t.f.owner_tok).await;
    let (s, v) = t
        .commit_with(wb, &t.f.owner_tok, &mine, &[(LEASE, lease.to_string())])
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(t.contents(wb).await, before + 1);
    assert!(t.lease_left(wb).await > 50.0, "an accepted commit renews");
}

/// G3 B2: an import appended to a schema-2 document adds a sheet, keeps the table objects and
/// leaves the stored document schema 2 (the PUT validates it).
#[tokio::test]
async fn import_append_to_a_schema_2_document_adds_a_sheet() {
    let t = setup().await;
    let wb = t.workbook().await;
    let tok = &t.f.editor_tok;
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [
            { "type": "table", "id": "t1", "name": "Orders", "anchor": { "r": 0, "c": 0 },
              "size": { "rows": 15, "cols": 2 }, "source": t.f.table_source("orders") } ] } ] });
    sqlx::query(
        "UPDATE sheets.workbook_versions SET doc = $2 \
         WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
    )
    .bind(wb)
    .bind(&doc)
    .execute(&t.f.db.pool)
    .await
    .unwrap();
    let tab = t.import_tab(wb, tok, "a.csv", &csv_rows(2)).await;
    let (s, v) = t.add_tab(wb, tok, &tab).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _, w) = t
        .send("GET", &format!("/{wb}"), tok, &[], Body::empty())
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    assert_eq!(w["doc"]["schema"], 2, "{w}");
    assert_eq!(w["doc"]["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(w["doc"]["tabs"][0]["objects"][0]["id"], "t1");
}
