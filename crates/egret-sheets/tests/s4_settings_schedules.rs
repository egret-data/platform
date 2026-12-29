//! S4 B11 — `sheets.import_max_mb`, `export_max_rows` and `refresh_schedules` are stored and
//! validated (part a); `refresh_schedules = block` refuses new or changed schedules and pauses
//! none; the admin list `GET /schedules`; the S4 audit names (part b) (spec
//! 2026-12-23-r5-sheets-s4-design.md §4.2, §7.1, §7.5, plan §B11). Tighten-only: each upper bound
//! is the spec default. DB-gated on `egret_test`.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{fixture, fixture_with, Fixture};
use egret_automation::sheet_refresh::SheetRefreshScheduler;
use egret_core::Error;
use egret_sheets::settings::{self, RefreshSchedules, SheetsSettings};
use serde_json::{json, Value};
use uuid::Uuid;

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

// ── refresh_schedules = block on PUT /refresh ──────────────────────────────────────────────

fn daily(hour: u32) -> Value {
    json!({ "mode": "scheduled", "enabled": true, "schedule": {
        "cadence": "daily", "minute": 0, "hour": hour, "weekday": null,
        "timezone": "Asia/Ho_Chi_Minh" } })
}

/// A fixture whose schedules have real `automation.sheet_refreshes` rows, so `next_run_at` is
/// the scheduler's.
async fn sched_fixture() -> Fixture {
    fixture_with(|st| {
        let db = st.db.clone();
        st.sheets.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db)));
    })
    .await
}

