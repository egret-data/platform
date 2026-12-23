//! S4 B9 exit test (plan §B9, exit 2): each viewer's export holds only that viewer's rows and
//! masked values, in CSV and XLSX; one audit row per export with the row count and no values;
//! the workspace row cap stops an export with `truncated: true`.
//! DB-gated on `egret_test`; a real `CedarPdp`, a fake streaming engine, an in-memory store.

mod export_common;

use axum::http::StatusCode;
use export_common::*;
use serde_json::{json, Value};

fn rows_a() -> Vec<Vec<Value>> {
    (1..=3)
        .map(|i| vec![json!(i), json!("EU"), json!(format!("a-secret-{i}"))])
        .collect()
}

fn rows_b() -> Vec<Vec<Value>> {
    vec![
        vec![json!(10), json!("US"), json!("***")],
        vec![json!(11), json!("US"), json!("***")],
    ]
}

#[tokio::test]
async fn each_viewer_exports_only_their_rows_and_masks_in_csv_and_xlsx() {
    let f = fixture().await;
    f.engine.set_rows(f.a, rows_a());
    f.engine.set_rows(f.b, rows_b());
    let wb = f.workbook("Sales", vec![f.data_tab("t1", "Orders")]).await;
    for (who, tok, rows) in [(f.a, &f.a_tok, rows_a()), (f.b, &f.b_tok, rows_b())] {
        let csv = f
            .start_ok(wb, "t1", tok, json!({ "format": "csv", "scope": "tab" }))
            .await;
        let done = f.wait(wb, csv, tok).await;
        assert_eq!(done["state"], "done", "{done}");
        assert_eq!(done["rows_written"], rows.len());
        assert_eq!(done["truncated"], false);
        assert_eq!(done["file_name"], "Sales - Orders.csv");
        let file = f.file(wb, csv, tok).await;
        assert_eq!(file.status, StatusCode::OK);
        assert_eq!(file.headers["content-type"], "text/csv; charset=utf-8");
        let cd = file.headers["content-disposition"].to_str().unwrap();
        assert!(
            cd.starts_with("attachment; filename=\"Sales - Orders.csv\""),
            "{cd}"
        );
        let lines = csv_lines(&file.bytes);
        assert_eq!(lines[0], "id,region,Secret");
        let want: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{},{},{}",
                    r[0],
                    r[1].as_str().unwrap(),
                    r[2].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(&lines[1..], want.as_slice());

        let xlsx = f
            .start_ok(wb, "t1", tok, json!({ "format": "xlsx", "scope": "tab" }))
            .await;
        assert_eq!(f.wait(wb, xlsx, tok).await["state"], "done");
        let file = f.file(wb, xlsx, tok).await;
        assert_eq!(file.status, StatusCode::OK);
        assert_eq!(
            file.headers["content-type"],
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        let sheet = xlsx_rows(&file.bytes);
        assert_eq!(sheet[0], ["id", "region", "Secret"]);
        assert_eq!(sheet.len(), rows.len() + 1);
        for (got, want) in sheet[1..].iter().zip(&rows) {
            assert_eq!(got[0], want[0].to_string());
            assert_eq!(got[2], want[2].as_str().unwrap());
        }
        // Every read ran as the exporting viewer.
        assert!(f
            .engine
            .calls()
            .iter()
            .all(|c| c.viewer == f.a || c.viewer == f.b));
        assert!(f.engine.calls().iter().any(|c| c.viewer == who));
    }
    // A's values never reached B's files and the reverse: checked above line by line.
    let audited = f.exports_audited().await;
    assert_eq!(audited.len(), 4, "{audited:?}");
    let counts: Vec<u64> = audited
        .iter()
        .map(|d| d["rows"].as_u64().unwrap())
        .collect();
    assert_eq!(counts, [3, 3, 2, 2]);
    for d in &audited {
        assert_eq!(d["kind"], "data");
        assert_eq!(d["scope"], "tab");
        assert_eq!(d["tab"], "t1");
        assert_eq!(d["columns"], 3);
        assert_eq!(d["truncated"], false);
        let text = d.to_string();
        for v in ["a-secret", "EU", "US", "***", "Sales - Orders"] {
            assert!(!text.contains(v), "audit holds a value: {text}");
        }
    }
}

#[tokio::test]
async fn the_workspace_row_cap_truncates_the_export() {
    let f = fixture().await;
    let many: Vec<Vec<Value>> = (0..1500)
        .map(|i| vec![json!(i), json!("EU"), json!("x")])
        .collect();
    f.engine.set_rows(f.a, many);
    f.set_export_max_rows(1000).await;
    let wb = f.workbook("Big", vec![f.data_tab("t1", "Orders")]).await;
    for format in ["csv", "xlsx"] {
        let job = f
            .start_ok(
                wb,
                "t1",
                &f.a_tok,
                json!({ "format": format, "scope": "tab" }),
            )
            .await;
        let done = f.wait(wb, job, &f.a_tok).await;
        assert_eq!(done["state"], "done", "{done}");
        assert_eq!(done["rows_written"], 1000);
        assert_eq!(done["truncated"], true);
        let file = f.file(wb, job, &f.a_tok).await;
        let n = if format == "csv" {
            csv_lines(&file.bytes).len()
        } else {
            xlsx_rows(&file.bytes).len()
        };
        assert_eq!(n, 1001, "{format}: header + 1000 rows");
    }
    // One row past the cap is asked for, so a full result is told from a cut one.
    assert!(f.engine.calls().iter().all(|c| c.max_rows == 1001));
    let audited = f.exports_audited().await;
    assert_eq!(audited.len(), 2);
    assert!(audited
        .iter()
        .all(|d| d["rows"] == 1000 && d["truncated"] == true));
    assert_eq!(
        egret_sheets::export::run::truncation_message(1000),
        "Only the first 1,000 rows were exported (workspace limit)"
    );
}

#[tokio::test]
async fn a_result_exactly_at_the_cap_is_not_truncated() {
    let f = fixture().await;
    let rows: Vec<Vec<Value>> = (0..1000)
        .map(|i| vec![json!(i), json!("EU"), json!("x")])
        .collect();
    f.engine.set_rows(f.a, rows);
    f.set_export_max_rows(1000).await;
    let wb = f.workbook("Exact", vec![f.data_tab("t1", "Orders")]).await;
    let job = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, job, &f.a_tok).await;
    assert_eq!(done["rows_written"], 1000);
    assert_eq!(done["truncated"], false);
}

#[tokio::test]
async fn zero_rows_give_a_header_only_file_and_an_audit_of_zero() {
    let f = fixture().await;
    f.engine.set_rows(f.a, Vec::new());
    let wb = f.workbook("Empty", vec![f.data_tab("t1", "Orders")]).await;
    let job = f
        .start_ok(
            wb,
            "t1",
            &f.a_tok,
            json!({ "format": "csv", "scope": "tab" }),
        )
        .await;
    let done = f.wait(wb, job, &f.a_tok).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["rows_written"], 0);
    let file = f.file(wb, job, &f.a_tok).await;
    assert_eq!(csv_lines(&file.bytes), ["id,region,Secret"]);
    let audited = f.exports_audited().await;
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0]["rows"], 0);
}
