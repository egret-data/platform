//! Co-editing T10 — presence (plan 2026-12-28-r5-sheets-coedit-plan.md, "T10"): where the others
//! are. Kept for a moment in memory, never stored, and never naming a cell of a table or a pivot.

mod ce_live;
mod common;
mod g4_common;
mod s5_common;

use std::time::Duration;

use ce_live::*;
use common::{fixture_with, Fixture};
use egret_sheets::collab::hub::{LiveHub, StreamTimes};
use g4_common::{pivot, table, T};
use s5_common::*;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const QUIET: Duration = Duration::from_millis(600);

async fn bench_with(times: StreamTimes, ttl: Option<Duration>) -> (Fixture, Uuid) {
    let f = fixture_with(|st| {
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
        let mut hub = LiveHub::new(st.db.clone(), 1000, CancellationToken::new()).with_times(times);
        if let Some(ttl) = ttl {
            hub = hub.with_presence_ttl(ttl);
        }
        st.hub = hub;
    })
    .await;
    together(&f, "on").await;
    let wb = sheet_workbook(&f).await;
    (f, wb)
}

async fn bench() -> (Fixture, Uuid) {
    bench_with(StreamTimes::default(), None).await
}

fn presences(frames: &[Frame]) -> Vec<Value> {
    let p = frames.iter().filter(|f| f.event == "presence");
    p.map(|f| f.data.clone()).collect()
}

async fn heard(sse: &mut Sse) -> Value {
    sse.until("presence").await.0.data
}

#[tokio::test]
async fn the_others_are_told_where_one_is() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
    let (s, v) = say(&f, wb, &f.owner_tok, at(one, "s1", range(1, 1, 2, 2))).await;
    assert_eq!(s, 204, "{v}");
    let first = heard(&mut sse).await;
    assert_eq!(first["client"], json!(one));
    assert_eq!(first["user"]["id"], json!(f.owner));
    assert_eq!(first["tab"], "s1");
    assert_eq!(first["sel"], range(1, 1, 2, 2));
    assert_eq!(first["object"], Value::Null);
    assert_eq!(first["editing"], false);
    assert_eq!(first["left"], false);
    assert!(first["color"].as_u64().unwrap() < 8);
    // The same person in a second tab: a second entry of the same colour.
    let mut body = at(two, "s1", range(5, 5, 5, 5));
    body["editing"] = json!(true);
    assert_eq!(say(&f, wb, &f.owner_tok, body).await.0, 204);
    let second = heard(&mut sse).await;
    assert_eq!(second["client"], json!(two));
    assert_eq!(second["color"], first["color"]);
    assert_eq!(second["editing"], true);
    // Who opens later is told who is there.
    let (mut late, _) = open(&f, wb, &f.editor_tok, Uuid::new_v4(), "").await;
    let mut there: Vec<Value> = presences(&late.drain(QUIET).await)
        .into_iter()
        .map(|p| p["client"].clone())
        .collect();
    there.sort_by_key(Value::to_string);
    let mut want = vec![json!(one), json!(two)];
    want.sort_by_key(Value::to_string);
    assert_eq!(there, want);
}