async fn scheduled(f: &Fixture, hour: u32) -> Uuid {
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(wb, &f.owner_tok, daily(hour)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    wb
}

async fn block_schedules(f: &Fixture) {
    let (s, v) = f
        .call(
            "PUT",
            "/settings",
            &f.admin_tok,
            Some(json!({ "refresh_schedules": "block" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn blocked_schedules_refuse_a_new_or_changed_schedule_and_keep_existing_ones_running() {
    let f = sched_fixture().await;
    let existing = scheduled(&f, 8).await;
    block_schedules(&f).await;

    // A new schedule.
    let fresh = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(fresh, &f.owner_tok, daily(8)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "schedules_blocked", "{v}");
    assert_eq!(
        v["error"], "A workspace admin has turned off refresh schedules.",
        "{v}"
    );
    let (_, v) = f.get_refresh(fresh, &f.owner_tok).await;
    assert_eq!(v["mode"], "on_open", "nothing was stored: {v}");

    // A changed time on an existing schedule is a new schedule too.
    let (s, v) = f.put_refresh(existing, &f.owner_tok, daily(9)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "schedules_blocked", "{v}");

    // Pausing is allowed; the plan and spec §4.2 keep existing schedules running (none paused).
    let (_, v) = f.get_refresh(existing, &f.owner_tok).await;
    assert_eq!(v["enabled"], true, "block pauses none: {v}");
    assert_eq!(v["schedule"]["hour"], 8, "{v}");
    assert!(v["next_run_at"].is_string(), "still running: {v}");
    let mut pause = daily(8);
    pause["enabled"] = json!(false);
    let (s, v) = f.put_refresh(existing, &f.admin_tok, pause).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], false, "{v}");

    // Switching off a schedule is allowed too.
    let (s, v) = f
        .put_refresh(
            existing,
            &f.owner_tok,
            json!({ "mode": "on_open", "schedule": null, "enabled": true }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn allowed_schedules_accept_a_new_schedule() {
    let f = sched_fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, v) = f.put_refresh(wb, &f.owner_tok, daily(8)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

// ── GET /schedules ──────────────────────────────────────────────────────────────────────────

async fn list(f: &Fixture, tok: &str) -> (StatusCode, Value) {
    f.call("GET", "/schedules", tok, None).await
}

fn item(v: &Value, wb: Uuid) -> Option<&Value> {
    v["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|i| i["workbook_id"] == wb.to_string())
}

/// The list never carries why a tab failed (spec §4.5, `policy::without_reasons` at the list's
/// call site), even for an admin who may read it on the workbook itself: the reason is stored,
/// `GET /refresh` shows it to a writer, and `GET /schedules` keeps only the tab and its code.
#[tokio::test]
async fn the_schedules_list_keeps_a_failed_tabs_code_but_never_its_reason() {
    let f = sched_fixture().await;
    let wb = scheduled(&f, 8).await;
    *f.engine.fail_count.lock().unwrap() = Some(("orders".into(), Error::Forbidden));
    let (s, run) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{run}");
    assert_eq!(run["state"], json!("failed"), "{run}");

    // A caller who may see the reason gets it on the workbook's own policy.
    for tok in [&f.owner_tok, &f.admin_tok] {
        let (s, pol) = f.get_refresh(wb, tok).await;
        assert_eq!(s, StatusCode::OK, "{pol}");
        let tab = &pol["status"]["tabs"][0];
        assert_eq!(tab["code"], json!("source_forbidden"), "{pol}");
        assert!(
            !tab["message"].as_str().unwrap().is_empty(),
            "a writer sees why the tab failed: {tab}"
        );
    }

    // The list: same tab and code, no reason.
    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let it = item(&v, wb).expect("the scheduled workbook");
    let tab = &it["status"]["tabs"][0];
    assert_eq!(tab["key"], json!("t1"), "{it}");
    assert_eq!(tab["code"], json!("source_forbidden"), "{it}");
    assert_eq!(tab["message"], json!(""), "the list must not say why: {it}");
}

#[tokio::test]
async fn an_admin_lists_the_workspace_schedules_with_owner_cadence_next_run_and_status() {
    let f = sched_fixture().await;
    let wb = scheduled(&f, 8).await;
    let paused = scheduled(&f, 9).await;
    let mut pause = daily(9);
    pause["enabled"] = json!(false);
    let (s, v) = f.put_refresh(paused, &f.admin_tok, pause).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let manual = f.workbook(&[("t1", "orders")]).await;
    f.set_manual(manual).await;
    let plain = f.workbook(&[("t1", "orders")]).await;
    let owner_name = "Ana Owner";
    sqlx::query("UPDATE users SET name = $1 WHERE id = $2")
        .bind(owner_name)
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let wb_name: String = sqlx::query_scalar("SELECT name FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();

    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 2, "{v}");
    let it = item(&v, wb).expect("the scheduled workbook");
    assert_eq!(it["workbook_name"], wb_name, "{it}");
    assert_eq!(it["owner_id"], f.owner.to_string(), "{it}");
    assert_eq!(it["owner_name"], owner_name, "{it}");
    assert_eq!(it["schedule"]["cadence"], "daily", "{it}");
    assert_eq!(it["schedule"]["hour"], 8, "{it}");
    assert_eq!(it["schedule"]["timezone"], "Asia/Ho_Chi_Minh", "{it}");
    assert_eq!(it["enabled"], true, "{it}");
    assert!(it["next_run_at"].is_string(), "{it}");
    assert!(it.get("status").is_some(), "status is always present: {it}");
    // The workbook's last run, as `GET /refresh` reports it.
    let (_, pol) = f.get_refresh(wb, &f.owner_tok).await;
    assert_eq!(
        it["status"]["state"], pol["status"]["state"],
        "{it} vs {pol}"
    );

    let it = item(&v, paused).expect("a paused schedule is listed");
    assert_eq!(it["enabled"], false, "{it}");
    assert!(it["next_run_at"].is_null(), "{it}");
    assert!(
        item(&v, manual).is_none() && item(&v, plain).is_none(),
        "{v}"
    );
}

#[tokio::test]
async fn an_owner_without_a_display_name_is_listed_by_email() {
    let f = sched_fixture().await;
    let wb = scheduled(&f, 8).await;
    let email: String =
        sqlx::query_scalar("UPDATE users SET name = '' WHERE id = $1 RETURNING email::text")
            .bind(f.owner)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(item(&v, wb).expect("listed")["owner_name"], email, "{v}");
}

#[tokio::test]
async fn a_deleted_owner_is_listed_as_former_member() {
    let f = sched_fixture().await;
    let wb = scheduled(&f, 8).await;
    let gone = Uuid::new_v4();
    sqlx::query("UPDATE sheets.workbooks SET created_by = $1 WHERE id = $2")
        .bind(gone)
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let it = item(&v, wb).expect("listed");
    assert_eq!(it["owner_id"], gone.to_string(), "{it}");
    assert_eq!(it["owner_name"], "Former member", "{it}");
}

#[tokio::test]
async fn a_trashed_workbook_is_not_listed() {
    let f = sched_fixture().await;
    let wb = scheduled(&f, 8).await;
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(item(&v, wb).is_none(), "{v}");
}

#[tokio::test]
async fn only_a_workspace_admin_lists_schedules() {
    let f = sched_fixture().await;
    scheduled(&f, 8).await;
    for tok in [&f.owner_tok, &f.editor_tok, &f.viewer_tok] {
        let (s, v) = list(&f, tok).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    }
}

#[tokio::test]
async fn another_workspaces_schedules_are_never_listed() {
    let f = sched_fixture().await;
    let other = sched_fixture().await;
    let mine = scheduled(&f, 8).await;
    let theirs = scheduled(&other, 8).await;
    let (s, v) = list(&f, &f.admin_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(item(&v, mine).is_some(), "{v}");
    assert!(item(&v, theirs).is_none(), "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
    // The other workspace's admin, on this workspace's path: not a member here.
    let (s, _) = list(&f, &other.admin_tok).await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
}

// ── audit names ─────────────────────────────────────────────────────────────────────────────

#[test]
fn s4_audit_actions_are_the_spec_names() {
    use egret_sheets::audit;
    assert_eq!(audit::REFRESH_SETTINGS, "sheet.refresh_settings");
    assert_eq!(audit::REFRESH_NOTIFY_FAILED, "sheet.refresh_notify_failed");
    assert_eq!(audit::EXPORT, "sheet.export");
    assert_eq!(audit::IMPORT, "sheet.import");
}

/// Every S4 emit site uses the constants: no action string literal outside `audit.rs`.
#[test]
fn s4_audit_names_are_written_only_in_audit_rs() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut hits = Vec::new();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "rs") || p.ends_with("src/audit.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for name in [
                "\"sheet.refresh_settings\"",
                "\"sheet.refresh_notify_failed\"",
                "\"sheet.export\"",
                "\"sheet.import\"",
            ] {
                if text.contains(name) {
                    hits.push(format!("{} has {name}", p.display()));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{hits:#?}");
}
