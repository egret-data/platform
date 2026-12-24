//! S4 B11 (part a) — `sheets.import_max_mb`, `export_max_rows` and `refresh_schedules` are stored
//! and validated (spec 2026-12-23-r5-sheets-s4-design.md §7.5, plan §B11). Tighten-only: each
//! upper bound is the spec default. DB-gated on `egret_test`.

mod common;

use axum::http::StatusCode;
use common::fixture;
use egret_sheets::settings::{self, RefreshSchedules, SheetsSettings};
use serde_json::json;

// ── validate / from_stored ──────────────────────────────────────────────────────────────────

#[test]
fn s4_defaults_are_the_spec_values() {
    let s = SheetsSettings::default();
    assert_eq!(s.import_max_mb, 100);
    assert_eq!(s.export_max_rows, 1_000_000);
    assert_eq!(s.refresh_schedules, RefreshSchedules::Allow);
    assert!(s.schedules_allowed());
}

#[test]
fn s4_bounds_are_tighten_only() {
    for (key, ok) in [
        ("import_max_mb", json!(1)),
        ("import_max_mb", json!(100)),
        ("export_max_rows", json!(1)),
        ("export_max_rows", json!(1_000_000)),
        ("refresh_schedules", json!("allow")),
        ("refresh_schedules", json!("block")),
    ] {
        assert_eq!(settings::validate(key, &ok).unwrap(), ok, "{key}={ok}");
    }
    for (key, bad) in [
        ("import_max_mb", json!(0)),
        ("import_max_mb", json!(101)),
        ("export_max_rows", json!(0)),
        ("export_max_rows", json!(1_000_001)),
        ("export_max_rows", json!(-1)),
        ("export_max_rows", json!("1000")),
        ("export_max_rows", json!(1.5)),
        ("refresh_schedules", json!("maybe")),
        ("refresh_schedules", json!("Block")),
        ("refresh_schedules", json!(true)),
    ] {
        let e = settings::validate(key, &bad).expect_err("out of range");
        assert_eq!(e.field, key, "{key}={bad}");
    }
}

#[test]
fn stored_s4_values_apply_and_a_hand_written_wider_value_is_ignored() {
    let s = SheetsSettings::from_stored(Some(&json!({
        "import_max_mb": 7, "export_max_rows": 250, "refresh_schedules": "block"
    })));
    assert_eq!(
        (s.import_max_mb, s.export_max_rows, s.refresh_schedules),
        (7, 250, RefreshSchedules::Block)
    );
    assert!(!s.schedules_allowed());
    let s = SheetsSettings::from_stored(Some(&json!({
        "import_max_mb": 500, "export_max_rows": 5_000_000, "refresh_schedules": "maybe"
    })));
    assert_eq!(
        (s.import_max_mb, s.export_max_rows, s.refresh_schedules),
        (100, 1_000_000, RefreshSchedules::Allow),
        "an unvalidatable stored value cannot widen a limit"
    );
}

#[test]
fn a_pre_s4_settings_object_still_parses_with_s4_defaults() {
    let s = SheetsSettings::from_stored(Some(&json!({
        "max_tabs": 5, "window_max_rows": 200, "copy_max_cells": 1_000, "max_cells": 10,
        "max_calc_columns": 3, "max_sheet_rows": 50, "viz_max_rows": 100,
        "paste_from_data": "block"
    })));
    assert_eq!(s.max_tabs, 5);
    assert_eq!(s.viz_max_rows, 100);
    assert_eq!(s.import_max_mb, 100);
    assert_eq!(s.export_max_rows, 1_000_000);
    assert_eq!(s.refresh_schedules, RefreshSchedules::Allow);
}

// ── GET / PUT /settings ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn put_then_get_round_trips_the_s4_settings_and_audits_them() {
    let f = fixture().await;
    f.drain_audit().await;
    let (s, v) = f
        .call(
            "PUT",
            "/settings",
            &f.admin_tok,
            Some(json!({ "import_max_mb": 25, "export_max_rows": 1_000,
                         "refresh_schedules": "block" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["import_max_mb"], 25, "{v}");
    assert_eq!(v["export_max_rows"], 1_000, "{v}");
    assert_eq!(v["refresh_schedules"], "block", "{v}");

    let (s, v) = f.call("GET", "/settings", &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (
            &v["import_max_mb"],
            &v["export_max_rows"],
            &v["refresh_schedules"]
        ),
        (&json!(25), &json!(1_000), &json!("block")),
        "{v}"
    );
    assert_eq!(v["max_tabs"], 20, "an untouched key keeps its default: {v}");

    let evs = f.drain_audit().await;
    let detail = evs
        .iter()
        .find_map(|e| match e {
            egret_audit::AuditEvent::Mutation { action, detail, .. }
                if action == "sheet.settings_update" =>
            {
                Some(detail.clone())
            }
            _ => None,
        })
        .expect("sheet.settings_update");
    assert_eq!(detail["before"]["export_max_rows"], 1_000_000, "{detail}");
    assert_eq!(detail["after"]["export_max_rows"], 1_000, "{detail}");
    assert_eq!(detail["before"]["refresh_schedules"], "allow", "{detail}");
    assert_eq!(detail["after"]["refresh_schedules"], "block", "{detail}");
}

#[tokio::test]
async fn out_of_range_s4_values_are_400_and_change_nothing() {
    let f = fixture().await;
    for (key, bad) in [
        ("import_max_mb", json!(101)),
        ("export_max_rows", json!(0)),
        ("export_max_rows", json!(1_000_001)),
        ("refresh_schedules", json!("maybe")),
    ] {
        let (s, v) = f
            .call(
                "PUT",
                "/settings",
                &f.admin_tok,
                // A valid key alongside: one invalid field refuses the whole request.
                Some(json!({ "copy_max_cells": 7, key: bad })),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{key}={bad}: {v}");
        assert_eq!(v["details"]["field"], key, "{v}");
    }
    let (s, v) = f.call("GET", "/settings", &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["copy_max_cells"], 100_000, "{v}");
    assert_eq!(v["import_max_mb"], 100, "{v}");
    assert_eq!(v["export_max_rows"], 1_000_000, "{v}");
    assert_eq!(v["refresh_schedules"], "allow", "{v}");
}

#[tokio::test]
async fn only_a_workspace_admin_changes_the_s4_settings() {
    let f = fixture().await;
    for tok in [&f.owner_tok, &f.editor_tok, &f.viewer_tok] {
        let (s, v) = f
            .call(
                "PUT",
                "/settings",
                tok,
                Some(json!({ "export_max_rows": 10 })),
            )
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    }
    let (_, v) = f.call("GET", "/settings", &f.viewer_tok, None).await;
    assert_eq!(v["export_max_rows"], 1_000_000, "{v}");
}
