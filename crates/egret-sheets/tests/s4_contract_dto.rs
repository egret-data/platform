//! S4 B1 edge cases for the frozen wire types (spec 2026-12-23-r5-sheets-s4-design.md §7.2).
//! Every literal is hand-written JSON, never produced from the structs, so a renamed field or
//! tag fails here rather than round-tripping silently.

use chrono::{TimeZone, Utc};
use egret_sheets::doc;
use egret_sheets::{
    Cadence, ColumnMeta, ExportFormat, ExportJob, ExportRequest, ExportScope, ExportState,
    ExportWarningCode, ImportColumnType, ImportCommit, ImportDecimalSep, ImportWarningCode,
    OpenTabResponse, RefreshMode, RefreshPolicyUpdate, RefreshSchedule, RefreshStatus, StaleKind,
    StaleRef, TabKind, TabWarning, TabWarningCode, Weekday,
};
use egret_sheets::{RefreshSchedulesMode, SheetsSettingsResponse, SheetsSettingsUpdate};
use serde_json::{json, Value};

/// An S3 document: a data tab, a sheet tab, a pivot and a chart. S4 adds no doc field (the
/// refresh policy lives in `sheets.refresh_policies`), so it must come back byte-identical.
const S3_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[{"column":"region","op":"eq","values":["North"]}]},{"key":"t2","name":"Plan","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]},{"key":"t3","name":"By region","kind":"pivot","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[],"viz":{"source":{"tab":"t1"},"viz_type":"pivot_table","params":{"version":2,"spec":{"metrics":["sum:revenue"],"dimensions":["region"],"columns":[],"filters":[],"orderby":[],"row_limit":10000,"rollup_groups":[["region"],[]],"temporal_units":{}},"settings":{"pivot.rows":["region"],"pivot.cols":[],"pivot.metrics":["sum:revenue"]}},"filters":[]}},{"key":"t4","name":"Chart","kind":"chart","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[],"viz":{"source":{"pivot":"t3"},"viz_type":"bar","params":{"version":2,"spec":{"metrics":["sum:revenue"],"dimensions":["region"],"columns":[],"filters":[],"orderby":[],"row_limit":10000,"rollup_groups":[["region"],[]],"temporal_units":{}},"settings":{"pivot.rows":["region"],"pivot.cols":[],"pivot.metrics":["sum:revenue"]}},"filters":[]}}],"active_tab":"t1"}"#;

#[test]
fn an_s3_doc_re_serialises_byte_identical() {
    let parsed = doc::parse(serde_json::from_str(S3_DOC).unwrap()).expect("S3 doc parses");
    assert_eq!(serde_json::to_string(&parsed).unwrap(), S3_DOC);
}

#[test]
fn weekly_schedule_with_a_null_weekday_parses_and_round_trips_exactly() {
    // Whether weekly needs a weekday is B3's validation; the wire type accepts it.
    let literal =
        r#"{"cadence":"weekly","minute":0,"hour":8,"weekday":null,"timezone":"Asia/Bangkok"}"#;
    let parsed: RefreshSchedule = serde_json::from_str(literal).expect("serde ok");
    assert_eq!(parsed.cadence, Cadence::Weekly);
    assert_eq!(parsed.weekday, None);
    assert_eq!(serde_json::to_string(&parsed).unwrap(), literal);
}

#[test]
fn every_weekday_and_cadence_spelling_round_trips() {
    for (text, day) in [
        ("mon", Weekday::Mon),
        ("tue", Weekday::Tue),
        ("wed", Weekday::Wed),
        ("thu", Weekday::Thu),
        ("fri", Weekday::Fri),
        ("sat", Weekday::Sat),
        ("sun", Weekday::Sun),
    ] {
        assert_eq!(serde_json::from_value::<Weekday>(json!(text)).unwrap(), day);
        assert_eq!(serde_json::to_value(day).unwrap(), json!(text));
    }
    for (text, cadence) in [
        ("hourly", Cadence::Hourly),
        ("daily", Cadence::Daily),
        ("weekly", Cadence::Weekly),
    ] {
        assert_eq!(serde_json::to_value(cadence).unwrap(), json!(text));
    }
    assert!(serde_json::from_value::<Weekday>(json!("monday")).is_err());
}

#[test]
fn refresh_mode_spellings_and_default() {
    for (text, mode) in [
        ("on_open", RefreshMode::OnOpen),
        ("scheduled", RefreshMode::Scheduled),
        ("manual", RefreshMode::Manual),
    ] {
        assert_eq!(
            serde_json::from_value::<RefreshMode>(json!(text)).unwrap(),
            mode
        );
        assert_eq!(serde_json::to_value(mode).unwrap(), json!(text));
    }
    assert_eq!(RefreshMode::default(), RefreshMode::OnOpen);
}

#[test]
fn refresh_policy_update_parses_a_hand_written_literal() {
    let update: RefreshPolicyUpdate = serde_json::from_value(json!({
        "mode": "scheduled",
        "schedule": { "cadence": "daily", "minute": 30, "hour": 7, "weekday": null,
                      "timezone": "Asia/Ho_Chi_Minh" },
        "enabled": true
    }))
    .unwrap();
    assert_eq!(update.mode, RefreshMode::Scheduled);
    assert_eq!(update.schedule.as_ref().unwrap().hour, Some(7));
    assert!(update.enabled);
}

#[test]
fn refresh_status_spells_state_and_via() {
    let status: RefreshStatus = serde_json::from_value(json!({
        "state": "failed", "at": "2026-12-23T01:00:00Z", "via": "run_now",
        "tabs": [ { "key": "t1", "code": "source_missing", "message": "sales.orders no longer exists" } ]
    }))
    .unwrap();
    let back = serde_json::to_value(&status).unwrap();
    assert_eq!(back["state"], "failed");
    assert_eq!(back["via"], "run_now");
    assert_eq!(back["tabs"][0]["code"], "source_missing");
}

fn open_response() -> OpenTabResponse {
    OpenTabResponse {
        kind: TabKind::Data,
        session: None,
        columns: Vec::<ColumnMeta>::new(),
        data_as_of: Utc.with_ymd_and_hms(2026, 12, 23, 1, 0, 0).unwrap(),
        pinned: false,
        sheet: None,
        viz_source: None,
        stale: Vec::new(),
        warnings: Vec::new(),
        refresh_mode: RefreshMode::OnOpen,
        point_at: None,
        objects: Vec::new(),
        pivots_pending: false,
    }
}

#[test]
fn open_tab_response_without_stale_refs_serialises_an_empty_list_and_null_point() {
    let v = serde_json::to_value(open_response()).unwrap();
    assert_eq!(v["stale"], json!([]), "{v}");
    assert_eq!(v["warnings"], json!([]), "{v}");
    assert_eq!(v["refresh_mode"], "on_open", "{v}");
    let obj = v.as_object().unwrap();
    assert!(obj.contains_key("point_at"), "point_at always sent: {v}");
    assert_eq!(v["point_at"], Value::Null);
}

#[test]
fn open_tab_response_carries_stale_refs_and_warnings() {
    let mut open = open_response();
    open.stale.push(StaleRef {
        kind: StaleKind::PivotField,
        tab: "t3".into(),
        column: "region".into(),
        label: "Region".into(),
        index: None,
    });
    open.warnings.push(TabWarning {
        code: TabWarningCode::PointExpired,
        message: "Data from 08:00, 22 Dec is no longer kept. Showing the latest data.".into(),
    });
    let v = serde_json::to_value(&open).unwrap();
    assert_eq!(
        v["stale"][0],
        json!({ "kind": "pivot_field", "tab": "t3", "column": "region", "label": "Region", "index": null })
    );
    assert_eq!(v["warnings"][0]["code"], "point_expired");
    let back: OpenTabResponse = serde_json::from_value(v).unwrap();
    assert_eq!(back, open);
}

#[test]
fn export_job_with_no_error_serialises_null() {
    let job = ExportJob {
        id: uuid::Uuid::nil(),
        state: ExportState::Queued,
        format: ExportFormat::Xlsx,
        rows_written: 0,
        truncated: false,
        file_name: "Sales - Orders.xlsx".into(),
        bytes: None,
        error: None,
        warnings: Vec::new(),
        created_at: Utc.with_ymd_and_hms(2026, 12, 23, 1, 0, 0).unwrap(),
        expires_at: Utc.with_ymd_and_hms(2026, 12, 23, 2, 0, 0).unwrap(),
    };
    let v = serde_json::to_value(&job).unwrap();
    let obj = v.as_object().unwrap();
    assert!(obj.contains_key("error") && v["error"].is_null(), "{v}");
    assert!(obj.contains_key("bytes") && v["bytes"].is_null(), "{v}");
    assert_eq!(v["state"], "queued");
    assert_eq!(v["format"], "xlsx");
}

#[test]
fn export_request_selection_and_session_may_be_left_out() {
    let req: ExportRequest =
        serde_json::from_value(json!({ "format": "csv", "scope": "tab" })).unwrap();
    assert_eq!(req.format, ExportFormat::Csv);
    assert_eq!(req.scope, ExportScope::Tab);
    assert!(req.selection.is_none() && req.session.is_none());
    let sel: ExportRequest = serde_json::from_value(json!({
        "format": "xlsx", "scope": "selection",
        "selection": { "r0": 0, "c0": 0, "r1": 9, "c1": 2 }, "session": "s1"
    }))
    .unwrap();
    assert_eq!(sel.selection.unwrap().r1, 9);
}

#[test]
fn import_commit_parses_type_and_decimal_separator() {
    let commit: ImportCommit = serde_json::from_value(json!({
        "sheet": null, "header": true,
        "columns": [ { "index": 0, "type": "text", "name": "Code" },
                     { "index": 1, "type": "percent", "name": "Share" } ],
        "date_order": "dmy", "decimal_sep": ",", "tab_name": "Imported"
    }))
    .unwrap();
    assert_eq!(commit.columns[1].ty, ImportColumnType::Percent);
    assert_eq!(commit.decimal_sep, ImportDecimalSep::Comma);
    let back = serde_json::to_value(&commit).unwrap();
    assert_eq!(back["decimal_sep"], ",");
    assert_eq!(back["date_order"], "dmy");
    assert_eq!(back["columns"][0]["type"], "text");
}

/// A settings body written before S4 (no `import_max_mb`, `export_max_rows`,
/// `refresh_schedules`) still parses, with the spec defaults (§7.5).
#[test]
fn pre_s4_settings_json_parses_with_the_s4_defaults() {
    let old = json!({
        "max_tabs": 20, "window_max_rows": 500, "copy_max_cells": 100000,
        "max_cells": 200000, "max_calc_columns": 50, "max_sheet_rows": 100000,
        "viz_max_rows": 10000, "paste_from_data": "allow"
    });
    let s: SheetsSettingsResponse = serde_json::from_value(old).expect("pre-S4 settings parse");
    assert_eq!(s.import_max_mb, 100);
    assert_eq!(s.export_max_rows, 1_000_000);
    assert_eq!(s.refresh_schedules, RefreshSchedulesMode::Allow);
}

#[test]
fn s4_settings_spell_and_round_trip() {
    let text = r#"{"max_tabs":20,"window_max_rows":500,"copy_max_cells":100000,"max_cells":200000,"max_calc_columns":50,"max_sheet_rows":100000,"viz_max_rows":10000,"paste_from_data":"allow","import_max_mb":25,"export_max_rows":1000,"refresh_schedules":"block"}"#;
    let s: SheetsSettingsResponse = serde_json::from_str(text).unwrap();
    assert_eq!(s.refresh_schedules, RefreshSchedulesMode::Block);
    assert_eq!(serde_json::to_string(&s).unwrap(), text);
    let u: SheetsSettingsUpdate =
        serde_json::from_value(json!({ "refresh_schedules": "block", "import_max_mb": 5 }))
            .unwrap();
    assert_eq!(u.refresh_schedules, Some(RefreshSchedulesMode::Block));
    assert_eq!(u.import_max_mb, Some(5));
    assert_eq!(u.export_max_rows, None);
    assert_eq!(
        serde_json::to_value(SheetsSettingsUpdate::default()).unwrap(),
        json!({})
    );
}

/// G7b: a client that does not know `keep_formats` keeps the formats; new notices are absent
/// from the JSON until there is one.
#[test]
fn keep_formats_defaults_to_true_and_empty_notices_are_absent() {
    let mut body = json!({
        "sheet": null, "header": false, "columns": [], "date_order": "dmy",
        "decimal_sep": ".", "tab_name": "x"
    });
    let c: ImportCommit = serde_json::from_value(body.clone()).unwrap();
    assert!(c.keep_formats);
    body["keep_formats"] = json!(false);
    let c: ImportCommit = serde_json::from_value(body).unwrap();
    assert!(!c.keep_formats);
    for (code, text) in [
        (ImportWarningCode::FormatsChanged, "formats_changed"),
        (ImportWarningCode::FormatsDropped, "formats_dropped"),
        (ImportWarningCode::MergesDropped, "merges_dropped"),
        (ImportWarningCode::RulesDropped, "rules_dropped"),
        (ImportWarningCode::StylesUnreadable, "styles_unreadable"),
    ] {
        assert_eq!(serde_json::to_value(code).unwrap(), text);
    }
    for (code, text) in [
        (ExportWarningCode::TextTruncated, "text_truncated"),
        (ExportWarningCode::NotANumber, "not_a_number"),
        (ExportWarningCode::MergesNotExported, "merges_not_exported"),
        (ExportWarningCode::FormatsNotInCsv, "formats_not_in_csv"),
    ] {
        assert_eq!(serde_json::to_value(code).unwrap(), text);
    }
}