#[tokio::test]
async fn a_name_is_cut_at_a_hundred_characters() {
    let (f, wb) = bench().await;
    sqlx::query("UPDATE users SET name = repeat('é', 150) WHERE id = $1")
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    say(&f, wb, &f.owner_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
    let p = heard(&mut sse).await;
    assert_eq!(p["user"]["name"].as_str().unwrap(), "é".repeat(100));
}

#[tokio::test]
async fn a_blank_name_shows_unnamed_user_never_the_email() {
    let (f, wb) = bench().await;
    sqlx::query("UPDATE users SET name = '   ', email = 'secret.person@example.com' WHERE id = $1")
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    say(&f, wb, &f.owner_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
    let p = heard(&mut sse).await;
    assert_eq!(p["user"]["name"].as_str(), Some("Unnamed user"), "{p}");
    assert!(!p.to_string().contains("secret"), "{p}");
}

#[tokio::test]
async fn a_name_with_an_at_sign_shows_unnamed_user_never_the_email() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    for name in [
        "secret.person@example.com",
        "Lan <secret.person@example.com>",
    ] {
        sqlx::query("UPDATE users SET name = $2, email = 'other.person@example.com' WHERE id = $1")
            .bind(f.owner)
            .bind(name)
            .execute(&f.db.pool)
            .await
            .unwrap();
        say(&f, wb, &f.owner_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
        let p = heard(&mut sse).await;
        assert_eq!(p["user"]["name"].as_str(), Some("Unnamed user"), "{p}");
        assert!(!p.to_string().contains("secret"), "{p}");
        assert!(!p.to_string().contains("other"), "{p}");
    }
}

#[tokio::test]
async fn presence_never_gives_a_cell_inside_a_table_or_pivot() {
    let t = T::with(vec![], vec![pivot("p1", 5, 2)], |st| {
        st.sheets.coedit_ready = true;
    })
    .await;
    let (f, wb) = (&t.f, t.wb);
    together(f, "on").await;
    let many = [("north", 1), ("south", 2), ("east", 3), ("west", 4)];
    t.sees(f.owner, &many);
    t.sees(f.editor, &[("north", 1)]);
    let t9 = table("t9", "Sales", 30, 0, f.table_source("orders"));
    let ops = json!([{ "op": "object_insert", "object": t9 }]);
    write(f, wb, &f.owner_tok, Uuid::new_v4(), "s1", ops).await;
    let (mut sse, _) = open(f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;

    let client = Uuid::new_v4();
    let told = |tab: &'static str, sel: Value| at(client, tab, sel);
    // The admin has never had this pivot's result: its size is not known to them.
    let unseen = Uuid::new_v4();
    for (sel, object) in [
        (range(1, 1, 1, 1), None),
        (range(40, 1, 40, 1), None),
        (range(4, 9, 4, 9), None),
        (range(5, 2, 5, 2), Some("p1")),
        (range(90, 20, 90, 20), Some("p1")),
        (range(0, 0, 5, 2), Some("p1")),
    ] {
        say(f, wb, &f.admin_tok, at(unseen, "s2", sel.clone())).await;
        let p = heard(&mut sse).await;
        assert_eq!(p["object"], json!(object), "{sel} {p}");
        let want = if object.is_some() { Value::Null } else { sel };
        assert_eq!(p["sel"], want, "{p}");
    }

    // The owner sees four regions, so their pivot is larger than the editor's.
    let (_, session) = t.open(&f.owner_tok, "s2").await;
    t.run(&f.owner_tok, "s2", &session, &["p1"]).await.ok();
    let (_, session) = t.open(&f.editor_tok, "s2").await;
    t.run(&f.editor_tok, "s2", &session, &["p1"]).await.ok();
    let size = |who| t.extent(who, "p1", g4_common::viz("rows")).expect("a size");
    let (mine, theirs) = (size(f.owner), size(f.editor));
    assert!(mine.rows > theirs.rows);
    let inside_mine_only = range(5 + mine.rows - 1, 2, 5 + mine.rows - 1, 2);
    say(f, wb, &f.owner_tok, told("s2", inside_mine_only)).await;
    let p = heard(&mut sse).await;
    assert_eq!((&p["sel"], &p["object"]), (&Value::Null, &json!("p1")));
    // QA finding 8: a replica may hold an older, smaller size, so right below it and right of it
    // count as the pivot too; above and left of its anchor is the sheet.
    let below = range(5 + mine.rows, 2, 5 + mine.rows, 2);
    let right = range(5, 2 + mine.cols, 5, 2 + mine.cols);
    for sel in [below, right] {
        say(f, wb, &f.owner_tok, told("s2", sel)).await;
        let p = heard(&mut sse).await;
        assert_eq!((&p["sel"], &p["object"]), (&Value::Null, &json!("p1")));
    }
    let above = range(4, 9, 4, 9);
    say(f, wb, &f.owner_tok, told("s2", above.clone())).await;
    let p = heard(&mut sse).await;
    assert_eq!((&p["sel"], &p["object"]), (&above, &Value::Null));

    // A connected table: its header and rows.
    for (sel, hidden) in [
        (range(30, 0, 30, 0), true),
        (range(33, 1, 33, 1), true),
        (range(34, 0, 34, 0), true),
        (range(35, 0, 35, 0), false),
    ] {
        say(f, wb, &f.owner_tok, told("s1", sel.clone())).await;
        let p = heard(&mut sse).await;
        let want = if hidden {
            (Value::Null, json!("t9"))
        } else {
            (sel, Value::Null)
        };
        assert_eq!((p["sel"].clone(), p["object"].clone()), want);
    }
}

#[tokio::test]
async fn a_client_belongs_to_the_first_person_who_used_it() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    say(&f, wb, &f.owner_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    assert_eq!(heard(&mut sse).await["user"]["id"], json!(f.owner));
    let (s, v) = say(&f, wb, &f.editor_tok, at(client, "s1", range(3, 3, 3, 3))).await;
    assert_eq!(s, 204, "{v}");
    let got = sse.drain(QUIET).await;
    assert!(presences(&got).is_empty(), "{got:?}");
}

#[tokio::test]
async fn more_than_twenty_a_second_is_ignored() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    let from = std::time::Instant::now();
    for i in 0..40 {
        let (s, v) = say(&f, wb, &f.owner_tok, at(client, "s1", range(i, 0, i, 0))).await;
        assert_eq!(s, 204, "{v}");
    }
    let windows = 1 + from.elapsed().as_secs() as usize;
    let told = presences(&sse.drain(QUIET).await).len();
    assert!(told >= 20 && told <= 20 * windows, "{told} in {windows} s");
    // A second later it is heard again.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    say(&f, wb, &f.owner_tok, at(client, "s1", range(50, 0, 50, 0))).await;
    assert_eq!(heard(&mut sse).await["sel"]["r0"], 50);
}

#[tokio::test]
async fn one_who_says_nothing_is_gone_after_the_wait() {
    let (f, wb) = bench_with(StreamTimes::default(), Some(Duration::from_millis(700))).await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    say(&f, wb, &f.owner_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    assert_eq!(heard(&mut sse).await["left"], false);
    let gone = heard(&mut sse).await;
    assert_eq!(gone, left(client));
    let (mut late, _) = open(&f, wb, &f.editor_tok, Uuid::new_v4(), "").await;
    let got = late.drain(QUIET).await;
    assert!(presences(&got).is_empty(), "{got:?}");
}

fn left(client: Uuid) -> Value {
    json!({ "client": client, "user": null, "color": null, "tab": null, "sel": null,
            "object": null, "editing": false, "left": true })
}

#[tokio::test]
async fn closing_the_stream_takes_the_presence_away() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    let (mine, _) = open(&f, wb, &f.owner_tok, client, "").await;
    say(&f, wb, &f.owner_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    heard(&mut sse).await;
    drop(mine);
    assert_eq!(heard(&mut sse).await, left(client));
}

#[tokio::test]
async fn losing_access_ends_the_presence_and_the_next_one_is_refused() {
    let (f, wb) = bench_with(
        StreamTimes {
            recheck: Duration::from_millis(300),
            ..StreamTimes::default()
        },
        None,
    )
    .await;
    let (mut sse, _) = open(&f, wb, &f.owner_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    let (mut theirs, _) = open(&f, wb, &f.viewer_tok, client, "").await;
    say(&f, wb, &f.viewer_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    heard(&mut sse).await;
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'")
        .bind(f.viewer)
        .execute(&f.db.pool)
        .await
        .unwrap();
    theirs.until("revoked").await;
    // A body is only dropped by the server's side once it is read to its end.
    assert!(theirs.next().await.is_none());
    drop(theirs);
    assert_eq!(heard(&mut sse).await, left(client));
    let (s, v) = say(&f, wb, &f.viewer_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    assert!(s == 403 || s == 404, "{s} {v}");
    let got = sse.drain(QUIET).await;
    assert!(presences(&got).is_empty(), "{got:?}");
}

#[tokio::test]
async fn another_replica_hears_it_and_nothing_is_stored() {
    let (f, wb) = bench().await;
    let mut other = f.state.clone();
    other.hub = LiveHub::new(other.db.clone(), 1000, CancellationToken::new());
    let app = egret_sheets::sheets_app(other.clone());
    let (tok, who) = (&f.viewer_tok, Uuid::new_v4());
    let (mut sse, _) = open_on(&f, &app, &other.hub, wb, tok, who, "").await;
    let client = Uuid::new_v4();
    let log = "SELECT count(*) FROM sheets.workbook_ops WHERE workbook_id = $1";
    let before: i64 = sqlx::query_scalar(log)
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let rev_before = rev(&f, wb).await;
    say(&f, wb, &f.owner_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    assert_eq!(heard(&mut sse).await["client"], json!(client));
    let after: i64 = sqlx::query_scalar(log)
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!((before, rev_before), (after, rev(&f, wb).await));
}

#[tokio::test]
async fn with_one_editor_at_a_time_there_is_no_presence() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.viewer_tok, Uuid::new_v4(), "").await;
    say(&f, wb, &f.owner_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
    heard(&mut sse).await;
    together(&f, "off").await;
    let (mut off, _) = open(&f, wb, &f.editor_tok, Uuid::new_v4(), "").await;
    let (s, v) = say(&f, wb, &f.owner_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("coedit_off")), "{v}");
    let got = off.drain(QUIET).await;
    assert!(presences(&got).is_empty(), "{got:?}");
}

/// QA probe 4: fresh ids are no way round the limit, and do not push out another's tab.
#[tokio::test]
async fn fresh_client_ids_have_the_same_limit_and_push_nobody_out() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.owner_tok, Uuid::new_v4(), "").await;
    let editors = Uuid::new_v4();
    say(&f, wb, &f.editor_tok, at(editors, "s1", range(0, 0, 0, 0))).await;
    heard(&mut sse).await;
    let from = std::time::Instant::now();
    for _ in 0..1100 {
        say(&f, wb, &f.viewer_tok, at(Uuid::new_v4(), "s1", Value::Null)).await;
    }
    let windows = 1 + from.elapsed().as_secs() as usize;
    let got = presences(&sse.drain(QUIET).await);
    let told = got.iter().filter(|p| p["left"] == false).count();
    assert!(told <= 20 * windows, "{told} in {windows} s");
    // The editor's id is still the editor's.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    say(&f, wb, &f.viewer_tok, at(editors, "s1", range(7, 0, 7, 0))).await;
    let got = sse.drain(QUIET).await;
    assert!(presences(&got).is_empty(), "{got:?}");
}

/// QA probe 5: a reader's stream under my id does not keep me there when I close mine.
#[tokio::test]
async fn another_persons_stream_under_my_id_does_not_hold_my_presence() {
    let (f, wb) = bench().await;
    let (mut sse, _) = open(&f, wb, &f.editor_tok, Uuid::new_v4(), "").await;
    let client = Uuid::new_v4();
    let (mine, _) = open(&f, wb, &f.owner_tok, client, "").await;
    say(&f, wb, &f.owner_tok, at(client, "s1", range(0, 0, 0, 0))).await;
    heard(&mut sse).await;
    let (_theirs, _) = open(&f, wb, &f.viewer_tok, client, "").await;
    drop(mine);
    assert_eq!(heard(&mut sse).await, left(client));
}
